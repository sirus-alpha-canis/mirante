# Where a task runs: a new worktree from a chosen base, or work in place

> **For agentic workers:** use superpowers:subagent-driven-development or superpowers:executing-plans. Steps use checkboxes; TDD.

**Goal:** when creating a task, the person picks where it runs:
- **New worktree:** today's behaviour, with a base branch they can pick.
- **Work in place:** the agent runs in the existing checkout, on its current branch, with its uncommitted changes.

The cockpit preselects in place when the checkout looks like work in progress.

**Why:** dogfooding, 2026-12-07. Someone on `feature/checkout` with 380 uncommitted files asks an agent to continue. Today the task lands in a fresh worktree without those files. The real checkout is read-only for the agent, and git will not check out the same branch twice. T3 Code lets a conversation run in the project folder or in a new worktree; we studied behaviour only (clean room).

**Finding:** the clients already send `base: "HEAD"` (`DispatchComposer.tsx`). `WorktreeManager::create_at` falls back to `current_branch(repo)`, and `diff.rs` diffs against the checkout's current branch. So a new worktree already starts from the checkout's current commit. What hurts is that uncommitted work stays behind, the read-only rule and the branch lock. In place is the real feature.

## Founder decisions (defaults taken 2026-12-07; change any of them)
1. Per-repo in place inside workspace tasks: deferred. In place is single-repo in v1.
2. In-place Codex keeps `workspace-write` + `on-request`: the same as running `codex` there by hand. The cockpit says so.
3. A manual start after the checkout moved to another branch: warn only. Auto-resume is refused.
4. The cwd fallback in `identify` is not extended to in-place checkouts, so the person's own terminal there stays Person.
5. Default diff scope: **Uncommitted**, with **Since task start** one click away.

## Design
1. **Base for a new worktree.**
   - Default: the checkout's current branch, sent **by name**.
   - Stored in `tasks.base_ref`.
   - `diff.rs` uses the stored base. Older tasks fall back to the live current branch.
   - The cockpit chip lists local branches, with `main` one click away.
2. **Work in place.** `CreateTask.place: "worktree" | "in_place"` (default `worktree`).
   - **Path checks:** the daemon realpaths `repo`.
     - It must equal `git rev-parse --show-toplevel`.
     - It must not be bare, have no commits or be on a detached HEAD.
     - It must not be inside `~/.mirante` or the worktrees root (raw and canonical), and must not be `$HOME` or `/`.
   - **Refused combinations:** `in_place` with `repos`, `group`, a thread, a spawn or `--trust`.
   - **What is stored:** `repo_path = worktree_path = <canonical checkout>`, `branch` = its current branch, `placement = in_place`, `start_head` = the HEAD sha.
   - No git write happens at creation.
3. **The lock.** A partial unique index on `tasks(worktree_path) WHERE placement='in_place' AND lifecycle!='archived'`.
   - It survives restarts.
   - A second task is a `Conflict` that names the task already holding the checkout.
4. **One accessor for the folder.** `Hub::checked_worktree` becomes `Hub::task_dir`.
   - In-place tasks: canonicalize, then require it equals the stored path, is still the git top level and is still outside the root.
   - Every caller goes through it: diff, diff_stat, files, shells, rules, dna.
5. **Diff.**
   - `uncommitted` = the working tree vs HEAD, plus untracked files.
   - `since_start`: at session start, snapshot the working tree as a tree object (a temp index under the session dir, `GIT_INDEX_FILE=… git add -A && git write-tree`). The scope diffs that snapshot against a fresh one, so the agent's work stands apart from what was already there.
6. **Delete/archive.**
   - `check_checkouts` and `remove_checkouts` do nothing for in-place tasks. `discard`/force is refused.
   - Recovery only marks the task archived. Shells close and the session dir goes.
   - The folder, branch and changes are never touched.
7. **The branch moved under the agent.**
   - At each turn end (Stop hook) and at session start/resume, compare `symbolic-ref HEAD` with `task.branch`.
   - On a mismatch:
     - a `checkout_moved {from,to}` event;
     - a `TaskView.checkout_moved` flag;
     - a banner in Detail;
     - auto-resume is refused.
8. **Identity.**
   - An in-place agent is still recognised by its process tree, tty and env markers (`AGENT_ENV` / `TASK_ENV`).
   - Person shells scrub the markers.
   - `access.rs` is unchanged apart from `repo.state` (Person).
9. **memguard.**
   - `find_orphans` stays scoped to the worktree root, so the person's own dev server is never killed.
   - It adds orphans found by an env marker that names an in-place task: ppid 1, same uid.
