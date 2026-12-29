# Filing found issues

The Manager files every issue a developer, tester or reviewer reports outside its task, and every
finding left open, before closing the task it was found in. Check `handoff_list_tasks` for a
duplicate first, then create one task per issue with `handoff_update_task`:

- `title` with a `[bug]`, `[improvement]` or `[spec]` prefix; `status` `todo`; `priority` by
  severity; `done_criteria` saying what resolves it.
- `notes`: the description, reproduction, proposal and relationship to the task it was found in,
  with the originating task ID and session ID.
- `links`: each `file:line` of its location, and the spec documents.
- `origin_task_id`: the task being worked on when it was found (in a bundled `t1+t2`, the one whose
  files it is in; while planning, see "Found while planning"). It cannot be changed later.
- `labels`: `found-during-loop` and its kind, `bug` for a defect, else `improvement` or `spec`.
- `scope_paths`: the files of its location, without line numbers. Every issue whose place is known
  gets `scope_paths`, whatever its kind.
- `requirement_ids`: the requirement of the origin task that applies (a bug belongs to the one it
  violates). Use `no-trace` only when no requirement is needed (tooling, a refactoring, test setup,
  wording). A missing requirement, such as a defect in behaviour that no requirement describes:
  write `needs a requirement: <what>` in the notes and ask the user; do not invent one and do not
  add `no-trace`. Without requirement documents, neither.

With an active plan, add the label `triage` only when the plan's setting for the kind is `ask`
(`found_bugs` for `bug`, `found_improvements` otherwise). Read it from the `settings` of the last
`next` answer, or from `handoff_roadmap(action="configure", doc_id="<plan>")` with no `settings`,
which changes nothing.

## Found while planning

An issue found while planning has no task under way.

- When what it touches belongs to the scope of exactly one task of the plan, that task is its
  `origin_task_id`. Otherwise give it no `origin_task_id` and say why in the notes.
- File nothing and change nothing (no task, dependency, label, status or plan document) before the
  user has seen the plan, except what the user asked for. List each issue in the plan with its
  place, proposed origin and proposed dependency, and note them in the session with
  `handoff_update_session` so that they are not lost.
- File them after the user's answer, or right after showing a plan that runs without asking.

## Place on the roadmap

Every issue goes on the roadmap. Settle the `roadmap_placement` line of the creation yourself; do
not ask the user to add it to the plan. When it is not placed (or closing the session warns
`ROADMAP_UNPLACED_IN_SESSION`), set `plan_items` to the fitting candidate, or note why it belongs
to no plan and add the label `no-roadmap` (`labels` replaces the list, so pass the others). An issue
with `triage` always gets a plan item, never `no-roadmap`: that of the work it was found in, else
the last open one.

`plan_items` replaces the place on the plan only. `requirement_ids` replaces the requirement links
and keeps the plan items. The `link` op of `handoff_trace_update` only adds.

## A blocking bug

When the current task cannot be finished without the fix:
`handoff_update_task(task={id: "<origin>", status: "todo", dependencies: ["<existing>", "<bug>"]})`.
`dependencies` replaces the list. Use `todo`, not `blocked`, and say why with `notes_append`.

## After filing

Every issue you named to the user, in a plan, a report or a closing message, is filed before the
session closes; one the user says to drop is filed and set `skipped`.

Record each filed task in the active session's notes with `handoff_update_session`. In a plan run a
filed issue is not started in the session that found it; without a plan, not in the current loop.
Report each filed task with its plan item (or why it has none) and whether it waits for triage.
