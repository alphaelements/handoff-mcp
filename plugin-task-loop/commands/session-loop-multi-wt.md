---
description: "Multi-WT extension for session-loop — read this when config.toml [worktree.session_loop] auto_assign = true, or when a plan uses track_mode worktree or holds tasks that wait for a merge"
---

# Multi-WT Session Loop Extension

This file contains the multi-worktree steps referenced by `session-loop.md`.
**Read this only when `auto_assign = true` in `config.toml`.** When `auto_assign`
is `false` (default) or absent, these steps do not apply.

A plan run with `track_mode: worktree`, or with tasks that wait for a merge, also reads this file,
whatever `auto_assign` says: see **Tracks** at the end. Without such a plan, that section does not
apply and the steps below work as written.

These steps interleave with the main session-loop procedure:
- **Steps 1b–1d** run between Step 1 (fetch tasks) and Step 2 (plan implementation)
- **Step 5-wt** replaces the conventional Step 5 (launch Workflow)
- **Step 6 multi-WT** replaces the conventional Step 6 (process results)
- **Steps 9–10** run after Step 8 (next session), before session close

Steps 0b (Preflight) and 0c (Smoke check) of `session-loop.md` come before Step 1, so
they run once, in the primary worktree, ahead of every step in this file. When either of
them stops the session, none of the steps in this file runs: no WT assignment plan is
presented, no worktree is created and no subagent is dispatched. The per-WT subagents
run Steps 2-7 only and do not repeat them.

## Step 1b. Functional grouping + WT assignment plan

**Gate check:**

```
handoff_get_config
```

Read `worktree.session_loop.auto_assign`. If it is absent or `false`, skip
Steps 1b/1c/1d and continue at Step 2 with the tasks fetched in Step 1 (the
`ids`-selected tasks, with the subtasks of each named parent, when the user named task
ids, otherwise the todo tasks).
Only proceed with the rest of this step when it is explicitly `true`.

**Grouping logic** (applied to the tasks fetched in Step 1 — fetched by `ids` when the
user named task ids as `handoff_list_tasks(ids=[...], include_descendants=true)`, never
by listing every todo task in that case; a named parent stands for its unfinished
subtasks):

1. **Dependency chains**: tasks connected by `dependencies` belong to the same
   group — a WT boundary must never split a dependency edge.
2. **File scope overlap**: fetch each task's `scope_paths` via `handoff_get_task`.
   Tasks whose `scope_paths` overlap (same file/dir, or a prefix relationship)
   belong to the same group. When `scope_paths` is empty for a task, estimate
   its file footprint from `notes`/`title` instead of leaving it ungrouped.
3. **Functional proximity**: tasks that clearly belong to the same feature or
   subsystem (e.g. all "auth", all "api") are grouped together even without a
   direct dependency or scope overlap — this is a manager (LLM) judgment call,
   not a mechanical rule.
4. **Single-group fallback**: if grouping produces a single group, or the total
   task count is `<= MAX_TASKS_PER_SESSION`, **do not use WTs** — fall back to
   the conventional single-session flow (Step 2 onward) exactly as if
   `auto_assign` were `false`. Multi-WT execution only makes sense when there
   are genuinely independent, parallelizable groups.

**Present the plan to the user** in this format before doing anything else:

```
### WT assignment plan

| Group         | Tasks         | WT  | Branch     |
|----------------|--------------|-----|------------|
| feature-auth   | t50, t51, t52 | wt2 | feat/auth  |
| feature-api    | t56, t57      | wt3 | feat/api   |

Merge strategy: merge-commit (from config.toml)

Approve?
```

- **Group**: a short slug describing the functional area (used to derive the
  branch name).
- **Tasks**: the task IDs assigned to that group, in the same ID format used
  elsewhere in this document (comma-separated, bundled IDs allowed).
- **WT**: the worktree label the group will run in (`wt2`, `wt3`, ... — the
  primary worktree running this manager is never reassigned).
- **Branch**: the branch that WT will be created on or reused from
  (`feat/<group-name>` by convention).
- **Merge strategy**: read from `config.toml`
  `[worktree.session_loop].merge_strategy`; default to `merge-commit` when
  unset.

## Step 1c. User approval

Wait for explicit user approval of the plan presented in Step 1b.

- **Approved** → continue to Step 1d.
- **Rejected or modified** → return to Step 1b, incorporate the user's
  feedback (different grouping, different WT count, different merge
  strategy), and re-present the plan. Do not proceed past this point without
  an explicit approval.

## Step 1d. WT creation/verification + branch setup

This step prepares the worktrees approved in Step 1c so that Steps 2-7 can run
inside each of them (spec: wiki/200-multi-wt-session-loop-integration.md §3.3).
Run 1d-1 through 1d-3 once, here, before handing off to the per-WT subagents.
Run 1d-4 later, per WT, once that WT's own Steps 2-7 have finished.

### 1d-1. Detect existing worktrees

```bash
git worktree list
```

Parse the output (`<path> <commit> [<branch>]`) to see which worktrees already
exist and which branch each one is on. A worktree already checked out on the
branch name from the Step 1b/1c plan is a reuse candidate; note its path for
1d-2.

### 1d-2. Create or reuse each group's worktree

For every group row in the approved plan, in order:

1. **Reuse check**: if `git worktree list` (1d-1) already shows a worktree on
   that group's branch, reuse it:
   ```bash
   git -C <existing-wt-path> checkout <branch-name>
   ```
   (a no-op if it's already checked out; makes sure a stale checkout doesn't
   silently run the wrong branch).
2. **Create if absent**:
<!-- git-step: add-worktree -->
```bash
set -eu
# WORKTREE: ../<project>-wt<N>. BRANCH: the group's branch. Run in the primary worktree.
# A branch left from an earlier run is attached as it is: `-b` would fail on it.
if git show-ref --verify --quiet "refs/heads/$BRANCH"; then
  git worktree add "$WORKTREE" "$BRANCH"
else
  git worktree add "$WORKTREE" -b "$BRANCH"
fi
```
   - `<project>` is the current repo's directory name.
   - `<N>` is the next free worktree number: take the highest `wtN` suffix
     seen in the `git worktree list` output (1d-1) and increment it (start at
     `wt2` — `wt1`/no-suffix is the primary worktree running this manager,
     which is never reassigned).
   - `<branch-name>` is exactly the branch from the approved plan (e.g.
     `feat/auth`).
3. **Concurrency limit**: before creating a *new* worktree, count how many
   worktrees this plan would have active at once (existing + newly created so
   far). If that count would exceed `[worktree.session_loop].max_concurrent_wts`
   from `config.toml` (default `4`, see `handoff_get_config`), stop and report
   an error to the user instead of creating it — do not silently cap the plan
   or drop a group. Let the user reduce the group count, raise the config
   limit, or split the work across sequential batches.

1d-2 produces a path + branch per group, ready for 1d-3.

### 1d-3. Prepare each WT's session

For each worktree from 1d-2 (this repeats once per WT — either done directly
if you enter the WT yourself, or as the first thing the per-WT subagent does
after `EnterWorktree`):

1. `handoff_load_context` — registers this agent against the shared `.handoff/`
   (worktrees share storage per Phase 1; this call is what makes the agent
   visible in `handoff_list_agents` / `handoff_overview`). The lineage is decided
   automatically: use `previous_session.inferred: true` as is; only when the
   response says `ambiguous: true`, match each `other_heads[].summary` against
   this WT's tasks and call `handoff_load_context(continue_from="<id>")` (ask the
   user if you cannot decide). A WT's own session continues its parent session
   and is not a lineage head.
