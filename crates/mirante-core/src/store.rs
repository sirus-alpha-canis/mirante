use std::path::Path;

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};

use crate::error::{CoreError, Result};
use crate::model::NewWorkspace;
use crate::model::{
    new_id, now_ms, AgentKind, ChildKind, Conversation, Event, GroupKind, GroupRole, Lifecycle, NewTask,
    PermissionRequest, PermissionStatus, Placement, Session, Status, Task, TaskRepo, Turn,
};

/// A page of one task's events, newest first (see [`Store::task_events_page`]).
const TASK_EVENTS_PAGE: &str = "SELECT seq, boot_id, task_id, kind, payload, ts_ms FROM events \
     WHERE task_id = ?1 AND seq < ?2 ORDER BY seq DESC LIMIT ?3";

/// Embedded, ordered schema migrations. `PRAGMA user_version` records the last applied one.
pub(crate) const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("migrations/0001_init.sql")),
    (2, include_str!("migrations/0002_permission_answered_once.sql")),
    (3, include_str!("migrations/0003_lifecycle_archiving.sql")),
    (4, include_str!("migrations/0004_permission_allowed_session.sql")),
    (5, include_str!("migrations/0005_dna.sql")),
    (6, include_str!("migrations/0006_dna_ledger_and_queue.sql")),
    (7, include_str!("migrations/0007_skills.sql")),
    (8, include_str!("migrations/0008_skill_signer.sql")),
    (9, include_str!("migrations/0009_task_origin_by_person.sql")),
    (10, include_str!("migrations/0010_workspace_tasks.sql")),
    (11, include_str!("migrations/0011_task_groups.sql")),
    (12, include_str!("migrations/0012_threads.sql")),
    (13, include_str!("migrations/0013_orchestration.sql")),
    (14, include_str!("migrations/0014_workspace_body_and_summary_probe.sql")),
    (15, include_str!("migrations/0015_task_placement.sql")),
];

/// True for a UNIQUE / PRIMARY KEY constraint violation (the DB-level backstop for locks).
fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(
        e,
        rusqlite::Error::SqliteFailure(f, _)
            if f.code == rusqlite::ErrorCode::ConstraintViolation
                && (f.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
                    || f.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY)
    )
}

/// Maps a UNIQUE violation to the domain error `on_unique` builds; any other error is
/// passed through as `CoreError::Sqlite`.
fn map_unique(e: rusqlite::Error, on_unique: impl FnOnce() -> CoreError) -> CoreError {
    if is_unique_violation(&e) {
        on_unique()
    } else {
        e.into()
    }
}

/// WAL is required on disk; in-memory databases legitimately report "memory".
fn check_journal_mode(mode: &str) -> Result<()> {
    match mode.to_ascii_lowercase().as_str() {
        "wal" | "memory" => Ok(()),
        other => Err(CoreError::JournalMode(other.to_string())),
    }
}

macro_rules! sql_text_enum {
    ($($t:ty),+) => {$(
        impl ToSql for $t {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                Ok(ToSqlOutput::from(self.as_str()))
            }
        }
        impl FromSql for $t {
            fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
                <$t>::parse(v.as_str()?).map_err(|e| FromSqlError::Other(Box::new(e)))
            }
        }
    )+};
}
sql_text_enum!(Status, Lifecycle, AgentKind, PermissionStatus, GroupRole, GroupKind, ChildKind, Placement);

/// Single owner of Mirante's durable state. Every mutation runs in one transaction that
/// also appends its audit event, so state and trail never diverge.
pub struct Store {
    pub(crate) conn: Connection,
    pub(crate) boot_id: String,
}

impl Store {
    /// Opens (creating if needed) the database at `path`. The file is created `0600` and
    /// SQLite gives its `-wal` / `-shm` files the database file's mode; an existing file
    /// (and its sidecars) is tightened to `0600` too: the store holds prompts and code.
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir)?;
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(path)?;
        }
        make_private(path)?;
        let store = Store::init(Connection::open(path)?)?;
        make_private(path)?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Store> {
        Store::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Store> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // Returns the resulting mode ("wal" on disk, "memory" for in-memory databases).
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        check_journal_mode(&mode)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // A checkpoint truncates the WAL back to this size, so it never stays at its peak.
        conn.pragma_update(None, "journal_size_limit", JOURNAL_SIZE_LIMIT)?;
        // Leaves foreign keys on.
        migrate(&mut conn)?;
        Ok(Store { conn, boot_id: new_id() })
    }

    /// Identifies this opening of the store (one daemon boot). Stamped on every event.
    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    /// The run before this one: the boot id of the newest event another run wrote.
    pub fn previous_boot_id(&self) -> Result<Option<String>> {
        let r = self.conn.query_row(
            "SELECT boot_id FROM events WHERE boot_id != ?1 ORDER BY seq DESC LIMIT 1",
            params![self.boot_id],
            |r| r.get(0),
        );
        match r {
            Ok(b) => Ok(Some(b)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Housekeeping for a long-running daemon (at shutdown and once a day): the WAL is
    /// checkpointed and truncated, and SQLite refreshes its query statistics.
    pub fn maintain(&self) -> Result<()> {
        // Statistics first: what they write is checkpointed with the rest.
        self.conn.execute_batch("PRAGMA optimize")?;
        self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    pub fn schema_version(&self) -> Result<i64> {
        Ok(self.conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    pub fn journal_mode(&self) -> Result<String> {
        Ok(self.conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?)
    }
}

/// Bytes the WAL is truncated to after a checkpoint (64 MiB).
pub const JOURNAL_SIZE_LIMIT: i64 = 64 * 1024 * 1024;

/// `0600` on the database file and its existing `-wal` / `-shm` sidecars.
#[cfg(unix)]
fn make_private(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for suffix in ["", "-wal", "-shm"] {
        let p = std::path::PathBuf::from(format!("{}{suffix}", path.display()));
        match std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !suffix.is_empty() => {}
            other => other?,
        }
    }
    Ok(())
}

/// Windows has no mode bits: the database lives in the user's profile, private by its ACL.
#[cfg(windows)]
fn make_private(_path: &Path) -> Result<()> {
    Ok(())
}

/// Applies the pending migrations, each in its own transaction. Foreign keys are off while
/// they run (a table rebuild drops the parent table; `PRAGMA foreign_keys` is a no-op inside
/// a transaction) and every migration must leave `foreign_key_check` clean.
fn migrate(conn: &mut Connection) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    conn.pragma_update(None, "foreign_keys", false)?;
    for (version, sql) in MIGRATIONS.iter().filter(|(v, _)| *v > current) {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        let broken: Option<String> = tx.query_row("PRAGMA foreign_key_check", [], |r| r.get(0)).optional()?;
        if let Some(table) = broken {
            return Err(CoreError::Sqlite(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY),
                Some(format!("migration {version} left a dangling foreign key in {table}")),
            )));
        }
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    #[cfg(unix)]
    use std::path::PathBuf;

    #[test]
    fn migrates_to_latest_version_once() {
        let dir = TempDir::new("store-migrate");
        let path = dir.path().join("db/mirante.sqlite");
        let s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), 15);
        drop(s);
        let s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), 15);
    }

    #[cfg(unix)]
    #[test]
    fn database_files_are_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("store-perms");
        let path = dir.path().join("mirante.sqlite");
        let mut s = Store::open(&path).unwrap();
        s.append_event(None, "x", &json!({})).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        for suffix in ["", "-wal", "-shm"] {
            let p = PathBuf::from(format!("{}{suffix}", path.display()));
            assert!(p.exists(), "{}", p.display());
            assert_eq!(mode(&p), 0o600, "{}", p.display());
        }
        drop(s);
        // A database created world-readable by an older build is tightened on open.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _s = Store::open(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn file_database_uses_wal_and_foreign_keys() {
        let dir = TempDir::new("store-wal");
        let s = Store::open(&dir.path().join("m.sqlite")).unwrap();
        assert_eq!(s.journal_mode().unwrap(), "wal");
        let fk: i64 = s.conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 1);
    }

    #[test]
    fn the_previous_boot_is_the_newest_other_run() {
        let dir = TempDir::new("store-boots");
        let path = dir.path().join("db.sqlite");
        let mut a = Store::open(&path).unwrap();
        assert_eq!(a.previous_boot_id().unwrap(), None);
        a.append_event(None, "x", &json!({})).unwrap();
        let mut b = Store::open(&path).unwrap();
        assert_eq!(b.previous_boot_id().unwrap().as_deref(), Some(a.boot_id()));
        b.append_event(None, "y", &json!({})).unwrap();
        assert_eq!(b.previous_boot_id().unwrap().as_deref(), Some(a.boot_id()));
        let c = Store::open(&path).unwrap();
        assert_eq!(c.previous_boot_id().unwrap().as_deref(), Some(b.boot_id()));
    }

    #[test]
    fn each_opening_gets_a_new_boot_id() {
        let a = Store::open_in_memory().unwrap();
        let b = Store::open_in_memory().unwrap();
        assert_ne!(a.boot_id(), b.boot_id());
    }
}

