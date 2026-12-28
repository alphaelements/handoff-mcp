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
  files it is in). It cannot be changed later.
- `labels`: `found-during-loop` and its kind, `bug` for a defect, else `improvement` or `spec`.
- `scope_paths`: the files of its location, without line numbers.
- `requirement_ids`: the requirement of the origin task that applies (a bug belongs to the one it
  violates). No requirement needed: the label `no-trace`. A missing requirement: say so in the
  notes and ask the user; do not invent one. Without requirement documents, neither.

With an active plan, add the label `triage` only when the plan's setting for the kind is `ask`
(`found_bugs` for `bug`, `found_improvements` otherwise). Read it from the `settings` of the last
`next` answer, or from `handoff_roadmap(action="configure", doc_id="<plan>")` with no `settings`,
which changes nothing.

## Place on the roadmap

Every issue goes on the roadmap. Settle the `roadmap_placement` line of the creation yourself; do
not ask the user to add it to the plan. When it is not placed (or closing the session warns
`ROADMAP_UNPLACED_IN_SESSION`), set `plan_items` to the fitting candidate, or note why it belongs
to no plan and add the label `no-roadmap` (`labels` replaces the list, so pass the others).

`plan_items` replaces the place on the plan only. `requirement_ids` replaces the requirement links
and keeps the plan items. The `link` op of `handoff_trace_update` only adds.

## A blocking bug

When the current task cannot be finished without the fix:
`handoff_update_task(task={id: "<origin>", status: "todo", dependencies: ["<existing>", "<bug>"]})`.
`dependencies` replaces the list. Use `todo`, not `blocked`, and say why with `notes_append`.

## After filing

Record each filed task in the active session's notes with `handoff_update_session`. In a plan run a
filed issue is not started in the session that found it; without a plan, not in the current loop.
Report each filed task with its plan item (or why it has none) and whether it waits for triage.