2. `handoff_save_context(session_status="active")` — opens this WT's own
   session. Its `scope` is auto-detected as `"worktree"` (Phase 2 / t250.1),
   and `parent_session_id` is auto-set to the primary worktree's active
   session — no extra argument needed for either. Note the returned
   `Session ID`: the claims below belong to this session and end with it.
3. For every task assigned to this WT's group in the approved plan, call
   `handoff_claim_task(task_id, session_id)` with that id.
   - **Claim failure** (task already held by another agent with a
     non-expired lease) — do not silently skip the task or reassign it
     yourself. Report it to the user: which task, which group, and that the
     WT assignment plan may need to be revisited (another session may already
     be working it, or a stale claim needs `handoff_reclaim_task`).

Once 1d-3 completes for a WT, that WT is ready to run Steps 2-7 as its own
independent session-loop pass.

### 1d-4. Post-completion cleanup (extends Step 7)

This sub-step runs **per WT, after that WT's own Steps 2-7 have converged** —
i.e. after its session-loop pass reaches its own Step 7 (session close) and
before the manager's overall Step 8 (next session) for the *primary* session.
Do not run 1d-4 before a WT's tasks are actually done.

1. Nothing to release for a task that left `in_progress`: its claim ended
   with the status change (`handoff_release_task` would answer "not locked").
   A task that is still `in_progress` keeps its status; step 2 ends its claim.
2. `handoff_save_context(session_status="closed")` — closes that WT's own
   session, same as the primary session's Step 7, and ends the claims it
   still holds.
3. **WT cleanup** — read `[worktree.session_loop].auto_cleanup` from
   `config.toml`:
   - `true`: run the removal step below without asking
     (the branch itself is left in place for the later merge step —
     only the worktree checkout is removed).
   - `false` (default): do **not** remove anything automatically. Ask the
     user for confirmation before running the removal step, since the
     worktree may still be needed for manual inspection or the pending merge.

   Every removal of a worktree, here and in Step 10 and T6, is this step:

<!-- git-step: remove-worktree -->
```bash
set -eu
# WORKTREE: the worktree to remove. Run in the primary worktree.
# `git worktree remove` deletes ignored files without a word, so this looks first. Build output
# may go: a directory with one of the names below that is ignored itself. Anything else keeps the
# worktree, also a directory that git lists as ignored only because every file in it is.
listing=$(git -C "$WORKTREE" -c core.quotePath=false status --porcelain --ignored --untracked-files=normal)
keep=$(printf '%s\n' "$listing" | while IFS= read -r line; do
  case $line in
    ('') continue ;;
    ('?? .handoff' | '!! .handoff') if [ -L "$WORKTREE/.handoff" ]; then continue; fi ;;
    ('!! '*/)
      # Not `path`: zsh ties that name to PATH.
      entry=${line#'!! '}; name=${entry%/}; name=${name##*/}
      case $name in
        (node_modules | target | dist | build | .next | .venv | __pycache__ | .pytest_cache | .mypy_cache | .ruff_cache)
          if git -C "$WORKTREE" check-ignore --quiet -- "$entry"; then continue; fi ;;
      esac ;;
  esac
  printf '%s\n' "$line"
done)
# `skip-worktree` and `assume-unchanged` hide a change from `git status` and from git's own checks,
# so the marked files are compared again in a copy of the index without the marks.
hidden_changes() ( # $1: a worktree. $2: list only what taking this commit or tree would write
  scratch=$(mktemp -d) || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  git -C "$1" ls-files -v -z >"$scratch/listed" || exit 1
  xargs -0 sh -c '
  for entry do
    case $entry in ([[:lower:]]" "* | "S "*) printf "%s\0" "${entry#??}" ;; esac
  done' sh <"$scratch/listed" >"$scratch/marked" || exit 1
  [ -s "$scratch/marked" ] || exit 0
  directory=$(git -C "$1" rev-parse --absolute-git-dir) || exit 1
  cp -p -- "$directory/index" "$scratch/index" || exit 1
  worktree=$1
  unmarked() {
    GIT_INDEX_FILE="$scratch/index" git -C "$worktree" -c core.fsmonitor=false -c core.quotePath=false "$@"
  }
  unmarked update-index --no-assume-unchanged -z --stdin <"$scratch/marked" || exit 1
  unmarked update-index --no-skip-worktree -z --stdin <"$scratch/marked" || exit 1
  # A marked file that is not there, as in a sparse checkout, has nothing to lose.
  unmarked diff --name-only -z --no-renames --diff-filter=d >"$scratch/changed" || exit 1
  xargs -0 sh -c '
  worktree=$1 taken=$2; shift 2
  for file do
    if [ -n "$taken" ] &&
       git -C "$worktree" --literal-pathspecs diff --quiet --no-renames HEAD "$taken" -- "$file"; then continue; fi
    printf "%s\n" "$file"
  done' sh "$1" "${2-}" <"$scratch/changed"
)
changed=$(hidden_changes "$WORKTREE")
if [ -n "$changed" ]; then
  keep=$(printf '%s\nchanged behind skip-worktree or assume-unchanged:\n%s' "$keep" "$changed")
fi
if [ -n "$keep" ]; then
  printf 'KEEP: %s was not removed, these files would be lost:\n%s\n' "$WORKTREE" "$keep"; exit 16
fi
# The link only: the shared state it points to stays. It comes back when git refuses to remove.
link=
if [ -L "$WORKTREE/.handoff" ]; then link=$(readlink "$WORKTREE/.handoff"); rm -- "$WORKTREE/.handoff"; fi
code=0
git worktree remove "$WORKTREE" || code=$?
if [ "$code" != 0 ]; then
  if [ -n "$link" ] && [ -d "$WORKTREE" ]; then ln -s "$link" "$WORKTREE/.handoff"; fi
  exit "$code"
fi
```

Build output is a directory named `node_modules`, `target`, `dist`, `build`, `.next`, `.venv`,
`__pycache__`, `.pytest_cache`, `.mypy_cache` or `.ruff_cache` that the ignore rules, or its own
`.gitignore`, ignore **as a whole**. Everything else counts as the user's: other ignored files
(`.env`, logs, local settings), also inside a directory with one of these names that is not ignored
itself, untracked files and changes, also a change that `skip-worktree` or `assume-unchanged` hides
from `git status`.
On exit 16 the worktree was kept: show the listed files to the user and leave them where they
are. Remove it only after the user has moved them away or says that they may be deleted,
`auto_cleanup` included, and never add `--force` on your own.

   Never remove a worktree that holds uncommitted changes (the step keeps it): a WT whose run
   returned design decisions (5-wt-1) is cleaned up only after the manager has committed it in
   Step 6.

## Step 5-wt. Per-WT Workflow dispatch

When Step 1b produced more than one group (approved in Step 1c), replace the
conventional Step 5 with this dispatch.

### 5-wt-1. Launch one subagent per WT group

For each row of the WT assignment plan approved in Step 1c, launch an `Agent`
tool call. **Launch all of them in the same message** — one Agent call per
group, issued together — so they run concurrently, not one after another.

Each subagent's prompt must give it everything it needs to run session-loop.md
Steps 2-7 by itself, inside its own WT, without re-reading this file:

- **Enter the worktree first**, before anything else:
  `EnterWorktree({ branch: "<group's branch>", path: "<group's WT path>" })`
  (both values come from the approved Step 1c plan / Step 1d WT setup).
- **Task scope**: the task IDs assigned to this group only (from the Step 1b
  plan), plus their `done_criteria` and any `instructions` already gathered
  in Step 2 for this group's tasks — do not make the subagent re-derive them.
