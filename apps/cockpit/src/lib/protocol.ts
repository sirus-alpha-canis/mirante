// Wire types of the daemon protocol (crates/mirante-ipc/src/types.rs and
// crates/mirante-core/src/model.rs), as the bridge forwards them. Keep in sync by hand.

export type AgentKind = "claude" | "codex";
export type Status = "idle" | "working" | "needs_you" | "ended";
export type Lifecycle = "created" | "active" | "archiving" | "archived";
export type BootState = "booting" | "trust_prompt" | "ready" | "exited";
export type SendMode = "steer" | "queue";
/** `mirante_core::model::PermissionStatus`; `allowed_session` is a Codex `grantRoot` allowed
 * for the rest of the session. */
export type PermissionStatus = "pending" | "allowed_once" | "allowed_session" | "denied";

export interface TaskView {
  id: string;
  title: string;
  repo_path: string;
  worktree_path: string;
  branch: string;
  agent: AgentKind;
  goal: string;
  notes: string;
  lifecycle: Lifecycle;
  status: Status;
  created_at: number;
  updated_at: number;
  live: boolean;
  boot: BootState | null;
  needs_you: number;
  queued: number;
  detail: string | null;
  /** Codex quota / token usage while live, e.g. "5h 42% · week 9% · 31k tokens". */
  usage?: string | null;
  /** Memory of the live session's process tree, once sampled (absent from older daemons). */
  memory?: MemView | null;
  /** Hibernated to free memory; `session.wake` resumes it. */
  hibernated?: boolean;
  /** Claude, while live: its permission mode (`default`, `plan`, `acceptEdits`, `auto`…). */
  permission_mode?: string | null;
  /** `task.create`'s answer only: the origin fixed for the task's skills. */
  origin?: CreatedOrigin | null;
  /** A task across several repos of a folder: where the agent runs (absent otherwise). */
  workspace_path?: string | null;
  /** That task's folder (its group in the rail). */
  group_path?: string | null;
  /** That task's repos, primary first (absent for a single-repo task). */
  repos?: TaskRepo[];
  /** A task of a fan-out group (absent otherwise, and from older daemons). */
  group_id?: string | null;
  /** Its role there: one of the children, or the task that synthesizes their results. */
  group_role?: GroupRole | null;
  /** The group itself (fixed: its goal, kind and branch prefix). */
  group?: TaskGroup | null;
  /** A child's parent: the conversation a thread came from, or the task whose agent
   * proposed this one (absent otherwise). */
  parent_id?: string | null;
  /** What kind of child: a thread, or a sub-task its parent's agent proposed and the person
   * approved (absent for a task with no parent). */
  child_kind?: ChildKind | null;
  /** The person turned orchestration on: its next sessions get `mirante-orchestrator`. */
  orchestration?: boolean;
  /** While live: whether this session has that server (it applies from the next session). */
  orchestrator_live?: boolean | null;
  /** Sub-tasks its agent proposed that wait for the person's decision. */
  spawn_pending?: number;
  /** A thread: what it is bound to, its notes' hash, delivery and summary (absent otherwise). */
  thread?: ThreadView | null;
  /** Where it runs (absent: a new worktree). In place, `repo_path` and `worktree_path` are
   * both the person's own checkout. */
  placement?: Placement;
  /** A new worktree: the branch it was based on, by name (absent for older and in-place tasks). */
  base_ref?: string | null;
  /** In place: the checkout's HEAD when the task was created. */
  start_head?: string | null;
  /** In place: the checkout is no longer on the task's branch; auto-resume is refused. */
  checkout_moved?: boolean;
}

/** `mirante_core::model::Placement`: where a task runs. */
export type Placement = "worktree" | "in_place";

/** `mirante_ipc::types::Place`: `task.create`'s `place` (absent: a new worktree). In place,
 * `branch` is "" and `base` absent or "HEAD"; never with `repos`, a group or a thread. */
export type Place = Placement;

/** `mirante_ipc::types::DiffScope`: what `task.diff` compares for an in-place task. */
export type DiffScope = "uncommitted" | "since_start";

