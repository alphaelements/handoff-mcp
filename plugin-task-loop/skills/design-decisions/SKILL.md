---
name: design-decisions
description: How /session-loop and /bugfix-loop handle a choice the spec does not settle - decision_mode board (go on with the recommendation and file it on the User Review Board) or ask (ask first), what always waits for the user, and how the answers are reflected. Followed by those loops; not started on its own.
---

# Design decisions in a loop

A **design decision** is a choice that the spec, the requirements and the instructions do not
settle and whose answer changes what users see or how costly a later change is. Not one: what the
spec already settles, internal names and small implementation details, and the approval of a
session plan. A question no recommendation can answer (what the user wants at all, which scope) is
asked in both modes.

## 1. Which mode (`decision_mode`)

`board` goes on with the recommended option and files the decision for later confirmation.
`ask` asks before the part that depends on the answer is implemented. The first source that gives a
value wins:

1. The argument `decision_mode: ask|board` of this run. An unknown value is an error: stop and
   name the two valid values, `board` and `ask`. Never substitute one.
2. The plan's setting, when the work is on a plan item: the `decision_mode` entry of `settings`.
   - A plan run reads it from `handoff_roadmap(action="next")`. Pass the argument of source 1 on
     every `next` call as `overrides={decision_mode: "<value>"}`.
   - A task run or `/bugfix-loop` on a planned task reads it with
     `handoff_roadmap(action="configure", doc_id="<plan>")` and no `settings`, which changes nothing.
   The server has then applied sources 2 to 4 and names the source (`plan`, `config`, `default`):
   use its value as it is. It does not let an unconfirmed `board` of a plan override an `ask` of
   `config.toml`.
3. Without a plan: `session_loop.decision_mode` of `handoff_get_config`.
4. Else `board`, the default.

An absent key or an empty string is not set. A value other than `board` or `ask`, or a
configuration or plan document that cannot be read, means `ask`: say why. When a batch holds tasks
of several plans and one of them says `ask`, the session runs as `ask`.

**In the session plan**, state the mode, its source and how to get the other one, for example
`Design decisions: board (default). To be asked before each one: decision_mode: ask for this run,
or [session_loop] decision_mode = "ask" for the project.` For the project:
`handoff_update_config(updates={"session_loop": {"decision_mode": "ask"}})`, which keeps the other
keys of the section. For one plan: `handoff_roadmap(action="configure", ...)`, only on the user's
word.

## 2. Who files

Only the manager files items on the Review Board. Developer agents report what they met under
`design_decisions` (`/session-loop` returns them in the workflow result; each entry says
`implemented` and `stop`).

## 3. Never with the recommendation

In both modes these wait for the user's answer:

- push
- publishing (a release, a package, a deploy)
- irreversible deletion
- an irreversible data migration
- costs or contracts
- rewriting a baseline that the user approved (a golden image, an approved spec or value)
- merging into the default branch
- anything a `stop` section of the plan document names

A developer agent sees only its instructions: copy the text of the plan's `stop` section into the
`instructions` of each task of that plan (a plan run has it in `guidance`; otherwise read the
section of the plan document marked `- section: stop`).

When a task reaches one:

1. File it as in section 4, but without `provisional`, and with `task_id`. Every choice is a
   checkbox, including the one that says not to do it, so that a tick answers it.
2. Set the task `blocked` and add `waiting for R-nnn` to its notes:
   `handoff_update_task(task={id, status: "blocked", notes_append: "waiting for R-nnn"})`.
   `next` then lists it under `blocked` with that id.
3. Go on with the tasks that do not depend on it.
4. When the answer is reflected (section 6), set the task back to `todo`.

A tick on such an item is the user's answer for exactly that operation and nothing more.

## 4. board

**Decisions found while planning** are filed before implementation starts, one item each. Then put
the recommended option and its `R-nnn` into the task's `instructions`.

**Decisions a developer met** come back in `design_decisions`. Only the manager files them, and
nothing the spec already settles, no internal name and no small detail. For each entry:

| `implemented` / `stop` | What the manager does |
|---|---|
| `true` / `false` | File it with `provisional=true`, the implemented option as `recommended` |
| `false` / `true` | Section 3 |
| `true` / `true` | The developer carried out something that always waits. Do not commit it; tell the user |
| `false` / `false` | Nothing was chosen. Choose the recommendation and run the task again |