- **Pipeline profile**: the profile chosen in Step 2b for this group's tasks
  (`express` / `standard` / `full`) — a subagent does not re-run 2b, it is
  told the answer.
- **Design decisions**: the `decision_mode` that the primary manager resolved in Step 2 (item 6)
  for this group's tasks, and its source. The subagent passes it in the Workflow `args`; without
  it the workflow runs as `board`, whatever the user chose. Decisions found while planning are
  settled by the primary manager before dispatch (filed under `board`, asked under `ask`), so the
  tasks' `instructions` carry their `R-nnn` and chosen option, and the text of the plan's `stop`
  section.
- **The subagent files nothing and asks nothing**: it never calls `handoff_review_add`, and it
  cannot ask the user. It skips "Design decisions of the reports" in its Step 6 and hands the
  workflow's `design_decisions` back to the manager (under `express`, or when the workflow
  returned none, it reads the `### Design decisions` sections of `dev_reports`). A task with a
  part that waits for the user stays `in_progress`. When there is any decision, the subagent
  does not commit: the manager commits after filing, so that the message can name the `R-nnn`.
- **Procedure summary**: an abridged version of Steps 2-7 (plan → mark
  in_progress → `Workflow(name: "handoff-task-loop:session-execute", args: {...})`
  → process results, check off done_criteria, file discovered issues →
  commit inside the WT branch, unless there are design decisions → close its own session
  record) — a summary of the steps, not a verbatim copy of this document.
- **Report contract**: what to hand back to the manager on completion (see
  5-wt-3).

```javascript
// Illustrative shape — fill in per the approved Step 1c plan.
// Launch one such Agent call per WT group, all in the same message.
Agent({
  name: 'wt2-session',
  description: 'WT2 session for feature-auth',
  prompt: `
    You are a session manager running inside a worktree.

    1. Enter the worktree:
       EnterWorktree({ branch: "feat/auth", path: "../project-wt2" })

    2. Execute session-loop.md Steps 2-7 for tasks: t50, t51, t52
       - Use profile: standard
       - decision_mode: ask (source: the argument of this run). Pass it in the Workflow args
       - Use Workflow(name: "handoff-task-loop:session-execute", args: {...})
       - Do not call handoff_review_add and do not ask the user: return design_decisions.
         A task with a part that waits for the user stays in_progress
       - Follow the same procedure as the primary session-loop (task planning,
         in_progress marking, workflow launch, done_criteria check-off,
         discovered-issue filing, commit) — this WT's session-execute run is
         unmodified by multi-WT mode.

    3. After completion, commit changes on this WT's branch (per Step 6/7 of
       session-loop.md). When there is any design decision, do not commit: leave
       the changes in the worktree and report its path. Do not merge or push — merging across WTs is the
       manager's Step 9, run after every group reports back.

    4. Report back: session-execute result (passed/failed, dev_reports,
       pending_followups, design_decisions, decision_mode, warnings), the commit
       hash or the uncommitted files, and any discovered issues.
  `,
});
```

### 5-wt-2. Monitor progress while subagents run

While the subagents are executing, the manager may poll `handoff_overview`
periodically to check:

- Each WT's session state (`active` / `closed`).
- Each task's claim state and progress within its WT.
- Which agents are currently active in which WT.

This is observational only — the manager does not act on it mid-flight
except to answer the user if asked for status. It does not block or
serialize the subagents.

### 5-wt-3. Collect results

Wait for all subagents to complete (or fail) before moving to Step 6. From
each subagent's report, collect:

- The `session-execute` result for that WT (`passed`, `dev_reports`,
  `pending_followups`, `design_decisions`, `decision_mode`, `warnings`, discovered
  issues — same shape as the conventional Step 5 return value, since the subagent ran
  the identical Workflow).
- The commit hash(es) the subagent produced on its WT branch, or, for a WT it left
  uncommitted, the WT path and the changed files.
- Any issues the subagent discovered outside its assigned task scope.

### 5-wt-4. Fault isolation

One WT's failure must not block or corrupt the others:

- Each subagent runs independently — there is no shared mutable state between
  them beyond `.handoff/` itself, which already serializes concurrent writes.
- If one subagent crashes or its session fails, the others keep running to
  completion; do not cancel sibling subagents because one failed.
- A crashed subagent never closes its session: its tasks keep their claim until
  the lease expires, and then go back to `todo`.
- A WT that failed but closed its session gave up its claims, and the tasks it
  had not finished stay `in_progress`. No later session picks those up on its
  own, so name them in the report and ask the user whether to continue them or
  set them back to `todo`.
- The manager aggregates every WT's outcome (including failures) into a
  single report to the user in Step 6 — a failure in one group is reported
  alongside the successes of the others, not hidden by them.

## Step 6 multi-WT. Results processing

> The per-WT subagents already ran their own Step 6 (checked off `done_criteria`,
> marked their tasks `done`, filed discovered issues, committed) inside their own
> worktrees. The manager's job here is to aggregate, not repeat. Design decisions are
> the exception: only the manager files them, and it commits the WTs that have any.

For each subagent's result collected in 5-wt-3:

1. **Check off done_criteria for real, don't just trust the subagent's claim.**
   The subagent already called `handoff_check_criterion` inside its own WT
   (since `.handoff/` is shared storage across worktrees per Phase 1), so
   this is a **verification pass**: confirm via `handoff_get_task` that the
   criteria the subagent reported as `met: true` are actually checked.
2. **File discovered issues** the subagent reported, exactly as the ordinary
   "On success" step 3 procedure — duplicate-check via `handoff_list_tasks`,
   then `handoff_update_task` (omit `id`) with the same title/labels/notes
   convention.
3. **Settle the design decisions** of every WT, as "Design decisions of the reports" of
   `session-loop.md` and sections 3 to 5 of `Skill(handoff-task-loop:design-decisions)` say:
   - File each on the Review Board once (two WTs can report the same one; under `ask` only the
     stop-list ones) and write its `R-nnn` into the task notes. Read the `design_decisions:`
     entries of `warnings` first.
   - Under `ask`, ask the user the others now. With an answer, write it into the task's instructions
     and run that group again in the same worktree (its session was closed: 1d-3, then 5-wt-1);
     without one, set the task `blocked` with the question in its notes.
   - A stop-list operation that waits: set the task `blocked` with `waiting for R-nnn`.
4. **Commit what the subagents left uncommitted**, before Step 9 merges the branches: stage the
   reported files with `git -C <wt-path> add`, then `git -C <wt-path> commit`, with each `R-nnn`
   in the commit message (one commit per decision where the files allow it). Do not commit what
   is on the stop list and was carried out. **Do not re-commit** what a subagent committed.
5. **Aggregate a single report to the user**, per WT group: pass/fail,
   commit hash, discovered-issue count. Call out any failed or crashed group
   explicitly.
6. Proceed to Step 7 to close the **primary** session.

## Step 9. Merge orchestration

This step runs **only** after every WT group has reported back (5-wt-3) and
the multi-WT results processing (Step 6) is complete. When `auto_assign = false`
or grouping collapsed to a single group, skip Steps 9/10 entirely.

Do not run Step 9 while any WT subagent is still active, and do not merge a
group whose tasks did not converge without telling the user first.

### 9-1. Generate the merge plan

1. **Merge order** — from the dependency graph:
   - Groups with no dependency on another group merge first
   - Dependent groups merge after their dependencies
   - Break ties alphabetically (stable, deterministic)
2. **Merge strategy** — read `[worktree.session_loop].merge_strategy` from
   `config.toml`; default `merge-commit`. User may override per branch in 9-2.
3. **Conflict risk** — `git diff --name-only main...<branch>` per branch;
   compare file sets pairwise. Mark overlapping files with `warn:`.

