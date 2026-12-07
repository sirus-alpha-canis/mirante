# Changelog

All notable changes to Mirante. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions follow [Semantic Versioning](https://semver.org/) (0.x: anything may change). Every
crate and the app share one version. How a release is cut: [RELEASING.md](RELEASING.md).

## [Unreleased]

### Added

- **Where a task runs: a new worktree from a base, or work in place.** Home's composer has
  a **Where** chip under the goal for a single-repo target: **New worktree from [base ▾]**
  (the checkout's current branch by name, or its default branch) or **Work in place** (the
  agent runs in your checkout itself, on its branch with its uncommitted changes). It
  stays a new worktree until you pick: when the checkout looks like work in progress it
  highlights Work in place and says why, and your pick sticks per repo. It is not
  offered for a folder or fan-out, a detached HEAD, or a checkout another task holds (named).
  CLI: `mirante new <repo> --here` (refuses `--branch`, `--base`, `--repos`, `--all`,
  `--group`, `--trust`); `mirante ls` says "(in place · <folder>)". New daemon method
  `repo.state` (person-only).
- **In-place tasks in Detail.** An "in place · ~/…" badge (and a marker on Home's cards and
  rows); **Diff** toggles **Uncommitted** / **Since task start** (a working-tree snapshot
  taken when the session first starts); deleting says the folder, branch and changes stay,
  and never offers "Delete anyway".
- **Checkout moved.** When an in-place checkout switches branch under the agent, a
  `checkout_moved` event, an amber note in Detail and a feed line say where it went;
  auto-resume is skipped until it is back.

### Changed

- A new worktree's base is stored with the task (`base_ref`), and **Diff** compares
  against it even after the main checkout switches branch. Without `--base`, the CLI starts
  a new worktree from the checkout's current branch by name.

### Security

- Working in place writes to your real checkout, like running the agent there by hand.
  Nothing auto-approves (`--trust` refused, Claude in manual mode with a deny rule for the
  checkout's `.mirante/`, Codex in its sandbox). One in-place task per checkout (a store
  lock); paths are realpathed and re-checked on each access; recovery and the orphan sweep
  never touch the checkout or the person's own processes there. See SECURITY.md for the
  residual identity risk.
- In place, after review: "since task start" snapshot objects live under
  `~/.mirante/tmp/snapshots/<task>/` (never the repository's `.git/objects`), each snapshot
  git run is time-limited, and they go with the task. A failed first snapshot is recorded
  and "since task start" says why instead of using a later one. A checkout that holds
  Mirante's home or worktrees root is refused. Side-pane file reads work in place (same
  descriptor walk and secret hiding). A Codex task in place on a checkout with `.mirante/`
  is warned about before sending and recorded; notes it writes stay unreviewed.

## [0.4.0] — 2026-12-03

### Added

- **Side pane tabs and a "+" menu.** The side pane keeps tabs per task (up to eight, and
  one split side by side); a pane saved before tabs comes back as one tab. **+ → Terminal**
  opens your own login shell in the task's worktree (`$SHELL` when `/etc/shells` lists it,
  else zsh; up to four per task). It is not an agent session: no agent markers in its
  environment, never in the live sessions, never resumed; closing its tab, archiving the
  task or stopping the daemon ends it with everything it started. **+ → File…** quick-opens
  a file into a new tab (an open file focuses its tab). A PDF (by its `%PDF-` bytes, up to
  20 MB) shows its size and page count with **Open in Preview**; SVG stays text.
- **Side pane Browser tab.** **+ → Browser** shows a local dev server (`http://localhost` or
  `127.0.0.1`, an explicit port; no https, other hosts, user or password, IPv6, or Mirante's
  own page) in an iframe: sandboxed to the server's own origin (no popups, top navigation or
  modals), no referrer, no delegated features, and the CSP's `frame-src` keeps every page
  inside it on those hosts. Tauri grants no remote origin, so the page cannot call Mirante.
  Back (the addresses typed), Reload, **Open in browser**; a server that refuses to be framed
  says so. The address is remembered with the tab.
