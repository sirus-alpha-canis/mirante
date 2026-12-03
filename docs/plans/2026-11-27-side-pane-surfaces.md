# Side pane surfaces: "+" opens Terminal, File, Browser, Device

> **For agentic workers:** use superpowers:subagent-driven-development or superpowers:executing-plans. Steps use checkboxes; TDD (failing test → run → implement → run → commit).

**Goal:** a "+" button in a task's side pane opens tabs (and optionally one split) of four surfaces — Terminal, File, Browser, Device (iOS Simulator) — remembered per task.

**Why:** founder request (2026-11-27, dogfooding). T3 Code and cmux let you keep a shell, a file, a dev-server preview and a simulator next to the agent. We studied their behaviour only (clean room; no code or design copied). Founder decisions: the simulator is **interactive via serve-sim** (Apache-2.0); agents get **no** simulator access in v1, a screenshot-only tool later.

## Founder decisions on open questions (defaults taken 2026-11-27; change any of them)
1. PDF in v1: metadata + "Open in Preview" (no pdf.js yet).
2. The person's shell starts in the worktree; `cd` is not restricted (it's the person's own shell).
3. serve-sim is installed into `~/.mirante/tools` only on an explicit click, after showing the exact command; a pre-installed serve-sim is detected too.
4. A hidden device tab pauses its stream.
5. Browser allows `localhost`, `127.0.0.1` and `[::1]`.
6. Up to 4 shells per task.
7. Known limit kept on purpose: the `mirante` CLI run from a person's shell inside a worktree is classified as an agent (worktrees are agent-written). Documented in the tab's help text.

## What exists (read first)
- `apps/cockpit/src/components/SidePane.tsx` shows one `PaneTarget` with Swap and Close. `lib/sidepane.ts` stores `PaneState {open,width,target,swapped}` in `mirante.pane.<task>` (LRU 200) and validates every field it reads back.
- Files (Batch A of `2026-11-12-threads-fanout-side-panels.md`): `task.files` / `task.file` (Person-only, dirfd walk, secrets hidden), `FileView` (highlighter, Markdown, png/jpeg/gif/webp), `QuickOpen` (⌘P).
- PTY: `crates/mirante-daemon/src/driver/pty.rs` (`PtyProcess::spawn`, setsid, `kill_tree`, mirror/fanout). Stream path: `server.rs::attach` → bridge `attach.rs` (batching, acks, re-attach) → Tauri `attach_open/write/ack/close`.
- `Hub::identify` (`hub/dna.rs`) classifies a caller whose cwd is under the worktrees root as `Agent{task:None}`. Kept on purpose.

## Design

### Pane model (cockpit)
- `PaneState` gains `tabs: PaneTab[]` (≤ 8), `active: string`, `split: {dir:"row"|"col", second:string, ratio:number} | null`. `PaneTab = {id, t: PaneTarget}`.
- `PaneTarget` gains `{k:"shell", n}`, `{k:"browser", url}`, `{k:"device", udid}`.
- `loadPane` migrates the old single `target` into one tab; each tab passes `checkTarget` or is dropped.
- "+" menu: Terminal, File… (QuickOpen into a new tab), Browser, Device. Keyboard reachable; tabs close with ×; Swap and Close keep working. Vibely tokens only; all strings in i18n (en, pt).

### 1. Terminal (a person's shell, separate from the agent's PTY)
- Daemon `hub/shells.rs`: a per-task registry of `PtyProcess`, separate from `live` (so it never enters `task_of_tree` / `task_of_tty`).
- Methods (all Person): `shell.open {task, repo?, rows, cols}` → `{shell}`; `shell.attach` (stream, reuses `server::attach` framing); `shell.resize`, `shell.close`, `shell.list`.
- Spawn: `$SHELL` only if listed in `/etc/shells`, else `/bin/zsh`, with `-l`; cwd = task worktree (workspace task: chosen repo); env strips `AGENT_ENV`, `TASK_ENV`, every `MIRANTE_*`, hook/MCP tokens; `TERM=xterm-256color`. Max 4 per task.
- Lifecycle: `kill_tree` on `archive_one`, daemon shutdown and `shell.close`. Not resumed after a daemon restart ("Shell ended" + Restart). memguard reports `kind: shell`, never hibernates it.
- Security: Person-only in `ACCESS`; `shell.attach` reached only through Tauri commands (or `attach_open` with a `kind`), pinned in `security.test.ts`. `TerminalTab` reused with a `source` prop. Nothing ever auto-types into it.