**Before filing**, check that it is not filed already: `handoff_review_list(status_filter="pending")`
and `handoff_review_read` for the items with the same `task_id`, plus the `R-nnn` ids in the task's
notes (an id that is no longer on the board was answered: follow that answer). The same decision is
recognised by its title and choices: do not file it a second time.

**The item** (in the response language):

```
handoff_review_add(
  title="<what is decided>",
  category="<the design decision category of the board; 設計判断 on a default board>",
  item_type="decision", task_id="<task>",
  recommended="<the recommended choice, in full or as its unique start>", provisional=true,
  body="""<what has to be decided, and why the spec does not settle it>

- [ ] <option A> (recommended; the work goes on with this)
- [ ] <option B>

**<option A>**: good: <...> / bad: <...>
**<option B>**: good: <...> / bad: <...>

To switch: <what to change to take another option (files, behaviour) and about how long>.""")
```

The recommended option first, every checkbox unticked, no `##` or `###` headings. A decision that
changes what something looks like gets comparison images (`image_paths`).

**After filing**:

- `handoff_update_task(task={id, notes_append: "Design decision R-nnn: <title>: <option> (provisional)"})`.
- Commit: one commit per decision when its changes can be separated by file, with `R-nnn` in the
  commit message. When one file holds several decisions, commit once, name all the ids in the
  message, and make sure each item's "To switch" text says which lines or functions are its own
  (so file the items before the commit).

## 5. ask

Batch the decisions found while planning and ask the user before implementation, as for any
unclear point. A decision a developer met comes back with `"implemented": false`: ask it, and
do not implement the part that depends on it until there is an answer. With an answer, write it into
the task's instructions and notes and run the task again. Without one, set the task `blocked` with
the question in its notes and go on with other work. Stop-list decisions follow section 3.

## 6. Reflect the answers (at the start of every session)

Read them when `answered_count` of the `review_board` in `handoff_load_context` is above 0: the compact
`answered_items` holds at most 3, and none once nothing is pending. Use
`handoff_review_list(status_filter="answered")` and `handoff_review_read` per item; the read gives
`memo` and `checkbox_checked` (the confirmation box), and the choices are the lines of `body`.

For a `decision` item apply the first row that matches:

| Answer | What to do |
|---|---|
| There is a memo | Read it first, before the ticks. Plain agreement with the recommendation: approval. Anything else: tell the user the direction you read and reflect that. Not understandable: ask |
| Two or more choices ticked | Ask |
| Only the recommended one ticked, or a `provisional` item with only the confirmation box ticked | Approval. A `provisional` item: resolve. Any other item: nothing was done yet, so apply that choice |
| One other choice ticked | On a `provisional` item: rework (below). On any other item: apply the choice |
| Not `provisional`, only the confirmation box ticked | As before: a failure, leave the item unresolved |

A ticked choice with `recommended_selected` null means the recommendation no longer names one of
the choices: ask.

**Rework** (another choice than the one in use):

1. Correct the spec (`handoff_doc_update_section`).
2. Create a task with `handoff_update_task`: the label `rework`, `origin_task_id` = the item's
   `task_id` (this puts it on the same plan item, and `next` offers it first), done criteria, an
   estimate, the requirement link or `no-trace`, and the `R-nnn` with the chosen option in its notes.
3. Find the tasks built on the old decision. Not started: add the rework task to their
   `dependencies` (the list is replaced: pass the others too). Finished: include what they built in
   the rework task.

A blocked task (`waiting for R-nnn`) goes back to `todo` with the answer in its notes. Only after
the reflection succeeded, resolve the item with `handoff_review_resolve` and record the decision, as
in `/session-loop` Step 0a. Unanswered items are not chased: the work goes on with the
recommendation, and the session plan says how many are waiting.

## 7. Show the open decisions

The unanswered provisional items are the ones of `handoff_review_list(status_filter="pending")`
with `provisional: true`. Show their count and titles:

- in the session plan,
- before asking the user to approve a push or publishing (`handoff_release_check` lists them in
  `pending_decisions`),
- when the loop reports that it is complete.