- **Side pane Device tab (iOS Simulator).** **+ → Device** checks what it needs (Apple
  silicon, Xcode, an iOS runtime, Node 20+, serve-sim 0.1.49) and installs serve-sim only on
  a click, into `~/.mirante/tools`: `npm ci --ignore-scripts` from a pinned lockfile of its
  whole dependency tree, against the public npm registry and none of your npm config, then
  every installed package checked against the pinned versions (the command is shown
  first). Only that copy is ever run. Simulators are grouped by runtime, with Refresh, Boot
  and Shut down (asked first). A booted one streams into the tab (up to 30 fps; the bridge
  proxies serve-sim's MJPEG, whose port and token never reach the page) and takes taps,
  typing while focused (US layout), Home, Lock, Volume and Rotate; every input is checked by
  a closed set in the bridge. The stream closes while the tab or window is hidden, when the
  page reloads or stops acking; serve-sim stops 10 s after the last viewer, on archive and
  on daemon shutdown. The memory panel lists it as a helper program with **Stop device
  stream** (never hibernated). **Known limit:** serve-sim needs no token from loopback and
  its control socket checks no `Origin`, so while it runs a local program or a web page
  that finds its port can send input to the simulator (not read its screen, not reach
  anything outside it).

### Changed

- **A folder's repositories fit on one line under the goal**: "Changes: none — read-only in
  all N · Choose repos…", or a chip per chosen repository. **Choose repos…** opens a list
  with a filter, "Select all shown", arrow keys and space. A repository your goal names is
  suggested (at most five, marked "from your goal"). The worktree explanation moved to a
  "?" tooltip. What is sent to the daemon is unchanged.
- Docs and tests use neutral example names.

### Fixed

- **A task that was never started reads "not started"**, not "starting" forever; an ended
  session reads "session ended" (or "hibernated"), a booting one "starting", a live one with
  no steps yet "waiting for a message". Detail offers **Start** instead of Resume for a task
  that never ran.
- **Person shells:** a shell opened while its task was being archived (or the daemon shut
  down) is ended instead of outliving it; an archive refused for uncommitted work no longer
  ends the task's shells; a workspace folder is checked like a worktree before a shell
  starts there; tmux / screen / zellij variables no longer leak in; terminal sizes are
  capped (also the agent's terminal).
- **Device:** starting serve-sim no longer blocks the daemon's other device calls; a start
  racing an archive or shutdown lets go of its stream; Node 20 is checked again right
  before a start; serve-sim's reported port is validated; a refused install leaves nothing
  behind; masked server WebSocket frames are refused.
- `pin-project-lite` 0.2.19 (0.2.17 was yanked).

## [0.3.0] — 2026-11-27

### Added

- **Attachments: paste, drop and pick images and files.** In the goal field, the message
  composer and a group child's steer box: ⌘V of a screenshot or a file, a drop from Finder,
  or the paperclip. Each file shows as a chip (a thumbnail for an image, its size, ×
  to remove). The daemon stores it in the task's own folder (mode 0600; an image up to 10
  MB, any other file up to 25 MB, 20 per message) and the agent gets its path as an
  operator-supplied line; Codex also gets each image as a `localImage` input, and Claude may
  read that one folder. **A `.har` is redacted before it is stored** (cookies, auth and
  session headers, credential query parameters, tokens anywhere), as are text files; the
  chip says "N secrets removed". In the **Terminal** tab a pasted or dropped file is stored
  the same way and its quoted path typed in (inside bracketed paste when the program asked
  for it). After a daemon restart the chips clear and ask you to attach again.

### Changed

- **The cockpit takes Vibely's palette** (neutral greys; the state colours from Vibely's
  semantic scales): "working" is blue now instead of cyan, needs-you amber, ready green,
  failed red. Radii are 4 / 8 / 12. Every text colour still passes WCAG AA in both themes.
  The product name stays Mirante.
- **The UI font is Nunito Sans** (3.101, one variable woff2, SIL OFL 1.1), Vibely's open
  sans, in place of Inter; JetBrains Mono stays for code and the terminal. Still bundled,
  still no network fetch.
- **The mark is Vibely's ribbon** (used by permission of its owner; the code license does not
  cover it) beside "Mirante", in the top bar, the launch splash and the app icon. The splash
  draws the wordmark as outlines and the ribbon draws in once (no motion with reduced
  motion), instead of the orbiting Orb-Dot.
- **Components in Vibely's language, at Mirante's density**: the primary button stays
  neutral ink and the others are outlined; destructive answers (Stop the session, Archive,
  Archive tasks and remove, Retire, Reject proposal) are red; fields get a 1px border; state
  pills and state labels are tinted chips; cards and dialogs are rounded 12; floating notes
  get an amber left stripe (errors a red one); dialogs dim the window to 60%. No gradients.
