# Running a plan

The Manager follows this when the run follows a plan: `plan: <selector>`, or no task ids and
`handoff_roadmap(action="next")` answers something other than `no_plan`. It replaces the selection
of `todo` tasks and the end of the loop in `SKILL.md`; the developer, tester and reviewer stages
and the completion of a task are unchanged.

Moving a hand-written progress file to a plan ("from now on just say continue") is a procedure of its
own: follow `plan-migration.md` of the `handoff` skill before you save the plan.

## 1. Take over a session that was left open

When `next` has a `waiting` entry (`leased` or `other_session`) whose `session_id`, or a `resume`
entry whose `previous_session_id`, is listed in `adoptable_sessions` of `handoff_load_context`, ask
the user whether to take that session over. It may still be at work, so no answer means no. To
take it over, call `handoff_load_context(session_id="<id>", adopt=true)`, then close the session
you opened for this run with `handoff_save_context(session_id="<yours>", summary="Replaced")`, so
that only one is yours. Call `next` again.

## 2. Get the work

Call `handoff_roadmap(action="next", selector="<selector>")` on the first call of the loop only;
later calls, and a run without a selector, pass no `selector`.

- `ambiguous: true`: show the `candidates`, ask, and call again with the chosen plan or item.
- An error, or `no_plan` for a `plan:` selector: report it, close the session and stop. Never fall
  back to all `todo` tasks.
- `warnings`: show them. `ROADMAP_SESSION_AMBIGUOUS`: pass `session_id` on every call.
- When `state` is not `ready`, there is nothing to run: act on it as section 10 says.
- Record the scope of the first answer: `handoff_save_context(session_status="active",
  summary="...", plan_scope=[{doc_id, items}])` from `scope`. It is the loop's scope: when a later
  answer holds a plan or item outside it, report and stop.
- `guidance` holds `rules`, `decisions`, `stop` and `done` per plan. Read every section of
  `truncated_sections` with `handoff_doc_get(doc_id="<doc_id>", format="section", seq=<seq>)`
  before planning or delegating anything. `stop` holds the conditions that end the loop: check them
  before each session and each task, and when one applies, stop and ask the user. Pass `rules`,
  `decisions`, `done` and the text of `stop` to the developers.

With several plans in the scope, a batch follows the settings and guidance of the plan that holds
its items (`handoff_roadmap(action="status")` lists the item ids of each plan).

## 3. Plan settings

A plan whose `settings` have no `confirmed_at` is run for the first time: before anything is
started, read `references/plan-settings.md` (never ask from memory) and ask its questions in one
message of plain text, with every choice and consequence, including what to do with the bugs and
improvements already on the plan. This loop runs the same stages whatever
`profile` says: leave question 5 out and record its recommendation. Record the answer as the
reference says, then call `next` again without `selector`. Without an answer, record nothing and go
on with the values in force.

A confirmed plan is not asked again: show the `settings` of each plan with their source and what
they mean, and say that any of them can be changed by saying so. Change them only when the user
tells you a value: `handoff_roadmap(action="configure", ..., confirmed=true)` records the user's
choice. A later wish changes that one setting (section 7 of the reference); report the change and
call `next` again.

## 4. Make the tasks of the item that is up

For each of `unlinked_items` marked `before_batch: true` (it has no tasks, `missing` names requirements
nobody has a task for, or `outside_tasks` names tasks for them that are not on the item):

