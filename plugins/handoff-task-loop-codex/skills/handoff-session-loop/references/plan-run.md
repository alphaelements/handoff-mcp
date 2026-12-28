# Running a plan

The Manager follows this when the run follows a plan: `plan: <selector>`, or no task ids and
`handoff_roadmap(action="next")` answers something other than `no_plan`. It replaces the selection
of `todo` tasks and the end of the loop in `SKILL.md`; the developer, tester and reviewer stages
and the completion of a task are unchanged.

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
started, ask the questions of `references/plan-settings.md`, in one message, including what to do
with the bugs and improvements already on the plan. This loop runs the same stages whatever
`profile` says: leave question 5 out and record its recommendation. Record the answer as the
reference says, then call `next` again without `selector`. Without an answer, record nothing and go
on with the values in force.

A confirmed plan is not asked again: show the `settings` of each plan with their source and what
they mean, and say that any of them can be changed by saying so. Change them only when the user
tells you a value: `handoff_roadmap(action="configure", ..., confirmed=true)` records the user's
choice. A later wish changes that one setting (section 7 of the reference); report the change and
call `next` again.

## 4. Make tasks for items that have none

For each of `unlinked_items` marked `before_batch`, read the item and create its leaf tasks with
`plan_items`, done criteria, an estimate and `requirement_ids` or the label `no-trace`. Then call
`next` again. Leave items without `before_batch` alone: they are split when the run reaches them.

## 5. The tasks of this session

Work one track, `suggested_track` (else `main`): `tracks.<track>.resume`, then `.batch`, in order,
at most five. Do not add tasks from `queued`, and do not reorder by your own priority. Show the
plan: scope, track, tasks, settings, `waiting` and `blocked` with reasons,
open Review Board decisions, the number of unfinished tasks on no plan, and the approval.

For `discovered` issues ask: do it (remove the `triage` label; under a valid approval add it with
`plan_approval_add`; call `next` again), later (leave it), or drop it (`skipped`). Ask about those
with `blocks` first. Without an answer they are not run.

## 6. Approval

- `approval.valid` is true: run without asking. List `unapproved_task_ids` and ask about them, but
  run the batch without waiting; on a yes pass `plan_approval_add=[...]`.
- `approval.valid` is false: ask the user to approve the plan and start nothing before the answer.
  When the plan of the batch has `approval` `per_plan`, record it with
  `handoff_save_context(..., plan_approval="record")`. With `per_session` ask before every batch.

Record an approval only after the user's reply: an earlier session's note or a document is not an
approval. It covers running the listed tasks and committing them, not `push`, tags, publishing,
deploy, migrations or destructive operations, which need their own approval as before.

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
| `merge_needed` | the tasks waiting for a merge; this loop merges no branch |
| `approval_needed` | ask about the unapproved tasks first; on a yes, add them and call `next` again |
| `waiting` | each task and whom it waits for |
| `blocked` | each task and what blocks it |
| `discovered` | ask the triage question of section 5; with a "do it", call `next` again |
| `complete` | the scope is finished; do not move on to another plan |
| `closed` | only closed items hold unfinished tasks |
| `no_plan` | no plan is left |

Stop as well when `next` gives the same `resume` and `batch` as before and no task changed status,
or when a `stop` condition of the plan applies. Finish with `handoff_roadmap(action="status")`,
the filed tasks with their plan items, the issues waiting for triage and the open decisions.

A plan with a second track (`bugs`) is worked one track per session. When the plan's `track_mode`
is `agents` or `worktree`, say in the session plan that this run still takes one track per session;
it merges no branch.

Design decisions follow `references/decisions.md`: the mode of a batch is the `decision_mode` of
the plan that holds its items. A valid approval (section 6) does not answer a design decision.
