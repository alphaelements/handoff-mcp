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
`ask`.

**Decision block.** State the mode, its source and how to change it before starting. Every plan
you present, for a task run and for a plan run (also under a recorded approval), has these four
lines in the response language, every time, also when the count is 0:

```text
Design decisions: <board|ask> - <goes on with the recommendation, you confirm later | asks you first>
Set by: <this run's argument | the plan "<title>" | config.toml | the default>
To change: this run, `decision_mode: <the other mode>`; for good, <how>
Open provisional decisions: <count> - <R-nnn title; ... | none>
```

For good: the plan's setting when the plan sets it (change it on the user's word with
`handoff_roadmap(action="configure", doc_id="<plan>", settings={decision_mode: "<other>"},
confirmed=true)`), else `[session_loop] decision_mode = "<other>"` in `.handoff/config.toml`. The
open decisions are the items of `handoff_review_list(status_filter="pending")` with
`provisional: true`, read when you present the plan.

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

Every item has this shape, also one for a decision found while planning. When a developer's report
lacks a part of it (an option, its good or bad, the recommendation, what switching takes), complete
it from the report and the code before filing:

```
handoff_review_add(
  title="<what is decided>",
  category="設計判断",
  item_type="decision", task_id="<task>",
  recommended="<option A> (recommended; the work goes on with this)", provisional=true,
  body="""To decide: <what has to be decided, and why the spec does not settle it>

- [ ] <option A> (recommended; the work goes on with this)
- [ ] <option B>

**<option A>**: good: <...> / bad: <...>

**<option B>**: good: <...> / bad: <...>

To switch: <what to change to take another option (files, behaviour) and about how long>

Changes of this decision: <file: the functions or tests that are this decision's own>""")
```

`category` is the board's design decision category (設計判断 on a default board). Recommended option
first, two options or more, no box ticked, no `##` or `###` headings, comparison images for visual
changes. In Japanese the fixed words are 決めること, 推奨。この案で進めています, 良い点, 困る点,
別の案にする場合 and この判断の変更箇所. An item that is not provisional marks its choice
`recommended` (推奨) only, and ends with `Files` (対象ファイル). A server that rejects them as
unknown arguments (v0.51.x) takes the item without `recommended` and `provisional`.

Then add the `R-nnn` to the task notes and to the commit message: one commit per decision where the
files allow it. Only the files that hold more than one decision are committed together, in one
commit that names all the ids. Check that every item of a shared commit names its own functions or
tests before the commit, and add what is missing with `handoff_review_update`.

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