/** `repo.state`: what the composer needs to suggest where a new task runs. */
export interface RepoState {
  /** The current branch; null on a detached HEAD. */
  branch: string | null;
  /** `origin`'s default branch, else `main` or `master` when one exists locally. */
  default_branch: string | null;
  detached: boolean;
  /** Tracked files with changes (staged or not). */
  changed: number;
  untracked: number;
  /** The open in-place task that holds this checkout (its id). */
  in_place_task?: string | null;
  /** The checkout has `.mirante/` (repo memory): a Codex task in place can write it unreviewed. */
  mirante_memory?: boolean;
}

/** The `checkout_moved` event's payload: `to` is null on a detached HEAD; `moved` false
 * once the checkout is back on the task's branch. */
export interface CheckoutMoved {
  from: string;
  to: string | null;
  moved: boolean;
}

export type LinkKind = "pr" | "issue" | "branch" | "message";

export type ChildKind = "thread" | "spawn";
export type ProposalStatus = "pending" | "accepted" | "rejected" | "withdrawn";

/** `task.spawn_proposals` / `task.spawn_review`: a sub-task an agent proposed, as it wrote
 * it (agent text: shown as text), and the task it is for. */
export interface SpawnProposalView {
  id: string;
  parent_id: string;
  status: ProposalStatus;
  goal: string;
  agent: AgentKind;
  title?: string | null;
  why?: string | null;
  child_id?: string | null;
  created_at: number;
  decided_at?: number | null;
  parent_title: string;
  parent_branch: string;
  /** A workspace parent: its repos' names, primary first. */
  repos?: string[];
}

/** What the person changes before approving. */
export interface SpawnEdits {
  goal?: string;
  agent?: AgentKind;
  title?: string;
  repos?: string[];
}

export interface SpawnReviewed {
  proposal: SpawnProposalView;
  child?: TaskView | null;
  started?: StartResult | null;
  start_error?: string | null;
}

/** `mirante_core::threads::ThreadLink`: what a thread is bound to (pasted, never fetched). */
export interface ThreadLink {
  kind: LinkKind;
  ref: string;
  url?: string | null;
  title?: string | null;
}

export type SummaryBy = "deterministic" | "claude";

/** `ThreadView`: a thread's state. Its notes are the task's `notes`. */
export interface ThreadView {
  link: ThreadLink;
  /** What `task.thread` must be given back as `expect_hash`. */
  notes_hash: string;
  /** The agent was handed these notes and link. */
  delivered: boolean;
  /** Agent-derived when `summary_by` is `claude`: shown as text only. */
  summary?: string | null;
  summary_at?: number | null;
  summary_by?: SummaryBy | null;
}

export type GroupRole = "child" | "synth";
export type GroupKind = "fanout" | "compare";

/** `mirante_core::groups::TaskGroup`: a person's fan-out. No worktree, no session. */
export interface TaskGroup {
  id: string;
  kind: GroupKind;
  title: string;
  /** The shared goal, in the person's words. */
  goal: string;
  /** The children's branches are `<branch>--<n>-<slug>`. */
  branch: string;
  created_at: number;
  archived_at?: number | null;
}

/** `mirante_ipc::types::DiffStat`. */
export interface DiffStat {
  files: number;
  added: number;
  removed: number;
  untracked: number;
}

/** `group.get`: each task with its last finished answer (agent text) and diff stat. */
export interface GroupMember {
  view: TaskView;
  last_answer?: string | null;
  diff?: DiffStat | null;
}

export interface GroupView {
  group: TaskGroup;
  members: GroupMember[];
}

/** `group.synthesize`: the request text and its `expect` (pass it back to act). */
export interface Synthesis {
  text: string;
  expect: string;
  task?: TaskView | null;
  sent?: SendResult | null;
}

/** `mirante_core::model::TaskRepo`: one repo of a task across several. */
export interface TaskRepo {
  name: string;
  repo_path: string;
  worktree_path: string;
  branch: string;
}

/** `mirante_ipc::types::CreatedOrigin`. */
export interface CreatedOrigin {
  /** The normalized origin key (`host/path`, or `local/<hash>`). */
  origin: string;
  tenant: string;
  /** The live origin when it is not confirmed: no skills until a person confirms it. */
  observed?: string | null;
  /** This task pinned the checkout's origin (its first, a person's). */
  pinned?: boolean;
}

export interface MemView {
  bytes: number;
  peak: number;
  budget: number;
  /** "ok", "soft" or "hard". */
  state: string;
}