**Present the plan to the user:**

```
### Merge plan

| Order | Branch     | Group         | Strategy     | Conflict risk                    |
|-------|------------|---------------|--------------|-----------------------------------|
| 1     | feat/auth  | feature-auth  | merge-commit | none                              |
| 2     | feat/api   | feature-api   | merge-commit | warn: src/main.rs (also in feat/auth) |

Change the strategy for any branch? (default: merge-commit)
Approve?
```

### 9-2. User approval

Wait for explicit approval. The user may change strategy per branch, reorder,
or drop branches. Rejected → do not merge, report in session close.

### 9-3. Sequential merge execution

Merge branches **one at a time, in approved order** — never in parallel. Run each block below as one
shell call, with its variables set in the same call. First bring `main` up to date, then merge each
branch with its approved strategy: `merge-into-main`, or the rebase-merge block after it.

Both look first at what git is about to write, because git overwrites ignored files without a word.
`merge-into-main` also looks behind `skip-worktree` and `assume-unchanged`: a real merge that refuses
to overwrite an `assume-unchanged` change has already put the committed content back.

<!-- git-step: update-main -->
```bash
set -eu
# Run in the primary worktree, once before the merges.
cd "$(git rev-parse --show-toplevel)"
git switch --no-overwrite-ignore main
# Without a remote there is nothing to take.
git config --get remote.origin.url >/dev/null || exit 0
git fetch --quiet origin main
# A clean tree can still hold ignored files, which git overwrites or deletes without a word.
in_the_way() { # $@: the two sides of the diff that says what is about to be written
  git diff --name-only "$@" >/dev/null || return 1 # a diff that fails does not mean "nothing"
  git diff -z --no-renames --name-only --diff-filter=AMT "$@" | xargs -0 sh -c '
  for file do
    # A directory that turns into a file takes what git does not track in it along.
    if [ -d "$file" ] && [ ! -L "$file" ]; then git --literal-pathspecs ls-files --others -- "$file"; fi
    path=$file
    while [ "$path" != . ]; do
      if [ -L "$path" ] || { [ -e "$path" ] && [ ! -d "$path" ]; }; then
        git --literal-pathspecs ls-files --error-unmatch -- "$path" >/dev/null 2>&1 || printf "%s\n" "$path"
      fi
      path=$(dirname -- "$path")
    done
  done' sh
}
# The paths git will write are those of the merge result, renamed directories included, so it
# is computed first (git 2.38 or later). A conflict ends with 1 and names a tree as well.
code=0
result=$(git merge-tree --write-tree HEAD FETCH_HEAD) || code=$?
tree=$(printf '%s\n' "$result" | sed -n 1p)
if [ "$code" -gt 1 ] || ! git cat-file -e "$tree^{tree}" 2>/dev/null; then
  echo "STOP: the result of updating main cannot be computed beforehand (git 2.38 or later is needed); nothing was changed"; exit 15
fi
hidden=$(in_the_way HEAD "$tree")
if [ -n "$hidden" ]; then
  printf 'STOP: updating main would overwrite ignored files:\n%s\n' "$hidden"; exit 13
fi
git merge --ff-only --no-overwrite-ignore FETCH_HEAD
```

<!-- git-step: merge-into-main -->
```bash
set -eu
# BRANCH: the branch to merge. STRATEGY: merge-commit or squash-merge. MESSAGE: the commit message
# of a squash-merge. Run in the primary worktree.
cd "$(git rev-parse --show-toplevel)"
case $STRATEGY in
  (merge-commit) ;;
  (squash-merge) : "${MESSAGE:?the commit message of the squash-merge}" ;;
  (*) echo "STOP: unknown merge strategy: $STRATEGY"; exit 2 ;;
esac
# A squash onto a `main` that has not moved is taken beside staged work, and the commit would hold it.
if ! git diff-index --cached --quiet HEAD --; then
  printf 'STOP: staged changes would be committed with %s:\n' "$BRANCH"
  git -c core.quotePath=false diff-index --cached --name-only HEAD --; exit 10
fi
git switch --no-overwrite-ignore main
# `skip-worktree` and `assume-unchanged` hide a change from `git status` and from git's own checks,
# so the marked files are compared again in a copy of the index without the marks.
hidden_changes() ( # $1: a worktree. $2: list only what taking this commit or tree would write
  scratch=$(mktemp -d) || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  git -C "$1" ls-files -v -z >"$scratch/listed" || exit 1
  xargs -0 sh -c '
  for entry do
    case $entry in ([[:lower:]]" "* | "S "*) printf "%s\0" "${entry#??}" ;; esac
  done' sh <"$scratch/listed" >"$scratch/marked" || exit 1
  [ -s "$scratch/marked" ] || exit 0
  directory=$(git -C "$1" rev-parse --absolute-git-dir) || exit 1
  cp -p -- "$directory/index" "$scratch/index" || exit 1
  worktree=$1
  unmarked() {
    GIT_INDEX_FILE="$scratch/index" git -C "$worktree" -c core.fsmonitor=false -c core.quotePath=false "$@"
  }
  unmarked update-index --no-assume-unchanged -z --stdin <"$scratch/marked" || exit 1
  unmarked update-index --no-skip-worktree -z --stdin <"$scratch/marked" || exit 1
  # A marked file that is not there, as in a sparse checkout, has nothing to lose.
  unmarked diff --name-only -z --no-renames --diff-filter=d >"$scratch/changed" || exit 1
  xargs -0 sh -c '
  worktree=$1 taken=$2; shift 2
  for file do
    if [ -n "$taken" ] &&
       git -C "$worktree" --literal-pathspecs diff --quiet --no-renames HEAD "$taken" -- "$file"; then continue; fi
    printf "%s\n" "$file"
  done' sh "$1" "${2-}" <"$scratch/changed"
)
# A clean tree can still hold ignored files, which git overwrites or deletes without a word.
in_the_way() { # $@: the two sides of the diff that says what is about to be written
  git diff --name-only "$@" >/dev/null || return 1 # a diff that fails does not mean "nothing"
  git diff -z --no-renames --name-only --diff-filter=AMT "$@" | xargs -0 sh -c '
  for file do
    # A directory that turns into a file takes what git does not track in it along.
    if [ -d "$file" ] && [ ! -L "$file" ]; then git --literal-pathspecs ls-files --others -- "$file"; fi
    path=$file
    while [ "$path" != . ]; do
      if [ -L "$path" ] || { [ -e "$path" ] && [ ! -d "$path" ]; }; then
        git --literal-pathspecs ls-files --error-unmatch -- "$path" >/dev/null 2>&1 || printf "%s\n" "$path"
      fi
      path=$(dirname -- "$path")
    done
  done' sh
}
# The paths git will write are those of the merge result, renamed directories included, so it
# is computed first (git 2.38 or later). A conflict ends with 1 and names a tree as well.
code=0
result=$(git merge-tree --write-tree HEAD "$BRANCH") || code=$?
tree=$(printf '%s\n' "$result" | sed -n 1p)
if [ "$code" -gt 1 ] || ! git cat-file -e "$tree^{tree}" 2>/dev/null; then
  echo "STOP: the result of merging $BRANCH cannot be computed beforehand (git 2.38 or later is needed); nothing was changed"; exit 15
fi
hidden=$(in_the_way HEAD "$tree")
if [ -n "$hidden" ]; then
  printf 'STOP: %s would overwrite ignored files:\n%s\n' "$BRANCH" "$hidden"; exit 13
fi
# A real merge puts the committed content back over an `assume-unchanged` change that it refuses
# to overwrite, so what a mark hides is looked for first.
unseen=$(hidden_changes . "$tree")
if [ -n "$unseen" ]; then
  printf 'STOP: merging %s would overwrite changes behind skip-worktree or assume-unchanged:\n%s\n' "$BRANCH" "$unseen"; exit 10
fi
if [ "$STRATEGY" = merge-commit ]; then
  git merge -s ort --no-ff "$BRANCH"
else
  git merge -s ort --squash "$BRANCH"
  git commit -m "$MESSAGE"
fi
```