pub(crate) fn insert_event(
    conn: &Connection,
    boot_id: &str,
    task_id: Option<&str>,
    kind: &str,
    payload: &Value,
) -> Result<Event> {
    let ts_ms = now_ms();
    conn.execute(
        "INSERT INTO events (boot_id, task_id, kind, payload, ts_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![boot_id, task_id, kind, payload.to_string(), ts_ms],
    )?;
    Ok(Event {
        seq: conn.last_insert_rowid() as u64,
        boot_id: boot_id.to_string(),
        task_id: task_id.map(str::to_string),
        kind: kind.to_string(),
        payload: payload.clone(),
        ts_ms,
    })
}

pub(crate) const TASK_COLUMNS: &str =
    "id, title, repo_path, worktree_path, branch, agent, goal, notes, lifecycle, status, \
     created_at, updated_at, workspace_path, group_path, group_id, group_role, parent_id, child_kind, \
     placement, base_ref, start_head";

pub(crate) fn task_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: r.get(0)?,
        title: r.get(1)?,
        repo_path: r.get(2)?,
        worktree_path: r.get(3)?,
        branch: r.get(4)?,
        agent: r.get(5)?,
        goal: r.get(6)?,
        notes: r.get(7)?,
        lifecycle: r.get(8)?,
        status: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        workspace_path: r.get(12)?,
        group_path: r.get(13)?,
        group_id: r.get(14)?,
        group_role: r.get(15)?,
        parent_id: r.get(16)?,
        child_kind: r.get(17)?,
        placement: r.get(18)?,
        base_ref: r.get(19)?,
        start_head: r.get(20)?,
    })
}

fn event_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Event> {
    let payload: String = r.get(4)?;
    Ok(Event {
        seq: r.get::<_, i64>(0)? as u64,
        boot_id: r.get(1)?,
        task_id: r.get(2)?,
        kind: r.get(3)?,
        payload: serde_json::from_str(&payload)
            .map_err(|e| rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e)))?,
        ts_ms: r.get(5)?,
    })
}

