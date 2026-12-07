-- Where a task runs (docs/plans/2026-12-07-task-placement.md). 'worktree': a new worktree
-- Mirante made (every task before this migration). 'in_place': the person's own checkout,
-- on its current branch, with its uncommitted changes; `repo_path` and `worktree_path` are
-- then both that checkout. Fixed at creation.
ALTER TABLE tasks ADD COLUMN placement TEXT NOT NULL DEFAULT 'worktree'
    CHECK (placement IN ('worktree', 'in_place'));
-- The branch a new worktree was based on, by name (diffs use it). NULL for older tasks and
-- in-place tasks: those fall back to the checkout's live current branch.
ALTER TABLE tasks ADD COLUMN base_ref TEXT;
-- In place: the checkout's HEAD when the task was created.
ALTER TABLE tasks ADD COLUMN start_head TEXT;
-- One open in-place task per checkout. It survives restarts; an archived task frees it.
CREATE UNIQUE INDEX tasks_in_place_lock ON tasks(worktree_path)
WHERE placement = 'in_place' AND lifecycle != 'archived';
CREATE TRIGGER tasks_placement_fixed BEFORE UPDATE OF placement ON tasks
WHEN OLD.placement IS NOT NEW.placement
BEGIN SELECT RAISE(ABORT, 'a task''s placement is fixed at creation'); END;