/** `mirante_ipc::types::SystemView`: the machine's memory as the daemon's guard sees it. */
export interface SystemView {
  /** "normal", "elevated" or "critical". */
  level: string;
  total: number;
  free: number;
  /** What the OS says is available (macOS `kern.memorystatus_level` × RAM, Linux
   * MemAvailable); absent from older daemons. */
  available?: number | null;
  swap_used: number;
  swap_total: number;
  paused: boolean;
  /** The OS's own pressure measure when it set `level`: "normal" | "warn" | "critical"
   * (absent when judged from swap and free memory, and from older daemons). */
  kernel_level?: string | null;
  /** Where `kernel_level` came from: "macos" or "linux-psi". */
  kernel_source?: string | null;
  /** From which level new sessions pause (`daemon.settings`); absent from older daemons. */
  pausing?: PausePolicy | null;
}

/** When the memory guard pauses new sessions and queued deliveries: "off" (the default:
 * advisory only), "critical" or "elevated". */
export type PausePolicy = "off" | "critical" | "elevated";

export interface DaemonEvent {
  seq: number;
  boot_id: string;
  task_id: string | null;
  kind: string;
  payload: Record<string, unknown>;
  ts_ms: number;
}

export interface Snapshot {
  boot_id: string;
  seq: number;
  tasks: TaskView[];
  resumed: boolean;
}

export interface PermissionView {
  id: string;
  task_id: string;
  session_id: string;
  tool: string;
  detail: string;
  status: PermissionStatus;
  created_at: number;
  answered_at: number | null;
  task_title: string;
  branch: string;
  /** The type of Claude's own agent that asked, when a subagent did. */
  subagent?: string;
}

/** `task.subagents`: one of Claude's own agents in a task's live session (read-only). Its
 * texts are the agent's: shown as text, never as markup or instructions. */
export interface SubagentView {
  id: string;
  agent_type?: string;
  description?: string;
  status: "running" | "done";
  started_ms: number;
  ended_ms?: number;
  tools: number;
  last_text?: string;
  permissions: string[];
  pending: number;
}

export interface DiffFile {
  path: string;
  added: number | null;
  removed: number | null;
}

export interface TaskDiff {
  base: string;
  merge_base: string;
  files: DiffFile[];
  untracked: string[];
  patch: string;
  truncated: boolean;
  compare_url: string | null;
  pushed: boolean;
  /** A task across several repos: one section per repo, primary first (the fields above
   * are then the primary's). Absent for a single-repo task. */
  repos?: RepoDiff[];
}

/** One repo's section of a [`TaskDiff`]. */
export interface RepoDiff extends Omit<TaskDiff, "repos"> {
  name: string;
  repo: string;
}

/** The cockpit shell's `scan_repos` (not the daemon): the git checkouts in a folder. */
export interface FoundRepo {
  path: string;
  name: string;
  kind: "repo" | "worktree";
  /** A worktree's main repository (its path), when known. */
  main_repo: string | null;
}

export interface RepoScan {
  /** The folder is itself a checkout (then `repos` is empty). */
  root: "repo" | "worktree" | null;
  repos: FoundRepo[];
  /** A cap or the time limit cut the walk short. */
  truncated: boolean;
}

export interface DaemonStatus {
  pid: number;
  boot_id: string;
  version: string;
  live_sessions: number;
  /** The memory guard's view (absent from older daemons and before the first sample). */
  memory?: SystemView | null;
  /** Mirante types Claude permission answers (`MIRANTE_CLAUDE_INLINE_ANSWERS=1`). Absent or
   * false: Claude cards are answered in the Terminal tab. */
  claude_inline_answers?: boolean;
  /** Sessions the daemon ended come back when it starts again (absent from older daemons). */
  auto_resume?: boolean | null;
  /** `MIRANTE_AUTO_RESUME=off` keeps auto-resume off for this daemon (absent when not). */
  auto_resume_forced_off?: boolean | null;
  /** When the memory guard pauses new sessions (absent from older daemons). */
  pause_new_sessions_under_pressure?: PausePolicy | null;
  /** `MIRANTE_MEMGUARD_PAUSE` decides it for this daemon (absent when not). */
  pause_forced_by_env?: boolean | null;
  /** The daemon's build (`<commit>[-dirty].<unix seconds>`); absent from older daemons. */
  build?: string | null;
  /** Thread summaries by the person's own CLI; absent from older daemons. */
  summaries?: SummariesSetting | null;
}