/// The open in-place task that holds the checkout `path`, if any (the lock of migration 15).
fn in_place_holder(conn: &Connection, path: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT id FROM tasks WHERE placement = 'in_place' AND lifecycle != 'archived' AND worktree_path = ?1",
            [path],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn load_task(conn: &Connection, id: &str) -> Result<Task> {
    conn.query_row(&format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1"), [id], task_from_row)
        .optional()?
        .ok_or_else(|| CoreError::NotFound { kind: "task", id: id.to_string() })
}

impl Store {
    pub fn create_task(&mut self, new: NewTask) -> Result<Task> {
        self.insert_task(new, None, None, None, None)
    }

    /// A child its parent's agent proposed and a person approved (`crate::orchestration`;
    /// single-repo, or across repos with `ws`). In the same transaction: the proposal must
    /// still be pending and the parent open with room; the proposal is accepted with the
    /// child, the child inherits the parent's origin row, and `child_created` and
    /// `spawn_decided` land on the parent.
    pub fn create_spawned_task(
        &mut self,
        new: NewTask,
        ws: Option<NewWorkspace>,
        spawn: crate::orchestration::NewSpawn,
    ) -> Result<Task> {
        if ws.as_ref().is_some_and(|w| w.repos.is_empty()) {
            return Err(CoreError::Limit("a workspace task needs at least one repo".into()));
        }
        self.insert_task(new, ws, None, None, Some(spawn))
    }

    /// A thread (`crate::threads`): the task bound to `thread.link`, with its notes and the
    /// conversation it came from (`thread.parent`, one level deep). In the same transaction:
    /// refused while an open thread under the same parent is bound to the same object; its
    /// `thread_updated` lands on it, and `thread_started` (or `message_moved`) on the parent.
    pub fn create_thread_task(
        &mut self,
        new: NewTask,
        ws: Option<NewWorkspace>,
        thread: crate::threads::NewThread,
    ) -> Result<Task> {
        if ws.as_ref().is_some_and(|w| w.repos.is_empty()) {
            return Err(CoreError::Limit("a workspace task needs at least one repo".into()));
        }
        self.insert_task(new, ws, None, Some(thread), None)
    }

    /// A task in the fan-out group `group` (single-repo, or across repos with `ws`). In the
    /// same transaction: the group must exist and not be archived, and a `Child` is refused
    /// once the group has [`crate::groups::MAX_CHILDREN`] children that are not archived.
    /// `group_child_added` lands on the task with it.
    pub fn create_group_task(
        &mut self,
        new: NewTask,
        ws: Option<NewWorkspace>,
        group: &str,
        role: GroupRole,
    ) -> Result<Task> {
        if ws.as_ref().is_some_and(|w| w.repos.is_empty()) {
            return Err(CoreError::Limit("a workspace task needs at least one repo".into()));
        }
        self.insert_task(new, ws, Some((group, role)), None, None)
    }

    /// A workspace task: the task row (its repo and worktree are the primary's,
    /// `ws.repos[0]`) and one `task_repos` row per repo, in one transaction.
    pub fn create_workspace_task(&mut self, new: NewTask, ws: NewWorkspace) -> Result<Task> {
        if ws.repos.is_empty() {
            return Err(CoreError::Limit("a workspace task needs at least one repo".into()));
        }
        self.insert_task(new, Some(ws), None, None, None)
    }

    fn insert_task(
        &mut self,
        new: NewTask,
        ws: Option<NewWorkspace>,
        group: Option<(&str, GroupRole)>,
        thread: Option<crate::threads::NewThread>,
        spawn: Option<crate::orchestration::NewSpawn>,
    ) -> Result<Task> {
        let now = now_ms();
        let parent_id = match (&thread, &spawn) {
            (_, Some(s)) => Some(s.parent.clone()),
            (Some(t), None) => t.parent.clone(),
            (None, None) => None,
        };
        let child_kind = match (&parent_id, &spawn) {
            (None, _) => None,
            (Some(_), Some(_)) => Some(ChildKind::Spawn),
            (Some(_), None) => Some(ChildKind::Thread),
        };
        let task = Task {
            id: new_id(),
            title: new.title,
            repo_path: new.repo_path,
            worktree_path: new.worktree_path,
            branch: new.branch,
            agent: new.agent,
            goal: new.goal,
            notes: thread.as_ref().map(|t| t.notes.clone()).unwrap_or_default(),
            lifecycle: Lifecycle::Created,
            status: Status::Idle,
            created_at: now,
            updated_at: now,
            workspace_path: ws.as_ref().map(|w| w.workspace_path.clone()),
            group_path: ws.as_ref().map(|w| w.group_path.clone()),
            group_id: group.map(|(g, _)| g.to_string()),
            group_role: group.map(|(_, r)| r),
            parent_id,
            child_kind,
            placement: new.placement,
            base_ref: new.base_ref,
            start_head: new.start_head,
        };
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((g, role)) = group {
            crate::groups::check_room(&tx, g, role)?;
        }
        if let Some(sp) = &spawn {
            crate::orchestration::check_spawn(&tx, sp)?;
        }
        if task.placement == Placement::InPlace {
            if let Some(holder) = in_place_holder(&tx, &task.worktree_path)? {
                return Err(CoreError::CheckoutHeld { path: task.worktree_path, task_id: holder });
            }
        }
        tx.execute(
            &format!(
                "INSERT INTO tasks ({TASK_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, \
                 ?15, ?16, ?17, ?18, ?19, ?20, ?21)"
            ),
            params![
                task.id,
                task.title,
                task.repo_path,
                task.worktree_path,
                task.branch,
                task.agent,
                task.goal,
                task.notes,
                task.lifecycle,
                task.status,
                task.created_at,
                task.updated_at,
                task.workspace_path,
                task.group_path,
                task.group_id,
                task.group_role,
                task.parent_id,
                task.child_kind,
                task.placement,
                task.base_ref,
                task.start_head
            ],
        )
        .map_err(|e| {
            // The index caught a holder the check above missed (another writer): name it.
            map_unique(e, || CoreError::CheckoutHeld {
                path: task.worktree_path.clone(),
                task_id: in_place_holder(&tx, &task.worktree_path).ok().flatten().unwrap_or_default(),
            })
        })?;
        let mut payload = serde_json::to_value(&task)?;
        if let Some(ws) = &ws {
            for (i, r) in ws.repos.iter().enumerate() {
                tx.execute(
                    "INSERT INTO task_repos (task_id, idx, name, repo_path, worktree_path, branch, created_branch, head) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![task.id, i as i64, r.name, r.repo_path, r.worktree_path, r.branch, r.created_branch, r.head],
                )?;
            }
            payload["repos"] = serde_json::to_value(&ws.repos)?;
        }
        insert_event(&tx, &self.boot_id, Some(&task.id), "task_created", &payload)?;
        if let Some((g, role)) = group {
            insert_event(
                &tx,
                &self.boot_id,
                Some(&task.id),
                "group_child_added",
                &json!({ "group": g, "role": role }),
            )?;
        }
        if let Some(th) = &thread {
            crate::threads::insert_thread(&tx, &self.boot_id, &task, th)?;
        }
        if let Some(sp) = &spawn {
            crate::orchestration::finish_spawn(&tx, &self.boot_id, &task, sp)?;
        }
        tx.commit()?;
        Ok(task)
    }

    /// The repos of a workspace task, primary first; empty for a single-repo task.
    /// Records the text Mirante wrote in a workspace task's folder (see migration 14).
    pub fn set_workspace_body(&self, task_id: &str, body: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO workspace_bodies (task_id, body) VALUES (?1, ?2) \
             ON CONFLICT (task_id) DO UPDATE SET body = ?2",
            params![task_id, body],
        )?;
        Ok(())
    }

    /// The text Mirante wrote in a workspace task's folder; `None` for a task made before
    /// it was recorded, or a single-repo task.
    pub fn workspace_body(&self, task_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT body FROM workspace_bodies WHERE task_id = ?1", params![task_id], |r| r.get(0))
            .optional()?)
    }

    /// The tool-less check's verdict for this Claude binary as it is on disk, if it ran.
    pub fn summary_probe(&self, bin: &str, version: &str, size: i64, mtime: i64) -> Result<Option<bool>> {
        Ok(self
            .conn
            .query_row(
                "SELECT ok FROM summary_probes WHERE bin = ?1 AND version = ?2 AND size = ?3 AND mtime = ?4",
                params![bin, version, size, mtime],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(|ok| ok == 1))
    }

    /// Records the tool-less check's verdict for this Claude binary as it is on disk.
    pub fn set_summary_probe(&self, bin: &str, version: &str, size: i64, mtime: i64, ok: bool) -> Result<()> {
        self.conn.execute(
            "INSERT INTO summary_probes (bin, version, size, mtime, ok, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT (bin, version, size, mtime) DO UPDATE SET ok = ?5, at = ?6",
            params![bin, version, size, mtime, ok as i64, now_ms()],
        )?;
        Ok(())
    }

    pub fn task_repos(&self, task_id: &str) -> Result<Vec<TaskRepo>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT name, repo_path, worktree_path, branch, created_branch, head FROM task_repos \
             WHERE task_id = ?1 ORDER BY idx",
        )?;
        let rows = stmt.query_map([task_id], |r| {
            Ok(TaskRepo {
                name: r.get(0)?,
                repo_path: r.get(1)?,
                worktree_path: r.get(2)?,
                branch: r.get(3)?,
                created_branch: r.get(4)?,
                head: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Every checkout the non-archived tasks own: each task's worktree and each workspace
    /// task's repo worktrees.
    pub fn owned_worktrees(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT worktree_path FROM tasks WHERE lifecycle != 'archived' \
             UNION SELECT r.worktree_path FROM task_repos r JOIN tasks t ON t.id = r.task_id \
             WHERE t.lifecycle != 'archived'",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_task(&self, id: &str) -> Result<Task> {
        load_task(&self.conn, id)
    }

    /// Tasks ordered by creation time; archived ones only when asked.
    pub fn list_tasks(&self, include_archived: bool) -> Result<Vec<Task>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks WHERE ?1 OR lifecycle != 'archived' ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map([include_archived], task_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn update_goal_notes(&mut self, id: &str, goal: &str, notes: &str) -> Result<Task> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        load_task(&tx, id)?;
        tx.execute(
            "UPDATE tasks SET goal = ?2, notes = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, goal, notes, now_ms()],
        )?;
        insert_event(&tx, &self.boot_id, Some(id), "task_updated", &json!({ "goal": goal, "notes": notes }))?;
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    /// Validated lifecycle move (see `Lifecycle::can_transition_to`), persisted with its event.
    pub fn transition_lifecycle(&mut self, id: &str, to: Lifecycle) -> Result<Task> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let from = load_task(&tx, id)?.lifecycle;
        if !from.can_transition_to(to) {
            return Err(CoreError::InvalidTransition {
                kind: "lifecycle",
                from: from.as_str().into(),
                to: to.as_str().into(),
            });
        }
        tx.execute("UPDATE tasks SET lifecycle = ?2, updated_at = ?3 WHERE id = ?1", params![id, to, now_ms()])?;
        insert_event(&tx, &self.boot_id, Some(id), "lifecycle", &json!({ "from": from, "to": to }))?;
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    /// Compare-and-set of the task status. Fails with `StaleStatus` when the stored status
    /// is not `from`, and with `InvalidTransition` when `from -> to` is not allowed.
    pub fn set_status(&mut self, id: &str, from: Status, to: Status, cause: &str) -> Result<Event> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let actual = load_task(&tx, id)?.status;
        if actual != from {
            return Err(CoreError::StaleStatus {
                task_id: id.to_string(),
                expected: from.as_str().into(),
                actual: actual.as_str().into(),
            });
        }
        if !from.can_transition_to(to) {
            return Err(CoreError::InvalidTransition {
                kind: "status",
                from: from.as_str().into(),
                to: to.as_str().into(),
            });
        }
        tx.execute("UPDATE tasks SET status = ?2, updated_at = ?3 WHERE id = ?1", params![id, to, now_ms()])?;
        let event =
            insert_event(&tx, &self.boot_id, Some(id), "status", &json!({ "from": from, "to": to, "cause": cause }))?;
        tx.commit()?;
        Ok(event)
    }

    /// Appends a free-form event (e.g. a normalized agent step) to the audit trail.
    pub fn append_event(&mut self, task_id: Option<&str>, kind: &str, payload: &Value) -> Result<Event> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let event = insert_event(&tx, &self.boot_id, task_id, kind, payload)?;
        tx.commit()?;
        Ok(event)
    }

    /// Events with `seq > after_seq`, oldest first, at most `limit`. Clients reconcile from
    /// a snapshot plus this; the live stream is only a hint.
    pub fn events_since(&self, after_seq: u64, limit: usize) -> Result<Vec<Event>> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, boot_id, task_id, kind, payload, ts_ms FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after_seq as i64, limit as i64], event_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The last `limit` events of `task_id` with `seq < before_seq` (when given), oldest
    /// first. Reads only that page, through the `events_task (task_id, seq)` index.
    pub fn task_events_page(&self, task_id: &str, before_seq: Option<u64>, limit: usize) -> Result<Vec<Event>> {
        let before = before_seq.map_or(i64::MAX, |b| i64::try_from(b).unwrap_or(i64::MAX));
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare(TASK_EVENTS_PAGE)?;
        let rows = stmt.query_map(params![task_id, before, limit], event_from_row)?;
        let mut page = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        page.reverse();
        Ok(page)
    }

    /// The task's events after `after_seq`, oldest first (through `events_task`).
    pub fn task_events_after(&self, task_id: &str, after_seq: u64) -> Result<Vec<Event>> {
        let after = i64::try_from(after_seq).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare(
            "SELECT seq, boot_id, task_id, kind, payload, ts_ms FROM events WHERE task_id = ?1 AND seq > ?2 \
             ORDER BY seq",
        )?;
        let rows = stmt.query_map(params![task_id, after], event_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The task's newest event of `kind`, if any.
    pub fn last_task_event(&self, task_id: &str, kind: &str) -> Result<Option<Event>> {
        Ok(self
            .conn
            .query_row(
                "SELECT seq, boot_id, task_id, kind, payload, ts_ms FROM events WHERE task_id = ?1 AND kind = ?2 \
                 ORDER BY seq DESC LIMIT 1",
                params![task_id, kind],
                event_from_row,
            )
            .optional()?)
    }

    pub fn task_events(&self, task_id: &str) -> Result<Vec<Event>> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, boot_id, task_id, kind, payload, ts_ms FROM events WHERE task_id = ?1 ORDER BY seq",
        )?;
        let rows = stmt.query_map([task_id], event_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[cfg(test)]
fn sample_task(title: &str) -> NewTask {
    NewTask {
        title: title.to_string(),
        repo_path: "/repos/app".into(),
        worktree_path: format!("/wt/app/{title}"),
        branch: title.to_string(),
        agent: AgentKind::Claude,
        goal: "ship it".into(),
        placement: Placement::Worktree,
        base_ref: None,
        start_head: None,
    }
}

#[cfg(test)]
mod task_tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn task_events_page_reads_the_newest_page_before_a_seq_from_the_index() {
        let mut s = Store::open_in_memory().unwrap();
        let a = s.create_task(sample_task("pa")).unwrap();
        let b = s.create_task(sample_task("pb")).unwrap();
        for n in 0..5 {
            s.append_event(Some(&a.id), "step", &json!({ "n": n })).unwrap();
            s.append_event(Some(&b.id), "step", &json!({ "n": n })).unwrap();
        }
        let all = s.task_events(&a.id).unwrap();
        assert_eq!(s.task_events_page(&a.id, None, 100).unwrap(), all);
        assert_eq!(s.task_events_page(&a.id, None, 2).unwrap(), all[all.len() - 2..].to_vec());
        let before = all[3].seq;
        assert_eq!(s.task_events_page(&a.id, Some(before), 2).unwrap(), all[1..3].to_vec());
        assert!(s.task_events_page(&a.id, Some(all[0].seq), 10).unwrap().is_empty());
        assert!(s.task_events_page("nope", None, 10).unwrap().is_empty());
        let plan: Vec<String> = s
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {TASK_EVENTS_PAGE}"))
            .unwrap()
            .query_map(params!["x", 1i64, 1i64], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(plan.iter().any(|p| p.contains("events_task")), "{plan:?}");
        assert!(!plan.iter().any(|p| p.contains("TEMP B-TREE")), "{plan:?}");
    }

    #[test]
    fn task_events_after_reads_only_the_newer_ones() {
        let mut s = Store::open_in_memory().unwrap();
        let a = s.create_task(sample_task("pa")).unwrap();
        let b = s.create_task(sample_task("pb")).unwrap();
        for n in 0..4 {
            s.append_event(Some(&a.id), "step", &json!({ "n": n })).unwrap();
            s.append_event(Some(&b.id), "step", &json!({ "n": n })).unwrap();
        }
        let all = s.task_events(&a.id).unwrap();
        assert_eq!(s.task_events_after(&a.id, 0).unwrap(), all);
        assert_eq!(s.task_events_after(&a.id, all[1].seq).unwrap(), all[2..].to_vec());
        assert!(s.task_events_after(&a.id, all.last().unwrap().seq).unwrap().is_empty());
    }

    fn sample_repo(name: &str) -> TaskRepo {
        TaskRepo {
            name: name.into(),
            repo_path: format!("/g/{name}"),
            worktree_path: format!("/wt/_workspaces/x/{name}"),
            branch: "mirante/x".into(),
            created_branch: true,
            head: "abc".into(),
        }
    }

    #[test]
    fn a_workspace_task_keeps_its_repos_in_order_and_fixed() {
        let mut s = Store::open_in_memory().unwrap();
        let single = s.create_task(sample_task("solo")).unwrap();
        assert_eq!((single.workspace_path.as_deref(), single.cwd()), (None, "/wt/app/solo"));
        let ws = NewWorkspace {
            workspace_path: "/wt/_workspaces/x".into(),
            group_path: "/g".into(),
            repos: vec![sample_repo("site"), sample_repo("bff")],
        };
        let mut new = sample_task("mirante/x");
        new.repo_path = "/g/site".into();
        new.worktree_path = "/wt/_workspaces/x/site".into();
        let t = s.create_workspace_task(new, ws).unwrap();
        assert_eq!(t.cwd(), "/wt/_workspaces/x");
        assert_eq!(t.group_path.as_deref(), Some("/g"));
        assert_eq!(s.get_task(&t.id).unwrap(), t);
        let names: Vec<String> = s.task_repos(&t.id).unwrap().into_iter().map(|r| r.name).collect();
        assert_eq!(names, ["site", "bff"]);
        assert!(s.task_repos(&single.id).unwrap().is_empty());
        let created = s.task_events(&t.id).unwrap();
        assert_eq!(created[0].payload["repos"][1]["name"], "bff");
        // Fixed: no update goes through.
        assert!(s.conn.execute("UPDATE task_repos SET name = 'z' WHERE task_id = ?1", [&t.id]).is_err());
        let mut owned = s.owned_worktrees().unwrap();
        owned.sort();
        assert_eq!(owned, ["/wt/_workspaces/x/bff", "/wt/_workspaces/x/site", "/wt/app/solo"]);
        s.transition_lifecycle(&t.id, Lifecycle::Archiving).unwrap();
        s.transition_lifecycle(&t.id, Lifecycle::Archived).unwrap();
        assert_eq!(s.owned_worktrees().unwrap(), ["/wt/app/solo"]);
        assert_eq!(s.task_repos(&t.id).unwrap().len(), 2, "kept after archive");
        let empty = NewWorkspace { workspace_path: "/w".into(), group_path: "/g".into(), repos: vec![] };
        assert!(s.create_workspace_task(sample_task("e"), empty).is_err());
    }

    #[test]
    fn a_v9_database_gains_workspace_columns_and_keeps_its_tasks() {
        let dir = TempDir::new("store-v9");
        let path = dir.path().join("m.sqlite");
        {
            let mut conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "foreign_keys", false).unwrap();
            for (v, sql) in MIGRATIONS.iter().filter(|(v, _)| *v <= 9) {
                let tx = conn.transaction().unwrap();
                tx.execute_batch(sql).unwrap();
                tx.pragma_update(None, "user_version", v).unwrap();
                tx.commit().unwrap();
            }
            conn.execute(
                "INSERT INTO tasks (id, title, repo_path, worktree_path, branch, agent, goal, notes, lifecycle, \
                 status, created_at, updated_at) VALUES ('t1', 'T', '/r', '/w', 'b', 'claude', 'g', '', 'active', \
                 'idle', 1, 1)",
                [],
            )
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        let t = s.get_task("t1").unwrap();
        assert_eq!((t.workspace_path, t.group_path, t.worktree_path.as_str()), (None, None, "/w"));
        assert!(s.task_repos("t1").unwrap().is_empty());
    }

    #[test]
    fn create_get_and_list_tasks() {
        let mut s = Store::open_in_memory().unwrap();
        let a = s.create_task(sample_task("feat-a")).unwrap();
        let b = s.create_task(sample_task("feat-b")).unwrap();
        assert_eq!(a.lifecycle, Lifecycle::Created);
        assert_eq!(a.status, Status::Idle);
        assert_eq!(s.get_task(&a.id).unwrap(), a);
        let ids: Vec<String> = s.list_tasks(false).unwrap().into_iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![a.id.clone(), b.id.clone()]);
        assert!(matches!(s.get_task("nope"), Err(CoreError::NotFound { kind: "task", .. })));
    }

    #[test]
    fn archived_tasks_are_hidden_unless_asked() {
        let mut s = Store::open_in_memory().unwrap();
        let a = s.create_task(sample_task("feat-a")).unwrap();
        s.transition_lifecycle(&a.id, Lifecycle::Archiving).unwrap();
        // Still listed while its worktree is being removed.
        assert_eq!(s.list_tasks(false).unwrap().len(), 1);
        s.transition_lifecycle(&a.id, Lifecycle::Archived).unwrap();
        assert!(s.list_tasks(false).unwrap().is_empty());
        assert_eq!(s.list_tasks(true).unwrap().len(), 1);
    }

    #[test]
    fn lifecycle_transitions_are_validated_and_audited() {
        let mut s = Store::open_in_memory().unwrap();
        let t = s.create_task(sample_task("feat-a")).unwrap();
        assert_eq!(s.transition_lifecycle(&t.id, Lifecycle::Active).unwrap().lifecycle, Lifecycle::Active);
        let err = s.transition_lifecycle(&t.id, Lifecycle::Created).unwrap_err();
        assert!(matches!(err, CoreError::InvalidTransition { kind: "lifecycle", .. }), "{err}");
        let kinds: Vec<String> = s.task_events(&t.id).unwrap().into_iter().map(|e| e.kind).collect();
        assert_eq!(kinds, vec!["task_created", "lifecycle"]);
    }

    #[test]
    fn set_status_is_compare_and_set_and_validated() {
        let mut s = Store::open_in_memory().unwrap();
        let t = s.create_task(sample_task("feat-a")).unwrap();
        let e = s.set_status(&t.id, Status::Idle, Status::Working, "hook:UserPromptSubmit").unwrap();
        assert_eq!(e.kind, "status");
        assert_eq!(e.payload, json!({"from": "idle", "to": "working", "cause": "hook:UserPromptSubmit"}));
        assert_eq!(s.get_task(&t.id).unwrap().status, Status::Working);
        let stale = s.set_status(&t.id, Status::Idle, Status::NeedsYou, "x").unwrap_err();
        assert!(matches!(stale, CoreError::StaleStatus { .. }), "{stale}");
        s.set_status(&t.id, Status::Working, Status::Ended, "hook:SessionEnd").unwrap();
        let bad = s.set_status(&t.id, Status::Ended, Status::Working, "x").unwrap_err();
        assert!(matches!(bad, CoreError::InvalidTransition { kind: "status", .. }), "{bad}");
        assert_eq!(s.get_task(&t.id).unwrap().status, Status::Ended);
    }

    #[test]
    fn goal_and_notes_persist() {
        let mut s = Store::open_in_memory().unwrap();
        let t = s.create_task(sample_task("feat-a")).unwrap();
        let t = s.update_goal_notes(&t.id, "new goal", "remember X").unwrap();
        assert_eq!((t.goal.as_str(), t.notes.as_str()), ("new goal", "remember X"));
    }

    #[test]
    fn events_are_monotonic_across_reopen_and_carry_boot_id() {
        let dir = TempDir::new("store-events");
        let path = dir.path().join("m.sqlite");
        let mut s1 = Store::open(&path).unwrap();
        let boot1 = s1.boot_id().to_string();
        let t = s1.create_task(sample_task("feat-a")).unwrap();
        let first = s1.append_event(Some(&t.id), "step", &json!({"tool": "Bash"})).unwrap();
        drop(s1);
        let mut s2 = Store::open(&path).unwrap();
        let second = s2.append_event(Some(&t.id), "step", &json!({"tool": "Edit"})).unwrap();
        assert!(second.seq > first.seq);
        assert_ne!(second.boot_id, boot1);
        let since = s2.events_since(first.seq, 10).unwrap();
        assert_eq!(since.len(), 1);
        assert_eq!(since[0], second);
        assert_eq!(s2.events_since(0, 1).unwrap().len(), 1);
        assert_eq!(s2.events_since(0, 1).unwrap()[0].boot_id, boot1);
    }

    #[test]
    fn events_table_is_append_only() {
        let mut s = Store::open_in_memory().unwrap();
        s.append_event(None, "boot", &json!({})).unwrap();
        assert!(s.conn.execute("UPDATE events SET kind = 'x'", []).is_err());
        assert!(s.conn.execute("DELETE FROM events", []).is_err());
    }

    fn in_place(title: &str, checkout: &str) -> NewTask {
        NewTask {
            repo_path: checkout.into(),
            worktree_path: checkout.into(),
            placement: Placement::InPlace,
            start_head: Some("abc123".into()),
            ..sample_task(title)
        }
    }

    #[test]
    fn in_place_lock_is_unique_per_checkout() {
        let mut s = Store::open_in_memory().unwrap();
        let a = s.create_task(in_place("a", "/src/web-shop")).unwrap();
        assert_eq!((a.placement, a.start_head.as_deref()), (Placement::InPlace, Some("abc123")));
        assert_eq!(s.get_task(&a.id).unwrap(), a);
        match s.create_task(in_place("b", "/src/web-shop")) {
            Err(CoreError::CheckoutHeld { path, task_id }) => {
                assert_eq!((path.as_str(), task_id), ("/src/web-shop", a.id.clone()))
            }
            other => panic!("expected CheckoutHeld, got {other:?}"),
        }
        // Another checkout is free, and worktree tasks never take the lock.
        s.create_task(in_place("c", "/src/other")).unwrap();
        s.create_task(NewTask { worktree_path: "/src/web-shop".into(), ..sample_task("d") }).unwrap();
        // The index backs the lock without the check.
        let e = s
            .conn
            .execute(
                "INSERT INTO tasks (id, title, repo_path, worktree_path, branch, agent, goal, notes, lifecycle, status, \
                 created_at, updated_at, placement) VALUES ('x', 'x', '/r', '/src/web-shop', 'b', 'claude', 'g', '', \
                 'active', 'idle', 1, 1, 'in_place')",
                [],
            )
            .unwrap_err();
        assert!(is_unique_violation(&e));
    }

    #[test]
    fn archived_in_place_frees_the_lock() {
        let mut s = Store::open_in_memory().unwrap();
        let a = s.create_task(in_place("a", "/src/web-shop")).unwrap();
        s.transition_lifecycle(&a.id, Lifecycle::Archiving).unwrap();
        assert!(matches!(s.create_task(in_place("b", "/src/web-shop")), Err(CoreError::CheckoutHeld { .. })));
        s.transition_lifecycle(&a.id, Lifecycle::Archived).unwrap();
        let b = s.create_task(in_place("b", "/src/web-shop")).unwrap();
        assert_eq!(b.placement, Placement::InPlace);
    }

    #[test]
    fn placement_is_fixed() {
        let mut s = Store::open_in_memory().unwrap();
        let a = s.create_task(in_place("a", "/src/web-shop")).unwrap();
        let w = s.create_task(NewTask { base_ref: Some("main".into()), ..sample_task("w") }).unwrap();
        assert_eq!((w.placement, w.base_ref.as_deref()), (Placement::Worktree, Some("main")));
        for (id, to) in [(&a.id, "worktree"), (&w.id, "in_place")] {
            let e = s.conn.execute("UPDATE tasks SET placement = ?2 WHERE id = ?1", params![id, to]).unwrap_err();
            assert!(e.to_string().contains("placement is fixed"), "{e}");
        }
        assert!(s.conn.execute("UPDATE tasks SET placement = 'elsewhere' WHERE id = ?1", [&w.id]).is_err());
        // Worktree tasks serialize as before: no placement key.
        let v = serde_json::to_value(&w).unwrap();
        assert!(v.get("placement").is_none() && v.get("start_head").is_none());
        assert_eq!(serde_json::to_value(&a).unwrap()["placement"], "in_place");
    }
}

const SESSION_COLUMNS: &str = "id, task_id, conversation_id, started_at, ended_at, transcript_path, transcript_offset";

fn session_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: r.get(0)?,
        task_id: r.get(1)?,
        conversation_id: r.get(2)?,
        started_at: r.get(3)?,
        ended_at: r.get(4)?,
        transcript_path: r.get(5)?,
        transcript_offset: r.get::<_, i64>(6)? as u64,
    })
}

fn conversation_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    Ok(Conversation { id: r.get(0)?, task_id: r.get(1)?, native_session_id: r.get(2)?, created_at: r.get(3)? })
}

