---
name: session-loop-plan
description: How /session-loop runs a plan ("continue the plan", plan selector or an active roadmap) - pick the work with handoff_roadmap next, record the plan scope and approval, claim the tasks, run them, and decide whether to go on. Followed by /session-loop from its Step 1; not started on its own.
---

# Running a plan in the session loop

`/session-loop` loads this at Step 1 when the run follows a plan. It takes the place of Step 1
(which tasks), Step 2e (their order), Step 4b (marking them started) and the goal (when to stop).
Every other step of `session-loop` applies unchanged: the sections below say where they fit.

**Moving a hand-written progress file to a plan** ("from now on just say continue") is a procedure of
its own: call `Skill(handoff-mcp:handoff)` and follow its `references/plan-migration.md` before you
save the plan.

One pass of the loop, after Step 0 (and 0a to 0c):

```
take over a session left open -> next -> scope and guidance -> settings -> tasks for empty items
-> this session's tasks -> Step 2 to 2g -> approval -> claim -> Step 3, 5, 6
-> record the track, ask next -> Step 7 -> go on (new session) or stop
```

## 1. Take over a session that was left open

A session that was never closed can still hold tasks of the plan. It is one when the `next`
answer of section 2 has, for a session listed in `adoptable_sessions` of `handoff_load_context`:

- a `waiting` entry with reason `leased` or `other_session` and that `session_id`, or
- a `resume` entry with that `previous_session_id`.

Then ask the user whether to take it over, naming the session, its summary and its tasks. It may
still be at work in another window, so no answer means no. To take it over:

```
handoff_load_context(session_id="<id>", adopt=true)     // adopt=true: it is still active
handoff_save_context(session_id="<the session opened in Step 0>", summary="Replaced by <id>")
```

The second call closes the empty session this run opened: with two active sessions of your own,
`next` takes neither as yours. Then ask `next` again, without `selector`.

## 2. Get the work

```
handoff_roadmap(action="next", selector="<selector>")   // only the first call of the loop
handoff_roadmap(action="next")                          // every later call, or with no selector
```

The selector is passed on the first call only, even when the arguments of a later iteration still
carry it: from then on the recorded scope decides, so that finished items do not move the run
elsewhere.

- `ambiguous: true`: show the `candidates` (title, slug, items, `remaining`, `last_progress_at`)
  and ask the user; call again with the chosen plan slug or item id. Start nothing before that.
- An error (the selector matches nothing) or `state: "no_plan"` for a `plan:` selector: show it,
  close the session (Step 7) and stop. Never fall back to all `todo` tasks.
- `warnings`: show them. `ROADMAP_SESSION_AMBIGUOUS`: pass `session_id` on every call.
- When `state` is not `ready`, there is nothing to run: act on it as section 10 says.

**Record the scope** of the first answer. From `scope`, keep `doc_id` and `items` of each plan, in
order:

```
handoff_save_context(session_status="active", summary="Session N: <plan titles>",
                     plan_scope=[{doc_id, items}])
```

The next session takes the scope over by itself. This is the loop's scope. When a later answer's
`scope` holds a plan or item outside it (another plan, or the whole plan where the loop started on
one item), report and stop: the loop never moves to another plan.

**Read the guidance.** `guidance` holds, per plan, `rules`, `decisions`, `stop` and `done`. An
entry with `truncated_sections: [{section, doc_id, seq}]` is cut off: read each listed section
before planning or starting anything, with
`handoff_doc_get(doc_id="<doc_id>", format="section", seq=<seq>)`. Then:

- `stop`: conditions that end the loop. Check them before each session and each task; when one
  applies, stop and ask the user. Also copy its text into each task's `instructions`: the
  developers are told that what it names never goes on with a recommendation, and see only those.
- `rules`, `decisions`, `done`: copy what applies into each task's `instructions`.

With several plans in the scope, a batch follows the settings and guidance of the plan that holds
its items (`handoff_roadmap(action="status")` lists the item ids of each plan).

## 3. Plan settings

`settings` gives each plan's values with their source (`plan`, `config`, `default`) and whether
the user confirmed them.

**A plan with no `confirmed_at`** is run for the first time: ask before the session plan is shown
and before anything is started. Do these in order:

1. **Load the questionnaire now**: `Skill(handoff-task-loop:plan-settings)`. It is this plugin's
   copy of the `handoff` skill's `references/plan-settings.md`. Loading it is a step of its own:
   never ask from memory, however well you think you know the questions.
