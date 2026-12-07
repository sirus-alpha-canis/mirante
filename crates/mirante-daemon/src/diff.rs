//! `task.diff`: what a task branch changed against its base, read with git. Read-only: it
//! never writes to the repo or the worktree. Uncommitted changes count (the agent may not
//! have committed yet); untracked files are listed by name.
//!
//! The worktree is agent-written: git runs through the hardened runner
//! ([`mirante_core::git`]), diffs never run an external diff driver or textconv, and every
//! output is bounded (the patch and the file lists are streamed and cut, the process killed).
use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use mirante_core::git::Git;
use mirante_core::model::TaskRepo;
use mirante_ipc::types::{DiffFile, DiffStat, RepoDiff, TaskDiff};

/// Largest patch returned; the rest is cut (`truncated: true`).
pub const PATCH_CAP: usize = 512 * 1024;
/// A workspace task's sections share [`PATCH_CAP`], each getting at least this much.
pub const SECTION_PATCH_MIN: usize = 64 * 1024;
/// Most entries in `files` and in `untracked` (`files_truncated: true` past it).
pub const FILES_CAP: usize = 2000;
/// Most bytes read from one file listing (numstat, ls-files) before it is cut.
const LIST_CAP: usize = 4 * 1024 * 1024;
/// Most stderr bytes kept for an error message.
const STDERR_CAP: u64 = 16 * 1024;

/// Options every `git diff` here takes: no external driver, no textconv, no color, no
/// rename detection.
const DIFF_OPTS: &[&str] = &["--no-ext-diff", "--no-textconv", "--no-color", "--no-renames"];

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Git::new(dir).args(args).output().map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// At most `cap` bytes of stdout, and whether there was more. A command with more output
/// is killed and reaped once `cap + 1` bytes are read: nothing past the cap is buffered.
pub fn read_capped(git: &Git, cap: usize) -> Result<(Vec<u8>, bool), String> {
    let mut child =
        git.command().stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("git: {e}"))?;
    let stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut kept = Vec::new();
        if let Some(mut e) = stderr {
            let _ = (&mut e).take(STDERR_CAP).read_to_end(&mut kept);
            let _ = std::io::copy(&mut e, &mut std::io::sink());
        }
        kept
    });
    let mut out = Vec::new();
    let read = child.stdout.take().map(|s| s.take(cap as u64 + 1).read_to_end(&mut out));
    let more = out.len() > cap;
    if more {
        out.truncate(cap);
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| format!("git: {e}"))?;
    let stderr = errors.join().unwrap_or_default();
    if let Some(Err(e)) = read {
        return Err(format!("git: {e}"));
    }
    if !more && !status.success() {
        return Err(format!("git: {} ({status})", String::from_utf8_lossy(&stderr).trim()));
    }
    Ok((out, more))
}

/// The NUL-terminated records of a `-z` listing. When the listing was cut (`cut`), its
/// last record may be partial and is dropped. At most [`FILES_CAP`]; the flag says
/// whether any record was left out.
fn records(bytes: &[u8], cut: bool) -> (Vec<String>, bool) {
    let mut all: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    // The text after the last NUL: empty when whole, possibly partial when cut.
    all.pop();
    let mut out: Vec<String> = all.into_iter().map(|r| String::from_utf8_lossy(r).into_owned()).collect();
    let over = out.len() > FILES_CAP;
    out.truncate(FILES_CAP);
    (out, cut || over)
}

/// `git diff --numstat -z` records (`added\tremoved\tpath`; a rename, when detection is on,
/// is `added\tremoved\t` followed by the source and destination paths as records of their
/// own). A binary file (`-\t-\tpath`) has no counts.
pub fn parse_numstat(records: &[String]) -> Vec<DiffFile> {
    let mut out = Vec::new();
    let mut it = records.iter();
    while let Some(r) = it.next() {
        let mut parts = r.splitn(3, '\t');
        let (Some(a), Some(rm), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let path = match path.is_empty() {
            false => path.to_string(),
            true => match (it.next(), it.next()) {
                (Some(_from), Some(to)) => to.clone(),
                _ => break,
            },
        };
        out.push(DiffFile { path, added: a.parse().ok(), removed: rm.parse().ok() });
    }
    out
}

/// `bytes` as text of at most `cap` bytes, never splitting a character: an incomplete
/// trailing sequence (left by a cut) is dropped, other invalid bytes are replaced.
fn text_within(bytes: Vec<u8>, cap: usize) -> String {
    let mut s = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) if e.utf8_error().error_len().is_none() => {
            let valid = e.utf8_error().valid_up_to();
            let mut b = e.into_bytes();
            b.truncate(valid);
            String::from_utf8_lossy(&b).into_owned()
        }
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    };
    if s.len() > cap {
        let mut cut = cap;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    s
}

