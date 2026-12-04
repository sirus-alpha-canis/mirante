//! `device.*`: the iOS Simulator beside a task (the cockpit's side pane Device), streamed
//! by serve-sim (Apache-2.0, run as a separate program, never bundled). A person only (see
//! [`crate::access`]); agents get nothing.
//!
//! - **simctl** runs through [`run_capped`]: `xcrun` by absolute path, no shell, a cleared
//!   environment, a timeout and a capped output. A udid must have the UUID shape and be in
//!   `simctl list devices available`.
//! - **serve-sim** is the pinned [`SERVE_SIM_VERSION`], only from Mirante's tools folder
//!   (`<home>/tools`, installed only by `device.tool_install` on a click: `npm ci` of an
//!   embedded lockfile, [`TREE`], that pins every package's version and integrity, with no
//!   config file of the person's and the public registry; each start re-checks the
//!   installed tree, [`verify_install`]). A global install is never used. It runs as
//!   `node <cli> --no-preview -q -p <port> <udid>`, never `--detach`, never `--allow-exec`; its auth token (32 random bytes) goes
//!   in `SERVE_SIM_AUTH_TOKEN`, not on the command line; the environment is cleared to
//!   `HOME`, a minimal `PATH`, `TMPDIR=<home>/sim/tmp` (0700) and `SERVE_SIM_CONTROL=0`. It
//!   must answer on 127.0.0.1 and not on the machine's LAN addresses, else it is killed.
//! - **Lifecycle**: one serve-sim per device, shared by the streams that view it; the last
//!   stream's stop leaves it running [`STREAM_GRACE`] more (a tab switched back finds it),
//!   then it is killed with everything it started. Archiving a task lets go of its streams;
//!   daemon shutdown kills every serve-sim. A device is never shut down without the
//!   person's click (`device.shutdown`).
//!   Starting one does not hold the registry lock: the device is reserved while serve-sim
//!   starts, and other starters for it wait and share the outcome.
//! - serve-sim trusts loopback callers without the token (its `request-trust.ts`): another
//!   local process can reach the port. Agents can already run `xcrun simctl` themselves, so
//!   this adds no privilege. The token (read from `SERVE_SIM_AUTH_TOKEN` by its
//!   `resolveAuthToken`, 0.1.49 source) guards its HTTP routes off-box only.
//! - **Web pages** (0.1.49 source, desk-read): its HTTP responses carry no
//!   `Access-Control-Allow-Origin`, so a page cannot read the MJPEG stream; but its
//!   WebSocket upgrade (`/helper/<udid>/ws`, input) checks neither `Origin` nor trust nor
//!   token, so a page in the person's browser that finds the random port could send touches
//!   and keys while serve-sim runs. Not patched (serve-sim is run as is); exposure is kept
//!   short instead: it runs only while viewed plus [`STREAM_GRACE`] (10 s).
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mirante_core::model::Lifecycle;
use mirante_core::safedir::SafeDir;
use mirante_ipc::types::{
    DeviceSetup, DeviceStreamGrant, DeviceStreamStart, DeviceView, ServeSimFound, ToolFound, ToolView,
};
use serde::Deserialize;
use serde_json::Value;

use super::{Hub, HubError, Result};
use crate::driver::proctree::{self, Proc};

/// The serve-sim release Mirante runs (read and pinned in the side-pane plan's spike S1).
pub const SERVE_SIM_VERSION: &str = "0.1.49";
/// Its npm tarball's integrity, as the registry publishes it.
pub const SERVE_SIM_INTEGRITY: &str =
    "sha512-Q2SC29YDY30+qrfNA7Auv4etGqe++FYT3bionmpnKi3kd1xgisI/ohSyrrLqD9N5UsBMXjITcVecxMCQAV5sgg==";
/// The registry `device.tool_install` fetches from (never the person's configured one).
pub const REGISTRY: &str = "https://registry.npmjs.org/";

/// One package of serve-sim's pinned tree: what it is, and the edges npm needs to keep it
/// (a lockfile entry without them would be pruned as extraneous).
pub struct Locked {
    pub name: &'static str,
    pub version: &'static str,
    /// The tarball's `sha512-` integrity, as the registry publishes it.
    pub integrity: &'static str,
    /// Reached only through peer dependencies (npm installs non-optional peers).
    pub peer: bool,
    pub deps: &'static [(&'static str, &'static str)],
    pub peers: &'static [(&'static str, &'static str)],
    pub optional_peers: &'static [&'static str],
    pub bin: &'static [(&'static str, &'static str)],
    pub node: Option<&'static str>,
}

/// serve-sim [`SERVE_SIM_VERSION`] and its whole dependency tree, every version exact and
/// every tarball's integrity pinned (read from registry.npmjs.org on 2026-11-28; nothing
/// installed to get them). `device.tool_install` writes it as `package-lock.json` and runs
/// `npm ci`, which installs exactly this or fails; afterwards each installed package is
/// checked against it ([`verify_install`]). React, react-dom (and its scheduler) and
/// TypeScript are non-optional peers of serve-sim's dependencies, which npm installs too.
pub const TREE: &[Locked] = &[
    Locked {
        name: "serve-sim",
        version: SERVE_SIM_VERSION,
        integrity: SERVE_SIM_INTEGRITY,
        peer: false,
        deps: &[("inspect-webkit", "^0.0.5"), ("sonner", "^2.0.7"), ("ws", "^8.21.0")],
        peers: &[],
        optional_peers: &[],
        bin: &[("serve-sim", "dist/serve-sim.js")],
        node: Some(">=20"),
    },
    Locked {
        name: "inspect-webkit",
        version: "0.0.5",
        integrity: "sha512-584wP/2nJO1LX74nqHP2j0tQzlK9ZTi+D0Z9qeLQjtUR/LCMXQHGX8M0vrsqBwTeGakF7q5GMFpg81nxUYlCvw==",
        peer: false,
        deps: &[],
        peers: &[("typescript", "^5")],
        optional_peers: &[],
        bin: &[("inspect-webkit", "dist/cli.js")],
        node: None,
    },
    Locked {
        name: "react",
        version: "19.3.1",
        integrity: "sha512-QNhWdt7nrgVWWQG58QuGsAR3jv3Hbe4mb4vz7w2csnHavciZJgda1CPNaldF6eVxv90ud3jUXpKlHL69gO38yw==",
        peer: true,
        deps: &[],
        peers: &[],
        optional_peers: &[],
        bin: &[],
        node: Some(">=0.10.0"),
    },
    Locked {
        name: "react-dom",
        version: "19.3.1",
        integrity: "sha512-Y0bARz53lhEC1NMCASs0/j+faB/zqt3R8hpvg1e8+61ZVJ4UL0UdC4cBbXfZMcIuhrfgeILTLe+ZeBCavQPtKQ==",
        peer: true,
        deps: &[("scheduler", "^0.28.0")],
        peers: &[("react", "^19.3.1")],
        optional_peers: &[],
        bin: &[],
        node: None,
    },
    Locked {
        name: "scheduler",
        version: "0.28.0",
        integrity: "sha512-juorfCmIkIw8tT+p5BXSm6PJjQF/ycEYmKyzURCIt/RaZIhL+PulbQ9Yu2z1HdOJDdqDTlxA1+xKBmHXJsczAw==",
        peer: true,
        deps: &[],
        peers: &[],
        optional_peers: &[],
        bin: &[],
        node: None,
    },
    Locked {
        name: "sonner",
        version: "2.0.8",
        integrity: "sha512-UM/ByIoFra8yzV75n1o0Puu0bw5U/9UNnDacrJNspekBewIfsQ3D6ez1nvlWpt7aTsO6rujQtifBpycwIivqlg==",
        peer: false,
        deps: &[],
        peers: &[
            ("@types/react", "^18.0.0 || ^19.0.0"),
            ("react", "^18.0.0 || ^19.0.0 || ^19.0.0-rc"),
            ("react-dom", "^18.0.0 || ^19.0.0 || ^19.0.0-rc"),
        ],
        optional_peers: &["@types/react"],
        bin: &[],
        node: None,
    },
    Locked {
        name: "typescript",
        version: "5.9.3",
        integrity: "sha512-jl1vZzPDinLr9eUt3J/t7V6FgNEw9QjvBPdysz9KfQDD41fQrC2Y4vKQdiaUpFT4bXlb1RHhLpp8wtm6M5TgSw==",
        peer: true,
        deps: &[],
        peers: &[],
        optional_peers: &[],
        bin: &[("tsc", "bin/tsc"), ("tsserver", "bin/tsserver")],
        node: Some(">=14.17"),
    },
    Locked {
        name: "ws",
        version: "8.23.1",
        integrity: "sha512-1rzWDSN0NOi3tpwgHsQExjWRoKUGtjCkJ2gZRaaRtzhYLboMytOI9pj9PU7yCgY37auqdd4OyLofZDbkeuZmPA==",
        peer: false,
        deps: &[],
        peers: &[("bufferutil", "^4.0.1"), ("utf-8-validate", ">=5.0.2")],
        optional_peers: &["bufferutil", "utf-8-validate"],
        bin: &[],
        node: Some(">=10.0.0"),
    },
];

/// The tools folder's own package name.
const ROOT_NAME: &str = "mirante-tools";

fn pairs(p: &[(&str, &str)]) -> Value {
    Value::Object(p.iter().map(|(k, v)| (k.to_string(), Value::String(v.to_string()))).collect())
}

/// The tools folder's `package.json`: serve-sim, exact.
pub fn package_json() -> Value {
    serde_json::json!({
        "name": ROOT_NAME,
        "private": true,
        "dependencies": { "serve-sim": SERVE_SIM_VERSION },
    })
}