2. Ask as it says: one message of plain text with every question, choice and consequence,
   including what to do with the bugs and improvements already on the plan, and not through
   `AskUserQuestion`.
3. Record the answer as it says, then call `next` again (without `selector`): the settings change
   which tasks each track holds. Without an answer, record nothing and go on with the values in
   force.

**A confirmed plan** is not asked again. Show its values in the session plan (section 5) with what
each means, never the bare name alone, and say that any of them can be changed by saying so.

Change nothing on your own. `handoff_roadmap(action="configure", ...)` with `confirmed: true`
records a choice of the user: call it only after the user told you the value. A later wish ("fix
the bugs first") changes that one setting: apply it as section 7 of the reference says, report the
change, and call `next` again.

## 4. Make the tasks of the item that is up

`unlinked_items` are plan items that lack tasks: they have none, or `missing` names requirements
they cover (`covers`) that nobody has a task for, or `outside_tasks` names unfinished tasks for
these that are not on the item. For each one marked `before_batch: true`, one after the other:

1. **Read** the item (`handoff_doc_get(doc_id="<doc_id>", format="meta")`, then its section), the
   requirements in `covers`, and what the items before it left: finished tasks, decisions, open
   issues.
2. **Judge whether the item still holds.** When it is no longer needed, or what it rests on has
   changed, show the user what changed with your proposal, and wait for the answer. An item that is
   not needed any more, or whose work was done elsewhere, is closed with the user's agreement: write
   the reason into its text, then `handoff_doc_verify(action="set_dev_stage", doc_id=...,
   sub_item_id="<item id>", dev_stage="verified")`.
3. **No requirements yet** (`covers` is empty): offer
   `/requirement-loop plan: <plan slug> item: <item id>` and stop. For a small item the user may
   agree to go on without: then write its tasks from the text of the item, labelled `no-trace`.
4. **Verification items for these requirements only**:
   `handoff_trace_scaffold(items=[<ids of missing>], target_doc="<acceptance document>", mode="preview")`,
   then `mode="apply"`. When the project has no document of the layer `acceptance` yet, save one first
   (`handoff_doc_save(slug=..., title=..., layer="acceptance", body="# <title>\n")`). A group in `covers`
   takes no verification item; `missing` names its leaves. Leave this out under the trace profiles `minimal` and `bugfix`. Missing
   basic specs and system tests are written by Stage 0 of `session-execute`; without a Workflow run
   (direct work), write them here.
5. **Settle `outside_tasks`**: put a task that is on no item (`items: []`) on this one with
   `plan_items`; for a task on another item, ask the user which of the two is to do it. This item: add
   it to `plan_items` of the task. The other one: move the requirement from `covers` of this item to
   `covers` of that one (`handoff_doc_update_section`), or the question comes back with every `next`.
   When nothing is left on this item then, close it as in step 2.
6. **Gather and write**: `handoff_trace_tasks(mode="propose", plan_item="<item id>")` returns the
   text, acceptance criteria, specs, tests, code and similar tasks of what is missing. Read the
   code it names, then create one task per deliverable that can be reviewed on its own with
   `handoff_update_task`, filling in every one of: `title`, `notes` (purpose, approach, what to
   watch out for), `done_criteria`, `scope_paths`, `schedule.estimate_hours`, `requirement_ids`,
   `plan_items`. One task may carry out several requirements. Never call it with `mode="apply"`:
   that makes one task per requirement from the title alone, for a user who asked for exactly that.
   - An automated test gets no task: write its name into the `- test:` line of the verifying item.
   - Checks by hand go into one task per plan item, linked to the verification items of step 4 with
     `requirement_roles: {"<id>": "executes"}`.
   - A screen requirement with a `mock` gets one more task, which takes the golden screenshot and
     compares the screen with it (labels `vrt`, `gui-verification`).
   - Nine tasks or more: propose to split the plan item first.
7. Call `next` again, and use the new answer. `missing` has to be empty: a requirement still in it
   got no task.

Show the new tasks with the session plan (section 6), each with the requirements it carries out.
Under a `per_plan` approval that holds, do not ask again: list them and go on.

Leave items without `before_batch` alone: they are split when the run reaches them.

**`needs_detail: true`** on a task of `resume` or `batch` means that nothing but its title says what
to do. Read its requirements and verification items, and add `notes` and `scope_paths` before it is
started.

## 5. The tasks of this session

A session works one track: `suggested_track`, or `main` when the answer has none (with two
tracks, `track_mode` `agents` or `worktree` adds the other one: see Tracks, and merge first when it
says so). Its tasks are
`tracks.<track>.resume` (unfinished work, go on with it) then `.batch`, in the order given, at most
`MAX_TASKS_PER_SESSION`. Do not add tasks from `queued`, and do not reorder by your own priority.

Present the session plan with: the scope; the track; each task with item, kind, priority and
estimate; the settings (section 3); `waiting` and `blocked` with the reason and whom they wait for;
the **decision block** of `Skill(handoff-task-loop:design-decisions)` section 1 (how design
decisions are handled, set by what, how to change it, and the open provisional ones);
unfinished tasks on no plan (`roadmap_health.off_roadmap_count`; this run does not work them, name
`/session-loop <ids>` for that); whether specs will be generated, as the launch will really do it
(Step 2f: under `profile` `standard`, `full` or `elite` they are unless `trace_profile` is
`minimal` or `bugfix`); and the state of the approval (section 6).

The session plan always names **the stop conditions of the plan**: the `stop` text of `guidance`,
per plan, or that the plan has none. It also shows **the other items**: when `item_heads` (given
when several items of the scope are open) holds an entry whose `task_id` is not one of this
session's tasks, or that has none, list it with its next task, or with its `state` (`ready` with
`remaining` 0: its tasks are made when it is started). One batch holds one item, so this is where the user
sees every lane; naming the item (`plan: <item id>`) works it. Do not add these tasks to this
session.