/// The `owner/repo` part of a GitHub remote: `git@github.com:o/r.git`,
/// `https://github.com/o/r(.git)`, `ssh://git@github.com/o/r.git`, and the SSH host
/// aliases used for several accounts (`git@github.com-<alias>:o/r.git`). A URL carrying
/// credentials (`https://user:token@github.com/...`) never matches.
fn github_path(remote: &str) -> Option<&str> {
    let host_ok = |h: &str| {
        h == "github.com"
            || h.strip_prefix("github.com-")
                .is_some_and(|a| !a.is_empty() && a.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)))
    };
    if let Some(rest) = remote.strip_prefix("https://github.com/") {
        return Some(rest);
    }
    if let Some(rest) = remote.strip_prefix("ssh://git@") {
        let (host, path) = rest.split_once('/')?;
        return host_ok(host).then_some(path);
    }
    let (host, path) = remote.strip_prefix("git@")?.split_once(':')?;
    host_ok(host).then_some(path)
}

/// GitHub's "open a pull request" page for `branch` against `base`, when `remote` is a
/// GitHub remote ([`github_path`]; an SSH alias maps to `github.com`). Anything else is
/// `None`.
pub fn github_compare_url(remote: &str, base: &str, branch: &str) -> Option<String> {
    let path = github_path(remote)?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut parts = path.split('/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    let safe =
        |s: &str| !matches!(s, "" | "." | "..") && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    if parts.next().is_some() || !safe(owner) || !safe(repo) {
        return None;
    }
    let enc = |s: &str| -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    Some(format!("https://github.com/{owner}/{repo}/compare/{}...{}?expand=1", enc(base), enc(branch)))
}

/// The diff of `worktree` (on `branch`) against its fork point from its base: `base` (the
/// branch the task recorded at creation) when it still resolves, else the repo checkout's
/// current branch, which is what `task.create` started from for an older task (a detached
/// checkout falls back to its commit).
pub fn task_diff(repo: &Path, worktree: &Path, branch: &str, base: Option<&str>) -> Result<TaskDiff, String> {
    task_diff_capped(repo, worktree, branch, base, PATCH_CAP)
}

/// The base a worktree diff forks from: the recorded `stored` branch when it still names a
/// commit, else the checkout's current branch, else its commit.
fn base_of(repo: &Path, stored: Option<&str>) -> Result<String, String> {
    if let Some(b) = stored.filter(|b| !b.is_empty() && !b.starts_with('-')) {
        if git(repo, &["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{b}^{{commit}}")]).is_ok() {
            return Ok(b.to_string());
        }
    }
    match git(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"]) {
        Ok(b) => Ok(b.trim().to_string()),
        Err(_) => Ok(git(repo, &["rev-parse", "HEAD"])?.trim().to_string()),
    }
}

/// The numstat and patch of `git diff <against>` run by `wt` (the patch cut at `cap`):
/// `(files, files cut, patch, patch cut)`.
fn diff_of(wt: Git, against: &[&str], cap: usize) -> Result<(Vec<DiffFile>, bool, String, bool), String> {
    let numstat =
        wt.clone().args(["diff", "--numstat", "-z"]).args(DIFF_OPTS).arg("--end-of-options").args(against).arg("--");
    let (bytes, cut) = read_capped(&numstat, LIST_CAP)?;
    let (recs, files_cut) = records(&bytes, cut);
    let files = parse_numstat(&recs);
    // `--default-prefix`: git's `a/` `b/` whatever `diff.noprefix` / `diff.mnemonicPrefix` say.
    let patch = wt.arg("diff").args(DIFF_OPTS).arg("--default-prefix").arg("--end-of-options").args(against).arg("--");
    let (bytes, truncated) = read_capped(&patch, cap)?;
    Ok((files, files_cut, text_within(bytes, cap), truncated))
}

/// Untracked files of `dir` (not ignored ones), and whether the list was cut.
fn untracked_of(dir: &Path) -> Result<(Vec<String>, bool), String> {
    let others = Git::new(dir).args(["ls-files", "-z", "--others", "--exclude-standard"]);
    let (bytes, cut) = read_capped(&others, LIST_CAP)?;
    Ok(records(&bytes, cut))
}