/// [`TREE`] as an npm `package-lock.json` (lockfile version 3).
pub fn package_lock() -> Value {
    let mut packages = serde_json::Map::new();
    packages.insert(
        String::new(),
        serde_json::json!({ "name": ROOT_NAME, "dependencies": { "serve-sim": SERVE_SIM_VERSION } }),
    );
    for p in TREE {
        let mut e = serde_json::Map::new();
        e.insert("version".into(), p.version.into());
        e.insert("resolved".into(), format!("{REGISTRY}{0}/-/{0}-{1}.tgz", p.name, p.version).into());
        e.insert("integrity".into(), p.integrity.into());
        if p.peer {
            e.insert("peer".into(), true.into());
        }
        if !p.deps.is_empty() {
            e.insert("dependencies".into(), pairs(p.deps));
        }
        if !p.bin.is_empty() {
            e.insert("bin".into(), pairs(p.bin));
        }
        if let Some(n) = p.node {
            e.insert("engines".into(), serde_json::json!({ "node": n }));
        }
        if !p.peers.is_empty() {
            e.insert("peerDependencies".into(), pairs(p.peers));
        }
        if !p.optional_peers.is_empty() {
            let meta = p.optional_peers.iter().map(|n| (n.to_string(), serde_json::json!({ "optional": true })));
            e.insert("peerDependenciesMeta".into(), Value::Object(meta.collect()));
        }
        packages.insert(format!("node_modules/{}", p.name), Value::Object(e));
    }
    serde_json::json!({ "name": ROOT_NAME, "lockfileVersion": 3, "requires": true, "packages": packages })
}

