//! Process trees: which processes descend from an agent, and ending all of them.
//!
//! A process is named by its pid AND its start time ([`Proc`]): a pid can be reused as soon
//! as its process is reaped, so nothing is ever signaled unless its start time still
//! matches. Agents run as the leader of their own process group (the PTY child calls
//! `setsid`; `codex app-server` is spawned with `process_group(0)`), so one `killpg`
//! reaches every child that stayed in the group; children that moved to another group
//! (`setsid`, `setpgrp`) are found by walking parent links (macOS: `proc_listchildpids`;
//! Linux: `/proc/<pid>/stat`).
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// One process: pid plus start time (µs since the epoch on macOS, clock ticks since boot
/// on Linux). Two values with the same pid and a different start are different processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Proc {
    pub pid: i32,
    pub start: u64,
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};

    /// `SZOMB` from `<sys/proc.h>`: exited, not yet reaped.
    const SZOMB: u32 = 5;

    fn bsdinfo(pid: i32) -> Option<libc::proc_bsdinfo> {
        if pid <= 0 {
            return None;
        }
        // SAFETY: `info` is a plain C struct of the size passed; the kernel fills at most that.
        let mut info: libc::proc_bsdinfo = unsafe { zeroed() };
        let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, &mut info as *mut _ as *mut c_void, size) };
        (n == size && info.pbi_status != SZOMB).then_some(info)
    }

    pub fn start_time(pid: i32) -> Option<u64> {
        bsdinfo(pid).map(|i| i.pbi_start_tvsec * 1_000_000 + i.pbi_start_tvusec)
    }

    pub fn pgid(pid: i32) -> Option<i32> {
        bsdinfo(pid).map(|i| i.pbi_pgid as i32)
    }

    /// `e_tdev`: the controlling terminal's device, `NODEV` (all ones) when there is none.
    pub fn tty(pid: i32) -> Option<u64> {
        bsdinfo(pid).map(|i| i.e_tdev).filter(|d| *d != u32::MAX && *d != 0).map(u64::from)
    }

    pub fn children(pid: i32) -> Vec<i32> {
        list(pid, |pid, buf, bytes| {
            // SAFETY: the buffer holds `bytes` bytes.
            unsafe { libc::proc_listchildpids(pid, buf, bytes) }
        })
    }

    /// (argv, environment) from `KERN_PROCARGS2`.
    pub fn procargs(pid: i32) -> Option<(Vec<String>, Vec<String>)> {
        if pid <= 0 {
            return None;
        }
        let mut max: libc::c_int = 0;
        let mut len = size_of::<libc::c_int>();
        let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
        // SAFETY: `max` is a c_int and its size is passed.
        let r = unsafe {
            libc::sysctl(mib.as_mut_ptr(), 2, &mut max as *mut _ as *mut c_void, &mut len, std::ptr::null_mut(), 0)
        };
        if r != 0 || max <= 0 {
            return None;
        }
        let mut buf = vec![0u8; max as usize];
        let mut len = buf.len();
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        // SAFETY: the buffer has `len` bytes.
        let r = unsafe {
            libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr() as *mut c_void, &mut len, std::ptr::null_mut(), 0)
        };
        if r != 0 {
            return None;
        }
        super::parse_procargs2(&buf[..len])
    }

    pub fn group_members(pgid: i32) -> Vec<i32> {
        list(pgid, |pgid, buf, bytes| {
            // SAFETY: the buffer holds `bytes` bytes.
            unsafe { libc::proc_listpgrppids(pgid, buf, bytes) }
        })
    }

    /// A pid list from a `proc_list*pids` call (which returns a count of pids).
    fn list(id: i32, call: impl Fn(i32, *mut c_void, libc::c_int) -> libc::c_int) -> Vec<i32> {
        if id <= 0 {
            return Vec::new();
        }
        let mut cap = 64usize;
        loop {
            let mut buf = vec![0 as libc::pid_t; cap];
            let bytes = (cap * size_of::<libc::pid_t>()) as libc::c_int;
            let n = call(id, buf.as_mut_ptr() as *mut c_void, bytes);
            if n < 0 {
                return Vec::new();
            }
            let n = n as usize;
            if n < cap {
                buf.truncate(n);
                buf.retain(|p| *p > 0);
                return buf;
            }
            cap *= 4;
        }
    }
}

