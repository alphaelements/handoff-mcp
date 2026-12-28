# Design decisions

The Manager follows this for every batch. A **design decision** is a choice that the spec, the
requirements and the instructions do not settle and whose answer changes what users see or how
costly a later change is. What they settle, internal names and small details are not. A question
no recommendation can answer (what the user wants at all, which scope) is asked in both modes.

## Which mode

`board` (default) goes on with the recommended option and files the decision for later
confirmation; `ask` asks before the part that depends on the answer is implemented. The first
source that gives a value wins:

1. `decision_mode: ask|board` in the user's request. An unknown value: stop and name `board` and
   `ask`.
2. The plan's setting, for work on a plan item: `decision_mode` in `settings` of
   `handoff_roadmap(action="next")` (pass the request's value as
   `overrides={decision_mode: "..."}` on every call), or of
   `handoff_roadmap(action="configure", doc_id="<plan>")` with no `settings` outside a plan run.
   Use the value as the server gives it.
3. Without a plan, `session_loop.decision_mode` of `handoff_get_config`.
4. Else `board`.

An empty string is not set. Any other value, or a configuration or plan that cannot be read, means
`ask`. State the mode, its source and how to change it before starting (`[session_loop]
decision_mode = "ask"` in `.handoff/config.toml`, or `decision_mode: ask` for one run).

## Never with the recommendation

In both modes these wait for the user's answer: push; publishing; irreversible deletion; an
irreversible data migration; costs or contracts; rewriting a baseline the user approved; merging
into the default branch; anything a `stop` section of the plan names. File the question as below
without `provisional`, with every choice as a checkbox (including not doing it), set the task
`blocked` with `waiting for R-nnn` in its notes, and go on with independent work. Once answered,
set it back to `todo`.

## Filing (Manager only)

Developers report their decisions; only the Manager files them. Under `board`, file the decisions
found while planning before delegating the work, and each reported one before the task is closed
or committed. Under `ask`, ask the user instead and delegate the dependent part only after the
answer.

Do not file the same decision twice: look at `handoff_review_list(status_filter="pending")` and
`handoff_review_read` for the same `task_id`, and at the `R-nnn` ids in the task's notes.

```
handoff_review_add(title="<what is decided>",
  category="<the board's design decision category; 設計判断 on a default board>",
  item_type="decision", task_id="<task>", recommended="<option>", provisional=true,
  body="<what to decide>\n\n- [ ] <option A> (recommended; the work goes on with this)\n- [ ] <option B>\n\n<good and bad of each>\n\nTo switch: <what to change and about how long>.")
```

Recommended option first, no box ticked, no `##` or `###` headings, comparison images for visual
changes. Then add the `R-nnn` to the task notes and to the commit message: one commit per decision
where the files allow it, else one commit naming all of them, with each item saying which changes
are its own.

## Reflect the answers (at the start)

When `review_board.answered_count` is above 0, read
`handoff_review_list(status_filter="answered")` and `handoff_review_read` per item. For a
`decision` item, first match wins:

| Answer | What to do |
|---|---|
| A memo | Read it first. Plain agreement with the recommendation: approval. Else say what you read and reflect it, or ask |
| Two or more ticks | Ask |
| Only the recommended tick, or a `provisional` item with only the confirmation box | Approval. Not `provisional`: apply that choice, nothing was done yet |
| One other choice | `provisional`: rework. Otherwise apply the choice |
| Not `provisional`, only the confirmation box | A failure: leave it unresolved |

A ticked choice with `recommended_selected` null: ask. Rework: correct the spec, create a task with
the label `rework` and `origin_task_id` = the item's `task_id` (it goes to the same plan item and
comes first), add it to the `dependencies` of unstarted tasks built on the old choice, and include
what finished ones built. Resolve an item with `handoff_review_resolve` only after it was
reflected. Unanswered items do not stop the work.

## Show the open decisions

Count and titles of unanswered `provisional` items: before starting, before asking to approve a
push or publishing (`handoff_release_check` lists them in `pending_decisions`), and in the final
report.
