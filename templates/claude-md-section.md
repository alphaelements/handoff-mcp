## Session Handoff

This project uses handoff-mcp for session continuity.
Follow the `handoff` skill for session start, during-work, and session-end procedures.

### Requirements, plans and the roadmap

- New requirements, specs and plans go in `.handoff/` documents (`handoff_doc_save`),
  unless the Documentation Contract section names another source of truth. Keep
  one copy only, and no hand-written progress file.
- Save a plan with `doc_type="plan"` and `layer="requirement"`: one
  `## PL-<NUMBER> <name>` heading per phase, with `- order: <n>` and, if the
  project has milestones, `- milestone: <name>` directly under it. Without the
  layer the headings do not become plan items. `PL-` numbers are unique across
  the whole project: a second plan continues the numbering.
- The first document with a layer turns on requirement-link checks for every
  task. Link each task to a requirement or plan item, or, when the user agrees
  that it needs none, label it `no-trace`.
- When the project has a plan, put every new task on the roadmap without being
  asked, including bugs and follow-ups found during work. Link it to the `PL-`
  item it belongs to (for something found during work, the item of the task you
  were working on), and set `schedule.milestone` to the milestone of that item. A
  requirement link alone does not put a task on the roadmap.
- If no item fits, do not change the plan on your own: report the task as not on
  the roadmap and propose the item to add.
- `plan_items` sets the plan items of a task and `requirement_ids` its
  requirements, e.g. `plan_items: ["PL-001"], requirement_ids: ["FR-003"]`. Each
  replaces the ids of its own kind, so read the current links first, pass the
  full list, and check the reply for "Could not resolve" and "ambiguous".
- Before closing a session, report the tasks you created and the `PL-` item of
  each, or "none".

### Design decisions

- When the spec does not settle a choice that users will notice or that is costly
  to change later, take the option you recommend, continue, and record it with
  `handoff_review_add(title=..., category=..., item_type="decision", task_id=..., body=...)`.
  Use the design-decision category the board already has (`設計判断` on a default board).
- In the body, give the options with their trade-offs, one checkbox per option,
  all left unticked, with the recommended one first and marked
  "(recommended, in progress)", and what switching later would cost. Do not use
  `##` or `###` headings there.
- The user answers by ticking one option and then the item's `確認済み` (confirmed)
  checkbox, or by writing a memo. Until then the item stays pending.
- This also applies inside `/session-loop`: record such choices instead of asking
  about them while planning. The session plan itself still needs approval.
- Never go ahead on a recommendation alone for pushing, publishing, deleting data,
  irreversible migrations, costs or contracts. Record the question, wait for the
  answer, and continue with work that does not depend on it.
- To be asked first instead, replace the rules of this section with: "Ask me
  before implementing any design decision the spec does not settle."
