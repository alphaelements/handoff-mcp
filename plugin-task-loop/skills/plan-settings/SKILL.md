---
name: plan-settings
description: The questions about how a plan is to be carried out, and what each answer records. Loaded by /requirement-loop and /session-loop before they ask them; not started on its own.
---

<!-- Generated from skills/handoff/references/plan-settings.md by scripts/sync-plugin-skills.sh: edit that file. -->

# Plan settings: what to ask the user

A plan document (`doc_type: plan`) stores how its work is to be done. These are the questions
that fill those settings, what each answer records, and how a later change is made. Every
procedure that creates a plan or runs one for the first time uses this file.

## 1. When to ask

- Right after a plan document is created, before the plan is approved: by a requirements loop,
  by hand, or by migrating existing tasks or progress notes.
- Before the first run of a plan that has no `confirmed_at`.

A plan whose settings have `confirmed_at` is not asked again. Show what is in force, in plain
words, and say that any of it can be changed by saying so (section 7).

Ask these questions even when design decisions are set to go on with a recommendation. With
several unconfirmed plans, ask once for all of them and record each. No answer (an unattended
run, or a reply about something else) means: record nothing. The values in force apply, and the
next run asks again.

## 2. Work out the recommendation

Read, without changing anything:

- `handoff_roadmap(action="configure", doc_id="<plan>")` with no other argument: each value in
  force, its `source`, and `confirmed_at` when the plan is confirmed.
- `handoff_get_config`: `roadmap.defaults`, `session_loop.decision_mode` and
  `session_loop.profile` (a key is absent when nothing is set).
- `handoff_roadmap(action="status", all=true)`: the settings of the other plans.
- `git worktree list`: worktrees of the user, outside `.claude/worktrees/`.

For each setting, recommend the first that exists, and give the reason with it:

1. the value the plan already holds (`source: plan`);
2. what the progress file being moved to this plan already says (`plan-migration.md` of the `handoff` skill);
3. the value in `config.toml`: `roadmap.defaults`, or `session_loop` for `decision_mode` and
   `profile`;
4. the value that the other plan with the newest `confirmed_at` holds itself (`source: plan`);
5. this default:

| setting | default |
|---|---|
| `found_bugs` | `parallel` |
| `found_improvements` | `ask` |
| `track_mode` | `worktree` when `git worktree list` shows a worktree of the user besides the primary one, else `alternate` |
| `integration_branch` | none (the branch the work starts from) |
| `approval` | `per_session` |
| `decision_mode` | `board` |
| `profile` | none |

A recommendation that differs from the default in the table names its source with it: which of 1
to 4 it is, in plain words ("your other plan X is set this way"). Without such a source, recommend
the default. The size or kind of the work, how long it would take and your own judgement are not
sources. In particular never recommend `per_plan` (3b) without one: it is the answer that lets
later sessions start without asking.

The `elite` profile is never offered or recommended. When the plan or `config.toml` already says
`elite`, the user chose it: leave question 5 out, do not name it, and leave `profile` out of the
call of section 6. Take nothing about it from another plan.

## 3. The questionnaire

Send it as one message of plain text, in the user's language, and wait for the reply. A question
tool that holds only a few fixed choices cannot carry it. Keep every question, every choice and
what each choice does: do not shorten them to a table or a list of values. Move "(recommended)" to
the choice that section 2 gave, with its reason, and keep the setting names out of the message.
Beside a recommended "at the same time", name the recommended way of section 4 (and, for a
worktree, the branch), since "all recommended" takes it.

```text
Before the work starts: how should I carry out this plan? Reply "all recommended", or name the
answers you want different (for example "1b, 3b"); whatever you do not mention gets the
recommendation. You can change any of these later just by saying so.

1. When I find a bug along the way, when should it be fixed?
   a. At the same time as the planned work, so that the plan does not stall
      (recommended: the two take turns, one session each)
   b. First, before the planned work goes on
   c. Last, after all of the planned work is finished
   d. Ask me each time before it is fixed
2. When I find a possible improvement (it works, but could be better), when should it be done?
   a. Ask me each time before it is done (recommended)
   b. At the same time as the planned work
   c. First, before the planned work goes on
   d. Last, after all of the planned work is finished
3. How often do you want to approve the work?
   a. Every session: I show what I am about to do and wait for your yes (recommended)
   b. Once for this plan: after your yes I go on from session to session. Pushing, publishing,
      deploying and deleting are still asked about every time.
4. What should I do when the specification does not answer a design question?
   a. Go on with the option I recommend and list it for you to review later. Anything that
      cannot be undone still waits for you. (recommended)
   b. Stop and ask you before building it
5. How much checking should each task get? More checking takes longer and costs more.
   a. Decide at each session from the tasks, as usual (recommended)
   b. Light: one agent builds and tests its own work
   c. Standard: building, separate testing, and a check against the specification
   d. Full: standard, plus an independent review
```

