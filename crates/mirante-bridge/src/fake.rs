//! A scripted stand-in for `mirante-daemon` on a real Unix socket: the same framing and
//! method names, canned answers, events pushed by the test. Every request is recorded.
use std::io::{BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mirante_ipc::rpc::{code, read_line, write_line, Notification, Request, Response, RpcError};
use mirante_ipc::types::{method, SubscribeParams};
use serde_json::{json, Value};

#[derive(Default)]
struct Shared {
    calls: Vec<(String, Value)>,
    boot_id: String,
    events: Vec<Value>,
    tasks: Vec<Value>,
    subscribers: Vec<UnixStream>,
    open: Vec<UnixStream>,
    dna: crate::fake_dna::DnaDemo,
    skills: crate::fake_skills::SkillsDemo,
    /// Removed on `daemon.shutdown` (nothing answers there any more).
    socket: PathBuf,
    /// `device.stream_start`'s answer (else not found).
    device_grant: Option<Value>,
}

#[derive(Clone)]
pub struct FakeDaemon {
    pub socket: PathBuf,
    shared: Arc<Mutex<Shared>>,
}

impl FakeDaemon {
    /// Binds `socket` and serves until the process ends.
    pub fn start(socket: &Path) -> FakeDaemon {
        let _ = std::fs::remove_file(socket);
        let listener = UnixListener::bind(socket).expect("bind fake daemon socket");
        let shared = Arc::new(Mutex::new(Shared {
            boot_id: "boot-1".into(),
            socket: socket.to_path_buf(),
            ..Default::default()
        }));
        let s = shared.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let s = s.clone();
                std::thread::spawn(move || serve(s, conn));
            }
        });
        FakeDaemon { socket: socket.to_path_buf(), shared }
    }

    pub fn calls(&self) -> Vec<(String, Value)> {
        self.shared.lock().unwrap().calls.clone()
    }

    pub fn methods(&self) -> Vec<String> {
        self.calls().into_iter().map(|(m, _)| m).collect()
    }

    /// Waits until `method` was called `n` times.
    pub fn wait_calls(&self, method: &str, n: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.methods().iter().filter(|m| *m == method).count() >= n {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// The `TaskView` JSON values served by snapshots and `task.list`.
    pub fn set_tasks(&self, tasks: Vec<Value>) {
        self.shared.lock().unwrap().tasks = tasks;
    }

    /// Appends an event (next `seq`) and sends it to every subscriber. Returns its seq.
    pub fn push_event(&self, task: Option<&str>, kind: &str, payload: Value) -> u64 {
        let mut s = self.shared.lock().unwrap();
        let seq = s.events.len() as u64 + 1;
        let ev = json!({"seq": seq, "boot_id": s.boot_id, "task_id": task, "kind": kind, "payload": payload, "ts_ms": 1_700_000_000_000u64 + seq});
        s.events.push(ev.clone());
        let line = Notification::new(method::EVENT, ev);
        s.subscribers.retain_mut(|w| write_line(w, &line).is_ok());
        seq
    }

    /// Sends `line` as is to every subscriber (for undecodable input); not recorded.
    pub fn push_raw(&self, line: &str) {
        let mut s = self.shared.lock().unwrap();
        s.subscribers.retain_mut(|w| w.write_all(format!("{line}\n").as_bytes()).is_ok());
    }

    /// Closes every open connection (as a daemon restart would), keeping the boot id.
    pub fn drop_connections(&self) {
        let mut s = self.shared.lock().unwrap();
        for c in s.open.drain(..) {
            let _ = c.shutdown(Shutdown::Both);
        }
        s.subscribers.clear();
    }

    /// `device.stream_start` answers this grant (a test's MJPEG / control server).
    pub fn set_device_grant(&self, port: u16, token: &str) {
        self.shared.lock().unwrap().device_grant =
            Some(json!({"stream": "s1", "udid": "5B8E9D9C-0F0A-4A6B-9D0E-1C2B3A4D5E6F", "port": port, "token": token}));
    }

    /// A new boot: later subscriptions get a full snapshot whatever they ask for.
    pub fn set_boot(&self, boot: &str) {
        self.shared.lock().unwrap().boot_id = boot.into();
    }
}

fn record(shared: &Arc<Mutex<Shared>>, req: &Request) {
    shared.lock().unwrap().calls.push((req.method.clone(), req.params.clone()));
}

fn serve(shared: Arc<Mutex<Shared>>, conn: UnixStream) {
    let Ok(mut writer) = conn.try_clone() else { return };
    if let Ok(c) = conn.try_clone() {
        shared.lock().unwrap().open.push(c);
    }
    let mut reader = BufReader::new(conn);
    while let Ok(Some(line)) = read_line(&mut reader) {
        let Ok(req) = serde_json::from_str::<Request>(&line) else {
            let _ = write_line(&mut writer, &Response::err(None, RpcError::new(code::PARSE, "bad json")));
            continue;
        };
        record(&shared, &req);
        match req.method.as_str() {
            method::EVENTS_SUBSCRIBE => return subscribe(&shared, req, writer, reader),
            method::ATTACH | method::SHELL_ATTACH => return attach(req, writer, reader),
            _ => {
                let resp = match answer(&shared, &req.method, &req.params) {
                    Ok(v) => Response::ok(req.id, v),
                    Err(e) => Response::err(Some(req.id), e),
                };
                if write_line(&mut writer, &resp).is_err() {
                    return;
                }
            }
        }
    }
}

fn answer(shared: &Arc<Mutex<Shared>>, m: &str, p: &Value) -> Result<Value, RpcError> {
    let mut s = shared.lock().unwrap();
    let s = &mut *s;
    if let Some(r) = s.dna.answer(m, p, &s.tasks) {
        return r;
    }
    if let Some(r) = s.skills.answer(m, p, &s.tasks) {
        return r;
    }
    match m {
        method::DAEMON_STATUS => Ok(json!({
            "pid": 1, "boot_id": s.boot_id, "version": "fake", "live_sessions": 0, "auto_resume": true,
            "memory": {"level": "normal", "total": 17_179_869_184u64, "free": 476_053_504u64,
                "available": 7_730_941_132u64, "swap_used": 0, "swap_total": 0, "paused": false,
                "kernel_level": "normal", "kernel_source": "macos"},
        })),
        method::DAEMON_SHUTDOWN => {
            let _ = std::fs::remove_file(&s.socket);
            Ok(json!({}))
        }
        method::TASK_LIST => Ok(Value::Array(s.tasks.clone())),
        method::TASK_GET => s
            .tasks
            .iter()
            .find(|t| t["id"] == p["task"])
            .cloned()
            .ok_or_else(|| RpcError::new(code::NOT_FOUND, format!("no task {}", p["task"]))),
        method::PERMISSION_LIST | method::TASK_EVENTS => Ok(json!([])),
        method::DEVICE_STREAM_START => {
            s.device_grant.clone().ok_or_else(|| RpcError::new(code::NOT_FOUND, "no available iOS simulator"))
        }
        method::DEVICE_LIST | method::DEVICE_TOOLS => Ok(json!([])),
        method::DEVICE_SETUP => Ok(json!({"arm64": true, "xcode": false, "ios_runtime": false,
            "node": {"found": false}, "serve_sim": {"installed": false, "pinned": "0.1.49"},
            "install_command": "npm ci --prefix ~/.mirante/tools --ignore-scripts --no-audit --no-fund --no-update-notifier --registry=https://registry.npmjs.org/ --userconfig=~/.mirante/tools/mirante-empty.npmrc --globalconfig=~/.mirante/tools/mirante-empty.npmrc",
            "ready": false})),
        method::DAEMON_SETTINGS => {
            Ok(json!({"auto_resume": p["auto_resume"].as_bool().unwrap_or(true), "forced_by_env": false,
                      "summaries": p["summaries"].as_str().unwrap_or("none")}))
        }
        method::REPO_FILES => {
            let q = p["query"].as_str().unwrap_or("").to_lowercase();
            let demo = ["README.md", "src/lib.rs", "src/login.rs", "src/session.rs", "docs/design.md", "Cargo.toml"];
            Ok(json!(demo.iter().filter(|f| f.to_lowercase().contains(&q)).collect::<Vec<_>>()))
        }
        // A checkout with work in progress: the cockpit suggests working in place.
        method::REPO_STATE => Ok(json!({"branch": "feature/checkout", "default_branch": "main", "detached": false,
            "changed": 380, "untracked": 12})),
        method::TASK_FILES => {
            let q = p["query"].as_str().unwrap_or("").to_lowercase();
            let demo = ["README.md", "src/lib.rs", "src/login.rs", "docs/design.md", ".env"];
            Ok(json!(demo.iter().filter(|f| f.to_lowercase().contains(&q)).collect::<Vec<_>>()))
        }
        method::TASK_FILE => {
            let path = p["path"].as_str().unwrap_or("");
            let text = format!("# {path}\n\nA demo file from the fake daemon.\n");
            Ok(json!({"path": path, "abs": format!("/tmp/fake-worktree/{path}"), "size": text.len(),
                      "kind": "text", "text": text, "lang": "markdown"}))
        }
        method::GROUP_CREATE => Ok(json!({"id": "g1", "kind": p["kind"], "title": p["goal"], "goal": p["goal"],
            "branch": p["branch"], "created_at": 1})),
        method::GROUP_GET | method::GROUP_ARCHIVE => Ok(json!({"group": {"id": p["group"], "kind": "compare",
            "title": "demo", "goal": "demo", "branch": "mirante/demo", "created_at": 1}, "members": []})),
        method::GROUP_SYNTHESIZE => {
            Ok(json!({"text": "Operator request: synthesize (fake daemon).", "expect": "fake"}))
        }
        method::TASK_THREAD => s
            .tasks
            .iter()
            .find(|t| t["id"] == p["task"])
            .cloned()
            .ok_or_else(|| RpcError::new(code::NOT_FOUND, format!("no task {}", p["task"]))),
        method::TASK_ORCHESTRATE => s
            .tasks
            .iter()
            .find(|t| t["id"] == p["task"])
            .cloned()
            .map(|mut t| {
                t["orchestration"] = json!(p["enabled"].as_bool().unwrap_or(false));
                t
            })
            .ok_or_else(|| RpcError::new(code::NOT_FOUND, format!("no task {}", p["task"]))),
        method::TASK_SPAWN_PROPOSALS => Ok(json!([])),
        method::TASK_SPAWN_REVIEW => Ok(json!({"proposal": {"id": p["id"], "parent_id": "t1",
            "status": if p["accept"] == true { "accepted" } else { "rejected" }, "goal": "demo", "agent": "claude",
            "created_at": 1, "parent_title": "demo", "parent_branch": "mirante/demo"}})),
        method::TASK_SUMMARIZE => {
            Ok(json!({"summary": "idle · A demo summary from the fake daemon.", "by": "deterministic"}))
        }
        method::TASK_SUBAGENTS => {
            let now =
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
            Ok(json!([
                {"id": "a7386d060a40b63d6", "agent_type": "Explore", "description": "Find the login handlers",
                 "status": "done", "started_ms": now - 95_000, "ended_ms": now - 60_000, "tools": 7,
                 "last_text": "The login flow lives in src/login.rs and src/session.rs.", "permissions": [], "pending": 0},
                {"id": "a9ef71ae0212bb123", "agent_type": "general-purpose", "description": "Run the test suite",
                 "status": "running", "started_ms": now - 40_000, "tools": 2,
                 "last_text": "Running cargo test…", "permissions": [], "pending": 0}
            ]))
        }
        _ => Ok(json!({})),
    }
}

fn subscribe(shared: &Arc<Mutex<Shared>>, req: Request, mut writer: UnixStream, mut reader: BufReader<UnixStream>) {
    let p: SubscribeParams = serde_json::from_value(req.params).unwrap_or_default();
    {
        let mut s = shared.lock().unwrap();
        let last = s.events.len() as u64;
        let resume = p.since_seq.filter(|q| p.boot_id.as_deref() == Some(s.boot_id.as_str()) && *q <= last);
        let snap = match resume {
            Some(q) => json!({"boot_id": s.boot_id, "seq": q, "tasks": [], "resumed": true}),
            None => json!({"boot_id": s.boot_id, "seq": last, "tasks": s.tasks, "resumed": false}),
        };
        if write_line(&mut writer, &Response::ok(req.id, snap)).is_err() {
            return;
        }
        let from = resume.unwrap_or(last) as usize;
        for ev in &s.events[from..] {
            let _ = write_line(&mut writer, &Notification::new(method::EVENT, ev.clone()));
        }
        if let Ok(w) = writer.try_clone() {
            s.subscribers.push(w);
        }
    }
    // Hold the connection until the client goes away.
    let mut sink = [0u8; 64];
    while matches!(reader.read(&mut sink), Ok(n) if n > 0) {}
}

/// Answers `{input: true}`, writes a banner, then echoes every input byte back.
fn attach(req: Request, mut writer: UnixStream, mut reader: BufReader<UnixStream>) {
    if write_line(&mut writer, &Response::ok(req.id, json!({"input": true}))).is_err() {
        return;
    }
    let _ = writer.write_all(b"fake terminal\r\n");
    let mut buf = [0u8; 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if writer.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
    let _ = writer.shutdown(Shutdown::Both);
}

/// A task view as the daemon serves it (`TaskView`: the task flattened plus live facts).
pub fn task_json(id: &str, repo: &str, branch: &str, agent: &str, status: &str) -> Value {
    json!({
        "id": id, "title": format!("goal of {branch}"), "repo_path": repo,
        "worktree_path": format!("/wt/{branch}"), "branch": branch, "agent": agent,
        "goal": format!("goal of {branch}"), "notes": "", "lifecycle": "active", "status": status,
        "created_at": 1, "updated_at": 2, "live": true, "boot": "ready", "needs_you": 0, "queued": 0,
        "detail": null
    })
}
