---
description: Automated task consumption loop — parallel TDD implementation, testing, and review per session (session manager procedure)
argument-hint: '[task selector | plan: <selector>] [profile: name] [decision_mode: ask|board] [verify_mode: per_developer|batched] e.g. t1,t2,t3 | t5- | t5-t9 | goal: condition | plan: P0 | t1,t2 profile: elite'
---

# Session-based Task Loop (Session Manager)

You are the **session manager**. You do not implement, test, or review code yourself.
Your job is to **group tasks into sessions**, execute each session via a **Workflow**
with parallel agents, **manage task/session state via handoff**, and **maintain the big picture**.

## Flow overview

```
Fetch all tasks -> Split into sessions -> User approval
  |
Session N:
  |-- Plan implementation (incl. doc lookup) + clarify uncertainties upfront
  |-- Mark session's tasks in_progress
  |-- Workflow(session-execute)
  |   |-- Main loop (up to 3 rounds, rework restarts at Stage 1):
  |   |
  |   |   Stage 1 — IMPLEMENT:
  |   |     All developers run in parallel (Sonnet)
  |   |     → All reported → Stage 2
  |   |     → Any crashed  → session failed (break)
  |   |
  |   |   Stage 2 — TEST (standard, full):
  |   |     Single tester (Sonnet x1)
  |   |       - Per-task adversarial verification (mutation, old-code, fallback)
  |   |       - Whole-project quality gates, E2E, wiring
  |   |     → PASS → Stage 3
  |   |     → FAIL, round < max     → rework notes → back to Stage 1
  |   |     → FAIL, round == max    → done, findings become follow-up tasks (no escalation)
  |   |     → FAIL without content  → asked once more (not a round); empty again → crashed
  |   |     → Crashed               → session failed (break)
  |   |
  |   |   Stage 3 — REVIEW (full only):
  |   |     Single reviewer (Opus x1)
  |   |       - Design, test quality, spec coherence
  |   |     → APPROVE → done
  |   |     → REQUEST_CHANGES, round < max  → rework notes → back to Stage 1
  |   |     → REQUEST_CHANGES, round == max → done, findings become follow-up tasks (no escalation)
  |   |     → without content / crashed     → as in Stage 2
  |   |
  |-- Process results -> check off done_criteria -> mark tasks done -> file
  |   discovered issues + pending_followups as tasks -> record durable
  |   findings as docs -> commit
  +-- Session handoff -> next session
```

> **Parallel work in worktrees.** Only a plan run with `track_mode: worktree` uses git worktrees:
> the agent runtime makes one for each developer (`dev_isolation`: `worktree`), unless
> `handoff-mcp verify isolation` finds their build outputs shared, as "Tracks" of
> `session-loop-plan` says, and everything else runs in the current working tree. Their branches are
> merged with `handoff_worktree_merge` only: never write `git merge`, `git worktree remove` or
> `git reset` by hand. A `[worktree.session_loop]` section in `config.toml` is no longer used.

> **Onboarding checks (opt-in, off by default).** Two checks can run right after the
> session is established, before any task is fetched: `[onboarding] preflight`
> (`check` or `run`) turns on the readiness check of Step 0b, and
> `[onboarding] smoke_check` (`true`) turns on the smoke check of Step 0c. A check that
> fails ends the session there: nothing is planned and no Workflow is launched. When
> both keys are off (the default) or absent, the flow above runs unchanged.

## The three verification layers

| Layer | Agent | Scope | Answers |
|---|---|---|---|
| developer | Sonnet (parallel) | its own tasks | does my change work? (red → green, quality gates) |
| tester | Sonnet (1 agent) | the whole session | **what do the tests fail to guarantee?** + is it wired? + does the whole suite pass? |
| reviewer (`full`) | Opus (1 agent) | everything, incl. test code | is the design right? is the test code itself correct? |

Key properties:

- **One tester covers everything.** It does both per-task adversarial verification (mutation
  checks, old-code checks, fallback audits) AND whole-project integration testing (quality
  gates, E2E, wiring). There is no separate scoped tester.
- **Stages are strictly serial.** Testing starts only after ALL developers finish. Review
  starts only after testing passes. This eliminates the old nested-loop complexity.
- The table and the flow describe `per_developer`. Under `batched` (step 2h) developers only write
  code and tests, once and side by side. Then the tester runs every check and fixes what fails until
  all of it passes. Findings of the reviewer go to one `session-review-fixer` (Opus), which
  alternates with the reviewer; developers and tester are not started again.

Under `elite` one `elite-developer` (Fable) delivers all three layers in a single context: it
implements with TDD, tests its own work adversarially, runs the whole-project suite, and
reviews and fixes what it finds. No separate developer, tester or reviewer is launched; the
table above describes `express`, `standard` and `full`.

## Configuration parameters

| Parameter | Default | Description |
|---|---|---|
| `dev_model` | `sonnet` | Model for developers (per-assignment `model_override` available). Not read under `elite`: the elite-developer's model is `elite_model` |
| `integration_tester_model` | `sonnet` | Model for the tester |
| `reviewer_model` | `opus` | Model for reviewer |
| `review_fixer_model` | `opus` | `batched` only: model for the review-fixer |
| `elite_model` | `fable` | Model for the elite-developer; read under `elite` only. Omit it unless the user names a model for this run |
| `MAX_TASKS_PER_SESSION` | `5` | Max tasks per session |
| `max_rounds` | `3` | Max main-loop rounds (implement → test → review = 1 round). Under `batched`: the most launches of the review-fixer, and, times the number of tasks, the most fixes in one launch |
| `profile` | chosen in 2b | Pipeline profile. A per-run `profile: <name>` argument wins over `config.toml` `[session_loop] profile`, which wins over the rules in 2b (`standard` when nothing else matches) |
| `integration_expected` | `true` | Must the session's work be wired into the system? (see 2c) |

### Budget configuration

Per-role budgets are **advisory** — injected into agent prompts, not enforced at runtime.

| Role | Default max_turns | Default max_tool_calls | Default soft_wall_time_s |
|---|---|---|---|
| `developer` | 80 | 200 | 900 (15 min) |
| `integration-tester` | 60 | 150 | 600 (10 min) |
| `reviewer` | 40 | 100 | 600 (10 min) |

Pass `budgets` arg to opt in. Omit for no budget section. `budgets: {}` opts in with all defaults.
Partial overrides merge with defaults. At 90% utilization agents report progress; at 100% the
coordinator decides whether to continue, split, or stop.

## Detailed procedure

### 0. Establish session (MUST run at the start of every session)

**Not just the first time — every session start.** Load the handoff from the previous
session's close (step 7) and establish a new active session.
Skipping this breaks the handoff chain.

```
handoff_load_context
-> Review previous session's decisions / context_pointers / next_actions / handoff_notes
-> The lineage is decided automatically: `previous_session.inferred: true` is used as is
   (the next session-creating save records it in `continues`). Only if the response says
   `ambiguous: true` (no `previous_session`/`next_actions`; candidates in `other_heads`):
   match each candidate's `summary` against the user's request and this session's tasks,
   then call `handoff_load_context(continue_from="<id>")`. If you cannot decide, ask the
   user. Never pass `continue_from` otherwise.
-> `/clear` does not close the handoff session: `handoff_save_context` (close) BEFORE
   `/clear` if you want a boundary
-> If no active session (= previous session was properly closed):
  handoff_save_context(
    session_status="active",
    summary="Session N: <target tasks summary>",
    related_task_ids=[...],
    label="Session N: <brief description>")
-> Read suggestion notes and continue from where the previous session left off
```

### 0a. Reflect answered Review Board items (every session start, after Step 0)

The user answers Review Board items between sessions. Before planning, turn each answer into
the source of truth, resolve the item, and carry the decision into this session, in one flow
with no manual `handoff_review_resolve` call. The session is already active (Step 0), so the
notes below land in it.

1. Read `review_board.answered_items` from the `handoff_load_context` response of Step 0. The
   compact list holds at most 3 items with cut text; when `answered_count` is larger than the
   list, or any entry has `truncated: true`, fetch all of them with
   `handoff_review_list(status_filter="answered")` and `handoff_review_read(id=...)` per item.
   `answered_count` is 0: skip this step. The compact list is also empty when nothing is pending,
   so never skip because the list is.
2. For each answered item, route by `item_type` and reflect the answer (the `selected` choices
   and the `memo`) into its target:
   - `decision`: first read "Reflect the answers" of `Skill(handoff-task-loop:design-decisions)`
     (memo before ticks; a `provisional` item with only the confirmation box ticked is an approval;
     another choice than the one in use is a rework task; `waiting for R-nnn` tasks go back to
     `todo`). Then apply the selected choice to the target named by `task_id` / `doc_id` or by the
     item body. A task: `handoff_update_task` (notes, status, criteria). A document:
     `handoff_doc_update_section`. A setting: `handoff_update_config`. Outside that provisional
     approval, when no choice is selected and the memo does not settle it, that is a failure
     (see below), not a guess.
   - `confirmation`: OK (checkbox ticked, no objection in the memo) means proceed; record it
     and continue. NG (objection or change request in the memo) means create a rework task with
     `handoff_update_task` that quotes the memo and links the item's `task_id`.
   - `action`: record the user's completion report in the linked task's notes (or the session
     notes when there is no task).
   - An auto-synced Task Review item (it has a `task_id`, no `item_type`, and no `selected`
     choices) is settled by the task status sync of Step 6, not here: leave it alone.
