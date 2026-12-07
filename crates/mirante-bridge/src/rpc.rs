//! Request/response calls, one short-lived connection each (a 45 s `session.start` must not
//! hold up an `answer` clicked meanwhile). Only methods a person may trigger from the
//! cockpit pass: never `hook.event` (that is the hook's), `daemon.shutdown` or
//! `daemon.kill_orphan` (the CLI's `mirante doctor` covers those), and the two
//! connection-taking methods go through [`crate::stream`] / [`crate::attach`].
use std::path::Path;
use std::time::Duration;

use mirante_ipc::types::method;
use mirante_ipc::{Client, ClientError};
use serde::Serialize;
use serde_json::Value;

pub const ALLOWED: &[&str] = &[
    method::TASK_CREATE,
    method::TASK_LIST,
    method::TASK_GET,
    method::TASK_ARCHIVE,
    method::TASK_EVENTS,
    method::TASK_DIFF,
    method::SESSION_START,
    method::SESSION_RESUME,
    method::SESSION_TRUST,
    method::SESSION_STOP,
    method::SESSION_INTERRUPT,
    method::SESSION_RESIZE,
    method::MESSAGE_SEND,
    // The editable queue (spec §2.4): list, edit, remove, reorder queued messages.
    method::MESSAGE_LIST_QUEUED,
    method::MESSAGE_EDIT,
    method::MESSAGE_REMOVE,
    method::MESSAGE_REORDER,
    method::PERMISSION_LIST,
    method::PERMISSION_ANSWER,
    method::DAEMON_STATUS,
    // The person's auto-resume setting (the daemon allows a person only).
    method::DAEMON_SETTINGS,
    method::SESSION_HIBERNATE,
    method::SESSION_WAKE,
    // Repo memory (DNA). Never `dna.propose`: agents propose through their MCP server and
    // people write notes in their editor; the cockpit only reviews, confirms and retires.
    method::DNA_STATUS,
    method::DNA_ENABLE,
    method::DNA_DISABLE,
    method::DNA_GRAPH,
    method::DNA_SEARCH,
    method::DNA_GET,
    method::DNA_CHECK,
    method::DNA_TASK_CONTEXT,
    method::DNA_PROPOSALS,
    method::DNA_REVIEW,
    method::DNA_NOTE_ACTION,
    // Skills. Never `skill.propose`: agents propose through their `mirante-skills` MCP
    // server. Never `skill.add`: its `dir` is any absolute path the caller names (the CLI's:
    // a person in a terminal); the cockpit re-reviews a changed skill with `skill.rereview`,
    // whose folder the daemon names. Never `skill.may_review` (the CLI's check before
    // prompting). `skill.repo_origin` shows a checkout's pinned and live origins before a
    // person moves it to another client. The daemon still requires a person for every one.
    method::SKILL_TENANTS,
    method::SKILL_LEARN,
    method::SKILL_LIST,
    method::SKILL_GET,
    method::SKILL_TASK_SKILLS,
    method::SKILL_CONFIRM_ORIGIN,
    method::SKILL_LINT,
    method::SKILL_MINE,
    method::SKILL_REREVIEW,
    method::SKILL_REPO_ORIGIN,
    method::SKILL_PROPOSALS,
    method::SKILL_PENDING,
    method::SKILL_REVIEW,
    method::SKILL_ACTION,
    // "+ context" in the dispatch form: a repo's file paths matching a query (never contents).
    method::REPO_FILES,
    // "Where" in the dispatch form: a checkout's branch, its default branch, how many files
    // changed and which in-place task holds it (counts only, never a path or content). A
    // task in place is made with `task.create { place: "in_place" }`; there is no remote
    // device path into the bridge (the cockpit talks to the local daemon only), so nothing
    // else can ask for one.
    method::REPO_STATE,
    // The side pane and quick-open: a task's worktree paths matching a query, and one file
    // of it (the daemon resolves the path inside the task's worktrees by descriptor walk:
    // no symlinks, no `.git`, capped; secrets hidden until revealed).
    method::TASK_FILES,
    method::TASK_FILE,
    // The "Inside Claude" lane: Claude's own agents in a task, read-only (type, description,
    // status, last text; the daemon reads their side transcripts by descriptor walk under
    // the session's transcript directory, assistant text only, redacted).
    method::TASK_SUBAGENTS,
    // Fan-out groups: the composer makes one and its children (`task.create { group }`),
    // the group view reads each child's last answer and diff stat, archives them all or
    // none, and previews then sends a synthesis (agents' answers fenced as data).
    method::GROUP_CREATE,
    method::GROUP_GET,
    method::GROUP_ARCHIVE,
    method::GROUP_SYNTHESIZE,
    // Threads: the person edits a thread's notes and link (against the hash they read;
    // redacted and capped by the daemon), and asks for its summary (deterministic, or their
    // own Claude CLI on a click: headless, tool-less, output shown as text).
    method::TASK_THREAD,
    method::TASK_SUMMARIZE,
    // Agent-initiated sub-tasks: the person turns orchestration on or off for a task, lists
    // what its agent proposed, and approves (with edits) or rejects each one. Never
    // `task.spawn_propose`, `task.children` or `task.child_result`: those are the agent's,
    // through its `mirante-orchestrator` MCP server (the cockpit reads children from its
    // own snapshot).
    method::TASK_ORCHESTRATE,
    method::TASK_SPAWN_PROPOSALS,
    method::TASK_SPAWN_REVIEW,
    // The Brain's "Rules" view: every instruction layer an agent session reads (read-only;
    // the daemon picks the files from the agent's known locations, never a path the caller
    // names, and masks secrets).
    method::RULES_LAYERS,
    // Attachments in the composers: bytes the person pasted (`attachment.put`), a file they
    // dropped or picked (`attachment.import`: unlike `skill.add`'s folder, the daemon copies
    // one regular file, never a symlink, never inside Mirante's home, HAR and text redacted,
    // into the task's attachments folder), and removing one not sent yet.
    method::ATTACHMENT_PUT,
    method::ATTACHMENT_IMPORT,
    method::ATTACHMENT_REMOVE,
    // The person's own shells in the side pane: open one in the task's worktree, resize,
    // close, list. Never `shell.attach`: it takes over the connection and is reached only
    // through the shell's own Tauri command (`shell_attach_open`), like `attach`.
    method::SHELL_OPEN,
    method::SHELL_RESIZE,
    method::SHELL_CLOSE,
    method::SHELL_LIST,
    // The iOS Simulator pane: what is set up, the simulators, boot / shut down (the cockpit
    // confirms), install the pinned serve-sim (the command shown first), the running
    // serve-sims and stopping one. Never `device.stream_start` / `device.stream_stop`: the
    // start hands out serve-sim's port and token, which stay in the bridge
    // ([`crate::device`]), reached through the device's own Tauri commands.
    method::DEVICE_SETUP,
    method::DEVICE_LIST,
    method::DEVICE_BOOT,
    method::DEVICE_SHUTDOWN,
    method::DEVICE_TOOL_INSTALL,
    method::DEVICE_TOOLS,
    method::DEVICE_STOP,
];

