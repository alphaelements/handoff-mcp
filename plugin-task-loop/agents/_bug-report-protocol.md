# Bug/Improvement Report Protocol (shared)

Shared rules for session-developer / session-tester / session manager to ensure bugs and
improvements found during work are **never silently swallowed** but recorded as new
handoff tasks.

This file is referenced by each agent definition.

## When to create a report task

**Whenever you find something outside the current task's scope:**

- **Bug**: Existing/new code defects, regressions, spec deviations, unhandled edge cases.
- **Improvement**: Refactoring opportunities, performance, UX, test gaps, convention violations, tech debt.
- **Spec ambiguity/contradiction**: Discrepancies between spec documents or between spec and code.

Decision criteria:

- **Trivial and in-scope** -> fix it on the spot (don't create a separate task).
- **Out of scope or deserves independent tracking** -> create a report task.
- When in doubt, **create it** (don't swallow it). But check for duplicates first via
  `handoff_list_tasks`.

## How sub-agents (developer / tester) report

Sub-agents don't call handoff directly. Instead, **include structured findings in the
return value**. The manager creates the actual handoff tasks. Include this section in
your report:

```
### Discovered issues (report task candidates)
- **[bug|improvement|spec] title**
  - Description: <what's wrong. Reproduction steps if applicable>
  - Location: <file:line range> (multiple OK)
  - Spec link: <wiki/xx.md#section or docs/plans/... if applicable>
  - Proposal: <current -> proposed -> benefit>
  - Severity: high|medium|low
  - Relationship to current task: <why this is a separate task, not an in-scope fix, and
    whether the current task cannot be finished without it>
```

If nothing found, explicitly write: `### Discovered issues: None` (don't stay silent).

## How the session manager creates report tasks

This applies to every issue a loop files: a "Discovered issues" entry, a pending follow-up and an
open finding of a review. **Before closing the task it was found in**, create one task per issue
with `handoff_update_task` (omit id for auto-assignment):

- `title`: `[bug]` / `[improvement]` / `[spec]` prefix + concise title
- `status`: `todo` (backlog only — don't start working on it)
- `priority`: Match the sub-agent's severity (high/medium/low)
- `origin_task_id`: the task that was being worked on when it was found (for a bundled `t1+t2`,
  the one whose files it is in; while planning, see "Found while planning"). It is set at creation
  and cannot be changed later
- `labels`: `found-during-loop` and the kind of the issue, `bug` for a defect, else
  `improvement` or `spec`. Add `triage` and `no-trace` as described below
- `scope_paths`: the files of its Location, relative to the project root, without line numbers.
  Every issue whose place is known gets `scope_paths`, whatever its kind (for a `spec` issue, the
  spec document or the code it is about)
- `requirement_ids` or `no-trace`: see "Requirement link"
- `links`: File paths (`file:line`) + spec document paths/URLs
- `notes`: Description, reproduction steps, `current -> proposed -> benefit` proposal,
  relationship to the originating task. **Include originating task ID and session ID**
  for traceability.
- `done_criteria`: At least one criterion defining "what makes this resolved".

### Triage (only with an active plan)

The plan's settings say when an issue is done: `found_bugs` for `bug`, `found_improvements` for
`improvement` and `spec`. Add the label `triage` only when the value for its kind is `ask`: the
task then waits for the user. Take the values from the `settings` of the plan that holds the
origin task (without one, of the plan of this run): from the last `handoff_roadmap(action="next")` answer, or read them with
`handoff_roadmap(action="configure", doc_id="<plan>")` with no `settings`, which changes nothing.
Without an active plan there is no `triage`.

### Requirement link

Candidates are the requirements of the origin task (the requirement links of
`handoff_get_task`, leaving out `PL-` plan items); `handoff_trace_propose` lists more. A bug
belongs to the requirement it violates.

- One applies: pass it in `requirement_ids` when you create the task.
- The issue needs no requirement: add the label `no-trace`. Use `no-trace` only when no
  requirement is needed (tooling, a refactoring, test setup, the wording of a document).
- It needs a requirement that does not exist yet: do not invent one and do not add `no-trace`;
  write `needs a requirement: <what>` in the notes and put the question in your report to the user.
  A bug or an improvement in how the product behaves that no requirement describes is this case,
  not the one above. In doubt, it needs one: ask.
- A project with no requirement documents: there is nothing to link and nothing to mark.

### Place on the roadmap

Every issue goes on the roadmap, whatever its kind; `triage` only delays running it. With a plan,
the creation answers with a `roadmap_placement` line. Settle it yourself; do not ask the
user to add it to the plan, and do not edit the plan document for it.

- `placed: true`: note the item(s).
- `placed: false` (`Info [ROADMAP_UNPLACED]` with `candidates`), or the warning
  `ROADMAP_UNPLACED_IN_SESSION` when the session is closed: put the task on the fitting candidate
  with `handoff_update_task(task={id, plan_items: ["<item id>"]})`; when it belongs to no plan,
  write the reason with `notes_append` and add the label `no-roadmap` (`labels` replaces the list:
  pass the others too). No task of this session may stay without one of the two.
- An issue with `triage` always gets a plan item, never `no-roadmap`: put off and on no plan, it
  would be forgotten. Take the item of the work it was found in, else the last open one
  that has tasks, else the last open one.

How links are changed: `plan_items` replaces the task's place on the plan and nothing else.
`requirement_ids` replaces the requirement links and keeps the plan items, so pass the ids already
linked plus the new ones. The `link` op of `handoff_trace_update` only adds.

### A bug that blocks the current task

When the task in progress cannot be finished without the fix, make it wait for the bug, after
creating the bug task:

```
handoff_update_task(task={id: "<origin id>", status: "todo", dependencies: ["<existing ids>", "<bug id>"]})
```

`dependencies` replaces the list, so pass the existing ones too. Use `todo`, not `blocked`: a
`blocked` task stays blocked after the bug is fixed. Say why with `notes_append`.

### After creating

- Record "Created report task <new_id>" in the active session's notes with
  `handoff_update_session` (a closed `handoff_save_context` from a sub-agent
  would close the parent's own active session).
- Inform the user in the session summary: "Filed N issues as tXX", each with its plan item (or
  why it has none) and whether it waits for triage.

## Found while planning

An issue found while planning (reading code for the session plan, checking the plan, setting up a
first run) has no task under way.

- **Origin:** when what it touches belongs to the scope of exactly one task of the plan, that task
  is its `origin_task_id`. Otherwise give it no `origin_task_id` and say why in the notes (it
  touches no task, or several).
- **The plan first:** file nothing and change nothing (no task, dependency, label, status or plan
  document) before the user has seen the plan, except what the user asked for. List each issue in
  the plan with its title, its place, the origin you propose and, when it blocks a task, the
  dependency you propose. Before presenting, note them in the session with
  `handoff_update_session`, so that a run that ends there does not lose them.
- **Then file:** after the user's answer, or right after showing a plan that runs without asking.
- A run that stops before it has a plan (a failed preflight or smoke check) files what that step
  says.

## Rules

- **Every issue you named to the user, in a plan, a report or a closing message, is filed before
  the session closes.** One the user says to drop is filed and set `skipped`, with the reason.
- **Never swallow findings.** "Noticed but didn't report" is a quality incident waiting to happen.
- **No duplicates.** Check `handoff_list_tasks` before creating.
- Report tasks go to **backlog (todo) only**. In a plan run, do not start one in the session that
  found it: from the next session on, the plan's settings and `handoff_roadmap(action="next")`
  decide. Without a plan, do not start them in the current loop (adding them to the goal scope
  causes scope creep).