10. **Launch.**
    - Claude: cwd = the checkout, manual permission mode, plus a deny rule for `Edit/Write(//<checkout>/.mirante/**)`.
    - Codex: unchanged.
    - DNA and skills read `repo_path`, which is the checkout itself.

## Security
- An agent in place writes to the person's real checkout. That is no worse than starting claude or codex there by hand, and nothing auto-approves:
  - `--trust` is refused;
  - Claude starts in manual mode;
  - Codex asks for anything beyond its sandbox.
- One in-place task per checkout; SQLite holds the lock.
- Every path is realpathed and checked again at each access.
- A branch switch is warned about, and auto-resume stops.
- Concurrent edits by the person are not prevented; "since task start" tells them apart.
- Residual risk: an in-place agent that scrubs its env and leaves its process tree and tty is seen as a Person, because there is no cwd fallback. This is documented; identity checks are defence in depth.

## Tasks
### Batch A: daemon, core, store, CLI
- [x] A1 migration `0015_task_placement.sql` (`placement` with CHECK and default `worktree`, `base_ref`, `start_head`, the partial unique index, a trigger that keeps `placement` fixed). `model.rs` `Placement`, `store.rs`. Tests:
  - `in_place_lock_is_unique_per_checkout`
  - `archived_in_place_frees_the_lock`
  - `placement_is_fixed`
  - *As built:* `Placement` (`worktree` default, serialized only when `in_place`), `Task`/`NewTask` gain `placement`, `base_ref`, `start_head`. A second in-place task fails with `CoreError::CheckoutHeld { path, task_id }` (checked in the insert transaction; the index is the backstop, `task_id` empty then).
- [x] A2 `worktree.rs` `in_place_problem(path, root, home)`. Tests:
  - `in_place_refuses_subfolder_bare_detached_home_and_mirante_paths`
  - `in_place_refuses_symlinked_path_into_root`
  - *As built:* `in_place_checkout(path, root, home) -> Result<InPlaceCheckout {path, branch, head}, String>` does the checks and returns what the hub stores; `in_place_problem` is its `.err()`. Paths under `~/.mirante` or the root are refused before any git runs there.
- [x] A3 ipc `CreateTask.place`, `TaskDiffParams.scope`, `TaskView.checkout_moved`, and `repo.state` → `{branch, default_branch, detached, changed, untracked, in_place_task}`. `access.rs` (`repo.state` = Person); the classification test still passes.
  - *As built:* `Place` (`worktree` | `in_place`, omitted on the wire when `worktree`), `DiffScope` (`uncommitted` | `since_start`), `TaskDiffParams`, `RepoStateParams`/`RepoState`, `method::REPO_STATE`. `checkout_moved` is always false until A6; `repo.state` is dispatched from A4 and `task.diff` takes `TaskDiffParams` from A5. Test: `placement_fields_are_additive_on_the_wire`.
