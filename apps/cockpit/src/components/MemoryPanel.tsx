import { useCallback, useEffect, useRef, useState } from "react";
import { shallow, useEnv, useLive, useSelect } from "../env";
import { feedText, type FeedMsg, same, type State } from "../store/state";
import { type Key, t as tStatic, useT } from "../lib/i18n";
import { useNow } from "../lib/useNow";
import { DaemonError } from "../lib/daemon";
import { HIBERNATE, isHibernated, mb, type Pressure, pressureText, size, type SystemMemory, systemMemory, taskMemory, WAKE } from "../lib/memguard";
import { Disclosure } from "./Disclosure";
import { type DaemonStatus, M, type TaskView, type ToolView } from "../lib/protocol";

/** Hibernate (end the process, keep the native session) or wake (resume it). One request at
 * a time; the state shown is the daemon's (the next event flips the button), never assumed.
 * Hibernate asks first (like Stop), and says so when the agent is mid-turn. */
export function HibernateButton({ t }: { t: TaskView }) {
  const { rpc } = useEnv();
  const live = useLive();
  const tt = useT();
  const [error, setError] = useState<string | null>(null);
  const inFlight = useRef(false);
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const asleep = isHibernated(t);
  if (!t.live && !asleep) return null;
  const run = async () => {
    if (inFlight.current) return;
    inFlight.current = true;
    setBusy(true);
    setError(null);
    try {
      await rpc(asleep ? WAKE : HIBERNATE, { task: t.id });
    } catch (e) {
      setError(
        e instanceof DaemonError && e.unsupported
          ? tt("mem.unavailableGuard")
          : e instanceof Error
            ? e.message
            : String(e),
      );
    } finally {
      inFlight.current = false;
      setBusy(false);
      setConfirm(false);
    }
  };
  const alert = error && (
    <span className="error" role="alert">
      {error}
    </span>
  );
  if (confirm && !asleep) {
    return (
      <>
        <span role="group" aria-label={tt("mem.confirmHibernate")}>
          <span className="small">
            {tt(t.status === "working" ? "mem.midTurn" : "mem.hibernateQuestion")}
          </span>{" "}
          <button className="btn btn-small btn-warn" disabled={busy} onClick={run}>
            {tt("mem.hibernateNow")}
          </button>
          <button className="btn btn-small" onClick={() => setConfirm(false)}>
            {tt("ui.cancel")}
          </button>
        </span>
        {alert}
      </>
    );
  }
  return (
    <>
      <button
        className="btn btn-small"
        disabled={busy || !live}
        onClick={asleep ? run : () => setConfirm(true)}
        title={tt(asleep ? "mem.wakeTitle" : "mem.hibernateTitle")}
      >
        {tt(asleep ? "mem.wake" : "mem.hibernate")}
      </button>
      {alert}
    </>
  );
}

/** How often the helper programs' memory is read again while the panel shows. */
export const TOOLS_POLL_MS = 15_000;

/** The helper programs Mirante runs for the person (serve-sim per streamed simulator), as
 * `device.tools` reports them: memory and viewers, and "Stop device stream" (the simulator
 * stays up). Report only: the guard never hibernates or stops one by itself. An older daemon
 * (no `device.tools`) shows nothing. */
function ToolList() {
  const { rpc } = useEnv();
  const tt = useT();
  const [tools, setTools] = useState<ToolView[]>([]);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);
  const load = useCallback(() => {
    rpc<ToolView[]>(M.deviceTools).then(
      (v) => alive.current && setTools(Array.isArray(v) ? v.filter((x) => x && x.kind === "tool") : []),
      () => alive.current && setTools([]),
    );
  }, [rpc]);
  useEffect(() => {
    alive.current = true;
    load();
    const timer = setInterval(load, TOOLS_POLL_MS);
    return () => {
      alive.current = false;
      clearInterval(timer);
    };
  }, [load]);
  if (tools.length === 0) return null;
  const stop = (udid: string) => {
    setError(null);
    rpc(M.deviceStop, { udid })
      .catch((e: unknown) => alive.current && setError(e instanceof Error ? e.message : String(e)))
      .finally(load);
  };
  return (
    <>
      <ul className="mem-list" aria-label={tt("mem.tools")}>
        {tools.map((x) => (
          <li key={`${x.name}:${x.udid}`}>
            <span className="mem-name" title={x.udid}>
              {x.name}
            </span>
            <span className="muted small">
              {x.bytes !== undefined ? mb(x.bytes) : "—"} · {tt("mem.toolViewers", { n: x.streams })}
            </span>
            <button className="btn btn-small" onClick={() => stop(x.udid)}>
              {tt("mem.stopTool")}
            </button>
          </li>
        ))}
      </ul>
      {error && (
        <span className="error" role="alert">
          {error}
        </span>
      )}
    </>
  );
}

/** The sessions using the most memory (and the hibernated ones), heaviest first, at most 5. */
function selectHeavy(s: State): TaskView[] {
  return Object.values(s.tasks)
    .filter((t) => taskMemory(t) || isHibernated(t))
    .sort((a, b) => (taskMemory(b)?.bytes ?? 0) - (taskMemory(a)?.bytes ?? 0))
    .slice(0, 5);
}