- **A thread card's stripe is its thread's state** (amber needs you, blue working, green
  ready) instead of always blue.
- **The folded System memory line** in the rail shows the level dot and the size ("7.2 GB");
  the full line ("normal · 7.2 GB free") is its tooltip and what VoiceOver reads. It no
  longer gets cut off at the rail's width.

### Fixed

- **Brain: an unreviewed note's label is readable again**; the dashed ring's stroke no longer
  runs over its text.
- **`mirante daemon stop` returns once the daemon is gone**, so a `stop` followed by `start`
  no longer races the old daemon.
- **The cockpit no longer locks up on a slow machine**: a clock hook re-rendered in a loop.
- A session's process tree is killed completely on stop (the count is taken before the
  group signal).

## [0.2.0] — 2026-11-16

### Highlights

- **A calmer cockpit ("Observatório")**, and the app ships its own fonts (no network fetch).
- **Rules is a top-level view**: what each agent receives, per project or per task.
- **Tasks across several repositories** of a folder added to Projects.
- **A side pane in a task's Detail**, **⌘P** to quick-open the task's files, and **Open in
  editor** at the line.
- **Fan-out groups**: one goal to several agents (`@claude @codex …`, `@claude ×3 …`).
- **Threads**: a task started from a message or answer, bound to a PR, issue, branch or that
  message, with its own conversation, worktree and notes.
- **Claude's own subagents** listed read-only in a Claude task's Detail.
- **Orchestration proposals**: agents may propose sub-tasks (off by default); a person
  decides each one.
- **The memory guard is advisory by default**: memory pressure no longer blocks work.
- **Local builds are signed** with a stable local identity (`scripts/install.sh`), and an
  opt-in **LaunchAgent** (`mirante daemon install-agent`) starts the daemon at login.
- **Hardening**: worktree files are read by the daemon only (no symlinks, no `.git`,
  capped, secrets behind Reveal), Markdown previews keep raw HTML as text, and thread
  summaries drop terminal escapes.

### Fixed

