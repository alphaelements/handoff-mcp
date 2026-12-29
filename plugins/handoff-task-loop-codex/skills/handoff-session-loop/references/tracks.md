# Two tracks in Codex, and merging waiting branches

The Manager follows this for a plan run with `track_mode: worktree`, and to merge tasks that
wait with the label `awaiting-merge`.

## Running the tracks

Codex makes no worktrees. With `track_mode: worktree`, work the two tracks one after the other in
the current working tree, the suggested track first: its `resume` and `batch`, then those of the
other track, at most five tasks in all. Name the parallel units (here: none, the tracks run in
order) and the branch the work is committed on in the session plan before anything starts. Close
their tasks `done` as usual and record `track="both"` when both ran, else the one that ran.

A run of the same plan in Claude Code may have used worktrees and left tasks in `review` with the
label `awaiting-merge`: merge those as below.

## Merging waiting branches

Merge before the next batch when `merge_recommended` is true, when `state` is `merge_needed`, and
when a track has nothing left to start while its tasks wait. The tasks are the `waiting` entries
with reason `merge`; their notes name the branch. Only the Manager merges, with no child agent
still working, and only with `handoff_worktree_merge`: never write `git merge`,
`git worktree remove` or `git reset` by hand.

1. The target is the `integration_branch` in the `settings` of the plan, else the current branch,
   and has to be checked out in the primary worktree.
2. `handoff_worktree_merge(branch="<branch>", into="<target>")` (CLI `handoff-mcp worktree merge
   --branch <branch> --into <target>`); `dry_run: true` shows the answer without merging. A merge
   into a default branch needs its own approval, which a `per_plan` approval does not cover it
   with: only after it pass `allow_default_branch: true`. Into another branch, ask when neither the
   approval of this run's plan nor a valid approval holds.
3. **Refused**: show the user the reason and the files. They are the user's: never move or delete
   them. On `conflict`, set the task `status: "todo"`, remove `awaiting-merge` and note the branch
   and the files: the next implementation takes that branch in and resolves them.
4. After the merges run the whole test suite. When it passes, for each merged task remove
   `awaiting-merge` (`labels` replaces the list: pass the others) and set it `done` when it meets
   the conditions of `done`. When it fails, leave the merge commit (the user decides about it), set
   the task `status: "todo"` with the failure in its notes, and tell the user. When the same failure
   happens twice in a row, stop and ask.