/** What the daemon binary on disk says it is (`mirante-daemon --version`). */
export interface DaemonBinary {
  version: string;
  /** Absent from binaries older than build ids. */
  build?: string | null;
}

/** `daemon.settings`. */
export interface DaemonSettings {
  auto_resume: boolean;
  /** `MIRANTE_AUTO_RESUME=off` keeps it off for this daemon (the choice is saved for later). */
  forced_by_env?: boolean;
  /** Absent from older daemons. */
  pause_new_sessions_under_pressure?: PausePolicy;
  pause_forced_by_env?: boolean;
  /** Thread summaries by the person's own CLI (absent from older daemons: none). */
  summaries?: SummariesSetting;
}

/** `none`: deterministic summaries only; `claude`: a "Summarize with Claude" button (each run
 * a click). Codex is never offered: it cannot run without tools. */
export type SummariesSetting = "none" | "claude";

/** `task.summarize`'s answer. */
export interface SummaryView {
  summary: string;
  by: SummaryBy;
  cost_usd?: number | null;
}

export interface StartResult {
  task: string;
  boot: BootState;
  resumed: boolean;
  screen: string;
}

/** `mirante_ipc::types::QueuedMessage`: a message held until the turn ends (next first). */
export interface QueuedMessage {
  id: string;
  text: string;
}

export interface SendResult {
  delivered: SendMode;
  queued: number;
}

// Repo memory (DNA), `mirante_ipc::types::Dna*`. Text fields come in the person view:
// control and invisible characters stripped, `<` kept as written. Render them as text only.

/** `DnaStatus`. */
export interface DnaStatus {
  repo: string;
  enabled: boolean;
  /** `.mirante/memory/` exists. */
  dir: boolean;
  notes: number;
  stale: number;
  unreviewed: number;
  pending: number;
  invalid: number;
  head: string | null;
}

export type AnchorState = "unchecked" | "fresh" | "relocated" | "stale" | "unverifiable";

export interface AnchorView {
  path: string;
  symbol: string | null;
  start: number;
  end: number;
  commit: string;
  state: AnchorState | string;
  reason: string | null;
  now_start: number | null;
  now_end: number | null;
}

export interface NoteSummary {
  slug: string;
  title: string;
  kind: string;
  /** "active" or "retired". */
  status: string;
  /** The worst anchor's state ("relocated" counts as fresh). */
  state: "fresh" | "stale" | "unverifiable" | "unchecked" | string;
  /** A person accepted or confirmed this exact content. */
  reviewed: boolean;
  anchors: AnchorView[];
}

export interface NoteView extends NoteSummary {
  body: string;
  links: string[];
  backlinks: string[];
  /** Sent back as `expect_hash` by `dna.note_action`. */
  content_hash: string;
  source: string;
  path: string;
}

export interface GraphLink {
  src: string;
  dst: string;
  /** No note named `dst`. */
  dangling: boolean;
}

export interface DnaGraph {
  nodes: NoteSummary[];
  links: GraphLink[];
}

/** `CheckReport` (`mirante_core::dna::index::RefreshReport`). */
export interface CheckReport {
  repo: string;
  head: string | null;
  notes: number;
  invalid: { file: string; error: string }[];
  stale: number;
  relocated: number;
  unverifiable: number;
  unreviewed: number;
}

/** `ReviewedView`: what `dna.review` answers, the decided proposal plus how many secrets
 * were redacted from the text that became the note (the person's edits included). An older
 * daemon sends no `redacted`. */
export type ReviewedView = ProposalView & { redacted?: number };

/** A proposal's citation (`mirante_core::dna::anchor::Anchor`). */
export interface ProposalAnchor {
  path: string;
  symbol?: string | null;
  start: number;
  end: number;
  commit: string;
  fingerprint: string;
}

/** `ProposalView` (`mirante_core::dna::index::Proposal`). */
export interface ProposalView {
  id: string;
  repo: string;
  task_id: string | null;
  /** "agent" or "cli". */
  origin: string;
  title: string;
  kind: string;
  body: string;
  anchors: ProposalAnchor[];
  /** Secrets masked before storage. */
  redactions: number;
  status: "pending" | "accepted" | "rejected" | string;
  slug: string | null;
  decision_note: string;
  created_at: number;
  decided_at: number | null;
}