Issues found while planning are listed here too, with their proposed origin, and are filed after
the user has seen the plan (`_bug-report-protocol.md`, "Found while planning").

**Issues waiting for triage** (`discovered`) are listed in the session plan and again at the end
of the loop. Ask the user for each: do it, later, or drop it. Ask about those with `blocks` first,
and as soon as you learn that one blocks the plan.

- Do it: remove the `triage` label (`labels` replaces the list: pass the others), and when
  `approval.plans` shows that the approval of its plan holds, add it with
  `plan_approval_add=["<id>"]` (`handoff_save_context`, `session_status="active"`). Then call
  `next` again.
- Later, or no answer: it is not run, but it stays on the plan. When it has `off_roadmap`, no run
  would reach it: put it on an open plan item now with `plan_items` (the item of the work it was
  found in, else the last open one; with no open item left, ask which plan takes it). Put-off work
  never gets `no-roadmap`. Go on with the other tasks.
- Drop it: set the task `skipped`.

Then continue with `session-loop` Steps 2 to 2g for these tasks.

## 6. Approval

Read `approval` of the last `next` answer. This takes the place of the approval at the end of
Step 2 (item 7). An approval is judged per plan:

- `approval.plans`: for each plan of the scope, whether a recorded approval of it holds. Only a
  `per_plan` plan can have one.
- `approval.batch_covered.<track>`: whether an approval covers every task of `resume` and `batch`
  of that track. **This decides whether to ask.** A batch never mixes covered and other tasks.
- `approval.valid`: true only when the approval of every plan of the scope holds. In a scope that
  mixes `per_plan` and `per_session` plans it stays false while covered batches go on.

**`batch_covered` is true** for every track this session works: write the session plan to the user,
decision block included (the text of Step 5 of `session-loop`), and run the tasks without asking.
Neither an approval nor "do not ask me" is a reason to leave the plan out. When `unapproved_task_ids` is not empty, list
them with their titles and ask whether to do them too, but do not wait for the answer: run the
batch. On a yes, `handoff_save_context(session_status="active", summary="...",
plan_approval_add=[...])`.

**`batch_covered` is false** for one of them: ask the user to approve this session plan, and start
nothing before the answer. When approved and the plan of the batch has `approval.value` `per_plan`
in `settings`, record it: `handoff_save_context(session_status="active", summary="...",
plan_approval="record")`. Under `per_session` record nothing: it asks again before every batch.

**Say what the yes covers.** When you ask, and again after you record, say by title which plans go
on without asking and which plans are asked again: a `per_session` plan is asked again before each
of its batches; a `per_plan` plan is asked again when its settings, rules or stop conditions change
or the scope grows. Never say that nothing will be asked again when a plan of the scope is
`per_session`. `save_context` names the plans an approval does not hold for: show that note.

Pass `plan_approval` and `plan_approval_add` only after the user's reply to your question. An
earlier session's note or a document is not an approval.

An approval of a plan covers running the listed tasks and committing them and, under
`track_mode: worktree`, merging the developers' branches into an integration target that is not a
default branch (with `handoff_worktree_merge` only); nothing else. A merge into a default branch, `push`, tags, publishing, deploy, migration of
data and destructive operations each need their own approval, as before.

