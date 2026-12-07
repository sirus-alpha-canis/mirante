import {
  type KeyboardEvent,
  type ReactNode,
  type Ref,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { shallow, useEnv, useLive, useSelect } from "../env";
import { hintsFor, onMac } from "../lib/shortcuts";
import { useDismiss } from "../lib/useDismiss";
import { type Key, t, tn, useT } from "../lib/i18n";
import { DaemonError } from "../lib/daemon";
import {
  AGENT_OPTIONS,
  applySuggestion,
  baseChoices,
  branchFromGoal,
  branchProblem,
  bulletsOf,
  childGoal,
  FANOUT_MAX,
  type ContextRef,
  contextKey,
  dispatchRepo,
  foreignRepo,
  goalHelp,
  isPowerSyntax,
  matchProjects,
  mayHoldSecrets,
  nextFreeBranch,
  parseDispatch,
  suggest,
  suggestedRepos,
  suggestPlace,
  type SuggestionItem,
  withContext,
} from "../lib/dispatch";
import {
  type AgentKind,
  type CreatedOrigin,
  type GroupKind,
  M,
  type NoteSummary,
  type Place,
  type RepoState,
  RpcCode,
  type SkillSummary,
  type StartResult,
  type TaskGroup,
  type TaskView,
} from "../lib/protocol";
import { type Project, repoName } from "../store/select";
import { PressureHint, SendArrow, useAutoGrow } from "./composer";
import { AttachButton, AttachmentTray, type AttItem, uploadHeld, useAttachments, useDropZone } from "./attachments";
import type { State } from "../store/state";

/** What the form holds besides the goal: attached context, an edited branch, a repo picked
 * here. The app keeps it (with the goal), so leaving Home and coming back loses nothing. */
export interface ComposerForm {
  refs: ContextRef[];
  /** The branch as typed (null: named after the goal). */
  edited: string | null;
  /** The repo picked in the form (null: the rail's selection). */
  picked: string | null;
  /** A folder (a group of projects) picked as the target instead: a task across the repos
   * checked under the box. */
  group: string | null;
  /** The folder's repos the person checked, in the order checked (null: the ones the goal
   * names). */
  checked: string[] | null;
}

export const EMPTY_FORM: ComposerForm = { refs: [], edited: null, picked: null, group: null, checked: null };

/** A folder's projects (a group in the rail and the picker). */
export interface GroupTarget {
  name: string;
  /** The folder. */
  path: string;
  /** Its visible projects, by name. */
  members: Project[];
}

/** The folders the projects were added from, with their projects. */
export function groupsOf(projects: Project[]): GroupTarget[] {
  const by = new Map<string, Project[]>();
  for (const p of projects) if (p.group) by.set(p.group, [...(by.get(p.group) ?? []), p]);
  return [...by]
    .map(([path, members]) => ({ name: repoName(path), path, members: [...members].sort((a, b) => a.name.localeCompare(b.name)) }))
    .sort((a, b) => a.name.localeCompare(b.name));
}

/** The branches the tasks of `repos` (or of the folder `folder`) use, sorted (a list
 * compared shallowly: a task event that changes no branch renders nothing). */
function branchesIn(s: State, repos: string[], folder: string | null = null): string[] {
  if (repos.length === 0 && !folder) return [];
  const want = new Set(repos);
  const out: string[] = [];
  for (const t of Object.values(s.tasks)) {
    if (want.has(t.repo_path) || (folder && t.group_path === folder) || t.repos?.some((r) => want.has(r.repo_path))) out.push(t.branch);
  }
  return out.sort();
}

/** git refused the branch because it exists (`task.create` with a base). */
function branchExists(e: unknown): boolean {
  return e instanceof DaemonError && e.code === RpcCode.INVALID_PARAMS && /branch already exists/.test(e.message);
}

/** What `task.create` fixed for the new task's skills, in a person's words. */
export function originText(branch: string, o: CreatedOrigin): { text: string; warn: boolean } {
  if (o.observed) {
    return { text: t("dispatch.originUnconfirmed", { branch, origin: o.origin, observed: o.observed }), warn: true };
  }
  return { text: t(o.pinned ? "dispatch.originPinned" : "dispatch.origin", { branch, origin: o.origin, client: o.tenant }), warn: false };
}

/** Where the last agent picked in the form is remembered (per viewer, this machine). */
export const AGENT_KEY = "mirante.dispatch.agent";

type KV = Pick<Storage, "getItem" | "setItem">;

/** The remembered agent; Claude when none, unknown, or storage refuses. */
export function loadAgent(store: KV): AgentKind {
  try {
    const v = store.getItem(AGENT_KEY);
    return AGENT_OPTIONS.find((a) => a.id === v)?.id ?? "claude";
  } catch {
    return "claude";
  }
}

export function saveAgent(store: KV, agent: AgentKind): void {
  try {
    store.setItem(AGENT_KEY, agent);
  } catch {
    // A private window or blocked storage: the choice just is not remembered.
  }
}

/** What `task.create` gets: one repo, or a folder (`repo`) and the repos in it (`repos`). */
type Target = { repo: string; repos?: string[]; agent: AgentKind; branch: string; goal: string; base?: string; place?: Place };

/** The branch prefixes fan-out groups already use (a new group's prefix moves past them). */
function groupBranches(s: State): string[] {
  const out = new Set<string>();
  for (const t of Object.values(s.tasks)) if (t.group) out.add(t.group.branch);
  return [...out];
}

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** The repos of a folder a task may change, on one line under the field: "none" or a chip
 * each (the goal's suggested until the person changes one; never more than SUGGEST_MAX),
 * "Choose repos…"/"Edit" to open the chooser, and a help tip. The others stay read-only. */
function RepoScope(props: { group: GroupTarget; checked: string[]; suggested: boolean; onChange(next: string[]): void }) {
  const t = useT();
  const { members, name } = props.group;
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const helpId = useId();
  const dialogId = useId();
  const byPath = new Map(members.map((m) => [m.path, m]));
  const picked = props.checked.flatMap((p) => byPath.get(p) ?? []);
  const rest = members.length - picked.length;
  const remove = (path: string) => {
    props.onChange(props.checked.filter((p) => p !== path));
    trigger.current?.focus();
  };
  return (
    <>
      <div className="repo-scope" role="group" aria-label={t("dispatch.checklist", { name })}>
        <span className="repo-scope-label">{t("dispatch.changes")}</span>{" "}
        {picked.length === 0 ? (
          <span className="muted">{t("dispatch.changesNone", { n: members.length })}</span>
        ) : (
          <>
            <ul className="repo-chips">
              {picked.map((m) => (
                <li key={m.path} className="repo-chip" title={m.path}>
                  <span className="repo-chip-name">{m.name}</span>
                  <button type="button" className="att-x" aria-label={t("dispatch.removeRepo", { name: m.name })} onClick={() => remove(m.path)}>
                    ×
                  </button>
                </li>
              ))}
            </ul>
            {props.suggested && <span className="repo-scope-hint">{t("dispatch.fromGoal")}</span>}
            {rest > 0 && (
              <>
                <span className="sep" aria-hidden="true">
                  ·
                </span>
                <span className="muted">{tn(rest, "dispatch.readOnlyRestOne", "dispatch.readOnlyRest")}</span>
              </>
            )}
          </>
        )}
        <span className="sep" aria-hidden="true">
          ·
        </span>
        <Popover
          label={t("dispatch.chooseRepos")}
          open={open}
          onClose={() => setOpen(false)}
          trigger={
            <button
              ref={trigger}
              type="button"
              className="token"
              aria-haspopup="dialog"
              aria-expanded={open}
              aria-controls={open ? dialogId : undefined}
              onClick={() => setOpen((o) => !o)}
            >
              {picked.length ? t("dispatch.editRepos") : t("dispatch.chooseRepos")}
            </button>
          }
        >
          <RepoChooser id={dialogId} members={members} checked={props.checked} onChange={props.onChange} />
        </Popover>
        <button type="button" className="token help-tip" aria-label={t("dispatch.scopeHelp")} aria-describedby={helpId} title={t("dispatch.readOnlyRepos", { name })}>
          ?
        </button>
      </div>
      <span id={helpId} hidden>
        {t("dispatch.readOnlyRepos", { name })}
      </span>
    </>
  );
}

/** The chooser: a filter (type to narrow; Enter picks the first match), "Select all" for the
 * shown repos, how many are picked, a checkbox each. ↑/↓ walk the filter and the boxes. */
function RepoChooser(props: { id: string; members: Project[]; checked: string[]; onChange(next: string[]): void }) {
  const t = useT();
  const [q, setQ] = useState("");
  const root = useRef<HTMLDivElement>(null);
  const needle = q.trim().toLowerCase();
  const shown = needle ? props.members.filter((m) => m.name.toLowerCase().includes(needle)) : props.members;
  const on = new Set(props.checked);
  const all = shown.length > 0 && shown.every((m) => on.has(m.path));
  const some = !all && shown.some((m) => on.has(m.path));
  const toggle = (path: string) => props.onChange(on.has(path) ? props.checked.filter((p) => p !== path) : [...props.checked, path]);
  const toggleAll = () => {
    const paths = new Set(shown.map((m) => m.path));
    props.onChange(all ? props.checked.filter((p) => !paths.has(p)) : [...props.checked, ...shown.map((m) => m.path).filter((p) => !on.has(p))]);
  };
  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    const stops = [...(root.current?.querySelectorAll<HTMLInputElement>("input") ?? [])];
    const at = stops.indexOf(document.activeElement as HTMLInputElement);
    if (at < 0) return;
    e.preventDefault();
    stops[Math.max(0, Math.min(stops.length - 1, at + (e.key === "ArrowDown" ? 1 : -1)))]?.focus();
  };
  return (
    <div id={props.id} className="repo-chooser" ref={root} onKeyDown={onKey}>
      <input
        className="popover-search"
        type="text"
        aria-label={t("dispatch.filterRepos")}
        placeholder={t("dispatch.filterRepos")}
        value={q}
        autoFocus
        onChange={(e) => setQ(e.target.value)}
        onKeyDown={(e) => {
          // The filter sits in the dispatch form: Enter picks, it never sends.
          if (e.key !== "Enter") return;
          e.preventDefault();
          if (shown[0]) toggle(shown[0].path);
        }}
      />
      {shown.length > 0 && (
        <label className="repo-check repo-check-all">
          <input
            type="checkbox"
            checked={all}
            ref={(el) => {
              if (el) el.indeterminate = some;
            }}
            onChange={toggleAll}
          />{" "}
          {needle ? t("dispatch.selectAllShown", { n: shown.length }) : t("dispatch.selectAll")}
        </label>
      )}
      <span className="small muted" role="status">
        {t("dispatch.reposPicked", { n: props.checked.length, total: props.members.length })}
      </span>
      {shown.length === 0 ? (
        <p className="small muted">{t("dispatch.noProjectMatch")}</p>
      ) : (
        <ul className="repo-choose-list">
          {shown.map((m) => (
            <li key={m.path}>
              <label className="repo-check" title={m.path}>
                <input type="checkbox" checked={on.has(m.path)} onChange={() => toggle(m.path)} /> {m.name}
              </label>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

// How many auto-named branches to try when git already has one (-2, -3…).
const MAX_RENAMES = 50;

const agentLabel = (a: AgentKind) => AGENT_OPTIONS.find((o) => o.id === a)?.label ?? a;

/**
 * The dispatch form, one rounded box: the goal on top, a toolbar below it with the agent
 * picker, the repository chip (searchable), the branch chip (once there is a goal: named
 * after it, editable), "+ contexto" (attach repo files, memory notes and skills: they go
 * after the goal as labeled references), a quiet hint under memory pressure, and send
 * (⌘↵). Text that starts with "@claude" / "@codex" is the one-line syntax ("@claude goal",
 * "@claude shop goal", "@claude shop/feat/x goal"), with suggestions as it is typed: it sets
 * the agent, and the repo and branch only when it names them (else the toolbar's repo and a
 * branch named after the goal; the hint under the box shows where it will go).
 */
export function DispatchComposer(props: {
  projects: Project[];
  /** The project selected in the rail: the repo the form starts on. */
  project: string | null;
  value: string;
  onChange(v: string): void;
  agent: AgentKind;
  onAgent(a: AgentKind): void;
  onDispatched?(taskId: string): void;
  /** The goal textarea, for callers that move the keyboard to it. */
  inputRef?: Ref<HTMLTextAreaElement>;
  /** The machine is under memory pressure (`daemon.status.memory.level` elevated or
   * critical): a quiet hint. Dispatch is never held back for it. */
  pressure?: boolean;
  /** The rest of the form, when the caller keeps it (else the form keeps its own). */
  form?: ComposerForm;
  onForm?(update: (cur: ComposerForm) => ComposerForm): void;
}) {
  const { rpc, cockpit } = useEnv();
  const t = useT();
  const live = useLive();
  const hints = useMemo(() => hintsFor(onMac()), []);
  const [ownForm, setOwnForm] = useState<ComposerForm>(EMPTY_FORM);
  const form = props.form ?? ownForm;
  const setForm = props.onForm ?? setOwnForm;
  const [error, setError] = useState<string | null>(null);
  const [originNote, setOriginNote] = useState<{ text: string; warn: boolean } | null>(null);
  const [busy, setBusy] = useState(false);
  // A ref, not `busy`: a second ⌘↵ (or key auto-repeat) arrives before React re-renders.
  const inFlight = useRef(false);
  // The draft as it is now, for the moment the create returns (the user may keep typing).
  const latest = useRef(props.value);
  latest.current = props.value;
  // Files pasted, dropped or picked for the goal: held here (there is no task yet), uploaded
  // to the new task after task.create and sent with session.start.
  const att = useAttachments(null, setError);
  const zone = useRef<HTMLFormElement>(null);
  const dropOn = useDropZone(zone, att.addPaths);
  /** Uploads `held` to the new task `v`; the ids for session.start (a refusal is named). */
  const attachTo = async (v: TaskView, held: AttItem[]) => {
    if (held.length === 0) return {};
    const { ids, problems } = await uploadHeld(rpc, v.id, held);
    if (problems.length) {
      const line = t("att.notAttached", { branch: v.branch, error: problems.join("; ") });
      setError((cur) => (cur ? `${cur}\n${line}` : line));
    }
    return ids.length ? { attachments: ids } : {};
  };

  // The repo: picked here, else the rail's selection, else the first project. A new rail
  // selection takes over from what was picked here.
  const picked = form.picked;
  const railWas = useRef(props.project);
  useEffect(() => {
    if (railWas.current === props.project) return;
    railWas.current = props.project;
    setForm((f) => (f.picked === null && f.group === null ? f : { ...f, picked: null, group: null, checked: null }));
  }, [props.project, setForm]);
  const has = (p: string | null) => !!p && props.projects.some((x) => x.path === p);
  const repo = has(picked) ? picked : has(props.project) ? props.project : (props.projects[0]?.path ?? null);
  const groups = useMemo(() => groupsOf(props.projects), [props.projects]);
  const formGroup = groups.find((g) => g.path === form.group) ?? null;
  const pickGroup = (folder: string) => setForm((f) => ({ ...f, group: folder, checked: null }));
  const pickRepo = (p: string | null) => setForm((f) => ({ ...f, picked: p, group: null, checked: null }));

  // The @ line: the agent always, the repo (or folder) and branch when it names them.
  const power = isPowerSyntax(props.value);
  const parsed = useMemo(() => (power ? parseDispatch(props.value, props.projects, groups) : null), [power, props.value, props.projects, groups]);
  const line = parsed?.ok ? parsed.value : null;
  const lineRepo = line && line.repo !== null ? dispatchRepo(line.repo, repo, props.projects) : null;
  // Where the task goes: the @ line's folder or project, else the toolbar's.
  const targetGroup = line?.group ? (groups.find((g) => g.name === line.group) ?? null) : lineRepo ? null : formGroup;
  const targetRepo = targetGroup ? null : lineRepo ? (lineRepo.ok ? lineRepo.path : null) : repo;
  const agent = line?.agent ?? props.agent;
  const goalText = power ? (line?.goal ?? "") : props.value;
  // A folder: the repos the task may change, the goal's by default.
  const members = targetGroup?.members ?? [];
  const memberPaths = members.map((m) => m.path);
  const checkedOf = (goal: string) => (form.checked ?? suggestedRepos(goal, members).map((m) => m.path)).filter((p) => memberPaths.includes(p));
  const checked = checkedOf(goalText);

  // The branch: named after the goal, past the names this repo's tasks already use, unless
  // edited (or typed on the @ line as project/branch).
  const edited = form.edited;
  const setEdited = (b: string | null) => setForm((f) => ({ ...f, edited: b }));
  const takenIn = (paths: string[], folder: string | null = null) => new Set(branchesIn(cockpit.getState(), paths, folder));
  const memberKey = memberPaths.join("\n");
  const targetFolder = targetGroup?.path ?? null;
  const selectBranches = useCallback(
    (s: State) => (targetFolder ? branchesIn(s, memberKey.split("\n"), targetFolder) : branchesIn(s, targetRepo ? [targetRepo] : [])),
    [targetRepo, targetFolder, memberKey],
  );
  const branches = useSelect(selectBranches, shallow);
  const taken = useMemo(() => new Set(branches), [branches]);
  const auto = nextFreeBranch(branchFromGoal(goalText), taken);
  const lineBranch = line?.branch ? line.branch : null;
  const branch = lineBranch ?? edited ?? auto;
  const repoChip = useRef<HTMLButtonElement>(null);
  // A fan-out: the @ line's agents ("@claude @codex …"), or the goal's bullets ("Fan out to N").
  const fanAgents = line?.fanout?.agents;
  const bullets = useMemo(() => (fanAgents ? null : bulletsOf(goalText)), [fanAgents, goalText]);

  // Where a single-repo task runs: a new worktree from a base, or the checkout in place. The
  // checkout's state (`repo.state`) is fetched when the target repo changes (debounced; a
  // reply for a repo no longer targeted is dropped).
  const [stateOf, setStateOf] = useState<{ repo: string; state: RepoState | null } | null>(null);
  const [stateTick, setStateTick] = useState(0);
  const stateSeq = useRef(0);
  useEffect(() => {
    const seq = ++stateSeq.current;
    if (!targetRepo) return;
    const timer = setTimeout(() => {
      const keep = (state: RepoState | null) => {
        if (seq === stateSeq.current) setStateOf({ repo: targetRepo, state });
      };
      rpc<RepoState>(M.repoState, { repo: targetRepo }).then(
        (st) => keep(st && typeof st === "object" ? st : null),
        () => keep(null),
      );
    }, STATE_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [rpc, targetRepo, stateTick]);
  const repoState = targetRepo && stateOf?.repo === targetRepo ? stateOf.state : null;
  const holderId = repoState?.in_place_task ?? null;
  const holder = useSelect(useCallback((s: State) => (holderId ? (s.tasks[holderId]?.title ?? null) : null), [holderId]));
  // The person's picks, per repo: they stick when the target moves away and back.
  const [placeChoices, setPlaceChoices] = useState<Record<string, { place?: Place; base?: string }>>({});
  const choice = targetRepo ? (placeChoices[targetRepo] ?? null) : null;
  const suggestion = suggestPlace(repoState, { group: !!targetGroup, fanout: !!fanAgents, named: !!lineBranch, holder });
  // Always a new worktree until the person picks: the suggestion arrives after a debounce
  // and only highlights "Work in place" (it never flips the choice under a pending Enter).
  const place: Place = suggestion.locked ? "worktree" : (choice?.place ?? "worktree");
  const bases = baseChoices(repoState);
  const base = choice?.base && bases.includes(choice.base) ? choice.base : bases[0];
  const choose = (next: { place?: Place; base?: string }) =>
    targetRepo && setPlaceChoices((c) => ({ ...c, [targetRepo]: { ...c[targetRepo], ...next } }));
  // Codex has no deny rule for the checkout's repo memory: say so before sending.
  const memoryWarning = place === "in_place" && agent === "codex" && !!repoState?.mirante_memory;
  /** A single-repo target as `task.create` gets it: in place (no branch, no base), or a new
   * worktree from the base picked here (sent by name; an explicit pick always, the default
   * only with an auto-named branch, so an edited branch that exists is still checked out). */
  const placed = (target: Target, renames: boolean, fan: boolean): { target: Target; renames: boolean } => {
    if (target.repo !== targetRepo || targetGroup) return { target, renames };
    if (place === "in_place" && !fan) return { target: { repo: target.repo, agent: target.agent, branch: "", goal: target.goal, place: "in_place" }, renames: false };
    const picked = choice?.base !== undefined;
    if (base === "HEAD" || (!picked && !renames)) return { target, renames };
    return { target: { ...target, base }, renames };
  };

  // "+ contexto": what is attached to this goal (cleared with it once dispatched).
  const refs = form.refs;
  const attach = (r: ContextRef) => setForm((f) => (f.refs.some((x) => contextKey(x) === contextKey(r)) ? f : { ...f, refs: [...f.refs, r] }));
  const detach = (key: string) => setForm((f) => ({ ...f, refs: f.refs.filter((x) => contextKey(x) !== key) }));
  const repoLabel = (path: string | null) => props.projects.find((x) => x.path === path)?.name ?? path ?? t("dispatch.anotherRepo");

  /** task.create; an auto-named branch git already has (in any of the repos) moves on to -2, -3… */
  const create = async (target: Target, renames: boolean) => {
    if (!renames) return { v: await rpc<TaskView>(M.taskCreate, target), branch: target.branch };
    const tried = target.repos ? takenIn(target.repos, target.repo) : takenIn([target.repo]);
    let b = target.branch;
    for (let n = 0; ; n++) {
      try {
        // A base makes the daemon refuse an existing branch instead of checking it out.
        return { v: await rpc<TaskView>(M.taskCreate, { ...target, branch: b, base: target.base ?? "HEAD" }), branch: b };
      } catch (e) {
        if (n >= MAX_RENAMES || !branchExists(e)) throw e;
        tried.add(b);
        b = nextFreeBranch(branchFromGoal(target.goal), tried);
      }
    }
  };

  /** `fan`: "Fan out to N" (one child per bullet of the goal). */
  const submit = async (fan = false) => {
    if (inFlight.current || !live) return;
    const sent = props.value;
    const sentRefs = refs;
    let target: Target;
    let renames = false;
    // The goal as typed (no references), and the agents of an "@claude @codex" line.
    let raw = "";
    let compare: AgentKind[] | undefined;
    const route = (target: Target, renames: boolean) =>
      compare || fan ? fanOut(target, raw, compare, renames, sent, sentRefs) : send(target, renames, sent);
    // A folder: its checked repos (refused when none); files and notes picked in a project
    // name nothing there.
    const across = (g: GroupTarget, goal: string, b: string): Target | string => {
      const repos = (form.checked ?? suggestedRepos(goal, g.members).map((m) => m.path)).filter((p) => g.members.some((m) => m.path === p));
      if (repos.length === 0) return t("dispatch.pickRepos", { name: g.name });
      const other = foreignRepo(sentRefs, null);
      if (other) return t("dispatch.foreignRefs", { from: repoLabel(other), to: g.name });
      return { repo: g.path, repos, agent: props.agent, branch: b, goal: withContext(goal, sentRefs) };
    };
    const lineGroup = (p: { group: string | null; repo: string | null }) =>
      p.group !== null ? (groups.find((g) => g.name === p.group) ?? null) : p.repo === null ? formGroup : null;
    if (power) {
      const p = parseDispatch(sent, props.projects, groups);
      if (!p.ok) return setError(p.error);
      if (props.projects.length === 0) return setError(t("dispatch.noRepo"));
      raw = p.value.goal;
      compare = p.value.fanout?.agents;
      const g = lineGroup(p.value);
      if (g) {
        let b = p.value.branch;
        if (b === "") {
          renames = edited === null;
          b = edited ?? nextFreeBranch(branchFromGoal(p.value.goal), takenIn(g.members.map((m) => m.path), g.path));
          const bad = branchProblem(b);
          if (bad) return setError(bad);
        }
        const made = across(g, p.value.goal, b);
        if (typeof made === "string") return setError(made);
        target = { ...made, agent: p.value.agent };
        return void route(target, renames);
      }
      const r = dispatchRepo(p.value.repo, repo, props.projects);
      if (!r.ok) {
        if ("pick" in r) repoChip.current?.focus();
        return setError(r.error);
      }
      // Files and notes were picked in the form's repo: elsewhere they name nothing (or
      // something else).
      const other = foreignRepo(sentRefs, r.path);
      if (other) {
        const from = repoLabel(other);
        return setError(t("dispatch.foreignRefs", { from, to: repoLabel(r.path) }));
      }
      // No branch on the line: the one shown (named from the goal, or edited in the hint).
      let b = p.value.branch;
      if (b === "" && !(place === "in_place" && r.path === targetRepo && !fan)) {
        renames = edited === null;
        b = edited ?? nextFreeBranch(branchFromGoal(p.value.goal), takenIn([r.path]));
        const bad = branchProblem(b);
        if (bad) return setError(bad);
      }
      ({ target, renames } = placed({ repo: r.path, agent: p.value.agent, branch: b, goal: withContext(p.value.goal, sentRefs) }, renames, fan || !!compare));
    } else if (formGroup) {
      const goal = sent.trim();
      if (!goal) return setError(t("dispatch.noGoal"));
      raw = goal;
      const bad = branchProblem(branch);
      if (bad) return setError(bad);
      const made = across(formGroup, goal, branch);
      if (typeof made === "string") return setError(made);
      target = made;
      renames = edited === null;
    } else {
      const goal = sent.trim();
      if (!goal) return setError(t("dispatch.noGoal"));
      raw = goal;
      if (!repo) {
        if (props.projects.length === 0) return setError(t("dispatch.noRepo"));
        repoChip.current?.focus();
        return setError(t("dispatch.pickRepo"));
      }
      const bad = place === "in_place" && !fan ? null : branchProblem(branch);
      if (bad) return setError(bad);
      const other = foreignRepo(sentRefs, repo);
      if (other) {
        const from = repoLabel(other);
        return setError(t("dispatch.foreignRefs", { from, to: repoLabel(repo) }));
      }
      ({ target, renames } = placed({ repo, agent: props.agent, branch, goal: withContext(goal, sentRefs) }, edited === null, fan));
    }
    await route(target, renames);
  };

  /** A fan-out: a group (no worktree, no session) holding the shared goal, then one child
   * per agent ("@claude @codex …", the same goal) or per bullet (the intro is the shared
   * goal), each its own task the daemon names `<prefix>--<n>-<slug>`, each started. A child
   * that cannot be made or started is named; the others go on. `auto`: the prefix is named
   * after the shared goal (else the branch typed or edited is the prefix). */
  const fanOut = async (target: Target, raw: string, agents: AgentKind[] | undefined, auto: boolean, sent: string, sentRefs: ContextRef[]) => {
    let kind: GroupKind;
    let shared: string;
    let children: { agent: AgentKind; goal: string; title?: string }[];
    if (agents) {
      kind = "compare";
      shared = raw;
      children = agents.map((agent) => ({ agent, goal: target.goal }));
    } else {
      const b = bulletsOf(raw);
      if (!b) return setError(t("dispatch.parseGoal"));
      if (b.parts.length > FANOUT_MAX) return setError(t("dispatch.fanoutTooMany", { n: b.parts.length, max: FANOUT_MAX }));
      kind = "fanout";
      shared = b.intro || raw;
      children = b.parts.map((part) => ({ agent: target.agent, goal: withContext(childGoal(b.intro, part), sentRefs), title: part }));
    }
    const taken = target.repos ? takenIn(target.repos, target.repo) : takenIn([target.repo]);
    for (const g of groupBranches(cockpit.getState())) taken.add(g);
    const prefix = auto ? nextFreeBranch(branchFromGoal(shared), taken) : target.branch;
    const held = att.items;
    inFlight.current = true;
    setBusy(true);
    setError(null);
    setOriginNote(null);
    try {
      const g = await rpc<TaskGroup>(M.groupCreate, { kind, goal: shared, branch: prefix });
      const made: { v: TaskView; goal: string }[] = [];
      const problems: string[] = [];
      for (const c of children) {
        try {
          const v = await rpc<TaskView>(M.taskCreate, {
            repo: target.repo,
            ...(target.repos ? { repos: target.repos } : {}),
            agent: c.agent,
            branch: "",
            goal: c.goal,
            ...(c.title ? { title: c.title } : {}),
            group: g.id,
          });
          cockpit.dispatch({ type: "task", view: v });
          made.push({ v, goal: c.goal });
        } catch (e) {
          problems.push(t("dispatch.childFailed", { name: c.title ?? c.agent, error: message(e) }));
        }
      }
      if (problems.length) setError(problems.join("\n"));
      if (made.length === 0) return;
      if (latest.current === sent) {
        props.onChange("");
        setForm((f) => ({ ...f, edited: null, refs: [], checked: null }));
      }
      att.clear(held.map((i) => i.key));
      props.onDispatched?.(made[0].v.id);
      for (const { v, goal } of made) {
        // Each child gets its own copy (attachments live in the task's folder).
        const extra = await attachTo(v, held);
        rpc<StartResult>(M.sessionStart, { task: v.id, prompt: goal, ...extra }).catch((e) => {
          const line = t("dispatch.childNotStarted", { branch: v.branch, error: message(e) });
          setError((cur) => (cur ? `${cur}\n${line}` : line));
        });
      }
    } catch (e) {
      setError(message(e));
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  };

  const send = async (target: Target, renames: boolean, sent: string) => {
    const held = att.items;
    inFlight.current = true;
    setBusy(true);
    setError(null);
    setOriginNote(null);
    try {
      const { v, branch: made } = await create(target, renames);
      cockpit.dispatch({ type: "task", view: v });
      if (target.place === "in_place") setStateTick((n) => n + 1);
      if (v.origin) setOriginNote(originText(made, v.origin));
      // Clear only what was dispatched: text typed meanwhile is the user's next message.
      if (latest.current === sent) {
        props.onChange("");
        setForm((f) => ({ ...f, edited: null, refs: [], checked: null }));
      }
      att.clear(held.map((i) => i.key));
      props.onDispatched?.(v.id);
      const extra = await attachTo(v, held);
      // Boot can take up to 45 s; progress arrives as events, so do not wait here.
      rpc<StartResult>(M.sessionStart, { task: v.id, prompt: target.goal, ...extra }).catch((e) =>
        setError(t("dispatch.notStarted", { branch: made, error: e instanceof Error ? e.message : String(e) })),
      );
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  };

  // Suggestions for the @ line: agents, then projects; never inside the goal.
  const box = useRef<HTMLTextAreaElement | null>(null);
  const setBox = useCallback(
    (el: HTMLTextAreaElement | null) => {
      box.current = el;
      const r = props.inputRef;
      if (typeof r === "function") r(el);
      else if (r) (r as { current: HTMLTextAreaElement | null }).current = el;
    },
    [props.inputRef],
  );
  useAutoGrow(box, props.value);
  const [caret, setCaret] = useState(0);
  const [focused, setFocused] = useState(false);
  // The text Escape closed the list on: it stays closed until the text changes.
  const [dismissed, setDismissed] = useState<string | null>(null);
  const sugg = focused && dismissed !== props.value ? suggest(props.value, caret, props.projects, groups) : null;
  const suggKey = sugg ? `${sugg.kind}:${sugg.from}:${sugg.items.map((i) => i.label).join(",")}` : "";
  const [activeAt, setActiveAt] = useState({ key: "", i: 0 });
  const active = sugg && activeAt.key === suggKey ? Math.min(activeAt.i, sugg.items.length - 1) : 0;
  const listId = useId();
  const optionId = (i: number) => `${listId}-opt-${i}`;
  // Where the caret goes once a picked suggestion is in the text.
  const placeCaret = useRef<number | null>(null);
  useLayoutEffect(() => {
    const at = placeCaret.current;
    if (at === null || !box.current) return;
    placeCaret.current = null;
    box.current.setSelectionRange(at, at);
  });
  const pick = (i: number) => {
    if (!sugg) return;
    const next = applySuggestion(props.value, sugg, sugg.items[i]);
    placeCaret.current = next.caret;
    setCaret(next.caret);
    props.onChange(next.text);
    box.current?.focus();
  };

  const onKey = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    // Enter that confirms an IME composition (Japanese, Chinese…) is not a send nor a pick.
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (sugg && !e.metaKey && !e.ctrlKey && !e.altKey) {
      const n = sugg.items.length;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        setActiveAt({ key: suggKey, i: (active + (e.key === "ArrowDown" ? 1 : n - 1)) % n });
        return;
      }
      if ((e.key === "Enter" && !e.shiftKey) || (e.key === "Tab" && !e.shiftKey)) {
        e.preventDefault();
        pick(active);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setDismissed(props.value);
        return;
      }
    }
    // ⌘↵ / Ctrl↵ sends; a plain Enter is a new line of the goal.
    if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      void submit();
    }
  };

  const hasGoal = props.value.trim().length > 0;
  // An agent picked in the toolbar while the @ line names one: the line changes with it.
  const pickAgent = (a: AgentKind) => {
    props.onAgent(a);
    if (power) props.onChange(props.value.replace(/^(\s*)@(claude|codex)/i, `$1@${a}`));
  };
  // The branch, as a plain-text token: the @ line's, the auto-named one (editable), or the
  // one being edited.
  const branchChip = fanAgents ? (
    <>
      <span className="token token-static">{t("dispatch.fanoutTarget", { n: fanAgents.length })}</span>{" "}
      <span className="sep" aria-hidden="true">
        ·
      </span>{" "}
      <span className="token token-static">
        <span aria-hidden="true">⎇</span> <code>{`${branch}--n`}</code>
      </span>
    </>
  ) : lineBranch !== null ? (
      <span className="token token-static">
        <span aria-hidden="true">⎇</span> <code>{lineBranch}</code>
      </span>
    ) : edited === null ? (
      <>
        <span className="token token-static">
          <span aria-hidden="true">⎇</span> <code>{auto}</code>
        </span>
        <button type="button" className="token" aria-label={t("dispatch.editBranch")} onClick={() => setEdited(auto)}>
          {t("dispatch.edit")}
        </button>
      </>
    ) : (
      <span className="token token-static">
        <label htmlFor="dispatch-branch-name">{t("dispatch.branch")}</label>{" "}
        <input id="dispatch-branch-name" value={edited} onChange={(e) => setEdited(e.target.value)} spellCheck={false} />{" "}
        <button type="button" className="token" onClick={() => setEdited(null)}>
          {t("dispatch.useAuto", { branch: auto })}
        </button>
      </span>
    );
  const shownBranch =
    place === "in_place" && repoState?.branch ? (
      <span className="token token-static">
        <span aria-hidden="true">⎇</span> <code>{repoState.branch}</code>
      </span>
    ) : (
      branchChip
    );
  const showPlace = !!targetRepo && !targetGroup && (power ? !!line : hasGoal);
  const sendable = !busy && hasGoal && live && !att.uploading;
  return (
    <form
      ref={zone}
      className={`composer dispatch${dropOn ? " drop-on" : ""}`}
      aria-label={t("dispatch.form")}
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      {refs.length > 0 && (
        <ul className="attached" aria-label={t("dispatch.attached")}>
          {refs.map((r) => (
            <li key={contextKey(r)} className="attached-chip">
              <span className="muted small">{t(r.kind === "file" ? "context.kindFile" : r.kind === "note" ? "context.kindNote" : "context.kindSkill")}</span>{" "}
              <span>{r.kind === "file" ? r.path : r.kind === "note" ? r.title : r.name}</span>
              <button
                type="button"
                className="btn btn-small btn-ghost"
                aria-label={t("dispatch.remove", { name: r.kind === "file" ? r.path : r.kind === "note" ? r.title : r.name })}
                onClick={() => detach(contextKey(r))}
              >
                ×
              </button>
            </li>
          ))}
        </ul>
      )}
      {/* One rounded field: the goal grows from one line; the send arrow sits inside it. */}
      <div className={`composer-field${att.items.length ? " has-tray" : ""}`}>
        <AttachmentTray att={att} />
        <label htmlFor="dispatch" className="sr-only">
          {t("dispatch.goal")}
        </label>
        <textarea
          id="dispatch"
          ref={setBox}
          rows={1}
          placeholder={goalHelp(hints.send)}
          value={props.value}
          onChange={(e) => {
            setCaret(e.target.selectionStart ?? e.target.value.length);
            props.onChange(e.target.value);
          }}
          onSelect={(e) => setCaret(e.currentTarget.selectionStart ?? 0)}
          onPaste={(e) => {
            if (att.paste(e)) e.preventDefault();
          }}
          onFocus={() => setFocused(true)}
          onBlur={() => setFocused(false)}
          onKeyDown={onKey}
          aria-describedby={error ? "dispatch-error" : "dispatch-branch"}
          aria-autocomplete="list"
          aria-controls={sugg ? listId : undefined}
          aria-activedescendant={sugg ? optionId(active) : undefined}
        />
        <button
          className="send"
          type="submit"
          disabled={!sendable}
          aria-label={t("dispatch.send")}
          title={live ? t("dispatch.sendTitle", { key: hints.send }) : t("dispatch.offline")}
        >
          <SendArrow />
        </button>
      </div>
      {sugg && <OptionList id={listId} label={t("dispatch.suggestions")} items={sugg.items} active={active} optionId={optionId} onPick={pick} />}
      {/* The context as plain-text tokens: each opens its picker. */}
      <div className="composer-tokens" role="group" aria-label={t("dispatch.options")}>
        <AttachButton att={att} />
        <ContextPicker repo={targetGroup ? null : targetRepo} onAttach={attach} attached={refs} />
        <AgentPicker value={agent} onPick={pickAgent} />
        <span className="sep" aria-hidden="true">
          ·
        </span>
        <RepoPicker projects={props.projects} value={repo} group={formGroup?.path ?? null} buttonRef={repoChip} onPick={pickRepo} onPickGroup={pickGroup} />
        <span id="dispatch-branch" className="composer-tokens">
          {targetGroup && (power ? line : hasGoal) ? (
            <span className="composer-tokens" aria-label={t("dispatch.target")}>
              <span className="sep" aria-hidden="true">
                →
              </span>{" "}
              <span className="token token-static">{targetGroup.name}</span>{" "}
              <span className="sep" aria-hidden="true">
                ·
              </span>{" "}
              <span className="token token-static">{tn(checked.length, "dispatch.reposOne", "dispatch.reposMany")}</span>{" "}
              <span className="sep" aria-hidden="true">
                ·
              </span>{" "}
              {branchChip}
            </span>
          ) : power ? (
            line && targetRepo ? (
              <span className="composer-tokens" aria-label={t("dispatch.target")}>
                <span className="sep" aria-hidden="true">
                  →
                </span>{" "}
                <span className="token token-static">{repoLabel(targetRepo)}</span>{" "}
                <span className="sep" aria-hidden="true">
                  ·
                </span>{" "}
                {shownBranch}
              </span>
            ) : null
          ) : !hasGoal ? null : (
            <>
              <span className="sep" aria-hidden="true">
                ·
              </span>
              {shownBranch}
            </>
          )}
        </span>
        <span className="token-spacer" />
        {bullets && (
          <button
            type="button"
            className="btn btn-small"
            disabled={!sendable}
            title={`${t("dispatch.fanoutTitle")} (${t("dispatch.fanoutTarget", { n: bullets.parts.length })})`}
            onClick={() => void submit(true)}
          >
            {t("dispatch.fanoutTo", { n: bullets.parts.length })}
          </button>
        )}
        {props.pressure && <PressureHint text={t("dispatch.pressure")} />}
        <span className={`composer-hint${sendable ? " on" : ""}`} aria-hidden="true">
          {hints.send}
        </span>
      </div>
      {showPlace && (
        <PlaceChip
          place={place}
          base={base}
          bases={bases}
          reason={suggestion.reason}
          suggested={suggestion.place === "in_place" && !suggestion.locked}
          locked={suggestion.locked}
          warning={memoryWarning ? t("place.codexMemory") : null}
          onPlace={(p) => choose({ place: p })}
          onBase={(b) => choose({ base: b })}
        />
      )}
      {targetGroup && (
        <RepoScope
          group={targetGroup}
          checked={checked}
          suggested={form.checked === null && checked.length > 0}
          onChange={(next) => setForm((f) => ({ ...f, checked: next }))}
        />
      )}
      {error && (
        <p id="dispatch-error" className="error" role="alert">
          {error}
        </p>
      )}
      {originNote && (
        <p className={`small ${originNote.warn ? "warn" : "muted"}`} role="status">
          {originNote.text}
        </p>
      )}
    </form>
  );
}

/** How long the target repo must stay put before its state is fetched. */
const STATE_DEBOUNCE_MS = 150;

/** "Where": a new worktree from [base ▾], or work in place, with why in place is suggested
 * (highlighted, never picked for the person) or why it is not offered, and a warning about
 * the choice when there is one. */
function PlaceChip(props: {
  place: Place;
  base: string;
  bases: string[];
  reason: string | null;
  suggested: boolean;
  locked: string | null;
  warning: string | null;
  onPlace(p: Place): void;
  onBase(b: string): void;
}) {
  const t = useT();
  const noteId = useId();
  const note = props.locked ?? (props.reason ? t("place.suggested", { reason: props.reason }) : null);
  return (
    <div className="composer-tokens place-row" role="group" aria-label={t("place.where")} title={t("place.whereHelp")}>
      <span className="place-label">{t("place.where")}</span>
      <span className="seg">
        <button type="button" className="token" aria-pressed={props.place === "worktree"} onClick={() => props.onPlace("worktree")}>
          {t("place.worktree")}
        </button>
        {props.place === "worktree" && (
          <span className="token token-static">
            {t("place.from")}{" "}
            <select className="place-base" aria-label={t("place.base")} value={props.base} onChange={(e) => props.onBase(e.target.value)}>
              {props.bases.map((b) => (
                <option key={b} value={b}>
                  {b}
                </option>
              ))}
            </select>
          </span>
        )}
        <button
          type="button"
          className={`token${props.suggested ? " suggested" : ""}`}
          aria-pressed={props.place === "in_place"}
          disabled={!!props.locked}
          aria-describedby={note ? noteId : undefined}
          title={props.locked ?? t("place.inPlaceTitle")}
          onClick={() => props.onPlace("in_place")}
        >
          {t("place.inPlace")}
        </button>
      </span>
      {note && (
        <span id={noteId} className="place-note">
          {note}
        </span>
      )}
      {props.warning && (
        <span className="place-note warn" role="status">
          {props.warning}
        </span>
      )}
    </div>
  );
}

/** A listbox under a field that keeps the keyboard (`aria-activedescendant` on the field).
 * Options are picked with a click; mousedown keeps the field's focus. */
function OptionList(props: {
  id: string;
  label: string;
  items: SuggestionItem[];
  active: number;
  optionId(i: number): string;
  onPick(i: number): void;
}) {
  return (
    <ul className="suggest" id={props.id} role="listbox" aria-label={props.label}>
      {props.items.map((it, i) => (
        <li
          key={it.label + i}
          id={props.optionId(i)}
          role="option"
          aria-selected={i === props.active}
          className={i === props.active ? "active" : undefined}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => props.onPick(i)}
        >
          <span>{it.label}</span>
          {it.detail && <span className="muted small">{it.detail}</span>}
        </li>
      ))}
    </ul>
  );
}

/** A popover opened by a toolbar button. It closes like every menu here (`useDismiss`): a
 * press outside, Escape (the keyboard goes back to the button), focus leaving it, or the window
 * losing focus. */
function Popover(props: { label: string; open: boolean; onClose(): void; trigger: ReactNode; children: ReactNode }) {
  const wrap = useRef<HTMLSpanElement>(null);
  const { onClose } = props;
  useDismiss(
    wrap,
    (why) => {
      onClose();
      if (why === "escape") wrap.current?.querySelector<HTMLButtonElement>("button")?.focus();
    },
    { enabled: props.open },
  );
  return (
    <span className="popover-wrap" ref={wrap}>
      {props.trigger}
      {props.open && (
        <div className="popover" role="dialog" aria-label={props.label}>
          {props.children}
        </div>
      )}
    </span>
  );
}

/** Which agent runs the task: a menu (Claude, Codex; more agents join `AGENT_OPTIONS`). */
function AgentPicker({ value, onPick }: { value: AgentKind; onPick(a: AgentKind): void }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const id = useId();
  const choose = (a: AgentKind) => {
    onPick(a);
    setOpen(false);
  };
  return (
    <Popover
      label={t("dispatch.agent")}
      open={open}
      onClose={() => setOpen(false)}
      trigger={
        <button
          type="button"
          className="token agent-chip"
          aria-haspopup="dialog"
          aria-expanded={open}
          aria-controls={open ? id : undefined}
          aria-label={t("dispatch.agentChip", { agent: agentLabel(value) })}
          onClick={() => setOpen((o) => !o)}
          title={t("dispatch.agentTitle")}
        >
          {value}
        </button>
      }
    >
      <ul id={id} className="menu" role="group" aria-label={t("dispatch.agents")}>
        {AGENT_OPTIONS.map((o) => (
          <li key={o.id}>
            <button type="button" className="menu-item" aria-pressed={o.id === value} onClick={() => choose(o.id)}>
              <span>{o.label}</span> <span className="muted small">{o.model}</span>
            </button>
          </li>
        ))}
      </ul>
    </Popover>
  );
}

type ContextTab = "files" | "notes" | "skills";
/** A file or note search goes out once typing has paused this long. */
export const CONTEXT_DEBOUNCE_MS = 150;
const CONTEXT_TABS: { id: ContextTab; label: Key }[] = [
  { id: "files", label: "context.files" },
  { id: "notes", label: "context.notes" },
  { id: "skills", label: "context.skills" },
];

/** "+ contexto": search the repo's files (`repo.files`), its memory notes (`dna.search`) or
 * the skills (`skill.list`) and attach one. Names only: nothing is read here. */
function ContextPicker({ repo, onAttach, attached }: { repo: string | null; onAttach(r: ContextRef): void; attached: ContextRef[] }) {
  const { rpc } = useEnv();
  const t = useT();
  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<ContextTab>("files");
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<{ key: string; ref: ContextRef; label: string; detail?: string }[]>([]);
  const [note, setNote] = useState<string | null>(null);
  // The active skills, asked once per opening (filtered here as the person types).
  const skills = useRef<Promise<SkillSummary[]> | null>(null);
  useEffect(() => {
    if (!open) skills.current = null;
  }, [open]);
  // What was last searched: a new query waits for typing to settle; opening, a tab or a
  // repo search at once.
  const searched = useRef<{ tab: ContextTab; repo: string | null; open: boolean } | null>(null);
  const searchId = useId();
  const search = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (!open) {
      searched.current = null;
      return;
    }
    let live = true;
    const q = query.trim();
    const run = async () => {
      if (tab === "files") {
        if (!repo) return { list: [], note: t("context.pickRepo") };
        const files = (await rpc<string[]>(M.repoFiles, { repo, query: q, limit: 20 })) ?? [];
        return {
          list: files.map((path) => ({
            key: `file:${path}`,
            ref: { kind: "file", path, repo } as ContextRef,
            label: path,
            detail: mayHoldSecrets(path) ? t("context.secrets") : undefined,
          })),
          note: files.length ? null : t("context.noFile"),
        };
      }
      if (tab === "notes") {
        if (!repo) return { list: [], note: t("context.pickRepo") };
        if (!q) return { list: [], note: t("context.typeNotes") };
        const notes = (await rpc<NoteSummary[]>(M.dnaSearch, { repo, query: q, limit: 10 })) ?? [];
        return {
          list: notes.map((n) => ({ key: `note:${n.slug}`, ref: { kind: "note", slug: n.slug, title: n.title, repo } as ContextRef, label: n.title, detail: n.slug })),
          note: notes.length ? null : t("context.noNote"),
        };
      }
      if (!skills.current) {
        skills.current = rpc<SkillSummary[]>(M.skillList, { status: "active" }).then((l) => l ?? []);
        // A failed list is asked again next time.
        skills.current.catch(() => {
          skills.current = null;
        });
      }
      const needle = q.toLowerCase();
      const found = (await skills.current).filter((x) => !needle || x.name.toLowerCase().includes(needle) || x.description.toLowerCase().includes(needle));
      return {
        list: found.slice(0, 20).map((x) => ({ key: `skill:${x.name}`, ref: { kind: "skill", name: x.name, description: x.description } as ContextRef, label: x.name, detail: x.description })),
        note: found.length ? null : t("context.noSkill"),
      };
    };
    const go = () =>
      run()
        .then((r) => {
          if (!live) return;
          setHits(r.list);
          setNote(r.note);
        })
        .catch((e) => {
          if (!live) return;
          setHits([]);
          setNote(e instanceof Error ? e.message : String(e));
        });
    const prev = searched.current;
    searched.current = { tab, repo, open };
    // Only the daemon's searches wait (skills filter here).
    const typed = prev !== null && prev.tab === tab && prev.repo === repo && tab !== "skills";
    let timer: ReturnType<typeof setTimeout> | null = null;
    if (typed) timer = setTimeout(go, CONTEXT_DEBOUNCE_MS);
    else void go();
    return () => {
      live = false;
      if (timer !== null) clearTimeout(timer);
    };
  }, [open, tab, query, repo, rpc]);
  const taken = new Set(attached.map(contextKey));
  return (
    <Popover
      label={t("context.dialog")}
      open={open}
      onClose={() => setOpen(false)}
      trigger={
        <button
          type="button"
          className="token token-icon"
          aria-haspopup="dialog"
          aria-expanded={open}
          aria-label={t("context.button")}
          title={t("context.button")}
          onClick={() => setOpen((o) => !o)}
        >
          <span aria-hidden="true">+</span>
        </button>
      }
    >
      <div className="seg" role="group" aria-label={t("context.kind")}>
        {CONTEXT_TABS.map((c) => (
          <button
            key={c.id}
            type="button"
            className="btn btn-small"
            aria-pressed={tab === c.id}
            onClick={() => {
              setTab(c.id);
              setQuery("");
            }}
          >
            {t(c.label)}
          </button>
        ))}
      </div>
      <label htmlFor={searchId} className="sr-only">
        {t("context.search", { what: t(CONTEXT_TABS.find((c) => c.id === tab)!.label) })}
      </label>
      <input
        id={searchId}
        ref={search}
        className="popover-search"
        placeholder={t(tab === "files" ? "context.searchFiles" : tab === "notes" ? "context.searchNotes" : "context.searchSkills")}
        value={query}
        autoFocus
        spellCheck={false}
        onChange={(e) => setQuery(e.target.value)}
      />
      {note && <p className="small muted">{note}</p>}
      <ul className="menu" aria-label={t("context.results")}>
        {hits.map((h) => (
          <li key={h.key}>
            <button
              type="button"
              className="menu-item"
              disabled={taken.has(h.key)}
              onClick={() => {
                onAttach(h.ref);
                // The button turns off once attached: the keyboard stays in the search.
                search.current?.focus();
              }}
            >
              <span>{h.label}</span>
              {h.detail && <span className="muted small">{h.detail}</span>}
              {taken.has(h.key) && <span className="muted small">{t("context.attachedMark")}</span>}
            </button>
          </li>
        ))}
      </ul>
    </Popover>
  );
}

/** One row of the repository picker: a folder's group (folds) or a project. */
type PickerRow = { kind: "group"; folder: string; name: string; count: number; open: boolean } | { kind: "project"; p: Project; nested: boolean };

/** The picker's rows: projects on their own and folders' groups, sorted by name like the
 * rail; a folded group hides its projects (a search shows every match). */
function pickerRows(projects: Project[], query: string, folded: Set<string>): PickerRow[] {
  const q = query.trim();
  const list = q ? matchProjects(q, projects) : projects;
  const groups = new Map<string, Project[]>();
  const top: ({ kind: "project"; name: string; p: Project } | { kind: "group"; name: string; folder: string; members: Project[] })[] = [];
  for (const p of list) {
    if (p.group) {
      const g = groups.get(p.group);
      if (g) g.push(p);
      else groups.set(p.group, [p]);
    } else top.push({ kind: "project", name: p.name, p });
  }
  for (const [folder, members] of groups) top.push({ kind: "group", name: repoName(folder), folder, members });
  // A search keeps the best matches first; else by name, like the rail.
  if (!q) top.sort((a, b) => a.name.localeCompare(b.name));
  const rows: PickerRow[] = [];
  for (const e of top) {
    if (e.kind === "project") {
      rows.push({ kind: "project", p: e.p, nested: false });
      continue;
    }
    const open = !!q || !folded.has(e.folder);
    rows.push({ kind: "group", folder: e.folder, name: e.name, count: e.members.length, open });
    if (open) {
      const members = q ? e.members : [...e.members].sort((a, b) => a.name.localeCompare(b.name));
      for (const p of members) rows.push({ kind: "project", p, nested: true });
    }
  }
  return rows;
}

/** The form's repository: a chip ("Repository shop ▾") that opens the Projects as a list,
 * grouped like the rail (a folder's projects under its name, folded with its arrow), with a
 * search focused at open. ↑/↓ move, Enter picks (a folder's row picks the folder: a task
 * across its repos), ←/→ fold and unfold;
 * Escape, a press outside or focus leaving close it (`useDismiss`). Hidden projects are not
 * here (the caller passes the visible ones). */
function RepoPicker(props: {
  projects: Project[];
  value: string | null;
  /** The folder picked as the target (its group row is the chosen one), or null. */
  group: string | null;
  buttonRef?: Ref<HTMLButtonElement>;
  onPick(path: string): void;
  onPickGroup(folder: string): void;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [folded, setFolded] = useState<Set<string>>(() => new Set());
  const [active, setActive] = useState(0);
  const id = useId();
  const listId = `${id}-list`;
  const searchId = `${id}-search`;
  const optionId = (i: number) => `${id}-opt-${i}`;
  const chosenGroup = props.group ? groupsOf(props.projects).find((g) => g.path === props.group) : undefined;
  const chosen = chosenGroup ? undefined : props.projects.find((p) => p.path === props.value);
  const chosenName = chosenGroup ? t("dispatch.group", { name: chosenGroup.name, n: chosenGroup.members.length }) : chosen?.name;
  const rows = open ? pickerRows(props.projects, query, folded) : [];
  const at = Math.min(active, Math.max(rows.length - 1, 0));
  const wrap = useRef<HTMLSpanElement>(null);
  const button = useRef<HTMLButtonElement | null>(null);
  const setButton = useCallback(
    (el: HTMLButtonElement | null) => {
      button.current = el;
      const r = props.buttonRef;
      if (typeof r === "function") r(el);
      else if (r) (r as { current: HTMLButtonElement | null }).current = el;
    },
    [props.buttonRef],
  );
  const close = () => {
    setOpen(false);
    setQuery("");
  };
  useDismiss(
    wrap,
    (why) => {
      close();
      if (why === "escape") button.current?.focus();
    },
    { enabled: open },
  );
  const show = () => {
    setQuery("");
    // The keyboard starts on the chosen folder or project.
    const start = pickerRows(props.projects, "", folded).findIndex((r) =>
      props.group ? r.kind === "group" && r.folder === props.group : r.kind === "project" && r.p.path === props.value,
    );
    setActive(Math.max(start, 0));
    setOpen(true);
  };
  const fold = (folder: string, to?: boolean) =>
    setFolded((cur) => {
      const next = new Set(cur);
      const shut = to ?? !next.has(folder);
      if (shut) next.add(folder);
      else next.delete(folder);
      return next;
    });
  // A folder's row picks the folder (a task across its repos); its arrow folds it.
  const choose = (i: number) => {
    const r = rows[i];
    if (!r) return;
    if (r.kind === "group") props.onPickGroup(r.folder);
    else props.onPick(r.p.path);
    close();
    button.current?.focus();
  };
  const onKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    const n = rows.length;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (n) setActive((at + (e.key === "ArrowDown" ? 1 : n - 1)) % n);
    } else if (e.key === "Enter") {
      // Never submits the form from here.
      e.preventDefault();
      choose(at);
    } else if ((e.key === "ArrowLeft" || e.key === "ArrowRight") && rows[at]?.kind === "group" && !query.trim()) {
      e.preventDefault();
      fold((rows[at] as { folder: string }).folder, e.key === "ArrowLeft");
    }
  };
  const empty = props.projects.length === 0;
  return (
    <span className="popover-wrap repo-picker" ref={wrap}>
      <button
        type="button"
        ref={setButton}
        className="token repo-chip"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        title={chosenGroup?.path ?? chosen?.path ?? t("dispatch.pickRepoTitle")}
        disabled={empty}
        onClick={() => (open ? close() : show())}
      >
        <span className="sr-only">{t("dispatch.repository")}</span>{" "}
        <span className="token-name">{chosenName ?? t(empty ? "dispatch.noProjects" : "dispatch.pickProject")}</span>
      </button>
      {open && (
        <div className="popover repo-popover">
          <label htmlFor={searchId} className="sr-only">
            {t("dispatch.searchProjects")}
          </label>
          <input
            id={searchId}
            className="popover-search"
            role="combobox"
            aria-expanded="true"
            aria-controls={listId}
            aria-autocomplete="list"
            aria-activedescendant={rows.length ? optionId(at) : undefined}
            placeholder={t("dispatch.searchProjects")}
            value={query}
            autoFocus
            spellCheck={false}
            autoComplete="off"
            onChange={(e) => {
              setQuery(e.target.value);
              setActive(0);
            }}
            onKeyDown={onKey}
          />
          {rows.length === 0 && <p className="small muted">{t("dispatch.noProjectMatch")}</p>}
          <ul className="picker-list" id={listId} role="listbox" aria-label={t("dispatch.projects")}>
            {rows.map((r, i) =>
              r.kind === "group" ? (
                <li
                  key={`g:${r.folder}`}
                  id={optionId(i)}
                  role="option"
                  aria-selected={r.folder === props.group}
                  aria-expanded={r.open}
                  className={`picker-group${i === at ? " active" : ""}`}
                  title={t("dispatch.pickGroupTitle", { path: r.folder })}
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => choose(i)}
                >
                  <span
                    className="picker-fold"
                    aria-hidden="true"
                    onClick={(e) => {
                      e.stopPropagation();
                      setActive(i);
                      fold(r.folder);
                    }}
                  >
                    {r.open ? "▾" : "▸"}
                  </span>{" "}
                  <span className="picker-name">{t("dispatch.group", { name: r.name, n: r.count })}</span>
                  <span className="picker-check" aria-hidden="true">
                    {r.folder === props.group ? "✓" : ""}
                  </span>
                </li>
              ) : (
                <li
                  key={r.p.path}
                  id={optionId(i)}
                  role="option"
                  aria-selected={!props.group && r.p.path === props.value}
                  className={`picker-project${r.nested ? " nested" : ""}${i === at ? " active" : ""}`}
                  title={r.p.path}
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => choose(i)}
                >
                  <span className="picker-check" aria-hidden="true">
                    {!props.group && r.p.path === props.value ? "✓" : ""}
                  </span>
                  <span className="picker-name">{r.p.name}</span>
                </li>
              ),
            )}
          </ul>
        </div>
      )}
    </span>
  );
}