For a squash-merge, `MESSAGE` is `squash: <group-name> (<task-ids>)`.

On exit 13 nothing was merged: show the listed files to the user and ask. Never move or delete them
to get past it. On exit 10 nothing was merged either: the user has staged changes, or a file marked
`skip-worktree` or `assume-unchanged` holds a change of the user where the merge would write. Show
it and ask; never unstage, take the mark off or discard the change. On exit 15 nothing was merged
either, because git could not compute the result beforehand (git older than 2.38, or histories with
no common commit): show the message and ask the user; do not merge by hand. A conflict is left in the working tree: see 9-5. On any other exit git
refused or failed, for example because a rebase or merge is unfinished here or an ignored file is in
the way of switching to `main`: show its message to the user and stop.

**rebase-merge**: git rebases a branch only in the worktree that holds it. This step rebases in a
temporary worktree of its own, and the worktrees of the user only take the finished result:

<!-- git-step: rebase-merge -->
```bash
set -eu
# TARGET: main. BRANCH: the branch to merge. Run in the primary worktree.
cd "$(git rev-parse --show-toplevel)"
holder_of_branch() { # the worktree that holds BRANCH, or nothing
  git worktree list --porcelain |
    awk -v ref="refs/heads/$BRANCH" '/^worktree /{dir=substr($0,10)} $1=="branch" && $2==ref {print dir}'
}
holder=$(holder_of_branch)
# A rebase or `git am` that somebody has not finished is theirs: nothing is done beside it.
for dir in . "${holder:-.}"; do
  state=$(git -C "$dir" rev-parse --absolute-git-dir)
  if [ -d "$state/rebase-merge" ] || [ -d "$state/rebase-apply" ]; then
    echo "STOP: a rebase is unfinished in $dir; nothing was changed"; exit 17
  fi
done
common=$(git rev-parse --git-common-dir)
# A pattern without a match means no rebase there, hence the silenced `cat`. It runs in `sh`,
# since zsh runs nothing when one pattern has no match.
if sh -c 'cat "$1"/rebase-*/head-name "$1"/worktrees/*/rebase-*/head-name 2>/dev/null' sh "$common" |
   grep -Fxq -e "refs/heads/$BRANCH" -e "refs/heads/$TARGET"; then
  echo "STOP: a rebase of $BRANCH or $TARGET is unfinished in a worktree; nothing was changed"; exit 17
fi
if [ -n "$holder" ]; then
  left=$(git -C "$holder" status --porcelain --untracked-files=no -- . ':(exclude).handoff')
  if [ -n "$left" ]; then
    printf 'STOP: uncommitted changes in %s:\n%s\n' "$holder" "$left"; exit 14
  fi
fi
dirty=$(git status --porcelain --untracked-files=no -- . ':(exclude).handoff')
if [ -n "$dirty" ]; then
  printf 'STOP: uncommitted changes in the working tree:\n%s\n' "$dirty"; exit 10
fi
# Whatever the rebase writes, stops at or takes back stays in this worktree, which is removed.
scratch=$(mktemp -d)
drop_scratch() {
  { [ ! -e "$scratch/wt" ] || git worktree remove --force "$scratch/wt"; } && rmdir "$scratch" ||
    echo "the temporary worktree $scratch/wt was left behind" >&2
}
trap drop_scratch EXIT
git worktree add --quiet --detach "$scratch/wt" "refs/heads/$BRANCH"
if ! git -C "$scratch/wt" -c rebase.updateRefs=false rebase "refs/heads/$TARGET"; then
  git -C "$scratch/wt" -c core.quotePath=false diff --name-only --diff-filter=U
  echo "FAILED: the rebase did not go through, $BRANCH and $TARGET are as before"; exit 11
fi
rebased=$(git -C "$scratch/wt" rev-parse HEAD)
# Git overwrites ignored files without a word when the worktrees take the target and the result.
in_the_way() { # $@: the two sides of the diff that says what is about to be written
  git diff --name-only "$@" >/dev/null || return 1 # a diff that fails does not mean "nothing"
  git diff -z --no-renames --name-only --diff-filter=AMT "$@" | xargs -0 sh -c '
  for file do
    # A directory that turns into a file takes what git does not track in it along.
    if [ -d "$file" ] && [ ! -L "$file" ]; then git --literal-pathspecs ls-files --others -- "$file"; fi
    path=$file
    while [ "$path" != . ]; do
      if [ -L "$path" ] || { [ -e "$path" ] && [ ! -d "$path" ]; }; then
        git --literal-pathspecs ls-files --error-unmatch -- "$path" >/dev/null 2>&1 || printf "%s\n" "$path"
      fi
      path=$(dirname -- "$path")
    done
  done' sh
}
stop_if_hidden() { # $1: a worktree, $2: what it is about to take
  hidden=$(cd "$1" && in_the_way HEAD "$2")
  if [ -n "$hidden" ]; then
    printf 'STOP: rebasing %s would overwrite ignored files in %s:\n%s\n' "$BRANCH" "$1" "$hidden"; exit 13
  fi
}
stop_if_hidden . "refs/heads/$TARGET"
stop_if_hidden . "$rebased"
if [ -n "$holder" ]; then stop_if_hidden "$holder" "$rebased"; fi
git switch --quiet --no-overwrite-ignore "$TARGET"
# A branch that the primary worktree held is free now.
holder=$(holder_of_branch)
if [ -n "$holder" ]; then
  git -C "$holder" reset --quiet --keep "$rebased"
else
  git branch --quiet -f "$BRANCH" "$rebased"
fi
git merge --ff-only --no-overwrite-ignore "$BRANCH"
```

On exit 11 (conflict or refusal) nothing was changed and there is nothing to abort: go on with 9-5.
On exit 13 show the listed files and ask the user. On exit 17 a rebase of theirs is unfinished:
tell them, and leave it to them to continue or abort it. On exit 10 or 14 show the uncommitted
work and ask. Nothing was changed by any of these. On any other exit git refused: show its message
and leave the files where they are.

### 9-4. Post-merge gate check

After each successful merge, before moving to the next branch:

1. Run the project's quality gates (format, lint, type check, test)
2. **All green** → proceed to next branch
3. **Any fail** → stop merge sequence, report to user, ask for guidance

### 9-5. Conflict handling

If a merge produces a conflict:

1. **Abort immediately** — after a `merge-commit`, `git merge --abort`; after a `squash-merge`,
   which records no merge that could be aborted, `git reset --merge` (the rebase-merge step leaves
   nothing to abort)
2. **Notify the user** with specific files and branches
3. **User replies "continue"** → verify resolution, resume remaining merges
4. **User replies "cancel"** → stop, report merged vs. unmerged branches

### 9-6. Merge completion report

Report: which branches merged, in what order, with which strategy, resulting
`main` state.

## Step 10. WT cleanup

Runs after Step 9 completes or is abandoned. Only reachable in multi-WT mode.

1. **Remove worktrees** with the removal step of 1d-4 — read `auto_cleanup` from `config.toml`:
   - `true`: without asking
   - `false` (default): ask user to confirm first
2. **Delete merged branches**: `git branch -d <branch>` (not `-D` — only
   deletes fully merged branches). The branch of a kept worktree stays.