#[cfg(target_os = "linux")]
mod sys {
    /// (state, ppid, pgid, start) from `/proc/<pid>/stat` (fields 3, 4, 5 and 22).
    fn stat(pid: i32) -> Option<(char, i32, i32, u64)> {
        if pid <= 0 {
            return None;
        }
        let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The command name may contain spaces and parentheses: fields start after the last ')'.
        let rest = &s[s.rfind(')')? + 2..];
        let f: Vec<&str> = rest.split_whitespace().collect();
        let state = f.first()?.chars().next()?;
        Some((state, f.get(1)?.parse().ok()?, f.get(2)?.parse().ok()?, f.get(19)?.parse().ok()?))
    }

    pub fn start_time(pid: i32) -> Option<u64> {
        stat(pid).filter(|s| s.0 != 'Z' && s.0 != 'X').map(|s| s.3)
    }

    pub fn pgid(pid: i32) -> Option<i32> {
        stat(pid).map(|s| s.2)
    }

    /// `tty_nr` (field 7 of `/proc/<pid>/stat`): the controlling terminal's device, 0 when
    /// there is none.
    pub fn tty(pid: i32) -> Option<u64> {
        if pid <= 0 {
            return None;
        }
        let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = &s[s.rfind(')')? + 2..];
        let nr: i64 = rest.split_whitespace().nth(4)?.parse().ok()?;
        (nr > 0).then_some(nr as u64)
    }

    fn all_where(keep: impl Fn((char, i32, i32, u64)) -> bool) -> Vec<i32> {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<i32>().ok())
            .filter(|c| stat(*c).is_some_and(&keep))
            .collect()
    }

    pub fn children(pid: i32) -> Vec<i32> {
        all_where(|s| s.1 == pid)
    }

    pub fn group_members(pgid: i32) -> Vec<i32> {
        all_where(|s| s.2 == pgid)
    }

    fn nul_list(path: String) -> Option<Vec<String>> {
        let raw = std::fs::read(path).ok()?;
        Some(
            raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect(),
        )
    }

    /// (argv, environment) from `/proc/<pid>/cmdline` and `/proc/<pid>/environ`.
    pub fn procargs(pid: i32) -> Option<(Vec<String>, Vec<String>)> {
        if pid <= 0 {
            return None;
        }
        Some((nul_list(format!("/proc/{pid}/cmdline"))?, nul_list(format!("/proc/{pid}/environ"))?))
    }
}

/// `KERN_PROCARGS2` (macOS): `argc` (native i32), the exec path, NUL padding, `argc` argv
/// strings, then the environment strings up to the first empty one (the kernel's own
/// `apple[]` strings follow it). `None` when too short.
pub fn parse_procargs2(buf: &[u8]) -> Option<(Vec<String>, Vec<String>)> {
    let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?).max(0) as usize;
    let body = &buf[4..];
    let body = body.strip_suffix(&[0]).unwrap_or(body);
    let mut strings = body.split(|b| *b == 0).skip(1).skip_while(|s| s.is_empty());
    let lossy = |s: &[u8]| String::from_utf8_lossy(s).into_owned();
    let argv: Vec<String> = strings.by_ref().take(argc).map(lossy).collect();
    let env = strings.take_while(|s| !s.is_empty()).map(lossy).collect();
    Some((argv, env))
}

/// The environment `pid` was started with (`KEY=value` strings): `KERN_PROCARGS2` on macOS,
/// `/proc/<pid>/environ` on Linux. `None` when it cannot be read: gone, another user's, or
/// hidden. macOS hides the environment of Apple platform binaries (`/bin/*`, `/usr/bin/*`:
/// `nc`, `perl`, `python3`, `osascript`…) from other processes, returning argv only, so an
/// empty environment counts as unreadable (every real process has at least `PATH`/`HOME`).
pub fn environ(pid: i32) -> Option<Vec<String>> {
    sys::procargs(pid).map(|(_, env)| env).filter(|env| !env.is_empty())
}