- **Thread summaries keep no terminal escapes.** The deterministic summary (stored when a
  thread's agent finishes an answer, and `task.summarize` without a model) passed ESC, BEL
  and other control characters through from the agent's text; each line is now stripped
  like the CLI's `group` output (dogfood threads finding 1).
- **Archiving a parent no longer leaves its threads and sub-tasks open.** `task.archive` on
  a task with open threads or agent-proposed children is refused with a conflict naming
  them, unless `cascade: true` (`mirante archive <task> --cascade`): every child and the
  task are checked first (a dirty one, or a live one without `stop: true` / `--stop`,
  refuses before anything is archived or stopped), then the children are archived, then
  the task. `group archive` takes its tasks' children with it the same way. In the app a
  task's Detail has **Archive**, asked inline; a parent lists its open threads and sub-tasks
  with "Archive all (N)" / Cancel, and Remove from Projects archives children before their
  parents (finding 2).
- **`mirante ls` puts a parent's threads and sub-tasks under it**, indented
  (`  └ thread PR #12 · …`, `  └ spawn …`); groups are shown as before (finding 3).
- **macOS no longer keeps asking for Documents access.** Local builds were ad-hoc signed,
  so macOS identified the app and the binaries by their cdhash and forgot every answer at
  the next build. `scripts/dev-sign.sh` (new; run by `scripts/install.sh` on macOS unless
  `--no-sign`) creates a self-signed "Mirante Local Signing" identity once in the login
  keychain and signs the four binaries and Mirante.app with it (hardened runtime): the
  designated requirement stays the same across rebuilds. The app also stopped running
  `mirante-daemon --version` every two minutes (the binary usually sits in a checkout under
  `~/Documents`): it asks at each daemon boot only, and runs the binary once per build of
  the file (same path, size, mtime and inode: the cached answer).

### Added

- **Threads, fan-out and side panels** (`docs/plans/2026-11-12-threads-fanout-side-panels.md`;
  checklist and results in `docs/dogfood/threads.md`).
  - **A side pane in a task's Detail** (⌘\\, resizable, remembered per task): a worktree file
    (highlighted by Mirante's own small highlighter; Markdown as a safe preview where raw HTML
    stays text and only GitHub/localhost links open), the Diff, Steps, another task's terminal
    or diff, a memory note, a skill, one of Claude's own agents, a thread's notes. **⌘P**
    quick-opens the task's files; paths in Read/Edit steps and ⌘-click on `path:line` or an
    OSC 8 `file://` link in the terminal open there (Claude runs with `FORCE_HYPERLINK=1`).
    **Open in editor**: VS Code or Cursor at the line, Zed, Sublime Text or Xcode (those
    installed), or the default text editor. Files are read by the daemon only (`task.files`,
    `task.file`, person-only): no symlink, no `.git`, capped, images by magic bytes (never
    SVG), `.env` and keys behind Reveal. The webview's capabilities and CSP are unchanged.
  - **Fan-out groups.** `@claude @codex <goal>` or `@claude ×3 <goal>` compares agents on one
    goal; a goal with bullets offers "Fan out to N". A group is a lightweight row (no
    worktree, no session) with up to 8 children named `<prefix>--<n>-<agent|slug>`; Home folds
    it into one row, ⌘J and notifications group it, and each member shows its siblings
    (status, last answer, diff stat, Steer, Terminal and Diff in the pane, permission cards).
    **Synthesize…** previews the siblings' answers fenced as data and sends them to a new task
    or into a child only if they did not change meanwhile. Archive is all or nothing. CLI:
    `mirante fanout <repo> --agents a,b <goal>`, `mirante group <g>`, `mirante group archive
    <g>`, `mirante new … --group <g>`. Store migration 0011.
  - **Claude's own agents, read-only.** A Claude task's Detail lists the subagents Claude starts
    (type, description, running/done, tool calls, latest text) from its hooks
    (`SubagentStart` now included) and side transcripts; a subagent's permission card says
    "from subagent <type>". Nothing steers them.
  - **Threads.** "New thread from this" on a message or answer makes a task bound to a PR,
    issue, branch or that message, with its own conversation, worktree (from the parent's
    branch) and notes (8 KiB, redacted). The notes and link reach the agent in the
    conversation as a fenced `<mirante-thread>` block: at start, after a resume, and once
    after each edit. A queued message is moved, a delivered one copied. The parent shows one
    compact card per thread; a second thread on the same object is refused, naming the open
    one. Summaries: Mirante's own (status, last answer, diff stat), or, only on a click and
    only when Settings → Thread summaries is `claude`, your Claude CLI run tool-less (no
    tools, MCP, hooks or settings; checked once per Claude binary; about $0.01). Codex is not
    offered. No CLI for threads yet. Store migrations 0012 and 0014.
  - **Agents may propose sub-tasks; a person decides each one.** Off by default per task
    (Detail's Orchestration switch or `mirante spawn on <task>`, from the next session). The
    agent gets `mirante-orchestrator` (`task_spawn`, always asked by Claude; `task_children`
    and `task_result`, read-only, other agents' text wrapped as data). Each proposal is a card
    (Edit, Create child, Reject; or `mirante spawn ls|accept|reject`, which needs the typed word
    at a terminal and refuses an agent's environment). A child starts in manual mode, one
    level deep, its goal never mined. No budget: nothing is created without you. Store
    migration 0013.

- **Tasks across several repositories of a folder.** A folder added to Projects (a group,
  e.g. "acme (25)") is now a dispatch target: its row in the Repository picker, or
  `@claude acme <goal>`. A checklist under the field picks the repositories the task may
  change (the ones the goal names are pre-checked; Select all). Each gets a worktree on one
  branch under `~/.mirante/worktrees/_workspaces/<slug>/`, where the agent runs;
  `MIRANTE_WORKSPACE.md` (also as `AGENTS.md`, and imported by `CLAUDE.md`) lists them and
  the folder's other repositories as read-only (Claude gets a read rule for the folder).
  `task.create` takes `repos` (the folder in `repo`), `task.diff` returns one section per
  repository; the Diff tab and the turn card show them with an Open PR each; archive
  removes every worktree or refuses naming each dirty one. Repositories of different
  clients get no skills and no repo memory. CLI: `mirante new <folder> --repos a,b` or
  `--all`; `mirante ls` shows "(acme: web-shop, api-gateway)". Store migration 0010.
  The folder is the agent's working directory, so Mirante never follows a `<repo>` swapped
  for a symlink (reads, diffs, archive and removal refuse it), refuses `/`, your home or a
  folder holding Mirante's own as a projects folder, gives Claude one read rule per
  read-only repo of the task's client (none when the clients are mixed) with `.env`, keys
  and `.git` denied, and puts back the text it wrote in `MIRANTE_WORKSPACE.md`/`AGENTS.md`/
  `CLAUDE.md` at each session start (migration 0014).

- **`mirante daemon install-agent` / `uninstall-agent` (macOS).** An opt-in per-user
  LaunchAgent, `com.mirante.daemon` (`~/Library/LaunchAgents`): launchd starts the daemon at
  login and whenever the CLI or the app starts it, so the daemon is its own responsible
  process and its agents' file access no longer asks in the app's name. The plist holds the
  daemon path, `MIRANTE_HOME`, the log and PATH, LANG and `MIRANTE_*` only (never tokens).
  Run in a terminal, never from an agent session; `uninstall-agent` refuses while sessions
  are live; `scripts/uninstall.sh` removes it. `mirante daemon status` says when it is
  installed.

### Changed

- **A calmer cockpit ("Observatório").** Surfaces instead of borders, color only for state
  (amber needs you, cyan working, green ready), no brand accent, type 12/13/15/20, in light
  and dark (following macOS). A 36px top bar (Home mark, where you are, quiet view tabs,
  daemon health, what needs you, ⌘K) and a 24px status line (daemon, system memory, what
  needs you, the view's keys). Cards are borderless with a 3px state stripe and one primary
  action; labels and pills lose their borders. The composers lose their big buttons: one
  field that grows from one line, a small send arrow inside it (quiet until there is text),
  the context as plain-text tokens (`claude · shop · ⎇ branch`), a faint ⌘↵ hint; in a
  task, the arrow steers and ⌥ queues. The terminal waits for its font before its first fit.

- **The cockpit ships its fonts.** Inter 4.1 (one variable woff2) for the UI and JetBrains
  Mono 2.304 (regular and bold woff2) for code and the terminal are bundled into the app
  (SIL OFL 1.1; licenses in `apps/cockpit/src/assets/fonts/` and THIRD_PARTY_NOTICES.md),
  so the look no longer depends on what is installed on the Mac; nothing is fetched (the
  CSP allows fonts from the app only). The terminal loads JetBrains Mono before its first
  fit, so the PTY is sized in the real font's cells. About 540 KB more in the app.

- **Memory pressure no longer blocks work.** The memory guard is advisory by default: on
  macOS "warn" pressure (most of the time on a busy Mac) it no longer pauses new sessions,
  queued deliveries or auto-resume. It still shows the level, swap, what is available and
  each session's memory, offers to hibernate the largest idle session (rate-limited), and
  under sustained *critical* pressure still hibernates an IDLE session itself. A new
  setting, **Pause new sessions under memory pressure** (*Off* / *Only when critical* /
  *When elevated*; `daemon.settings`' `pause_new_sessions_under_pressure`, saved in
  `settings.json`), brings pausing back; `MIRANTE_MEMGUARD_PAUSE=off|critical|elevated`
  decides it for one daemon. `daemon.status` and the memory view say which applies, and
  `mirante watch` / `mirante doctor` print `pausing: off`. The dispatch box never disables
  Dispatch for memory: under pressure it shows a quiet hint instead of the red "System
  memory is tight".
- **The Repository chip opens a picker.** Clicking anywhere on "Repository <name>" opens
  the projects (grouped by folder like the rail, foldable; hidden projects left out), with
  the search focused, ↑/↓/Enter to pick (←/→ fold a group), Escape or a press outside to
  close, and the chosen one checked. A long name is cut, its full path in the tooltip. It
  used to be a text field that selected its text on click. The Agent chip's label and
  arrow are one click target.

### Fixed

- **The top bar's "needs you" pill said "– of 1"** when no task was open. It now says just
  "1 needs you" ("2 need you"…), and "· i of n" only while going through them (⌘J).

- **`@claude <goal>` in the dispatch box no longer demands `<repo>/<branch>`.** Only the
  agent is required: the repository is the toolbar's (or a project named as the second
  word, any case), and the branch is named by Mirante from the goal (`mirante/<slug>`,
  `-2`, `-3`… when taken) unless typed as `project/branch`. A word with a `/` that names no
  project is part of the goal. The agent and repository chips stay usable in `@` mode (the
  agent chip follows the `@` word) and a hint shows the target (`→ web-shop · ⎇
  mirante/…`, branch editable). With no repository at all the form says "Pick a
  repository". The CLI's `mirante new` already names the branch when `--branch` is left out.

- **The × next to a project in the rail did nothing** for a project that still had tasks
  (it was listed because of its tasks, so dropping it from the saved list changed nothing,
  silently). Every project now has a × that works: with no tasks it goes at once; with
  tasks it asks inline: **Archive tasks and remove** (live sessions stopped first,
  worktrees removed, branches kept; a dirty worktree the daemon refuses is listed with why
  and an **Open task**, and its project stays) or **Hide from Projects** (tasks kept; the
  project and its tasks leave the rail and Home; **Show hidden projects (n)** brings them
  back).

### Added

- **Add project takes a folder of repositories.** A folder that is no git checkout is looked
  into (two levels deep, symlinks never followed, hidden / `node_modules` / `target` /
  `dist` / `build` skipped, capped and time-limited; the app's new `scan_repos` command,
  read-only) and the repositories found are listed to pick: main ones picked, linked
  worktrees not ("worktree of …"). The picked ones sit under the folder's name in the
  rail, foldable, with one × for the group. A folder added before (not a repository) shows
  "… is a folder, not a repository" with **Scan it for repositories**. Past 8 projects the
  list gets a filter.

### Changed

- **Rules is a top-level view** in the app's top bar, next to Brain and Skills (⌘R; Ctrl+R
  off macOS, which never reloads the window). A project picker (the selected project by
  default, works with repo memory off), the Claude / Codex switch, and **For** to show
  what one of the project's tasks received. ⌘K has "Go to Rules" and, with a task open,
  "Rules this task received"; a task's **Rules this agent received** opens the view on
  that task (Esc goes back to it). The app reopens on Rules if it closed there. Brain no
  longer has a Notes | Rules switch: it is the notes graph only.

## [0.1.0] — 2026-11-09

The first release: prebuilt binaries for macOS (Apple silicon and Intel) on GitHub Releases
and a Homebrew formula for the CLI, daemon, hook and MCP server
(`brew install sirus-alpha-canis/tap/mirante`). The desktop app is built from source until
signed releases.

### What exists today

- **Daemon** (`mirante-daemon`): one per `MIRANTE_HOME`, SQLite as the single owner of
  state, JSON-RPC over a local Unix socket (`0600`, peer uid checked) with a per-identity
  method allowlist that tells a person from a Mirante-launched agent.
- **Agents**: Claude Code (its interactive CLI in a PTY; status from hooks and transcript)
  and Codex (`codex app-server` over JSON-RPC), each task in its own git worktree, under
  your own logins. Steer now or queue for the turn end; interrupt, stop, resume on the
  native conversation, hibernate and wake.
- **Permissions**: persisted cards answered once by a person; nothing auto-approved, no
  skip-permission flags. Claude dialogs are answered in the terminal by default; the
  daemon types an answer only with `MIRANTE_CLAUDE_INLINE_ANSWERS=1` and transcript
  evidence. A red badge when a Claude session leaves manual mode.
- **Memory guard**: per-session budgets, pause under pressure, hibernate the largest idle
  session under sustained critical pressure; orphan processes and checkouts reported by
  `mirante doctor`. Auto-resume after a daemon restart.
- **Repo memory (DNA)**, opt-in per repo: cited Markdown notes in `.mirante/memory/`,
  flagged stale when the cited code changes; agents read and propose through
  `mirante-mcp`; a person reviews; `mirante memory check --offline` for CI.
- **Skills**: a reviewed, linted, signed (ssh-keygen ed25519) library scoped per client,
  injected into each new session in the agent's native form; opt-in learning from
  repeated instructions. Mirante never edits `~/.claude` or `~/.codex`.
- **CLI** (`mirante`): every core action of the app.
- **Desktop app** (Tauri 2 + React): Home inbox across projects, dispatch form, task detail
  (Steps, Terminal, Diff, Memory), grid, Brain, Skills, command bar, English and
  Portuguese.

### Added

- Distribution: `.github/workflows/release.yml` builds `mirante`, `mirante-daemon`,
  `mirante-hook` and `mirante-mcp` for `aarch64-apple-darwin` and `x86_64-apple-darwin` on a
  `v*` tag and publishes `mirante-<version>-<target>.tar.gz` (binaries, LICENSE,
  THIRD_PARTY_NOTICES.md, README.md) with `SHA256SUMS` as a GitHub Release; with the
  `HOMEBREW_TAP_TOKEN` secret it also updates the formula in
  [sirus-alpha-canis/homebrew-tap](https://github.com/sirus-alpha-canis/homebrew-tap).
  `scripts/homebrew-formula.sh` writes that formula. Steps: `RELEASING.md`.
- `scripts/install.sh` (build, link into `~/.local/bin`, warm up, start the daemon,
  doctor; `--app`, `--prefix`, `--no-start`), `scripts/uninstall.sh` (`--purge` only with a
  typed confirmation) and `scripts/try.sh` (a tour with a fake agent; `--smoke` for CI).
- `mirante --version` / `-V`, also answered by `mirante-daemon`, `mirante-hook` and
  `mirante-mcp`.
- Per-command help (`mirante <command> --help`, `mirante help <command>`); a usage error
  prints that command's usage only.
- `mirante new` without `--branch` names the branch `mirante/<words-of-the-goal>` with the
  app's rule (`-2`, `-3`… when taken); both check one shared set of test vectors.
- `mirante archive --stop`.
- `mirante app` (alias `mirante open`) opens the desktop app on macOS, starting the daemon
  first unless `--no-daemon`. It opens `$MIRANTE_APP`, `/Applications/Mirante.app`,
  `~/Applications/Mirante.app` or the build in the CLI's own checkout, and says how to
  build the app when there is none. `mirante daemon start|restart` on a terminal end with
  a hint to it (the daemon has no window).
- `scripts/install.sh --install-app` copies the built app to `/Applications` (an older copy
  is replaced after you confirm, or with `--yes`); its next steps suggest `mirante app`.
- `mirante --verbose` keeps the daemon's error codes in error messages.
- **Brain → Rules** and a task's **Rules this agent received**: every instruction layer a
  Claude or Codex session reads (managed, global, project, local, nested, and what Mirante
  adds), with contents as plain text, `@imports`, settings with secrets masked, and missing
  places greyed; read-only, works with repo memory off. Daemon: `rules.layers` (a person
  only). Loading rules: `docs/agents/instruction-layers.md`.
- The daemon reports its build (`<commit>[-dirty].<unix seconds>`, embedded at compile
  time; `MIRANTE_BUILD_ID` / `SOURCE_DATE_EPOCH` for reproducible builds) in
  `daemon.status` and `mirante-daemon --version`. When the running daemon is older than the
  binary on disk the app shows "Mirante was updated — restart the daemon…" with a
  **Restart daemon** button (also in place of "Update Mirante" in Rules, repo memory and
  Skills), and `mirante doctor` prints "restart with: mirante daemon restart".
- README: Quickstart, Troubleshooting, Uninstall and an Environment reference;
  `SECURITY.md`; issue templates; Dependabot and `cargo deny` in CI.

### Changed

- The CLI waits up to 30 s for a starting daemon (the first launch of a fresh build is
  scanned by macOS) and says so; commands that auto-start at once start one daemon.
- `task.create` refuses a folder that is not a git repository (or has no commit) and an
  agent binary the daemon cannot find, before any branch or worktree exists.
- Error messages no longer end in the daemon's internal "(code N)".
- `mirante doctor` names the wrapper shims it skipped.
- The app's auto-named branches fold ß, æ and œ to ss, ae and oe, like the CLI's.
- The app's top bar: the Orb-Dot mark and "Mirante" are the Home button (⌘1); the
  separate Home tab is gone.
- The left rail's System memory panel shows one muted line, the latest notice of the last
  10 minutes (a hibernate suggestion only while pressure is still elevated), and the rest
  under **History**.

### Fixed

- `mirante daemon status` with a `MIRANTE_HOME` too long for a socket path says so instead
  of "not running".
- A daemon that exits during startup is reported with the end of its log, not
  "No such file or directory (os error 2)".

[Unreleased]: https://github.com/sirus-alpha-canis/mirante/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/sirus-alpha-canis/mirante/releases/tag/v0.4.0
[0.3.0]: https://github.com/sirus-alpha-canis/mirante/releases/tag/v0.3.0
[0.2.0]: https://github.com/sirus-alpha-canis/mirante/releases/tag/v0.2.0
[0.1.0]: https://github.com/sirus-alpha-canis/mirante/releases/tag/v0.1.0
