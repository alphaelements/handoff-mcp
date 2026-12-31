# Continue the plan

For a request to go on with a plan: "continue the plan", "continue the roadmap",
「P0計画の続きを実施して」, 「ロードマップの続き」. No progress file is needed: the plan
documents, the tasks and the last session say where the work stands.

## The selector

Pass only the words that name the plan, never the whole request. A selector can be a plan's slug
or id, a plan item id, a milestone, or a word of a title or priority.

| Request | Selector |
|---|---|
| 「P0計画の続きを実施して」 | `P0` |
| "continue the billing plan" | `billing` |
| 「ロードマップの続き」, "continue the roadmap" | none |

## With the task-loop plugin

- Claude Code: run `/session-loop` with `plan: P0` as its argument (no argument when the request
  names no plan).
- Codex: `$handoff-session-loop plan: P0`. That skill starts only when the user invokes it, so
  tell the user the command.

The loop does the rest: it shows the plan, asks for the approval, and goes on or stops.

## Without the plugin

1. `handoff_roadmap(action="next", selector="P0")` (no `selector` when none is named). With
   `ambiguous: true`, show the candidates and ask. `state: "no_plan"`: there is no plan; choose
   from the `todo` tasks as usual.
2. Read every section named in `guidance[].truncated_sections` in full
   (`handoff_doc_get(doc_id=..., format="section", seq=...)`) before starting. `rules` apply to the
   work; a `stop` condition ends it.
3. Record the scope: `handoff_save_context(session_status="active", summary="...",
   plan_scope=[{doc_id, items}])`. Pass the selector only this once. When a plan of the scope has no
   `confirmed_at` in `settings`, ask the questions of [plan-settings.md](plan-settings.md), record
   the answer and call `next` again. A confirmed plan is not asked again.
4. Show what `tracks.<suggested_track or main>` holds in `resume` and `batch`, what waits or is
   blocked, and the issues in `discovered` (ask: do it, later, or drop it; one that is put off
   and has `off_roadmap` goes on an open plan item, never under `no-roadmap`). Items in
   `unlinked_items` marked `before_batch` get their tasks first, then ask `next` again: call
   `handoff_trace_tasks(mode="propose", plan_item=...)` and write one task per deliverable
   (`title`, `notes`, `done_criteria`, `scope_paths`, `estimate_hours`, `requirement_ids`,
   `plan_items`). Put a task listed in `outside_tasks` on the item with `plan_items`, or ask which
   item is to do it when it is on another one (if the other: move the requirement to its `covers`). The approval of step 5 comes after the tasks were made, so that
   the user approves what will be done. Fill in `notes` and `scope_paths` of a task with
   `needs_detail` from its requirements before starting it.
   Name the stop conditions of the plan too (`guidance`, `stop`). A batch holds one item, so list
   each entry of `item_heads` (given when several items are open) whose task is not among these,
   with its next task or its `state`: with one item per lane, this shows every lane.
5. Unless `approval.batch_covered.<track>` is true (an approval covers all of that `resume` and
   `batch`; approvals are judged per plan, see `approval.plans`), ask the user to approve before
   starting. When the plan's `approval` is `per_plan`, record the yes with
   `plan_approval="record"`, and say which plans are still asked about every time. Pushing, publishing,
   deploying and destructive operations are approved separately, as always.
6. `handoff_claim_task(task_id=..., lease_ttl=7200)`, do the work, and file what you find with
   `origin_task_id` (kind label `bug`, `improvement` or `spec`, plus `found-during-loop`).
7. Record `track` (`main` or `bugs`), call `next` again, and continue while `state` is `ready`.
   Any other state: say what it is waiting for and stop. Do not move on to another plan.