/// The command line `pid` was started with.
pub fn argv(pid: i32) -> Option<Vec<String>> {
    sys::procargs(pid).map(|(argv, _)| argv)
}

/// The process `pid` now (`None`: gone or a zombie).
pub fn proc_of(pid: i32) -> Option<Proc> {
    sys::start_time(pid).map(|start| Proc { pid, start })
}

/// Still running, and still the same process (not a reused pid).
pub fn alive(p: Proc) -> bool {
    sys::start_time(p.pid) == Some(p.start)
}

pub fn pgid(pid: i32) -> Option<i32> {
    sys::pgid(pid)
}

/// The device of `pid`'s controlling terminal (macOS: `e_tdev` of `PROC_PIDTBSDINFO`;
/// Linux: `tty_nr` of `/proc/<pid>/stat`), `None` when it has none or is gone. Compare only
/// values read through this function: the encoding is the kernel's.
pub fn controlling_tty(pid: i32) -> Option<u64> {
    sys::tty(pid)
}

/// Processes whose process group is `pgid` (unverified pids).
pub fn group_members(pgid: i32) -> Vec<i32> {
    sys::group_members(pgid)
}

/// Direct children of `pid` (unverified pids; see [`descendants`]).
pub fn children(pid: i32) -> Vec<i32> {
    sys::children(pid)
}

/// Every live process below `root` (not `root` itself), parents before children. Empty
/// when `root` itself is gone (its pid may name another process now). A child that started
/// before its parent is a reused pid, not a descendant, and is skipped.
pub fn descendants(root: Proc) -> Vec<Proc> {
    let mut out = Vec::new();
    if !alive(root) {
        return out;
    }
    let mut seen = HashSet::from([root.pid]);
    let mut next = vec![root];
    while let Some(parent) = next.pop() {
        for pid in children(parent.pid) {
            let Some(p) = proc_of(pid) else { continue };
            if p.start >= parent.start && seen.insert(pid) {
                out.push(p);
                next.push(p);
            }
        }
    }
    out
}

/// Where signals go. Tests pass a recorder; production uses [`Kill`].
pub trait Signaler: Send + Sync {
    fn signal(&self, pid: i32, sig: i32) -> bool;
    fn signal_group(&self, pgid: i32, sig: i32) -> bool;
}

/// `kill(2)` / `killpg(2)`.
pub struct Kill;