- [x] A4 `hub/mod.rs`: in-place create, `task_dir`, no-op checkouts, discard refused. Tests:
  - `in_place_task_runs_in_the_checkout`
  - `archive_in_place_keeps_folder_branch_and_changes`
  - `second_in_place_on_same_checkout_conflicts`
  - `in_place_refused_for_workspace_group_thread_trust`
  - *As built:* `Hub::create_in_place` (refuses `repos`, group, thread, spawn, a branch, a base other than `HEAD`, and anything inside Mirante's home or root; no git write). Worktree tasks now store `base_ref` (the given base, else the checkout's current branch). `task_dir` replaces `checked_worktree` everywhere; in place it re-checks canonical path, top level and root/home each access. Force/discard on an in-place task is a `Conflict` before anything changes. `repo.state` is dispatched (`Hub::repo_state`). Trust: the daemon has no per-task trust flag (it is the CLI's auto-answer), so the `--trust` refusal lands in A9; the test covers the rest. Extra tests: `task_dir_of_an_in_place_task_is_checked_at_each_access`, `count_status_counts_renames_once`.
- [x] A5 `diff.rs`: stored base and the since-start snapshot. Tests:
  - `in_place_diff_is_worktree_vs_head`
  - `since_start_hides_preexisting_changes`
  - `diff_uses_recorded_base_after_checkout_switch`
  - *As built:* `task.diff` takes `TaskDiffParams`. Worktree tasks diff against `base_ref` when it still resolves, else the live current branch (older tasks). In place: `uncommitted` = `git diff HEAD` + untracked (`base: "HEAD"`); `since_start` diffs the newest `checkout_snapshot` event's tree against a fresh snapshot (`base: "task start"`, `untracked` empty), a `Conflict` when there is none yet. `diff::snapshot_tree` copies the checkout's index into a temp index (so only changed files are hashed), runs `add -A` + `write-tree` through the hardened git, and only writes objects. The temp index lives in `<mirante home>/tmp` (daemon-private), not the session dir, and is removed after. The tree id is kept in a store event, not a file, so an agent cannot rewrite it. `Hub::snapshot_checkout` exists but is not called yet: **A6 wires it into session start and drops its `#[allow(dead_code)]`**. Extra test: `snapshot_and_in_place_diffs_never_run_code_planted_in_the_checkout`.
- [x] A6 `session.rs`, `resume.rs`: the snapshot and `checkout_moved`. Tests:
  - `branch_switch_emits_checkout_moved`
  - `auto_resume_refused_when_checkout_moved`
  - *As built:* every launch (start, resume, auto-resume) runs `Hub::prepare_in_place` first: `task_dir` must pass (else a `Conflict`, the agent never starts in a bad folder), the checkout is snapshotted **only when the task has no snapshot yet** (so "since task start" stays the task's start across sessions and resumes), then `Hub::check_checkout_branch`. That check also runs after a `Stop` hook and after a driver `Status { to: Idle }` (a Codex turn end); git runs outside the hub lock. A `checkout_moved` event `{from, to, moved}` is written only when the state changes (`to` null when detached; `moved: false` when back on the task's branch); `TaskView.checkout_moved` = the newest one's `moved`. `resume_refusal` refuses an in-place task whose checkout moved (`CHECKOUT_MOVED_REFUSAL`, "the checkout moved to another branch", a `session.auto_resume_skipped`); a manual start only warns (the flag). Extra test: `a_codex_turn_end_in_place_checks_the_branch`.
- [x] A7 `recover.rs`, `memguard/orphans.rs`. Tests:
  - `recovery_never_removes_in_place_checkout`
  - `person_process_in_checkout_is_not_an_orphan`
  - `in_place_agent_orphan_found_by_marker`
  - *As built:* an `Archiving` in-place task found at recovery is only marked `Archived` and its session dir removed (before, `git worktree remove` on a main checkout failed and the task went back to `Active`). `find_orphans(root, in_place_ids)`: still ppid 1 + same uid + cwd/argv under the root, plus a process whose `MIRANTE_TASK` (`AGENT_ENV`) names an in-place task; a cwd in the checkout never counts on its own. `doctor` and `kill_orphan` pass every in-place task id, archived ones included. The tests use a leashed copy of the test binary (its environment is readable on macOS, and unlike the proctree sleeper it outlives its parent).
- [x] A8 `hub/dna.rs` and `claude_launch.rs`. Tests:
  - `person_terminal_in_in_place_checkout_is_person`
  - `in_place_agent_is_agent_by_marker`
  - `in_place_denies_mirante_memory_writes`
  - *As built:* `identify` needed no change: its cwd fallback already covers only Mirante's worktree root, so the two identity tests pin that (a terminal in the checkout is Person and may `dna_enable`; a marked agent there is `Agent { task }` and refused). `claude_launch::in_place_deny(checkout)` = `Edit(//<checkout>/.mirante/**)` + `Write(//<checkout>/.mirante/**)` (none for a path a rule cannot spell, via the `rule_path` check `read_only_rules` now shares); `write_claude_config` adds them for an in-place task. Extra test: `in_place_settings_deny_mirante_memory_writes` (driver/real.rs).
- [x] A9 CLI:
  - `mirante new <repo> --here`, which conflicts with `--branch`, `--base`, `--repos` and `--trust`;
  - `mirante ls` shows "in place";
  - the `--base` default becomes the current branch name.
  - Test: `new_here_parses_and_conflicts`.
  - *As built:* `Cmd::New.here`. `--here` is refused with `--branch`, `--base`, `--repos`, `--all`, `--group` and `--trust` ("never auto-approved"); it sends `place: in_place`, no branch, no base, and starts the session with trust never answered for the person. `mirante ls` adds "(in place · <folder>)" to the title, and "· checkout moved to another branch" when `checkout_moved` (`render::in_place_cell`; test `an_in_place_row_says_so_and_names_a_moved_checkout`). Without `--base` (and without `--repos`), a new worktree's base is the checkout's current branch by name (`worktree::current_branch`); a detached checkout leaves it to the daemon.
- [x] A10 bridge: `repo.state` and `place` reach the cockpit. Refuse `in_place` from remote devices, if a remote path exists. Pin it in `security.test.ts`.
  - *As built:* `method::REPO_STATE` joins `ALLOWED` (after `REPO_FILES`), pinned in `the_allowlist_is_exactly_these_methods`, in `apps/cockpit/src/security.test.ts` and as `M.repoState` in `lib/protocol.ts`. `place` (on `task.create`) and `scope` (on `task.diff`) need no bridge change: params go through as sent (test `placement_calls_reach_the_daemon_as_sent`). **No remote-device path exists:** the bridge only talks to the local daemon's Unix socket from the Tauri app (`device.rs` is the iOS Simulator pane, loopback only), so there is nothing to refuse; recorded in the `ALLOWED` comment. The fake daemon answers `repo.state` with a work-in-progress checkout (`feature/checkout`, 380 changed, 12 untracked) for Batch B.

### Batch B: cockpit
- [x] B1 `lib/protocol.ts`: `repoState`, `place`, `scope`; `security.test.ts`.
  - *As built:* `TaskView` gains `placement`, `base_ref`, `start_head`, `checkout_moved`; new `Placement`/`Place`, `DiffScope`, `RepoState` and `CheckoutMoved` (the event payload). `M.repoState` and its allowlist pin were already there from A10, so `security.test.ts` needed no change (its loop checks every `M` method against the bridge's `ALLOWED`).
- [x] B2 `DispatchComposer.tsx`: a "Where" chip (New worktree from [base ▾] / Work in place).
  - The smart default comes from `lib/dispatch.ts` `suggestPlace(state)`, with the reason ("on feature/checkout with 380 uncommitted files").
  - It is forced to a worktree for a group target, or when another task already holds the checkout (named).
  - Tests: `suggestPlace_*`, and the reason renders.
  - *As built:* `suggestPlace(state, {group, fanout, named, holder}) -> {place, reason, locked}`; the reason counts changed + untracked ("on feature/checkout with 392 uncommitted files" for the fake daemon's 380 + 12). In place is also locked for a detached HEAD, an @-line fan-out ("@claude @codex") and an @ line that names a branch. `baseChoices(state)`: **no branch-listing RPC exists**, so the base dropdown offers the current branch (default, by name) and the default branch; "HEAD" when detached or unknown. The composer fetches `repo.state` 150 ms after the target repo settles, drops replies for a repo no longer targeted, and refetches after an in-place dispatch. Sent: in place `{repo, agent, branch: "", goal, place: "in_place"}`; a worktree sends `base` = the picked base (always when picked by hand; the default only with an auto-named branch, so an edited existing branch is still checked out). "Fan out to N" (bullets) always makes worktrees. The chip shows only for a single-repo target once there is a goal. Tests: `suggestPlace_*`, `baseChoices` (dispatch.test.ts); five composer tests in Home.test.tsx (`sent` there now skips `repo.state`).
- [x] B3 Detail:
  - an "in place · ~/src/web-shop" badge and the `checkout_moved` banner;
  - DiffTab: an Uncommitted / Since task start toggle;
  - Delete: "the folder, branch and changes stay" wording, with no "Delete anyway".
  - Tests.
  - *As built:* `InPlaceBadge` (Badges.tsx): "in place · <shortPath>" in the Detail header (full path in its title), a bare "in place" on Home's cards and rows; the Detail task list's rows add "· in place". `lib/paths.ts` `shortPath` shows `/Users/<name>` or `/home/<name>` as `~`. The store turns a `checkout_moved` event into `TaskView.checkout_moved` and a feed line (a warning when moved, a note when back); the amber `CheckoutMoved` banner (`role="status"`, "Checkout moved") reads where it went from the newest such line: "The checkout moved from feature/checkout to main." / "…left … for a detached HEAD." plus "Auto-resume is off until it is back on …". DiffTab: an in-place task gets a `seg` toggle ("Changes to show") and always sends `scope` (`uncommitted` first); worktree tasks send none, as before. `useDiff` takes the scope (in its cache key). The "(merge base)" after the base is left out when empty (since start). Delete: in place says "The folder, branch and changes stay; only the task and its session go."; a refusal for uncommitted work (not expected in place) shows as an error and never turns into "Delete anyway", and `force` is never sent. Tests: Detail (4), DiffTab (2), Home (1), state (1), paths (1).

### Batch C: docs
- [x] C1 README (in place), SECURITY.md (notes), `docs/dogfood/cockpit.md` steps, CHANGELOG Unreleased.
  - *As built:* README: a **Where** line in the app's Dispatch bullet, `mirante new . --here` in the CLI block, a new "Where a task runs" section (both places, the in-place rules, the CLI) and an in-place bullet in the Security model. SECURITY.md: a "Working in place is the person's choice" bullet (nothing auto-approves, the lock, realpath checks, delete/recovery, branch switch, concurrent edits, the residual identity risk). `docs/dogfood/cockpit.md`: "Where a task runs (in place)" steps under B. CHANGELOG Unreleased: Added / Changed / Security.

## As built — review fixes (2026-12-07)
A security review of "work in place" found six issues and some minor ones; each was
checked against the code first, then fixed test-first.
1. **A failed first snapshot was only logged** (`prepare_in_place`), so the next start took
   a "first" snapshot that hid session 1's edits. Now a failure records
   `checkout_snapshot_failed {error}` and `since_start` refuses with that reason (the Diff
   tab shows it; Uncommitted still works). No "first" snapshot is ever taken once a task has
   a `session_launch` or a failure. Tests: `a_failed_first_snapshot_is_recorded_and_never_taken_later`,
   `no_first_snapshot_after_a_session_already_ran`; cockpit: the DiffTab refusal test.
2. **Snapshots wrote loose objects into the person's `.git/objects`, with no time limit.**
   `Git::object_store(objects, alternate)` sets `GIT_OBJECT_DIRECTORY` to
   `<home>/tmp/snapshots/<task>/objects` (made 0700 by descriptors) and
   `GIT_ALTERNATE_OBJECT_DIRECTORIES` to the repository's objects (C-quoted); `index_file`
   adds `core.splitIndex=false` / `core.untrackedCache=false`. The since-start diff reads
   through the same store. Each git run uses `output_timeout(git_read_limit)`. The "now"
   tree is computed once per view; a short cache was tried and dropped (a view right after a
   turn end came back stale). The folder is removed on archive and at recovery. The hardened
   `Git::new` flags stay (no hooks, fsmonitor or filters), so LFS / git-crypt files are hashed
   as stored. Tests: `an_object_store_writes_outside_the_repository` (core),
   `since_start_hides_preexisting_changes` (repo objects unchanged, snapshot folder gone after
   archive).
3. **A checkout holding Mirante's home or worktrees root was accepted.** `in_place_checkout`
   and the hub's `in_place_outside_mirante` (used by `task_dir`) also refuse `root` / home
   starting with the checkout (raw and canonical). Tests:
   `in_place_refuses_a_checkout_that_holds_mirante`, `in_place_refused_where_the_checkout_holds_mirante`.
4. **Codex in place can write `.mirante/`.** Codex's `workspace-write` has no per-path deny
   that we know of (Mirante passes it a sandbox mode; its writable-roots setting only adds
   roots, it cannot carve one out; not re-checked against a live Codex here), so: `repo.state.mirante_memory`;
   the composer warns when Codex + in place + `.mirante/`; `create_in_place` records
   `in_place_memory_writable`. Verified that hand-written notes stay unreviewed (the review
   ledger is by content hash): `in_place_agent_memory_edits_surface_as_unreviewed`,
   `codex_in_place_on_a_checkout_with_memory_is_recorded`, and the composer test.
5. **`task.file` failed (`OutsideRoot`) in place.** `resolve_file` starts the descriptor walk
   at the checked `task_dir` (same symlink/`.git`/secret rules) and re-checks the checkout
   after the read. Test: `task_file_of_an_in_place_task_reads_the_checkout`.
6. **The composer flipped to in place ~150 ms after typing.** The default is always New
   worktree; the suggestion outlines **Work in place** with its reason; picks are kept per
   repo. Tests: four in Home.test.tsx ("where a dispatched task runs").
- Minor: `create_in_place` needs an absolute `repo`; the Claude deny rule also names the
  realpath (the on-disk case), with a note that a differently cased spelling is not matched
  on a case-insensitive volume (the review ledger is the backstop); a `CheckoutHeld` caught
  by the index looks up and names the holder (else "another in-place task"); in-place diffs
  and file reads re-check `task_dir` after git returns and drop the result if it changed.
- Known limit, documented (README, SECURITY.md): submodules are not recursed, so a
  submodule's own uncommitted changes do not show in either scope.

## Out of scope (v1)
- Per-repo in place inside workspace tasks.
- Carrying uncommitted work into a new worktree.
- Locking against the person's own edits.
- In-place dispatch from remote devices.