### 2. File
- Reuse `FileView` + `QuickOpen`; one tab per file; opening an already-open file focuses its tab.
- PDF: `worktree_file::Kind::Pdf` by magic `%PDF-`, cap 20 MB; v1 shows size + page count + "Open in Preview" through a pinned Tauri command that opens only the daemon-resolved worktree path.
- SVG shown as text, never rendered.

### 3. Browser (localhost preview)
- `<iframe>`, not a Tauri child webview (needs `unstable`, native overlay z-order/focus/resize problems). Child webview is the fallback if spike S2 fails.
- CSP: add `frame-src http://localhost:* http://127.0.0.1:* http://[::1]:*` to `csp` and `devCsp`. Nothing else changes; `frame-src` also governs in-frame navigation, so no internet origin loads.
- iframe: `sandbox="allow-scripts allow-forms allow-same-origin"` (the dev server's own origin), no `allow-top-navigation`/`allow-popups`/`allow-modals`; `referrerpolicy="no-referrer"`; `allow=""`.
- Address bar: `URL`-parsed; `http:` only; host localhost / 127.0.0.1 / [::1]; explicit port 1–65535; no userinfo. Reload, Back, "Open in browser" (existing opener allowlist).
- Framing refused (X-Frame-Options / frame-ancestors): "This server can't be shown here" + "Open in browser".
- Optional: suggest ports seen as `http://localhost:NNNN` in shell/agent output.

### 4. Device (iOS Simulator via serve-sim)
- serve-sim (verified from its GitHub README 2026-11-27): Apache-2.0, Apple Silicon only; needs Node 20+, Xcode CLT, a booted simulator (it doesn't boot). Bundled Swift helper serves `/helper/<udid>/stream` (MJPEG) and `/helper/<udid>/control` (WebSocket input). Flags: `--no-preview`, `-p`, `-d <udid>`, `--auth-token`, `--detach`, `--allow-exec` (off by default). Loopback may be accepted without a token — spike S1 checks.
- Daemon `hub/devices.rs` runs `node <~/.mirante/tools/serve-sim@PINNED>/…/cli.js --no-preview -p <random free port> -d <udid> --auth-token <32 random bytes>`. Never `--detach`, never `--allow-exec`. Env cleared to HOME + minimal PATH (node's dir); `TMPDIR=~/.mirante/sim/tmp` (SafeDir, 0700). No shell. After start, check the port answers on 127.0.0.1 and not on the LAN address.
- simctl via the hardened runner: `xcrun simctl list devices available --json`, `list runtimes --json`, `boot`, `shutdown`; no shell, timeout, capped stdout, udid matched against a UUID pattern and the list.
- Methods (all Person): `device.setup` → `{arm64, xcode, ios_runtime, node{found,version}, serve_sim{installed,version}}`; `device.list`; `device.boot`; `device.shutdown` (cockpit confirms); `device.tool_install` (explicit click; shows `npm install --ignore-scripts --no-audit --no-fund serve-sim@<pinned>` with `--prefix ~/.mirante/tools`; then checks version + pinned integrity hash); `device.stream_start` / `device.stream_stop` (bridge-internal).
- Frames: the bridge proxies. Tauri `device_stream_open(udid)` calls `device.stream_start` from Rust; `{port, token}` stays in the bridge and never reaches JS (`device.stream_start` is absent from `ALLOWED`, asserted by a test). The bridge parses MJPEG (bearer header, multipart, frame ≤ 4 MB), keeps only the latest frame, sends JPEG bytes over a Tauri `Channel` with the `attach.rs` ack model, ≤ 30 fps, paused while the tab is hidden. JS draws with `createImageBitmap(new Blob([bytes]))` on a `<canvas>`; `img-src` unchanged.
- Input: `device_input(id, ev)` with a closed enum validated in the bridge: `touch{phase,x,y}` (0..1), `key{code}`, `text` (≤ 1 KB), `button{home|lock|volume_up|volume_down}`, `rotate` → control WebSocket (`tungstenite`; check `deny.toml`).
- Pane: setup checklist (Xcode / iOS runtime / Node missing, Install serve-sim), device picker grouped by runtime, Refresh, Boot, Shutdown, live canvas.
- Lifecycle: one serve-sim per device, shared and ref-counted by open streams, stopped 60 s after the last viewer; killed on daemon shutdown; a task's streams released on archive; the device is never shut down without a click. memguard reports `kind: tool` with "Stop device stream". `device.setup` notes a booted device costs ~1–2 GB.
- Residual risk: another local process could reach the helper port; with `--auth-token` it needs the token. Agents can already run `xcrun simctl`, so no new privilege.

## Batches
### Batch 0 — spikes (`docs/spikes/FINDINGS-surfaces.md`)
- [ ] S1: serve-sim `--auth-token` covers loopback + helper port; exact control-WebSocket schema for the pinned version; `--ignore-scripts` still leaves a runnable helper.
- [ ] S2: WKWebView iframe at `http://localhost` from `tauri://localhost`; `window.__TAURI_INTERNALS__` undefined inside; `invoke` from that origin refused; in-frame link to `https://example.com` blocked by `frame-src`. *(Static part done 2026-11-27, see Batch B As built; the live run is a founder check in `docs/dogfood/side-pane-surfaces.md` §D. `docs/spikes/FINDINGS-surfaces.md` not written: file creation was refused in the session.)*
- [ ] S3: MJPEG bandwidth/CPU at 30 fps through a Tauri Channel.

**As built (S1, desk version, 2026-11-27):** read from the published package (unpkg `serve-sim@0.1.49`: `README.md`, `src/request-trust.ts`, `src/device-session.ts`, `src/middleware.ts`, `src/runtime.ts`, `Sources/SimNative/HIDInjector.swift`, bundled `dist/serve-sim.js`) and the npm registry. Nothing installed or run.
- *Pinned*: `serve-sim@0.1.49`, Apache-2.0, `engines.node >=20`, bin `dist/serve-sim.js`, integrity `sha512-Q2SC29YDY30+qrfNA7Auv4etGqe++FYT3bionmpnKi3kd1xgisI/ohSyrrLqD9N5UsBMXjITcVecxMCQAV5sgg==` (shasum `14a563d49b536cb90b797bea1df23350cbdc8c6d`). Deps `ws`, `sonner`, `inspect-webkit`. The package has **no install/postinstall script**; the Swift code ships prebuilt in `dist/native` (an in-process native module, not a separate helper process or port), so `--ignore-scripts` should still leave it runnable (founder check).
- *CLI (deviation from the plan's Design)*: `-d` is **`--detach`**, not the device. The device is **positional**: `serve-sim --no-preview -q -p <port> --auth-token <t> <udid>`. `-p` is a *starting* port (it may move up if taken), so the supervisor reads the port from the start line instead of assuming it. `-q` = JSON-only output; the start line is `{pid, port, device, url, streamUrl, wsUrl}`. `SERVE_SIM_CONTROL=0` disables its background control daemon (set in the env). *As built*: the token is passed as `SERVE_SIM_AUTH_TOKEN` in serve-sim's environment, not as `--auth-token` on argv (where `ps` shows it to every local user); serve-sim reads either (`resolveAuthToken(flag ?? env.SERVE_SIM_AUTH_TOKEN)`, and its own message says `--auth-token <token> (or SERVE_SIM_AUTH_TOKEN)`), re-read in the 0.1.49 bundle on 2026-11-28.
- *Bind*: `127.0.0.1` by default (`listen(port, host ?? "127.0.0.1")`).
- *Auth (`request-trust.ts`)*: **`--auth-token` does not cover loopback.** A request is "trusted loopback" when the TCP peer is 127.0.0.0/8 or ::1, it carries no forwarding header, and `Host` names a loopback host; those pass with no token. Only non-loopback callers must send `Authorization: Bearer <token>` (or the `serve_sim_auth` cookie); `?token=` is never accepted. So any local process of the same machine can reach the stream and input without the token; the token only matters if the port were ever reachable off-box. Residual risk unchanged in kind (agents can already run `xcrun simctl io`/`serve-sim` themselves). The bridge still sends the bearer, and the supervisor checks the port does not answer on the LAN address.
- *Stream*: `GET /helper/<udid>/stream.mjpeg`, `Content-Type: multipart/x-mixed-replace; boundary=frame`; each part `--frame\r\nContent-Type: image/jpeg\r\nContent-Length: N\r\n\r\n<jpeg>\r\n`.
- *Control*: WebSocket `ws://127.0.0.1:<port>/helper/<udid>/ws`. **Binary** frames: byte 0 = tag, rest = UTF-8 JSON. `0x03` touch `{type:"begin"|"move"|"end", x, y}` (0..1); `0x04` button `{button:"home"|"swipe_home"|"app_switcher"|"lock"|"siri"|"side_button"}` or `{page, usage, phase:"down"|"up"|"press"}` (volume = consumer page 0x0C, usage 0xE9 up / 0xEA down); `0x06` key `{type:"down"|"up", usage}` (USB HID keyboard page 0x07); `0x07` orientation `{orientation:"portrait"|"portrait_upside_down"|"landscape_left"|"landscape_right"}`; others (multitouch, scroll, crown, pose…) not used. There is **no text message** on the socket: the bridge turns `text` into key down/up pairs (US layout, ASCII printable + Return/Tab/Backspace; other characters refused). Server → client: `0x82` config JSON (screen size, orientation). The bridge's upgrade sends `Origin: http://127.0.0.1:<port>` (same-origin with `Host`). *Correction (2026-11-28, `middleware.ts` / `runtime.ts` at 0.1.49 re-read)*: the `/helper/<udid>/ws` upgrade has **no** CSRF check at all: `handleUpgrade` → `attachHidInProcess` checks neither `Origin`, nor loopback trust, nor the token (the HTTP handler's trust/token gate and its "cross-origin non-GET → 403" rule run on `request` only). So a web page in the person's browser that guesses the port could open the control socket and send touches and keys while serve-sim runs. *CORS*: no serve-sim response sets `Access-Control-Allow-Origin` (or any CORS header), so a cross-site page cannot read the MJPEG stream or any JSON reply. Not patched (serve-sim runs as is); kept short instead: serve-sim runs only while viewed plus `STREAM_GRACE` (10 s), on a random port.

### Batch A — "+" menu, tabs, Terminal, File
- [x] 1. `lib/sidepane.ts` tabs/split/migration (tests: migrates single target, drops bad tabs, caps at 8, split ratio clamps).
- [x] 2. `SidePane.tsx` + new `PaneTabs.tsx`: tab strip, "+" menu, split (tests: + opens each surface, tabs persist per task, Escape closes menu).
- [x] 3. Daemon `hub/shells.rs`, `mirante-ipc` types, `ACCESS` (tests: `shell_env_has_no_agent_markers`, `shell_is_not_a_live_session`, `archive_kills_shells`, `fifth_shell_refused`, `$SHELL not in /etc/shells falls back`, `shells_are_a_persons_only`).
- [x] 4. `shell.attach` server stream; bridge `attach.rs` `Target::{Task,Shell}`; Tauri commands pinned in `security.test.ts`.
- [x] 5. `TerminalTab` `source` prop + "Shell ended / Restart".
- [x] 6. File tabs + PDF `Kind` (`pdf_detected_by_magic_not_extension`); pinned `open_path_external` with a daemon-resolved path.
- [x] 7. i18n `pane.add.*`, `shell.*` (en, pt).

**As built (Batch A, 2026-11-27):**
- *Pane model* (`lib/sidepane.ts`): `PaneState {open, width, tabs, active, split, swapped}`; the old `target` field is gone (`activeTarget(p)` reads it). Helpers `openTab` (same target → focus its tab, a file's line updated; else reuse the shown tab unless it is a shell or `fresh`; past 8 the oldest tab that is neither shown, beside nor a shell goes), `closeTab`, `focusTab` (the split's second clicked → they swap), `toggleSplit` (active + next/previous), `freeShell`, `clampRatio` (20..80%). Tab ids are `t<n>`.
- *"+" menu* (`PaneTabs.tsx`) has **Terminal** and **File…** only; Browser and Device join in Batches B and C. Keyboard: ↓ opens it, ↑/↓ move, Escape closes (shared `useDismiss`) and focus returns to "+". Tabs: WAI-ARIA tablist with ←/→/Home/End, × per tab. Split: one button, row direction only from the UI (the model keeps `col`).
- *Daemon* (`hub/shells.rs`): `shell.open {task, n, repo?, rows, cols}` — the plan's `{task, repo?, rows, cols}` gained `n` (1..4) so a cockpit that restarts finds its tab's shell again through `shell.list` (`ShellView {shell, task, n, cwd}`). A workspace task's shell starts in the workspace folder, or in `repo`'s worktree when named (the cockpit does not offer the repo choice yet). Exited shells are pruned lazily (list/open/attach). `Hub::identify` is unchanged; `task_of_tree` / `task_of_tty` became `pub(crate)` only so the test `shell_is_not_a_live_session` can call them. The env scrub removes every `MIRANTE_*`, `MIRANTE_TASK`/`MIRANTE_TASK_ID`/`MIRANTE_SESSION_ID` (even when the daemon has none), `NESTED_SESSION_ENV` and `SCRUB_PREFIXES`; credentials stay (it is the person's shell). Shutdown ends shells first (`close_all_shells`).
- *Stream*: `server.rs` shares one `pipe()` between `attach` and `shell.attach` (detach before joining the output pump). Bridge `attach::Target::{Task, Shell}` with `open_target`; `open` stays for tasks. Tauri `shell_attach_open(shell, rows, cols, on_msg)`; writes/acks/close reuse `attach_write/ack/close`. `shell.open/resize/close/list` are in the bridge allowlist; `shell.attach` is not (both pinned in `rpc.rs` and `security.test.ts`).
- *TerminalTab* takes `source: {kind:"task"} | {kind:"shell", shell, n, onEnd}`. A shell's stream ending calls `onEnd` (no re-attach loop, no boot/connection kicks); files pasted or dropped into a shell are not stored as attachments (a text paste is xterm's). `ShellTab.tsx` lists, then attaches to a running shell, starts one only for a tab just added with "+" (`markFresh`), else shows "Shell ended" + Restart. Closing a shell's tab calls `shell.close`.
- *PDF*: `worktree_file::Kind::Pdf {pages}` by `%PDF-` (read past the 2 MiB cap up to `pdf_max` 20 MiB; page count from `/Type /Page` objects, `None` when compressed). IPC `FileKind::Pdf` + `FileView.pages`. Tauri `open_path_external(task, path)` asks `task.file {stat}`, refuses anything the daemon does not call a PDF, re-checks the path, runs `/usr/bin/open -a Preview -- <abs>` with a cleared environment.
- *Not done in Batch A*: memguard does not report shells as `kind: shell` yet (shells are outside `live`, so they are never hibernated); suggested in Batch C's memguard step.
- Tests: daemon `hub::shells` (8, incl. the six the plan names, `$SHELL` fallback as `shell_not_in_etc_shells_falls_back`), `access::shells_are_a_persons_only`, `server::shell_attach_streams_the_persons_shell_both_ways`, `files::task_file_names_a_pdf…`; core `pdf_detected_by_magic_not_extension`; bridge `a_shell_attaches_through_shell_attach…`; Tauri `only_a_pdf_the_daemon_resolved_opens_in_preview`; cockpit sidepane (6 new), Detail side pane (5 new), TerminalTab shell source (2), FileView PDF/SVG (2). Founder checklist: `docs/dogfood/side-pane-surfaces.md`.
- *Review fixes (daemon)*: an open racing an archive or shutdown re-checks `Archiving`/`Archived` and the shutdown flag under the state lock after its insert and kills its shell (`an_open_racing_{an_archive,shutdown}_leaves_no_shell`, via a test hook in the check→insert window); archiving closes shells only after `check_checkouts` passes (`a_refused_archive_keeps_the_shells`); the workspace-folder cwd goes through `real_path` like the others (`a_swapped_workspace_folder_is_refused`); the scrub also drops `TERMINAL_ENV`, `TERM_PROGRAM`, `STY`, `ZELLIJ*`; every terminal size (shell open/attach/resize, agent attach/resize) is clamped to 10..=500 rows x 40..=1000 cols (`term_size`). A person's login shell in a worktree runs agent-written files (`.envrc`, prompt hooks, `.zshrc`-sourced per-directory config) like any `cd` there: it is the person's shell in agent-written territory. Accepted residual risk: `open_path_external` re-checks the path, then `open` runs on it (a TOCTOU swap between the two is possible, of a file the daemon already called a PDF).

### Batch B — Browser
- [x] 1. CSP `frame-src`; `security.test.ts` asserts the exact `frame-src` and that no capability has `remote`.
- [x] 2. `BrowserTab.tsx` + `lib/localurl.ts` (tests: refuses https, other hosts, userinfo, missing port, file:; exact sandbox flags).
- [x] 3. Framing-refused fallback; optional port suggestions (not built, see As built).

**As built (Batch B, 2026-11-27):**
- *CSP*: `frame-src http://localhost:* http://127.0.0.1:*` in `csp` and `devCsp`. **`[::1]` left out** (deviation from decision 5): a CSP host source cannot name an IPv6 literal, so the address bar refuses it too. `security.test.ts` pins the exact directive, that `capabilities/` holds only `default.json` with no `remote`, that `lib.rs` adds no capability, the frame's attributes, and that `BrowserTab.tsx` is the only component that frames.
- *Address bar* (`lib/localurl.ts`, `checkLocalUrl(input, self)`): accepts `3000` and `localhost:3000/x` (http:// added), returns `URL`'s normalized href; refuses with a reason (`parse/scheme/host/port/userinfo/self`). `:80` counts as missing (URL drops it). `self` is `window.location.origin`: in a dev build the cockpit's own `http://127.0.0.1:1420` is refused (same-origin with `allow-same-origin` would reach the app).
- *Pane*: `PaneTarget {k:"browser", url}` (`""` = nothing typed yet; a stored URL is re-checked, a bad one drops the tab); `retarget(p, id, target)` updates a tab in place as it navigates. "+" menu: Terminal, File…, Browser; a blank Browser tab already open is focused instead of a second. Tab name: `localhost:3000`.
- *BrowserTab.tsx*: Back is the address bar's own history (a cross-origin frame's history is unreadable, so links clicked inside are not in it); Reload remounts the frame; Open in browser uses `openUrl` (the opener allowlist). Framing refused: on `load`, a readable `contentDocument` means it is not the dev server's page (that one is cross-origin) → "This server can't be shown here" + Open in browser. What WebKit shows for a port nobody listens on is unverified.
- *Not built*: port suggestions from shell/agent output (optional).
- *S2 statically* (Tauri 2.12.5 / wry 0.57.1 source): an invoke is `Origin::Local` only from the `tauri://` page, under `devUrl`/`frontendDist`, or a registered scheme (`is_local_url`); wry names a postMessage by the posting frame's URL, the `ipc://` protocol by its `Origin` header; with no `remote` capability a framed page gets nothing. Tauri's and the three plugins' init scripts are main-frame only, so the frame has no `__TAURI_INTERNALS__` or invoke key. The live S2 run (loads, no `__TAURI_INTERNALS__`, invoke refused, `https://example.com` blocked in-frame, mixed content) is the founder's: `docs/dogfood/side-pane-surfaces.md` §D.
- Tests: cockpit `localurl` (7), `BrowserTab` (13), sidepane (2 new), Detail side pane (1 new, 1 updated), security (2 new).

### Batch C — Device (serve-sim)
- [x] 1. `hub/devices.rs` + simctl JSON parsing (fixtures in `hub/testdata`, fake `xcrun` via env override; tests: `udid_must_be_listed`, `setup_reports_missing_node_xcode_runtime`, `non_arm64_reports_unsupported`).
- [x] 2. serve-sim supervisor (tests: `never_passes_allow_exec_or_detach`, `random_port_and_token_per_start`, `refcount_stops_after_grace`, `daemon_shutdown_kills_tree`, `env_is_cleared`).
- [x] 3. `device.tool_install` (tests: `pinned_version_and_ignore_scripts`, `refused_without_person`).
- [x] 4. Bridge `device.rs`: MJPEG parser with caps (`oversize_frame_drops_stream`, `latest_frame_wins`), input enum (`text_over_1k_refused`, `coords_outside_0_1_refused`); Tauri `device_stream_open/close/input` pinned; `device.stream_start` absent from `ALLOWED`.
- [x] 5. `DeviceTab.tsx`: checklist, picker, canvas, pointer + keyboard forwarding with focus capture.
- [x] 6. memguard `kind: tool` reporting.
- [x] 7. `THIRD_PARTY_NOTICES.md`: serve-sim (Apache-2.0, run as a separate program, not bundled).

**As built (Batch C, 2026-11-28):**
- *Daemon* (`hub/devices.rs`, 3061922; S1 desk findings in 1c49e23): serve-sim pinned to 0.1.49; its loopback endpoints need no token (S1), so the token is defence in depth only; control frames are binary (tag byte + JSON). `device.tools` / `device.stop` added beyond the plan for the memory guard.
- *Bridge* (`device.rs`, 8212041): MJPEG with caps, latest frame only, `MAX_INFLIGHT` 2 unacked, ≥ 33 ms apart; the input enum is closed and checked (`check_input`). **No `tungstenite`**: a minimal RFC 6455 client in the file (no new dependency, so no `deny.toml` change). **No pause command**: pausing is closing the stream (the daemon keeps serve-sim for `STREAM_GRACE`, 60 s).
- *Tauri* (`lib.rs`): `device_stream_open(udid, task, on_frame)` → stream id (JPEG raw on the channel, then `{"type":"end","why"}`), `device_frame_ack(id)` (the ack model; stands in for a pause command), `device_input(id, ev)`, `device_stream_close(id)`; window destroy closes every stream. Signatures pinned in `security.test.ts`.
- *Cockpit*: `DeviceTab.tsx` (setup checklist; Install only when serve-sim is the one thing missing besides what the person installs, i.e. Apple silicon and Node present; picker by runtime via `<optgroup>`; Boot / Shut down behind an inline confirm; canvas via `createImageBitmap(new Blob([jpeg]))`, acked after each draw; closed on `visibilitychange` hidden and on unmount, i.e. another pane tab; pointer → touch 0..1 with capture; printable keys as `text`, a fixed set of named keys as `key` down/up, ⌘/Ctrl shortcuts not sent, paste as `text`; Home, Lock, Volume ±, Rotate cycling four orientations). `PaneTarget {k:"device", udid}` (udid "" or a UUID; anything else drops the tab), "+ → Device", tab name "Device". `lib/daemon.ts` wrappers. en + pt.
- *memguard*: the daemon already reported serve-sim trees as `kind: "tool"` (`device.tools`, never in `live`, never hibernated). The cockpit's memory panel now lists them under "Helper programs" (memory, viewers) with **Stop device stream** (`device.stop`), polled every 15 s while the daemon is connected.
- *Not built*: the device's name in the tab label (it says "Device"); a keyboard layout other than US (the bridge refuses characters it cannot type, and the tab shows the error).
- Tests: Tauri `a_device_stream_ends_with_json_saying_why`; cockpit `DeviceTab` (12), `daemon` device wrappers (1), sidepane (1), Detail "+ → Device" (1, and the menu list), MemoryPanel helper programs (1), security pins. Founder checklist: `docs/dogfood/side-pane-surfaces.md` §E.

### Batch D — later, not v1
- Agent `device_screenshot` MCP tool: own task only, read-only, no input, each screenshot shown to the person in Steps, rate-limited.

## Out of scope (v1)
Android; agent input to the simulator; file editing; browser outside localhost; devtools; shells surviving a daemon restart; `simctl create`; Intel Macs.

Sources: https://github.com/EvanBacon/serve-sim · its package README.