fn turn_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Turn> {
    Ok(Turn { id: r.get(0)?, session_id: r.get(1)?, idx: r.get(2)?, started_at: r.get(3)?, ended_at: r.get(4)? })
}

fn load_session(conn: &Connection, id: &str) -> Result<Session> {
    conn.query_row(&format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?1"), [id], session_from_row)
        .optional()?
        .ok_or_else(|| CoreError::NotFound { kind: "session", id: id.to_string() })
}

impl Store {
    pub fn create_conversation(&mut self, task_id: &str) -> Result<Conversation> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        load_task(&tx, task_id)?;
        let c =
            Conversation { id: new_id(), task_id: task_id.to_string(), native_session_id: None, created_at: now_ms() };
        tx.execute(
            "INSERT INTO conversations (id, task_id, native_session_id, created_at) VALUES (?1, ?2, NULL, ?3)",
            params![c.id, c.task_id, c.created_at],
        )?;
        insert_event(&tx, &self.boot_id, Some(task_id), "conversation_created", &json!({ "conversation_id": c.id }))?;
        tx.commit()?;
        Ok(c)
    }

    /// Records the agent's own session id (from `SessionStart`) so the task can `--resume`.
    pub fn set_native_session_id(&mut self, conversation_id: &str, native_session_id: &str) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task_id: String = tx
            .query_row("SELECT task_id FROM conversations WHERE id = ?1", [conversation_id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| CoreError::NotFound { kind: "conversation", id: conversation_id.to_string() })?;
        tx.execute(
            "UPDATE conversations SET native_session_id = ?2 WHERE id = ?1",
            params![conversation_id, native_session_id],
        )?;
        insert_event(
            &tx,
            &self.boot_id,
            Some(&task_id),
            "native_session_id",
            &json!({ "conversation_id": conversation_id, "native_session_id": native_session_id }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn latest_conversation(&self, task_id: &str) -> Result<Option<Conversation>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, task_id, native_session_id, created_at FROM conversations
                 WHERE task_id = ?1 ORDER BY created_at DESC, id DESC LIMIT 1",
                [task_id],
                conversation_from_row,
            )
            .optional()?)
    }

    /// Starts a process activation. Per-task lock: fails with `TaskBusy` while another session
    /// of the task is live (also enforced by a partial unique index). A `Created` task becomes
    /// `Active`; an `Archiving` or `Archived` task cannot start sessions.
    pub fn start_session(&mut self, task_id: &str, conversation_id: &str) -> Result<Session> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, task_id)?;
        let owner: String = tx
            .query_row("SELECT task_id FROM conversations WHERE id = ?1", [conversation_id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| CoreError::NotFound { kind: "conversation", id: conversation_id.to_string() })?;
        if owner != task_id {
            return Err(CoreError::ConversationMismatch {
                conversation_id: conversation_id.to_string(),
                task_id: task_id.to_string(),
            });
        }
        if matches!(task.lifecycle, Lifecycle::Archiving | Lifecycle::Archived) {
            return Err(CoreError::InvalidTransition {
                kind: "session",
                from: task.lifecycle.as_str().into(),
                to: "live".into(),
            });
        }
        let busy: Option<String> = tx
            .query_row("SELECT id FROM sessions WHERE task_id = ?1 AND ended_at IS NULL", [task_id], |r| r.get(0))
            .optional()?;
        if busy.is_some() {
            return Err(CoreError::TaskBusy(task_id.to_string()));
        }
        let s = Session {
            id: new_id(),
            task_id: task_id.to_string(),
            conversation_id: conversation_id.to_string(),
            started_at: now_ms(),
            ended_at: None,
            transcript_path: None,
            transcript_offset: 0,
        };
        tx.execute(
            &format!("INSERT INTO sessions ({SESSION_COLUMNS}) VALUES (?1, ?2, ?3, ?4, NULL, NULL, 0)"),
            params![s.id, s.task_id, s.conversation_id, s.started_at],
        )
        .map_err(|e| map_unique(e, || CoreError::TaskBusy(task_id.to_string())))?;
        if task.lifecycle == Lifecycle::Created {
            tx.execute(
                "UPDATE tasks SET lifecycle = 'active', updated_at = ?2 WHERE id = ?1",
                params![task_id, now_ms()],
            )?;
            insert_event(
                &tx,
                &self.boot_id,
                Some(task_id),
                "lifecycle",
                &json!({ "from": "created", "to": "active" }),
            )?;
        }
        insert_event(
            &tx,
            &self.boot_id,
            Some(task_id),
            "session_started",
            &json!({ "session_id": s.id, "conversation_id": conversation_id }),
        )?;
        tx.commit()?;
        Ok(s)
    }

    /// Ends a session (releases the per-task lock) and closes any turn still open in it.
    pub fn end_session(&mut self, session_id: &str) -> Result<Session> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let s = load_session(&tx, session_id)?;
        if s.ended_at.is_none() {
            let now = now_ms();
            tx.execute("UPDATE sessions SET ended_at = ?2 WHERE id = ?1", params![session_id, now])?;
            tx.execute(
                "UPDATE turns SET ended_at = ?2 WHERE session_id = ?1 AND ended_at IS NULL",
                params![session_id, now],
            )?;
            insert_event(&tx, &self.boot_id, Some(&s.task_id), "session_ended", &json!({ "session_id": session_id }))?;
        }
        let s = load_session(&tx, session_id)?;
        tx.commit()?;
        Ok(s)
    }

    pub fn live_session(&self, task_id: &str) -> Result<Option<Session>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE task_id = ?1 AND ended_at IS NULL"),
                [task_id],
                session_from_row,
            )
            .optional()?)
    }

    pub fn get_session(&self, id: &str) -> Result<Session> {
        load_session(&self.conn, id)
    }

    /// Persists where the transcript tailer is. Not audited: it moves on every poll.
    pub fn set_transcript(&mut self, session_id: &str, path: &str, offset: u64) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let n = tx.execute(
            "UPDATE sessions SET transcript_path = ?2, transcript_offset = ?3 WHERE id = ?1",
            params![session_id, path, offset as i64],
        )?;
        if n == 0 {
            return Err(CoreError::NotFound { kind: "session", id: session_id.to_string() });
        }
        tx.commit()?;
        Ok(())
    }

    /// Opens the next turn of a live session; an ended session is `SessionEnded`.
    pub fn start_turn(&mut self, session_id: &str) -> Result<Turn> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let s = load_session(&tx, session_id)?;
        if s.ended_at.is_some() {
            return Err(CoreError::SessionEnded(session_id.to_string()));
        }
        let idx: i64 =
            tx.query_row("SELECT COALESCE(MAX(idx), 0) + 1 FROM turns WHERE session_id = ?1", [session_id], |r| {
                r.get(0)
            })?;
        let t = Turn { id: new_id(), session_id: session_id.to_string(), idx, started_at: now_ms(), ended_at: None };
        tx.execute(
            "INSERT INTO turns (id, session_id, idx, started_at, ended_at) VALUES (?1, ?2, ?3, ?4, NULL)",
            params![t.id, t.session_id, t.idx, t.started_at],
        )
        .map_err(|e| map_unique(e, || CoreError::DuplicateTurn { session_id: session_id.to_string(), idx }))?;
        insert_event(
            &tx,
            &self.boot_id,
            Some(&s.task_id),
            "turn_started",
            &json!({ "session_id": session_id, "turn_id": t.id, "idx": idx }),
        )?;
        tx.commit()?;
        Ok(t)
    }

    pub fn end_turn(&mut self, turn_id: &str) -> Result<Turn> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let t = tx
            .query_row(
                "SELECT id, session_id, idx, started_at, ended_at FROM turns WHERE id = ?1",
                [turn_id],
                turn_from_row,
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound { kind: "turn", id: turn_id.to_string() })?;
        if t.ended_at.is_none() {
            let task_id = load_session(&tx, &t.session_id)?.task_id;
            tx.execute("UPDATE turns SET ended_at = ?2 WHERE id = ?1", params![turn_id, now_ms()])?;
            insert_event(
                &tx,
                &self.boot_id,
                Some(&task_id),
                "turn_ended",
                &json!({ "turn_id": turn_id, "idx": t.idx }),
            )?;
        }
        let t = tx.query_row(
            "SELECT id, session_id, idx, started_at, ended_at FROM turns WHERE id = ?1",
            [turn_id],
            turn_from_row,
        )?;
        tx.commit()?;
        Ok(t)
    }

    pub fn turns(&self, session_id: &str) -> Result<Vec<Turn>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, idx, started_at, ended_at FROM turns WHERE session_id = ?1 ORDER BY idx",
        )?;
        let rows = stmt.query_map([session_id], turn_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;
    use crate::test_support::TempDir;

    fn task_and_conversation(s: &mut Store) -> (Task, Conversation) {
        let t = s.create_task(sample_task("feat-a")).unwrap();
        let c = s.create_conversation(&t.id).unwrap();
        (t, c)
    }

    #[test]
    fn native_session_id_survives_reopen() {
        let dir = TempDir::new("store-native");
        let path = dir.path().join("m.sqlite");
        let mut s = Store::open(&path).unwrap();
        let (t, c) = task_and_conversation(&mut s);
        s.set_native_session_id(&c.id, "claude-sess-1").unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        let latest = s.latest_conversation(&t.id).unwrap().unwrap();
        assert_eq!(latest.native_session_id.as_deref(), Some("claude-sess-1"));
    }

    #[test]
    fn per_task_lock_allows_one_live_session() {
        let mut s = Store::open_in_memory().unwrap();
        let (t, c) = task_and_conversation(&mut s);
        let first = s.start_session(&t.id, &c.id).unwrap();
        assert!(matches!(s.start_session(&t.id, &c.id), Err(CoreError::TaskBusy(id)) if id == t.id));
        assert_eq!(s.live_session(&t.id).unwrap().unwrap().id, first.id);
        s.end_session(&first.id).unwrap();
        assert!(s.live_session(&t.id).unwrap().is_none());
        let second = s.start_session(&t.id, &c.id).unwrap();
        assert_ne!(second.id, first.id);
    }

    #[test]
    fn unique_index_backs_the_lock_even_without_the_check() {
        let mut s = Store::open_in_memory().unwrap();
        let (t, c) = task_and_conversation(&mut s);
        s.start_session(&t.id, &c.id).unwrap();
        let raw = s.conn.execute(
            "INSERT INTO sessions (id, task_id, conversation_id, started_at) VALUES ('x', ?1, ?2, 0)",
            params![t.id, c.id],
        );
        assert!(raw.is_err());
    }

    #[test]
    fn first_session_activates_the_task_and_archived_tasks_cannot_start() {
        let mut s = Store::open_in_memory().unwrap();
        let (t, c) = task_and_conversation(&mut s);
        let sess = s.start_session(&t.id, &c.id).unwrap();
        assert_eq!(s.get_task(&t.id).unwrap().lifecycle, Lifecycle::Active);
        s.end_session(&sess.id).unwrap();
        s.transition_lifecycle(&t.id, Lifecycle::Archiving).unwrap();
        let err = s.start_session(&t.id, &c.id).unwrap_err();
        assert!(matches!(err, CoreError::InvalidTransition { kind: "session", .. }), "archiving: {err}");
        s.transition_lifecycle(&t.id, Lifecycle::Archived).unwrap();
        let err = s.start_session(&t.id, &c.id).unwrap_err();
        assert!(matches!(err, CoreError::InvalidTransition { kind: "session", .. }), "{err}");
    }

    #[test]
    fn turns_are_numbered_and_closed_by_end_session() {
        let mut s = Store::open_in_memory().unwrap();
        let (t, c) = task_and_conversation(&mut s);
        let sess = s.start_session(&t.id, &c.id).unwrap();
        let t1 = s.start_turn(&sess.id).unwrap();
        assert!(s.end_turn(&t1.id).unwrap().ended_at.is_some());
        let t2 = s.start_turn(&sess.id).unwrap();
        assert_eq!((t1.idx, t2.idx), (1, 2));
        s.end_session(&sess.id).unwrap();
        assert!(s.turns(&sess.id).unwrap().iter().all(|t| t.ended_at.is_some()));
        let kinds: Vec<String> = s.task_events(&t.id).unwrap().into_iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            vec![
                "task_created",
                "conversation_created",
                "lifecycle",
                "session_started",
                "turn_started",
                "turn_ended",
                "turn_started",
                "session_ended"
            ]
        );
    }

    #[test]
    fn transcript_offset_persists() {
        let mut s = Store::open_in_memory().unwrap();
        let (t, c) = task_and_conversation(&mut s);
        let sess = s.start_session(&t.id, &c.id).unwrap();
        s.set_transcript(&sess.id, "/home/u/.claude/projects/x/s.jsonl", 4096).unwrap();
        let got = s.get_session(&sess.id).unwrap();
        assert_eq!(got.transcript_path.as_deref(), Some("/home/u/.claude/projects/x/s.jsonl"));
        assert_eq!(got.transcript_offset, 4096);
        assert!(matches!(s.set_transcript("nope", "/x", 0), Err(CoreError::NotFound { .. })));
    }
}