1. Read the item, the requirements in `covers`, and what the items before it left. When the item no
   longer holds, propose the change and wait for the user. An item with nothing left to do is closed
   with the user's agreement: `handoff_doc_verify(action="set_dev_stage", doc_id=...,
   sub_item_id="<item id>", dev_stage="verified")`, and the reason in its text.
2. Without requirements (`covers` is empty), say that they are to be written first and stop; for a
   small item the user may agree to tasks labelled `no-trace`.
3. Unless the trace profile is `minimal` or `bugfix`, make the acceptance items of these requirements
   only: `handoff_trace_scaffold(items=[<ids of missing>], target_doc=..., mode="preview")`, then
   `"apply"`. Without a document of the layer `acceptance`, save an empty one first.
4. Put a task of `outside_tasks` that is on no item on this one with `plan_items`; ask about one that
   is on another item. When the other item is to do it, move the requirement from `covers` of this item
   to `covers` of that one.
5. `handoff_trace_tasks(mode="propose", plan_item="<item id>")` gathers the material. Create one task
   per deliverable with `title`, `notes`, `done_criteria`, `scope_paths`, an estimate,
   `requirement_ids` and `plan_items`. An automated test gets no task; checks by hand share one,
   linked with `requirement_roles` as `executes`. A screen with a `mock` gets a task that compares it
   with its golden screenshot. Nine tasks or more: propose to split the item.
6. Call `next` again; `missing` has to be empty. Show the tasks with the session plan.

A task with `needs_detail: true` has nothing but its title: add `notes` and `scope_paths` from its
requirements before starting it. Leave items without `before_batch` alone: they are split when the run
reaches them.

## 5. The tasks of this session

Work one track, `suggested_track` (else `main`): `tracks.<track>.resume`, then `.batch`, in order,
at most five (with two tracks, `agents` and `worktree` add the other one: see Tracks, and merge
first when it says so). Do not add tasks from `queued`, and do not reorder by your own priority. Show the
plan: scope, track, tasks, settings, `waiting` and `blocked` with reasons,
the decision block of `decisions.md`, the number of unfinished tasks on no plan, and the approval.

The plan always names the stop conditions of the plan: the `stop` text of `guidance`, per plan, or
that the plan has none. It also shows the other items: list each entry of `item_heads` (given when
several items of the scope are open) whose `task_id` is not one of this session's tasks, or that
has none, with its next task or its `state` (`ready` with `remaining` 0: its tasks are not made
yet). Naming the item (`plan: <item id>`) works it; do not add its tasks to this session.

The plan also says whether specs will be written: this loop writes none unless a task asks for
them. Issues found while planning are listed with their proposed origin and filed after the user
has seen the plan (`references/issues.md`, "Found while planning").

For `discovered` issues ask: do it (remove the `triage` label; when `approval.plans` shows that the
approval of its plan holds, add it with `plan_approval_add`; call `next` again), later, or drop it
(`skipped`). Ask about those with `blocks` first. Later, or without an answer, they are not run but
stay on the plan: one with `off_roadmap` is put on an open plan item now with `plan_items` (that of
the work it was found in, else the last open one). Put-off work never gets `no-roadmap`.

## 6. Approval

An approval is judged per plan. `approval.plans` says for each plan whether a recorded approval of
it holds (only a `per_plan` plan can have one), and `approval.batch_covered.<track>` whether an
approval covers every task of `resume` and `batch` of that track: that decides whether to ask.
`approval.valid` is true only when every plan of the scope has a holding approval.

- `batch_covered` is true for every track this session works: write the session plan to the user,
  then run without asking. Neither an approval nor "do not ask me" is a reason to leave the plan
  out. List
  `unapproved_task_ids` and ask about them, but run the batch without waiting; on a yes pass
  `plan_approval_add=[...]`.
- `batch_covered` is false for one of them: ask the user to approve the plan and start nothing
  before the answer. When the plan of the batch has `approval` `per_plan`, record it with
  `handoff_save_context(..., plan_approval="record")`. With `per_session` ask before every batch.

Say what the yes covers, when you ask and again after recording: name by title which plans go on
without asking and which plans are asked again (a `per_session` plan before each of its batches; a
`per_plan` plan when its settings, rules or stop conditions change or the scope grows). Never say
that nothing will be asked again when a plan of the scope is `per_session`.

Record an approval only after the user's reply: an earlier session's note or a document is not an
approval. It covers running the listed tasks and committing them, and merging branches that wait
with `awaiting-merge` into a target that is not a default branch. A merge into a default
branch, `push`, tags, publishing, deploy, migrations or destructive operations need their own
approval as before.

## 7. Claim the tasks

Before delegating, `handoff_claim_task(task_id="<id>", lease_ttl=7200)` for each task; leave out a
task whose claim fails. A task without `schedule.estimate_hours` is claimed all the same, but
later updates of it are rejected: give it your estimate right after the claim. Each time a developer, tester or reviewer report comes back, renew with
`handoff_update_task(task={id: "<id>", status: "in_progress"})` for the tasks still in progress.

## 8. Run, verify, file

Run the stages of `SKILL.md`. File every issue and open finding as `references/issues.md` says.

## 9. Record the track and ask what is next

After the tasks are settled, and before closing the session, call
`handoff_save_context(session_status="active", summary="...", track="main")` (or `"bugs"`,
`"both"`), then `handoff_roadmap(action="next")`. Close the session, noting the ids of `resume`
and `batch`.

## 10. Go on or stop

Go on only when `state` is `ready`: open a new session and start again at section 1, without
`selector`. Otherwise report and stop:

| `state` | Report |
|---|---|
| `merge_needed` | merge the waiting branches (Tracks), then call `next` again and act on its state; when nothing could be merged, report the waiting tasks |
| `approval_needed` | ask about the unapproved tasks first; on a yes, add them and call `next` again |
| `waiting` | each task and whom it waits for |
| `blocked` | each task and what blocks it |
| `discovered` | ask the triage question of section 5; with a "do it", call `next` again |
| `complete` | the scope is finished; do not move on to another plan |
| `closed` | only closed items hold unfinished tasks |
| `no_plan` | no plan is left |

Stop as well when `next` gives the same `resume` and `batch` as before and no task changed status,
or when a `stop` condition of the plan applies. Finish with `handoff_roadmap(action="status")`,
the filed tasks with their plan items, every put-off issue with its plan item, and the open
decisions. When `discovered_total` is larger than the list, get the rest with
`handoff_list_tasks(label_filter="triage")`.

## Tracks

A plan with a second track (`bugs`, then `tracks.bugs` is in the answer) is worked as `track_mode`
in the `settings` of the plan that holds the suggested track's items says. Name the mode in the
session plan.

| `track_mode` | What one session does |
|---|---|
| `alternate` (default) | `resume` and `batch` of `suggested_track` only, so the tracks take turns |
| `agents` | Both tracks in this working tree, as far as their files are apart |
| `worktree` | Both tracks, one after the other: Codex makes no worktrees |

**Merge first.** When `merge_recommended` is true, merge before the next batch; merge too on
`merge_needed`, and when a track has nothing left to start while its tasks wait for the merge.
`references/tracks.md` says how. Then call `next` again.

**agents.** Read `scope_paths` of the `resume` and `batch` tasks of both tracks. Start from the
suggested track; when one of its tasks has empty `scope_paths`, take only the suggested track. Add
tasks of the other track whose `scope_paths` are not empty and overlap none of the chosen ones
(same file or directory, one inside the other, or matching patterns; in doubt, they overlap). At
most five in all, and keep one place for the other track when a task of it fits. Give the tracks to
different developers. Record `track="both"` when both ran, else the one that ran.

**worktree.** Only when both tracks have something to start: follow `references/tracks.md`,
which runs them one after the other in the current working tree. Otherwise run that one track.
Either way close the tasks `done` as usual.

Design decisions follow `references/decisions.md`: the mode of a batch is the `decision_mode` of
the plan that holds its items. A valid approval (section 6) does not answer a design decision.