export interface AtRisk extends NoteSummary {
  /** What changed, per anchor (`path: reason`), joined with `; `. */
  reason: string;
}

/** `DnaTaskContext`. */
export interface TaskMemoryContext {
  enabled: boolean;
  relevant: NoteSummary[];
  at_risk: AtRisk[];
  proposals: ProposalView[];
}

// Skills, `mirante_ipc::types::Skill*` and `mirante_core::skills::*`. Skill and proposal
// text (bodies, descriptions, evidence, bundled files) is data from agents or from disk:
// render it as text nodes only, never as HTML or Markdown.

/** `TenantView`. */
export interface TenantView {
  tenant: string;
  learning: boolean;
  tasks: number;
  /** Skills scoped to this tenant (org or repo). */
  skills: number;
}

/** `personal`, `org:<prefix>` or `repo:<key>`. */
export type ScopeText = string;
export type Activation = "always" | "on_demand";

/** `SkillSummary`. `verified`: the current version on disk is the one a person accepted. */
export interface SkillSummary {
  name: string;
  version: number;
  scope: ScopeText;
  activation: Activation | string;
  /** "active" or "retired". */
  status: string;
  description: string;
  /** Sent back as `expect_hash` by `skill.action`. */
  manifest_hash: string;
  verified: boolean;
  reason?: string | null;
  injected_30d: number;
  used_30d: number;
  updated_at: number;
}

/** `mirante_core::skills::format::Manifest`. */
export interface SkillManifest {
  format: string;
  name: string;
  version: number;
  description: string;
  activation: Activation | string;
  agents: string[];
  scope: { kind: string; value: string };
  files: { path: string; sha256: string; bytes: number }[];
  parent: string | null;
  provenance: { source: string; task: string | null; proposal: string | null; learned_in?: string | null };
  signer: { principal: string; key: string };
  created: string;
}

export interface SkillFileView {
  path: string;
  text: string;
}

/** `SkillView`: one version; text only when that version verifies. */
export interface SkillView extends SkillSummary {
  shown_version: number;
  manifest: SkillManifest | null;
  skill_md: string;
  files: SkillFileView[];
  versions: number[];
  warnings: string[];
  /** The version folder on disk (shown only; a re-review is `skill.rereview`, whose folder
   * the daemon names). Absent from older daemons. */
  dir?: string | null;
}

/** `mirante_core::skills::lint::Finding`. */
export interface Finding {
  rule: string;
  severity: "error" | "warn";
  file: string;
  /** 1-based; 0 for the whole field. */
  line: number;
  message: string;
}

export interface EvidenceItem {
  task: string;
  text: string;
}

export interface ProposalFile {
  path: string;
  text: string;
}

/** `SkillProposalView` (`mirante_core::skills::index::SkillProposal` + warnings). */
export interface SkillProposalView {
  id: string;
  /** "miner", "agent", "cli" or "import". */
  origin: string;
  task_id: string | null;
  tenant: string;
  /** "new" or "edit". */
  kind: string;
  name: string;
  /** For an edit: the manifest hash of the version it edits. */
  base_hash: string | null;
  scope: ScopeText;
  activation: Activation | string;
  description: string;
  body: string;
  files: ProposalFile[];
  evidence: EvidenceItem[];
  fingerprint: string | null;
  lint: Finding[];
  redactions: number;
  status: "pending" | "accepted" | "rejected" | string;
  version: number | null;
  decision_note: string;
  created_at: number;
  decided_at: number | null;
  warnings: string[];
  /** For a pending edit in the queue: the version it changes, as a person may trust it. */
  base?: SkillBase | null;
}

/** `SkillBase`: the version an edit changes. Text only when it verifies (a folder changed
 * outside Mirante is never a diff base). */
export interface SkillBase {
  version: number | null;
  verified: boolean;
  reason?: string | null;
  /** The skill's current version is another one: an accept will be refused. */
  moved: boolean;
  description: string;
  activation: Activation | string;
  body: string;
  files: SkillFileView[];
}

/** `RepoOrigin`: a checkout's pinned origin and its live one (normalized). */
export interface RepoOrigin {
  live: string;
  live_tenant: string;
  pinned?: string | null;
  pinned_tenant?: string | null;
}