3. Agent records are GC'd automatically after 7 days — no action needed here.

## Multi-WT rules

- **Merges are sequential, never parallel** — a later branch depends on the previous
  branch already landing on `main`
- **Never merge past a conflict** — always abort and notify user
- **Do not push during merge orchestration** — local `main` only
- **Do not skip the post-merge gate check** — two individually-green branches
  are not guaranteed to stay green when merged

## Tracks

Only for a plan whose work has two tracks, `main` and `bugs`, and whose `settings` say
`track_mode: worktree`, and for merging what such a run left waiting. `auto_assign` does not
matter here: the gate of Step 1b and the sentences that skip Steps 9 and 10 do not apply, and a
merge of waiting tasks happens even when only one track waits. In every other case skip this
section.

A session uses worktrees only when both tracks have something to start (`resume` or `batch` in
`tracks.main` and in `tracks.bugs`). When only one has, run it in the current working tree, without
`close_as`, and close its tasks as `done` as usual.

Each track gets one worktree and one branch. These steps above change:

| Step | With tracks |
|---|---|
| 1b: tasks connected by dependencies share a group | Within one track only. A dependency across the tracks waits for the merge |
| 1b: tasks with overlapping `scope_paths` share a group | The tracks stay apart. Name the files both touch in the plan |
| 1b: one group or few tasks, no worktree | Use the worktrees whenever both tracks have something to start |
| 1c: approval | Not asked when `approval.batch_covered` is true for both tracks (`per_plan` approvals, judged per plan); show the plan all the same |
| 1d-2: a new worktree | T2 |
| 1d-3: claim after opening the session | T3: open the session with the worktree's `project_dir`, then claim |
| 5-wt-1: the subagent | T3: `project_dir` on every handoff call, `close_as` in the Workflow |
| 1d-4 and Step 6: `done` and release | Neither. Take the result of the run as it is (T4) |
| 9: merge into `main` | Into the integration target (T5) |
| 10: cleanup | T6 |

### T1. Integration target and assignment plan

The target is the first of:

1. `integration_branch` in the `settings` of the plan. When that branch does not exist, create it
   from the branch of 2 or 3: `git branch <name> <from>`.
2. The base branch of the approval: `handoff_get_session(session_id="<the primary session>")`,
   `roadmap.approval.base_branch`.
3. The current branch of the primary worktree.

Whether it is a default branch (run each block of this section as one shell call, with its
variables set in the same call):

<!-- git-step: default-branch -->
```bash
# TARGET: the integration target. Prints `default` or `not-default`.
remote_heads=$(git for-each-ref --format='%(symref:short)' 'refs/remotes/*/HEAD')
configured=$(git config --get init.defaultBranch || true)  # unset is normal: no extra name then
# A remote added by hand records no HEAD here, so ask it. One that does not tell leaves the
# question open, and an open question counts as `default`.
unknown=
for remote in $(git remote); do
  git symbolic-ref --quiet "refs/remotes/$remote/HEAD" >/dev/null && continue
  head=$(GIT_TERMINAL_PROMPT=0 git ls-remote --symref "$remote" HEAD |
    awk '$1 == "ref:" && $3 == "HEAD" { sub("^refs/heads/", "", $2); print $2 }')
  if [ -n "$head" ]; then
    remote_heads=$(printf '%s\n%s/%s' "$remote_heads" "$remote" "$head")
  else
    unknown=$remote; echo "the default branch of remote $remote is unknown" >&2
  fi
done
if [ -n "$unknown" ] || [ "$TARGET" = main ] || [ "$TARGET" = master ] || [ "$TARGET" = "$configured" ] ||
   printf '%s\n' "$remote_heads" | sed 's|^[^/]*/||' | grep -Fxq -- "$TARGET"; then
  echo default
else
  echo not-default
fi
```

The plan of Step 1b becomes:

```
| Track | Tasks  | WT  | Branch                |
|-------|--------|-----|-----------------------|
| main  | t1, t3 | wt2 | feat/<plan-slug>-main |
| bugs  | t2     | wt3 | feat/<plan-slug>-bugs |

Integration target: <branch> (integration_branch | base branch of the approval | current branch)
Merging into it: asks for its own approval (default branch) | covered by approving this plan
Files both tracks touch: <list, or none>
```

`<plan-slug>` is the slug of the first plan of the scope. Later sessions reuse the same two
branches.

### T2. Worktrees

- A worktree on the track's branch: reuse it.
- The branch without a worktree: `git worktree add ../<project>-wt<N> <branch>`.
- Neither: `git worktree add ../<project>-wt<N> -b <branch> <target>`, from the target.

Before every dispatch, bring each track branch up to date, so that the track sees what was merged:

<!-- git-step: update-track -->
```bash
set -eu
# WORKTREE: the track's worktree. TARGET: the integration target.
# A clean tree can still hold ignored files, which git overwrites or deletes without a word.
in_the_way() { # $@: the two sides of the diff that says what is about to be written
  git diff --name-only "$@" >/dev/null || return 1 # a diff that fails does not mean "nothing"
  git diff -z --no-renames --name-only --diff-filter=AMT "$@" | xargs -0 sh -c '
  for file do
    # A directory that turns into a file takes what git does not track in it along.
    if [ -d "$file" ] && [ ! -L "$file" ]; then git --literal-pathspecs ls-files --others -- "$file"; fi
    path=$file
    while [ "$path" != . ]; do
      if [ -L "$path" ] || { [ -e "$path" ] && [ ! -d "$path" ]; }; then
        git --literal-pathspecs ls-files --error-unmatch -- "$path" >/dev/null 2>&1 || printf "%s\n" "$path"
      fi
      path=$(dirname -- "$path")
    done
  done' sh
}
# `skip-worktree` and `assume-unchanged` hide a change from `git status` and from git's own checks,
# so the marked files are compared again in a copy of the index without the marks.
hidden_changes() ( # $1: a worktree. $2: list only what taking this commit or tree would write
  scratch=$(mktemp -d) || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  git -C "$1" ls-files -v -z >"$scratch/listed" || exit 1
  xargs -0 sh -c '
  for entry do
    case $entry in ([[:lower:]]" "* | "S "*) printf "%s\0" "${entry#??}" ;; esac
  done' sh <"$scratch/listed" >"$scratch/marked" || exit 1
  [ -s "$scratch/marked" ] || exit 0
  directory=$(git -C "$1" rev-parse --absolute-git-dir) || exit 1
  cp -p -- "$directory/index" "$scratch/index" || exit 1
  worktree=$1
  unmarked() {
    GIT_INDEX_FILE="$scratch/index" git -C "$worktree" -c core.fsmonitor=false -c core.quotePath=false "$@"
  }
  unmarked update-index --no-assume-unchanged -z --stdin <"$scratch/marked" || exit 1
  unmarked update-index --no-skip-worktree -z --stdin <"$scratch/marked" || exit 1
  # A marked file that is not there, as in a sparse checkout, has nothing to lose.
  unmarked diff --name-only -z --no-renames --diff-filter=d >"$scratch/changed" || exit 1
  xargs -0 sh -c '
  worktree=$1 taken=$2; shift 2
  for file do
    if [ -n "$taken" ] &&
       git -C "$worktree" --literal-pathspecs diff --quiet --no-renames HEAD "$taken" -- "$file"; then continue; fi
    printf "%s\n" "$file"
  done' sh "$1" "${2-}" <"$scratch/changed"
)
dirty=$(git -C "$WORKTREE" status --porcelain -- . ':(exclude).handoff')
if [ -n "$dirty" ]; then
  printf 'STOP: uncommitted changes in %s:\n%s\n' "$WORKTREE" "$dirty"; exit 10
fi
# The paths git will write are those of the merge result, renamed directories included, so it
# is computed first (git 2.38 or later). A conflict ends with 1 and names a tree as well.
code=0
result=$(git -C "$WORKTREE" merge-tree --write-tree HEAD "$TARGET") || code=$?
tree=$(printf '%s\n' "$result" | sed -n 1p)
if [ "$code" -gt 1 ] || ! git cat-file -e "$tree^{tree}" 2>/dev/null; then
  echo "STOP: the result of merging $TARGET cannot be computed beforehand (git 2.38 or later is needed); nothing was changed"; exit 15
fi
hidden=$(cd "$WORKTREE" && in_the_way HEAD "$tree")
if [ -n "$hidden" ]; then
  printf 'STOP: %s would overwrite ignored files in %s:\n%s\n' "$TARGET" "$WORKTREE" "$hidden"; exit 13
fi
# A real merge puts the committed content back over an `assume-unchanged` change that it refuses
# to overwrite, so what a mark hides is looked for first.
unseen=$(hidden_changes "$WORKTREE" "$tree")
if [ -n "$unseen" ]; then
  printf 'STOP: uncommitted changes behind skip-worktree or assume-unchanged in %s:\n%s\n' "$WORKTREE" "$unseen"; exit 10
fi
if ! git -C "$WORKTREE" merge -s ort --no-edit "$TARGET"; then
  git -C "$WORKTREE" -c core.quotePath=false diff --name-only --diff-filter=U
  if git -C "$WORKTREE" rev-parse -q --verify MERGE_HEAD >/dev/null; then
    git -C "$WORKTREE" merge --abort
  fi
  echo "CONFLICT: $WORKTREE does not take $TARGET and was left as it was"; exit 11
fi
```

