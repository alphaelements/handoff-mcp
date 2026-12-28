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
  `handoff_review_add(title=..., category=..., item_type="decision", task_id=...,
  recommended="<option>", provisional=true, body=...)`. Use the design-decision
  category the board already has (`設計判断` on a default board).
- In the body, give the options with their trade-offs, one checkbox per option,
  all left unticked, with the recommended one first and marked
  "(recommended, in progress)", and what switching later would cost. Do not use
  `##` or `###` headings there.
- The user answers by ticking an option, by ticking the item's `確認済み`
  (confirmed) checkbox to accept the recommendation, or by writing a memo. Read
  the answers at the start of each session.
- This also applies inside `/session-loop` and `/bugfix-loop`: record such choices
  instead of asking about them while planning. The session plan itself still needs
  approval.
- Never go ahead on a recommendation for pushing, publishing, irreversible
  deletion, irreversible data migration, costs or contracts, rewriting a baseline
  the user approved, merging into the default branch, or anything a `stop` section
  of a plan names. Record the question without `provisional`, set the task to
  `blocked` with `waiting for R-nnn` in its notes, and continue with work that does
  not depend on it.
- To be asked first instead, set `[session_loop] decision_mode = "ask"` in
  `.handoff/config.toml` (one run: `decision_mode: ask`). Then ask before
  implementing any design decision the spec does not settle.