/// `session.start` waits for the agent to boot (up to 45 s in the daemon).
pub const CALL_TIMEOUT: Duration = Duration::from_secs(90);

/// What the frontend gets on failure, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BridgeError {
    /// No daemon on the socket (or the connection broke).
    Disconnected { message: String },
    /// The daemon refused: `code` is one of `mirante_ipc::rpc::code`.
    Rpc { code: i64, message: String },
    /// The daemon sent something unexpected.
    Protocol { message: String },
    /// The cockpit may not call this method.
    Forbidden { method: String },
    /// A write to the daemon did not complete in time (the daemon is stalled).
    Timeout { message: String },
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BridgeError::Disconnected { message } => write!(f, "daemon not reachable: {message}"),
            BridgeError::Rpc { code, message } => write!(f, "{message} (code {code})"),
            BridgeError::Protocol { message } => write!(f, "daemon protocol: {message}"),
            BridgeError::Forbidden { method } => write!(f, "{method} is not allowed from the cockpit"),
            BridgeError::Timeout { message } => write!(f, "daemon timed out: {message}"),
        }
    }
}

impl std::error::Error for BridgeError {}

impl From<ClientError> for BridgeError {
    fn from(e: ClientError) -> Self {
        match e {
            ClientError::Io(e) => BridgeError::Disconnected { message: e.to_string() },
            ClientError::Rpc(e) => BridgeError::Rpc { code: e.code, message: e.message },
            ClientError::Protocol(m) => BridgeError::Protocol { message: m },
        }
    }
}