- Exit 10: the uncommitted work of an unfinished task, or a change that `skip-worktree` or
  `assume-unchanged` hides where the merge would write. Leave it, work on the branch as it is, and
  say so.
- Exit 13: the merge would overwrite an ignored file of that worktree. Nothing was changed: leave
  the file, work on the branch as it is, and show it to the user.
- Exit 15: git cannot compute the result of the merge beforehand (git older than 2.38). Nothing
  was changed: work on the branch as it is and tell the user.
- Exit 11: when a task of this track went back to `todo` after a failed merge (T5), its developer
  merges the target into the branch and resolves the conflict as part of the task. Otherwise report
  it and work on the branch as it is.

In a linked worktree, `.handoff` is a link to the state of the primary worktree, and git can list
it as untracked. Never add or commit it: stage files by name. The ignore rule that covers the link
is `/.handoff`, without a trailing slash (`/.handoff/` matches a directory only).

### T3. Sessions, claims and subagents

For each worktree, before its subagent starts (this takes the place of the claim of the
`session-loop-plan` skill: do not claim these tasks in the primary session):

```
handoff_save_context(project_dir="<worktree>", session_status="active",
                     summary="<plan>: <track> track")                    // note the Session ID
handoff_claim_task(project_dir="<worktree>", task_id="<id>", session_id="<that id>", lease_ttl=7200)
handoff_update_task(project_dir="<worktree>", task={id: "<id>", notes_append: "merge branch: <branch>"})
```

The note tells every later session where the work of the task is. To the subagent prompt of 5-wt-1
add:

- Pass `project_dir: "<worktree>"` on every handoff call, its own session's close included.
- Pass `close_as: "awaiting_merge"` in the Workflow `args`.
- Where you close a task yourself instead of the closer (`express`, `passed: false`,
  `closer_failed_tasks`), never set `done`: for a task that meets the conditions of `done`, set
  `status: "review"` and the label `awaiting-merge` in one `handoff_update_task` call, with the
  task's other labels (`labels` replaces the list). Any other task stays in `review` without it.
- Never merge a branch, and never commit `.handoff`.

### T4. After the run

A task in `review` with the label `awaiting-merge` is finished and holds no claim; no item is filed
for it on the Review Board. Record `track="both"` for the primary session.

A task left in `review` without the label did not meet the conditions of `done`. When its check is
done later (the user confirms it, or the gap is closed): before its branch is merged, add
`awaiting-merge` and leave it in `review`; after the merge (its notes have a `merged:` line), set
`done`. Never `done` before the merge, whoever closes it.

### T5. Merging (Step 9 with tracks)

Only the manager merges, never while a subagent is still active. Merge:

- before the next batch, when `merge_recommended` is true,
- when `state` is `merge_needed`,
- when a track has nothing left to start while tasks of it wait for the merge.

The tasks to merge are the `waiting` entries with reason `merge` (`waiting_total` says when the
list is cut); the `merge branch:` note of each names its branch. Then, one branch at a time, the
one the other track depends on first:

1. When the branch also holds a task that is not finished (plain `review`, `in_progress`,
   `blocked`), say so and ask before merging it.
2. Approval. Into a default branch (T1), ask for this merge, naming branch, target and tasks:
   a `per_plan` approval does not cover it. Into any other branch, ask only when neither the
   approval of the assignment plan of this run nor a valid approval holds. On a no, the tasks keep
   waiting.
3. Merge. Every branch of a track is merged with a merge commit: the branch lives on after it.
   Note the branch the primary worktree is on, and when this step is over switch back to it
   (`git switch --no-overwrite-ignore <branch>`). When git refuses, stay where you are and tell the
   user which file is in the way.