export interface SkillEdits {
  name?: string;
  description?: string;
  body?: string;
  scope?: ScopeText;
  activation?: Activation;
}

export type SkillActionKind = "retire" | "restore" | "rescope" | "rollback";

/** `SkillMined`. */
export interface SkillMined {
  tenant: string;
  proposed: number;
  updated: number;
  skipped: number;
}

export interface TaskSkill {
  name: string;
  version: number;
  activation: Activation | string;
  scope: ScopeText;
}

/** `TaskSkills`: what the task's next session would get, resolved now. */
export interface TaskSkills {
  tenant: string;
  origin: string;
  learning: boolean;
  /** False while the task's origin waits for a person's confirmation (no skills). */
  confirmed: boolean;
  /** The checkout's live origin while it differs from the pinned one (unconfirmed). */
  observed?: string | null;
  active: TaskSkill[];
  refused: { name: string; reason: string }[];
  unavailable?: string | null;
}

/** `OriginConfirmed`. */
export interface OriginConfirmed {
  origin: string;
  tenant: string;
  cleared: number;
  warning?: string | null;
}

export type StreamMsg =
  | { type: "connected"; snapshot: Snapshot }
  | { type: "event"; event: DaemonEvent }
  | { type: "disconnected"; error: string; retry_ms: number };

export type BridgeError =
  | { kind: "disconnected"; message: string }
  | { kind: "rpc"; code: number; message: string }
  | { kind: "protocol"; message: string }
  | { kind: "forbidden"; method: string }
  /** A write to the daemon did not complete in time (stalled daemon). */
  | { kind: "timeout"; message: string };

/** `mirante_ipc::rpc::code`. */
export const RpcCode = {
  METHOD_NOT_FOUND: -32601,
  INVALID_PARAMS: -32602,
  NOT_FOUND: 1,
  CONFLICT: 2,
  UNSUPPORTED: 3,
  DRIVER: 4,
  NEEDS_YOU: 5,
  FORBIDDEN: 6,
  /** The daemon is at its connection limit; retry. */
  BUSY: 7,
  /** Mirante typed nothing: answer the Claude dialog in the agent's terminal. */
  ANSWER_IN_TERMINAL: 8,
  /** `task.archive` refused: a worktree holds uncommitted work (nothing was removed or
   * stopped); `force` discards it. */
  UNCOMMITTED: 9,
} as const;

/** `mirante_ipc::types::method` (the ones the cockpit may call). */
export const M = {
  taskCreate: "task.create",
  taskList: "task.list",
  taskGet: "task.get",
  taskArchive: "task.archive",
  taskEvents: "task.events",
  taskDiff: "task.diff",
  sessionStart: "session.start",
  sessionResume: "session.resume",
  sessionTrust: "session.trust",
  sessionStop: "session.stop",
  sessionInterrupt: "session.interrupt",
  sessionResize: "session.resize",
  messageSend: "message.send",
  messageListQueued: "message.list_queued",
  messageEdit: "message.edit",
  messageRemove: "message.remove",
  messageReorder: "message.reorder",
  permissionList: "permission.list",
  permissionAnswer: "permission.answer",
  daemonStatus: "daemon.status",
  daemonSettings: "daemon.settings",
  repoFiles: "repo.files",
  repoState: "repo.state",
  taskFiles: "task.files",
  taskFile: "task.file",
  taskSubagents: "task.subagents",
  groupCreate: "group.create",
  groupGet: "group.get",
  groupArchive: "group.archive",
  groupSynthesize: "group.synthesize",
  taskThread: "task.thread",
  taskSummarize: "task.summarize",
  taskOrchestrate: "task.orchestrate",
  taskSpawnProposals: "task.spawn_proposals",
  taskSpawnReview: "task.spawn_review",
  sessionHibernate: "session.hibernate",
  sessionWake: "session.wake",
  dnaStatus: "dna.status",
  dnaEnable: "dna.enable",
  dnaDisable: "dna.disable",
  dnaGraph: "dna.graph",
  dnaSearch: "dna.search",
  dnaGet: "dna.get",
  dnaCheck: "dna.check",
  dnaTaskContext: "dna.task_context",
  dnaProposals: "dna.proposals",
  dnaReview: "dna.review",
  dnaNoteAction: "dna.note_action",
  skillTenants: "skill.tenants",
  skillLearn: "skill.learn",
  skillList: "skill.list",
  skillGet: "skill.get",
  skillTaskSkills: "skill.task_skills",
  skillConfirmOrigin: "skill.confirm_origin",
  skillLint: "skill.lint",
  skillMine: "skill.mine",
  skillRereview: "skill.rereview",
  skillRepoOrigin: "skill.repo_origin",
  skillProposals: "skill.proposals",
  skillPending: "skill.pending",
  skillReview: "skill.review",
  skillAction: "skill.action",
  rulesLayers: "rules.layers",
  attachmentPut: "attachment.put",
  attachmentImport: "attachment.import",
  attachmentRemove: "attachment.remove",
  shellOpen: "shell.open",
  shellResize: "shell.resize",
  shellClose: "shell.close",
  shellList: "shell.list",
  deviceSetup: "device.setup",
  deviceList: "device.list",
  deviceBoot: "device.boot",
  deviceShutdown: "device.shutdown",
  deviceToolInstall: "device.tool_install",
  deviceTools: "device.tools",
  deviceStop: "device.stop",
} as const;