const PERMISSION_COLUMNS: &str = "id, task_id, session_id, tool, detail, status, created_at, answered_at";

fn permission_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PermissionRequest> {
    Ok(PermissionRequest {
        id: r.get(0)?,
        task_id: r.get(1)?,
        session_id: r.get(2)?,
        tool: r.get(3)?,
        detail: r.get(4)?,
        status: r.get(5)?,
        created_at: r.get(6)?,
        answered_at: r.get(7)?,
    })
}

impl Store {
    /// A pending permission card. Its `detail` (a command, a path, a patch) is stored with
    /// credentials masked ([`crate::redact::redact`]), in the row and in its event: the
    /// live dialog's raw text stays in the daemon's memory only.
    pub fn create_permission_request(
        &mut self,
        session_id: &str,
        tool: &str,
        detail: &str,
    ) -> Result<PermissionRequest> {
        let detail = &crate::redact::redact(detail);
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let s = load_session(&tx, session_id)?;
        if s.ended_at.is_some() {
            return Err(CoreError::SessionEnded(session_id.to_string()));
        }
        let p = PermissionRequest {
            id: new_id(),
            task_id: s.task_id.clone(),
            session_id: session_id.to_string(),
            tool: tool.to_string(),
            detail: detail.to_string(),
            status: PermissionStatus::Pending,
            created_at: now_ms(),
            answered_at: None,
        };
        tx.execute(
            &format!(
                "INSERT INTO permission_requests ({PERMISSION_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)"
            ),
            params![p.id, p.task_id, p.session_id, p.tool, p.detail, p.status, p.created_at],
        )?;
        insert_event(
            &tx,
            &self.boot_id,
            Some(&p.task_id),
            "permission_requested",
            &json!({ "permission_id": p.id, "tool": tool, "detail": detail }),
        )?;
        tx.commit()?;
        Ok(p)
    }