impl Signaler for Kill {
    fn signal(&self, pid: i32, sig: i32) -> bool {
        // SAFETY: plain syscall; `pid` > 0 is checked by the caller.
        pid > 0 && unsafe { libc::kill(pid, sig) } == 0
    }
    fn signal_group(&self, pgid: i32, sig: i32) -> bool {
        // SAFETY: plain syscall; `pgid` > 1 is checked by the caller.
        pgid > 1 && unsafe { libc::killpg(pgid, sig) } == 0
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KillReport {
    /// Processes that got SIGTERM.
    pub terminated: usize,
    /// Processes that needed SIGKILL.
    pub killed: usize,
    /// Still alive after the verify pass (should be empty).
    pub survivors: Vec<Proc>,
}

/// The root's group belongs to the tree (see [`signal_tree`]).
fn group_ours(root: Proc, known: &[Proc], pinned: bool) -> bool {
    root.pid > 1 && (pinned || alive(root) || known.iter().any(|p| alive(*p) && pgid(p.pid) == Some(root.pid)))
}

/// Adds the live members of the root's group, when the group is the tree's: a member
/// nobody walked yet (its parent is gone, the root is a zombie) is then tracked and given
/// the grace period, not just hit by the group signal.
fn adopt_group(root: Proc, known: &mut Vec<Proc>, pinned: bool) {
    if !group_ours(root, known, pinned) {
        return;
    }
    for pid in group_members(root.pid) {
        if let Some(p) = proc_of(pid).filter(|p| p.pid != root.pid && p.pid > 1) {
            if !known.contains(&p) {
                known.push(p);
            }
        }
    }
}

/// Signals `sig` to the root's process group (when the group still provably belongs to
/// this tree: the root is alive, or `pinned`, or a known member is still in it) and to
/// every known process of the tree that is still the same process. Returns how many were
/// alive when it began: the group signal may end them before their own signal (whether it
/// does depends on the scheduler), and they needed this signal all the same.
fn signal_tree(root: Proc, known: &[Proc], pinned: bool, sig: i32, s: &dyn Signaler) -> usize {
    let targets: Vec<Proc> = std::iter::once(&root).chain(known).filter(|p| p.pid > 1 && alive(**p)).copied().collect();
    if group_ours(root, known, pinned) {
        s.signal_group(root.pid, sig);
    }
    for p in &targets {
        // Checked again: a pid that died meanwhile may already be another process's.
        if alive(*p) {
            s.signal(p.pid, sig);
        }
    }
    targets.len()
}

/// Ends `root` and everything below it: SIGTERM to the tree, then up to `grace` for it to
/// exit (the tree is re-walked on every poll, so a process forked meanwhile is caught and
/// told too), then SIGKILL to whatever is left, then a verify pass. Never signals a
/// process that is not (by pid AND start time) part of the tree.
pub fn kill_tree(root: Proc, grace: Duration, s: &dyn Signaler) -> KillReport {
    kill_tree_with(root, &[], false, grace, s)
}

/// [`kill_tree`] for a root that may already have exited: `snapshot` is an earlier walk of
/// its descendants (the ones that left its group are found by nothing else once their
/// parent is gone), each signaled only while it is still the same process (pid AND start
/// time). The group is signaled while it provably belongs to the tree: `root_pinned` (the
/// caller holds the exited root unreaped, so its pid, and with it the group id, cannot be
/// reused) or a snapshot member still in it.
pub fn kill_tree_with(
    root: Proc,
    snapshot: &[Proc],
    root_pinned: bool,
    grace: Duration,
    s: &dyn Signaler,
) -> KillReport {
    let mut known: Vec<Proc> = descendants(root);
    for p in snapshot {
        if *p != root && !known.contains(p) && alive(*p) {
            known.push(*p);
        }
    }
    let pinned = root_pinned && root.pid > 1;
    adopt_group(root, &mut known, pinned);
    let mut report =
        KillReport { terminated: signal_tree(root, &known, pinned, libc::SIGTERM, s), ..Default::default() };
    let deadline = Instant::now() + grace;
    loop {
        // Newly forked processes get SIGTERM too.
        let before = known.len();
        adopt_group(root, &mut known, pinned);
        let mut fresh: Vec<Proc> = known.drain(before..).collect();
        for p in std::iter::once(root).chain(known.clone()) {
            if alive(p) {
                for d in descendants(p) {
                    if !known.contains(&d) {
                        fresh.push(d);
                    }
                }
            }
        }
        for d in fresh {
            if !known.contains(&d) {
                if alive(d) && s.signal(d.pid, libc::SIGTERM) {
                    report.terminated += 1;
                }
                known.push(d);
            }
        }
        let left = !alive(root) && known.iter().all(|p| !alive(*p));
        if left || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    // Hard kill, repeated until nothing new shows up (a dying parent may still fork).
    for _ in 0..5 {
        for p in std::iter::once(root).chain(known.clone()) {
            if alive(p) {
                for d in descendants(p) {
                    if !known.contains(&d) {
                        known.push(d);
                    }
                }
            }
        }
        let n = signal_tree(root, &known, pinned, libc::SIGKILL, s);
        report.killed += n;
        if n == 0 {
            break;
        }
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until && (alive(root) || known.iter().any(|p| alive(*p))) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    report.survivors = std::iter::once(root).chain(known).filter(|p| alive(*p)).collect();
    report
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::process::{Child, Command};
    use std::sync::Mutex;

    #[test]
    fn procargs2_is_argc_exec_path_padding_argv_then_env() {
        let mut buf = 2i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/bin/sleep\0\0\0\0sleep\0\x330\0A=1\0MIRANTE_TASK=t1\0\0ptr_munge=\0");
        let (argv, env) = parse_procargs2(&buf).unwrap();
        assert_eq!(argv, ["sleep", "30"]);
        assert_eq!(env, ["A=1", "MIRANTE_TASK=t1"]);
        assert_eq!(parse_procargs2(&[1, 0]), None);
        // argc larger than what follows: argv is cut, env empty.
        let mut short = 5i32.to_ne_bytes().to_vec();
        short.extend_from_slice(b"/x\0x\0");
        assert_eq!(parse_procargs2(&short), Some((vec!["x".to_string()], Vec::new())));
    }

    /// Not a test: the process [`sleeper`] runs (this test binary, which is not an Apple
    /// platform binary, so its environment is readable on macOS).
    #[test]
    #[ignore = "helper process for the peer tests"]
    fn sleeper_child() {
        if std::env::var_os("MIRANTE_SLEEPER").is_some() {
            // Until the test that spawned it lets go (it kills it when done; a run that died
            // leaves an orphan, which goes too), at most ten minutes: never a fixed span that
            // a slow test on a loaded machine can outlast.
            let parent = std::os::unix::process::parent_id();
            let deadline = Instant::now() + Duration::from_secs(600);
            while std::os::unix::process::parent_id() == parent && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    /// A live process (this test binary, sleeping) with `set` added to and `remove` taken
    /// from this process's environment, in `cwd`.
    pub(crate) fn sleeper(set: &[(&str, &str)], remove: &[&str], cwd: &std::path::Path) -> Child {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "driver::proctree::tests::sleeper_child", "--ignored", "--test-threads=1", "-q"])
            .env("MIRANTE_SLEEPER", "1")
            .current_dir(cwd)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        for k in remove {
            cmd.env_remove(k);
        }
        cmd.envs(set.iter().copied());
        let mut child = cmd.spawn().expect("spawn the sleeper");
        // `spawn` returns once the child called exec, before the kernel shows its new image:
        // for a moment its environment may read empty or stale and its pid may not resolve
        // (seen on loaded CI runners, Linux and macOS). Callers identify it by both, so it
        // is returned only once it shows its own environment.
        let pid = child.id() as i32;
        let deadline = Instant::now() + Duration::from_secs(30);
        while !(proc_of(pid).is_some() && environ(pid).is_some_and(|e| e.iter().any(|v| v == "MIRANTE_SLEEPER=1"))) {
            if let Ok(Some(status)) = child.try_wait() {
                panic!("the sleeper exited at once: {status}");
            }
            assert!(Instant::now() < deadline, "the sleeper never showed its own environment");
            std::thread::sleep(Duration::from_millis(5));
        }
        child
    }

    #[test]
    fn environ_reads_a_child_process_environment() {
        let mut child = sleeper(&[("MIRANTE_PROBE", "here")], &[], std::path::Path::new("/"));
        let env = environ(child.id() as i32).expect("own child's environment is readable");
        assert!(env.iter().any(|v| v == "MIRANTE_PROBE=here"), "{env:?}");
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(environ(-1), None);
    }

    /// macOS hides a platform binary's environment only while System Integrity Protection
    /// is on (the default). GitHub's hosted macOS runners run with it off, and show it.
    #[cfg(target_os = "macos")]
    pub(crate) fn platform_binaries_hide_their_environment() -> bool {
        let out = Command::new("/usr/bin/csrutil").arg("status").output();
        let status = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
        let on = !status.contains("status: disabled");
        if !on {
            eprintln!("skipped: needs System Integrity Protection ({status})");
        }
        on
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_platform_binary_hides_its_environment() {
        if !platform_binaries_hide_their_environment() {
            return;
        }
        let mut child = Command::new("/bin/sleep").arg("30").env("MIRANTE_PROBE", "here").spawn().unwrap();
        assert_eq!(environ(child.id() as i32), None);
        assert_eq!(argv(child.id() as i32).unwrap(), ["/bin/sleep", "30"]);
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Records every signal, then sends it.
    struct Recorder {
        calls: Mutex<Vec<(i32, i32, bool)>>,
    }

    impl Signaler for Recorder {
        fn signal(&self, pid: i32, sig: i32) -> bool {
            self.calls.lock().unwrap().push((pid, sig, false));
            Kill.signal(pid, sig)
        }
        fn signal_group(&self, pgid: i32, sig: i32) -> bool {
            self.calls.lock().unwrap().push((pgid, sig, true));
            Kill.signal_group(pgid, sig)
        }
    }

    /// A [`Recorder`] that lets a group signal land before anything else is sent, as a
    /// scheduler that delivers it at once does (GitHub's macOS runners).
    struct Settling(Recorder);

    impl Signaler for Settling {
        fn signal(&self, pid: i32, sig: i32) -> bool {
            self.0.signal(pid, sig)
        }
        fn signal_group(&self, pgid: i32, sig: i32) -> bool {
            let sent = self.0.signal_group(pgid, sig);
            std::thread::sleep(Duration::from_millis(100));
            sent
        }
    }

    /// A shell in its own process group (like an agent), reaped by a background thread so
    /// it never lingers as a zombie.
    fn spawn_group(script: &str) -> (Proc, std::thread::JoinHandle<()>) {
        use std::os::unix::process::CommandExt;
        let mut child: Child = Command::new("/bin/sh").args(["-c", script]).process_group(0).spawn().unwrap();
        let pid = child.id() as i32;
        let p = proc_of(pid).expect("just started");
        (p, std::thread::spawn(move || drop(child.wait())))
    }

    fn wait_until(what: &str, mut ok: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ok() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_process_without_a_terminal_has_no_controlling_tty() {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("30");
        // SAFETY: setsid is async-signal-safe; the child leaves any terminal.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = cmd.spawn().unwrap();
        assert_eq!(controlling_tty(child.id() as i32), None);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(controlling_tty(-1), None);
    }

    #[test]
    fn a_process_is_its_pid_and_start_time() {
        let me = proc_of(std::process::id() as i32).unwrap();
        assert!(alive(me));
        assert!(!alive(Proc { pid: me.pid, start: me.start + 1 }), "another start time is another process");
        assert_eq!(proc_of(-5), None);
        assert_eq!(proc_of(0), None);
    }

    #[test]
    fn descendants_include_children_that_left_the_group() {
        // The grandchild calls setpgrp: out of the agent's process group, still below it.
        let (root, reaper) = spawn_group("perl -e 'setpgrp(0,0); sleep 30' & sleep 30 & wait");
        wait_until("one descendant in the group and one outside it", || {
            let groups: Vec<Option<i32>> = descendants(root).iter().map(|p| pgid(p.pid)).collect();
            groups.contains(&Some(root.pid)) && groups.iter().any(|g| g.is_some_and(|g| g != root.pid))
        });
        let r = kill_tree(root, Duration::from_secs(2), &Kill);
        assert!(r.survivors.is_empty(), "{r:?}");
        reaper.join().unwrap();
    }

    #[test]
    fn kill_tree_ends_a_tree_that_forks_while_dying_and_ignores_sigterm() {
        let dir = mirante_ipc::test_dir::TestDir::new();
        let pidfile = dir.path().join("forked.pid");
        let (r1, r2) = (dir.path().join("r1"), dir.path().join("r2"));
        // Child 1 ignores SIGTERM. Child 2 forks a new sleeper (in its own group) when told
        // to stop, records its pid, and keeps running. Each says when its trap is set.
        let script = format!(
            "sh -c 'trap \"\" TERM; echo $$ > {r1}; while :; do sleep 0.1; done' & \
             sh -c 'trap \"perl -e \\\"setpgrp(0,0); sleep 60\\\" & echo \\$! > {p}\" TERM; echo $$ > {r2}; while :; do sleep 0.1; done' & \
             wait",
            p = pidfile.display(),
            r1 = r1.display(),
            r2 = r2.display()
        );
        let (root, reaper) = spawn_group(&script);
        let pid_in = |f: &std::path::Path| std::fs::read_to_string(f).ok().and_then(|s| s.trim().parse::<i32>().ok());
        wait_until("both traps set", || pid_in(&r1).is_some() && pid_in(&r2).is_some());
        let (c1, c2) = (pid_in(&r1).unwrap(), pid_in(&r2).unwrap());
        let before = (descendants(root), [c1, c2].map(|c| (proc_of(c), pgid(c))));
        let rec = Settling(Recorder { calls: Mutex::new(Vec::new()) });
        let r = kill_tree(root, Duration::from_millis(800), &rec);
        let rec = rec.0;
        assert!(r.survivors.is_empty(), "{r:?}");
        let calls: Vec<_> =
            rec.calls.lock().unwrap().iter().filter(|(pid, _, _)| [c1, c2, root.pid].contains(pid)).copied().collect();
        assert!(
            r.killed >= 1,
            "the TERM-ignoring child needed SIGKILL: {r:?}; root {root:?}, children {c1} {c2}, before {before:?}, \
             now {:?}, their signals {calls:?}",
            [c1, c2].map(|c| (proc_of(c), pgid(c)))
        );
        let forked: i32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        assert!(proc_of(forked).is_none(), "the child forked during the kill is gone too");
        assert!(rec.calls.lock().unwrap().iter().any(|(pid, _, group)| *pid == forked && !group));
        reaper.join().unwrap();
    }

    #[test]
    fn a_reused_pid_is_never_signaled() {
        let rec = Recorder { calls: Mutex::new(Vec::new()) };
        let me = proc_of(std::process::id() as i32).unwrap();
        // Our own pid with a start time that is not ours: a "reused" pid.
        let stale = Proc { pid: me.pid, start: me.start.wrapping_sub(1) };
        let r = kill_tree(stale, Duration::ZERO, &rec);
        assert!(rec.calls.lock().unwrap().is_empty(), "{:?}", rec.calls.lock().unwrap());
        assert_eq!((r.terminated, r.killed), (0, 0));
        assert!(alive(me));
    }

    #[test]
    fn a_root_that_already_exited_still_has_its_leftovers_ended_from_the_snapshot() {
        let dir = mirante_ipc::test_dir::TestDir::new();
        let pids = dir.path().join("pids");
        // Leaves one child in its group and one that left the group, then exits.
        let script = format!(
            "sleep 60 & echo $! > {p}; perl -e 'setpgrp(0,0); sleep 60' & echo $! >> {p}; sleep 0.5; exit 0",
            p = pids.display()
        );
        let (root, reaper) = spawn_group(&script);
        let mut snapshot = Vec::new();
        wait_until("both children in the snapshot", || {
            snapshot = descendants(root);
            snapshot.len() >= 2
        });
        reaper.join().unwrap();
        assert!(!alive(root));
        let left: Vec<i32> =
            std::fs::read_to_string(&pids).unwrap().lines().filter_map(|l| l.trim().parse().ok()).collect();
        assert!(left.iter().all(|p| proc_of(*p).is_some()), "the children outlive their parent");
        // A plain kill_tree finds nothing below a gone root.
        assert_eq!(kill_tree(root, Duration::ZERO, &Kill).terminated, 0);
        let r = kill_tree_with(root, &snapshot, false, Duration::from_secs(1), &Kill);
        assert!(r.survivors.is_empty(), "{r:?}");
        for p in left {
            wait_until("the leftover gone", || proc_of(p).is_none());
        }
    }

    #[test]
    fn a_pinned_group_is_walked_so_a_child_forked_on_sigterm_is_caught() {
        use std::os::unix::process::CommandExt;
        let dir = mirante_ipc::test_dir::TestDir::new();
        let (pidfile, ready) = (dir.path().join("forked.pid"), dir.path().join("ready"));
        // The root leaves a child in its group and exits at once (a zombie: not reaped yet).
        // On SIGTERM the child forks a sleeper out of the group and keeps running.
        let script = format!(
            "sh -c 'trap \"perl -e \\\"setpgrp(0,0); sleep 60\\\" & echo \\$! > {p}\" TERM; touch {r}; while :; do sleep 0.1; done' & exit 0",
            p = pidfile.display(),
            r = ready.display()
        );
        let mut child = Command::new("/bin/sh").args(["-c", &script]).process_group(0).spawn().unwrap();
        let root = proc_of(child.id() as i32).expect("just started");
        wait_until("the trap set", || ready.exists());
        // Nothing walked it before: the snapshot is empty.
        let r = kill_tree_with(root, &[], true, Duration::from_secs(1), &Kill);
        assert!(r.survivors.is_empty(), "{r:?}");
        let forked: i32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        wait_until("the sleeper forked on SIGTERM gone", || proc_of(forked).is_none());
        child.wait().unwrap();
    }
}