/// One allowlisted call. `params` of `null` is sent as `{}`.
pub fn call(socket: &Path, method: &str, params: Value) -> Result<Value, BridgeError> {
    if !ALLOWED.contains(&method) {
        return Err(BridgeError::Forbidden { method: method.to_string() });
    }
    let params = if params.is_null() { Value::Object(Default::default()) } else { params };
    let mut c = Client::connect(socket).map_err(|e| BridgeError::Disconnected { message: e.to_string() })?;
    c.set_timeout(Some(CALL_TIMEOUT)).map_err(|e| BridgeError::Disconnected { message: e.to_string() })?;
    Ok(c.call(method, params)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{task_json, FakeDaemon};
    use mirante_ipc::rpc::code;
    use mirante_ipc::test_dir::TestDir;
    use serde_json::json;

    #[test]
    fn allowed_calls_reach_the_daemon_and_return_its_json() {
        let d = TestDir::new();
        let fake = FakeDaemon::start(&d.path().join("d.sock"));
        fake.set_tasks(vec![task_json("t1", "/r/app", "feat/a", "claude", "working")]);
        let v = call(&fake.socket, method::TASK_LIST, Value::Null).unwrap();
        assert_eq!(v[0]["branch"], "feat/a");
        assert_eq!(fake.calls(), vec![(method::TASK_LIST.to_string(), json!({}))]);
    }

    #[test]
    fn daemon_errors_keep_their_code() {
        let d = TestDir::new();
        let fake = FakeDaemon::start(&d.path().join("d.sock"));
        let e = call(&fake.socket, method::TASK_GET, json!({"task": "missing"})).unwrap_err();
        assert!(matches!(e, BridgeError::Rpc { code: c, .. } if c == code::NOT_FOUND), "{e:?}");
    }

    /// Task placement (docs/plans/2026-12-07-task-placement.md): `repo.state`, a task's
    /// `place` and a diff's `scope` reach the daemon exactly as the cockpit sent them.
    #[test]
    fn placement_calls_reach_the_daemon_as_sent() {
        let d = TestDir::new();
        let fake = FakeDaemon::start(&d.path().join("d.sock"));
        let state = call(&fake.socket, method::REPO_STATE, json!({"repo": "/r/app"})).unwrap();
        assert_eq!(state["branch"], "feature/checkout");
        let create = json!({"repo": "/r/app", "agent": "claude", "branch": "", "goal": "go on", "place": "in_place"});
        call(&fake.socket, method::TASK_CREATE, create.clone()).unwrap();
        let diff = json!({"task": "t1", "scope": "since_start"});
        call(&fake.socket, method::TASK_DIFF, diff.clone()).unwrap();
        assert_eq!(
            fake.calls(),
            vec![
                (method::REPO_STATE.to_string(), json!({"repo": "/r/app"})),
                (method::TASK_CREATE.to_string(), create),
                (method::TASK_DIFF.to_string(), diff),
            ]
        );
    }

    /// The cockpit's whole reach into the daemon, pinned: widening it must be a deliberate
    /// edit of this list (and of `apps/cockpit/src/security.test.ts`).
    #[test]
    fn the_allowlist_is_exactly_these_methods() {
        let expected = [
            "task.create",
            "task.list",
            "task.get",
            "task.archive",
            "task.events",
            "task.diff",
            "session.start",
            "session.resume",
            "session.trust",
            "session.stop",
            "session.interrupt",
            "session.resize",
            "message.send",
            "message.list_queued",
            "message.edit",
            "message.remove",
            "message.reorder",
            "permission.list",
            "permission.answer",
            "daemon.status",
            "daemon.settings",
            "session.hibernate",
            "session.wake",
            "dna.status",
            "dna.enable",
            "dna.disable",
            "dna.graph",
            "dna.search",
            "dna.get",
            "dna.check",
            "dna.task_context",
            "dna.proposals",
            "dna.review",
            "dna.note_action",
            "skill.tenants",
            "skill.learn",
            "skill.list",
            "skill.get",
            "skill.task_skills",
            "skill.confirm_origin",
            "skill.lint",
            "skill.mine",
            "skill.rereview",
            "skill.repo_origin",
            "skill.proposals",
            "skill.pending",
            "skill.review",
            "skill.action",
            "repo.files",
            "repo.state",
            "task.files",
            "task.file",
            "task.subagents",
            "group.create",
            "group.get",
            "group.archive",
            "group.synthesize",
            "task.thread",
            "task.summarize",
            "task.orchestrate",
            "task.spawn_proposals",
            "task.spawn_review",
            "rules.layers",
            "attachment.put",
            "attachment.import",
            "attachment.remove",
            "shell.open",
            "shell.resize",
            "shell.close",
            "shell.list",
            "device.setup",
            "device.list",
            "device.boot",
            "device.shutdown",
            "device.tool_install",
            "device.tools",
            "device.stop",
        ];
        assert_eq!(ALLOWED, expected);
        assert!(!ALLOWED.contains(&method::SHELL_ATTACH));
        // The stream's port and token never reach page script.
        assert!(!ALLOWED.contains(&method::DEVICE_STREAM_START));
        assert!(!ALLOWED.contains(&method::DEVICE_STREAM_STOP));
    }

    #[test]
    fn methods_outside_the_allowlist_never_reach_the_socket() {
        let d = TestDir::new();
        let fake = FakeDaemon::start(&d.path().join("d.sock"));
        let refused = [
            method::SHELL_ATTACH,
            method::DEVICE_STREAM_START,
            method::DEVICE_STREAM_STOP,
            method::HOOK_EVENT,
            method::DAEMON_SHUTDOWN,
            method::DAEMON_KILL_ORPHAN,
            method::EVENTS_SUBSCRIBE,
            method::ATTACH,
            method::DNA_PROPOSE,
            // Agents propose skills through their MCP server; the CLI asks may_review.
            method::SKILL_PROPOSE,
            method::SKILL_MAY_REVIEW,
            // `skill.add {dir}` reads any absolute path the caller names: the CLI's (a person
            // in a terminal), never the cockpit's, which re-reviews with `skill.rereview`
            // (the daemon names the folder).
            method::SKILL_ADD,
            // Agents propose and read children through their orchestrator MCP server.
            method::TASK_SPAWN_PROPOSE,
            method::TASK_CHILDREN,
            method::TASK_CHILD_RESULT,
            "x.y",
        ];
        for m in refused {
            assert_eq!(call(&fake.socket, m, json!({})), Err(BridgeError::Forbidden { method: m.into() }));
        }
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn no_daemon_is_a_disconnected_error() {
        let d = TestDir::new();
        let e = call(&d.path().join("none.sock"), method::DAEMON_STATUS, json!({})).unwrap_err();
        assert!(matches!(e, BridgeError::Disconnected { .. }), "{e:?}");
        let j = serde_json::to_value(&e).unwrap();
        assert_eq!(j["kind"], "disconnected");
    }
}