<!-- git-step: merge -->
```bash
set -eu
# TARGET: the integration target. BRANCH: the track branch. Run in the primary worktree.
cd "$(git rev-parse --show-toplevel)"
# `skip-worktree` and `assume-unchanged` hide a change from `git status` and from git's own checks,
# so the marked files are compared again in a copy of the index without the marks.
hidden_changes() ( # $1: a worktree. $2: list only what taking this commit or tree would write
  scratch=$(mktemp -d) || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  git -C "$1" ls-files -v -z >"$scratch/listed" || exit 1
  xargs -0 sh -c '
  for entry do
    case $entry in ([[:lower:]]" "* | "S "*) printf "%s\0" "${entry#??}" ;; esac
  done' sh <"$scratch/listed" >"$scratch/marked" || exit 1
  [ -s "$scratch/marked" ] || exit 0
  directory=$(git -C "$1" rev-parse --absolute-git-dir) || exit 1
  cp -p -- "$directory/index" "$scratch/index" || exit 1
  worktree=$1
  unmarked() {
    GIT_INDEX_FILE="$scratch/index" git -C "$worktree" -c core.fsmonitor=false -c core.quotePath=false "$@"
  }
  unmarked update-index --no-assume-unchanged -z --stdin <"$scratch/marked" || exit 1
  unmarked update-index --no-skip-worktree -z --stdin <"$scratch/marked" || exit 1
  # A marked file that is not there, as in a sparse checkout, has nothing to lose.
  unmarked diff --name-only -z --no-renames --diff-filter=d >"$scratch/changed" || exit 1
  xargs -0 sh -c '
  worktree=$1 taken=$2; shift 2
  for file do
    if [ -n "$taken" ] &&
       git -C "$worktree" --literal-pathspecs diff --quiet --no-renames HEAD "$taken" -- "$file"; then continue; fi
    printf "%s\n" "$file"
  done' sh "$1" "${2-}" <"$scratch/changed"
)
# What the track has not committed would be missing from the merge.
track=$(git worktree list --porcelain |
  awk -v ref="refs/heads/$BRANCH" '/^worktree /{dir=substr($0,10)} $1=="branch" && $2==ref {print dir}')
if [ -n "$track" ]; then
  left=$(git -C "$track" status --porcelain -- . ':(exclude).handoff')
  unseen=$(hidden_changes "$track")
  if [ -n "$left$unseen" ]; then
    printf 'STOP: uncommitted changes in %s:\n%s\n%s\n' "$track" "$left" "$unseen"; exit 14
  fi
fi
dirty=$(git status --porcelain -- . ':(exclude).handoff')
if [ -n "$dirty" ]; then
  printf 'STOP: uncommitted changes in the working tree:\n%s\n' "$dirty"; exit 10
fi
git switch --quiet --no-overwrite-ignore "$TARGET"
before=$(git rev-parse HEAD)
# A clean tree can still hold ignored files, which git overwrites or deletes without a word.
in_the_way() { # $@: the two sides of the diff that says what is about to be written
  git diff --name-only "$@" >/dev/null || return 1 # a diff that fails does not mean "nothing"
  git diff -z --no-renames --name-only --diff-filter=AMT "$@" | xargs -0 sh -c '
  for file do
    # A directory that turns into a file takes what git does not track in it along.
    if [ -d "$file" ] && [ ! -L "$file" ]; then git --literal-pathspecs ls-files --others -- "$file"; fi
    path=$file
    while [ "$path" != . ]; do
      if [ -L "$path" ] || { [ -e "$path" ] && [ ! -d "$path" ]; }; then
        git --literal-pathspecs ls-files --error-unmatch -- "$path" >/dev/null 2>&1 || printf "%s\n" "$path"
      fi
      path=$(dirname -- "$path")
    done
  done' sh
}
# The paths git will write are those of the merge result, renamed directories included, so it
# is computed first (git 2.38 or later). A conflict ends with 1 and names a tree as well.
code=0
result=$(git merge-tree --write-tree HEAD "$BRANCH") || code=$?
tree=$(printf '%s\n' "$result" | sed -n 1p)
if [ "$code" -gt 1 ] || ! git cat-file -e "$tree^{tree}" 2>/dev/null; then
  echo "STOP: the result of merging $BRANCH cannot be computed beforehand (git 2.38 or later is needed); nothing was changed"; exit 15
fi
hidden=$(in_the_way HEAD "$tree")
if [ -n "$hidden" ]; then
  printf 'STOP: %s would overwrite ignored files:\n%s\n' "$BRANCH" "$hidden"; exit 13
fi
# A real merge puts the committed content back over an `assume-unchanged` change that it refuses
# to overwrite, so what a mark hides is looked for first.
unseen=$(hidden_changes . "$tree")
if [ -n "$unseen" ]; then
  printf 'STOP: uncommitted changes behind skip-worktree or assume-unchanged in the working tree:\n%s\n' "$unseen"; exit 10
fi
if ! git merge -s ort --no-ff --no-edit "$BRANCH"; then
  git -c core.quotePath=false diff --name-only --diff-filter=U
  if git rev-parse -q --verify MERGE_HEAD >/dev/null; then git merge --abort; fi
  echo "FAILED: the merge did not go through and was undone, $TARGET is still at $before"; exit 11
fi
echo "BEFORE=$before"
echo "MERGED=$(git rev-parse HEAD)"
```

   - Exit 10 or 13: nothing was merged. Show what is in the way and ask the user. Never stash,
     discard, move or commit the user's work to get past it. A change behind `skip-worktree` or
     `assume-unchanged` counts where the merge would write; never take the mark off.
   - Exit 15: nothing was merged, because git could not compute the result beforehand (git older
     than 2.38, or histories with no common commit). Show the message and ask the user; do not merge
     by hand. This is not a failed merge.
   - Exit 14: the track has not committed all its work. Commit what belongs to the waiting tasks
     (stage by name), then run the step again. Ask the user about anything else.
   - Exit 11: a conflict (or a hook refused the merge); the target is unchanged. A failed merge,
     below.
   - Any other exit: git itself refused or failed, for example because the target is checked out
     in another worktree, or switching to it would overwrite an ignored file. Nothing was merged:
     show the message and leave the file where it is.
4. Run the project's whole test suite on the merged target, with the other gates of 9-4.
5. All green: for every task of the branch that waits for the merge, one call (when `MERGED`
   equals `BEFORE` the branch held nothing new: check first that the work of each task is in the
   target):

```
handoff_update_task(task={id: "<id>", status: "done",
                          labels: [<its labels without "awaiting-merge">],
                          notes_append: "merged: <branch> into <target> (<MERGED>)"})
```

   Never remove the label in a call before this one: a `review` task without it gets a Review
   Board item again. A task of the branch still in plain `review` gets the note only. Then apply
   `plan_update_needed` and check the parent task, as `session-loop` Step 6 says.
6. Anything fails: undo the merge, so that the target points to the commit it had before.

<!-- git-step: undo -->
```bash
set -eu
# TARGET, BEFORE, MERGED: as the merge step printed them. Run in the primary worktree.
cd "$(git rev-parse --show-toplevel)"
if [ "$(git branch --show-current)" != "$TARGET" ] || [ "$(git rev-parse HEAD)" != "$MERGED" ]; then
  echo "STOP: $TARGET moved since the merge and was not undone"; exit 12
fi
dirty=$(git status --porcelain --untracked-files=no -- . ':(exclude).handoff')
if [ -n "$dirty" ]; then
  printf 'STOP: changes since the merge, so it was not undone:\n%s\n' "$dirty"; exit 10
fi
# A clean tree can still hold ignored files, which git overwrites or deletes without a word.
in_the_way() { # $@: the two sides of the diff that says what is about to be written
  git diff --name-only "$@" >/dev/null || return 1 # a diff that fails does not mean "nothing"
  git diff -z --no-renames --name-only --diff-filter=AMT "$@" | xargs -0 sh -c '
  for file do
    # A directory that turns into a file takes what git does not track in it along.
    if [ -d "$file" ] && [ ! -L "$file" ]; then git --literal-pathspecs ls-files --others -- "$file"; fi
    path=$file
    while [ "$path" != . ]; do
      if [ -L "$path" ] || { [ -e "$path" ] && [ ! -d "$path" ]; }; then
        git --literal-pathspecs ls-files --error-unmatch -- "$path" >/dev/null 2>&1 || printf "%s\n" "$path"
      fi
      path=$(dirname -- "$path")
    done
  done' sh
}
hidden=$(in_the_way HEAD "$BEFORE")
if [ -n "$hidden" ]; then
  printf 'STOP: undoing would overwrite ignored files, so the merge was not undone:\n%s\n' "$hidden"; exit 13
fi
git reset --keep "$BEFORE"
```

   Exit 10, 12 or 13: the merge is still there. Tell the user what the target holds and why it was not
   undone, and leave the decision to them. Never `git reset --hard`.

**A failed merge** (a conflict or a failure after the merge): the tasks keep `review` and
`awaiting-merge`. Add `merge failed: <conflicting files or failing tests>` to the notes of each
(`notes_append`) and report it. When the same failure happens twice in a row (the last
`merge failed:` note names the same files or tests), send the tasks back: one call with
`status: "todo"` and the labels without `awaiting-merge`. Their developer then fixes it on the
track branch.

### T6. Cleanup (Step 10 with tracks)

Keep the two branches, and their worktrees, for the next session. With `auto_cleanup = true` the
worktrees are removed after each run and the branches stay. When the loop stops with nothing left
to merge, remove the worktrees (ask first unless `auto_cleanup`) and delete the merged branches
with `git branch -d`. Every removal is the step of 1d-4, which keeps a worktree that holds more
than build output. Never push: the merge stays
local until the user approves a push.