/// Where an in-place task's snapshot objects go: `objects`, a directory Mirante owns
/// (under its home), with the checkout's own object directory `alternate` read beside it.
/// Nothing is written to the person's repository: a raw LFS or git-crypt file, a big
/// untracked file, lands in Mirante's folder and goes with the task.
#[derive(Debug, Clone)]
pub struct SnapshotStore {
    pub objects: std::path::PathBuf,
    pub alternate: std::path::PathBuf,
}

impl SnapshotStore {
    /// The store for the checkout `dir` writing into `objects` (which must exist).
    pub fn of(dir: &Path, objects: &Path, limit: Duration) -> Result<SnapshotStore, String> {
        let alternate =
            git_within(&Git::new(dir), &["rev-parse", "--path-format=absolute", "--git-path", "objects"], limit)?;
        Ok(SnapshotStore { objects: objects.to_path_buf(), alternate: alternate.trim().into() })
    }

    fn git(&self, dir: &Path) -> Git {
        Git::new(dir).object_store(&self.objects, &self.alternate)
    }
}

/// `git <args>` killed after `limit`; its trimmed stdout.
fn git_within(g: &Git, args: &[&str], limit: Duration) -> Result<String, String> {
    let out = g.clone().args(args).output_timeout(limit).map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The working tree of the checkout `dir` as a tree object, untracked files included
/// (ignored ones not), written through the temporary index `index` (a copy of the
/// checkout's own index, so only changed files are hashed; removed after) into `store`.
/// The checkout's files, index, refs and object store stay as they are. Each git run is
/// killed after `limit`. Filters are not run (hardened git), so an LFS or git-crypt file
/// is hashed as stored on disk.
pub fn snapshot_tree(dir: &Path, store: &SnapshotStore, index: &Path, limit: Duration) -> Result<String, String> {
    let real = git_within(&Git::new(dir), &["rev-parse", "--path-format=absolute", "--git-path", "index"], limit)?;
    let _ = std::fs::remove_file(index);
    if std::fs::copy(&real, index).is_err() {
        let _ = std::fs::remove_file(index);
    }
    let g = store.git(dir).index_file(index);
    let tree = git_within(&g, &["add", "-A", "--", "."], limit).and_then(|_| git_within(&g, &["write-tree"], limit));
    let _ = std::fs::remove_file(index);
    let tree = tree?;
    if !is_oid(&tree) {
        return Err(format!("git write-tree gave {tree:?}"));
    }
    Ok(tree)
}

fn is_oid(s: &str) -> bool {
    s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// An in-place task's diff in its checkout `dir`. `since: None`: the working tree against
/// HEAD, staged and unstaged, untracked files listed. `since: Some((start, now, store))`:
/// the tree snapshot taken at the task's start against `now` (both in `store`), so what was
/// already uncommitted then stays out; files new since then show as added, and `untracked`
/// is empty.
pub fn in_place_diff(dir: &Path, since: Option<(&str, &str, &SnapshotStore)>) -> Result<TaskDiff, String> {
    let (base, merge_base, files, files_cut, patch, truncated, untracked, untracked_cut) = match since {
        None => {
            let head = git(dir, &["rev-parse", "HEAD"])?.trim().to_string();
            let (files, files_cut, patch, truncated) = diff_of(Git::new(dir), &["HEAD"], PATCH_CAP)?;
            let (untracked, untracked_cut) = untracked_of(dir)?;
            ("HEAD".to_string(), head, files, files_cut, patch, truncated, untracked, untracked_cut)
        }
        Some((start, now, store)) => {
            if !is_oid(start) || !is_oid(now) {
                return Err(format!("not a snapshot: {start:?} {now:?}"));
            }
            let (files, files_cut, patch, truncated) = diff_of(store.git(dir), &[start, now], PATCH_CAP)?;
            ("task start".to_string(), start.to_string(), files, files_cut, patch, truncated, Vec::new(), false)
        }
    };
    Ok(TaskDiff {
        base,
        merge_base,
        files,
        untracked,
        files_truncated: files_cut || untracked_cut,
        patch,
        truncated,
        compare_url: None,
        pushed: false,
        ahead: None,
        repos: Vec::new(),
    })
}

/// The counts of an in-place checkout's uncommitted changes (against HEAD).
pub fn in_place_stat(dir: &Path) -> Result<DiffStat, String> {
    stat_against(dir, "HEAD")
}

/// A workspace task's diff: one section per repo (primary first), each patch cut at an
/// equal share of [`PATCH_CAP`] (at least [`SECTION_PATCH_MIN`]). The top-level fields are
/// the primary's, so a client that knows no sections still shows something true. A repo git
/// cannot read fails the whole diff, naming it.
pub fn workspace_diff(repos: &[TaskRepo]) -> Result<TaskDiff, String> {
    let cap = (PATCH_CAP / repos.len().max(1)).max(SECTION_PATCH_MIN);
    let mut sections = Vec::with_capacity(repos.len());
    for r in repos {
        let diff = task_diff_capped(Path::new(&r.repo_path), Path::new(&r.worktree_path), &r.branch, None, cap)
            .map_err(|e| format!("{}: {e}", r.name))?;
        sections.push(RepoDiff { name: r.name.clone(), repo: r.repo_path.clone(), diff });
    }
    let mut top = sections.first().map(|s| s.diff.clone()).ok_or("a workspace task without repos")?;
    top.repos = sections;
    Ok(top)
}

/// The counts of [`task_diff`] without its patch: files changed, lines added and removed
/// (binary files count as files only), untracked files.
pub fn diff_stat(repo: &Path, worktree: &Path, base: Option<&str>) -> Result<DiffStat, String> {
    let base = base_of(repo, base)?;
    let merge_base = git(worktree, &["merge-base", "--end-of-options", "HEAD", &base])?.trim().to_string();
    stat_against(worktree, &merge_base)
}

/// Counts of `git diff <against>` in `worktree`, plus its untracked files.
fn stat_against(worktree: &Path, against: &str) -> Result<DiffStat, String> {
    let wt = Git::new(worktree);
    let numstat =
        wt.clone().args(["diff", "--numstat", "-z"]).args(DIFF_OPTS).args(["--end-of-options", against, "--"]);
    let (bytes, cut) = read_capped(&numstat, LIST_CAP)?;
    let files = parse_numstat(&records(&bytes, cut).0);
    let others = wt.clone().args(["ls-files", "-z", "--others", "--exclude-standard"]);
    let (bytes, cut) = read_capped(&others, LIST_CAP)?;
    Ok(DiffStat {
        files: files.len() as u64,
        added: files.iter().filter_map(|f| f.added).sum(),
        removed: files.iter().filter_map(|f| f.removed).sum(),
        untracked: records(&bytes, cut).0.len() as u64,
    })
}

/// [`diff_stat`] over every repo of a workspace task, summed.
pub fn workspace_stat(repos: &[TaskRepo]) -> Result<DiffStat, String> {
    let mut total = DiffStat::default();
    for r in repos {
        let d = diff_stat(Path::new(&r.repo_path), Path::new(&r.worktree_path), None)
            .map_err(|e| format!("{}: {e}", r.name))?;
        total.files += d.files;
        total.added += d.added;
        total.removed += d.removed;
        total.untracked += d.untracked;
    }
    Ok(total)
}

/// [`task_diff`] with the patch cut at `cap` bytes.
pub fn task_diff_capped(
    repo: &Path,
    worktree: &Path,
    branch: &str,
    base: Option<&str>,
    cap: usize,
) -> Result<TaskDiff, String> {
    let base = base_of(repo, base)?;
    let merge_base = git(worktree, &["merge-base", "--end-of-options", "HEAD", &base])?.trim().to_string();
    let (files, files_cut, patch, truncated) = diff_of(Git::new(worktree), &[merge_base.as_str()], cap)?;
    let (untracked, untracked_cut) = untracked_of(worktree)?;

    let compare_url =
        git(repo, &["remote", "get-url", "origin"]).ok().and_then(|u| github_compare_url(u.trim(), &base, branch));
    let remote_ref = format!("refs/remotes/origin/{branch}");
    let ahead = match git(worktree, &["rev-parse", "--verify", "--quiet", "--end-of-options", &remote_ref]) {
        Ok(_) => git(worktree, &["rev-list", "--count", &format!("{remote_ref}..HEAD")])
            .ok()
            .and_then(|n| n.trim().parse().ok()),
        Err(_) => None,
    };
    Ok(TaskDiff {
        base,
        merge_base,
        files,
        untracked,
        files_truncated: files_cut || untracked_cut,
        patch,
        truncated,
        compare_url,
        pushed: ahead == Some(0),
        ahead,
        repos: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirante_ipc::test_dir::TestDir;

    fn recs(s: &str) -> Vec<String> {
        records(s.as_bytes(), false).0
    }

    #[test]
    fn numstat_records_parse_with_binary_files_uncounted_renames_and_unicode() {
        let numstat =
            ["3\t1\tsrc/a.rs", "-\t-\tlogo.png", "2\t0\t", "old name.rs", "caf\u{e9} \u{fc}.rs", ""].join("\0");
        let files = parse_numstat(&recs(&numstat));
        assert_eq!(
            files,
            vec![
                DiffFile { path: "src/a.rs".into(), added: Some(3), removed: Some(1) },
                DiffFile { path: "logo.png".into(), added: None, removed: None },
                DiffFile { path: "caf\u{e9} \u{fc}.rs".into(), added: Some(2), removed: Some(0) },
            ]
        );
        let odd = parse_numstat(&recs("1\t0\ta\tb\nc.txt\0"));
        assert_eq!(odd[0].path, "a\tb\nc.txt");
    }

    #[test]
    fn listings_drop_a_partial_last_record_and_cap_the_count() {
        assert_eq!(records(b"a\0b\0", false), (vec!["a".into(), "b".into()], false));
        assert_eq!(records(b"a\0b\0par", true), (vec!["a".into(), "b".into()], true));
        let many: Vec<u8> = (0..=FILES_CAP).flat_map(|i| format!("f{i}\0").into_bytes()).collect();
        let (got, cut) = records(&many, false);
        assert_eq!((got.len(), cut), (FILES_CAP, true));
        let exact: Vec<u8> = (0..FILES_CAP).flat_map(|i| format!("f{i}\0").into_bytes()).collect();
        assert!(!records(&exact, false).1);
    }

    #[test]
    fn a_cut_never_splits_a_character() {
        let s = "a\u{e9}".as_bytes().to_vec(); // 61 c3 a9
        assert_eq!(text_within(s[..2].to_vec(), 10), "a");
        assert_eq!(text_within(s.clone(), 2), "a");
        assert_eq!(text_within(s, 3), "a\u{e9}");
    }

    #[test]
    fn a_capped_read_kills_the_process_instead_of_draining_it() {
        let dir = TestDir::new();
        let init = std::process::Command::new("git").arg("-C").arg(dir.path()).args(["init", "-q"]).status();
        assert!(init.unwrap().success());
        // 8 MiB: far more than a pipe buffers, so an unkilled git would block and `wait` hang.
        std::fs::write(dir.path().join("big"), vec![b'x'; 8 << 20]).unwrap();
        let oid = Git::new(dir.path()).args(["hash-object", "-w", "big"]).output().unwrap();
        let oid = String::from_utf8(oid.stdout).unwrap();
        let show = Git::new(dir.path()).args(["cat-file", "blob", oid.trim()]);
        assert_eq!(read_capped(&show, 1024).unwrap(), (vec![b'x'; 1024], true));
        let ls = Git::new(dir.path()).args(["ls-files", "-z", "--others"]);
        assert_eq!(read_capped(&ls, 100).unwrap(), (b"big\0".to_vec(), false));
        let bad = Git::new(dir.path()).args(["rev-parse", "--verify", "nope"]);
        assert!(read_capped(&bad, 10).is_err());
    }

    #[test]
    fn compare_urls_only_for_github_remotes() {
        let want = Some("https://github.com/acme/app/compare/main...feat/x%23y?expand=1".to_string());
        assert_eq!(github_compare_url("git@github.com:acme/app.git", "main", "feat/x#y"), want);
        assert_eq!(github_compare_url("https://github.com/acme/app", "main", "feat/x#y"), want);
        assert_eq!(github_compare_url("ssh://git@github.com/acme/app.git/", "main", "feat/x#y"), want);
        assert_eq!(github_compare_url("git@github.com-personal:acme/app.git", "main", "feat/x#y"), want);
        assert_eq!(github_compare_url("ssh://git@github.com-work/acme/app.git", "main", "feat/x#y"), want);
        assert_eq!(github_compare_url("git@github.com-:acme/app.git", "main", "x"), None);
        assert_eq!(github_compare_url("git@github.company.com:acme/app.git", "main", "x"), None);
        assert_eq!(github_compare_url("git@gitlab.com:acme/app.git", "main", "x"), None);
        assert_eq!(github_compare_url("https://github.com/acme/app/extra", "main", "x"), None);
        assert_eq!(github_compare_url("https://github.com/ac me/app", "main", "x"), None);
        assert_eq!(github_compare_url("https://x-access-token:ghp_x@github.com/a/b.git", "main", "x"), None);
        assert_eq!(github_compare_url("https://github.com/../app", "main", "x"), None);
        assert_eq!(github_compare_url("https://github.com/acme/.", "main", "x"), None);
        assert_eq!(github_compare_url("git@github.com:./..", "main", "x"), None);
    }
}