/** `device.tools`: a helper program Mirante runs (memguard `kind: "tool"`; never hibernated). */
export interface ToolView {
  kind: "tool";
  name: string;
  udid: string;
  bytes?: number;
  streams: number;
}

/** `device.setup`: what the iOS Simulator pane needs, found or not. */
export interface DeviceSetup {
  arm64: boolean;
  xcode: boolean;
  ios_runtime: boolean;
  node: { found: boolean; version?: string };
  serve_sim: { installed: boolean; version?: string; pinned: string; other?: string };
  /** The exact command `device.tool_install` runs (shown before the click). */
  install_command: string;
  ready: boolean;
}

/** `device.list`: one available simulator. */
export interface DeviceView {
  udid: string;
  name: string;
  /** `iOS 18.2`. */
  runtime: string;
  /** `Booted`, `Shutdown`, `Booting`, … as simctl says. */
  state: string;
  streaming: boolean;
}

/** What the person does to a device (the bridge's closed `Input` enum checks it again). */
export type DeviceInput =
  | { type: "touch"; phase: "begin" | "move" | "end"; x: number; y: number }
  | { type: "key"; code: string; down: boolean }
  | { type: "text"; text: string }
  | { type: "button"; button: "home" | "lock" | "volume_up" | "volume_down" }
  | { type: "rotate"; orientation: DeviceOrientation };

export type DeviceOrientation = "portrait" | "landscape_right" | "portrait_upside_down" | "landscape_left";

/** `shell.open` / `shell.list`: one of a person's own shells beside a task. */
export interface ShellView {
  shell: string;
  task: string;
  n: number;
  cwd: string;
}

/** `task.file`: what the daemon read (`FileView`). */
export type FileKind = "text" | "binary" | "image" | "too_large" | "secret_hidden" | "pdf";
export interface FileView {
  path: string;
  abs: string;
  size: number;
  kind: FileKind;
  text?: string;
  truncated?: boolean;
  image?: { mime: string; b64: string };
  lang?: string;
  /** A PDF's page count, when the daemon could count them. */
  pages?: number;
}

/** `rules.layers`: a file pulled in by an `@path` import (Claude), with its own imports. */
export interface RuleImport {
  spec: string;
  path: string;
  exists: boolean;
  size?: number;
  content?: string;
  truncated: boolean;
  error?: string;
  imports?: RuleImport[];
}

export type RuleScope = "managed" | "user" | "project" | "local" | "nested" | "mirante";
export type RuleKind = "instructions" | "settings" | "skills" | "memory" | "mode";

/** One place an agent session takes instructions, settings, skills, memory or a mode from. */
export interface RuleLayer {
  scope: RuleScope;
  agent: AgentKind;
  kind: RuleKind;
  path: string;
  exists: boolean;
  size?: number;
  mtime?: number;
  content?: string;
  truncated: boolean;
  imports?: RuleImport[];
  note: string;
  loaded: boolean;
  skills: number;
  error?: string;
}

export interface RulesView {
  agent: AgentKind;
  root: string;
  task?: string;
  researched: string;
  layers: RuleLayer[];
  summary: { instruction_files: number; instruction_bytes: number; settings_files: number; skills: number };
}