| answer | records | answer | records |
|---|---|---|---|
| 1a | `found_bugs: parallel` | 3a | `approval: per_session` |
| 1b | `found_bugs: first` | 3b | `approval: per_plan` |
| 1c | `found_bugs: after` | 4a | `decision_mode: board` |
| 1d | `found_bugs: ask` | 4b | `decision_mode: ask` |
| 2a | `found_improvements: ask` | 5a | `profile: null` |
| 2b | `found_improvements: parallel` | 5b | `profile: express` |
| 2c | `found_improvements: first` | 5c | `profile: standard` |
| 2d | `found_improvements: after` | 5d | `profile: full` |

## 4. Only when work runs at the same time

Only when the user chose "at the same time" in question 1 or 2 themselves, and did not say how,
ask one follow-up. "All recommended" already took the way named beside the recommendation, and
any other answer needs no follow-up: record the recommendation.

```text
How should that work run beside the planned work?
   a. Take turns: one session for the plan, the next for the fixes (recommended)
   b. In the same session, with separate agents, for work that touches different files
   c. Each in a separate git worktree, merged when the developers finish (in turn in one tree
      instead if their build outputs would be shared)
```

For c, ask in the same message:

```text
Which branch should the finished work be merged into?
   a. The branch the work starts from (recommended)
   b. Another one (name it)
Merging into your default branch (such as main) is always asked about separately.
```

| answer | records |
|---|---|
| a | `track_mode: alternate` |
| b | `track_mode: agents` |
| c | `track_mode: worktree` |
| branch a | `integration_branch: null` |
| branch b | `integration_branch: <name>` |

## 5. Bugs and improvements already on the plan

Only before the first run of a plan, or after a migration, and only when the plan already holds
unfinished ones. Find them with `handoff_list_tasks(label_filter=...)` for `bug`,
`found-during-loop` and `review-followup`: unfinished, on an item of this plan (the item in its
own `task_links`, else its parent's), and labelled neither `rework` nor `mainline`. Add this
question to the message of section 3:

```text
6. These bugs and improvements are already on the plan: <id and title of each>. What should
   happen to them?
   a. Make them part of the planned work itself
   b. Treat them like newly found ones, as answered in 1 and 2 (recommended)
   c. Leave them for now, and ask me about them later
```

Apply the answer with `handoff_update_task`. `labels` replaces the list, so pass the existing
labels too.

- a: add `mainline`, and remove `triage` and `user-action`.
- b: add `triage` to those of a kind (bug or improvement) whose setting is `ask`, and remove it
  from the others, where it would still hold them back. Change nothing else.
- c: add `triage`. It holds a bug or an improvement back whatever the setting of its kind, so that
  it is listed for the user to decide. When the user says to do it, remove the label. The task
  keeps an open plan item (set `plan_items` when it has none) and never gets `no-roadmap`: put off
  and on no plan, it would be forgotten.

## 6. Record the answer

Only after the user's reply. Pass all seven settings (all except `profile` when section 2 says to
leave it out), with the recommended value for whatever was not asked, so that each is dated and the
plan counts as confirmed:

```
handoff_roadmap(action="configure", doc_id="<plan doc id or slug>",
  settings={found_bugs: "parallel", found_improvements: "ask", track_mode: "alternate",
            integration_branch: null, approval: "per_session", decision_mode: "board",
            profile: null},
  confirmed=true, questionnaire=true)
```

`null` stores "none", which also overrides `config.toml`. Show the warnings of the reply. A
`ROADMAP_SETTING_UNUSED` about `track_mode` or `integration_branch` is expected when the answers
leave nothing that would use it, and needs no mention.

## 7. A later wish

The user may change their mind at any time: "fix the bugs first", "ask me before doing
improvements", "no need to ask every session". Change that one setting of the plan at hand (ask
which plan when several are in scope), without `questionnaire`:

```
handoff_roadmap(action="configure", doc_id="<plan>", settings={found_bugs: "first"}, confirmed=true)
```

Report the change in plain words from `changed`, with the values in `before` and `after`, for
example "Bugs are now fixed before the planned work goes on (until now: at the same time).
Nothing else changed." Show any warnings. A recorded approval of the plan ends when its settings
change, so say that the next session asks for it again.

The new setting does not release work that was left waiting: `triage` holds a bug or an
improvement back whatever the setting of its kind. So when the change is to `found_bugs` or
`found_improvements` and the new value is anything but `ask`, look for unfinished `triage` tasks of
that kind on this plan (`handoff_list_tasks(label_filter="triage")`; kinds and plan as in
section 5). If there are any, list them by id and title with the report and ask whether to remove
the label. Remove it only from those the user agrees to (`labels` replaces the list, so pass the
other labels). No answer: they keep waiting, and say so.

Set the `elite` profile only when the user asks for it by that name.
