// Deleting a task: one confirm dialog, asked for from the task's Detail header, its row in
// the task list, its Home card or row, and the command bar. The daemon's `task.archive`
// does the work (the session stopped first, the worktree removed, the branch kept); a
// worktree with uncommitted work is refused, and only then "Delete anyway" discards it. A task
// that works in place never offers it: its folder, branch and changes are the person's.
import { createContext, type ReactNode, useCallback, useContext, useEffect, useId, useMemo, useRef, useState } from "react";
import { shallow, useEnv, useLive, useSelect } from "../env";
import { deleteTask, refusedForUncommitted } from "../lib/archive";
import { tn, useT } from "../lib/i18n";
import type { State } from "../store/state";

/** Asks to delete a task (opens the confirm dialog). */
export type AskDelete = (taskId: string) => void;

const DeleteContext = createContext<AskDelete | null>(null);

/** The way to ask for a task's deletion, inside a [`DeleteScope`] (null outside one). */
export function useDeleteTask(): AskDelete | null {
  return useContext(DeleteContext);
}

/**
 * Where a task's deletion can be asked for: it holds the dialog. Inside another scope it is
 * that one (the app's, which leaves a deleted task's Detail for Home); on its own (a view
 * rendered alone) it holds its own dialog. `onDeleted` is told each task deleted.
 */
export function DeleteScope({ children, onDeleted }: { children: ReactNode; onDeleted?(taskId: string): void }) {
  const outer = useContext(DeleteContext);
  const [asking, setAsking] = useState<string | null>(null);
  const ask = useCallback<AskDelete>((id) => setAsking(id), []);
  if (outer) return <>{children}</>;
  return (
    <DeleteContext.Provider value={ask}>
      {children}
      {asking && (
        <DeleteTaskDialog
          key={asking}
          taskId={asking}
          onClose={() => setAsking(null)}
          onDeleted={(id) => {
            setAsking(null);
            onDeleted?.(id);
          }}
        />
      )}
    </DeleteContext.Provider>
  );
}

/** A task's × (rail row, Home card or row): asks to delete it. Nothing outside a scope. */
export function DeleteTaskButton({ taskId, title, className = "" }: { taskId: string; title: string; className?: string }) {
  const ask = useDeleteTask();
  const t = useT();
  if (!ask) return null;
  const label = t("delete.actionFor", { title });
  return (
    <button type="button" className={`btn btn-small btn-ghost task-delete ${className}`} aria-label={label} title={label} onClick={() => ask(taskId)}>
      <span aria-hidden="true">×</span>
    </button>
  );
}

/** The confirm dialog: what deleting does, then Delete (or, refused for uncommitted work,
 * Delete anyway). Cancel deletes nothing. */
export function DeleteTaskDialog({ taskId, onClose, onDeleted }: { taskId: string; onClose(): void; onDeleted(taskId: string): void }) {
  const env = useEnv();
  const live = useLive();
  const t = useT();
  const id = useId();
  const task = useSelect((s) => s.tasks[taskId]);
  const children = useSelect(
    useCallback((s: State) => Object.values(s.tasks).filter((x) => x.parent_id === taskId && x.lifecycle !== "archived"), [taskId]),
    shallow,
  );
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The daemon's refusal for uncommitted work (what it lists), once it came.
  const [dirty, setDirty] = useState<string | null>(null);
  const inFlight = useRef(false);
  // The keyboard starts on Cancel (an effect: after the command bar, closing, gave focus
  // back), and goes back where it was when the dialog closes.
  const cancel = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const before = document.activeElement;
    cancel.current?.focus();
    return () => {
      if (before instanceof HTMLElement && before.isConnected && before !== document.body) before.focus();
    };
  }, []);
  const anyLive = useMemo(() => !!task?.live || children.some((c) => c.live), [task, children]);
  if (!task || task.lifecycle === "archived") return null;
  const neverStarted = task.lifecycle === "created" && !task.live;
  const inPlace = task.placement === "in_place";
  const run = async (force: boolean) => {
    if (inFlight.current || !live) return;
    inFlight.current = true;
    setBusy(true);
    setError(null);
    try {
      await deleteTask(env, task, children, force && !inPlace);
      onDeleted(task.id);
    } catch (e) {
      if (refusedForUncommitted(e) && !inPlace) setDirty(e instanceof Error ? e.message : String(e));
      else setError(e instanceof Error ? e.message : String(e));
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  };
  return (
    <div className="overlay" onMouseDown={() => !busy && onClose()}>
      <div
        className="palette thread-dialog delete-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        aria-describedby={`${id}-what`}
        onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.stopPropagation();
            if (!busy) onClose();
          }
        }}
      >
        <h2 id={`${id}-title`}>{t("delete.title")}</h2>
        <p id={`${id}-what`} className="small">
          {inPlace
            ? t("delete.whatInPlace", { title: task.title })
            : neverStarted && children.length === 0
              ? t("delete.whatNever", { title: task.title })
              : t("delete.what", { title: task.title, branch: task.branch })}
          {anyLive && ` ${t("delete.live")}`}
        </p>
        {children.length > 0 && (
          <>
            <p className="small">{tn(children.length, "delete.childrenOne", "delete.childrenMany")}</p>
            <ul aria-label={t("delete.childrenList")} className="delete-children small">
              {children.map((c) => (
                <li key={c.id}>
                  {`${t(c.child_kind === "spawn" ? "detail.childSpawn" : "detail.childThread")}: ${c.title} (${c.branch})${c.live ? ` · ${t("detail.childLive")}` : ""}`}
                </li>
              ))}
            </ul>
          </>
        )}
        {dirty && (
          <div className="delete-dirty" role="alert">
            <p className="warn small">{t("delete.uncommitted")}</p>
            <pre className="small muted">{dirty}</pre>
          </div>
        )}
        {error && (
          <p className="error small" role="alert">
            {error}
          </p>
        )}
        <div className="thread-dialog-actions">
          <button type="button" ref={cancel} className="btn btn-small btn-ghost" disabled={busy} onClick={onClose}>
            {t("ui.cancel")}
          </button>
          <button type="button" className="btn btn-small btn-danger" disabled={busy || !live} onClick={() => void run(!!dirty)}>
            {busy ? t("delete.deleting") : dirty ? t("delete.anyway") : children.length > 0 ? t("delete.confirmAll", { n: children.length + 1 }) : t("delete.confirm")}
          </button>
        </div>
      </div>
    </div>
  );
}