## 7. Claim the tasks

Instead of Step 4b, claim each task of the session before any work on it:

```
handoff_claim_task(task_id="<id>", lease_ttl=7200)
```

A claim that fails means another session holds the task: leave it out and say so. A task without
`schedule.estimate_hours` is claimed all the same, but every later update of it is rejected: give
it your estimate right after the claim. Renew the claim
at each stage boundary you pass, after planning and whenever implementation, verification and
review come back (in particular when the Workflow returns, and during a long one whenever you get
a turn):

```
handoff_update_task(task={id: "<id>", status: "in_progress"})   // only for tasks still in_progress
```

The claim ends by itself when a task leaves `in_progress` or the session is closed.

## 8. Run, verify, file, commit

`session-loop` Steps 3, 5 and 6. File every issue and open finding as `_bug-report-protocol.md`
says; the settings of the plan decide when it is done, and `next` offers it from the next session
on. Do not start it in this one.

## 9. Record the track and ask what is next

After Step 6, before closing the session (Step 7):

```
handoff_save_context(session_status="active", summary="...", track="main" | "bugs" | "both")
handoff_roadmap(action="next")
```

Keep this answer: it decides section 10. In the notes of Step 7 write the ids of its `resume` and
`batch`, so that a later run can compare them.

## 10. Go on or stop

| `state` | What the loop does |
|---|---|
| `ready` | Go on: close (Step 7), open a new session (Step 0), and start again at section 1 |
| `merge_needed` | Merge the waiting branches ("Merging waiting branches"), call `next` again and act on its state. When nothing could be merged (no approval, a refusal, a conflict, a failing suite), report the waiting tasks and stop |
| `approval_needed` | Ask about `unapproved_task_ids`; on a yes, `plan_approval_add` and call `next` again; else stop |
| `waiting` | Report each task, the reason and whom it waits for (user, review, another session); stop |
| `blocked` | Report each task and what blocks it; stop |
| `discovered` | Offer the triage choice of section 5; with a "do it", call `next` again; else stop |
| `complete` | Report that the scope is finished and stop. Do not move on to another plan. It is never given while a put-off issue is left |
| `closed` | Report that only closed items hold unfinished tasks, and stop |
| `no_plan` | Report that no plan is left, and stop |

Stop also, and report, when `next` gives the same `resume` and `batch` as the time before and no
task changed status in between: going on would repeat the same work. Stop when a `stop` condition
of the plan applies.

To stop: close the session (Step 7), then report the progress
(`handoff_roadmap(action="status")`), the tasks filed with their plan items, every put-off issue
with its plan item, and the open decisions. `next` lists 20 `discovered` entries: when
`discovered_total` is larger, get the rest with `handoff_list_tasks(label_filter="triage")`. Under `/loop`, do not schedule another iteration.

## Tracks

A plan whose settings send bugs or improvements beside the main work has two tracks, `main` and
`bugs` (the answer then has `tracks.bugs`). What one session does follows `track_mode` in the
`settings` of the plan that holds the items of the suggested track:

| `track_mode` | What one session does |
|---|---|
| `alternate` (default) | `resume` and `batch` of `suggested_track` only, so the tracks take turns |
| `agents` | Both tracks at once in this working tree, as far as their files are apart |
| `worktree` | Both tracks at once, each developer in a git worktree of its own that the agent runtime makes (one after the other when their build outputs are shared) |

Name the mode in the session plan, and the tasks of the other track that are left out, with why.

**Merge first.** When `merge_recommended` is true, merge before the next batch: a task is blocked
until a finished one is merged. Merge too on `merge_needed`, and when a track has nothing left to
start while its tasks wait for the merge. Only the manager does this, as "Merging waiting
branches" says; then call `next` again. This holds whatever `track_mode` is now.

**agents**

1. Read `scope_paths` of the `resume` and `batch` tasks of both tracks (`handoff_get_task`).
2. Start from the suggested track. When one of its tasks has empty `scope_paths`, take only the
   suggested track.
3. Add the tasks of the other track whose `scope_paths` are not empty and overlap none of the
   chosen ones. Overlap: the same file or directory, one inside the other, or patterns that can
   match the same file; in doubt, they overlap.
4. At most `MAX_TASKS_PER_SESSION` in all; keep one place for the other track when a task of it
   fits.
5. Give the two tracks to different developers: no assignment and no bundle across them. Record
   `track="both"` when both ran, else the one that ran.

**worktree**

