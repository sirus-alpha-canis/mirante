import { memo } from "react";
import { useSelect } from "../env";
import { rowStep } from "../lib/feed";
import { elapsed } from "../lib/inbox";
import type { TaskView } from "../lib/protocol";
import { useNow } from "../lib/useNow";
import { columnOf } from "../store/select";
import type { FeedItem } from "../store/state";
import { AutoModeBadge, InPlaceBadge, StatusPill } from "./Badges";
import { DeleteTaskButton } from "./DeleteTask";
import { useT } from "../lib/i18n";

/** The newest line that says what the agent does (not a turn marker). */
function lastStep(feed: FeedItem[] | undefined): FeedItem | undefined {
  if (!feed) return undefined;
  for (let i = feed.length - 1; i >= 0; i--) if (feed[i].kind !== "turn" && feed[i].kind !== "system") return feed[i];
  return undefined;
}

/** When the running turn started (else undefined). */
function turnStart(feed: FeedItem[] | undefined): number | undefined {
  if (!feed) return undefined;
  for (let i = feed.length - 1; i >= 0; i--) {
    const f = feed[i];
    if (f.kind === "turn") return f.phase === "started" ? f.ts : undefined;
  }
  return undefined;
}

/** A working or idle task in one line: title · agent · elapsed · what it is doing, in plain
 * words (or, with no live session, why there is none). */
export const WorkingRow = memo(function WorkingRow({ t, onOpen }: { t: TaskView; onOpen(id: string): void }) {
  const step = useSelect((s) => lastStep(s.feed[t.id]));
  const since = useSelect((s) => turnStart(s.feed[t.id])) ?? t.updated_at;
  const col = useSelect((s) => columnOf(t, s.feed[t.id]));
  const now = useNow(30_000);
  const tt = useT();
  return (
    <article className="row" aria-label={tt("card.label", { agent: t.agent, branch: t.branch })} data-task={t.id}>
      <button className="link row-title" onClick={() => onOpen(t.id)}>
        {t.title}
      </button>
      <span className="muted small">
        @{t.agent} · {elapsed(now - since)} · {rowStep(t, step)}
      </span>
      <InPlaceBadge t={t} />
      <AutoModeBadge t={t} />
      <StatusPill column={col} />
      <DeleteTaskButton taskId={t.id} title={t.title} className="row-delete" />
    </article>
  );
});