fn read_json(path: &Path, max: u64) -> Option<Value> {
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(max).read_to_end(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

/// Ok when `prefix/node_modules` holds exactly [`TREE`]: each package a real folder (not
/// a link) whose `package.json` names its name and version, nothing else installed (no
/// extra package, no nested `node_modules`), npm's own record of what it installed
/// (`node_modules/.package-lock.json`) naming each pinned version and integrity, and
/// serve-sim's entry point present.
pub fn verify_install(prefix: &Path) -> std::result::Result<(), String> {
    let nm = prefix.join("node_modules");
    for p in TREE {
        let dir = nm.join(p.name);
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return Err(format!("{} is not installed", p.name));
        }
        let pj = read_json(&dir.join("package.json"), 256 * 1024);
        let field = |k: &str| pj.as_ref().and_then(|v| v.get(k)?.as_str().map(str::to_string));
        let (name, version) = (field("name"), field("version"));
        if name.as_deref() != Some(p.name) || version.as_deref() != Some(p.version) {
            return Err(format!("installed {} is {name:?} {version:?}, not {}", p.name, p.version));
        }
        if std::fs::symlink_metadata(dir.join("node_modules")).is_ok() {
            return Err(format!("{} has a node_modules of its own", p.name));
        }
    }
    let mut seen = Vec::new();
    for e in std::fs::read_dir(&nm).map_err(|e| format!("node_modules: {e}"))? {
        let e = e.map_err(|e| e.to_string())?;
        let n = e.file_name().to_string_lossy().into_owned();
        if n == ".bin" || n == ".package-lock.json" {
            continue;
        }
        if n.starts_with('@') {
            for s in std::fs::read_dir(e.path()).map_err(|e| e.to_string())? {
                seen.push(format!("{n}/{}", s.map_err(|e| e.to_string())?.file_name().to_string_lossy()));
            }
        } else {
            seen.push(n);
        }
    }
    if let Some(extra) = seen.iter().find(|n| !TREE.iter().any(|p| p.name == n.as_str())) {
        return Err(format!("npm installed {extra}, which is not in serve-sim's pinned tree"));
    }
    let hidden = read_json(&nm.join(".package-lock.json"), MAX_OUT as u64)
        .ok_or_else(|| "npm left no record of what it installed".to_string())?;
    for p in TREE {
        let e = hidden.get("packages").and_then(|ps| ps.get(format!("node_modules/{}", p.name)));
        let got = e.and_then(|e| e.get("integrity")).and_then(Value::as_str);
        if got != Some(p.integrity) || e.and_then(|e| e.get("version")).and_then(Value::as_str) != Some(p.version) {
            return Err(format!("{}'s integrity {got:?} is not the pinned one", p.name));
        }
    }
    if !serve_sim_cli(&nm.join("serve-sim")).is_file() {
        return Err("serve-sim's dist/serve-sim.js is missing".into());
    }
    Ok(())
}

/// How long a serve-sim nobody views keeps running.
/// Short: serve-sim's control WebSocket checks no `Origin` (see the module notes), so a
/// running serve-sim is reachable from a web page while it runs; the less it runs unviewed,
/// the better. Long enough for a tab switched away and back.
pub const STREAM_GRACE: Duration = Duration::from_secs(10);
/// The oldest Node serve-sim runs on.
pub const NODE_MAJOR: u32 = 20;
/// A simctl list or a version check.
const QUICK: Duration = Duration::from_secs(20);
/// `simctl boot` / `shutdown` (a cold boot takes a while).
const BOOT: Duration = Duration::from_secs(180);
/// `npm install`.
const INSTALL: Duration = Duration::from_secs(300);
/// serve-sim's start line.
const START: Duration = Duration::from_secs(30);
/// Most output read from a helper program.
const MAX_OUT: usize = 8 * 1024 * 1024;
/// SIGTERM → SIGKILL grace when serve-sim is stopped.
const KILL_GRACE: Duration = Duration::from_millis(500);
/// The minimal `PATH` beside node's own folder.
const BASE_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// The programs the device surface runs. [`DeviceTools::detect`] finds them; tests set fakes
/// ([`Hub::set_device_tools`]).
#[derive(Debug, Clone)]
pub struct DeviceTools {
    pub xcrun: PathBuf,
    /// `node`, when found.
    pub node: Option<PathBuf>,
    /// `npm`, when found (beside node).
    pub npm: Option<PathBuf>,
    pub arm64: bool,
}

impl DeviceTools {
    /// `/usr/bin/xcrun`, and `node` / `npm` from the daemon's `PATH` or the usual install
    /// places (Homebrew, `/usr/local`).
    pub fn detect() -> DeviceTools {
        let mut dirs: Vec<PathBuf> =
            std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        for d in ["/opt/homebrew/bin", "/usr/local/bin"] {
            dirs.push(PathBuf::from(d));
        }
        let find = |name: &str| dirs.iter().filter(|d| d.is_absolute()).map(|d| d.join(name)).find(|p| p.is_file());
        let node = find("node");
        let npm = node.as_ref().and_then(|n| n.parent()).map(|d| d.join("npm")).filter(|p| p.is_file());
        DeviceTools { xcrun: PathBuf::from("/usr/bin/xcrun"), node, npm, arm64: std::env::consts::ARCH == "aarch64" }
    }

    fn node_dir(&self) -> Option<PathBuf> {
        self.node.as_ref().and_then(|n| n.parent()).map(Path::to_path_buf)
    }

    /// `PATH` for what the device surface runs: node's folder, then the system's.
    fn path(&self) -> String {
        match self.node_dir() {
            Some(d) => format!("{}:{BASE_PATH}", d.display()),
            None => BASE_PATH.to_string(),
        }
    }
}

/// A running serve-sim.
struct Server {
    child: Child,
    root: Option<Proc>,
    port: u16,
    token: String,
    /// When its last stream stopped (`None` while viewed).
    idle_since: Option<Instant>,
    /// Bumped each time it goes idle: a grace timer acts only on its own generation.
    gen: u64,
}

impl Server {
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn kill(mut self) {
        if let Some(root) = self.root {
            proctree::kill_tree_with(root, &[], false, KILL_GRACE, &proctree::Kill);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct StreamRef {
    udid: String,
    task: Option<String>,
}

/// A serve-sim being started (the registry is not locked meanwhile): other starters for
/// the same device wait on it and share its outcome; a stop, a shutdown or a device
/// shutdown meanwhile cancels it (the starter kills what it started).
#[derive(Default)]
struct Starting {
    done: Mutex<Option<std::result::Result<(), String>>>,
    ready: std::sync::Condvar,
    cancelled: std::sync::atomic::AtomicBool,
}

impl Starting {
    fn finish(&self, r: std::result::Result<(), String>) {
        let mut d = self.done.lock().unwrap_or_else(|e| e.into_inner());
        d.get_or_insert(r);
        self.ready.notify_all();
    }

    fn wait(&self) -> std::result::Result<(), String> {
        let mut d = self.done.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(r) = &*d {
                return r.clone();
            }
            d = self.ready.wait(d).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// The reservation of a device being started: whatever happens to the starter (an error,
/// a panic), it leaves the registry and its waiters get an outcome.
struct Reservation<'a> {
    reg: &'a Shared,
    udid: String,
    st: Arc<Starting>,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut reg = lock(self.reg);
        if reg.starting.get(&self.udid).is_some_and(|s| Arc::ptr_eq(s, &self.st)) {
            reg.starting.remove(&self.udid);
        }
        drop(reg);
        self.st.finish(Err("serve-sim did not start".into()));
    }
}

/// serve-sims by device, and the streams that view them.
pub(crate) struct Registry {
    servers: HashMap<String, Server>,
    streams: HashMap<String, StreamRef>,
    /// Devices whose serve-sim is being started.
    starting: HashMap<String, Arc<Starting>>,
    /// Tests: runs after `device.stream_start`'s task check (an archive can begin there).
    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    pub(crate) after_check: Option<Box<dyn FnOnce(&Hub) + Send>>,
    /// Tests: fake programs (else [`DeviceTools::detect`] per call).
    pub(crate) tools: Option<DeviceTools>,
    /// How long an unviewed serve-sim keeps running ([`STREAM_GRACE`]; tests shorten it).
    pub(crate) grace: Duration,
    /// A `device.tool_install` runs (one at a time).
    pub(crate) installing: bool,
}

impl Default for Registry {
    fn default() -> Self {
        Registry {
            servers: HashMap::new(),
            streams: HashMap::new(),
            starting: HashMap::new(),
            #[cfg(test)]
            after_check: None,
            tools: None,
            grace: STREAM_GRACE,
            installing: false,
        }
    }
}

impl Registry {
    fn prune(&mut self) {
        let dead: Vec<String> = self.servers.iter_mut().filter_map(|(u, s)| (!s.alive()).then(|| u.clone())).collect();
        for u in dead {
            if let Some(s) = self.servers.remove(&u) {
                s.kill();
            }
            self.streams.retain(|_, r| r.udid != u);
        }
    }

    /// The device's serve-sim goes idle when no stream views it; a timer kills it after
    /// the grace period unless a stream came back meanwhile.
    fn release(&mut self, udid: &str, reg: &Arc<Mutex<Registry>>) {
        if self.streams.values().any(|r| r.udid == udid) {
            return;
        }
        let grace = self.grace;
        let Some(s) = self.servers.get_mut(udid) else { return };
        s.gen += 1;
        s.idle_since = Some(Instant::now());
        let gen = s.gen;
        let (reg, udid) = (Arc::clone(reg), udid.to_string());
        std::thread::spawn(move || {
            std::thread::sleep(grace);
            let gone = {
                let mut r = lock(&reg);
                let idle = r.servers.get(&udid).is_some_and(|s| s.gen == gen && s.idle_since.is_some());
                if idle {
                    r.servers.remove(&udid)
                } else {
                    None
                }
            };
            if let Some(s) = gone {
                s.kill();
            }
        });
    }
}

fn lock(r: &Mutex<Registry>) -> MutexGuard<'_, Registry> {
    r.lock().unwrap_or_else(|e| e.into_inner())
}

/// A program's stdout, or why it failed: run without a shell, with exactly `env`, killed
/// after `limit`, its output capped at [`MAX_OUT`].
pub fn run_capped(program: &Path, args: &[&str], env: &[(&str, String)], limit: Duration) -> std::io::Result<Vec<u8>> {
    let mut cmd = Command::new(program);
    cmd.args(args).env_clear().stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn()?;
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(r) = r {
                let _ = r.take(MAX_OUT as u64 + 1).read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.stdout.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if Instant::now() >= deadline {
            // SAFETY: plain syscall on the group the child leads (`process_group(0)`).
            unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("{} took longer than {limit:?}", program.display()),
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    if stdout.len() > MAX_OUT {
        return Err(std::io::Error::other(format!("{} printed more than {MAX_OUT} bytes", program.display())));
    }
    if !status.success() {
        let tail = String::from_utf8_lossy(&stderr[stderr.len().saturating_sub(2000)..]).trim().to_string();
        return Err(std::io::Error::other(format!("{} failed ({status}): {tail}", program.display())));
    }
    Ok(stdout)
}

/// A simulator udid: `8-4-4-4-12` hex digits, upper case as simctl prints them.
pub fn udid_shaped(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)))
}

#[derive(Deserialize)]
struct SimDevice {
    udid: String,
    name: String,
    state: String,
    #[serde(default = "yes", rename = "isAvailable")]
    is_available: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct SimRuntime {
    identifier: String,
    name: String,
    #[serde(default)]
    platform: Option<String>,
    #[serde(default = "yes", rename = "isAvailable")]
    is_available: bool,
}

fn is_ios(identifier: &str, platform: Option<&str>) -> bool {
    match platform {
        Some(p) => p == "iOS",
        None => identifier.rsplit('.').next().is_some_and(|r| r.starts_with("iOS-")),
    }
}

/// `simctl list runtimes --json`: the available iOS runtimes, identifier → name.
pub fn parse_runtimes(json: &[u8]) -> std::result::Result<HashMap<String, String>, String> {
    #[derive(Deserialize)]
    struct L {
        runtimes: Vec<SimRuntime>,
    }
    let l: L = serde_json::from_slice(json).map_err(|e| format!("simctl runtimes: {e}"))?;
    Ok(l.runtimes
        .into_iter()
        .filter(|r| r.is_available && is_ios(&r.identifier, r.platform.as_deref()))
        .map(|r| (r.identifier, r.name))
        .collect())
}

/// `simctl list devices available --json`: the iOS simulators, by runtime name (newest
/// first), then name. A runtime missing from `runtimes` is named from its identifier.
pub fn parse_devices(json: &[u8], runtimes: &HashMap<String, String>) -> std::result::Result<Vec<DeviceView>, String> {
    #[derive(Deserialize)]
    struct L {
        devices: HashMap<String, Vec<SimDevice>>,
    }
    let l: L = serde_json::from_slice(json).map_err(|e| format!("simctl devices: {e}"))?;
    let mut out = Vec::new();
    for (rt, devs) in l.devices {
        if !is_ios(&rt, None) && !runtimes.contains_key(&rt) {
            continue;
        }
        let runtime = runtimes
            .get(&rt)
            .cloned()
            .unwrap_or_else(|| rt.rsplit('.').next().unwrap_or(&rt).replacen('-', " ", 1).replace('-', "."));
        for d in devs {
            if d.is_available && udid_shaped(&d.udid) {
                out.push(DeviceView {
                    udid: d.udid,
                    name: d.name,
                    runtime: runtime.clone(),
                    state: d.state,
                    streaming: false,
                });
            }
        }
    }
    let key = |r: &str| -> Vec<u32> { r.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect() };
    out.sort_by(|a, b| key(&b.runtime).cmp(&key(&a.runtime)).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

/// `node --version` (`v22.11.0`) → its major version.
pub fn node_major(version: &str) -> Option<u32> {
    version.trim().strip_prefix('v')?.split('.').next()?.parse().ok()
}

/// A `node --version` serve-sim runs on ([`NODE_MAJOR`]+).
fn node_ok(version: &str) -> bool {
    node_major(version).is_some_and(|m| m >= NODE_MAJOR)
}

/// A `package.json`'s `version`.
fn package_version(dir: &Path) -> Option<String> {
    let f = std::fs::File::open(dir.join("package.json")).ok()?;
    let mut buf = Vec::new();
    f.take(256 * 1024).read_to_end(&mut buf).ok()?;
    let v: Value = serde_json::from_slice(&buf).ok()?;
    v.get("version")?.as_str().map(str::to_string)
}

/// serve-sim's entry point in a package folder.
fn serve_sim_cli(pkg: &Path) -> PathBuf {
    pkg.join("dist/serve-sim.js")
}

/// serve-sim's arguments (after the cli path): stream only, JSON output, the starting
/// port, the device. Never `--detach` (`-d`), never `--allow-exec`; the token is not here
/// (see [`serve_sim_env`]).
pub fn serve_sim_args(cli: &Path, port: u16, udid: &str) -> Vec<String> {
    vec![
        cli.to_string_lossy().into_owned(),
        "--no-preview".into(),
        "-q".into(),
        "-p".into(),
        port.to_string(),
        udid.to_string(),
    ]
}

/// serve-sim's whole environment: `HOME`, `PATH` (node's folder, then the system's),
/// `TMPDIR`, its background control process off, and the auth token.
pub fn serve_sim_env(home: &Path, path: &str, tmpdir: &Path, token: &str) -> Vec<(&'static str, String)> {
    vec![
        ("HOME", home.to_string_lossy().into_owned()),
        ("PATH", path.to_string()),
        ("TMPDIR", format!("{}/", tmpdir.display())),
        ("SERVE_SIM_CONTROL", "0".into()),
        ("SERVE_SIM_AUTH_TOKEN", token.to_string()),
    ]
}

/// The empty file `device.tool_install` gives npm as both its user and global config, so
/// no `~/.npmrc` (a registry, a token, `ignore-scripts=false`…) applies.
pub const EMPTY_NPMRC: &str = "mirante-empty.npmrc";

/// `npm`'s arguments for `device.tool_install`: `npm ci` of the pinned lockfile into
/// `prefix`, no install scripts, no audit, funding or update-notifier calls, the public
/// registry, and no config file of the person's.
pub fn install_args(prefix: &Path) -> Vec<String> {
    let empty = prefix.join(EMPTY_NPMRC);
    vec![
        "ci".into(),
        "--prefix".into(),
        prefix.to_string_lossy().into_owned(),
        "--ignore-scripts".into(),
        "--no-audit".into(),
        "--no-fund".into(),
        "--no-update-notifier".into(),
        format!("--registry={REGISTRY}"),
        format!("--userconfig={}", empty.display()),
        format!("--globalconfig={}", empty.display()),
    ]
}

/// 32 random bytes, hex.
pub fn random_token() -> std::io::Result<String> {
    let mut b = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// A port free on 127.0.0.1 now (serve-sim may still move up from it; its start line says).
fn free_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// The machine's non-loopback addresses (IPv4 and global IPv6).
fn lan_addrs() -> Vec<IpAddr> {
    let mut out = Vec::new();
    let mut ifa: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `ifa` with a list freed by freeifaddrs below; each node's
    // `ifa_addr` is null or a sockaddr of the family it names.
    unsafe {
        if libc::getifaddrs(&mut ifa) != 0 {
            return out;
        }
        let mut p = ifa;
        while !p.is_null() {
            let a = (*p).ifa_addr;
            if !a.is_null() {
                match i32::from((*a).sa_family) {
                    libc::AF_INET => {
                        let sin = &*(a as *const libc::sockaddr_in);
                        let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                        if !ip.is_loopback() && !ip.is_unspecified() {
                            out.push(IpAddr::V4(ip));
                        }
                    }
                    libc::AF_INET6 => {
                        let sin6 = &*(a as *const libc::sockaddr_in6);
                        let ip = std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                        // Link-local needs a scope id to connect; global ones are enough.
                        if !ip.is_loopback() && !ip.is_unspecified() && (ip.segments()[0] & 0xffc0) != 0xfe80 {
                            out.push(IpAddr::V6(ip));
                        }
                    }
                    _ => {}
                }
            }
            p = (*p).ifa_next;
        }
        libc::freeifaddrs(ifa);
    }
    out
}

/// Ok when `port` answers on 127.0.0.1 and on none of `lan`.
pub fn loopback_only(port: u16, lan: &[IpAddr]) -> std::result::Result<(), String> {
    let t = Duration::from_millis(500);
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), t)
        .map_err(|e| format!("serve-sim does not answer on 127.0.0.1:{port}: {e}"))?;
    for ip in lan {
        if TcpStream::connect_timeout(&SocketAddr::new(*ip, port), Duration::from_millis(300)).is_ok() {
            return Err(format!("serve-sim answers on {ip}:{port}, not only on loopback; stopped"));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct StartLine {
    port: u16,
    #[serde(default)]
    url: Option<String>,
}

/// serve-sim's JSON start line: its port, the one asked for (`requested`) or above it
/// (`-p` is a starting port that moves up past a taken one), with a loopback URL naming
/// that same port (a line without one is refused).
pub fn parse_start_line(line: &str, requested: u16) -> Option<std::result::Result<u16, String>> {
    let s: StartLine = serde_json::from_str(line.trim()).ok()?;
    let Some(url) = &s.url else {
        return Some(Err(format!("serve-sim says port {} without a URL", s.port)));
    };
    let authority = url.strip_prefix("http://").and_then(|r| r.split('/').next()).unwrap_or("");
    let (host, port) = authority.rsplit_once(':').unwrap_or((authority, ""));
    if !matches!(host, "127.0.0.1" | "localhost") {
        return Some(Err(format!("serve-sim listens on {url}, not on loopback")));
    }
    if port.parse::<u16>().ok() != Some(s.port) {
        return Some(Err(format!("serve-sim's URL {url} does not name its port {}", s.port)));
    }
    if s.port < requested {
        return Some(Err(format!("serve-sim took port {}, below the {requested} asked for", s.port)));
    }
    Some(Ok(s.port))
}

impl Hub {
    fn devices(&self) -> MutexGuard<'_, Registry> {
        lock(&self.devices)
    }

    /// Tests: fake `xcrun` / `node` / `npm`.
    pub fn set_device_tools(&self, tools: DeviceTools) {
        self.devices().tools = Some(tools);
    }

    /// Tests: how long an unviewed serve-sim keeps running.
    pub fn set_device_grace(&self, grace: Duration) {
        self.devices().grace = grace;
    }

    fn device_tools(&self) -> DeviceTools {
        self.devices().tools.clone().unwrap_or_else(DeviceTools::detect)
    }

    fn tools_dir(&self) -> PathBuf {
        self.paths.home().join("tools")
    }

    /// `HOME` for the programs the device surface runs.
    fn person_home(&self) -> PathBuf {
        super::home_dir().unwrap_or_else(|| self.paths.home().to_path_buf())
    }

    fn xcrun(&self, tools: &DeviceTools, args: &[&str], limit: Duration) -> Result<Vec<u8>> {
        let env = [("HOME", self.person_home().to_string_lossy().into_owned()), ("PATH", BASE_PATH.to_string())];
        run_capped(&tools.xcrun, args, &env, limit).map_err(|e| HubError::Conflict(e.to_string()))
    }

    /// The pinned serve-sim, only from Mirante's tools folder and only when its whole tree
    /// checks out ([`verify_install`]); a global install is never used. The second value is
    /// another serve-sim version found there (not used).
    fn find_serve_sim(&self) -> (Option<PathBuf>, Option<String>) {
        let prefix = self.tools_dir();
        if verify_install(&prefix).is_ok() {
            return (Some(prefix.join("node_modules/serve-sim")), None);
        }
        let other = package_version(&prefix.join("node_modules/serve-sim")).filter(|v| v != SERVE_SIM_VERSION);
        (None, other)
    }

    fn install_command(&self, tools: &DeviceTools) -> String {
        let npm = tools.npm.as_ref().map_or_else(|| "npm".to_string(), |p| p.to_string_lossy().into_owned());
        std::iter::once(npm).chain(install_args(&self.tools_dir())).collect::<Vec<_>>().join(" ")
    }

    /// `device.setup`.
    pub fn device_setup(&self) -> Result<DeviceSetup> {
        let tools = self.device_tools();
        let mut s = DeviceSetup {
            arm64: tools.arm64,
            install_command: self.install_command(&tools),
            serve_sim: ServeSimFound { pinned: SERVE_SIM_VERSION.into(), ..Default::default() },
            ..Default::default()
        };
        if !tools.arm64 {
            // serve-sim runs on Apple Silicon only: nothing else to check.
            return Ok(s);
        }
        s.xcode = self.xcrun(&tools, &["simctl", "help"], QUICK).is_ok();
        if s.xcode {
            s.ios_runtime = self
                .xcrun(&tools, &["simctl", "list", "runtimes", "--json"], QUICK)
                .ok()
                .and_then(|out| parse_runtimes(&out).ok())
                .is_some_and(|r| !r.is_empty());
        }
        if let Some(node) = &tools.node {
            let v = self.node_version(&tools, node).ok();
            s.node = ToolFound { found: v.as_deref().is_some_and(node_ok), version: v };
        }
        let (pkg, other) = self.find_serve_sim();
        s.serve_sim.installed = pkg.is_some();
        s.serve_sim.version = pkg.as_ref().map(|_| SERVE_SIM_VERSION.to_string());
        s.serve_sim.other = other;
        s.ready = s.arm64 && s.xcode && s.ios_runtime && s.node.found && s.serve_sim.installed;
        Ok(s)
    }

    /// `device.list`: the available iOS simulators, marked when a serve-sim streams them.
    pub fn device_list(&self) -> Result<Vec<DeviceView>> {
        let tools = self.device_tools();
        let rt = self.xcrun(&tools, &["simctl", "list", "runtimes", "--json"], QUICK)?;
        let rt = parse_runtimes(&rt).map_err(HubError::Conflict)?;
        let out = self.xcrun(&tools, &["simctl", "list", "devices", "available", "--json"], QUICK)?;
        let mut list = parse_devices(&out, &rt).map_err(HubError::Conflict)?;
        let mut reg = self.devices();
        reg.prune();
        for d in &mut list {
            d.streaming = reg.servers.contains_key(&d.udid);
        }
        Ok(list)
    }

    /// The listed device `udid` (refused when it is not udid-shaped or not listed).
    fn listed(&self, udid: &str) -> Result<DeviceView> {
        if !udid_shaped(udid) {
            return Err(HubError::Invalid(format!("{udid:?} is not a simulator udid")));
        }
        self.device_list()?
            .into_iter()
            .find(|d| d.udid == udid)
            .ok_or_else(|| HubError::NotFound(format!("no available iOS simulator {udid}")))
    }

    /// `device.boot`.
    pub fn device_boot(&self, udid: &str) -> Result<()> {
        let d = self.listed(udid)?;
        if d.state == "Booted" {
            return Ok(());
        }
        self.xcrun(&self.device_tools(), &["simctl", "boot", &d.udid], BOOT).map(|_| ())
    }

    /// `device.shutdown` (the cockpit asked the person first): its serve-sim stops too.
    pub fn device_shutdown(&self, udid: &str) -> Result<()> {
        let d = self.listed(udid)?;
        let gone = {
            let mut reg = self.devices();
            reg.streams.retain(|_, r| r.udid != d.udid);
            if let Some(st) = reg.starting.get(&d.udid) {
                st.cancel();
            }
            reg.servers.remove(&d.udid)
        };
        if let Some(s) = gone {
            s.kill();
        }
        if d.state == "Shutdown" {
            return Ok(());
        }
        self.xcrun(&self.device_tools(), &["simctl", "shutdown", &d.udid], BOOT).map(|_| ())
    }

    /// `device.tool_install`: the pinned `package.json` and `package-lock.json` ([`TREE`])
    /// written into the tools folder, then the command `device.setup` showed (`npm ci`,
    /// with only `HOME` and `PATH` in its environment), then every installed package
    /// checked against [`TREE`] (a mismatch removes the whole `node_modules`).
    pub fn device_tool_install(&self) -> Result<DeviceSetup> {
        let tools = self.device_tools();
        let npm = tools.npm.clone().ok_or_else(|| HubError::Conflict("npm was not found (install Node 20+)".into()))?;
        {
            let mut reg = self.devices();
            if reg.installing {
                return Err(HubError::Conflict("serve-sim is being installed".into()));
            }
            reg.installing = true;
        }
        let r = self.install_serve_sim(&tools, &npm);
        self.devices().installing = false;
        r?;
        self.device_setup()
    }

    fn install_serve_sim(&self, tools: &DeviceTools, npm: &Path) -> Result<()> {
        let conflict = |e: std::io::Error| HubError::Conflict(format!("could not prepare the tools folder: {e}"));
        let dir =
            SafeDir::create(self.paths.home(), &["tools"], 0o700).map_err(|e| HubError::Conflict(e.to_string()))?;
        let prefix = dir.path().to_path_buf();
        let nm = prefix.join("node_modules");
        let remove_nm = || match std::fs::remove_dir_all(&nm) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
        remove_nm().map_err(conflict)?;
        // A project `.npmrc` in the folder would apply too.
        match std::fs::remove_file(prefix.join(".npmrc")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(conflict(e)),
            _ => {}
        }
        let json = |v: Value| serde_json::to_vec_pretty(&v).expect("plain JSON");
        std::fs::write(prefix.join("package.json"), json(package_json())).map_err(conflict)?;
        std::fs::write(prefix.join("package-lock.json"), json(package_lock())).map_err(conflict)?;
        std::fs::write(prefix.join(EMPTY_NPMRC), b"").map_err(conflict)?;
        let args = install_args(&prefix);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let env = [("HOME", self.person_home().to_string_lossy().into_owned()), ("PATH", tools.path())];
        let ran = run_capped(npm, &args, &env, INSTALL).map_err(|e| format!("npm ci failed: {e}"));
        if let Err(why) = ran.map(|_| ()).and_then(|()| verify_install(&prefix)) {
            // Refused: nothing of this install stays (the whole tree, and what was written
            // for npm), so a later start finds nothing to run.
            let _ = remove_nm();
            for f in ["package.json", "package-lock.json", EMPTY_NPMRC] {
                let _ = std::fs::remove_file(prefix.join(f));
            }
            return Err(HubError::Conflict(why));
        }
        Ok(())
    }

    /// `device.stream_start`: shares the device's serve-sim, or starts one (the device must
    /// be booted, serve-sim installed, node 20+). The registry is not locked while serve-sim
    /// starts (up to [`START`]): the device is reserved, other starters for it wait and share
    /// the outcome, everything else goes on.
    pub fn device_stream_start(&self, p: &DeviceStreamStart) -> Result<DeviceStreamGrant> {
        if self.is_shutting_down() {
            return Err(HubError::Conflict("the daemon is shutting down".into()));
        }
        let task = match &p.task {
            Some(t) => {
                let st = self.lock();
                let t = st.resolve(t)?;
                if matches!(t.lifecycle, Lifecycle::Archived | Lifecycle::Archiving) {
                    return Err(HubError::Conflict(format!("task {} is archived", t.branch)));
                }
                Some(t.id)
            }
            None => None,
        };
        #[cfg(test)]
        {
            let hook = self.devices().after_check.take();
            if let Some(f) = hook {
                f(self);
            }
        }
        let d = self.listed(&p.udid)?;
        if d.state != "Booted" {
            return Err(HubError::Conflict(format!("{} is not booted (boot it first)", d.name)));
        }
        let tools = self.device_tools();
        let (pkg, _) = self.find_serve_sim();
        let pkg = pkg.ok_or_else(|| HubError::Conflict(format!("serve-sim {SERVE_SIM_VERSION} is not installed")))?;
        let node = tools.node.clone().ok_or_else(|| HubError::Conflict("node was not found".into()))?;
        let grant = loop {
            let mut reg = self.devices();
            reg.prune();
            if let Some(s) = reg.servers.get_mut(&d.udid) {
                s.idle_since = None;
                s.gen += 1;
                let grant = DeviceStreamGrant {
                    stream: mirante_core::model::new_id(),
                    udid: d.udid.clone(),
                    port: s.port,
                    token: s.token.clone(),
                };
                reg.streams.insert(grant.stream.clone(), StreamRef { udid: d.udid.clone(), task: task.clone() });
                break grant;
            }
            if let Some(st) = reg.starting.get(&d.udid).cloned() {
                drop(reg);
                st.wait().map_err(HubError::Conflict)?;
                continue;
            }
            let st = Arc::new(Starting::default());
            reg.starting.insert(d.udid.clone(), Arc::clone(&st));
            drop(reg);
            let reservation = Reservation { reg: &self.devices, udid: d.udid.clone(), st: Arc::clone(&st) };
            let started = self
                .check_node(&tools, &node)
                .and_then(|()| self.spawn_serve_sim(&tools, &node, &serve_sim_cli(&pkg), &d.udid));
            let server = match started {
                Ok(s) => s,
                Err(e) => {
                    st.finish(Err(e.to_string()));
                    return Err(e);
                }
            };
            let mut reg = self.devices();
            if st.is_cancelled() {
                drop(reg);
                server.kill();
                let why = format!("the stream of {} was stopped while it started", d.name);
                st.finish(Err(why.clone()));
                return Err(HubError::Conflict(why));
            }
            reg.servers.insert(d.udid.clone(), server);
            reg.starting.remove(&d.udid);
            drop(reg);
            st.finish(Ok(()));
            drop(reservation);
        };
        // An archive or a shutdown may have begun since the checks and let go of the streams
        // (killed the serve-sims) before this one was in the registry. Both set their state
        // (the lifecycle, the flag) under the state lock before letting go, so re-checked
        // here under that lock, either this sees it or the release came after the insert and
        // found the stream (as `shell.open` does).
        let gone = {
            let st = self.lock();
            if self.is_shutting_down() {
                Some((true, "the daemon is shutting down".to_string()))
            } else {
                match task.as_ref().map(|t| st.store.get_task(t)) {
                    Some(Ok(t)) if matches!(t.lifecycle, Lifecycle::Archived | Lifecycle::Archiving) => {
                        Some((false, format!("task {} is archived", t.branch)))
                    }
                    Some(Err(e)) => Some((false, e.to_string())),
                    _ => None,
                }
            }
        };
        if let Some((shutdown, why)) = gone {
            let _ = self.device_stream_stop(&grant.stream);
            if shutdown {
                // Its sweep may have run before this serve-sim was in the registry.
                self.close_all_devices();
            }
            return Err(HubError::Conflict(why));
        }
        Ok(grant)
    }

    /// `node --version`, run as `device.setup` and `device.stream_start` run it.
    fn node_version(&self, tools: &DeviceTools, node: &Path) -> std::io::Result<String> {
        let env = [("HOME", self.person_home().to_string_lossy().into_owned()), ("PATH", tools.path())];
        run_capped(node, &["--version"], &env, QUICK).map(|o| String::from_utf8_lossy(&o).trim().to_string())
    }

    /// node 20+, the check `device.setup` makes, asked again right before serve-sim starts
    /// (node may have changed since).
    fn check_node(&self, tools: &DeviceTools, node: &Path) -> Result<()> {
        let v = self
            .node_version(tools, node)
            .map_err(|e| HubError::Conflict(format!("serve-sim needs Node {NODE_MAJOR}+: node --version failed: {e}")))?;
        if node_ok(&v) {
            Ok(())
        } else {
            Err(HubError::Conflict(format!("serve-sim needs Node {NODE_MAJOR}+, found {v:?}")))
        }
    }

    fn spawn_serve_sim(&self, tools: &DeviceTools, node: &Path, cli: &Path, udid: &str) -> Result<Server> {
        let fail = |e: std::io::Error| HubError::Conflict(format!("could not start serve-sim: {e}"));
        let tmp = SafeDir::create(self.paths.home(), &["sim", "tmp"], 0o700)
            .map_err(|e| HubError::Conflict(e.to_string()))?;
        let port = free_port().map_err(fail)?;
        let token = random_token().map_err(fail)?;
        let mut cmd = Command::new(node);
        cmd.args(serve_sim_args(cli, port, udid))
            .env_clear()
            .current_dir(tmp.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        for (k, v) in serve_sim_env(&self.person_home(), &tools.path(), tmp.path(), &token) {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(fail)?;
        let root = proctree::proc_of(child.id() as i32);
        let stdout = child.stdout.take().expect("piped");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            // Its start line, then drained until it exits (a full pipe must not stall it).
            let mut r = BufReader::new(stdout);
            let mut line = String::new();
            let mut sent = false;
            loop {
                line.clear();
                match (&mut r).take(64 * 1024).read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if !sent {
                    if let Some(port) = parse_start_line(&line, port) {
                        let _ = tx.send(port);
                        sent = true;
                    }
                }
            }
        });
        let mut s = Server { child, root, port, token, idle_since: None, gen: 0 };
        let started = match rx.recv_timeout(START) {
            Ok(Ok(p)) => Ok(p),
            Ok(Err(why)) => Err(why),
            Err(_) => Err(format!("serve-sim printed no start line within {START:?}")),
        };
        let checked = started.and_then(|p| loopback_only(p, &lan_addrs()).map(|()| p));
        match checked {
            Ok(p) => {
                s.port = p;
                Ok(s)
            }
            Err(why) => {
                s.kill();
                Err(HubError::Conflict(why))
            }
        }
    }

    /// `device.stream_stop`: the stream lets go of its device.
    pub fn device_stream_stop(&self, stream: &str) -> Result<()> {
        let mut reg = self.devices();
        let r = reg.streams.remove(stream).ok_or_else(|| HubError::NotFound(format!("no device stream {stream}")))?;
        reg.release(&r.udid, &self.devices);
        Ok(())
    }

    /// Lets go of the streams `task` opened (it is being archived).
    pub(crate) fn release_device_streams_of(&self, task: &str) {
        let mut reg = self.devices();
        let mine: Vec<(String, String)> = reg
            .streams
            .iter()
            .filter(|(_, r)| r.task.as_deref() == Some(task))
            .map(|(i, r)| (i.clone(), r.udid.clone()))
            .collect();
        for (id, udid) in mine {
            reg.streams.remove(&id);
            reg.release(&udid, &self.devices);
        }
    }

    /// Kills every serve-sim (daemon shutdown).
    pub(crate) fn close_all_devices(&self) {
        let gone: Vec<Server> = {
            let mut reg = self.devices();
            reg.streams.clear();
            reg.starting.values().for_each(|st| st.cancel());
            reg.servers.drain().map(|(_, s)| s).collect()
        };
        for s in gone {
            s.kill();
        }
    }

    /// `device.tools`: the running serve-sims as the memory guard shows them.
    pub fn device_tool_views(&self) -> Vec<ToolView> {
        let mut v: Vec<ToolView> = self
            .device_servers()
            .into_iter()
            .map(|(udid, root, streams)| ToolView {
                kind: "tool".into(),
                name: "serve-sim".into(),
                udid,
                bytes: root
                    .and_then(|r| crate::memguard::sampler::sum_tree(r, crate::memguard::sampler::process_bytes))
                    .map(|t| t.bytes),
                streams,
            })
            .collect();
        v.sort_by(|a, b| a.udid.cmp(&b.udid));
        v
    }

    /// The running serve-sims (memguard reports them as tools): udid, root process, streams.
    pub(crate) fn device_servers(&self) -> Vec<(String, Option<Proc>, usize)> {
        let mut reg = self.devices();
        reg.prune();
        let reg = &*reg;
        reg.servers
            .iter()
            .map(|(u, s)| (u.clone(), s.root, reg.streams.values().filter(|r| &r.udid == u).count()))
            .collect()
    }

    /// `Stop device stream`: kills a device's serve-sim now (its viewers' streams end).
    pub fn device_stop_server(&self, udid: &str) -> Result<()> {
        let (gone, starting) = {
            let mut reg = self.devices();
            reg.streams.retain(|_, r| r.udid != udid);
            let starting = reg.starting.get(udid).map(|st| st.cancel()).is_some();
            (reg.servers.remove(udid), starting)
        };
        match gone {
            Some(s) => {
                s.kill();
                Ok(())
            }
            None if starting => Ok(()),
            None => Err(HubError::NotFound(format!("no device stream for {udid}"))),
        }
    }
}

pub(crate) type Shared = Arc<Mutex<Registry>>;

#[cfg(test)]
mod tests {
    use super::super::testkit::Kit;
    use super::*;
    use mirante_core::model::AgentKind;
    use std::os::unix::fs::PermissionsExt;

    const BOOTED: &str = "5B8E9D9C-0F0A-4A6B-9D0E-1C2B3A4D5E6F";
    const BOOTED_OLD: &str = "A1B2C3D4-E5F6-4789-8ABC-DEF012345678";
    const OFF: &str = "0C1D2E3F-4A5B-4C6D-8E9F-A0B1C2D3E4F5";
    const UNLISTED: &str = "99999999-8888-4777-8666-555555555555";
    const WATCH: &str = "11111111-2222-4333-8444-555555555555";

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/hub/testdata").join(name)).unwrap()
    }

    fn script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A kit with a fake `xcrun` (the fixtures), `node`, `npm`, and (when `serve_sim`) the
    /// pinned serve-sim in Mirante's tools folder: a script that records its arguments and
    /// environment, starts a child, listens on its port and prints serve-sim's start line.
    fn kit(serve_sim: bool) -> (Kit, PathBuf) {
        let k = Kit::new();
        let fake = k.dir.path().join("fake");
        std::fs::create_dir_all(&fake).unwrap();
        std::fs::write(fake.join("devices.json"), fixture("simctl-devices.json")).unwrap();
        std::fs::write(fake.join("runtimes.json"), fixture("simctl-runtimes.json")).unwrap();
        script(
            &fake.join("xcrun"),
            r#"d=$(dirname "$0")
case "$*" in
  "simctl help") echo usage ;;
  "simctl list devices available --json") cat "$d/devices.json" ;;
  "simctl list runtimes --json") cat "$d/runtimes.json" ;;
  "simctl boot "*|"simctl shutdown "*) echo "$*" >> "$d/calls" ;;
  *) echo "unexpected: $*" >&2; exit 64 ;;
esac
"#,
        );
        script(&fake.join("node"), "if [ \"$1\" = --version ]; then echo v22.11.0; exit 0; fi\nexec /bin/sh \"$@\"\n");
        // npm: records its arguments, environment and the lockfile it found, then copies the
        // tree the test prepared in `fake/tree` (see `fake_tree`).
        script(
            &fake.join("npm"),
            r#"d=$(dirname "$0")
echo "$@" > "$d/npm-args"
env > "$d/npm-env"
p=$3
cp "$p/package-lock.json" "$d/npm-lock"
cp "$p/package.json" "$d/npm-package"
[ -d "$d/tree/node_modules" ] && cp -R "$d/tree/node_modules" "$p/"
exit $(cat "$d/npm-exit" 2>/dev/null || echo 0)
"#,
        );
        fake_tree(&fake.join("tree"), |_| {});
        if serve_sim {
            let tools = k.hub.paths().home().join("tools");
            fake_tree(&tools, |_| {});
            let pkg = tools.join("node_modules/serve-sim");
            let rec = fake.display().to_string();
            script(
                &pkg.join("dist/serve-sim.js"),
                &format!(
                    r#"r={rec}
while [ -f "$r/slow" ]; do sleep 0.05; done
echo "$@" > "$r/args.$$"
env > "$r/env.$$"
sleep 60 &
echo $! > "$r/kid.$$"
exec /usr/bin/perl -MIO::Socket::INET -e '$s=IO::Socket::INET->new(LocalAddr=>"127.0.0.1",LocalPort=>$ARGV[0],Listen=>5,ReuseAddr=>1) or die "listen: $!"; $|=1; print qq({{"pid":$$,"port":$ARGV[0],"device":"$ARGV[1]","url":"http://127.0.0.1:$ARGV[0]"}}\n); while (my $c = $s->accept) {{ close $c }}' "$4" "$5"
"#
                ),
            );
        }
        k.hub.set_device_tools(DeviceTools {
            xcrun: fake.join("xcrun"),
            node: Some(fake.join("node")),
            npm: Some(fake.join("npm")),
            arm64: true,
        });
        (k, fake)
    }

    /// What npm would leave in `prefix/node_modules` for [`TREE`] (each package's
    /// `package.json`, npm's own record, serve-sim's entry point), after `edit` changed the
    /// list of (name, version, integrity).
    fn fake_tree(prefix: &Path, edit: impl FnOnce(&mut Vec<(String, String, String)>)) {
        let mut list: Vec<(String, String, String)> =
            TREE.iter().map(|p| (p.name.into(), p.version.into(), p.integrity.into())).collect();
        edit(&mut list);
        let nm = prefix.join("node_modules");
        let _ = std::fs::remove_dir_all(&nm);
        let mut hidden = serde_json::Map::new();
        for (n, v, i) in &list {
            std::fs::create_dir_all(nm.join(n)).unwrap();
            std::fs::write(nm.join(n).join("package.json"), serde_json::json!({"name": n, "version": v}).to_string())
                .unwrap();
            hidden.insert(format!("node_modules/{n}"), serde_json::json!({"version": v, "integrity": i}));
        }
        std::fs::create_dir_all(nm.join("serve-sim/dist")).unwrap();
        std::fs::write(nm.join("serve-sim/dist/serve-sim.js"), "// cli").unwrap();
        std::fs::write(
            nm.join(".package-lock.json"),
            serde_json::json!({"lockfileVersion": 3, "packages": hidden}).to_string(),
        )
        .unwrap();
    }

    /// The files `prefix.*` the fake serve-sims wrote, oldest first.
    fn records(dir: &Path, prefix: &str) -> Vec<String> {
        let mut v: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&format!("{prefix}.")))
            .map(|e| (e.metadata().unwrap().modified().unwrap(), std::fs::read_to_string(e.path()).unwrap()))
            .collect();
        v.sort();
        v.into_iter().map(|(_, s)| s).collect()
    }

    fn start(k: &Kit, udid: &str) -> Result<DeviceStreamGrant> {
        k.hub.device_stream_start(&DeviceStreamStart { udid: udid.into(), task: None })
    }

    fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
        // Generous: a loaded machine (the whole workspace's tests at once) is slow to spawn.
        let deadline = Instant::now() + Duration::from_secs(30);
        while !f() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks the pid.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[test]
    fn simctl_json_parses_ios_devices_by_runtime() {
        let rt = parse_runtimes(&fixture("simctl-runtimes.json")).unwrap();
        assert_eq!(rt.len(), 2, "watchOS is left out: {rt:?}");
        let list = parse_devices(&fixture("simctl-devices.json"), &rt).unwrap();
        let got: Vec<(&str, &str, &str)> =
            list.iter().map(|d| (d.runtime.as_str(), d.name.as_str(), d.state.as_str())).collect();
        assert_eq!(
            got,
            [
                ("iOS 18.2", "iPad Air 11-inch (M2)", "Shutdown"),
                ("iOS 18.2", "iPhone 16", "Booted"),
                ("iOS 17.5", "iPhone 15", "Booted"),
            ]
        );
        assert!(!list.iter().any(|d| d.udid == WATCH));
        assert!(parse_runtimes(b"{\"runtimes\":[]}").unwrap().is_empty());
        assert!(parse_devices(b"not json", &rt).is_err());
    }

    #[test]
    fn udid_must_be_listed() {
        assert!(udid_shaped(BOOTED));
        for bad in
            ["", "booted", "5b8e9d9c-0f0a-4a6b-9d0e-1c2b3a4d5e6f", "5B8E9D9C-0F0A-4A6B-9D0E-1C2B3A4D5E6", "--set=/x"]
        {
            assert!(!udid_shaped(bad), "{bad}");
        }
        let (k, fake) = kit(true);
        assert!(matches!(k.hub.device_boot("--help"), Err(HubError::Invalid(_))));
        assert!(matches!(k.hub.device_boot(UNLISTED), Err(HubError::NotFound(_))));
        assert!(matches!(k.hub.device_shutdown(WATCH), Err(HubError::NotFound(_))));
        assert!(matches!(start(&k, UNLISTED), Err(HubError::NotFound(_))));
        // A listed, shut down device boots; a booted one is left alone; neither ran a shell.
        k.hub.device_boot(OFF).unwrap();
        k.hub.device_boot(BOOTED).unwrap();
        k.hub.device_shutdown(BOOTED).unwrap();
        let calls = std::fs::read_to_string(fake.join("calls")).unwrap();
        assert_eq!(calls, format!("simctl boot {OFF}\nsimctl shutdown {BOOTED}\n"));
        // Streaming needs a booted device.
        assert!(matches!(start(&k, OFF), Err(HubError::Conflict(_))));
    }

    #[test]
    fn setup_reports_missing_node_xcode_runtime() {
        let (k, fake) = kit(true);
        let s = k.hub.device_setup().unwrap();
        assert!(s.arm64 && s.xcode && s.ios_runtime && s.node.found && s.serve_sim.installed && s.ready, "{s:?}");
        assert_eq!(s.node.version.as_deref(), Some("v22.11.0"));
        assert_eq!(s.serve_sim.version.as_deref(), Some(SERVE_SIM_VERSION));
        // No iOS runtime.
        std::fs::write(fake.join("runtimes.json"), fixture("simctl-runtimes-none.json")).unwrap();
        let s = k.hub.device_setup().unwrap();
        assert!(s.xcode && !s.ios_runtime && !s.ready, "{s:?}");
        // No Xcode (xcrun fails), no node, an old node.
        let mut tools = k.hub.device_tools();
        tools.xcrun = fake.join("missing-xcrun");
        tools.node = None;
        k.hub.set_device_tools(tools.clone());
        let s = k.hub.device_setup().unwrap();
        assert!(!s.xcode && !s.ios_runtime && !s.node.found && !s.ready, "{s:?}");
        script(&fake.join("old-node"), "echo v18.19.0\n");
        tools.node = Some(fake.join("old-node"));
        k.hub.set_device_tools(tools);
        let s = k.hub.device_setup().unwrap();
        assert_eq!((s.node.found, s.node.version.as_deref()), (false, Some("v18.19.0")));
        assert_eq!(node_major("v20.0.1"), Some(20));
        assert_eq!(node_major("20"), None);
    }

    #[test]
    fn serve_sim_of_another_version_is_reported_not_used() {
        let (k, _fake) = kit(false);
        let tools = k.hub.paths().home().join("tools");
        fake_tree(&tools, |l| l[0].1 = "0.0.1".into());
        let s = k.hub.device_setup().unwrap();
        assert!(!s.serve_sim.installed && !s.ready, "{s:?}");
        assert_eq!(s.serve_sim.other.as_deref(), Some("0.0.1"));
        assert!(matches!(start(&k, BOOTED), Err(HubError::Conflict(_))));
        // The pinned tree checks out: used.
        fake_tree(&tools, |_| {});
        assert!(k.hub.device_setup().unwrap().serve_sim.installed);
        // A dependency of another version, or an extra package, and it is not.
        fake_tree(&tools, |l| l.iter_mut().find(|p| p.0 == "ws").unwrap().1 = "8.99.0".into());
        assert!(!k.hub.device_setup().unwrap().serve_sim.installed);
        fake_tree(&tools, |l| l.push(("left-pad".into(), "1.0.0".into(), "sha512-x".into())));
        assert!(!k.hub.device_setup().unwrap().serve_sim.installed);
    }

    #[test]
    fn a_global_serve_sim_is_never_used() {
        // Only Mirante's tools folder counts: a global node_modules with the pinned
        // version (beside node, where npm -g puts it) is not looked at.
        let (k, fake) = kit(false);
        let global = fake.parent().unwrap().join("lib/node_modules");
        fake_tree(global.parent().unwrap(), |_| {});
        assert!(global.join("serve-sim/dist/serve-sim.js").is_file());
        let s = k.hub.device_setup().unwrap();
        assert!(!s.serve_sim.installed && s.serve_sim.other.is_none(), "{s:?}");
        assert!(matches!(start(&k, BOOTED), Err(HubError::Conflict(_))));
    }

    #[test]
    fn non_arm64_reports_unsupported() {
        let (k, fake) = kit(true);
        let mut tools = k.hub.device_tools();
        tools.arm64 = false;
        k.hub.set_device_tools(tools);
        let s = k.hub.device_setup().unwrap();
        assert!(!s.arm64 && !s.ready, "{s:?}");
        // Nothing else was even asked.
        assert!(!s.xcode && !s.node.found);
        assert!(!fake.join("calls").exists());
    }

    #[test]
    fn never_passes_allow_exec_or_detach() {
        let args = serve_sim_args(Path::new("/t/serve-sim.js"), 4100, BOOTED);
        assert_eq!(args, ["/t/serve-sim.js", "--no-preview", "-q", "-p", "4100", BOOTED]);
        let (k, fake) = kit(true);
        let g = start(&k, BOOTED).unwrap();
        let rec = records(&fake, "args");
        assert_eq!(rec.len(), 1);
        let got: Vec<&str> = rec[0].split_whitespace().collect();
        for bad in ["--detach", "-d", "--allow-exec", "--auth-token"] {
            assert!(!got.contains(&bad), "{bad} in {got:?}");
        }
        assert!(!rec[0].contains(&g.token), "the token is on the command line");
        assert_eq!(got, ["--no-preview", "-q", "-p", &g.port.to_string(), BOOTED]);
        k.hub.close_all_devices();
    }

    #[test]
    fn random_port_and_token_per_start() {
        let (k, _fake) = kit(true);
        let a = start(&k, BOOTED).unwrap();
        let b = start(&k, BOOTED_OLD).unwrap();
        assert_ne!(a.port, b.port);
        assert_ne!(a.token, b.token);
        for g in [&a, &b] {
            assert_eq!(g.token.len(), 64);
            assert!(g.token.bytes().all(|c| c.is_ascii_hexdigit()));
        }
        // A second viewer of a device shares its serve-sim; a fresh start after a kill gets
        // a new port and token.
        let a2 = start(&k, BOOTED).unwrap();
        assert_eq!((a2.port, &a2.token), (a.port, &a.token));
        assert_ne!(a2.stream, a.stream);
        k.hub.device_stop_server(BOOTED).unwrap();
        let a3 = start(&k, BOOTED).unwrap();
        assert_ne!(a3.token, a.token);
        assert!(k.hub.device_list().unwrap().iter().find(|d| d.udid == BOOTED).unwrap().streaming);
        k.hub.close_all_devices();
    }

    #[test]
    fn refcount_stops_after_grace() {
        let (k, _fake) = kit(true);
        k.hub.set_device_grace(Duration::from_millis(300));
        let a = start(&k, BOOTED).unwrap();
        let b = start(&k, BOOTED).unwrap();
        let up = |k: &Kit| k.hub.device_servers().iter().any(|(u, _, _)| u == BOOTED);
        k.hub.device_stream_stop(&a.stream).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        assert!(up(&k), "stopped while a viewer was left");
        k.hub.device_stream_stop(&b.stream).unwrap();
        assert!(up(&k), "stopped before the grace period");
        // A viewer back within the grace period keeps it (same port).
        let c = start(&k, BOOTED).unwrap();
        assert_eq!(c.port, a.port);
        std::thread::sleep(Duration::from_millis(600));
        assert!(up(&k), "the old timer stopped a viewed serve-sim");
        k.hub.device_stream_stop(&c.stream).unwrap();
        wait_for("the grace period", || !up(&k));
        assert!(k.hub.device_stream_stop(&c.stream).is_err());
    }

    #[test]
    fn memguard_reports_serve_sim_as_a_tool_and_stops_it() {
        let (k, _fake) = kit(true);
        assert!(k.hub.device_tool_views().is_empty());
        let g = start(&k, BOOTED).unwrap();
        let v = k.hub.device_tool_views();
        assert_eq!(v.len(), 1);
        assert_eq!(
            (v[0].kind.as_str(), v[0].name.as_str(), v[0].udid.as_str(), v[0].streams),
            ("tool", "serve-sim", BOOTED, 1)
        );
        assert!(v[0].bytes.unwrap_or(0) > 0, "{v:?}");
        // Never a live session (nothing to hibernate).
        assert!(k.hub.lock().live.is_empty());
        k.hub.device_stop_server(BOOTED).unwrap();
        assert!(k.hub.device_tool_views().is_empty());
        assert!(k.hub.device_stream_stop(&g.stream).is_err(), "its stream ended with it");
        assert!(k.hub.device_stop_server(BOOTED).is_err());
    }

    #[test]
    fn daemon_shutdown_kills_tree() {
        let (k, fake) = kit(true);
        let _g = start(&k, BOOTED).unwrap();
        let servers = k.hub.device_servers();
        let root = servers[0].1.expect("its process").pid;
        let kid: i32 = records(&fake, "kid")[0].trim().parse().unwrap();
        assert!(alive(root) && alive(kid));
        k.hub.shutdown();
        wait_for("serve-sim and its child to end", || !alive(root) && !alive(kid));
        assert!(k.hub.device_servers().is_empty());
        assert!(matches!(start(&k, BOOTED), Err(HubError::Conflict(_))));
    }

    #[test]
    fn archive_lets_go_of_its_streams() {
        let (k, _fake) = kit(true);
        k.hub.set_device_grace(Duration::from_millis(100));
        let t = k.create(AgentKind::Claude, "a").task;
        let u = k.create(AgentKind::Claude, "b").task;
        k.hub.device_stream_start(&DeviceStreamStart { udid: BOOTED.into(), task: Some(t.id.clone()) }).unwrap();
        k.hub.device_stream_start(&DeviceStreamStart { udid: BOOTED_OLD.into(), task: Some(u.id.clone()) }).unwrap();
        k.hub.archive(&t.id).unwrap();
        wait_for("the archived task's device to stop", || k.hub.device_servers().len() == 1);
        assert_eq!(k.hub.device_servers()[0].0, BOOTED_OLD);
        let r = k.hub.device_stream_start(&DeviceStreamStart { udid: BOOTED.into(), task: Some(t.id) });
        assert!(matches!(r, Err(HubError::Conflict(_))), "{r:?}");
        k.hub.close_all_devices();
    }

    #[test]
    fn concurrent_starters_share_one_serve_sim_without_locking_the_registry() {
        let (k, fake) = kit(true);
        std::fs::write(fake.join("slow"), "").unwrap();
        let starters: Vec<_> = (0..4)
            .map(|_| {
                let hub = Arc::clone(&k.hub);
                std::thread::spawn(move || {
                    hub.device_stream_start(&DeviceStreamStart { udid: BOOTED.into(), task: None })
                })
            })
            .collect();
        // While it starts (its script waits until `slow` is gone), the registry answers at once.
        wait_for("the device to be reserved", || !k.hub.devices().starting.is_empty());
        let t0 = Instant::now();
        assert!(k.hub.device_servers().is_empty(), "not up yet");
        assert!(t0.elapsed() < Duration::from_millis(300), "the registry was locked: {:?}", t0.elapsed());
        assert!(k.hub.device_list().is_ok());
        std::fs::remove_file(fake.join("slow")).unwrap();
        let grants: Vec<DeviceStreamGrant> = starters.into_iter().map(|t| t.join().unwrap().unwrap()).collect();
        assert!(grants.iter().all(|g| (g.port, &g.token) == (grants[0].port, &grants[0].token)));
        let mut ids: Vec<&str> = grants.iter().map(|g| g.stream.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 4, "one stream each");
        assert_eq!(records(&fake, "args").len(), 1, "one serve-sim");
        assert_eq!(k.hub.device_servers()[0].2, 4);
        k.hub.close_all_devices();
    }

    #[test]
    fn a_failed_start_is_shared_and_leaves_no_reservation() {
        let (k, fake) = kit(true);
        std::fs::write(fake.join("slow"), "").unwrap();
        // The daemon stops the device's stream while it starts: every starter is refused,
        // and what was started is killed.
        let starters: Vec<_> = (0..2)
            .map(|_| {
                let hub = Arc::clone(&k.hub);
                std::thread::spawn(move || {
                    hub.device_stream_start(&DeviceStreamStart { udid: BOOTED.into(), task: None })
                })
            })
            .collect();
        wait_for("the device to be reserved", || !k.hub.devices().starting.is_empty());
        k.hub.device_stop_server(BOOTED).unwrap();
        std::fs::remove_file(fake.join("slow")).unwrap();
        for t in starters {
            assert!(matches!(t.join().unwrap(), Err(HubError::Conflict(_))));
        }
        assert!(k.hub.device_servers().is_empty());
        assert!(k.hub.devices().starting.is_empty());
        assert_eq!(records(&fake, "args").len(), 1, "started once");
        // The next start starts afresh.
        start(&k, BOOTED).unwrap();
        k.hub.close_all_devices();
    }

    #[test]
    fn stream_start_rechecks_node() {
        let (k, fake) = kit(true);
        script(&fake.join("old-node"), "echo v18.19.0\n");
        let mut tools = k.hub.device_tools();
        tools.node = Some(fake.join("old-node"));
        k.hub.set_device_tools(tools);
        let r = start(&k, BOOTED);
        assert!(matches!(r, Err(HubError::Conflict(ref m)) if m.contains("Node 20")), "{r:?}");
        assert!(records(&fake, "args").is_empty(), "serve-sim ran");
        assert!(k.hub.devices().starting.is_empty());
        // A node that does not answer is refused the same way.
        script(&fake.join("old-node"), "exit 1\n");
        let r = start(&k, BOOTED);
        assert!(matches!(r, Err(HubError::Conflict(ref m)) if m.contains("Node 20")), "{r:?}");
        assert!(records(&fake, "args").is_empty(), "serve-sim ran");
    }

    #[test]
    fn an_archive_during_start_lets_go_of_the_stream() {
        let (k, _fake) = kit(true);
        k.hub.set_device_grace(Duration::from_millis(100));
        let t = k.create(AgentKind::Claude, "a").task;
        let id = t.id.clone();
        k.hub.devices().after_check = Some(Box::new(move |h: &Hub| h.archive(&id).map(|_| ()).unwrap()));
        let r = k.hub.device_stream_start(&DeviceStreamStart { udid: BOOTED.into(), task: Some(t.id) });
        assert!(matches!(r, Err(HubError::Conflict(ref m)) if m.contains("archived")), "{r:?}");
        assert!(k.hub.devices().streams.is_empty());
        wait_for("its serve-sim to stop after the grace period", || k.hub.device_servers().is_empty());
    }

    #[test]
    fn a_start_racing_shutdown_leaves_no_stream() {
        // The shutdown begins after the first check: the start re-checks under the state
        // lock after its insert, lets go of its stream and the serve-sim it started.
        let (k, _fake) = kit(true);
        k.hub.devices().after_check = Some(Box::new(|h: &Hub| h.shutdown()));
        let r = start(&k, BOOTED);
        assert!(matches!(r, Err(HubError::Conflict(ref m)) if m.contains("shutting down")), "{r:?}");
        assert!(k.hub.devices().streams.is_empty(), "the stream outlived the shutdown");
        assert!(k.hub.device_servers().is_empty(), "serve-sim outlived the shutdown");
        assert!(k.hub.devices().starting.is_empty());
    }

    #[test]
    fn env_is_cleared() {
        let env = serve_sim_env(Path::new("/Users/p"), "/n/bin:/usr/bin:/bin", Path::new("/m/sim/tmp"), "tok");
        let keys: Vec<&str> = env.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, ["HOME", "PATH", "TMPDIR", "SERVE_SIM_CONTROL", "SERVE_SIM_AUTH_TOKEN"]);
        let (k, fake) = kit(true);
        let g = start(&k, BOOTED).unwrap();
        let rec = records(&fake, "env");
        let vars: HashMap<&str, &str> = rec[0].lines().filter_map(|l| l.split_once('=')).collect();
        // What /bin/sh itself adds (PWD, SHLVL, OLDPWD, _) aside, nothing of the daemon's.
        let shell_own = ["PWD", "SHLVL", "OLDPWD", "_"];
        let mut names: Vec<&str> = vars.keys().copied().filter(|n| !shell_own.contains(n)).collect();
        names.sort();
        assert_eq!(names, ["HOME", "PATH", "SERVE_SIM_AUTH_TOKEN", "SERVE_SIM_CONTROL", "TMPDIR"], "{rec:?}");
        assert_eq!(vars["SERVE_SIM_AUTH_TOKEN"], g.token);
        assert_eq!(vars["SERVE_SIM_CONTROL"], "0");
        let tmp = k.hub.paths().home().join("sim/tmp");
        let tmp = std::fs::canonicalize(&tmp).unwrap();
        assert_eq!(Path::new(vars["TMPDIR"].trim_end_matches('/')), tmp);
        assert_eq!(std::fs::metadata(&tmp).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(vars["PATH"].starts_with(&fake.display().to_string()), "node's folder first: {}", vars["PATH"]);
        k.hub.close_all_devices();
    }

    #[test]
    fn a_start_line_off_loopback_is_refused() {
        let p = |l: &str| parse_start_line(l, 4100);
        assert_eq!(p(r#"{"port":4100,"url":"http://127.0.0.1:4100"}"#), Some(Ok(4100)));
        assert_eq!(p(r#"{"port":4100,"url":"http://localhost:4100/x"}"#), Some(Ok(4100)));
        assert!(matches!(p(r#"{"port":4100,"url":"http://0.0.0.0:4100"}"#), Some(Err(_))));
        assert!(matches!(p(r#"{"port":4100,"url":"http://192.168.1.9:4100"}"#), Some(Err(_))));
        assert_eq!(p("serve-sim starting…"), None);
        // The port asked for, or one above it with a URL naming it; nothing else.
        assert!(matches!(p(r#"{"port":4100}"#), Some(Err(_))), "a URL is required");
        assert!(matches!(p(r#"{"port":4101}"#), Some(Err(_))));
        assert_eq!(p(r#"{"port":4102,"url":"http://127.0.0.1:4102"}"#), Some(Ok(4102)));
        assert!(matches!(p(r#"{"port":4099,"url":"http://127.0.0.1:4099"}"#), Some(Err(_))));
        assert!(matches!(p(r#"{"port":4102,"url":"http://127.0.0.1:4100"}"#), Some(Err(_))));
        assert!(matches!(p(r#"{"port":4100,"url":"http://127.0.0.1"}"#), Some(Err(_))));
        // A port nobody listens on fails the loopback check.
        // (Port 1, tcpmux: nothing listens there.)
        assert!(loopback_only(1, &[]).is_err());
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(loopback_only(port, &lan_addrs()).is_ok());
    }

    #[test]
    fn pinned_lockfile_ci_and_ignore_scripts() {
        let (k, fake) = kit(false);
        let tools = k.hub.paths().home().join("tools");
        let empty = tools.join(EMPTY_NPMRC);
        let args = install_args(&tools);
        assert_eq!(
            args,
            [
                "ci".to_string(),
                "--prefix".into(),
                tools.to_string_lossy().into_owned(),
                "--ignore-scripts".into(),
                "--no-audit".into(),
                "--no-fund".into(),
                "--no-update-notifier".into(),
                "--registry=https://registry.npmjs.org/".into(),
                format!("--userconfig={}", empty.display()),
                format!("--globalconfig={}", empty.display()),
            ]
        );
        let before = k.hub.device_setup().unwrap();
        assert!(!before.serve_sim.installed);
        assert_eq!(before.install_command, format!("{} {}", fake.join("npm").display(), args.join(" ")));
        // A project .npmrc left in the folder is removed before npm runs.
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&tools).unwrap();
        std::fs::write(tools.join(".npmrc"), "ignore-scripts=false\n").unwrap();
        let after = k.hub.device_tool_install().unwrap();
        assert!(after.serve_sim.installed && after.ready, "{after:?}");
        assert!(!tools.join(".npmrc").exists());
        assert_eq!(std::fs::read(&empty).unwrap(), b"");
        // npm ran exactly the command shown (its folder resolved), with only HOME and PATH.
        let ran = std::fs::read_to_string(fake.join("npm-args")).unwrap();
        assert_eq!(ran.trim_end(), install_args(&std::fs::canonicalize(&tools).unwrap()).join(" "));
        let env = std::fs::read_to_string(fake.join("npm-env")).unwrap();
        let mut names: Vec<&str> = env.lines().filter_map(|l| l.split_once('=')).map(|(n, _)| n).collect();
        names.retain(|n| !["PWD", "SHLVL", "OLDPWD", "_"].contains(n));
        names.sort();
        assert_eq!(names, ["HOME", "PATH"], "{env}");
        assert_eq!(std::fs::metadata(&tools).unwrap().permissions().mode() & 0o777, 0o700);
        // The lockfile npm found pins every package of the tree, exact, with its integrity.
        let lock: Value = serde_json::from_str(&std::fs::read_to_string(fake.join("npm-lock")).unwrap()).unwrap();
        assert_eq!(lock, package_lock());
        assert_eq!(lock["lockfileVersion"], 3);
        let pkgs = lock["packages"].as_object().unwrap();
        assert_eq!(pkgs.len(), TREE.len() + 1);
        for p in TREE {
            let e = &pkgs[&format!("node_modules/{}", p.name)];
            assert_eq!(e["version"], p.version);
            assert_eq!(e["integrity"], p.integrity);
            assert_eq!(
                e["resolved"],
                format!("https://registry.npmjs.org/{0}/-/{0}-{1}.tgz", p.name, p.version).as_str()
            );
            assert!(p.integrity.starts_with("sha512-") && p.integrity.len() == 95, "{}", p.name);
        }
        assert_eq!(pkgs["node_modules/serve-sim"]["integrity"], SERVE_SIM_INTEGRITY);
        assert_eq!(pkgs[""]["dependencies"]["serve-sim"], "0.1.49");
        let pj: Value = serde_json::from_str(&std::fs::read_to_string(fake.join("npm-package")).unwrap()).unwrap();
        assert_eq!(pj["dependencies"], serde_json::json!({"serve-sim": "0.1.49"}));
        // Every dependency named in the tree is in the tree, in range of its exact pin
        // (peers only when they are not optional).
        for p in TREE {
            for (dep, _) in p.deps.iter().chain(p.peers.iter().filter(|(n, _)| !p.optional_peers.contains(n))) {
                assert!(TREE.iter().any(|q| q.name == *dep), "{} needs {dep}", p.name);
            }
        }

        let refused = |k: &Kit, what: &str| {
            let r = k.hub.device_tool_install();
            assert!(matches!(r, Err(HubError::Conflict(ref m)) if m.contains(what)), "{r:?}");
            // The whole node_modules goes, not only serve-sim, and what was written for npm.
            assert!(!tools.join("node_modules").exists());
            for f in ["package.json", "package-lock.json", EMPTY_NPMRC] {
                assert!(!tools.join(f).exists(), "{f} left after a refused install");
            }
            assert!(!k.hub.device_setup().unwrap().serve_sim.installed);
        };
        // serve-sim's integrity, a dependency's version, an extra package, a dependency's
        // integrity: each refused.
        fake_tree(&fake.join("tree"), |l| l[0].2 = "sha512-AAAA".into());
        refused(&k, "integrity");
        fake_tree(&fake.join("tree"), |l| l[0].1 = "0.1.50".into());
        refused(&k, "serve-sim");
        fake_tree(&fake.join("tree"), |l| l.iter_mut().find(|p| p.0 == "sonner").unwrap().1 = "2.1.0".into());
        refused(&k, "sonner");
        fake_tree(&fake.join("tree"), |l| l.push(("@evil/pkg".into(), "1.0.0".into(), "sha512-x".into())));
        refused(&k, "@evil/pkg");
        fake_tree(&fake.join("tree"), |l| l.iter_mut().find(|p| p.0 == "ws").unwrap().2 = "sha512-BBBB".into());
        refused(&k, "ws");
        // npm itself failing.
        fake_tree(&fake.join("tree"), |_| {});
        std::fs::write(fake.join("npm-exit"), "1").unwrap();
        refused(&k, "npm ci failed");
        std::fs::remove_file(fake.join("npm-exit")).unwrap();
        assert!(k.hub.device_tool_install().unwrap().serve_sim.installed);
    }
}