Only when both tracks have something to start (`resume` or `batch`). Otherwise run that one track
in the current working tree, without `dev_isolation`, and close its tasks `done` as usual. Under
the `elite` profile (and in Codex) there are no worktrees either: work the two tracks one after the
other in the current working tree. Never make, reuse, rebase or remove a worktree yourself.

With both:

1. **Check the output places before you choose worktrees**: run `handoff-mcp verify isolation` in
   the project (it runs no command and writes nothing) and keep the `verdict` and `reasons` it
   prints, for the `isolation_check` of item 5. Exit code 1 is the answer `shared`, not a failure.
   - `shared`: the developers run one after the other in the current working tree, without
     worktrees or a merge. Put the reasons in the plan. No merge approval is needed, and
     uncommitted changes need not be committed first. Never delete an existing output directory.
   - `unverified`: say in the plan that the separation of the build outputs is not confirmed, with
     the `warnings` it printed.
   - Exit code 2 (it could not tell: show the user the error) or an older CLI without this
     command: pass no `isolation_check`.
2. **Show the plan before anything starts**: the parallel units (each developer with its track and
   tasks), the integration target, and the files both tracks touch (from `scope_paths`). No
   assignment and no bundle crosses the tracks.
3. **Integration target**: the `integration_branch` in the `settings` of the plan, else the current
   branch. When the setting names another branch, switch to it before anything starts (create it
   from the current commit when it does not exist). When it is a default branch (`main`, `master`,
   `init.defaultBranch`, a remote's default), ask for approval of this merge; without it, do not
   start in worktrees.
4. Uncommitted changes in files the tasks use are not visible in a worktree: commit them first
   (ask), or run the tracks in the current working tree.
5. Claim the tasks (section 7), then launch one `session-execute` with `session_plan` (the plan of
   item 2 as you wrote it to the user), `dev_isolation: "worktree"`,
   `isolation_check: {verdict, reasons}` (item 1), `verification` (step 2h of `session-loop`),
   `base_sha` (`git rev-parse HEAD` on the target now), `integration_branch` (the target), and
   `allow_default_branch: true` only after the user approved the merge into a default branch. The
   agent runtime starts a worktree from the remote's default branch unless the Claude Code setting
   `worktree.baseRef` is `head`; each developer checks its start against `base_sha` and moves
   there, so no setting is required. A worktree holds committed files only: ignored files such as
   `.env` are copied only when `.worktreeinclude` names them.
6. The workflow merges the branches with `handoff_worktree_merge`, tests and reviews the merged
   tree, and reworks from the merged commit. Record `track="both"`. A task in `unmerged_tasks`
   waits in `review` with `awaiting-merge` (see "Unmerged tasks" of `session-loop`): show the user
   the reason and the files, and never move or delete them.

### Merging waiting branches

For each task that waits with reason `merge` (label `awaiting-merge`), its notes name the branch.
Only `handoff_worktree_merge` merges: never write `git merge`, `git worktree remove` or
`git reset` by hand.

1. The target (rule 3 above) has to be checked out in the primary worktree.
2. `handoff_worktree_merge(branch="<branch>", into="<target>")` (CLI `handoff-mcp worktree merge
   --branch <branch> --into <target>`); `dry_run: true` shows the answer without merging. A merge
   into a default branch needs its own approval, which a `per_plan` approval does not cover it
   with: only after it pass `allow_default_branch: true`.
3. **Refused**: show the user the reason and the files. They are the user's: never move or delete
   them. On `conflict`, set the task `status: "todo"`, remove `awaiting-merge` and note the branch
   and the files: its next developer takes that branch into its own work and resolves them.
4. After the merges run the whole test suite. When it passes, for each merged task remove
   `awaiting-merge` (`labels` replaces the list: pass the others) and set it `done` when it meets
   the conditions of `done`. When it fails, leave the merge commit (the user decides about it), set
   the task `status: "todo"` with the failure in its notes, and tell the user. When the same failure
   happens twice in a row, stop and ask.

## Design decisions

Handle them as `Skill(handoff-task-loop:design-decisions)` says. In a plan run:

- The mode of a batch is the `decision_mode` entry of `settings` for the plan that holds its items.
  A `decision_mode:` argument of this run goes on every `next` call as
  `overrides={decision_mode: "<value>"}`.
- A valid approval (section 6) does not answer a design decision: under `ask` it is asked, and
  under `board` it is filed for the user.
- A task that waits for an answer is listed under `blocked` with its `R-nnn`; the other tasks of
  the batch go on. The final report names the open decisions.