/** A notice stays on the panel's one line this long; older ones are only in its history. */
export const NOTICE_FRESH_MS = 10 * 60_000;

interface Notice {
  seq: number;
  ts: number;
  kind: string;
  text: string;
  msg?: FeedMsg;
  branch: string | null;
}

/** The memory-guard notices kept (the last 20), newest first, with their task's branch. */
function selectNotices(s: State): Notice[] {
  return s.memory
    .slice()
    .reverse()
    .map((n) => ({ seq: n.seq, ts: n.ts, kind: n.kind, text: n.text, msg: n.msg, branch: n.task_id ? (s.tasks[n.task_id]?.branch ?? null) : null }));
}

/** The one notice worth a line now: the newest of the last [`NOTICE_FRESH_MS`], skipping a
 * hibernate suggestion once pressure is back to normal (or unknown). */
export function latestNotice<N extends { ts: number; kind: string }>(newestFirst: N[], now: number, elevated: boolean): N | null {
  return newestFirst.find((n) => now - n.ts <= NOTICE_FRESH_MS && (n.kind !== "memory.offer_hibernate" || elevated)) ?? null;
}

const noticeLine = (n: Notice) => `${n.branch ? `${n.branch}: ` : ""}${feedText(n)}`;

const LEVEL_DOT: Record<Pressure, string> = { normal: "dot-ready", elevated: "dot-needs", critical: "dot-danger", unknown: "dot-unknown" };

/** The folded panel's one line: a dot coloured by the pressure level and "normal · 7.0 GB
 * free" (what the OS calls available, else the strict free pages of an older daemon).
 * `short` is what fits the 240px rail beside the title (the dot carries the level). */
export function memorySummary(status: DaemonStatus | null, sys: SystemMemory | null): { dot: string; text: string; short: string } {
  if (!status) return { dot: "dot-unknown", text: tStatic("mem.sumUnknown"), short: tStatic("mem.sumUnknown") };
  if (!sys) return { dot: "dot-unknown", text: tStatic("mem.sumNotAvailable"), short: tStatic("mem.sumNotAvailable") };
  const free = size(sys.available ?? sys.free);
  return {
    dot: LEVEL_DOT[sys.level],
    text: tStatic("mem.summary", { level: tStatic(`mem.level.${sys.level}` as Key), size: free }),
    short: free,
  };
}

/** The daemon's memory guard: machine pressure, the heaviest sessions, the latest notices. */
export function MemoryPanel({ status, onOpen }: { status: DaemonStatus | null; onOpen?(taskId: string): void }) {
  const tt = useT();
  const t = tt;
  const heavy = useSelect(selectHeavy, shallow);
  const notices = useSelect(selectNotices, same);
  const sys = systemMemory(status);
  const now = useNow(30_000);
  const latest = latestNotice(notices, now, sys?.level === "elevated" || sys?.level === "critical");
  const sum = memorySummary(status, sys);
  return (
    <Disclosure
      id="memory"
      className="memory"
      title={t("mem.heading")}
      label={t("mem.guard")}
      summaryTitle={sum.text}
      summary={
        <>
          <span className={`dot ${sum.dot}`} aria-hidden="true" /> <span className="summary-short" aria-hidden="true">{sum.short}</span>
          <span className="sr-only">{sum.text}</span>
        </>
      }
    >
      {!status ? (
        <p className="muted small">{t("mem.unknown")}</p>
      ) : !sys ? (
        <p className="muted small">{t("mem.notAvailable")}</p>
      ) : (
        <>
          <p className={`small level-${sys.level}`}>{pressureText(sys).main}</p>
          <p className="small muted" title={t("mem.availableTitle")}>
            {pressureText(sys).secondary}
          </p>
        </>
      )}
      {heavy.length > 0 && (
        <ul className="mem-list" aria-label={t("mem.byMemory")}>
          {heavy.map((t) => {
            const m = taskMemory(t);
            return (
              <li key={t.id} className={m ? `mem-${m.state}` : ""}>
                {onOpen ? (
                  <button className="mem-name link" title={tt("mem.open", { title: t.title })} onClick={() => onOpen(t.id)}>
                    {t.branch}
                  </button>
                ) : (
                  <span className="mem-name">{t.branch}</span>
                )}
                <span className="muted small">{m ? `${mb(m.bytes)} / ${mb(m.budget)}` : tt("mem.hibernated")}</span>
                <HibernateButton t={t} />
              </li>
            );
          })}
        </ul>
      )}
      {status && <ToolList />}
      {latest && <p className="small muted mem-latest">{noticeLine(latest)}</p>}
      {notices.length > 0 && (
        <details className="mem-history">
          <summary className="small muted">{t("mem.history", { n: notices.length })}</summary>
          <ul className="mem-notices" aria-label={t("mem.notices")}>
            {notices.map((n) => (
              <li key={n.seq} className="small muted">
                {noticeLine(n)}
              </li>
            ))}
          </ul>
        </details>
      )}
    </Disclosure>
  );
}