    /// Answers a pending request exactly once. `answer` must be `AllowedOnce` or `Denied`;
    /// there is no "always allow".
    pub fn answer_permission(&mut self, id: &str, answer: PermissionStatus) -> Result<PermissionRequest> {
        self.answer_permission_by(id, answer, None)
    }

    /// [`Store::answer_permission`], recording who answered in `permission_answered`
    /// (`by: "person"` for a person's `permission.answer`; absent when Mirante settled it:
    /// a turn ended, a session died, a newer dialog replaced it). Mining reads only a
    /// person's denials.
    pub fn answer_permission_by(
        &mut self,
        id: &str,
        answer: PermissionStatus,
        by: Option<&str>,
    ) -> Result<PermissionRequest> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let p = tx
            .query_row(
                &format!("SELECT {PERMISSION_COLUMNS} FROM permission_requests WHERE id = ?1"),
                [id],
                permission_from_row,
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound { kind: "permission_request", id: id.to_string() })?;
        let already = || CoreError::InvalidTransition {
            kind: "permission",
            from: p.status.as_str().into(),
            to: answer.as_str().into(),
        };
        if p.status != PermissionStatus::Pending || answer == PermissionStatus::Pending {
            return Err(already());
        }
        // Compare-and-set at the DB level: only a still-pending row can be answered.
        let n = tx.execute(
            "UPDATE permission_requests SET status = ?2, answered_at = ?3 WHERE id = ?1 AND status = 'pending'",
            params![id, answer, now_ms()],
        )?;
        if n == 0 {
            return Err(already());
        }
        insert_event(
            &tx,
            &self.boot_id,
            Some(&p.task_id),
            "permission_answered",
            &match by {
                Some(by) => json!({ "permission_id": id, "answer": answer, "by": by }),
                None => json!({ "permission_id": id, "answer": answer }),
            },
        )?;
        let p = tx.query_row(
            &format!("SELECT {PERMISSION_COLUMNS} FROM permission_requests WHERE id = ?1"),
            [id],
            permission_from_row,
        )?;
        tx.commit()?;
        Ok(p)
    }

    /// Requests of any status whose id is `id` or ends with it (a suffix of at least 4
    /// characters), oldest first.
    pub fn permissions_matching(&self, id: &str) -> Result<Vec<PermissionRequest>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {PERMISSION_COLUMNS} FROM permission_requests
             WHERE id = ?1 OR (length(?1) >= 4 AND substr(id, -length(?1)) = ?1) ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map([id], permission_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn pending_permissions(&self, task_id: &str) -> Result<Vec<PermissionRequest>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {PERMISSION_COLUMNS} FROM permission_requests WHERE task_id = ?1 AND status = 'pending' ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map([task_id], permission_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[cfg(test)]
mod permission_tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn pending_request_survives_restart_and_is_answered_once() {
        let dir = TempDir::new("store-perm");
        let path = dir.path().join("m.sqlite");
        let mut s = Store::open(&path).unwrap();
        let t = s.create_task(sample_task("feat-a")).unwrap();
        let c = s.create_conversation(&t.id).unwrap();
        let sess = s.start_session(&t.id, &c.id).unwrap();
        let p = s.create_permission_request(&sess.id, "Bash", "touch a.txt").unwrap();
        drop(s);

        let mut s = Store::open(&path).unwrap();
        let pending = s.pending_permissions(&t.id).unwrap();
        assert_eq!(pending, vec![p.clone()]);
        let answered = s.answer_permission(&p.id, PermissionStatus::Denied).unwrap();
        assert_eq!(answered.status, PermissionStatus::Denied);
        assert!(answered.answered_at.is_some());
        assert!(s.pending_permissions(&t.id).unwrap().is_empty());
        let again = s.answer_permission(&p.id, PermissionStatus::AllowedOnce).unwrap_err();
        assert!(matches!(again, CoreError::InvalidTransition { kind: "permission", .. }), "{again}");
    }

    #[test]
    fn the_wal_is_bounded_and_truncated_by_maintenance() {
        let dir = TempDir::new("store-wal");
        let path = dir.path().join("m.sqlite");
        let mut s = Store::open(&path).unwrap();
        let limit: i64 = s.conn.query_row("PRAGMA journal_size_limit", [], |r| r.get(0)).unwrap();
        assert_eq!(limit, JOURNAL_SIZE_LIMIT);
        for i in 0..200 {
            s.create_task(sample_task(&format!("feat-{i}"))).unwrap();
        }
        let wal = std::path::PathBuf::from(format!("{}-wal", path.display()));
        assert!(std::fs::metadata(&wal).unwrap().len() > 0);
        s.maintain().unwrap();
        assert_eq!(std::fs::metadata(&wal).unwrap().len(), 0);
    }

    #[test]
    fn a_permission_card_is_stored_without_its_credentials() {
        let mut s = Store::open_in_memory().unwrap();
        let t = s.create_task(sample_task("feat-a")).unwrap();
        let c = s.create_conversation(&t.id).unwrap();
        let sess = s.start_session(&t.id, &c.id).unwrap();
        let token = format!("{}{}", "ghp_", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
        let p = s
            .create_permission_request(&sess.id, "Bash", &format!("git push https://x:{token}@github.com/a/b"))
            .unwrap();
        assert!(!p.detail.contains(&token), "{}", p.detail);
        assert_eq!(s.pending_permissions(&t.id).unwrap()[0].detail, p.detail);
        let ev = s.task_events(&t.id).unwrap();
        assert!(ev.iter().all(|e| !e.payload.to_string().contains(&token)));
    }

    #[test]
    fn permissions_are_found_by_id_or_suffix_whatever_their_status() {
        let mut s = Store::open_in_memory().unwrap();
        let t = s.create_task(sample_task("feat-a")).unwrap();
        let c = s.create_conversation(&t.id).unwrap();
        let sess = s.start_session(&t.id, &c.id).unwrap();
        let p = s.create_permission_request(&sess.id, "Bash", "ls").unwrap();
        s.answer_permission(&p.id, PermissionStatus::Denied).unwrap();
        let by_id = s.permissions_matching(&p.id).unwrap();
        assert_eq!((by_id.len(), by_id[0].status), (1, PermissionStatus::Denied));
        assert_eq!(s.permissions_matching(&p.id[p.id.len() - 6..]).unwrap().len(), 1);
        // Too short for a suffix, or not a match (LIKE wildcards are not special).
        assert!(s.permissions_matching(&p.id[p.id.len() - 3..]).unwrap().is_empty());
        assert!(s.permissions_matching("%%%%").unwrap().is_empty());
    }

    #[test]
    fn pending_is_not_an_answer() {
        let mut s = Store::open_in_memory().unwrap();
        let t = s.create_task(sample_task("feat-a")).unwrap();
        let c = s.create_conversation(&t.id).unwrap();
        let sess = s.start_session(&t.id, &c.id).unwrap();
        let p = s.create_permission_request(&sess.id, "Edit", "src/a.rs").unwrap();
        assert!(s.answer_permission(&p.id, PermissionStatus::Pending).is_err());
        assert_eq!(
            s.answer_permission(&p.id, PermissionStatus::AllowedOnce).unwrap().status,
            PermissionStatus::AllowedOnce
        );
    }
}

#[cfg(test)]
mod hardening_tests {
    use super::*;

    fn setup(s: &mut Store) -> (Task, Conversation, Session) {
        let t = s.create_task(sample_task("feat-a")).unwrap();
        let c = s.create_conversation(&t.id).unwrap();
        let sess = s.start_session(&t.id, &c.id).unwrap();
        (t, c, sess)
    }

    #[test]
    fn unique_violation_is_detected() {
        let s = Store::open_in_memory().unwrap();
        s.conn.execute_batch("CREATE TABLE u (a TEXT UNIQUE); INSERT INTO u VALUES ('x');").unwrap();
        let e = s.conn.execute("INSERT INTO u VALUES ('x')", []).unwrap_err();
        assert!(is_unique_violation(&e));
        let e = s.conn.execute("INSERT INTO nope VALUES (1)", []).unwrap_err();
        assert!(!is_unique_violation(&e));
    }

    #[test]
    fn duplicate_turn_index_maps_to_a_clear_error() {
        let mut s = Store::open_in_memory().unwrap();
        let (_, _, sess) = setup(&mut s);
        let t1 = s.start_turn(&sess.id).unwrap();
        let dup = || CoreError::DuplicateTurn { session_id: sess.id.clone(), idx: t1.idx };
        let e = s
            .conn
            .execute(
                "INSERT INTO turns (id, session_id, idx, started_at) VALUES ('dup', ?1, ?2, 0)",
                params![sess.id, t1.idx],
            )
            .unwrap_err();
        let mapped = map_unique(e, dup);
        assert!(matches!(mapped, CoreError::DuplicateTurn { idx, .. } if idx == t1.idx), "{mapped}");
        // Any other error passes through unchanged.
        let other = s.conn.execute("INSERT INTO nope VALUES (1)", []).unwrap_err();
        assert!(matches!(map_unique(other, dup), CoreError::Sqlite(_)));
    }

    #[test]
    fn start_turn_rejects_an_ended_session() {
        let mut s = Store::open_in_memory().unwrap();
        let (_, _, sess) = setup(&mut s);
        s.end_session(&sess.id).unwrap();
        let err = s.start_turn(&sess.id).unwrap_err();
        assert!(matches!(err, CoreError::SessionEnded(ref id) if *id == sess.id), "{err}");
        assert!(s.turns(&sess.id).unwrap().is_empty());
    }

    /// A database created before migration 0002 (user_version 1) gets the answered-once
    /// trigger on open, and it guards rows answered before the upgrade too.
    #[test]
    fn v1_database_upgrades_and_the_trigger_guards_old_answers() {
        let dir = crate::test_support::TempDir::new("store-v1");
        let path = dir.path().join("m.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0].1).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute_batch(
                "INSERT INTO tasks VALUES ('t', 'x', '/r', '/w', 'b', 'claude', '', '', 'active', 'idle', 0, 0);
                 INSERT INTO conversations VALUES ('c', 't', NULL, 0);
                 INSERT INTO sessions VALUES ('s', 't', 'c', 0, NULL, NULL, 0);
                 INSERT INTO permission_requests VALUES ('p', 't', 's', 'Bash', 'ls', 'denied', 0, 1);",
            )
            .unwrap();
            // Before the upgrade nothing stops a re-answer.
            conn.execute("UPDATE permission_requests SET answered_at = 2 WHERE id = 'p'", []).unwrap();
        }
        let mut s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), MIGRATIONS.last().unwrap().0);
        let raw = s.conn.execute("UPDATE permission_requests SET status = 'allowed_once' WHERE id = 'p'", []);
        assert!(raw.is_err(), "trigger must block re-answering a pre-upgrade row");
        let err = s.answer_permission("p", PermissionStatus::AllowedOnce).unwrap_err();
        assert!(matches!(err, CoreError::InvalidTransition { kind: "permission", .. }), "{err}");
    }

    /// A v2 database (lifecycle CHECK without 'archiving') is rebuilt by 0003: rows and
    /// foreign keys survive, and 'archiving' is accepted.
    #[test]
    fn v2_database_upgrades_to_accept_archiving() {
        let dir = crate::test_support::TempDir::new("store-v2");
        let path = dir.path().join("m.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0].1).unwrap();
            conn.execute_batch(MIGRATIONS[1].1).unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute_batch(
                "INSERT INTO tasks VALUES ('t', 'x', '/r', '/w', 'b', 'claude', 'g', 'n', 'active', 'idle', 5, 6);
                 INSERT INTO conversations VALUES ('c', 't', NULL, 0);
                 INSERT INTO sessions VALUES ('s', 't', 'c', 0, 1, NULL, 0);",
            )
            .unwrap();
            assert!(conn.execute("UPDATE tasks SET lifecycle = 'archiving'", []).is_err());
        }
        let mut s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), MIGRATIONS.last().unwrap().0);
        let t = s.get_task("t").unwrap();
        assert_eq!((t.goal.as_str(), t.notes.as_str(), t.created_at, t.updated_at), ("g", "n", 5, 6));
        assert_eq!(s.transition_lifecycle("t", Lifecycle::Archiving).unwrap().lifecycle, Lifecycle::Archiving);
        let fk: i64 = s.conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 1);
        let dangling = s.conn.execute("INSERT INTO conversations VALUES ('c2', 'no-such-task', NULL, 0)", []);
        assert!(dangling.is_err(), "foreign keys still point at the rebuilt table");
        let broken: Option<String> = s.conn.query_row("PRAGMA foreign_key_check", [], |r| r.get(0)).optional().unwrap();
        assert_eq!(broken, None);
        assert!(s.conn.execute("UPDATE tasks SET lifecycle = 'bogus'", []).is_err());
    }

    /// A v5 database whose ledger reviewed two contents of one slug keeps only the latest
    /// as reviewed after 0006.
    #[test]
    fn v5_ledger_keeps_only_the_latest_review_of_each_slug() {
        let dir = crate::test_support::TempDir::new("store-v5");
        let path = dir.path().join("m.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            for (_, sql) in &MIGRATIONS[..5] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 5).unwrap();
            conn.execute_batch(
                "INSERT INTO dna_reviews VALUES ('r', 'a', 'old', 'accepted', 1);
                 INSERT INTO dna_reviews VALUES ('r', 'a', 'new', 'confirmed', 2);
                 INSERT INTO dna_reviews VALUES ('r', 'b', 'only', 'accepted', 1);",
            )
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert!(!s.dna_is_reviewed("r", "a", "old").unwrap());
        assert!(s.dna_is_reviewed("r", "a", "new").unwrap());
        assert!(s.dna_is_reviewed("r", "b", "only").unwrap());
    }

    /// A v3 database (permission status CHECK without 'allowed_session') is rebuilt by
    /// 0004: rows survive, the answered-once trigger and the index are back, and a
    /// session-wide grant can be recorded.
    #[test]
    fn v3_database_upgrades_to_accept_session_grants() {
        let dir = crate::test_support::TempDir::new("store-v3");
        let path = dir.path().join("m.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            for (_, sql) in &MIGRATIONS[..3] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 3).unwrap();
            conn.execute_batch(
                "INSERT INTO tasks VALUES ('t', 'x', '/r', '/w', 'b', 'codex', '', '', 'active', 'idle', 0, 0);
                 INSERT INTO conversations VALUES ('c', 't', NULL, 0);
                 INSERT INTO sessions VALUES ('s', 't', 'c', 0, NULL, NULL, 0);
                 INSERT INTO permission_requests VALUES ('old', 't', 's', 'command', 'ls', 'denied', 5, 6);
                 INSERT INTO permission_requests VALUES ('p', 't', 's', 'file_change', 'grant', 'pending', 7, NULL);",
            )
            .unwrap();
            assert!(conn
                .execute("UPDATE permission_requests SET status = 'allowed_session' WHERE id = 'p'", [])
                .is_err());
        }
        let mut s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), MIGRATIONS.last().unwrap().0);
        let old = s.permissions_matching("old").unwrap();
        assert_eq!((old[0].status, old[0].created_at, old[0].answered_at), (PermissionStatus::Denied, 5, Some(6)));
        assert_eq!(
            s.answer_permission("p", PermissionStatus::AllowedSession).unwrap().status,
            PermissionStatus::AllowedSession
        );
        assert!(
            s.conn.execute("UPDATE permission_requests SET status = 'denied' WHERE id = 'p'", []).is_err(),
            "answered once"
        );
        let idx: i64 = s
            .conn
            .query_row("SELECT count(*) FROM sqlite_master WHERE name = 'permission_requests_task'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(idx, 1);
        assert!(s.conn.execute("UPDATE permission_requests SET status = 'bogus' WHERE id = 'old'", []).is_err());
        let broken: Option<String> = s.conn.query_row("PRAGMA foreign_key_check", [], |r| r.get(0)).optional().unwrap();
        assert_eq!(broken, None);
    }

    #[test]
    fn start_session_rejects_a_foreign_conversation() {
        let mut s = Store::open_in_memory().unwrap();
        let a = s.create_task(sample_task("feat-a")).unwrap();
        let b = s.create_task(sample_task("feat-b")).unwrap();
        let cb = s.create_conversation(&b.id).unwrap();
        let err = s.start_session(&a.id, &cb.id).unwrap_err();
        assert!(matches!(err, CoreError::ConversationMismatch { .. }), "{err}");
        let err = s.start_session(&a.id, "missing").unwrap_err();
        assert!(matches!(err, CoreError::NotFound { kind: "conversation", .. }), "{err}");
        assert!(s.live_session(&a.id).unwrap().is_none());
    }

    #[test]
    fn permission_request_requires_a_live_session() {
        let mut s = Store::open_in_memory().unwrap();
        let (_, _, sess) = setup(&mut s);
        s.end_session(&sess.id).unwrap();
        let err = s.create_permission_request(&sess.id, "Bash", "ls").unwrap_err();
        assert!(matches!(err, CoreError::SessionEnded(_)), "{err}");
    }

    #[test]
    fn db_refuses_to_change_an_answered_permission() {
        let mut s = Store::open_in_memory().unwrap();
        let (_, _, sess) = setup(&mut s);
        let p = s.create_permission_request(&sess.id, "Bash", "ls").unwrap();
        s.answer_permission(&p.id, PermissionStatus::Denied).unwrap();
        let raw = s.conn.execute("UPDATE permission_requests SET status = 'allowed_once' WHERE id = ?1", [&p.id]);
        assert!(raw.is_err(), "trigger must block re-answering");
        let status: String =
            s.conn.query_row("SELECT status FROM permission_requests WHERE id = ?1", [&p.id], |r| r.get(0)).unwrap();
        assert_eq!(status, "denied");
    }

    #[test]
    fn journal_mode_check() {
        check_journal_mode("wal").unwrap();
        check_journal_mode("memory").unwrap();
        assert!(matches!(check_journal_mode("delete"), Err(CoreError::JournalMode(m)) if m == "delete"));
    }

    #[test]
    fn append_event_and_set_transcript_commit() {
        let mut s = Store::open_in_memory().unwrap();
        let (_, _, sess) = setup(&mut s);
        let e = s.append_event(None, "x", &json!({})).unwrap();
        assert_eq!(s.events_since(e.seq - 1, 10).unwrap().len(), 1);
        s.set_transcript(&sess.id, "/p", 7).unwrap();
        assert_eq!(s.get_session(&sess.id).unwrap().transcript_offset, 7);
    }
}