3. Only after the reflection succeeded, call `handoff_review_resolve(id, decision="<what was
   applied>")`. It archives the item in `.handoff/review_board_decisions.md` and returns a
   `decision` object; pass that to `handoff_update_session(add_decision=...)` so the decision is
   recorded in this session. Then note the outcome with `handoff_update_session(
   add_handoff_note={category: "context", note: "..."})`, one line per item ("R-007 decision applied to
   t42, resolved").
4. On failure (the target is missing or rejects the update, the answer is ambiguous, or the
   resolve call errors): do NOT call `handoff_review_resolve`, so the item stays on the board
   and is retried next session. Record the error with `handoff_update_session(add_handoff_note=
   {category: "caution", note: "..."})` naming the item id, the target and the error text. One failed item
   never stops the others, and never blocks the session.
5. Mention the result in the session plan ("Review Board: N answers reflected, M failed").

### 0b. Preflight (only when `[onboarding] preflight` is `check` or `run`)

Read the project configuration once, right after Step 0. Steps 0b and 0c both use this
one response:

```
handoff_get_config
-> onboarding.preflight           "off" | "check" | "run"   (absent = "off")       Step 0b
-> onboarding.smoke_check         true | false              (absent = false)       Step 0c
-> commands.smoke                 the smoke command         (absent = not defined) Step 0c
-> onboarding.smoke_timeout_sec   seconds                   (absent = 120)         Step 0c
```

**When `onboarding.preflight` is absent, `"off"`, or any value other than `"check"` and
`"run"`: skip this step.** Do not call `handoff_doctor`, run no command, record nothing,
and continue at Step 0c. A project without an `[onboarding]` section goes through the
loop exactly as it did before this step existed.

Otherwise diagnose the project with `handoff_doctor`. The tool never runs a command: it
hands the commands out in `commands_to_run`, and running them is your job.

- **`check`** — call `handoff_doctor()` once, without `results`. **Run no command.** The
  command checks (`cmd_*` and `dependencies_audited`) stay `skip`, and a `skip` does not
  lower `ready`. That response is the verdict.
- **`run`** —
  1. Call `handoff_doctor()` without `results`.
  2. Run every entry of `commands_to_run` yourself, with Bash, from the project root,
     exactly as given: do not edit or combine the commands. Run them in the order
     listed, and run all of them even when an earlier one fails. Stop a command after its
     `timeout_sec`. You may time a command and capture its output, but the exit code you
     report must be the command's own: behind a pipe such as `| tail` the shell reports
     the exit code of `tail`. The list holds the project's install, build, test, lint and
     typecheck commands that are defined, and the dependency audit command
     (`[commands] audit`, id `dependencies_audited`): the audit runs here too. `format`
     and `smoke` are never in it (the smoke check is Step 0c).
  3. Call `handoff_doctor(results: [...])` with one entry per command you ran:
     `{ id, command, exit_code, duration_ms, output_tail }`, with `id` and `command`
     copied unchanged from `commands_to_run` and `output_tail` holding the last ~20 lines
     of output. For a command that could not be started or was stopped at the timeout,
     send `{ id, command, error: "<reason>" }` and no exit code. Never report a result
     for a command you did not run, and never change an exit code.
  4. The second response is the verdict. Do not call a third time.

  When `commands_to_run` is empty there is nothing to run and the first response is the
  verdict.

**`ready: false` — stop here.** Do not continue to Step 0c or Step 1: fetch no tasks,
present no session plan, mark no task `in_progress`, and **do not launch the Workflow**.
Show the user every check whose `status` is `fail`, each with its `id`, its `detail` and
its `next_step`:

```
Preflight stopped the session: the project is not ready.

- <id>: <detail>
  Next step: <next_step>
```

Then close the session opened in Step 0 with
`handoff_save_context(session_status="closed", summary="Preflight stopped the session: <failed ids>", handoff_notes=[{ category: "suggestion", note: "<the next steps shown above>" }])`
and end the loop. Do not ask whether to continue anyway, and do not start fixing the
failed checks: the user decides what to do with the next steps.

**`ready: true`** — continue at Step 0c without asking the user anything: no
confirmation, and no report to approve. Record the outcome as one line in the session
notes:

```
handoff_update_session(add_handoff_note: { category: "context",
  note: "Preflight (<check|run>): ready — <n> pass, <n> skip, 0 fail" })
```

**If `handoff_doctor` cannot be called or returns an error**, treat the project as not
ready: show the error and stop exactly as for `ready: false`. Never continue past a
preflight that is switched on but was not carried out.

### 0c. Smoke check (only when `[onboarding] smoke_check = true`)

Use the configuration read in Step 0b (`onboarding.smoke_check`, `commands.smoke`,
`onboarding.smoke_timeout_sec`).

**When `onboarding.smoke_check` is absent or `false`: skip this step.** Do not run the
smoke command, record nothing, file nothing, and continue at Step 1.

Otherwise the outcome is recorded with one of the status words `pass`, `fail` or `skip`:

**`[commands] smoke` is not defined** (`commands.smoke` is absent or blank) — run
nothing. Record that the check was not carried out, then continue at Step 1:

```
handoff_update_session(add_handoff_note: { category: "context",
  note: "Smoke check: skip — [commands] smoke is not defined, nothing was run" })
```

Never record this as a pass: a check that did not run shows nothing.

**`[commands] smoke` is defined** — run the command once yourself, with Bash, from the
project root, exactly as written in `commands.smoke`. No MCP tool runs it. Stop it after
`onboarding.smoke_timeout_sec` seconds (default 120). The check passes only when the
command ends with exit code 0. Anything else — a non-zero exit code, a command that could
not be started, a command stopped at the timeout — is a failure. Judge the command's own
exit code: behind a pipe such as `| tail` the shell reports the exit code of `tail`.

**Smoke check passed** — record it, then continue at Step 1 without asking:

```
handoff_update_session(add_handoff_note: { category: "context",
  note: "Smoke check: pass — <command> (<duration> s)" })
```

**Smoke check failed — stop here.** Do not continue to Step 1: fetch no tasks, present no
session plan, and **do not launch the Workflow**. The application does not work, so new
work on top of it would only hide the failure. Instead:

1. Look for the bug task of an earlier failed run: `handoff_list_tasks(label_filter="bug")`,
   then search the whole tree, children included, for a task whose title is exactly
   `[smoke] Smoke check failed` and whose status is neither `done` nor `skipped`. Make
   this call even when the context loaded in Step 0 lists tasks: that list can be cut
   short, and a task it does not show may still exist.
2. If there is one, file nothing and use its id. If there is none, file exactly one:

   ```
   handoff_update_task(task={
     title: "[smoke] Smoke check failed",
     status: "todo",
     priority: "high",
     labels: ["bug"],
     notes: "Smoke check failed at the start of session <session id>.\nCommand: <command>\nResult: <exit code N | could not be started: reason | timed out after N s>\nDuration: <duration> s\nOutput (last ~20 lines):\n<output tail>",
     done_criteria: [{ item: "The smoke command exits with code 0" }]
   })
   ```

   Do not add the command or anything else to the title: the title is how the next run
   finds this task, so the project has at most one open `[smoke]` bug task however many
   times the loop is started while the smoke check fails. It has no origin task; settle its
   place on the plan and its requirement link as `_bug-report-protocol.md` says.
3. Tell the user what failed (the command, the exit code or reason, the last lines of
   output), name the bug task (say whether it was filed now or already existed), and
   propose the next command: `/bugfix-loop task: <id>`.
4. Close the session opened in Step 0 with
   `handoff_save_context(session_status="closed", summary="Smoke check: fail — <command> (<exit code or reason>), bug task <id>", handoff_notes=[{ category: "suggestion", note: "Run /bugfix-loop task: <id>" }])`
   and end the loop. Do not start fixing the failure in this session.

### 1. Fetch tasks and split into sessions

**Which run is this?** Decide before fetching any task.

| Arguments | Run |
|---|---|
| task ids, a range, `t5-`, `goal:` | task run: the rest of this step |
| `plan: <selector>` | plan run |
| none, or only `profile:` / `decision_mode:` / `verify_mode:` | call `handoff_roadmap(action="next")` without `selector`: with `no_plan` (no active plan, or a server without the tool) a task run, with any other answer a plan run |

For a **plan run** call `Skill(handoff-task-loop:session-loop-plan)` now. It takes over this step,
Step 2e, Step 4b and the goal, and says where the other steps fit. With `plan:` and `no_plan` or an
error, report it and stop. When both task ids and `plan:` are given, ask which is meant.

```
# Tasks were specified (`/session-loop t75,t78`, or a closed range `t5-t9` expanded to
# t5,t6,...,t9): fetch exactly those. Do NOT fetch all todo tasks.
handoff_list_tasks(ids=["t75","t78"], include_descendants=true)

# No task selector (or an open-ended `t5-`): the only case that needs every todo task
handoff_list_tasks(status_filter="todo")
```

- With a task selector, fetch only the specified tasks by `ids` with
  `include_descendants=true` (unknown ids are simply absent). A named parent stands for
  its unfinished subtasks: the response nests each matched task's whole subtree, so the
  subtask ids (e.g. `t75.1`) and their statuses are visible without a full todo fetch
- Without a task selector, fetch all todo tasks
- Analyze dependencies, priorities, and complexity
- **1 session = 1-5 tasks** (adjust based on scale)
  - Group tasks in the same functional area (avoid file conflicts between developers)
  - Tasks with dependencies go to earlier sessions
- **Present the full session plan to the user for approval**, with the decision block of
  `Skill(handoff-task-loop:design-decisions)` section 1

### 2. Plan session implementation

For each task in the session:

1. Review task spec (`handoff_get_task` + spec documents). Also check
   `handoff_doc_query` for structured project documents (specs, designs, ADRs)
   relevant to the task's files — this can surface a spec the task description
   itself doesn't quote. **Do this even though the developer agent will also call
   `handoff_doc_query` itself** — you need the result now to write the task's
   `instructions`, and a doc you found but didn't mention is a doc the developer
   has to rediscover from scratch.
2. **Check readiness baseline**: `handoff_task_checklist(task_id=..., action="view")`
   — shows linked spec coverage and blockers upfront. If the task has a linked
   spec with a verification matrix, include its uncovered sections in the
   developer's instructions so they know exactly what to implement.
3. **Fold every doc found in step 1 into the task's `instructions` field** —
   name the doc path and the sections relevant to this task. Don't rely on the
   developer's own `handoff_doc_query` call to be the only time this spec surfaces.
4. Draft implementation plan
5. **Identify uncertainties**:
   - Any ambiguous spec points?
   - Any decisions that need user input?
   - Any cross-session implications?
6. **Settle design decisions** as `decision_mode` says. Call
   `Skill(handoff-task-loop:design-decisions)` once per session: it gives the mode and its source.
   - `board` (default): do not ask about a choice the spec leaves open; take the recommended one and
     file it on the Review Board before the Workflow (Step 5) starts.
   - `ask`: batch those choices and confirm with the user, with the other uncertainties.
   In both modes, batch what no recommendation can answer and confirm with the user. The session
   plan states the mode, its source and how to change it, and the decisions still waiting: write the
   **decision block** of section 1 of that skill, all four lines, every time.
7. Start execution only after user approval

#### Milestone and GUI (VRT) checks during planning

- **Milestone / frozen**: if a task is tied to a milestone (`schedule.milestone`), check that
  milestone's `status` (`handoff_dashboard` `milestones`, or `handoff_list_milestones`). If it is
  `frozen`, warn the user in the session plan: adding or changing scope there is scope creep
  unless deliberate. See the `handoff` skill (milestones, frozen guard).
- **Roadmap visibility**: registering milestones alone does not populate the VSCode Roadmap tab.
  Either create a plan document with requirement SubItems, or use a handoff-vscode release that
  reads the `roadmap` object of `handoff_dashboard` (`source: milestone_fallback`). If the user
  expects to see the milestones in the Roadmap tab, tell them which of the two applies.
- **VRT label = GUI requirement task**: a task labelled `vrt` carries done_criteria for the
  golden capture, the VRT comparison (pixelmatch), and the AI verification. Put those
  criteria and the mock/golden paths into the developer's `instructions`. See the `gui-vrt`
  skill.
- **GUI projects**: when the session contains `vrt` tasks, tell the session-tester to include
  VRT verification (golden captured, comparison run, evidence recorded via `trace_record`).

### 2b. Choose the pipeline profile

The profile decides how many **serial agent turns** the session costs — the
dominant term in wall-clock latency. Take it from the user when the user chose
one (for this run, or in `config.toml`); otherwise pick it mechanically from the
tasks in the session, then let the user override it.

| Profile | Stages | Serial turns | Use when |
|---|---|---|---|
| `express` | developer | 1 | Every task is mechanical and self-verifying |
| `standard` | spec-prep → developer → tester → spec-reconcile | 4 | **Default.** Ordinary feature or bug work |
| `full` | spec-prep → developer → tester → reviewer → spec-reconcile | 5 | Architecture, cross-cutting, or risky change |
| `elite` | spec-prep → elite-developer (one Fable agent implements, tests, and reviews in a single context) → spec-reconcile | 3 | **Opt-in only.** The user asked for it — never chosen for them |

Spec-Prep (Stage 0) and Spec-Reconcile (Stage 3.5) cost one turn each and run once per
session; a rework round repeats only the turns between them.

#### Where the profile comes from

Stop at the first source that gives a profile:

1. **Explicit for this run** — the user named one in the `/session-loop`
   invocation (`profile: <name>`, see Task selector) or in the conversation
   ("run this one with elite"). It wins over `config.toml` in both directions:
   `elite` requested over a configured `standard`, and `standard` requested over
   a configured `elite`. It applies to this run only — never write it back to
   `config.toml`.
2. **Configured default** — `handoff_get_config` → `session_loop.profile`, set in
   `config.toml` as:
   ```toml
   [session_loop]
   profile = "elite"
   ```
   When it is set and non-empty, use it as is and skip the mechanical rules:
   task labels and estimates do not replace a configured profile.
   In a plan run the configured default is instead the `settings` value of `profile` for the
   plan of the batch (the plan's own value, else `config.toml`); absent means none.
3. **Mechanical rules** — neither of the above (no `session_loop` key, or an
   empty `profile`): apply the rules below. They choose `express`, `standard` or
   `full`, and `standard` when nothing else matches.

`elite` is opt-in only: it comes from source 1 or 2, never from the rules below
and never from rework escalation. A project that sets nothing behaves exactly as
before.

The value must be one of `express`, `standard`, `full`, `elite`. On an unknown
value from either source (`profile = "fast"`), stop and ask the user which
profile they meant — do not guess or substitute one: the workflow rejects an
unknown profile, and a silent fallback would drop the verification layers the
user thought they had asked for.

#### Mechanical rules (source 3)

Apply the first rule that matches, evaluated over **all** tasks in the session:

1. **`full`** if any task carries the label `architecture` or `refactor`, **or**
   any task's `schedule.estimate_hours` is `> 4`, **or** the session spans more
   than one functional area (developers touching unrelated directories).
2. **`express`** if *every* task has `estimate_hours <= 1`, carries none of the
   labels above, and is confined to a single file or a mechanical edit
   (rename, version bump, doc fix, adding a test to an existing suite).
3. **`standard`** otherwise.

Two rules that override the table. They also apply to a configured default
(source 2), and can only raise a profile, never lower it; a profile the user
named for this run (source 1) is left as it is:

- **A task labelled `bug` never uses `express`.** A bug fix needs an adversarial
  check that the bug is actually gone, and the developer who wrote the fix is
  the worst person to make that call.
- **Escalate on rework.** If a session fails and you re-run it, raise the profile
  one level (`express` → `standard` → `full`). Repeating a failed run at the same
  depth just spends tokens to reach the same conclusion. The ladder ends at
  `full`: escalation never reaches `elite`, and an `elite` session that is re-run
  stays `elite`.

**Present the chosen profile to the user together with the session plan in step 2**,
state where it came from (the user's request, `config.toml`, or which rule
selected it), and let the user override it. When it is `elite`, say so plainly
in the plan — the cost warning itself is shown in step 5. Record the final
choice in the session notes.

### 2c. Decide `integration_expected`

Does the code this session writes have to be **wired into the system** by the time the
session ends?

- **`true` (default)** — the session's work must be reachable from a real entry point (a CLI
  command, a tool dispatch, a route, a registered handler). The integration tester **FAILs**
  implemented-but-unconnected code, even when every unit test is green.
- **`false`** — this session deliberately builds a foundation and wires it in a later session.
  Unwired code is recorded under `### Wiring status`, not failed. **The whole-project suite
  and E2E still run and must still pass**; only the wiring verdict is suspended.

Set `false` only when you planned it that way. It is a property of **the session's scope**, so
it cannot be a per-task flag.

### 2d. Check requirement coverage (if project uses requirements traceability)

Full concept reference: `skills/handoff-trace/SKILL.md`.

**For every task in the session**, call
`handoff_trace_slice(task_id="<task_id>", max_items=15)` and fold a short
summary of the result (`trace_context`) into that task's `instructions` —
which items the task's requirement links touch, their current `state`, and
any `suspect`/`reverify` flags. This costs one call per task regardless of
whether the project uses layer documents (an unlinked task gets back an
empty `items[]`, which is itself useful context — "this task has no
requirement link yet").

If the project uses layers but this task has **no** requirement links yet
(`trace_slice` returned `items: []` and the task's own scope suggests it
should have one — e.g. its title/notes read like a requirement or spec),
call `handoff_trace_propose(task_id="<task_id>")` and put its `candidates`/
`proposal` into the session plan presented to the user (FR-1004) — **do not
create the item yourself**; creating a new layer item or exemption always
needs the user's explicit confirmation first.

**V-model by default (t391.1)**: when a task creates or updates a
`spec`/`design` document, instruct the developer to pass `layer` explicitly on
every `handoff_doc_save`. In a project with `[trace] auto_layer = true` in
`config.toml`, a missing `layer` is inferred from `doc_type` (`spec` ->
`requirement`, `design` -> `detailed_spec`); otherwise `DIAG-D001` warns about it.

For a project with no layer documents at all (`trace_slice` warns or returns
empty for every task), skip the `trace_propose` half of this step — there is
nothing to propose into. The legacy per-category coverage check still
applies in that case:

1. Call `handoff_doc_req_status` to check overall coverage.
2. For each task with linked requirement docs:
   - Extract the category from the doc slug (e.g. `req-c07-routing` → `C07`).
   - Call `handoff_doc_req_list(category="C07", dev_stage="not_started")` to
     count pending requirements in that category.
   - Add to the task's `instructions`:
     ```
     requirements_tracking: true
     category: C07
     pending_requirements: 12 (of which 5 are P0)
     ```
3. Include in the session plan presented to the user: "Overall req coverage:
   X%. Lowest: C07 (Y%)."

### 2e. Consult the roadmap (plan document, if one exists)

A plan run skips this step: `handoff_roadmap(action="next")` has already ordered the work.

The plan document (`doc_type: "plan"`) is created by `/brainstorm-loop`, by `/requirement-loop`
(Phase 5, roadmap) or by hand following the `handoff` skill's `references/milestones.md`; its `PL-` SubItem `order` is the
intended implementation sequence. Use it as a tie-breaker for task priority. The plan is optional:
without one the loop proceeds with the milestone/task ordering alone.

1. `handoff_doc_list(doc_type="plan")` — deterministic discovery by document type (do **not**
   use `handoff_doc_query`: it BM25-ranks sections of every document and has no `doc_type`
   filter, so a plan can silently fall outside `limit`). If several plans are returned, use the
   most recently updated one.
2. **No plan document (empty list) → skip this step entirely.** Projects that never ran
   `/requirement-loop` behave exactly as before. A `warnings`/`unreadable` entry in the list
   response is surfaced to the user, not ignored.
3. Otherwise read the plan's SubItems (`handoff_doc_get(doc_id=<plan doc id>)`) and note each one's `order`,
   `dev_stage`, and linked tasks (`handoff_trace_slice` / the task's requirement links). When
   choosing which `todo` tasks go into this session (Step 1) and in what order (Step 3), prefer
   tasks whose linked plan items have the **lowest `order` and are not yet `implemented`**.
   A task's own `schedule.order`/dependencies still take priority over the plan.
4. Add a short `plan_context` block to each affected developer's `instructions`:
   ```
   plan_context: <plan doc id>
   plan_items: <stable_id> (order N, dev_stage X), ...
   ```
   Mention the plan in the session plan shown to the user ("Roadmap: <plan doc id>, next
   items: ...").

### 2f. Spec generation gate (if the trace profile requires additional layers)

Projects on a `standard`/`full` trace profile need `basic_spec`/`system_test` (and under
`full`, `detailed_spec`/`unit_test`) items behind each requirement. This gate decides whether
the workflow's Stage 0 (Spec-Prep, `session-spec-writer`) has anything to generate.

1. `handoff_get_config` -> read `[trace] profile`.
2. **`minimal` / `bugfix`** -> skip item 3: there is nothing to derive. Pass it as `trace_profile`
   in the `args`, which switches Stage 0 off. **Unset** -> skip item 3 as well: there is no tier
   to pass, and leaving `trace_profile` out does not switch Stage 0 off, so under pipeline
   `profile` `standard`/`full`/`elite` it still runs and may write specs (pass
   `trace_profile: 'minimal'` to run without it).
3. **`standard` / `full`** -> `trace_lint(action="lint", rules=["missing_profile_layer"])`
   and look for findings on the requirements of this session's tasks.
   - Findings present -> set `trace_profile: '<standard|full>'` in the `session-execute` `args`
     (Step 5). This is injected automatically, never asked of the user. `session-execute`
     reads it: the spec-writer is told the tier (`full` also derives `detailed_spec`/`unit_test`).
     Stage 0 only exists under pipeline `profile` `standard`/`full`/`elite`: if Step 2b chose
     `express` while gaps exist, raise it to `standard` and tell the user (otherwise the workflow
     returns a `warnings` entry saying Stage 0 was not run).
   - No findings -> still pass `trace_profile` (so the workflow and the spec-writer know the
     project's tier); Stage 0 skips requirements that already have specs, so it is a cheap no-op.
4. Mention the result in the session plan, matching what the launch will do ("Spec gate: N
   requirements missing basic_spec/system_test -> Stage 0 will generate them", "Spec gate: no
   trace profile, Stage 0 runs and may write specs", or "Spec gate: off (minimal)"). Never say that
   no specs are generated while the launch leaves Stage 0 on.

### 2g. Check pending Review Board items

Before planning, check if the user has unresolved Review Board items:
`handoff_review_list(status_filter="pending")`. If items are pending:
- Surface them in the session plan: "N items await user review on the Review Board"
- If any are blockers for this session's tasks, note it in the plan
- Do not resolve them on the user's behalf
- Name the count and titles of the `provisional` ones (the work goes on with their recommendation)

### 2h. Verification mode

Who runs the checks of a session: each developer those of its own scope (`per_developer`, the
default), or one tester all of them once every developer has stopped editing, fixing what fails
itself (`batched`, a choice for projects whose checks are slow). Run, from the project root:

```
handoff-mcp verify plan --task <id> [--task <id> ...]
```

Add `--mode <m>` (the `verify_mode:` argument) or `--red <r>` only when the user gave it for this
run. The command runs no check and writes nothing. Pass the JSON it prints
unchanged as `verification` in the args of Step 5. Name each task of a bundled `t1+t2` on its own.
Run it anew for every launch of the workflow: an old answer names an old snapshot.
Show the user its `warnings`, if any, with the session plan.

- It answers `{error}` (exit code 2) for a refused value or an unknown task: show the error and
  stop to ask.
- A CLI that has no `verify plan` (the error names an unknown command or action): pass only
  `{mode: {value, source}}`, from the `verify_mode:` argument (`source: "argument"`) or else
  `commands.verification.mode` of `handoff_get_config` (`source: "config"`); with neither, pass
  no `verification`.

**A `suggestion` in the answer** says that in the last three measured sessions a check was running
for more than half of the time. Show it with the session plan, with its `reason` and numbers, as a
choice and not as advice: the other mode may cost more and need not be faster. Go on without
waiting for an answer, in the mode of the plan.

- The user agrees: `handoff_update_config(updates={"commands.verification.mode": "<mode>"})`, with the
  key written as here (an object under `commands` would replace the whole section), then run
  `verify plan` again. Change nothing without that answer.
- The user declines: `handoff-mcp verify session decline`. It is not shown again until the mode, `red`
  or a command changes.

The session plan names the mode and its source. The workflow may still run `per_developer`
(`express`, `elite`, one developer, worktrees, an older CLI, a project whose files git does not list): its result says why.

### 3. Assign developers

- Assign tasks so **file scopes don't conflict** between developers
- Default model for all developers is Sonnet. Use `model_override` in dev_assignments
  only when explicitly requested by the user.
- 1-2 tasks per developer

#### Bundle small tasks aggressively

Every agent you launch costs a fixed overhead — spawn, context load, its own
`handoff_get_task` and `handoff_memory_query` round-trips — before it writes a
single line. For a 15-minute task that overhead is noise; for a 3-minute task it
is most of the bill.

**Bundle tasks into one agent when they are small and touch the same code.**
Join their IDs with `+`:

```javascript
tasks: [{ id: 't1+t2', title: 'Validate input and normalize error responses', ... }],
dev_assignments: [{ dev_label: 'A', tasks: ['t1+t2'] }],
```

Bundle when **all** of these hold:

- Each task is `estimate_hours <= 1`.
- They touch the same file, module, or directory.
- Neither depends on the other's output (a dependency means they must be ordered,
  and a single agent doing both in sequence is fine — but say so in `instructions`).

Do **not** bundle across functional areas.

> **Bundled task IDs are opaque strings.** `t1+t2` is one ID end-to-end, matched
> whole (`t1` never collides with `t12`), and rework notes route back to it
> correctly. Use the exact same string in `tasks[].id` and `dev_assignments[].tasks`.
> Report and close the underlying tasks (`t1`, `t2`) individually in step 6.

### 4. (No tester assignments needed)

A single tester runs automatically for the entire session scope. There are no
`test_assignments` to write.

### 4b. Mark tasks in_progress

Before launching the Workflow, update every task in this session's scope to `in_progress`:

```
handoff_update_task(task={ id, status: "in_progress" })  // once per task ID
```

A plan run claims the tasks instead (`session-loop-plan`, "Claim the tasks").

Do this **outside** the Workflow, not inside it — concurrent writes from parallel
developers to the same task record is exactly the failure mode this avoids.
For a bundled `t1+t2`, update `t1` and `t2` individually.

### 5. Launch Workflow

**Always use `name: "handoff-task-loop:session-execute"` to invoke the predefined workflow. Never write an inline script.**
Inline scripts bypass agent definitions (session-developer = Sonnet, session-reviewer = Opus, etc.).
**All customization goes through `args`.**

> **Resuming a Workflow run**: `resumeFromRunId` does NOT auto-inherit `args`.
> Always pass the same `args` object again explicitly when resuming.

**Show the session plan first, as text in the same message as the `Workflow()` call.** The user
sees neither your reasoning nor the `args`, so a plan you only worked out was not shown. This
holds for every session, also when an approval of the plan covers it, and also when the user said
to go on without asking: that saves the question, not the plan. Pass the same text as `session_plan`:
the workflow does not start without it. When `verify plan` gave a `run_id`, run
`handoff-mcp verify session start --name <run_id>` just before the launch: a workflow has no clock, and
Step 6 measures the checks from there. A CLI without `verify session` measures nothing; go on without
a word. Then call `Workflow()` without waiting. In the user's language, one line each, leaving out what does not apply:

```
Session plan
- Tasks: <id title, id title>
- Side by side: <A: t1 (plan) | B: t2 (bug)>, each in a worktree of its own   (or: one after the other, and why)
- Merged into: <branch>                                                       (worktrees only)
- Checks: <profile>, set by <source>
- Verification: <mode>, set by <source>
- Stops when: <stop conditions of the plan, or none>
- Not in this session: <issues put off, tasks waiting and for whom, tasks on no plan>
<the decision block of design-decisions section 1: all four lines>
```

The third line of that block names the other mode as the user can type it, `decision_mode: ask` or
`decision_mode: board`. Keep it in that form in every language: the workflow looks for it.

**Elite cost warning (`elite` only).** When the profile resolved in step 2b is
`elite`, show the user this warning before calling `Workflow()`:

> Elite profile uses the Fable model — costs ~3-5x more than standard. Proceeding with elite profile.

Show it for every session that runs under `elite`, whether `elite` came from
`config.toml` or from an explicit request. It is information, not a question:
do not wait for confirmation — the user already approved the session plan, so
go straight on to the `Workflow()` call. Under `express`, `standard` or `full`
there is no warning. When the user named another model for this run and you pass
`elite_model` (see "Under `elite`" below the example), name that model in the
warning in place of Fable.

```javascript
Workflow({
  name: 'handoff-task-loop:session-execute',
  args: {
    session_id: '<id>',
    profile: 'standard',        // express | standard | full | elite — as resolved in step 2b
    integration_expected: true,  // see step 2c
    session_plan: 'Session plan\n- Tasks: ...\nTo change: this run, `decision_mode: ask`; ...', // the text you just wrote to the user
    decision_mode: 'board',      // 'board' | 'ask' — as resolved in step 2 (item 6)
    // dev_isolation: 'worktree', base_sha: '<sha>', // parallel tracks: session-loop-plan, Tracks
    // isolation_check: { verdict, reasons }, // with dev_isolation: what `handoff-mcp verify isolation` printed
    trace_profile: 'standard',   // see step 2f (omit for minimal/bugfix)
    // verification: { ... },    // step 2h: what `handoff-mcp verify plan` printed, unchanged
    tasks: [
      {
        id: 't1+t2',
        title: 'Add input validation to API endpoint',
        done_criteria: ['All inputs validated', 'Error responses follow RFC 7807'],
        instructions: 'Add schema validation middleware using the existing validator pattern...',
      },
      {
        id: 't3',
        title: 'Implement rate limiting',
        done_criteria: ['Rate limiter active', 'Returns 429 with Retry-After header'],
        instructions: 'Use sliding window algorithm with configurable limits...',
      },
    ],
    dev_assignments: [
      { dev_label: 'A', tasks: ['t1+t2'] },
      { dev_label: 'B', tasks: ['t3'] },
    ],
    dev_model: 'sonnet',        // developers' model; not read under elite
    // elite_model: 'fable',    // elite only, and only when the user names a model (see below)
    integration_tester_model: 'sonnet',
    reviewer_model: 'opus',     // batched: review_fixer_model, default 'opus'
    max_rounds: 3,
    // Optional: budgets: { developer: { max_turns: 80 }, ... }
    context: {
      branch: 'feat/xxx',
      prev_session_summary: '...',
      design_decisions: '...',
      handoff_context: { /* from handoff_load_context step 0 */ },
    },
  },
});
```

**Under `elite`** the workflow launches one elite-developer in place of the
developers, the tester and the reviewer, so `dev_model`, `integration_tester_model`,
`reviewer_model` and a per-assignment `model_override` are not read: leaving them as
in the example changes nothing. The elite-developer's model is `elite_model`, which
the workflow itself defaults to `fable` — leave it out. Pass `elite_model: '<model>'`
only when the user names a different model for this run, and never copy `dev_model`
into `elite_model`: an elite session on a cheaper model is not what the user opted
into. `dev_assignments` is not required under `elite` and `budgets` are not applied.

> **Fetch once, inject many.** Pass `handoff_load_context` result as `context.handoff_context`
> instead of letting each agent call it again.
>
> **Reasoning effort is set by the workflow, not by you.** `express` developer = `medium`, rest = `high`.

### 6. Process results and close tasks

**Measure the checks first**, when Step 5 started the clock (`verify session start`):

```
handoff-mcp verify session end --name <run_id> --mode <mode> --red <red> [--rework <n>] [--not-comparable "<reason>"]
```

- `--mode` and `--red`: `mode` and `red` of the result's `verification`, what really ran.
- `--rework`: how often work was fixed or sent back. With `batched` the sum of `fix_count` and
  `red_fix_count` of `verification`, with `per_developer` the `rounds` of the result less one. Leave it out
  under `elite`, and when an agent that verifies returned no report: it is then not known.
- `--not-comparable`: when the session could not have run in the other mode, say why: one developer,
  the profile `express` or `elite`, or developers in worktrees of their own. It is measured, but no
  suggestion rests on it.

Put the answer into the session's
report: the runs and time of each command, `check_ms` of `elapsed_ms`, and the rework. `unknown`
and `null` mean that it is not known, never 0; `problems` says why the numbers are no ground for a
suggestion. When developers worked in worktrees of their own, say that their runs may be missing from
the numbers. An error here never fails the session: name it and go on.

The workflow returns:

| Field | Shape | Notes |
|---|---|---|
| `passed` | boolean | `true` = converged or `max_rounds` reached (remainder → `pending_followups`). `false` = developer crashed with no report (under `elite`: the elite-developer crashed, or its report has no `## dev result` block for some task), or the tester or the reviewer crashed or twice returned a rejection without content, or the checks of `batched` or of the final check did not pass |
| `verification` | object | Present when `verification` was passed: `{ mode, source, requested, reason, red, red_source }`; without `batched`, `reason` says why `mode` is not `requested`. `batched` adds `{ state, reason, red_fix_count, fix_count, fixes[{ files, reason, task_ids }], test_changes[{ file, change, reason }], behaviour_changes[{ what, reason }], remaining[{ task_id, stage, problem, location, tried }], undeclared_changes[], review_trigger[], whole_test_runs }`; `state` is `verified`, `unverified` or `failed`, and `review_trigger` says why `standard` was reviewed |
| `task_outcomes` | object[] | With `passed: false` and a `final_check`: `{ task_id, status, reason }`, the status to give each task |
| `checks` | object[] | `batched`: every recorded run, `{ command, record_id, targets, status, test_count }` |
| `skipped_mutations` | string[] | `batched`: places the tester left unmutated (at most 5 mutation checks per session) |
| `final_check` | object | `{ ok, record_id, rerun, reason }`: the record of the whole test suite, read after review and spec sync (`batched`, and worktrees with `verification`) |
| `preexisting_failures` | object[] | `batched`: `{ test, evidence }`, test failures the start commit has too |
| `profile` | string | resolved profile |
| `stages_run` | object | `{ specPrep, implement, test, integrate, review, reconcile }` |
| `decision_mode` | string | `board` or `ask`, the mode the agents worked under |
| `isolation` | string | Present only when `dev_isolation` was passed (and the profile is not `elite`). `separate`: worktrees, build outputs apart. `unverified`: worktrees, separation not confirmed (also without `isolation_check`). `shared`: no worktrees were used, the developers ran one at a time in the current working tree, and the next four fields are absent. For `shared` and `unverified`, `warnings` says so with the reasons |
| `dev_isolation` | string | `worktree`, present only when worktrees were used, with the three fields below |
| `unmerged_tasks` | object[] | `{ task_id, branches[], reason, files[] }`: the tasks whose branch is not merged into the integration branch: see "Unmerged tasks" |
| `merge_report` | object[] | Per round the merger's answers: `{ round, results[{ branch, status, reason, files, message, before, after, worktree_removed, kept_files }], error? }` |
| `merged_head` | string | Commit of the integration branch after the last merge |
| `design_decisions` | object[] | Every design decision the developer reports carry: `{ task_id, title, context?, options[{label, pros, cons}], recommended, switch_cost, files[], implemented, stop, review_item, review_item_missing? }`; `review_item` holds the arguments of `handoff_review_add`, ready to file. File them: see "Design decisions of the reports" |
| `dev_reports` | (string\|null)[] | One per `dev_assignments` entry; `null` = developer crashed. Under `elite`: one per **task**, in `tasks` order — that task's `## dev result` block cut from the elite-developer's report; `null` = the report has no block for it |
| `integration_report` | object\|null | `{ verdict, findings[], report }`. `null` under `express` or crash. Under `elite` it is derived from each block's `#### full_suite` (PASS only if every task's suite passed) and also carries `derived_from: 'elite-developer'` and `missing_sections[]` |
| `review_report` | object\|null | `{ verdict, findings[], report }`. `null` unless `full` ran. Under `elite` it is derived from each block's `#### review`, `#### fix_loop` and `### pendingFollowups`: APPROVE only if nothing is left open, with one finding per open item; same two extra fields |
| `spec_prep_report` | object\|null | Stage 0 (Spec-Prep, `standard`/`full`/`elite`) result: `{ specs_generated[], scaffolds_created[], low_confidence_items[], checker_result{ verdict, issues[] }, error? }`. Low-confidence items, a failing checker, or a crash are added to `warnings` (never fails the session). `null` under `express` |
| `spec_reconcile_report` | object\|null | Stage 3.5 (Spec-Reconcile, `standard`/`full`/`elite`) result: `{ mode: audit\|apply, reconciled[], contract_ambiguities[], trace_updates[], verification_impacts[], error? }`. Each `contract_ambiguity` is also appended to `pending_followups` (source `spec-reconciler`) and each `verification_impact` to `warnings`. `null` under `express` or when the session did not pass before it. It runs before the final check, so a failed final check can leave this report, with what it applied, beside `passed: false` |
| `closer_report` | object\|null | Close stage result: `{ tasks_processed[{ task_id, status_set, criteria_checked, hours_logged, trace_updated, requirement_ids_linked, requirement_link_missing, plan_updates[{ doc_id, stable_id, dev_stage, applied }], schedule_stale, ops_failed[{ op, error }], unexecuted_ops[{ op, reason }], notes }], warnings[], error? }`. `requirement_link_missing: true` = the closer left the task in `review` because it has no requirement link (see below). `null` under `express` or when `passed: false` |
| `closer_failed_tasks` | string[] | Task ids whose close-out the closer reported as failed or incomplete (`ops_failed` / `unexecuted_ops` non-empty), session tasks missing from `closer_report.tasks_processed` (the closer reported no error but skipped them), or every session task when the closer itself failed (`closer_report.error`). A reported-failed/incomplete task has a `closer_failed:` entry in `warnings`; a skipped task has a `Closer did not report on task …` entry. A task whose `status_set` is `unchanged` (the closer could not process it) is always included. Also included: a task whose claimed `status_set` or `criteria_checked` the workflow could not confirm on disk — after the closer, a read-only `session-closer-verifier` reads every claimed task back (`handoff_get_task`) and the workflow compares status and checked criteria deterministically; a mismatch (`status expected done got todo`, `criterion index N claimed checked but unchecked on disk`) or a task/verifier that could not be read back (fail closed) gets a `closer_failed:` warning naming what differs. Criteria checked on disk but not claimed are not a mismatch. `time_log` is not verified here. Close these by hand; never trust their `status_set`. Not included: a task the closer left in `review` because it has no requirement link (`requirement_link_missing: true`), once the verifier has read `orphan: true` for it back from disk — that is a finished close-out, reported under `warnings`. Included: a missing-link claim the disk does not bear out (the task is not an orphan, or its `orphan` value could not be read back), and a task closed as `done` although it is an orphan on disk. Empty when the closer ran clean or did not run |
| `warnings` | string[] | Close-stage problems (closer crashed, a task not processed, per-task errors). A non-empty list means Step 6 was NOT fully automated, except for five kinds of entry. A `verification:` line says that the work is `unverified` (its tasks stay in `review`, see "Verification results") or what is not known about a check or a change: tell the user. An `isolation:` line says that the worktrees were not used (`shared`) or that their separation was not confirmed (`unverified`), with the reasons: tell the user. A `design_decisions:` line says that a report's decision section could not be read, or that a report contradicts the decision rules (read the report; never commit a stop-list operation before the user answers). A `requirement_link_missing:` line names a task the closer closed as `review` on purpose because it has no requirement link (see "Tasks left in review for a missing requirement link"). An `empty_rejection:` line says that the tester or the reviewer rejected without a finding or a usable report and was asked once more (not counted in `rounds`), and how that ended: its second verdict was used, or it counts as crashed and the session did not pass. The line quotes the discarded report and names files the reviewer had edited. In `stage_telemetry` the second request has the label `tester:retry` / `reviewer:retry` |
| `pending_followups` | object[] | `{ source, task_id, severity, location, problem, crashed }`. Empty when converged. Under `elite` the `source` is `elite-developer` |
| `elite_report` | string\|null | `elite` only (absent otherwise): the last elite-developer report as returned, before it was cut into `dev_reports`. Read it when a `dev_reports` entry is `null` |
| `model` | string | `elite` only (absent otherwise): the model the elite-developer ran on (`elite_model`, default `fable`). Name it when you report what the session cost |
| `token_usage` | number\|object\|null | `elite` only (absent otherwise): the usage metadata the elite-developer launches returned, totalled over the rounds. `null` = no launch returned any, which is not "zero tokens". Report it as it is; the workflow does not convert it into a cost |
| `stage_timings` | object | `elite` only (absent otherwise): wall-clock milliseconds per internal stage `{ spec_check, implementation, adversarial_test, full_suite, review, fix_loop, spec_reconcile }`, as the elite-developer stated them in its report (`- elapsed_ms:`), summed over tasks and rounds. All seven keys are always present; `null` = the agent did not time that stage. `timing.elapsed_ms` is the whole run, measured by the workflow |
| `session_log` | object[] | per-round trace. Every entry carries `profile`, the resolved profile, so an entry of an elite session reads `profile: 'elite'` |

> **`passed: true` means less under a shallower profile.** Under `express` it means the
> developer's own gates passed — no independent verification ran. Read `stages_run`.

> **Always check `pending_followups` even when `passed: true`.** The workflow demotes
> unresolved findings to followups rather than failing the session. A `crashed: true` entry
> means the agent produced no report (BLOCKER) — absence of review, not absence of defects.

> **Verdicts are structured, not scraped.** `.verdict` is an enum. Read human-readable
> content from `.report`. A crashed agent (`null`) is a failure, never a pass.

> **The closer agent already performs most of this step.** Under `standard`/`full` the
> workflow's Close stage runs `session-closer`, which checks off `met: true` done_criteria,
> runs `trace_update` / `requirement_ids` linking, sets each task to `done` (fully verified
> and linked to a requirement) or `review`, and logs the developer-reported actual hours with `log_time` (`hours_logged`; do not log them again by hand). Read `closer_report` and **verify rather than repeat** it: the workflow already read every claimed task's status and checked criteria back from disk (a mismatch lands in `closer_failed_tasks`), so spot-check rather than re-verify everything. Do the
> manual procedure below only for what it did not cover: when `warnings` holds anything but
> `requirement_link_missing:` / `empty_rejection:` / `design_decisions:` / `verification:` lines or
> `closer_report.error` is set, for any task listed in `closer_failed_tasks` (this includes a
> task missing from `closer_report.tasks_processed`),
> and under `express` / `passed: false` where no closer runs. Surface every closer warning to
> the user.

#### Check off done_criteria — every round, regardless of pass/fail

Read `dev_reports` for `### done_criteria progress` lines. For every `met: true`, call:

```
handoff_check_criterion(task_id, criterion_index, checked=true)
```

Do this **before** branching on `passed`. Partial progress should not wait for a session-wide pass.
One exception: under `batched` the developers ran nothing, so when `passed` is `false`, check off
criteria only when `verification.state` is `verified`.

#### Verification results (when `verification` was passed)

Tell the user the mode that ran and, when `verification.reason` is set, why it is not the one asked
for. Under `batched`, show what the tester and the review-fixer changed: `fixes` as a count with the
files, and every entry of `test_changes`, `behaviour_changes`, `undeclared_changes` and
`skipped_mutations`.

With `passed: true` the `state` can still be `unverified`: no recorded run backs a check, and a
`verification:` line of `warnings` says which. Leave the tasks in `review`, never `done`, in every step
below, tell the user the `reason`, and close them only after their checks have run and passed.

#### Design decisions of the reports

Before marking tasks done or committing, handle `design_decisions` (under `express`, or when the
workflow returned none, read the `### Design decisions` sections of `dev_reports`) as sections 3 to
5 of `Skill(handoff-task-loop:design-decisions)` say:

- File each on the Review Board (under `ask` only the stop-list ones: the others are asked, not
  filed); no second item for a decision already filed. Pass the entry's `review_item` to
  `handoff_review_add` as it is; when it is null for an entry that has to be filed, complete what
  `review_item_missing` names and write the item in the shape of section 4.
- Write its `R-nnn` into the task notes and the commit message, one commit per decision where the
  files allow it.
- A task with a decision that waits for the user (`"implemented": false`) is not `done`: set it
  `blocked` with `waiting for R-nnn` (`board`, or a stop-list operation), or ask now (`ask`).

#### Update requirement state from developer reports

Every developer report has a `### Requirements addressed` section. A section whose only
line is `- None — <reason>` names no requirement: apply nothing for that task, and read the
reason, because the task will need a requirement link before it can be `done` (see "Tasks
left in review for a missing requirement link" below). Otherwise apply the section —
this is the **only** place requirement state is written; developers report, they never
call `handoff_doc_verify`/`handoff_trace_update` themselves (see session-developer's
read-only rule). One `trace_update` call per task, one `trace_ingest` call per session —
this replaces the pre-M2 `update_task` → `set_dev_stage` → `set_refs` ×2 → `req_scan` →
`req_status` sequence (4-6 calls per requirement) for any project using layer documents.
A project with no layer documents at all keeps using the legacy `doc_verify`-based steps
below (layer-less items have no `trace_update` op surface).

**Per task, once — `handoff_trace_update`:**

Parse the task's own report lines (format: see session-developer's `### Requirements
addressed`, below) into one `ops` array and make one call:

```
handoff_trace_update(task_id="<task_id>", ops: [
  {op: "link", item: "<stable_id>", role: "implements"|"executes"},   // every stable_id named, once
  {op: "set", item: "<stable_id>", dev_stage: "implemented"},          // per "Implemented" line
  {op: "record", item: "<stable_id>", result: "pass", evidence: ["<path::name>"]},  // per "Tested"/"Result" line
  // "New-item" lines are informational only — the doc save already happened; no op needed
])
```

- `link` makes Requirements Explorer show the task↔requirement connection (without it,
  `SubItem.task_ids` stays empty) — include one per stable_id named anywhere in the report,
  even if it's also the target of a `set`/`record` op in the same call.
- A `pass`/`fail`/`blocked` "Result" line becomes a `record` op; "Implemented" becomes a
  `set(dev_stage: "implemented")`; "Tested" becomes a `set(dev_stage: "tested")` **and** a
  `record` op if the report gives a concrete pass/fail outcome, not just "added a test".
- `dry_run: true` first if you are unsure the ops will validate — `trace_update` writes
  nothing at all if any op in the batch fails validation, so a single malformed stable_id
  doesn't silently eat the rest of the task's valid updates.
- **Partial-failure retry**: if `failed` is present, retry **only** the ops not in
  `applied` on the next call — resending the whole array double-records `record`/
  `clear_suspect` audit entries. Retry at most once per session round;
  if it still fails, leave it for the next round's rework notes rather than looping.
- **Never add a `waive-verify`/`waive-refine`/`derived` op yourself.** If `applied`
  contains a `waiver_added` warning triggered by a developer's own `upsert_item`, surface
  it to the user for confirmation before relying on it — do not pre-approve one in the
  manager's own `ops` array.

**Per session, once — `handoff_trace_ingest`:**

After the integration tester's whole-project test run produces a result file that
`handoff_trace_ingest` reads (JUnit XML preferred; the tool lists its formats), call
`handoff_trace_ingest(format: "<format>", output_file: "<path>")` **once for the whole session** instead of per-task `record`
calls for every test that ran as part of the full suite — this both matches test names to
multiple items in one pass and avoids recording the same CI run N times. Check
`missing_refs` in the response — a declared `test:` attribute with zero matches means that
item's result was **not** recorded (never silently overwritten with a partial run).

**Project with no layer documents** (legacy path, unchanged from M1):

1. Parse each line: `- <stable_id>: <action> <description> (<file>)`.
2. `handoff_update_task(task={ id: "<task_id>", requirement_ids: ["<stable_id>", ...] })`
3. For each "Implemented" line: `handoff_doc_verify(doc_id, action="set_dev_stage",
   sub_item_id="<stable_id>", dev_stage="implemented")` and `action="set_refs"` with
   `impl_refs`.
4. For each "Added test" line: same with `dev_stage="tested"` and `test_refs`.
5. Run `handoff_doc_req_scan(scope_paths=["src/", "tests/"])` for auto-discovered links;
   apply suggestions with `confidence > 0.8` via `set_refs`.
6. Call `handoff_doc_req_status` to refresh `_requirements_summary.json`.

#### Before marking a task done — check `trace_next`

For a project using layer documents, call `handoff_trace_next(task_id="<task_id>")`
before marking the task `done` in the step below. A non-empty `actions[]` result means
there is still a blocker the done-guard would also warn about (§13 of
`skills/handoff-trace/SKILL.md`) — surface it to the user rather than closing the task
silently. This is advisory (the done-guard itself still fires on the `update_task` call
in `warn`/`block` mode); it just gives the user the reason before the status change
instead of only in the guard's own warning text.

Do this **before** marking tasks done, so a task closed in step 6 already reflects the
requirement state its own report claimed.

#### Tasks left in review for a missing requirement link

The closer never marks a task `done` while it has no requirement link. It sets such a task
to `review`, appends a `Requirement link missing: ...` entry to the task's notes, reports
`requirement_link_missing: true` for it, and the workflow adds a `requirement_link_missing:`
line to `warnings`. This is not a closer failure: the task is not in `closer_failed_tasks`,
and nothing has to be repeated. Do not mark it `done` by hand to tidy up. Settle the link
first, with the user:

1. Read the task's `### Requirements addressed` line in `dev_reports`. `- None — new
   requirement needed ...` and `- None — no-trace ...` say which way the developer thinks it
   should go.
2. Tell the user which tasks are waiting and why, then do one of:
   - an existing requirement covers the work: `handoff_trace_propose(task_id="<id>")` lists
     candidates; link with `handoff_update_task(task={ id, requirement_ids: [...] })`;
   - the requirement is missing: add it first (the `handoff-requirements` skill; a new layer
     item needs the user's confirmation), then link the task to it;
   - the work is deliberately outside requirement traceability: add the label `no-trace`
     (pass the labels the task already has too), with the user's agreement.
3. Mark the task `done` once it is linked or labelled.

The verdict is the server's, not yours: `handoff_get_task(task_id, include_orphan: true)`
returns `orphan: true` for exactly these tasks, by the rule of the `task_orphan` lint rule.
A task labelled `no-trace`, a task with a requirement link and a parent task whose subtasks
are all accounted for get `orphan: false` and are closed as usual. In a project with no layer
document every task gets `orphan: false`, so the close-out there is what it always was.

With `[trace] orphan_guard = "block"` the project keeps an orphan out of `review` as well, so
the closer cannot move it: the task is then listed in `closer_failed_tasks` (`status_set:
unchanged`, the rejected call in `ops_failed`), its notes carry the same entry, and it is
settled the same way.

When you close tasks yourself (under `express`, on `passed: false`, or for a task in
`closer_failed_tasks`), apply the same rule: read `orphan` first, and leave an orphan task in
`review` with the note instead of marking it `done`.

#### Review Board auto-sync

Since v0.49.1, `handoff_update_task(task={id, status: "review"})` automatically creates a Review Board
item with the task's unchecked done_criteria. A task labelled `awaiting-merge` (finished on a
branch that is not merged yet) is the exception and gets no item. When the task later moves to
`done`, the item is auto-resolved as `approved`; moving back to `in_progress` resolves it as
`rework`.

What the automatic sync does not cover is registered once each:

- design decisions, spec choices and every operation that waits for the user (push, publishing,
  deploy and the rest of the stop list): as "Design decisions of the reports" and
  `Skill(handoff-task-loop:design-decisions)` say, with `item_type="decision"`, choices as
  checkboxes, and `recommended` with `provisional` where the work goes on;
- something the user has to do or check by hand, such as a manual verification:
  `handoff_review_add(title="...", category="...", item_type="action", task_id="<task>",
  body="...")`, or `item_type="confirmation"` when the user only has to say yes or no.

#### Unmerged tasks (`dev_isolation`)

A task of `unmerged_tasks` is not `done`: its work is not in the integration branch. The closer
leaves it in `review` with the label `awaiting-merge` and notes the branch and what blocked the
merge. Wherever you close such a task yourself (under `express`, where no closer runs; on
`passed: false`; for a task of `closer_failed_tasks` or one a closer warning names), set
`status: "review"` and the label `awaiting-merge` together in one `handoff_update_task` call,
keeping its other labels, with `notes_append` naming the branch. Show the user the reason and the
files; never move or delete them. The merge and `done` follow "Merging waiting branches" of
`session-loop-plan`. Commit nothing of the developers' work yourself: it is already on the branches.

#### On success (passed: true, pending_followups empty)

1. (done_criteria already checked off above)
2. Mark tasks done: `handoff_update_task(task={ id, status: "done", notes_append: "..." })`
   (not a task that is still an orphan: see "Tasks left in review for a missing requirement
   link" above; not a task of `unmerged_tasks`: see "Unmerged tasks"; no task when
   the `state` is `unverified`: see "Verification results")
3. **File discovered issues**, every one, as `_bug-report-protocol.md` says:
   - Collect `### Discovered issues` from `dev_reports`, `integration_report`, `review_report`
   - Duplicate-check via `handoff_list_tasks`
   - Create each with `origin_task_id`, a kind label and `found-during-loop`, `triage` when the
     plan's setting for its kind is `ask`, `scope_paths`, and `requirement_ids` or `no-trace`
   - Settle its place on the roadmap (`roadmap_placement`), and make a task that cannot be
     finished without a filed bug depend on it
4. Persist durable findings via `handoff_doc_save` / `handoff_memory_save` if warranted
5. Run quality gates, then commit (with the `R-nnn` of the design decisions, see above). After a
   `final_check.ok`, the whole test suite is not run again while `handoff-mcp verify status test`
   answers `ok`

#### Parent task completion check

No server signal exists for this; the manager derives it. After a task is marked `done` (by the
closer or manually), if it has a `parent_id`:

1. `handoff_list_tasks` and collect the siblings (same `parent_id`). Check each distinct parent
   once per session. A task with no `parent_id` → skip.
2. If **every** sibling, including this task, is `done` or `skipped` (and at least one is
   `done`), the parent is completable ("`parent_completable`"). Tell the user:
   "All child tasks of `<parent_id>` are complete."
3. Close the parent: call `handoff_trace_next(task_id="<parent_id>")` and read the parent's
   own `done_criteria`. If `actions[]` is empty and no parent criterion is unchecked (check off
   those the children's evidence satisfies via `handoff_check_criterion`), mark it done:
   `handoff_update_task(task={ id: "<parent_id>", status: "done", notes_append: "All child tasks done (<ids>)." })`.
   A parent (any task with children) is exempt from the `schedule.estimate_hours` requirement,
   so none is needed. Parent already `done` → skip.
4. Otherwise (blockers or unverifiable parent criteria) do **not** close it: report the reason
   to the user and leave the parent in its current status.

#### Plan updates (`plan_update_needed`) and schedule signal

The `handoff_update_task` response for a task moving to `done` may end with a
`plan_update_needed: [{doc_id, stable_id, current_dev_stage, suggested_dev_stage}]` line and/or
`schedule_stale: true`. The `session-closer` applies `plan_update_needed` (see its Step 5) and
returns it as `plan_updates` in `closer_report`; when the manager closes a task itself
(`express` / `passed: false` recovery / closer warning), parse the response and apply each entry
the same way (`handoff_doc_verify(doc_id, action="set_dev_stage", sub_item_id=<stable_id>,
dev_stage=<suggested_dev_stage>)`), skipping any whose `current_dev_stage` is already at or
beyond the suggestion. The server derives `dev_stage` from the implementing tasks, and the line
names only items whose implementing tasks are all finished; write no stage for any other item. Remember whether any response carried
`schedule_stale: true` (or the closer reported `schedule_stale`) for Step 7. Absent lines →
nothing to do.

#### On success with pending_followups (passed: true, non-empty)

Same as above, plus **before commit**:

1. Duplicate-check each followup against `handoff_list_tasks`
2. Create follow-up tasks via `handoff_update_task` (omit `id`), as `_bug-report-protocol.md`
   says (`origin_task_id` = the followup's task, `triage`, `scope_paths`, requirement link or
   `no-trace`, place on the roadmap), with:
   - Title: `[review-followup]` prefix (add `[agent-crashed]` if `crashed: true`)
   - Status: `todo` (backlog)
   - Priority: `high` for BLOCKER / `crashed: true`, `medium` for MAJOR, `low` for MINOR/NIT
   - Labels: `["found-during-loop", "review-followup"]` plus its kind, `bug` / `improvement` / `spec`
     (add `"agent-crash"` when `crashed: true`)
   - Notes: problem, location, source stage, originating task_id, session ID
3. Write a doc via `handoff_doc_save` for the batch — what's unresolved, recommended fix, open questions
4. Tell the user explicitly — this is not a silent pass. If any `crashed: true`, call it out.
5. Mark original tasks `done` (not those of `unmerged_tasks`, and none when the `state` is `unverified`) — once filed, the followups are
   separate backlog items. The closer had left a task with a followup in `review`, because nothing
   was filed yet; a task with a BLOCKER or `crashed: true` followup stays there

#### On failure (passed: false)

A developer, the tester or the reviewer crashed or returned nothing usable, or the checks did not
pass.

- With `task_outcomes`: set each task to the `status` it gives (`todo` for a task never started,
  else `review`), with its `reason` in `notes_append`, a bundled `t1+t2` one by one. Without it,
  leave tasks in `review` status
- Record failure reason in `notes_append`
- Show `verification.state`, its `reason` and `remaining`, and `final_check.reason`, when present. Revert
  nothing: the changes stay in the tree, uncommitted
- `preexisting_failures`: show each with its evidence and ask the user what to do
- **Still file discovered issues and close the session (step 7)**
- Report to user and ask for guidance

### 7. Close session and handoff (MUST run at every session end)

**Regardless of step 6 success/failure, always close the session.**
Skipping this breaks the handoff chain for the next session.

**Before `handoff_save_context`: re-run the schedule if it went stale.** If any
`handoff_update_task` response in Step 6 (yours or the closer's `schedule_stale` /
`closer_report`) carried `schedule_stale: true`, call `handoff_auto_schedule(dry_run=false)`
once and record the outcome (tasks rescheduled, `warnings`) in the session summary / log. If
no response carried `schedule_stale`, skip — projects without plan documents never see it. A
failure here is a warning in the handoff notes, not a reason to skip closing the session.

```
handoff_save_context(
  session_status="closed",
  summary="Session N complete: <summary of what was done>",
  decisions=[
    { decision: "<what was decided>", confidence: "confirmed", reason: "<why>" }
  ],
  handoff_notes=[
    { category: "suggestion",
      note: "Done: <what was implemented/fixed>. Next: <what the next session should do>" },
    { category: "caution", note: "<risks or caveats for the next session>" },
    { category: "context", note: "<background the next session needs>" }
  ],
  context_pointers=[
    { path: "<file the next session should read>", reason: "<why>" }
  ],
  related_task_ids=["<completed task IDs>"]
)
```

A closing save that warns `ROADMAP_UNPLACED_IN_SESSION` names tasks still without a place on the
roadmap: settle them (`_bug-report-protocol.md`). Then tell the user the tasks filed in this
session, each with its plan item (or why it has none).

**handoff_notes must include:**

- `suggestion` (required): What's done + next action. Read at step 0 of the next session.
- `caution`: Caveats (unresolved issues, failed tasks, known constraints)
- `context`: Background the next session needs (design decision rationale, etc.)

### 8. Next session

- If the goal is not yet met, `/loop` triggers the next iteration
- A plan run goes on by itself or stops, by the state it asked for before closing
  (`session-loop-plan`, "Go on or stop")
- **Step 0 runs at the top of each iteration**, loading the handoff from step 7
- This ensures "Session N completion -> Session N+1 start" is properly chained
- Steps 0b and 0c follow Step 0 in every iteration, when their `[onboarding]` keys
  are on: the project is checked again before each session, not only before the first

## Task selector (argument parsing)

Users can scope the loop via arguments to `/session-loop`.
The manager parses these and fetches the matching tasks with `handoff_list_tasks`
(`ids=[...], include_descendants=true` when task ids are specified; `status_filter="todo"`
only when they are not).

| Format | Meaning | Example |
|---|---|---|
| `t1,t2,t3` | Specific IDs only (comma-sep) | `/session-loop t1,t2` |
| `t5-` | All todo from t5 onward | `/session-loop t5-` |
| `t5-t9` | Range (inclusive) | `/session-loop t5-t9` |
| `goal: <cond>` | Natural language stop condition | `/session-loop goal: ...` |
| `plan: <selector>` | Run a plan: a plan's slug or id, a plan item, a milestone, or a word of a title or priority (Step 1) | `/session-loop plan: P0` |
| `profile: <name>` | Pipeline profile for this run (step 2b); combines with any selector | `/session-loop t1,t2 profile: elite` |
| `decision_mode: ask\|board` | How design decisions are handled in this run (step 2, item 6); combines with any selector. An unknown value is an error that names `board` and `ask` | `/session-loop t1 decision_mode: ask` |
| `verify_mode: per_developer\|batched` | Who runs the checks in this run (step 2h); combines with any selector. An unknown value is an error that names `per_developer` and `batched` | `/session-loop t1,t2 verify_mode: batched` |
| (no args) | The plan, when one decides (Step 1); else all todo tasks | `/session-loop` |

- Tasks with non-`todo` status are skipped (reported to user). A named parent that is
  not `todo` (for example `in_progress`) is not skipped as a whole: its `todo` subtasks
  are the work to run, and the parent itself is only reported.
- A session that stopped leaves its unfinished tasks `in_progress`, where no `todo` list shows
  them. Without task ids, fetch `handoff_list_tasks(status_filter="in_progress")` as well, once
  at the start and once before the completion procedure. Of the tasks without children, name
  those without a live claim (`lock` is absent or its lease has expired) and not started by
  this run. Another session may still be working on them, since not every session claims its
  tasks: ask the user whether to continue them in this run or leave them.
- Open-ended ranges (`t5-`) include all todo tasks with IDs >= t5.
- Mixed formats (`t1,t3-t5`) are supported.
- `profile: <name>` is not a task selector: it selects no tasks and can follow any of the
  formats above (or stand alone, meaning "all todo tasks, under this profile").

## Goal (stop condition)

With task selector: Stop when all specified tasks are done.
Without args, no plan (default): **Stop when zero todo tasks remain in handoff.**
Plan run: the `state` of `next` decides (`session-loop-plan`, "Go on or stop"); the checks below do
not apply.

Each iteration checks the target tasks:
- With a task selector naming ids:
  `handoff_list_tasks(ids=[<the specified ids>], include_descendants=true)` and look for any
  task or subtask that is still `todo` (never fetch all todo tasks for this check). A named
  parent that is not `todo` (for example `in_progress`) does not keep the loop running by
  itself: once none of its subtasks is `todo`, report the parent so the user can close it.
- Without a task selector (or an open-ended `t5-`): `handoff_list_tasks(status_filter="todo")`.

If target tasks remain, continue. If zero, run completion procedure.

## Completion (when goal is met)

1. `handoff_save_context` with final summary
2. Report to user and end the loop, with the count and titles of the unanswered `provisional`
   decisions

## Rules

- **Do not start implementation without user approval** (session plan + uncertainties first).
  In a plan run a recorded approval that covers the batch (`approval.batch_covered`, the
  `session-loop-plan` skill) is that approval.
- **Never launch the Workflow after a failed preflight (Step 0b) or smoke check (Step 0c).**
  A failed check ends the session; it is not a warning to plan around.
- **Never fake a completion report.** If the reviewer says FAIL, don't close the task.
- **Never swallow discovered issues.** Follow `_bug-report-protocol.md`.
- **Never leave a session's tasks sitting in `todo` while the Workflow runs.** Mark
  them `in_progress` in step 4b, before the Workflow call.
- **Check off done_criteria as reports come in, not only when the session passes.**
  A rework round can genuinely satisfy some criteria — don't wait for the whole
  session to pass to record that.
- `.handoff/` direct editing is forbidden. Use `handoff_*` MCP tools only.
- **Do not push.** Stop at commit.
- **Before asking the user to approve a push or publishing**, list the open provisional decisions
  (count and titles) of the Review Board.
- **A stop-list operation never goes on with a recommendation**, whatever `decision_mode` says
  (`design-decisions` skill, section 3).
- **Always use `name: "handoff-task-loop:session-execute"` for the Workflow.** Never write inline scripts.
  Inline scripts bypass agent definitions (agentType routing) and model settings.
  All customization goes through `args`.
