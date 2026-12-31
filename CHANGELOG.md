# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.54.1] - 2026-12-31

### Added

- **A mark on something that changed can be removed in one step once you have checked it.** `handoff_trace_suspect(action="clear", targets=[{"upstream": "REQ-001"}])` now removes every mark the change of REQ-001 left: on links, on tasks and on its own result. `{"item": ...}` also accepts the present content of the files an item refers to. Lint findings, the check before a task is finished and the session start say which call removes a mark.
- **A task that is started says which of its requirements changed since it was written** (`REQUIREMENT_CHANGED`).
- **Saving a changed requirement says which finished tasks it affects** (`suspect_introduced.done_tasks`) and how many marks need a look (`actionable`).
- **`handoff_trace_lint` counts its findings per rule** (`counts_by_rule`).
- **A plan item can name the requirements it carries out** (`- covers: FR-001, FR-002`). `handoff_roadmap` shows which of them have no task yet (`missing`) and which tasks for them are not on the item (`outside_tasks`); the item is not complete until both are empty. See "Tasks are made when an item is started" in the README.
- **`handoff_trace_tasks(mode="propose")` gathers what you need to write good tasks** for a plan item or some requirements: their text, acceptance criteria, specs, tests, code and similar tasks. It creates nothing.
- **`handoff_next_step` goes on with an unfinished plan** (new state `plan_unfinished`), and the release check has an item `plan_items_ready`.
- **`handoff_brainstorm_status` lists the `plans` made from a brainstorm**, and `handoff_roadmap` marks tasks that have nothing but a title (`needs_detail`).

### Changed

- **While a plan is active, `handoff_update_task` no longer creates a task that is on none of its items.** Name the item in `plan_items`, label the task `triage`, or label it `no-roadmap` and give the reason in `notes`. `[roadmap] task_gate = "warn"` brings back the old behaviour. The command line, the import and the review board are not affected.
- **`/brainstorm-loop` ends in a roadmap.** It proposes one plan (several only for parts that are released or stopped separately, or live in different repositories) with 3 to 7 items, and saves it once you approve. No tasks are made.
- **`/requirement-loop` no longer makes a task per requirement.** It writes the requirements of one plan item (`plan: <slug> item: <PL id>`) and assigns them to it with `covers`. `/session-loop` makes the verification items and tasks of an item when it is started, one task per deliverable, after checking that the item still holds. Pass `tasks: all` for the old way. `requirement-execute` takes the same choice as `task_creation` (`on_start` by default; `parent_task_id` is needed only with `all`).
- **`handoff_trace_tasks(mode="apply")` needs `allow_bulk: true`**, and `plan_item` while a plan is active. It makes one task per requirement from its title, which is rarely what you want.
- **Requirements that wait for their plan item are not reported one by one.** `handoff_trace_next` and `handoff_trace_lint` give their number as `awaiting_start`.
- **New requirements are announced once per save**, not once each, and not for plan items or specs.
- **Only marks that need a look are reported.** A change used to mark every link to it, and all marks were shown alike. Now those count that affect a task in progress or a recorded pass; the others are kept, counted as `informational`, and `info` in the lint. `handoff_trace_suspect` lists them with `include_informational: true` or any filter. `[trace] suspect_notice = "all"` brings back the old behaviour.
- **`suspect_summary` at session start is worked out when a session is closed or a mark is removed**, no longer taken from the last trace report, and says when documents or results changed since.
- **`handoff_trace_lint` lists 50 findings unless you pass `limit`.** The counts and the exit code cover all of them. `handoff-mcp trace lint` still lists everything.

### Fixed

- **A timer record an old VSCode extension left behind no longer adds hours that nobody worked.** `handoff_timer_stop` used to add the time since the record was written. It is dropped now, and the answer says so. Extensions from v0.19.0 on have no timer; `timer_provider = "vscode"` warns about that.
- **`handoff_roadmap(action="next")` says what to do when it answers `ready` without a task to start** (`next_step`): the tasks of the first item have to be made.
- **Opening a session no longer warns about notes that are only needed when it is closed.**
- **A plan in a project without milestones is no longer warned about missing milestones** (`DIAG-D004`).
- **`handoff_trace_suspect(action="clear")` rejects a target with an unknown key** (`task` for `task_id`) instead of ignoring the key.
- **A release no longer stops when npm takes long to show a published package.** The wait is 45 minutes instead of 15.

## [0.54.0] - 2026-12-31

### Added

- **`handoff-mcp verify run <name>` runs a command of `[commands]` and records the result**: exit code, times, the end of the output, and what the working tree held. `handoff-mcp verify status` says whether the last result still holds, or whether files, the command or its variables changed since. Both work on the current directory, so a worktree is checked itself. See "Running checks" in the README.
- **`[commands] test_scoped` declares how to test some targets only** (`["npm", "test", "--", "{targets}"]`), and **`[commands.env]`** variables for the commands `verify` runs. `handoff_update_config` warns about a definition that cannot work.
- **Git worktrees can be checked side by side.** `[commands.worktree_env]` gives the commands of `verify run` variables of their own in a linked worktree, with `{slot}`, `{slot_dir}` (a directory per worktree in your cache directory) and `{worktree}`; `[commands] worktree_setup` prepares a worktree before its first check. `handoff_worktree_merge` removes the slot directory with the worktree. See "Linked git worktrees" in the README.
- **`handoff-mcp verify isolation` says whether worktrees would write their build output to the same place** (`shared`, `separate` or `unverified`), without running or writing anything.
- **`/session-loop` can verify the work of several developers together (`batched`).** The developers write code and tests side by side and run nothing; then one role runs the checks and fixes what fails itself, until the whole test suite passes. Findings of a review go to a new `session-review-fixer` (Opus, `review_fixer_model`), which alternates with the reviewer. After a fix only what failed and what the fix affects is checked again. The session passes only with a current record of the whole suite, and when nothing was changed unreported after the review. Choose it with `[commands.verification] mode = "batched"` or `verify_mode: batched`; `red` is set there too. The default stays `per_developer`. See "Running checks" in the README.
- **`handoff-mcp verify snapshot` and `verify changes` say which files changed after a certain moment**, without a commit: which were added, modified or deleted, whether only a command such as the formatter changed them, and how often each check ran since. See "What changed since a moment" in the README.
- **`handoff-mcp verify plan` shows the verification settings of a session**, where each comes from, which commands are defined, and for each task the tests affected by its files. It runs and writes nothing.
- **The checks of a session are measured.** `handoff-mcp verify session start` and `end` add up the recorded runs of a session: how many of each command, how long, and for how much of the time one was running. `/session-loop` calls them and reports the numbers. When a check was running for more than half of the time in three sessions, `verify plan` shows the other verification mode as a `suggestion` with the numbers; nothing changes unless you say so, and `verify session decline` puts it away. See "How long the checks of a session take" in the README.
- **`handoff-mcp setup` also proposes `test_scoped` and `typecheck`** where the manifest leaves no doubt (a single Cargo project, `vitest run` or `jest`, pytest, pyright), says what each value rests on, and names the checks that are still not set.
- **`handoff_trace_tree` marks a pass that rests on an outdated result** (`own.reverify: true`, also selectable in `fields`). The state stays `passing`.

### Changed

- **The release check (`release-check`, `handoff_release_check`, and the release guard) no longer passes a requirement on an outdated result.** A requirement that reads `passing` while its verification, or one below it, is older than what it checked is listed as `passing, needs re-verification`. Verify it again and record the result, or clear the mark with `handoff_trace_suspect` when the change has no effect; for a changed referenced file, set the reference again.
- **A server that serves several projects no longer makes a write wait for another project's write.**
- **A command that is stopped because its time is up takes everything it started with it**, on Linux also processes started while it is being stopped and those whose parent has already ended. The same happens when handoff-mcp itself is told to end while a command runs (`setup --check --run`, `release-check --run`, `verify run`).
- **Parallel worktrees of the task loop are used only when their build outputs are apart** (`track_mode: worktree`). `/session-loop` runs `verify isolation` first: when the outputs are shared, the developers run one at a time in the current working tree, with no merge, and you are told why. `session-execute` takes the answer as `isolation_check` and reports `isolation` in its result.

### Fixed

- **`handoff_dashboard` no longer writes to projects other than the calling one.** It used to end expired claims in every project it listed, which changed task files there. It now shows them as expired.
- **A verification of an acceptance criterion that was removed no longer counts as a pass** in the release check. `handoff_trace_suspect` lists the reference (`REQ-001#AC1`) with an empty `current_hash` until it names a criterion that exists. A result recorded before a `verifies` reference was added or corrected does not count for the new one.
- **One verification item can cover several acceptance criteria of a requirement** (`verifies: REQ-001#AC1, REQ-001#AC2`). Only the first one was counted.
- **Items of plan documents are no longer counted as requirements by the release check**, so a milestone that has a plan can pass.

## [0.53.0] - 2026-12-30

### Added

- **`handoff_next_step` tells when requirements exist but no task does** (new state `no_tasks`, with the call that makes the tasks). It used to say that everything was done, or that a milestone could be released.
- **Review board items with English labels are read** (`- [ ] Confirmed`, `Memo:`), beside the Japanese ones, and keep their language when they are changed. New items are still written with the Japanese labels.
- **Copied images are removed with the review item that showed them** (`removed_images` of `handoff_review_resolve`), unless something in `.handoff/` still names them or they were edited.
- **Evidence that names a missing file, or one outside the project, is recorded with a warning** (`handoff_trace_record`, `handoff_trace_update`, `handoff_trace_test_run`). `handoff_trace_impact` and `handoff_doc_req_impact` say so when `file` does not exist.
- **The reference of all tools, commands and settings is generated from the program** (`docs/reference/`), and a test fails when it is out of date.

### Changed

- **`handoff-mcp task bulk-update` exits with 1 when an entry was refused.** The entries that were accepted are still applied and the answer is the same.
- **`handoff_doc_reassemble` resolves `output_path` against the project directory**, not the directory the server runs in, and returns the absolute path. On the command line a relative path is still relative to the current directory.
- **The long tool descriptions begin with what the tool is for and how to call it**, and the path arguments say what they are relative to.

### Fixed

- **`handoff_get_capacity` counted the hours of a task more than once**: a task of 10 hours on two days was allocated 20. Its hours are now spread over its work days, both ends included.
- **`handoff_dashboard` ignored `[dashboard] scan_dirs`** of the project it is called from and always scanned `~/pro/`. `max_depth` and `exclude_patterns` beside it count too.
- **`handoff_doc_save` accepts a slug as `doc_id`**, like the other document tools.
- **Closing a session no longer warns about missing decisions, notes or checklist items that were recorded earlier in the session.**
- **Commands no longer panic when their output is cut** (`handoff-mcp metrics | head`); the exit code stays that of the command.
- **`handoff_worktree_merge` deletes a merged branch that has an upstream**, such as `origin/main`; it used to be left with an error of git. Whether it is merged is judged by the branch it was merged into.
- **A merge that only changes upper and lower case of a file name is refused with its own reason** (`same_name_on_disk`) on disks that do not tell the names apart, instead of calling the file untracked.

## [0.52.1] - 2026-12-29

### Fixed

- **handoff-mcp can be installed from crates.io again.** Version 0.52.0 was published to npm only: its crate package lacked some source files and did not build, so crates.io has no 0.52.0. Apart from the package contents, 0.52.1 is the same as 0.52.0.

## [0.52.0] - 2026-12-29

### Added

- **`handoff-mcp review lock --hold`** keeps other handoff-mcp processes from writing `review_board.md` while a program without `flock`, such as an editor extension, writes it. It works like `doc lock --hold`.
- **A warning when an update drops a checked done criterion** (`CHECKED_CRITERION_LOST`, `handoff_update_task` and `handoff_bulk_update_tasks`): `done_criteria` replaces the whole list.
- **A session records the plans it works on and the user's approval of them** (`handoff_save_context` with `plan_scope`, `plan_approval`, `plan_approval_add` and `track`; CLI `session save --plan-scope '<JSON>' --plan-approval record`). The next session, one made by `handoff_import_context` included, takes the scope over while open work is left in it, and `handoff_load_context` returns `roadmap_resume` with the scope, the number of unfinished tasks and whether the approval still holds. Approvals are judged per plan: that of a plan set to `approval=per_plan` holds also beside a plan that asks every time. It ends when the scope is widened, or when the settings or the `rules`/`stop` sections of the plan change. A fork copies the scope only, and a merge drops the approval. Approval changes are logged as `roadmap.approved` events.
- **Tasks and task events name the session**: a new task stores `created_by_session`, and `task.status_changed` events carry the `session_id` of whoever made the change. Neither is written when the session cannot be told.
- **Settings per plan document for how its work is done** (`handoff_roadmap(action="configure")`, CLI `handoff-mcp roadmap configure --doc-id <plan> --set found_bugs=first`): when found bugs and improvements are handled, how parallel work runs, the integration branch, the approval unit, how design decisions are handled and the session-loop profile. They are stored in the `roadmap` key of the plan's frontmatter, and the reply names where each value in force comes from. Project-wide values go in the new `[roadmap.defaults]` section and `[session_loop] decision_mode`; `[roadmap] auto_place` is accepted too. `handoff_doctor` reports bad hand-written values.
- **`handoff_update_config` merges a table given for `session_loop`, `roadmap` or `roadmap.defaults` key by key**, so setting one key no longer drops the others.

- **Tasks that are missing from the roadmap are reported.** With an active plan, `handoff_trace_lint` has the rule `task_off_roadmap` (warning; reason `unlinked`, `closed_item` or `dangling`), `handoff_load_context` returns `roadmap_health` (count, five ids, tasks waiting for triage) and closing a session warns `ROADMAP_UNPLACED_IN_SESSION` about the tasks created in it. What was put off (label `triage`) is never silent: it is reported also when it carries `no-roadmap` (reason `no_roadmap`) and after the last plan is finished, closing any session names it (`ROADMAP_PUT_OFF_OFF_PLAN`), and `handoff_roadmap(action="next")` lists it under `discovered` with `off_roadmap`, so that no plan is `complete` while such an issue is left. Lint and load name a plan document that cannot be read, so that "nothing is missing" is not mistaken for "could not check". Saving, editing or deleting a plan document lists the tasks that dropped off it in `roadmap_detached`, and `handoff_update_task` warns `ROADMAP_DETACHED` when a move or a link change does.

- **What to do next in a plan** (`handoff_roadmap(action="next")`, CLI `handoff-mcp roadmap next [--selector P0]`). Name a plan, plan item, milestone or priority, or leave it out to go on where the last session stopped. The reply gives the tasks to resume and to start, what waits for whom, what is blocked and why, the issues to sort out (a bug or improvement labelled `triage`, whatever the plan's setting for its kind), the plan items without tasks, one `state`, and the plan's `rules` and `stop` sections. It writes nothing. When several plan items of the scope are open, `item_heads` also names the next task of each of them, so that a plan with one item per parallel lane shows every lane, and the session plan of a loop lists the lanes its batch leaves out, together with the stop conditions of the plan. When the name could mean several plans it lists the candidates instead (CLI exit code 3). While an approval holds, only the covered tasks are offered; in a scope that mixes approved plans and others a batch never holds both, and `approval.plans` and `approval.batch_covered` say which plans and which batches need no further question. Bugs and improvements set to `parallel` or `ask` are listed on a track of their own (`tracks.bugs`), so they do not hold up the plan's own work, and `suggested_track` says which side to take next so that sessions alternate. A task moved to `review` with the label `awaiting-merge` (finished on a branch that is not merged yet) gets no item on the User Review Board; adding the label to a task already in `review` resolves its pending item as `superseded`, and removing it files an item again.

- **Progress of the plans without a hand-kept status table** (`handoff_roadmap(action="status")`, CLI `handoff-mcp roadmap status [--all] [--format markdown]`). Per plan item it counts the tasks that are done, in progress, in review, waiting for the user, to do and blocked; per plan the finished items, the plan's own work apart from bugs and improvements, estimated and logged hours, and the last sessions that worked on it with the tasks they finished. `--all` covers every plan, marked `active`, `closed` or `complete`. Unfinished tasks that are on no plan are listed once. It writes nothing.
- **`handoff_dashboard` and `handoff_get_metrics` report every plan**: their `roadmap` object gains `plans` (title, state, item and task progress of each plan) and `off_roadmap` (unfinished tasks on no plan), and the `item_progress` of a milestone counts the items of all plans instead of those of the last updated one. The milestone `requirement_coverage` of `handoff_get_metrics` no longer counts links to plan items, and both warn about a plan document that cannot be read (`handoff_get_metrics` in a `warnings` array that is present only then). The other keys are unchanged.
- **A plan document can give the decisions taken and when the plan is done, beside its rules and stop conditions** (sections marked `- section: decisions` or `done`). `handoff_roadmap(action="next")` returns all four per plan in `guidance`, a plan without any such section has no entry there, and the texts of all plans are limited to 8 KB: `stop` is never cut, and `truncated_sections` names the document sections to read for the rest. Saving a plan document with an unknown `section` value warns (`UNKNOWN_PLAN_SECTION`).
- **`plan_items` sets a task's place on the roadmap separately from its requirements** (`handoff_update_task`, CLI `task update --plan-items PL-001,PL-002`). It replaces only the links to plan items.
- **A new task is put on the roadmap by itself** (`handoff_update_task`, CLI `task update`): on the plan items the call names, else those of its parent, else one of the task it was found while working on (the new `task.origin_task_id`, CLI `--origin-task-id`), else the one item of the plan scope of your own session in this worktree. A task without a milestone gets the item's, and a finished item with a new task is unfinished again. The reply says where and why (`roadmap_placement: {...}`); when nothing decides, `Info [ROADMAP_UNPLACED]` follows with up to three candidate items. Set `[roadmap] auto_place = "suggest"` to be told instead of linked, or `"off"` to link only what you name or what a parent passes on. A project without plan items sees no change.
- **Imported, generated and escalated tasks are put on the roadmap too**: `handoff_import_context` (whose tasks now also take `plan_items` and `origin_task_id`), `handoff_trace_tasks` with `mode="apply"` and `handoff_review_resolve` with `escalate`. The import and the generator answer with one `roadmap: {placed, unplaced}` summary and a single `ROADMAP_UNPLACED` notice; an escalation answers with `roadmap_placement`.
- **`/session-loop` and `$handoff-session-loop` run a plan** (`plan: <selector>`, or no argument in a project with an active plan; asking to "continue the plan" leads there through the `handoff` skill). The loop takes its tasks from `handoff_roadmap(action="next")`, records the plan scope, asks for approval as the plan's `approval` setting says, claims the tasks, and goes on while there is work it may start, without a progress file. Truncated guidance is read in full first, and it never moves on to another plan. Pushing and publishing need their own approval as before, and a run with task ids, or a project without an active plan, is unchanged. The procedure is the new `session-loop-plan` skill of the task-loop plugin.
- **A design decision on the User Review Board can carry a recommendation** (`handoff_review_add` with `recommended` and `provisional: true`, written as attribute lines; the entry `handoff_review_resolve` archives keeps them). `provisional` says the work goes on with the recommended choice until you answer. `handoff_review_list`, `handoff_review_read` and `handoff_load_context` return `recommended`, `provisional` and `recommended_selected`, `review_board.provisional_pending_count` counts the unanswered ones, and `handoff_release_check` lists them in `pending_decisions` with a warning, without changing its verdict.
- **The skills ask how a plan is to be worked** when `/requirement-loop` writes one, when one is written by hand or migrated, and before the first run of a plan with no confirmed settings: one message in plain words with a recommendation for each question, answerable with "all recommended", including what to do with the bugs and improvements already on the plan. A confirmed plan is not asked again, and a later wish such as "fix the bugs first" changes that one setting and reports it. The questions are in the `handoff` skill (`references/plan-settings.md`); the task-loop plugins carry a copy of their own and load it before asking. A recommendation other than the default names where it comes from. Issues found while planning are filed after you have seen the plan, and `no-trace` is not used for a requirement that is missing.
- **A plan can work its own tasks and the bugs side by side** (`track_mode` of the plan, in `/session-loop` and `$handoff-session-loop`). `alternate` takes turns, `agents` implements both in one session when their files do not overlap, and `worktree` has each developer work in a git worktree that Claude Code makes (`session-execute` takes `dev_isolation: "worktree"` with `base_sha`). The session plan names the parallel units and the integration target (the plan's `integration_branch`, else the current branch) before it starts. After the developers, a merger agent merges their branches with `handoff_worktree_merge`, and the tester and the reviewer verify the merged tree. A task whose branch is not merged is left in `review` with the label `awaiting-merge`, not `done`. A merge into a default branch always needs your approval. Codex runs the tracks one after the other in the current working tree.
- **`handoff_worktree_merge`** (CLI `handoff-mcp worktree merge --branch <branch> --into <branch> [--dry-run]`): merge the branch of a worktree into the branch of the primary worktree. Everything is checked before the first change, and a refusal names the reason and the files: a default branch without `allow_default_branch`, another branch checked out, an unfinished operation, uncommitted changes (also behind `skip-worktree` or `assume-unchanged`), uncommitted work of the branch, ignored or untracked files the merge would overwrite or delete (renamed directories included), a conflict, or a result that cannot be computed beforehand (git older than 2.38). Hooks run, and nothing is stashed, reset, forced or pushed. The worktree of the branch is removed only when it holds nothing but build output and copies of your files. Two merges in one repository run one after the other, and with `commit` (CLI `--commit`) a call can be repeated when its answer did not arrive.
- **Moving a hand-written progress file to a plan document** (handoff skill, `references/plan-migration.md`): where each part of the file goes, one plan item per parallel lane, tasks ordered without losing the progress of the items they were on, and a check per lane with `handoff_roadmap(action="next")`. The plan and a line at the top of the file say that the file need not be read any more; tasks in progress that cannot be gone on with are sorted out, old plan items are kept beside the lanes, and what must not start before a stoppable step gets a dependency. The file is never deleted. The procedures that make a plan now label a bug fix planned from the start `mainline`. With your consent the old file is kept in `archive/` and a pointer to the plan takes its place, because an assistant reads a progress file it finds whatever the first line says.

### Changed

- **The session loops always show the session plan before they start**, also when the plan was approved for all its sessions or you asked not to be asked again: what is worked on side by side, where it is merged, and how design decisions are handled.
- **A design decision with a choice that is already ticked is rejected** (`handoff_review_add`, and `handoff_review_update` for a choice that was not ticked before): it would count as answered before the user has seen it. A decision with fewer than two choices, a `task_id` or `doc_id` that does not exist, and a `similarity_pct` and `threshold` in different units are filed with a warning. The descriptions of the tool now carry an example for each kind of item.
- **Nested choices and choices that start with `*`, `+` or a number count** on the User Review Board. Ticking one had no effect before.
- **Image paths on the User Review Board are checked, and the images are kept** (`handoff_review_add`, `handoff_review_update`). A path is relative to the project directory, or absolute; the older forms seen from `.handoff/` still work. A file that is missing, outside the project, larger than 10 MB or not an image is refused, where it was stored without a word before. An image outside `.handoff/` is copied to `.handoff/review_board_assets/`, so an item still shows it after a test run replaced the original or its worktree was removed. The reply lists what was stored in `images`, and `handoff_review_update` can now change `expected_image`, `actual_image` and `diff_image`.
- **Every tool refuses arguments it does not declare, and values of another type** (MCP and CLI). Before, 79 of 108 tools dropped them and reported success: `handoff_save_context(decisions="...")` stored no decision, and `handoff_list_tasks(status_filter=["done"])` listed every task. The error names each key or value, the closest known name, and the object a misplaced key belongs in (`Put 'requirement_ids' inside 'task'`); values outside a declared list of choices and negative counts are refused as well. `null` still counts as absent, and free-form objects such as `environment` are not judged. `handoff_update_config` refuses a configuration key that no version reads and no longer skips a value of the wrong type; keys already in `config.toml` are read as before. A client that sent stray arguments has to stop doing so. The example calls in the skills, the tool texts and the hints that were wrong are corrected.
- **The instructions the server gives a client say which tool files what**: a question to the user goes on the User Review Board, a plan is saved as a plan document, and `handoff_roadmap(action="next")` says what to do next. When there is no plan to answer from, `next` returns a `next_step` for that case: how to save a first plan, what a stored plan document lacks, or that every plan is finished.

- **The task loops (`/session-loop`, `/bugfix-loop`, `$handoff-session-loop`) no longer stop to ask about a design decision** the spec leaves open. The default is now `decision_mode: board`: they go on with the option they recommend and file one item per decision on the User Review Board (`recommended`, `provisional: true`), name its `R-nnn` in the task notes and the commit, and show the open ones before asking to push or publish. Your answer is reflected at the start of the next session; another choice than the one in use becomes a `rework` task. Push, publishing, irreversible deletion or data migration, costs, contracts, rewriting an approved baseline, merging into the default branch and a plan's `stop` conditions always wait for your answer. To be asked before each decision, as before, set `[session_loop] decision_mode = "ask"` (or pass `decision_mode: ask` for one run). The rules are in the new `design-decisions` skill of the task-loop plugin, and the workflow result gains `decision_mode` and `design_decisions`. Every session plan (and the Gate of `/bugfix-loop`) shows the mode, what set it, how to change it for this run and for good, and the open provisional decisions. Each item has the good and bad of every choice with the recommended one first and marked: each entry of `design_decisions` carries the arguments of `handoff_review_add` ready to file (`review_item`), and a report that lacks a part is named in `warnings`. `/bugfix-loop`, which starts its developers outside the workflow, gets the same items from their reports with the plugin's `scripts/design-decision-items.mjs` (it needs Node; without it the manager writes them in the same shape).

- **A link to a plan item no longer counts as a requirement link, and plan items are no longer judged as requirements.** Being on the roadmap says when a task is done, not what it is for.
  - **`task_orphan` can report more tasks** than before: every task whose only links are to plan items. The same goes for `[trace] orphan_guard`, `handoff_get_task(include_orphan)`, the `Orphan Tasks` report section and the hint on task creation, and the task-loop session-closer now leaves such tasks in `review`. Link each one to its requirement (`handoff_update_task(task: {id, requirement_ids: [...]})`, or `task update --requirement-ids` on the CLI), or, when it has none on purpose, add the label `no-trace` (`task: {id, labels: ["no-trace"]}`; `labels` replaces the list, so pass the existing ones too).
  - A project whose only layer documents are plans does not use requirement traceability, so nothing in it is an orphan.
  - `[trace] done_guard` no longer judges links to plan items (also in the `trace.blockers` of `handoff_get_task`).
  - `handoff_trace_lint` no longer reports plan items under `unverified`, `unrefined`, `orphan`, `missing_profile_layer`, `leaf_without_acceptance`, `missing_acceptance` or `unbaselined`, and they are left out of the coverage counts of `handoff_trace_report`, the requirement counts of `handoff_load_context` and `handoff_doc_req_status`, and the milestone `requirement_coverage` of `handoff_dashboard`. The counts that `handoff_load_context` shows are stored ones: they change at the next document write or `handoff_doc_req_status` call. `handoff_doc_req_list`, `handoff_trace_tree`, `dev_stage` and your `[[trace.lint.require]]` rules are unchanged.

- **`handoff_trace_tasks` makes no task for a plan item unless `items` names it.** A scan of the whole project or a `select` covers the items of the other documents only; a plan says when work is done, not what is to be built.
- **`requirement_ids` no longer takes a task off the roadmap.** Its links to plan items stay when the ids name only requirements, and the reply says so (`Info [PLAN_LINKS_KEPT]`). Ids of plan items in it are handled like `plan_items`: when it names nothing else, the requirement links stay (`Info [REQUIREMENT_LINKS_KEPT]`; before, they were removed without a word), and a list of both kinds replaces each kind with its own ids (`Info [REQUIREMENT_IDS_SPLIT]`). `[]` still removes the requirement links. The `NEW_REQUIREMENT_DETECTED` hint names `plan_items` for an item of a plan and `requirement_ids` for any other. A call that took a task off a plan item by leaving its id out of `requirement_ids` now has to pass `plan_items`; this includes removing a plan item in the task view of handoff-vscode up to 0.18. There, removing the last requirement of a task that is on a plan item also leaves it linked, since only plan ids are then sent. When none of the ids given can be linked (a typo), the task now keeps the links it has instead of losing them (`Warning [LINKS_KEPT]`).

- **The `Session Handoff` section that `handoff-mcp setup` writes to `CLAUDE.md` now covers plans, the roadmap and design decisions**: how to save a plan so that tasks can be linked to it, putting every new task on the roadmap, and continuing with the recommended option while recording the decision on the User Review Board. To be asked before each decision instead, change the rules as described in the section. Existing `CLAUDE.md` files are not changed; `handoff-mcp setup --force` replaces the section, including your own edits to it.

- **Ticking a choice now answers a design decision on the User Review Board.** An `item_type: decision` item with at least one ticked choice (a `- [x] text` line outside code blocks) is `answered`, even with an unticked confirmation box and an empty memo; before, it stayed `pending`. `handoff_review_list`, `handoff_review_read` and `handoff_load_context` follow the same rule. Other item types are judged as before. Decision items that already have a ticked choice, including a pre-ticked recommendation, show as answered after the update.

- **A claim now ends with the work it protects**: when the task leaves `in_progress` in any way (also through `handoff_bulk_update_tasks`), and when `handoff_save_context` or an import closes the session it was made for. The task keeps its status, and the next session can claim it at once instead of waiting for the lease; it no longer returns to `todo` by itself, so `/session-loop` now lists unfinished `in_progress` tasks. `handoff_merge_sessions` moves the claims to the merged session and its owner, and taking over a session (`handoff_load_context` with `adopt`, or resuming another agent's paused one) takes the claims its owner made through it, so that the new owner can renew and release them. An update that ends the claim of another agent says so. `handoff_claim_task` without `session_id` records your active session in this worktree; the id of a closed session is not recorded and returns a warning, and neither is a short id that fits several open sessions. Releasing a task after it left `in_progress` therefore answers "not locked".

- **The task loops file every found issue and open finding, and put it on the roadmap themselves** (`session-loop`, `bugfix-loop`, the Codex loop): with the task it was found in (`origin_task_id`), its kind, `triage` when the plan says to ask about that kind, the files it concerns, and a requirement link or `no-trace`. A task that cannot be finished without a found bug now depends on it. Before, the loop only suggested adding new tasks to the plan.

### Removed

- **The multi-worktree mode of the session loop** (`[worktree.session_loop]`, the `session-loop-multi-wt` procedure with its hand-written git steps). Parallel work now uses the worktrees of Claude Code and `handoff_worktree_merge`. An old config with that section is no error; `handoff_load_context` and `handoff_get_config` say which values are no longer used, and `init` no longer writes the section. `[worktree] handoff_root` and `auto_link` work as before. `handoff_auto_schedule` no longer reads `max_concurrent_wts` from it.

### Fixed

- **A memo or body with a line that starts with `# ` is refused by `handoff_review_update`**, like `##` and `###`: the text after it was written outside the item, where nothing reads it. A memo that starts with a code fence is refused with the reason.
- **A server that runs for a long time no longer keeps growing** (Linux). `handoff_doc_query` rebuilds its search index after a document changed, and the memory of the replaced index was not given back to the system: with 16 MB of documents a server reached 700 MB and more. It now stays near the size of one index.
- **The board item filed for a task in `review` no longer lists plan items as requirements.**
- **The images of visual evidence show on the board item that is filed when a task goes to `review`.** Their paths were stored as seen from the project directory, so the item could not open them.
- **The scripts that sync generated files (`scripts/sync-*.sh`) refuse an unknown argument** such as `--help` instead of running the sync.
- **A linked worktree of the same repository no longer gets the split-brain warning** just because its directory is named differently from the project; a `handoff_root` that holds another project's state is still reported.
- **The ignore rule to use for `.handoff` is `/.handoff`, without a trailing slash** (README). In a linked worktree `.handoff` is a symbolic link, which `/.handoff/` does not match, so the link could be committed. A project with `/.handoff/` keeps working.
- **Deleting the confirmation box of a review board item no longer turns its last choice into the box.** Only a task-list line labelled `確認済み` is the confirmation box; before, the last checkbox of an item was taken for it, so a ticked choice could be read as a confirmation instead of a selection.
- **A task created straight in `review` gets its item on the User Review Board**, whether `handoff_update_task` or `handoff_import_context` made it; before, only a task that was moved there did. A task labelled `awaiting-merge` still gets none.
- **A task waiting for a review or an answer no longer goes back to `todo` when its claim expires.** A claimed task that was moved to `review`, `blocked` or `skipped` kept its lease, and when that ran out (30 minutes by default) the task returned to the backlog and could be started again without the answer. Now only an `in_progress` task goes back.
- **`handoff_bulk_update_tasks`, `handoff_check_criterion`, `handoff_log_time`, `handoff_auto_schedule` and the task links written from the document side (`handoff_doc_save`, `handoff_trace_update` link and unlink) no longer undo what another process writes to the same task at the same moment.** They could bring back an old status or claim and leave two status files for one task.
- **`handoff-mcp setup --force` no longer deletes what follows the `Session Handoff` section under a level 1 heading**: it removed everything up to the next `## ` heading. It now stops at the next level 1 or level 2 heading, and headings inside code blocks no longer end the section early.
- **A session saved and closed in one call from a linked worktree now belongs to the primary session**, like one created active and closed later: it records that session in `parent_session_id` and `continues`, takes over its plan record, and is no longer offered as a previous session of its own beside it.
- **`handoff_import_context` with `skip_session_close` no longer loses the plan scope**: the imported session takes the scope of your active session (not its approval).
- **A session imported from a linked worktree with no active session of yours now belongs to the primary session**, as one saved there does: it records that session in `parent_session_id` and `continues`, and takes over its plan record, the one `handoff_load_context` shows there.
- **`handoff_doc_query` no longer reports a document as `index_pending`, without a document hash, when its index was finished while the answer was being put together.**
- **`handoff_import_context` with a `session` that has no `summary` is refused before any task is written.** Before, the tasks were created and the call then failed.
- **`handoff_bulk_update_tasks` now keeps the User Review Board in step** (CLI `task bulk-update`): moving a task into `review` adds its item and moving it out resolves it, as `handoff_update_task` does. Items left pending by earlier bulk updates stay on the board; resolve them with `handoff_review_resolve`.
- **Adding a label to a finished task no longer answers `Warning [DONE_TASK_OVERWRITE]`**; only removing one does.
- **`handoff_claim_task` says when the claimed task has no estimate** (`CLAIM_NO_ESTIMATE`). Such a claim succeeded silently and every later update of the task was then refused.
- **The skills no longer say that `handoff_auto_schedule` gives tasks their `order`.** It dates them in the order of the plan and writes no `order` into them, so a task moved to another plan item follows that item, and an `order` you set stays.

## [0.51.4] - 2026-12-26

0.51.3 was not published to npm, crates.io or GitHub Releases; this version also contains its changes.

### Fixed

- **Prompts no longer wait up to 30 seconds for the document hook in projects with many documents** (`UserPromptSubmit hook [handoff/handoff_doc_query] timed out after 30s`): `handoff_doc_query` computed its search index from every document in the first query of each session and again after any edit. The index is now kept in `.handoff/docs/index_cache/` (added to `.handoff/.gitignore`, safe to delete) and only changed sections are analysed again. The first query after the update builds it once, on several threads.
- **`handoff_doc_query` answers the MCP server's callers within about 4 seconds**: it waits at most 2 seconds for sections that are not indexed yet, answers from the others and finishes in the background. Such an answer carries `index_pending`, the number of incomplete documents. If the query as a whole takes more than 4 seconds, the answer is empty and carries `timed_out: true`. The CLI waits until everything is indexed.

## [0.51.3] - 2026-12-24

### Fixed

- **Memories, sessions, referrals and reports created at the same moment no longer replace each other**: `memory save` run by several agents at once could report `saved` for each and keep only some of them; sessions saved or closed with the same summary within one second, and reports generated within one second, kept only the last. Each one now gets a name of its own, and reports made at once get different versions.
- **Locks now hold on Docker Desktop shared folders**: processes that created a lock file at the same moment could all get the lock, so the first parallel writes in a project could overwrite each other.
- **`session-loop` no longer sends developers a rejection that says nothing**: when the tester or the reviewer rejects without a finding or a usable report, the same role is asked once more, which does not count as a round. If that is empty too, the session does not pass. Both cases are listed in `warnings` with the discarded report.
- **`output_file` of `handoff_trace_matrix` could leave the project on Windows**: a path that starts with a slash (`/tmp/x.csv`) or names a drive without a root (`C:x.csv`) was accepted. Both are now refused, like any other absolute path.
- **Files written from the built-in templates on Windows no longer contain CRLF**: reports, the generated `CLAUDE.md` sections and the PDF templates were embedded with CRLF in the Windows binaries. PDF templates already generated in a project are left as they are.
- **Local drive paths on Windows no longer start with `\\?\`**: session worktrees, `pdf_path` and other returned paths now use the usual `C:\...` form, and `handoff_doctor` finds a server registered for one project in `~/.claude.json`. Sessions saved with the old form are still recognised.
- **A broken `.handoff` link in a worktree is repaired on Windows**: removing it failed, so every call in that worktree failed until it was deleted by hand.
- **The Codex memory hook is no longer stalled by a hung query on macOS**: `HANDOFF_MEMORY_TIMEOUT` had no effect on systems without a `timeout` command, which includes a stock macOS. Copy `handoff-memory-inject.sh` to `~/.codex/` again to get the fix.

## [0.51.2] - 2026-12-23

### Added

- **`task claim`, `task release` and `task reclaim` on the CLI**: the counterparts of the MCP claim tools, with the same conflict, lease and `dev_stage` behaviour. `--agent-id <id>` names the owner of a claim; `claim` and `release` require it and only the same ID can release a claim, while `reclaim` releases anyone's. A blank ID and the reserved word `unknown` are refused. `task update` takes the same optional `--agent-id`, so the owner can renew a lease from the CLI and an edit of someone else's claim is flagged.
- **`handoff-mcp doc lock --hold`**: holds `.handoff/docs.lock` for a program that cannot lock files itself. It prints `{"locked":true,"path":...}` once it holds the lock and releases it when its standard input is closed (exit 0), which also happens when the caller is killed; keep that pipe open, since `/dev/null` ends the hold at once. It exits 1 when the lock was never held (closing standard input ends the wait for it) or could not be announced or watched, and 3 when `--max-hold-ms` (default 15000) passes first. On Unix it also exits 1 when the lock file was removed or replaced while held. It refuses a blank or unexpanded `--project-dir`. Do not call commands that write documents while holding it.
- **`dry_run` for `handoff_doc_repair_task_ids`** (CLI: `doc repair-task-ids --dry-run`): previews what the repair would change without writing anything. The response now also carries `dry_run` and `dev_stage_changes` (`[{doc_id, stable_id, from, to}]`) and `warnings` naming the documents that could not be read. Unknown arguments to this tool are now rejected.
- **`task_id` for `handoff_doc_repair_task_ids`** (CLI: `doc repair-task-ids --task-id t1,t2`): recomputes only the `dev_stage` of the requirements linked to those tasks and leaves everything else as it is.
- **`doc` on the `set` op of `handoff_trace_update`**: names the document (slug or doc_id) whose copy of the item is written. The result now reports the `doc_id`.
- **`dev_stage_drift` lint rule** (warning): reports requirements whose recorded `dev_stage` differs from what their tasks imply.
- **`done_not_run` lint rule** (info): reports basic-spec and verification items whose linked tasks are all done but that have no recorded result.
- **Documentation of task IDs and parent-child relations**: how `parent_id` relates to dot-form task IDs is now described in the README and in the `handoff_update_task` tool description.
- README and skills now explain that `dev_stage` comes from tasks while verification state comes from recorded run results.
- **`uncheck` action for `handoff_doc_verify`** (CLI: `doc verify --action uncheck`): returns a verified or skipped section or item (a freeform item by its `label`) to `pending` and clears who verified it, when, and the content hash recorded at verification. Notes are kept. On a layer document it follows the same rule as `check`.
- **A priority can be cleared**: pass `null` to `set_priority` of `handoff_doc_verify` or to the `set` op of `handoff_trace_update` (CLI: `doc verify --action set_priority --priority null`). Layer documents still take priorities only from their body.
- **`add_task_ids` / `remove_task_ids` for `handoff_doc_save`** (CLI: `--add-task-ids`, `--remove-task-ids`): link or unlink single tasks without replacing the whole `task_ids` set, so concurrent calls no longer drop each other's links.
- **`layer` filter for `handoff_doc_list`** (CLI: `doc list --layer`): the CLI help already named the flag, but it was ignored.
- **`refused` in the results of `handoff_trace_update` and `handoff_trace_delta`**: lists the link changes that were left out because a document cannot be read or an ID is ambiguous. `dry_run` and `propose` list what the real call would refuse.
- An empty string clears a task's `milestone`, `start_date` or `due_date` (it used to be stored as an empty value).

### Changed

- **The CLI refuses what it does not understand.** An unknown flag used to be ignored, so `task update --task-id t1` created a new task and a mistyped `--dry-run` wrote for real. It is now an error that lists the accepted flags, as are a flag without its value and a value of the wrong type. So is a flag given twice with different values, and `--body` together with `--body-file`. `task update --task-id` now means `--id`. Flags are read by the type each tool declares, so text such as `a,b` or `true` for `--body` is no longer turned into something else and dropped.
- **`handoff_update_task` rejects list fields of the wrong shape.** `labels`, `links`, `scope_paths`, `dependencies`, `requirement_ids` and `done_criteria` that are not arrays of the declared items (`null` included) used to clear the stored list; `handoff_import_context` dropped them, and any other field it did not understand, and now rejects them before creating anything. Other parts of a call that used to be ignored are errors as well: unknown fields (a `task_id` or `parent_id` inside `task`, for example), values of the wrong type, a blank title, `move_to` together with other changes, and a `parent_id` that is not the parent of the existing task.
- **`trace lint` narrowed with `--rules` exits 2 when a document cannot be read**, unless the rules include `frontmatter_invalid`. It used to exit 0 without checking that document. `--changed-only` does the same when a file has changed.
- **`handoff_release_task` needs a live claim and guards the status it reverts to.** Releasing a task that nobody holds used to succeed, and could reopen finished work; it is now refused, and the error points to `handoff_update_task` for changing the status. A `revert_status` other than the current status passes the same checks as `handoff_update_task` (estimate requirement, orphan guard, done guard, and for `done` checked criteria and finished children), and `done` records `completed_at`. A release that changes the status is followed up like a status update: a `task.status_changed` event, the review board, `plan_update_needed` and `schedule_stale`.
- **`plan_update_needed` lists only plan items whose derived `dev_stage` is `implemented`.**
- **`handoff_doc_repair_task_ids` now also repairs `dev_stage`**, after repairing `task_ids`.
- **A `set` op of `handoff_trace_update` on an ID defined in several documents now fails unless `doc` is given.** It used to change one of the copies without saying which.

### Fixed

- **`task update --labels z` no longer clears the labels.** One value for `--labels`, `--links` or `--dependencies` was read as an empty list under a success message, and `--scope-paths` was not stored at all.
- **Tasks created at the same time no longer get the same ID.** Creating and moving tasks is now serialised across processes with `.handoff/tasks.lock`, so a child created while its parent is moved no longer ends up under the old path either.
- **`handoff_doc_update_section` no longer swallows the next heading** when the new content has no line break at its end, as with `--new-content "$(cat file)"`.
- **`handoff_doc_verify` no longer acts on a whole section when the item address is malformed.** A `sub_item_id`, `sub_item_index` or `fragment_seq` of the wrong type is an error. `check_all` refuses an item address instead of ignoring it, and `uncheck` can now undo a `skip` on an item of a layer document.
- **A link refused while applying a delta is no longer lost.** It stays pending in the remaining delta instead of counting as applied.
- **Claim, reclaim and an expired lease are followed up like other status changes**: a `task.status_changed` event, the review board and, for an expired lease, `dev_stage`.
- **`session-execute` hands every rework finding to the developers.** A report without structured findings was cut after 2000 characters, a review finding naming a task outside the session was dropped, and of a plain-text review only the first line of each numbered finding was passed on. Findings are now passed on whole, and one that names no task of the session goes to every task. The follow-ups filed after the last round are no longer cut either.
- `research-execute` no longer cuts the reports, gaps and revision instructions it hands to the next agent.
- `plan_update_needed` answers for the other plan items when one of them cannot be judged.
- `handoff_doc_req_status` answers with a `DIAG-R003` warning when it cannot write its summary file, for example in a read-only `.handoff/`.
- `trace tree --format text` keeps its exit code when standard error is closed.
- **`dev_stage` no longer lags behind the tasks.** It is derived from the non-skipped tasks linked with role `implements` (all done/review: `implemented`; all todo/blocked: `not_started`; otherwise `in_progress`), and is recomputed when links or roles change and on bulk update, claim, release and reclaim. Verification (`executes`) tasks no longer count. It follows the tasks' own links, not the `task_ids` stored on the requirement. `tested` and `verified` are never overwritten.
- **Several server or CLI processes sharing one `.handoff/` no longer lose each other's requirement links or `dev_stage` updates.** Operations that rewrite documents now take a lock file, `.handoff/docs.lock` (covered by the recommended `.handoff/.gitignore`), which the operating system releases when the process exits. On Unix the `.handoff/` directory is locked too, so removing or replacing that file does not let a second handoff-mcp process in. A call waits at most 20 seconds for it (`HANDOFF_DOCS_LOCK_TIMEOUT_MS`) and then fails naming the file, without writing; a status change is saved anyway and reports the skipped `dev_stage` recompute as a warning. `trace report` and `trace slice` can fail the same way when they have something to write. `handoff_doc_req_status` waits at most 5 seconds and then answers anyway, with a `DIAG-R003` warning that its summary file was not refreshed. A `HANDOFF_DOCS_LOCK_TIMEOUT_MS` that is not a number is reported on standard error and the default is used.
- **One unreadable task no longer stops `dev_stage` updates elsewhere.** A task directory without read permission, or a corrupt task file, is now named in a warning and unrelated requirements are still recomputed. A requirement that lists a task which may be the unreadable one keeps its value, and `doc repair-task-ids` neither changes it nor drops that task from `task_ids`. `trace lint --rules dev_stage_drift` follows the same rule and exits 2 when a task could not be read, so that a CI gate does not pass over requirements nobody checked; `--format text` now prints warnings on standard error. The other lint rules still fail when a task cannot be read. A requirement that does not list a hidden task in its `task_ids` cannot be recognised as depending on it.
- A lease length too large to record (`lease_ttl` of `handoff_claim_task`) is now rejected. It could crash the call or produce a lease that never held.
- A call no longer fails with "No such file or directory" when another process changes a task's status while it is scanning the task files.
- `doc verify` accepts `--fragment-seq` (also as a list, `1,2`) and `--sub-item-index`; both were rejected as missing.
- Reopening a finished task clears its `completed_at`.
- A task created directly as `done` now gets a `completed_at`, equal to its creation time.
- A metadata-only `doc save` no longer drops the document's byte-order-mark setting.
- **`doc save --task-ids t1` on the CLI no longer unlinks every task.** A single value for `--task-ids`, `--tags` or `--scope-paths` was read as an empty list: `doc save` cleared the stored list, and other commands taking these flags ignored the value. It is now a one-element list, and a blank value for these `doc save` flags is an error (`'[]'` clears the list). `handoff_doc_save` also rejects a `task_ids`, `tags` or `scope_paths` that is not an array of strings, `null` included, without writing anything.
- **An unreadable document no longer moves links to another document's copy of a requirement.** While a task links an ID in a document that cannot be read, the copy in a readable one is left alone by `dev_stage` updates, the repair and its dry run, the self-repair of `trace report` and `dev_stage_drift`, with a warning; a lint run that could not judge a requirement exits 2. A new link to such an ID (`requirement_ids`, or the `link` op of `handoff_trace_update`) is refused instead of going to the readable copy; a task that already links that copy can still change its role, and so can a `link` op naming a role for the task that links the unread one. Any other link made while a document is unreadable says that uniqueness could not be checked.
- **Links that may belong to an unreadable document are no longer removed silently.** Saving a document without a requirement, `requirement_ids` and the `unlink` op of `handoff_trace_update` keep such a link and say so; the rest of the call applies. The warning for a removed requirement whose link was kept says to make the document readable first. An unreadable task no longer makes a save fail after the document was written: the other tasks are unlinked and the unreadable one is named.
- **Task links of a document are no longer left on one side.** `doc save` checks every task it has to link or unlink, and the document itself, before writing anything. `doc delete` unlinks every task it can and names the rest. `handoff_doc_import` checks its `task_ids` before writing anything and lists only the tasks it linked, and `add_task_ids` naming a listed task that has no link back writes the link.
- **`done_guard` and `orphan_guard` judge the requirement links a call actually leaves.** They counted an addition that is refused and dropped a removal that is not made (an unreadable document, or an ID that several documents define), so a task could pass into `review` or `done`, or be rejected, for links other than the ones written.
- A task file with an unknown status (`_task.wip.json`) counts as unreadable instead of as no task, so a repair no longer drops it from a requirement. Addressing the task by ID now fails and names the file (it used to create a second task with the same ID, or leave a document link behind), and a parent with such a child cannot be finished.
- When a task file cannot be written after the documents were updated, the error says so and how to finish the change.
- **A requirement ID defined in several documents** is now handled the same way by `dev_stage` updates, `trace_lint` and the repair: only the document a task's link targets counts it.

### Security

- Updated `serde_json` to 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650, RUSTSEC-2026-0659) and `rustix` to 1.1.7 (RUSTSEC-2026-0486).

## [0.51.1] - 2026-12-02

### Changed

- **`load_context` response size reduced by 64%** for mature projects (measured on a 579-task project: 54 KB → 20 KB). Six targeted changes:
  - `blocked` tasks no longer bypass the compact task limit — only `in_progress` tasks are budget-exempt (Rule 1). `review` tasks consume budget as new Rule 1b; first-order dependencies of scope tasks as Rule 1c.
  - `affected_doc_ids` in health warnings compressed to `affected_count` + `affected_sample` (first 3 IDs).
  - Structural duplication removed: `suggested_fields` no longer clones `context_pointers`/`references`/`decisions` from `previous_session`; `session_guidance.candidates` removed (use `adoptable_sessions`).
  - Health sections (`trace_health`, `requirements_health`, `docs_health`) return `warning_count` instead of the full `warnings` array; `trace_health.coverage` flattened to `{total, covered, uncovered, suspect_count}` per layer.
  - `review_board.answered_items` cleared when `pending_count=0` in compact mode.
  - `related_task_ids` filtered to `task_scope` intersection when scope is specified.

### Added

- New `scope_reason` values: `review` (tasks in review status, budget-consuming) and `dependency` (first-order deps of scope/active tasks, budget-consuming).

## [0.51.0] - 2026-11-29

### Added

- **Roadmap in `handoff_get_metrics`**: the single-project metrics tool now includes a `roadmap` section (same schema as `handoff_dashboard`'s per-project roadmap) when the project defines milestones. This gives VSCode and other single-project consumers a fast, single-call API for roadmap + metrics data without the multi-project scan overhead of `handoff_dashboard`. The `roadmap` key is a project-level view and is not scoped by `plan_id` or `assignee` filters.

## [0.50.1] - 2026-11-29

### Added

- **PL- prefix** for plan documents: `PL` is now a built-in requirement-layer ID prefix, so plan documents can use `### PL-001 ...` headings for SubItems.
- **DIAG-D004 validation**: `handoff_doc_save` and `handoff_doc_update_section` warn when plan SubItems lack `order` or `milestone` attributes needed for roadmap display.
- **Dashboard `item_progress`**: roadmap rows in `plan_subitems` mode now carry `item_progress: {total, implemented, tested}` from SubItem `dev_stage`, and tasks are sorted by linked SubItem order.
- **`migration_hint` in `load_context`**: projects with milestones but no plan document receive a migration hint guiding agents to create one.
- **`migration_available` in dashboard**: roadmap in `milestone_fallback` mode carries `migration_available: true`.
- **Doctor `plan_exists` check**: `handoff_doctor` warns (not fails) when milestones are defined but no plan document exists.
- **Plan authoring guide**: new `references/plan-authoring.md` in the handoff-docs skill with heading structure, attribute lines, and plan vs requirement vs spec policy.
- **Plan migration guide**: new `references/plan-migration.md` in the handoff skill with step-by-step legacy project migration procedure.
- **Lifecycle integration**: brainstorm → plan → requirement lifecycle documented in requirement-loop and session-loop skills.
- **Getting-started plan step**: optional plan creation step added to the getting-started skill.

### Changed

- `handoff_doc_save` tool description now includes plan document authoring guidance.
- `milestones.md` reference rewritten with step-by-step plan creation procedure.
- `StructuredWarning` gains an `affected_items` field (used by DIAG-D004; skipped when empty for backward compatibility).

## [0.50.0] - 2026-11-29

### Added

- **Review Board rich autosync** (FR-RB-101): `handoff_update_task` auto-sync now writes full context into `review_board.md` — task title, body, done criteria, choices and memos — instead of bare flags. Items carry an `item_type` field (e.g. `task_done_criteria`, `session_checklist`, `spec_reconciler`) for downstream routing.
- **Decision archive** (FR-RB-103): `handoff_review_resolve` archives resolved items with their resolution text and timestamp into a `## Decisions` section of `review_board.md`. Archived decisions persist across board reinitializations.
- **`answered_items` in `load_context`** (FR-RB-104): `handoff_load_context` returns recently archived review board items in `review_board.answered_items`, enabling session continuity for confirmation workflows.
- **Answer reflection workflow** (FR-RB-105): session-loop skill (Step 0a) reflects answered review board items back into task state — ticking done criteria, recording decisions, and routing rework.
- **`escalate` parameter** (NFR-RB-102): `handoff_review_resolve` accepts `escalate: true` to create a user-action task for items that cannot be resolved by the AI, with the decision text as the task's notes.
- **Dashboard `milestone_fallback`**: `handoff_dashboard` roadmap section now works without a plan document by falling back to milestone-based task aggregation.

### Fixed

- **Roadmap tab empty** (t472): dashboard no longer returns an empty roadmap when the project has milestones but no plan document.

### Internal

- Tool coexistence: `handoff_review_resolve` schema updated for forward compatibility with existing `review_*` tools.
- Skill docs: Review Board reference and milestone workflow extracted to `references/` to stay within the 500-line skill size budget.

## [0.49.1] - 2026-11-24

### Added

- **Review Board auto-sync**: `handoff_update_task` automatically syncs the review board when a task transitions to `review` or `done` status. The sync is best-effort — failures produce a `DIAG-D003` warning without blocking the task update.
- **Roadmap in dashboard**: `handoff_dashboard` now includes a `roadmap` section. It reads plan documents for SubItem-based progress tracking; when no plan documents exist, it falls back to milestone-based aggregation (task counts and completion percentages per milestone).
- **`pending_review_tasks_count` fallback**: `handoff_load_context` returns `pending_review_tasks_count` even when no review board file exists, by counting tasks in `review` status. This lets the VSCode extension show pending review counts without requiring a review board to be initialized first.
- **Skill integration**: session-loop (Step 2g + Step 6), session-closer, and dev-cycle skill now include Review Board guidance for agents to follow during task lifecycle.

### Internal

- `cargo-env.sh`: check the effective target directory's filesystem instead of the working directory; skip `-j 1` when `.cargo/config.toml` redirects `target-dir` to a native filesystem.
- `cargo-env.sh`: set `CARGO_INCREMENTAL=0` for hook-driven builds to prevent incremental cache accumulation.
- `deny.toml`: ignore RUSTSEC-2026-0592 (`url` crate stack overflow on nested `blob:` URLs; transitive via typst, not reachable from handoff-mcp).

## [0.49.0] - 2026-11-18

### Added

- **Review Board** (`handoff_review_*`): six new MCP tools for collecting and managing user confirmations on structured items (design decisions, visual regression screenshots, acceptance criteria). `handoff_review_init` scans a task or document for items that need user confirmation and creates a review board. `handoff_review_list` lists all boards with pending/confirmed/total counts. `handoff_review_read` returns a board's items with their status. `handoff_review_update` checks/unchecks items and records memos. `handoff_review_add` adds custom items to an existing board. `handoff_review_resolve` marks a board as resolved (all items confirmed).
  - **VRT metadata**: review board items created from GUI VRT results carry image paths (mock, golden, actual, diff) for the VSCode extension's image comparison view.
  - **Assignee validation**: items can be assigned to a specific person; `handoff_review_update` rejects updates from other assignees.
  - **Session decisions**: a review board can hold session-level decisions (proceed / revise / abort) with a reason; the decision is recorded in the board's history.
  - **Locking**: a board can be locked to prevent further changes after resolution.
  - **Image support**: review items can carry image paths for visual comparison.
  - `handoff_load_context` now includes `review_boards` summary (pending boards count and IDs) so agents discover work waiting for user confirmation at session start.
- **Elite confirmation guard**: all five task-loop workflow scripts (session-execute, requirement-execute, brainstorm-execute, research-execute, spec-execute) now require `elite_confirmed: true` in args when the resolved profile is `elite`. This prevents automated workflows from selecting the elite profile (Fable model, 3–5x cost) without explicit user approval.

### Fixed

- **Session-execute crash recovery**: when a tester or reviewer agent crashes (returns null/empty), the session-execute workflow now aborts immediately (fail-closed) instead of treating the crash as a normal failure and wasting remaining rework rounds with no new feedback. This matches the existing behavior for crashed developers.

### Internal

- `deny.toml`: ignore RUSTSEC-2026-0543 (chrono crate unmaintained advisory; no vulnerability, no alternative).

## [0.48.0] - 2026-11-17

### Added

- **Report chart visuals**: weekly/monthly reports include all Metrics view charts (completion donut, velocity bar, burndown line, burn-up line, status donut) as SVG images via the VSCode extension file channel. Each chart has a title and, for donut charts, an embedded color legend. The `charts` parameter accepts an ID list to include specific charts, or `"none"` to suppress them.
- `handoff-mcp setup` now prepares the whole `CLAUDE.md` the task-loop agents rely on: besides `Session Handoff` it adds the **Build & Test**, **Coding Rules**, **Project Structure** and **Documentation Contract** sections. Sections that already exist (matched by heading, case-insensitive) are never changed, existing content is kept byte for byte, and a second run changes nothing. Fields that could not be filled in are marked `TODO(handoff)`.
- New `[commands]` section in `config.toml` (`install`, `build`, `test`, `lint`, `format`, `typecheck`, `smoke`, `audit`): the source of truth for the project's commands. `handoff-mcp setup` detects them from `package.json` scripts, `Cargo.toml` and `pyproject.toml` (pytest, ruff), writes the ones that have no value yet, and copies them into **Build & Test**. Other project layouts are not an error: write the commands by hand. `handoff_get_config` / `handoff_update_config` read and write the section (`commands.test`, ...); a command that is not a string is rejected.
- `handoff-mcp setup --claude-md-scaffold`: add only the four project sections and the detected commands, without prompts and without touching hooks or `.mcp.json`.
- `handoff-mcp setup --help`.
- **Readiness check**: new MCP tool `handoff_doctor` and the same diagnosis in the terminal as `handoff-mcp setup --check`. It reports, check by check (`pass` / `fail` / `skip`, with a `next_step` on every failure), whether handoff is initialized, the MCP server is registered, `CLAUDE.md` has its project sections with no `TODO(handoff)` left, `[commands]` is defined, the project's commands succeed, no secrets file is tracked by Git and the dependency audit passes. The MCP tool never runs a command: it returns `commands_to_run`, and judges the `results` the agent reports. `handoff-mcp setup --check --run` runs the commands itself (through `sh -c`, or `cmd /C` on Windows, with the `[onboarding] command_timeout_sec` limit, default 600 seconds); `--json` prints the same JSON the tool returns.
- **Secrets and dependency checks** in the readiness check and the release check. `secrets_untracked` fails when Git tracks a file whose name matches `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa`, `id_ed25519`, `credentials.json` or `secrets.*` (`.env.example`, `.env.sample` and `.env.template` are never reported), and lists the paths. Only file names are matched, file contents are not scanned; the tracked files are read from the Git index file without starting `git`; outside a Git repository the check is `skip`. `[onboarding] secret_file_patterns` replaces the patterns. `dependencies_audited` judges the result of `[commands] audit`, quoting the end of its output; it is `skip`, never a pass, when the command is not defined or was not run.
- **Release check**: new MCP tool `handoff_release_check(milestone)` and `handoff-mcp release-check <milestone>` in the terminal. It reports, item by item, whether a milestone is ready to ship: every leaf task done (`tasks_done`), no open task labelled `bug` (`no_open_bugs`), every requirement of the milestone passing (`requirements_verified`), `[commands] test` / `smoke` / `audit` succeeding (`tests_pass`, `smoke_pass`, `dependencies_audited`), no secrets file tracked (`secrets_untracked`), and the items a person confirms (`manual:<name>`, defined in the new `[release] manual_checks`). `ok` is true only when every item passed: a skipped item or one waiting for a person keeps it false. The MCP tool never runs a command: it returns `commands_to_run` and judges the `results` the agent reports; `confirm: ["manual:<name>"]` records a confirmation. Results and confirmations are kept in `.handoff/release/<milestone>.json`; a call without results never falls back on an earlier run. `handoff-mcp release-check <milestone> --run` runs the commands itself; the exit code is 0 when the check is ok, 1 when it is not, 2 when it could not be carried out.
- **Next step**: new MCP tool `handoff_next_step` and `handoff-mcp next-step` in the terminal. It tells which of nine states the project is in (`not_initialized`, `not_ready`, `review_pending`, `in_progress`, `no_brainstorm`, `no_requirements`, `ready_tasks`, `release_ready`, `all_done`, checked in that order) and recommends exactly one operation for it, as `{state, action: {title, command, reason}, facts}`; `facts` holds the counts the decision looked at. It is read-only, runs no command, and works on a project that is not initialized yet. With `[onboarding] next_step = true`, `handoff_load_context` carries the same answer as its `next_step` key; without the setting the response is unchanged. It is separate from `handoff_trace_next`, which lists verification items.
- **Release guard**: with `[onboarding] release_guard = "warn"` or `"block"`, moving a milestone to `released` (`handoff_update_milestone`, `handoff-mcp milestone update`) consults its release check without running any command. Tasks, bugs, requirements, tracked secrets files and confirmations are judged on the spot; `tests_pass`, `smoke_pass` and `dependencies_audited` are read from the last result the release check recorded, and count as not verified when there is none or the command has changed since. `warn` releases the milestone and lists every item that did not pass as a `Warning: release check: ...` line; `block` rejects the call with the same list unless `force: true` is passed. Both say when each recorded result was judged. With `release_guard` off (the default) the reply is unchanged.
- **Beginner preset**: `handoff_init(preset: "beginner")` (`handoff-mcp init --preset beginner`) starts a project with `trace.profile = "minimal"`, `trace.done_guard = "warn"`, `session_loop.profile = "standard"` and the new `[onboarding]` guidance switched on. `handoff_update_config(preset: "beginner")` (`handoff-mcp config update --preset beginner`) applies it to an existing project: when it would replace a value the project already set, nothing is written and the reply lists each change with its old and new value; `confirm: true` (`--confirm`) applies it. An unknown preset is an error and changes nothing.
- **Checks at the start of `/session-loop`** (task-loop plugin), both off by default. With `[onboarding] preflight = "check"` the session manager calls `handoff_doctor` before it fetches a task; with `"run"` it also runs the commands the tool hands out (install, build, test, lint, typecheck and the dependency audit) and reports the results. A project that is not ready ends the session there: every failed check is shown with its `next_step`, nothing is planned and no Workflow is launched. With `[onboarding] smoke_check = true` the manager runs `[commands] smoke` (stopped after `[onboarding] smoke_timeout_sec`, default 120 seconds). A failing smoke check ends the session, files one task labelled `bug` and titled `[smoke] Smoke check failed`, and proposes `/bugfix-loop task: <id>`; launching the loop again while that task is unfinished does not file a second one. A project without a smoke command gets a `skip` note, never a pass.
- **`/bugfix-loop`** (task-loop plugin): a new command that takes one bug from a symptom to a proven fix. It records the bug as a task labelled `bug` and as items of the project's single `bugfixes` document, writes a test that fails because of the bug, shows which requirements and tests the fix touches, and asks "Proceed with the fix / Revise the diagnosis / Abort" before any product code is changed (`delegate` skips the question). After the fix, the same test must pass and the full suite (`[commands] test`) must show no new failure before the task becomes `done`; the task notes hold the failing run, the passing run and the full-suite result, in that order. A symptom that cannot be reproduced leaves the product untouched and sets the task to `blocked`. Start it with a symptom, or with `task: <id>` for an existing bug task such as the `[smoke]` task of `/session-loop`. It reuses the session-developer and session-tester agents and never pushes.
- **Security minimum in `/requirement-loop`** (task-loop plugin), off by default. With `[onboarding] security_min_nfr = true`, Phase 2 does not pass its gate until the user has decided three security items: handling of secrets, validation of external input, and dependency updates. Each is filed as an `NFR-` requirement or ruled out of scope with a reason, and the decisions are kept in a `## Security minimum` section of the NFR document. The NFR checklist and the gate checklist of the `handoff-requirements` skill describe the three items. Without the key, Phase 2 runs as before.
- **Getting started skill**: new skill `handoff-getting-started` (shipped with the `handoff-mcp` plugin; say "getting started" or type `/handoff-getting-started`). It walks a first-time user from an empty directory to one finished task in seven steps, always in the same order, and says before each step what is about to happen: install, `handoff_init` with the beginner preset, `handoff-mcp setup`, the readiness check (`handoff_doctor`), `/brainstorm-loop`, `/requirement-loop`, `/session-loop`. The README Quick Start now opens with this path.
- New `[onboarding]` section in `config.toml`: `preset`, `preflight` (`off` / `check` / `run`), `next_step`, `smoke_check`, `release_guard` (`off` / `warn` / `block`), `security_min_nfr`, `command_timeout_sec`, `smoke_timeout_sec`, `secret_file_patterns`. Every key is off by default; a project without the section behaves exactly as before and its `config.toml` is not rewritten. Values are validated when written through `handoff_update_config`.
- **Elite profile** (`profile: 'elite'`): a single Fable-tier agent replaces the multi-agent pipeline in all five task-loop workflows (session, brainstorm, requirement, research, spec). Closer and verifier remain independent Sonnet agents. Five new agent definitions: `elite-developer`, `elite-investigator`, `elite-requirement-author`, `elite-researcher`, `elite-spec-author`.
- New `elite_model` arg for session-execute (and all elite-enabled workflows): overrides the default Fable model for the elite agent without affecting other roles. `dev_model` is not read under elite.
- `config.toml` `[session_loop] profile` key: persists the default pipeline profile (read by the session-loop skill via `handoff_get_config`). `args.profile` overrides it per invocation.
- `handoff_get_config` / `handoff_update_config` expose the new `[session_loop]` section (Rust struct + handler).
- Cost warning in session-loop: displayed before launching a Workflow when the resolved profile is `elite`.
- Elite observability: session log entries carry a `profile` field; elite results include `model`, `token_usage`, and `stage_timings` (session-execute only). Stage-by-stage `log()` calls for `/workflows` progress.
- `resolveProfileFromConfig()` in profile.js: resolves the effective profile from config + args.
- `elite-report.js`: parser for the elite-developer's structured report format (stage progress, timings, token usage).
- 54 cross-profile backward-compatibility tests (`elite-compat.test.js`), 74 observability tests (`elite-observability.test.js`), and profile-copy parity tests across all workflows.

- **Orphan tasks in `handoff_trace_lint`**: new built-in rule `task_orphan` (warning). In a project that has at least one layer document, a task with no requirement link is reported, whatever its status. Not reported: a `skipped` task, a task labelled `no-trace`, and a parent task whose leaf tasks are all linked, `no-trace` or `skipped`. Each finding carries `task_id`, `title` and a `suggested_action` (link it with `requirement_ids`, or add the `no-trace` label). Run it alone with `rules: ["task_orphan"]`, re-level it or switch it off with `[trace.lint.rules] task_orphan`.
- **Orphan guard**: new `[trace] orphan_guard` setting (`off` / `warn` / `block`, default `warn`). When `handoff_update_task` or `handoff_bulk_update_tasks` moves a task with no requirement link into `review` or `done` (or `handoff_update_task` creates one directly in that status), `warn` applies the change and adds a `Warning [ORPHAN_TASK]: ...` line that says how to link the task, `block` rejects the call unless `force: true` is passed, and `off` does nothing. A task labelled `no-trace`, a task that gets its `requirement_ids` in the same call, and a parent task whose leaf tasks are all linked, `no-trace` or `skipped` are never affected. `handoff_get_config` / `handoff_update_config` read and write the key; any other value is rejected. **Note for existing projects**: in a project that has at least one layer document, moving an unlinked task to `review` or `done` now answers with one extra warning line. Set `trace.orphan_guard` to `off` to keep the previous response. A project with no layer document is not affected.
- **Orphan tasks in reports**: the `daily`, `weekly`, `monthly`, `quarterly` and `yearly` reports of `handoff_report` end with a new `Orphan Tasks` section that gives the number of tasks with no requirement link and lists each one (id, title, status). It lists the tasks the `task_orphan` lint rule reports, as they are when the report is generated. When there is no such task, and in a project with no layer document, the section is left out and the report is unchanged. The other report types are unchanged. A project template that replaces one of these reports gets the section by including the new built-in partial `{{> orphan_tasks}}`; `data: {"orphan_tasks": null}` leaves it out of one report.
- **Requirement links in `/session-loop`** (task-loop plugin): the session closer no longer marks a task `done` while it has no requirement link. It applies the links the developer reports name, then closes a task that is still unlinked as `review`, with a `Requirement link missing: ...` entry in the task's notes; the session result names the task in `warnings` (`requirement_link_missing: task <id> ...`) and does not count it as a failed close-out. A task labelled `no-trace` is closed as before, and so is every task of a project with no layer document. Every developer report (session-developer and elite-developer) now has a `### Requirements addressed` section: the requirement ids the work addressed, or the single line `- None — <reason>` (for example `new requirement needed`, or `no-trace`).
- `handoff_get_task`: new optional `include_orphan: true` (CLI `task get --include-orphan true`) adds `orphan: true|false` to the response, telling whether the task has no requirement link by the rule of the `task_orphan` lint rule. Without the argument the response is unchanged.
- **Requirement-link guidance on task creation**: in a project that has at least one layer document, `handoff_update_task` answers the creation of a task without `requirement_ids` with two information lines, `Info [REQUIREMENT_LINK_MISSING]` (link the task to an existing requirement, or add the missing one) and `Info [TRACE_PROPOSE]` (`handoff_trace_propose(task_id)` lists candidates). The task is created all the same. The lines are not added when an existing task is updated, or when the new task carries `requirement_ids` or the label `no-trace`. `handoff_import_context` names the imported tasks without a requirement link in one such line. A project with no layer document is not affected.

### Changed

- `handoff-mcp setup` rejects arguments it does not know instead of ignoring them (a misspelled flag used to run the full install).
- `handoff-mcp setup --check` now also prints the readiness check and exits with code 1 when the project is not ready (it used to exit 0 whatever it found). The hook status lines are unchanged.
- A task milestone that `config.toml` does not define is no longer accepted silently. When `schedule.milestone` names a milestone with no `[milestones.<name>]` definition, `handoff_update_task`, `handoff_bulk_update_tasks`, `handoff_import_context` and `handoff_trace_tasks` (`default_milestone`) still save it, and the response carries `Warning [UNKNOWN_MILESTONE]: Milestone '<name>' does not match any milestone defined in config.toml. ...` (once per name for an import or a generated batch). A call that passes a defined milestone, or none, answers exactly as before, and an update that does not pass `schedule.milestone` says nothing about the milestone the task already has. Define the milestone with `handoff_add_milestone` to stop the warning.
- `handoff_update_task`: a new task whose `id` contains a dot (`t5.3`, `t-book.16`) is created under the task its id names (`t5`, `t-book`), with or without `parent_id`. It used to be created at the top level when `parent_id` was omitted. The call is now rejected, and nothing is created, when that parent does not exist or when `parent_id` names a different task. A new id without a dot is placed as before, and existing tasks are updated as before, wherever they are.
- `handoff_update_task`: a new task `id` that contains a path separator (`/` or `\`) or an empty dot-separated part (`t1.`, `.1`, `t1..2`) is rejected.

### Fixed

- `handoff_update_config`: updating one key of a section that had been written as a whole object (for example `updates: {"calendar": {...}}` followed by `updates: {"calendar.work_hours_per_day": 7}`) no longer drops the section's other keys.
- Two tasks could end up with the same id. `handoff_update_task` with `task.id: "t-book.16"` and no `parent_id` created a top-level task, and the next task created with `parent_id: "t-book"` was numbered `t-book.16` as well. Automatic numbering (`handoff_update_task`, `handoff_trace_tasks`, `handoff_import_context`) now skips every id in use anywhere in the task tree, in any status: a task moved to another parent with `move_to` keeps its number reserved, and so does a task an earlier version left outside its parent. A project that already holds a misplaced or duplicated id still loads and lists as before; `move_to` puts a misplaced task under its parent.
- `handoff_update_task` no longer writes a task outside the project, or where it cannot be found again, when the new `id` contains a path separator.

## [0.47.4] — 2026-11-12

### Added

- The task-loop session closer now logs each task's actual time with `handoff_log_time`, taking the hours from a new `### Actual time` line in the developer report. A report without a time logs nothing (this is not a failure); a failed log call is reported in the closer's `ops_failed`.

### Fixed

- The task-loop session closer no longer returns an empty `status_set` when it has no handoff tool access. It now returns an explicit `unchanged`, and the workflow reports such a task as `closer_failed` so it is closed by hand.
- The task-loop workflow no longer trusts the session closer's self-report. After the Close stage a read-only verifier agent reads every claimed task back from disk, and the workflow compares the status and the checked done_criteria with the closer's claims. A closer that claims a status or a checked criterion that is not on disk (or whose claim cannot be read back) is reported as `closer_failed`, with a warning naming what differs. The verifier is a new agent, so restart Claude Code after upgrading the plugin; until then the workflow reports `closer_failed` for every closed task because the verifier cannot be found.

## [0.47.3] — 2026-11-12

### Behavior changes

This patch release changes several defaults. Each item below says what changed,
how to get the old behavior back (or that there is no switch), and what to
watch for when an older binary is used against the same `.handoff/`. The
detailed entries under Changed, Added and Fixed further down describe the same
changes in full.

**Running an older binary against the same `.handoff/`** (a second clone, a Mac
host and a container sharing one directory, or the VS Code extension next to an
updated server): every instance should be updated together. Until then, a binary
from v0.47.2 or earlier:
- keeps pruning sessions automatically: it reads `settings.history_limit`, which
  this release ignores, and it treats a missing `history_limit` as 20, so sessions
  kept by v0.47.3 can still be deleted. Keep a large `history_limit` in
  `config.toml` (accepting the `DEPRECATED_HISTORY_LIMIT` warning) until every
  instance and clone is upgraded, and do not remove the key before then;
- rewrites session files without `continues` / `lineage_v` (it does not keep
  unknown fields), so the affected sessions fall back to one chronological
  lineage and `previous_session` selection degrades to the old behavior;
- writes `hit_count` / `last_referenced_at` back into memory files whenever it
  injects a memory;
- knows nothing about session owners, `adopt` or `force_other_owner`. The VS Code
  extension's `forkSession` also creates sessions with no owner; an ownerless
  session can be operated on by anyone, as before;
- exits 0 from `trace update` even when an op failed.

The `.handoff/version` marker is written only by `handoff_init`, and
`handoff_load_context` warns when it differs from the running binary. That is a
notice, not a guard: it does not stop or reconcile a mixed-version setup.

- **`load_context` returns a compact `task_tree` by default.** Only the tasks that
  belong to the session are listed (see `scope_reason`); the rest is counted in
  `task_tree_meta`. Restore: pass `task_tree: "full"` to get the complete tree
  exactly as before; `settings.compact_task_limit` (default 40) raises or lowers
  the compact cap; `task_scope` adds tasks to the compact tree. Older binaries
  always return the full tree.
- **`session_guidance.suggested_fields.related_task_ids` is narrowed.** It holds
  the tasks in flight, the previous session's unfinished tasks and your claimed
  tasks (at most 20, `related_task_ids_truncated: true` when more exist) instead
  of every todo. Restore: there is no switch; list the tasks with
  `handoff_list_tasks` and pass the IDs you want in `related_task_ids` when saving.
- **`agent_id` is stable for the life of the MCP process.** It is taken from
  `CLAUDE_CODE_SESSION_ID`, then `CLAUDE_SESSION_ID`, and otherwise generated once
  per process (`agent.registered` is no longer logged repeatedly for the same
  ID). `/clear`, sub-agents and child processes that inherit the environment
  share one `agent_id`, so they are not protected from each other; separate
  windows are separate agents. Restore: there is no switch. To give a process a
  fresh identity, start it without those two variables set. An older binary
  generates a new `agent_id` per process start and ignores the variables.
- **Other agents' sessions are protected, and fork/merge ownership changes.**
  Implicit targets (a closed save, `keep_active`, `update_session`,
  `import_context`, `auto_schedule`, `load_context`) only act on your own active
  session, whatever `multi_session` says. Closing or pausing another agent's
  active session by ID is refused with an error and a `session.close_refused`
  event. `fork_session` makes the caller the owner of the fork; `merge_sessions`
  only sets the target's owner when it has none, and `keep_active` never
  overwrites an existing owner (onto another agent's session it appends and
  keeps the owner's summary). Restore: pass `force_other_owner: true` with a
  `reason` to close or pause another agent's active session; take over a paused
  session with `load_context session_id=<id>` and an active one with
  `adopt: true` (candidates are listed as `adoptable_sessions`). Sessions with no
  owner (written by older versions or the VS Code extension) stay operable by
  anyone.
- **`previous_session` is chosen by lineage, not by date.** New sessions record
  `continues`; `load_context` returns the latest session of your lineage
  (`inferred: true` with `evidence`), or `ambiguous: true` with `other_heads` when
  it cannot tell. Restore: pass `continue_from: "<session id>"` to `load_context`
  to choose the previous session yourself; `continues` / `lineage_token` on
  `save_context` override what is recorded. Sessions written by older versions
  count as one chronological lineage.
- **Sessions are no longer deleted automatically.** `settings.history_limit` is
  deprecated and ignored (`load_context` warns `DEPRECATED_HISTORY_LIMIT` while
  it is present; once every instance sharing the `.handoff/` runs v0.47.3 or
  later, remove it with `handoff_update_config`
  `{"settings.history_limit": null}`), and `handoff_init` no longer writes it
  (a binary older than v0.47.3 treats the missing key as 20 and prunes).
  Restore: set `settings.session_prune_limit` to opt in to pruning (lineage heads
  are always kept, so more sessions than the limit can remain). Side effect: the
  session list grows without bound, and `load_context` reads at most the newest
  100 sessions.
- **Memory usage statistics are removed.** `hit_count` and `last_referenced_at`
  are no longer tracked, so reading memories never rewrites a memory file.
  Restore: there is no switch; run a v0.47.2 binary if you need the counters.
  Existing counters can be removed from memory files with
  `handoff-mcp memory strip-usage-stats --apply` (a dry run without `--apply`).
- **`stale` memories are chosen by `updated_at`**, not by last injection, and are
  review candidates only. Restore: there is no switch; `settings.memory_stale_days`
  still sets the age threshold. A v0.47.2 binary keeps ranking by last injection.
- **`memory_cleanup` no longer merges exact duplicates by default.**
  `apply_exact_merges` now defaults to `false`, so the cleanup hook is read-only.
  Restore: pass `apply_exact_merges: true` to `handoff_memory_cleanup`.
- **`memory_injected_gc_days = 0` means "never delete injection records".** It used
  to delete every record on each cleanup. The default stays 14. Restore: there is
  no value that deletes everything; set a small positive number such as `1` for
  the shortest retention window.
- **A `plan` document's layer is only inferred when the document is created.**
  With `[trace] auto_layer = true`, a layer is inferred from `doc_type` only for a
  new document saved without `layer`; appending to or editing an existing
  document (including a `plan`) no longer adds one. Restore: pass `layer`
  explicitly (for example `layer: "<layer id>"`) when you want a layer on an
  existing document.
- **`trace update` exits 1 when an op failed.** A partial success also exits 1;
  resend only the ops not listed in `applied`. Restore: there is no switch; a
  script that must keep going can ignore the exit status and read `failed` and
  `applied` from the printed JSON.

### Changed
- **Machine-local files under `.handoff/` are git-ignored**: `handoff_init`
  now writes a recommended `.handoff/.gitignore`, and on existing projects
  handoff-mcp appends any missing line the first time it writes that kind of
  file (your own lines are kept, nothing is duplicated, and the project's own
  repository and `.gitignore` are never touched). New ignore targets:
  `*.lock` (task, agent, test-run and brainstorm lock files), `/agents/`,
  `/timer/`, `/memory/injected/` and `/docs/injected/`, next to the derived
  files that were already ignored (`/docs/_task_ids_rebuild.json`,
  `/docs/_requirements_summary.json`, `/docs/_trace_report.json`,
  `/runs/_latest.json`, `/trace/baselines/_index.json`). `handoff_init` also
  writes `/exports/` (generated PDFs and their Typst sources) and
  `.mermaid-cache/`. The file is read and compared as bytes, so a `.gitignore`
  in another encoding, with a BOM or with CRLF line endings is appended to
  without being altered, and a symlinked `.gitignore` stays a symlink. Failing
  to update it never fails the operation that triggered it; a warning is
  printed on stderr once per path instead. Files that are already
  tracked stay tracked; stop tracking them once with
  `git -C .handoff rm -r --cached --ignore-unmatch -q -- '*.lock' agents timer memory/injected docs/injected`
  and commit. The README has a new "Managing `.handoff/` in Git" section
  (independent repository recommended, what to track, sharing across clones).
- **`schedule_stale: true` can be switched off**: set
  `settings.schedule_stale_notice = false` (`handoff_update_config`) in
  projects that do not use `handoff_auto_schedule`. Default `true`, unchanged.
- **`DIAG-D001` can be switched off**: set `settings.layer_missing_notice =
  false` to stop `handoff_doc_save` warning that a `spec`/`design` document has
  no `layer`. Default `true`, unchanged.
- The warning for a dependency on a task ID that does not exist yet now adds
  that the dependency may become circular if the ID is later assigned to a
  different task. The dependency is still accepted.
- **Sessions are owned by the agent that created them**: a closed save, a
  `keep_active` update, `update_session`, `import_context`, `fork_session`,
  `merge_sessions` and `load_context` now act on the caller's own sessions
  first and no longer close, pause or take over another agent's active
  session. Closing/pausing another agent's active session by ID is refused with
  an error (a `session.close_refused` event is logged); pass
  `force_other_owner: true` with a `reason` to override. Another agent's
  paused/open session can still be discarded by ID. A `keep_active` save that
  reaches another agent's active session (by `session_id`) appends your
  decisions, checklist items, notes, pointers and blockers and keeps the
  owner's summary and checkout state instead of replacing them. A close, a
  pause, a `keep_active` save, `update_session` and a `load_context` activation
  re-check the session's owner under a lock at write time: a session another
  agent adopted during the call is left
  untouched, the call fails with nothing written, and `session.close_refused`
  is logged. `pause_active` and an import that close a session with no
  recorded owner now warn and log `session.foreign_close`, like a close by ID.
- A worktree session is auto-parented only to the caller's own (or an
  ownerless) active primary session, never to another agent's; the same rule
  decides which primary session's lineage `load_context` reports in a worktree.
- **`multi_session = false` now counts only your own sessions** when deciding
  whether another active session blocks a new one.
- `load_context` lists other agents' active/paused sessions as
  `adoptable_sessions`; take one over with `session_id` (and `adopt: true` for
  an active one). The new `session.adopted`, `session.foreign_close` and
  `session.foreign_write` events record these cases.
- Closing a session by ID no longer stamps your branch/commit/dirty files onto
  it when it belongs to another worktree or agent.
- Research/bug-report sub-agents record progress with `handoff_update_session`
  instead of a closed `handoff_save_context`, which would close the parent's
  session.
- **`load_context` picks the previous session by lineage, not by date**: a new
  session records the sessions it continues (`continues`), and
  `previous_session` is the latest session of *your* lineage. An obvious
  choice is returned with `inferred: true` and its `evidence`. When two
  lineages cannot be told apart, `load_context` returns `ambiguous: true` with
  up to five `other_heads` (no bodies) instead of guessing, and no
  `previous_session` / `next_actions`; call it again with
  `continue_from: "<id>"`. The choice is recorded by your next session-creating
  `save_context` (`continues` / `lineage_token` override it; a guess is flagged
  `continues_uncertain`). Sessions written by older versions count as one
  lineage. New sessions record the full commit hash and a `worktree_key`.
- `session_prune_limit` now keeps every lineage head, so the number of kept
  sessions can exceed the limit (a warning says by how many).
- Mixing in a binary older than this version rewrites session files without
  `continues`; those sessions fall back to one chronological lineage.
- **Task directory slugs are cut to 120 bytes**: the slug part of
  `{task_id}-{slug}` is truncated on a UTF-8 character boundary, so a long
  Japanese title (or a 4-byte character) no longer makes the directory name
  exceed the filesystem's 255-byte limit. When creating the directory still
  fails, the error now reports the directory-name and slug byte lengths. Task
  directories that already exist keep their names; one left over from an earlier
  version whose name is longer than 255 bytes is reported as a warning instead of
  being skipped silently.
- **Session file names normalize symbols**: in the slug part of a session file
  name, non-ASCII symbols, punctuation, spaces and emoji become `-` (letters and
  digits of any script stay), and NFD combining marks (a voiced-sound mark or
  accent written as a separate code point) stay attached to the character they
  follow. Existing session files are not renamed.
- **`fork_session` and `import_context` now log `session.created`**, like
  `save_context` does, so `handoff_events` shows every new session. For a fork
  the event detail records the source session and its owner, worktree and scope.
- **The CLI no longer registers an agent on `session load`**: `handoff-mcp
  session load` used to write an agent record under `.handoff/agents/` on every
  call; its output now carries no `agent_id`. A CLI call has no identity of its
  own, so pass `--session-id` when you must name a session. New sessions store
  the full commit hash.
- **`handoff_doc_list` can fetch one document and trim its output**: new
  `doc_id` / `slug` (exact match), `limit` and `fields` (metadata keys to keep;
  an unknown name is an error that lists the allowed ones). A `doc_id` that no
  document has but that is some document's slug is matched as the slug, with a
  warning; a `doc_id` that matches nothing returns a hint in `warnings`. Without
  them the output is unchanged.
- **`handoff_list_tasks` can fetch specific tasks and trim its output**: new
  `ids` (the listed tasks plus their ancestors), `include_descendants` (with
  `ids`, a listed task keeps its whole subtree, still narrowed by the other
  filters), `limit` and `fields`. `limit` counts nodes depth-first, a parent and
  each of its descendants one each, so nested output is bounded too (with
  `include_children` it applies per project); when it cut nodes the response
  carries `task_tree_meta` (`truncated`, `limit`, `returned`, `matched`). With
  `fields`, `children` is always kept while `ids` or any other filter is
  active, so a matching subtask stays visible below its ancestor. Without them
  the output is unchanged. The `/session-loop` procedure now fetches the tasks you name by
  `ids` with `include_descendants` instead of listing every todo task, so a
  named parent task selects its unfinished subtasks.
- **`handoff_load_context` returns a compact `task_tree` by default**: instead
  of every task (a project with 300 todos produced a 65 KB task tree), it lists
  the tasks that belong to the session, each with a `scope_reason`: tasks that
  are `in_progress`/`blocked`/`review` (`active`) or named by the new
  `task_scope` argument (`scope`), the previous session's unfinished
  `related_task_ids` (`previous_session`) and their siblings (`sibling`), tasks
  whose dependencies are all done (`unblocked`), tasks named by the branch or
  the latest commit subjects (`branch`), the current milestone's todos
  (`milestone`) and the highest-priority todos without a milestone
  (`priority`). Everything else is counted in the new `task_tree_meta`
  (`omitted_total`, `omitted_by_status`, `omitted_without_milestone` (open
  tasks only), `truncated`, `hint`).
  `task_summary` still counts every task. Fetch the rest with
  `handoff_list_tasks`, or pass `task_tree: "full"` to get the complete tree
  exactly as before. The new setting `settings.compact_task_limit` (default 40)
  caps the tasks other than the active ones.
- **`session_guidance.suggested_fields.related_task_ids` is no longer every
  todo**: it holds the tasks in flight, the previous session's unfinished tasks
  and your claimed tasks (at most 20, with `related_task_ids_truncated: true`
  when more were found).
- `task_summary.by_status` keys are now in ascending order on every call
  (the order used to change from run to run).
- **`trace update` exits 1 when an op failed**: the CLI used to print the
  `failed` object and exit 0. A partial success (some ops already written)
  also exits 1; resend only the ops not listed in `applied`.
- **Reading memories never changes a memory file**: `memory_query` used to
  rewrite `memory/m-*.json` on every injection to bump `hit_count` and
  `last_referenced_at` (one memory reached `hit_count=87`), which put noise in
  every Git diff of `.handoff/`. Both fields are gone: usage is no longer
  tracked, and a query only writes the git-ignored per-session sidecar. Files
  that still carry the fields load fine and drop them the next time they are
  saved. Reads of `memory_query`, `memory_cleanup` and `doc_query` leave every
  tracked file byte-identical. Known exceptions: `load_context` (registers the
  agent, moves an `open` session to `active`) and `list_tasks` / `dashboard`
  (reclaim an expired task lease and log `task.expired`). On a project whose
  `.handoff/.gitignore` predates this release, the first query that records an
  injection also appends the missing ignore line to `.handoff/.gitignore`,
  once.
- **`memory_cleanup` is read-only by default**: `apply_exact_merges` now
  defaults to `false`, so the `SessionStart` cleanup hook deletes and rewrites
  no memory. Pass `apply_exact_merges: true` to merge exact duplicates; each
  merge is logged as a `memory.merged` event.
- **`stale` memories are review candidates, not deletion candidates**: they are
  listed by `updated_at` older than `memory_stale_days` (previously by last
  injection), carry `created_at` / `updated_at` instead of usage counters, and
  nothing in the tool text or the `handoff-memory` skill suggests deleting them.
- **`memory_injected_gc_days = 0` now means "never delete injection records"**
  (it used to delete every sidecar on each cleanup, defeating re-injection
  suppression). The default stays 14.
- Saving or closing a session never deletes memories (covered by a regression
  test).

### Added
- **`handoff_bulk_update_tasks` accepts `id` as an alias of `task_id`** in an
  `updates[]` element. Giving both with different values is an error
  (`conflicting task ids`) instead of silently preferring one, and the
  `missing task_id` error now shows the expected element shape.
- **`handoff-mcp memory strip-usage-stats`** (MCP tool
  `handoff_memory_strip_usage_stats`): opt-in migration that removes the
  obsolete `hit_count` / `last_referenced_at` keys from existing memory files.
  It is a dry run unless `--apply` is given, reports counts only
  (`scanned`, `with_usage_stats`, `stripped`, `skipped_unparseable`), changes
  nothing but those two keys (`updated_at` is kept, so the review list is not
  reset), and skips unparseable files. Never run automatically, because it
  rewrites every affected file. Mixing in a binary from v0.47.2 or earlier
  writes the counters back.

### Fixed
- **Dependency security fix**: `pulldown-cmark` 0.13.5 → 0.13.6
  (RUSTSEC-2026-0433, quadratic parsing of nested image wikilinks); the
  weekly `cargo audit` check was failing on it.
- **Session writes re-check the owner under a lock**: closing, pausing,
  updating or activating a session re-reads it under the sessions lock and
  re-checks its owner. A session that another agent adopted during the call is
  no longer closed by the old owner; the call fails with no side effects and
  logs `session.close_refused`. `update_session` applies its change to the
  freshly read session, so concurrent appends are no longer lost.
- **A save onto another agent's active session no longer erases it**: a
  `keep_active` or `session_id` save onto another agent's active session now
  appends your decisions, checklist, notes, pointers and blockers and keeps the
  owner's summary and checkout state (it used to replace them).
- A worktree session is auto-parented only to the caller's own (or an
  ownerless) primary session, never another agent's.
- Closed session files that cannot be read (for example git conflict markers)
  are skipped with a warning instead of failing `save_context` or the
  `load_context` lineage lookup.
- `pause_active` and `import_context` warn and log `session.foreign_close`
  when they act on a session with no recorded owner.
- `handoff_list_tasks`: filters combined with `fields` no longer drop matching
  subtasks, and `limit` now counts nodes depth-first including nested children
  (`task_tree_meta` is added when the output was truncated).
  `handoff_doc_list` accepts a slug in `doc_id` (with a warning) and returns a
  hint for an unknown `doc_id`.
- `.handoff/.gitignore` maintenance never fails a write: a non-UTF-8 file, a
  BOM or a symlink is handled, and a failure only produces a warning. The
  recommended `.gitignore` also lists `/exports/` and `.mermaid-cache/`.
- **Workflow sub-agents can reach handoff**: `session-closer`,
  `session-spec-writer` and `session-spec-reconciler` list the handoff MCP
  tools (`mcp__handoff__*` and `mcp__plugin_handoff-mcp_handoff__*`) in their
  `tools:` allow-list, carry a CLI fallback table (JSON argument form) and a
  "report failures, never skip silently" section. The workflow's closer result
  gains per-task `ops_failed` / `unexecuted_ops`; a non-empty one adds a
  `closer_failed:` warning and the task id to the new `closer_failed_tasks`.
- `task update --requirement-ids` / `--requirement-roles` were silently
  dropped; they now reach the task. Because `requirement_ids` replaces the
  task's whole link set, an empty value (`--requirement-ids ""`, a stray comma)
  is rejected with an error instead of removing every link; pass `'[]'` to clear
  them on purpose. `doc update-section --seq N` no longer
  fails with "'seq' is required".
- A closed session file that cannot be read or parsed (for example one left
  with Git conflict markers) no longer makes `save_context` or `load_context`
  fail: it is skipped for lineage and named in a warning.
- `update_session` applies its change to the session as it is on disk under
  the sessions lock, so two concurrent appends no longer lose one of them.

## [0.47.2] — 2026-11-01

### Added
- **Requirement-loop Phase 5 scaffold fallback**: Phase 5 (Roadmap) now
  includes an explicit scaffold step when the registrar did not run,
  scaffolding both acceptance and system_test layers under standard/full
  profiles. Also adds an explicit executes-tasks pass for scaffolded
  verification items.

### Fixed
- **`upsert_item` ext attr carry-over**: milestone, mock, golden, viewport,
  and capture_method attributes are now preserved across edits and can be set
  via an attrs overlay.
- **`trace_suspect` dry_run guard**: `action=clear` now rejects `dry_run=true`
  with guidance to use `action=list` instead.
- **`TestConfig` round-trip**: Config struct gains `test: TestConfig` with
  environments BTreeMap, preventing `[test.environments]` loss on config
  round-trip.
- **`default_needs` deeper-left pair**: `natural_default_needs()` now includes
  the deeper-left layer's right-side pair, eliminating ~131 unwanted
  `unwanted_coverage` info findings where scaffold-generated system_test items
  were not counted as valid coverage.
- **Bullet-prefixed AC triggers**: parser now strips bullet markers before
  keyword matching and accepts `acceptance_criteria` (underscore variant),
  enabling scaffold to pick up AC blocks in old-format requirement docs.

## [0.47.1] — 2026-10-30

### Added
- **ISO 29119-3 test specification template**: `trace_scaffold` now generates
  test items with 12 attributes (objective, preconditions, steps,
  expected_result, postconditions, method, environment, priority) following
  IEEE 829 / ISO/IEC/IEEE 29119-3 best practices.
- **`SummaryRequirementItem` method/environment fields**: `method` and
  `environment` are now included in `_requirements_summary.json`, enabling
  VSCode extension display.
- **`test-spec-worker` agent**: supplements scaffold-generated test items with
  preconditions, steps, and environment from project context. Runs as part of
  the requirement-loop Register stage.
- **Registrar multi-layer scaffold**: `requirement-registrar` now scaffolds
  both acceptance and system_test layers (standard profile), and generates
  `executes` tasks for test items via a second `trace_tasks` call.
- **Requirement-loop Register stage extension**: checker `test_spec` type
  validates ISO 29119 attribute completeness; registrar 2b narrowing limits
  `trace_tasks` to newly scaffolded items only.

### Fixed
- **Per-layer scaffold idempotency**: `trace_scaffold` idempotency key changed
  from `from` alone to `(from, layer)`, allowing the same acceptance criterion
  to be scaffolded into both acceptance and system_test documents without the
  second scaffold being incorrectly skipped.

## [0.47.0] — 2026-10-29

### Added
- **PDF font cache** (`FontStore` singleton): fonts are loaded once via
  `OnceLock` and reused across PDF exports, eliminating repeated file I/O.
  Benchmark: 38 KB doc 115 s → 0.35 s, 8 KB doc 17 s → 0.13 s.
- **Mermaid diagram captions**: titles are extracted from Mermaid code blocks
  (frontmatter → diagram keyword → fallback) and rendered as figure captions
  in PDF output.
- **Schedule config parity**: `default_estimate_hours`, `max_utilization`,
  `max_parallel_tasks`, per-assignee/calendar work-hour overrides, and
  `schedule_mode` validation are now wired into `handoff_auto_schedule`.

### Fixed
- Updated `pulldown-cmark` 0.13.4 → 0.13.5 (RUSTSEC-2026-0414).

## [0.46.1] — 2026-10-28

### Fixed
- MSRV bumped to 1.86 (quick-xml 0.42.0 requires it).
- Two inode-based tests gated with `#[cfg(unix)]` to fix Windows CI.
- Single-element `for` loop replaced with direct check to fix new clippy
  `single_element_loop` lint.

## [0.46.0] — 2026-10-28

### Added
- **Typst library bundling**: Typst compiler is now available as a built-in
  library via `typst-as-lib`, controlled by the `bundled-typst` cargo feature
  flag. Release binaries include it — users no longer need to install Typst
  separately for PDF export.
- **Typst version management**: pre-push hook checks that all typst ecosystem
  crates are version-aligned. Template compatibility integration tests verify
  that built-in templates compile correctly after typst updates.
- **Feature flag build workflow**: `bundled-typst` is default-disabled for fast
  development builds. PDF-related work uses `--features bundled-typst`
  explicitly. Release builds always include the feature.
- **Intra-day task packing** (`handoff_auto_schedule`): small tasks now share a
  work day until its capacity is exhausted, instead of each task consuming a
  full calendar day. A project with 100 × 0.5h tasks now schedules to ~7 work
  days instead of 100.
- **Shared Calendar module** (`src/scheduling/calendar.rs`): Calendar struct,
  `advance_by_hours`, and calendar parsers are now shared between
  `auto_schedule` and `capacity` handlers, eliminating the previous
  duplication and type mismatch (`HashMap` vs `Vec` for `day_hours`).

### Changed
- `HANDOFF_TYPST_BIN` environment variable is now deprecated when the
  `bundled-typst` feature is enabled. A warning is logged if it is set.
- REQ-PDF-009 AC4 revised: Typst is bundled as a library; only Mermaid CLI
  and Chrome remain as external optional dependencies.
- `advance_by_hours` now accepts an `initial_capacity` parameter and returns
  `(NaiveDate, f64)` — the end date and remaining capacity on that day.
- `sort_by_deps` in `auto_schedule` uses Kahn's topological sort, guaranteeing
  dependencies are scheduled before their dependents.
- `ai_estimate_multiplier` documentation clarified: it is used only in
  metrics/capacity reports, never by `auto_schedule`.
- `handoff_get_capacity` now defaults to weekends closed (matching
  `auto_schedule`) when `config.toml` has no `closed_weekdays`.

### Fixed
- Heading section-number prefix stripping to prevent doubling with Typst
  auto-numbering (carried over from v0.45.0 branch merge).

## [0.45.0] — 2026-10-28

### Added
- **PDF export pipeline**: `handoff_doc_export` with Typst CLI + Mermaid SVG
  rendering. Supports single-document, multi-document, bundle, scope-based,
  task-linked, and document-tree exports. Three built-in templates
  (`default`, `spec`, `report`) with cover page, table of contents, and
  Japanese font support.
- **Requirement meta enrichment** (`enrich` option): headings that start with a
  stable id (e.g. `REQ-PDF-001`) get a visual meta block with priority/dev_stage
  badges, coverage bars, refines/verifies links, implementing tasks, and
  acceptance criteria checkmarks.
- **Bundle PDF** (`bundle` option): merge multiple documents into one PDF with a
  unified cover, table of contents, and per-document page breaks. Supports
  `page_break_style` (break/section/none) and custom running headers.
- **Document tree PDF** (`doc_tree` option): export a root document and all its
  descendants as one hierarchical PDF with heading levels reflecting the
  parent-child depth.
- **Task-linked PDF** (`task_id` option): export all documents linked to a task
  as one merged PDF.
- **Scope-based PDF** (`scope` option): select documents by layer, doc_type,
  milestone, tags, or task_id and export them individually or as a bundle.
- **Report composer** (`sections` parameter): ordered list of entries that picks
  and orders report content (metrics, charts, trace_diagram, ai_*, task_list,
  section by heading, custom). Entries that match nothing are listed in
  `section_warnings`.
- **Custom report templates**: `report_template` parameter renders with
  `.handoff/templates/<name>.md.hbs`; `action: "templates"` lists available
  templates.
- **Daily, quarterly, and yearly reports**: new `report_type` values for
  `handoff_report generate`.
- **Report scheduling skill** (`handoff-report-schedule`): how to set up
  recurring report generation with `/schedule` (cloud agents only), cron
  expressions, recommended parameters, and past-report PDF re-rendering.
- **Spec-loop workflow** (`/spec-loop`): structured specification phase between
  brainstorm and requirements — imports brainstorm report, generates Mermaid
  architecture diagrams, HTML GUI mockups with state diagrams, use cases with
  sequence diagrams, and a PDF requirements specification.
- **Spec-loop agents**: `spec-architect` (Phase 1), `spec-gui-designer`
  (Phase 2), `spec-usecase-analyst` (Phase 3) with dedicated prompts and
  tool access.
- **Spec-loop E2E test**: full 4-phase integration test with brainstorm report
  fixture.

### Fixed
- PDF heading section numbers no longer double up: numeric dot-prefixes in the
  original Markdown headings (e.g. `### 3.3.1 Title`) are stripped before Typst
  auto-numbering, so the output shows `1.1.1 Title` instead of `1.1.13.1 Title`.
  Stable ids (`REQ-PDF-001`) and bare years (`2024`) are preserved.
- `mmdc` (Mermaid CLI) timeout now works correctly with grandchild processes.
- Mermaid and dependency PATH resolution unified across modules.
- `.handoff/exports/` directory added to `.gitignore` template to avoid
  accidentally committing generated PDFs.

## [0.44.3] — 2026-10-27

### Fixed
- Workflow args validation errors now include which skill/command to load and
  what each required field means, so the caller can recover without re-reading
  the full skill documentation. Applies to all four execute workflows
  (brainstorm, research, session, requirement).

## [0.44.0] — 2026-10-26

### Added
- **Milestone lifecycle management**: `handoff_add_milestone`, `handoff_update_milestone`,
  `handoff_remove_milestone`, and `handoff_list_milestones` MCP tools with full
  `version`, `status` (planning/active/frozen/released/cancelled), `order`, and
  `depends_on` support. Forward-only status transitions enforced, with `force`
  override. Frozen milestones produce an advisory warning on task assignment.
- **Milestone deadline enforcement in `auto_schedule`**: `milestone_summary` in
  every auto-schedule response (task count, estimate hours, latest due, overdue
  flag per milestone). Tasks scheduled past their milestone's date trigger a
  warning.
- **Milestone dependency constraints**: `depends_on` between milestones creates
  soft scheduling constraints. Circular dependencies are detected via Kahn's
  algorithm and rejected with an explicit cycle path.
- **Dashboard milestones section**: `handoff_dashboard` now returns a `milestones`
  array per project (name, version, status, due, tasks done/total, requirement
  coverage total/covered/percent).
- **Milestone report** (`report_type=milestone`): schedule status, task table
  with delay/variance, effort summary, bug counts, requirement coverage,
  GUI verification (VRT) summary, and schedule risk analysis.
- **Brainstorm `project_type`**: `handoff_brainstorm_start` accepts `project_type`
  (e.g. `gui-app`); a `gui-*` value adds recommended GUI topics
  (ui-ux-vision, wireframe-review, visual-identity, gui-verification-strategy)
  to the coverage tracker.
- **Brainstorm `target_milestones`**: scopes a brainstorm to milestones;
  `handoff_brainstorm_finalize` renders a `§5.5 マイルストーン別スコープ` table
  from `milestone_scope`.
- **Brainstorm attachments**: `handoff_brainstorm_turn` accepts `attachments`
  (wireframe/mockup/screenshot with optional screen name). Finalize maps them
  to `§8.1 画面一覧` wireframe column or `§8.4 未分類の添付ファイル`.
- **Brainstorm GUI report sections**: `handoff_brainstorm_finalize` for `gui-*`
  projects generates `§8 GUI 設計概要` (§8.1 screen table, §8.2 screen flow,
  §8.3 UX policy, §8.4 uncategorized attachments) and renumbers priorities
  and hand-off sections to §9/§10.
- **Mock/golden/viewport parser**: `doc_save` on layer documents parses
  `- mock:`, `- golden:`, `- viewport:`, and `- capture_method:` attribute lines
  from SubItem bodies. `doc_req_list` returns these as optional fields, with
  `capture_method` falling back to `config.toml [gui] default_capture_method`.
- **VRT task generation in `trace_tasks`**: items with a `- mock:` attribute
  automatically generate a `[VRT]` task (labels: vrt, gui-verification) with
  three fixed done_criteria (golden capture, VRT PASS, AI visual PASS).
  Idempotent on full title.
- **`trace_tasks` `default_milestone`**: sets `schedule.milestone` on generated
  tasks whose items have no effective milestone of their own.
- **`config.toml [gui]`**: `GuiConfig` with `default_capture_method` for
  project-wide VRT capture defaults.
- **`VrtEvidence` schema**: structured evidence type for GUI verification
  trace records (golden path, actual path, diff path, confidence, viewport).
- **SubItem/document `milestone` attribute**: document-level milestone (fallback
  for items without their own `- milestone:` line) and per-item milestone,
  with `milestone_filter` in `doc_req_list`.

### Fixed
- **CLI `depends_on` single-value parsing**: a single `depends_on` value without
  brackets is now correctly parsed as a one-element array.
- **Frozen warning propagation**: `config.toml` frozen milestone warnings now
  propagate correctly through the config reload path.

## [0.43.0] — 2026-10-24

### Added
- **Brainstorm loop** (`/brainstorm-loop`): coordinator command for structured
  brainstorming. Proposal-style dialogue with a hidden coverage tracker,
  a research phase, a convergence dialogue, and a finalized report that
  `/requirement-loop` picks up. Includes a delegate mode where the AI continues
  the brainstorm and launches research on its own.
- **`brainstorm-execute` workflow and skill**: parallel technical investigation,
  two-tier regulatory research (director, parallel investigators, integration)
  and an adversarial review of both. A failed or malformed agent result is
  reported as a gap, never read as a pass.
- **`brainstorm_finalize` §5.4 subsection**: confirmed technical decisions are
  classified by Japanese keyword heuristics into §5.4 (design decisions) or §7
  (risks/constraints). English text defaults to §7 conservatively.
- **`resolved_questions`** in brainstorm state: questions answered during the
  dialogue are tracked and filtered from the undecided section on finalize.
- **`AcRef.text`**: acceptance criteria body text is now stored in `SubItem.acceptance`
  during layer sync, enabling downstream tools to read AC content without
  re-parsing the document body.
- **`trace_tasks` done_criteria auto-generation**: tasks generated by `trace_tasks`
  now carry `done_criteria` derived from acceptance criteria text, with a
  title-based fallback when no AC exists.
- **`trace_tasks` AC backfill warning**: warns when an item has acceptance entries
  but `AcRef.text` is `None` (old binary sync), guiding the caller to re-save.
- **CLI `doc` subcommand**: `handoff-mcp doc save|get|list|query` for agent CLI
  fallback in MCP-less workflow environments.

### Fixed
- **`trace_tasks` duplicate task prevention**: title-based duplicate detection
  (first whitespace token = stable_id) catches tasks created without requirement
  links. Events are logged to `events.jsonl`.
- **`handoff_bulk_update_tasks` silent field drop**: unsupported fields
  (`dependencies`, `done_criteria`, etc.) are now rejected with an error message
  instead of being silently ignored with `applied: 1`.
- **Requirement-loop Phase 5**: registrar-completed scopes are no longer
  re-applied by the coordinator; `trace_tasks` runs in preview-only mode.

### Changed
- **Requirement-loop prompt quality**: `requirement-worker` now mandates
  `doc_type: spec` and `kind: group` on intermediate tree nodes. Phase 5
  sets scope-specific `estimate_hours`, milestone, and cross-scope dependencies.
  Roadmap task counts are auto-computed from `handoff_list_tasks`.
- **Workflow agent tools**: individual tool enumeration + ToolSearch replaces
  `All tools` (which the workflow engine stripped to 2 tools).

## [0.42.0] — 2026-10-20

### Added
- **Requirement-loop workflow** (`/requirement-loop`): multi-agent requirements
  authoring with parallel scope decomposition, adversarial cross-checking, and
  Opus-gated review. Includes 4 agent definitions (requirement-worker, checker,
  reviewer, registrar), a coordinator skill, and a workflow script.
- **Session-loop consumes requirement-loop artifacts** (Phase E): `session-loop.md`
  gains Step 2e (roadmap consultation from plan documents), parent task completion
  check, and Step 7 `auto_schedule` re-run when `schedule_stale`.
  `session-closer.md` gains Step 5 `plan_updates`.
- **GUI VRT skill** (`gui-vrt`): 4-mode visual regression testing pipeline
  (capture-golden, verify, compare, ai-compare) with Playwright MCP + pixelmatch.
  Includes setup guide and `gui-visual-verifier` agent definition.
- **`plan_update_needed`** in `handoff_update_task`: when a task moves to `done`
  and is linked to items of a `plan` document, the response lists those items
  with a suggested `dev_stage` of `implemented`.
- **`handoff_auto_schedule` uses plan order**: tasks with no explicit `order` or
  dependencies inherit the smallest `order` of their linked plan items.
- **`handoff_trace_lint(action="nfr_check")`**: ISO/IEC 25010 NFR checklist
  covering eight quality characteristics, with prompt templates and persistent
  `nfr_coverage` recording.
- **`[trace.requirement_gate]`** in `config.toml` for requirement workflow
  quality gates (`fail_on`, `required_checks`, `skip_checks`).
- **Direct `actual_hours` edits are time-logged**: `schedule.actual_hours` changes
  via `handoff_update_task` / `handoff_bulk_update_tasks` now append to
  `time_log.jsonl` with `source: "direct_update"`.
- **`wait-npm-live.sh`**: shared script for release CI that polls the npm registry
  API with a 15-minute timeout, replacing the previous 3.5-minute retry window.

### Changed
- **`doc_query` semantic embedding**: embeds prose-only text (headings and titles
  stripped from embeddings) to improve signal-to-noise ratio for cross-lingual
  matches. `DOC_SEMANTIC_MIN_SCORE` recalibrated from 0.848 to 0.885.
- **`update_config` is all-or-nothing**: validates all typed + raw keys before
  writing; rejects the entire batch on any invalid key (no partial application).
  New internal `render_config()` separates serialization from file write.
- **`trace_scaffold` / `trace_tasks`**: use `read_trace_config_lenient` +
  `push_config_warning` instead of `read_config().unwrap_or_default()`.
- **`config_load_warning`**: collapsed to single line to prevent multi-line
  warnings from being shattered by downstream line-splitting.
- **`release.yml`**: `verify-platform-packages-live` and `publish-wrapper` now
  use `wait-npm-live.sh` with 15-minute timeout via registry API direct check.

### Fixed
- `update_config`: `validate_trace_scalar_keys` now runs before `write_config`,
  preventing partial application of mixed typed+raw batches.
- `doc_save`: `read_doc_body` `Ok(None)` now returns a proper error instead of
  silently proceeding with empty content.
- CLI `--reason`: values starting with `--` no longer produce misleading errors;
  `--reason=<text>` form is now accepted.
- `completeness_set` sort order is now deterministic; empty-set edge case handled.
- `requirement-execute`: `skip_register` and `stop_after` arguments are now
  forwarded correctly.
- `trace_update`: unknown op-key produces a pinned test error.

## [0.41.1] — 2026-10-18

### Added
- **`handoff-requirements` skill**: how to write V-model items — choosing the
  layer, ID rules, the attribute block (every attribute, including `needs` and
  `assignee`), acceptance criteria, waivers, the propose → save → lint
  workflow, reading save responses, and common mistakes. Ships per-layer
  templates and a requirement-tree guide (`parent` / `kind` / `condition` /
  `order`, decision and select branches, parallel authoring).
- **`handoff-trace` skill rewritten as an entry point**: overview, first-time
  setup (a fresh project has no `[trace]` section; how to pick a profile and
  enable it with `handoff_update_config`), how a project moves through the V,
  and a tool map. Detail moved to reference files: every trace tool's
  parameters and outputs (including `handoff_trace_test_run`,
  `handoff_trace_baseline`, `handoff_trace_delta` and `handoff_report`, which
  were previously undocumented), every `[trace]` config key, every lint rule
  with its fix, verification and approval workflows (campaigns, layer status,
  done guard, bug flow, reports), change tracking, migration, and a runnable
  end-to-end walkthrough.
- **`handoff-docs` skill** split into an entry point plus tool and
  verification-matrix references; explains when to use a plain document, the
  section matrix, or a V-model layer document.
- **`handoff` skill**: multi-agent tools (`handoff_claim_task`,
  `handoff_release_task`, `handoff_reclaim_task`, `handoff_list_agents`,
  `handoff_overview`, `handoff_events`), `handoff_dashboard`,
  `handoff_get_config`, the V-model config keys, and the project-health fields
  of `handoff_load_context`.

### Fixed
- Skill corrections: `test:` attribute values are test names as the runner
  reports them (`auth::locks_after_five_failures`), not file paths — the
  previous `tests/<file>.rs::<fn>` templates never matched `trace_ingest`
  output; `needs` and `assignee` are active attributes; `trace_report` and
  `trace_slice` re-sync edited documents (they are not read-only); the done
  guard also blocks on `draft` approval; `handoff_doc_get` uses
  `format: "section"`; layer ids in examples are `requirement` /
  `basic_spec`.
- Moving `doc_req_import` requirements into a V-model layer document is now
  documented as "write a new layer document, re-link tasks, retire the old
  one". Setting a layer on the importing document itself keeps the imported
  items alongside the new ones. The `DIAG-R001` hint and the
  `handoff_doc_req_import` refusal now point at this guide.
- Implicit acceptance-verification items (`REQ-001#AC1`, `minimal` / `bugfix`
  profiles): they no longer carry a link to themselves (and so no
  self-referential suspect); `handoff_trace_next` with `task_id` includes the
  implicit items of the items the task implements; `NEW_REQUIREMENT_DETECTED`
  is raised only for leaf definition items; `handoff_trace_tree` without a
  `layer` no longer lists them as roots; `handoff_trace_next` no longer
  suggests `refine` when the profile has no deeper layer, and recommends
  `handoff_trace_record` rather than `handoff_trace_ingest` for criteria that
  are run by hand.
- Suspect and hash consistency: `handoff_trace_ingest` re-syncs hand-edited
  layer documents before recording (a dry run does not write);
  `handoff_trace_record` records the hash of an item that was just added by
  hand; `handoff_trace_test_run create` without `scope.kinds` syncs before it
  freezes the target set; `verifies: X#ACn` links go suspect when that
  criterion changes even without implicit items; `suspect_introduced` lists
  newly created items under `created` (not `changed`) and the items whose
  approval was reset under `approval_reset`; the `suspect_link` lint message
  names the verifier first and the changed upstream second.
- `handoff_trace_update upsert_item`: updating an existing item without
  changing its statement no longer duplicates M2 extended-attribute lines
  (`needs`, `assignee`, `rationale`, `derived`, `waive-*`, `from`) in the
  rendered document body. The fallback path now uses `def_statement` (which
  has all attribute lines stripped) instead of `statement`.
- `handoff_trace_update upsert_item`: `needs` and `assignee` attributes are
  preserved when the op only changes other fields (title, priority,
  acceptance); `impl_refs: []` is a no-op (not a clear); `impl_refs: null`
  clears.
- `handoff_trace_delta`: `propose` creates a pending delta, `apply` writes
  it; previously `apply` silently discarded link/unlink ops.
- Approval gates: `set_layer_status approved` is refused when the layer is
  not `verified`; approval is automatically demoted when a subsequent failure
  is recorded; `set approval="approved"` stamps `approved_hash` after
  re-syncing the document so the hash is always fresh.
- Completion guard: `bulk_update_tasks` respects `done_guard` when moving
  tasks to `review` or `done`; `waive-only` items count as `Passing`;
  campaign `approved` requires `accept_failures`; vertical coverage treats
  `todo` items as `partial`.
- `handoff_trace_report`: composite nodes aggregate children for horizontal
  coverage; `gaps_only` includes structural defects (tree-gap kinds);
  `trace_report` response carries `tree` and `totals` at the top level.
- Input validation: trace tools (`trace_report`, `trace_update`,
  `trace_delta`, and others) reject unknown top-level arguments with an
  error listing the accepted parameter names.
- `install-local.sh` honours `CARGO_TARGET_DIR` when set.

## [0.41.0] — 2026-10-17

### Added — requirement tree
- **Decompose requirements within a layer**: a new `- parent:` attribute on a
  layer-document item makes it a child of another item in the same layer, so a
  requirement can be broken down to any depth (architecture, scope, feature,
  condition branch, testable leaf). Several parents (`- parent: A, B`) are
  allowed, forming a DAG for requirements demanded by more than one parent.
  `refines` keeps its meaning (detailing across layers).
- **`- order:` / `- order@<parent>:`**: explicit sibling ordering, including
  across documents and per parent.
- **`- kind:` (`leaf` / `group` / `decision` / `select`)**: declare a node as
  a testable leaf, a grouping node (even before its children exist), a 2-way
  condition branch (`decision`), or an N-way condition branch (`select`) whose
  children are the branches. Nodes with children are treated as intermediate
  nodes: their verification status and progress are rolled up from their
  leaves.
- **Branch condition labels**: a child of a `decision` / `select` carries its
  branch label in `- condition: <label>` (the default for every parent) or
  `- condition@<parent>: <label>` (per parent, wins over the default), so one
  child can be the `yes` branch of one decision and `case:2` of a select.
  Conventions: `yes` / `no` for a decision; case names plus the reserved
  `default` catch-all for a select. Labels appear in `trace_report`
  (`items[].conditions`, `tree.select_count`, `totals.selects`) and in
  `trace_tree` (per-node `condition` / `conditions`, `totals.selects`,
  `filter.kind` accepts `select`; text output shows `[label]`). A label is
  part of the child's definition, so changing it (for example swapping
  `yes` and `no`) marks the items that verify it as suspect; items without
  labels are unaffected.
- **`order@<parent>` / `condition@<parent>` target check**: the parent named
  after `@` must be one of the item's declared parents. `handoff_trace_update`
  rejects a violation; a direct document edit is reported by lint instead
  (`attr_unknown_parent`). While a declared parent is missing (for example
  after it was deleted), only `parent_dangling` is reported for it.
- **Validation on save**: `doc_save` rejects a `parent` that points at itself,
  at a missing item, at an item of another layer, or that closes a cycle, with
  structured `errors`. A dotted heading id (`DSP-1.2.3`) is saved with a
  `dotted_id` warning. Removing a parent reports the children it orphaned
  (`orphaned_children`).
- **`handoff_trace_tree` tool and `handoff-mcp trace tree` CLI**: a read-only
  nested view of the tree with per-node state and sub-tree roll-up (leaf
  counts, verification/implementation/approval breakdown, suspect count,
  progress ratios). Select by `root` or `scope`, limit with `depth` / `layer`,
  narrow with `filter` (state, priority, suspect, gaps only, kind) and
  `fields`; CLI output is JSON or text.
- **`handoff_trace_propose(parent=...)`**: proposes the next child id
  (`DSP-001` -> `DSP-001-004`) and a template that already carries the
  `parent`; for a `decision` / `select` parent it also reminds you to give the
  new branch a condition label.
- **17 new lint rules**: `parent_cross_layer`, `parent_dangling`,
  `tree_cycle`, `self_parent` (errors); `empty_group`, `kind_conflict`,
  `invalid_order`, `dotted_id`, `leaf_without_acceptance`,
  `condition_missing`, `condition_duplicate`, `condition_on_non_branch`,
  `attr_unknown_parent`, `decision_arity`, `empty_branch` (warnings);
  `shallow_leaf`, `id_parent_mismatch` (info). Severities are configurable in
  `[trace.lint.rules]`.
- **`_trace_report.json` schema v3**: each item now carries `parent`,
  `parents`, `children`, `kind`, `order` and a `subtree` roll-up, and the report
  has a `tree` index (family tree of the requirement ids). Existing fields are
  unchanged.
- `trace_impact` reports `tree_children_affected` (the decomposition children
  of every changed or removed item); `trace_update` retries automatically on a
  document conflict.

## [0.40.0] — 2026-10-15

### Added — plan lifecycle automation (REQ-PLA-001–007)
- **`doc_type` inference**: when `doc_save` omits `doc_type`, it is inferred
  from slug, title, and tags keywords (priority: spec > design > plan > adr >
  guide, fallback note). An existing document keeps its type on update.
- **`plan` doc_type with `auto_layer` support**: `doc_type="plan"` documents
  are auto-layered to `detailed_spec` (configurable via `[trace]
  plan_default_layer` in `config.toml`) when `auto_layer = true`.
- **`scaffold_suggestions`** in `doc_save` response: for `plan` documents,
  lists SubItem requirements that no task links to yet (`[{stable_id, title}]`).
  Suggestion only — no tasks or links are created automatically.
- **`schedule_stale`** in `doc_save` and `update_task` responses: `true` when
  `handoff_auto_schedule` should be re-run (task_ids changed in doc_save, or
  status/dependencies/schedule changed in update_task). Reset to `false` after
  `auto_schedule` runs.
- **`orphaned_tasks`** in `doc_save` response: when a save removes requirement
  items that no other document owns, lists tasks that lost all their requirement
  links (`[{task_id, title}]`). Task status is never changed automatically.
- **`baseline_suggestions`** in `trace_suspect(action="clear")` response:
  suggests baseline updates for cleared tasks with scheduled dates
  (`set_recommended`, `update_recommended`, or `manual_baseline_detected` for
  pinned tasks).
- **Link validation**: `trace_update` upsert now validates `refines` (must
  target an upper layer) and `verifies` (must be a right-side item targeting a
  left-side item, and not shallower than the target) at creation time, rejecting
  invalid links before they enter the graph.

### Fixed
- `cargo deny` now ignores RUSTSEC-2024-0449 (unsafe-libyaml unmaintained
  advisory — no CVE, serde_yaml migration tracked separately).
- Downgraded yanked `num-modular` v0.6.6 to v0.6.5.

## [0.39.0] — 2026-10-10

### Changed — acceptance layer accepts `AC-*` ids
- **The built-in `acceptance` layer now recognises both `AT-*` and `AC-*`
  headings as items** (e.g. `AC-PCBMFG-001`), so such sections are extracted as
  sub_items and appear in `handoff_doc_req_list`. `layer_defs[acceptance].id_prefixes`
  in `_trace_report` becomes `["AT","AC"]` (additive; `schema_version` stays 2).
  If a custom `[trace.layers]` layer already uses `AC` in its `id_prefixes`, it
  now collides with the built-in acceptance layer and is disabled with a
  "collide with another layer's prefixes" warning — rename that prefix (or
  override acceptance via `[trace.id_prefixes] acceptance = [...]`).

### Added — layer lifecycle status (FR-510)
- **`_trace_report.json` and `handoff_trace_report` now carry `layer_statuses`
  and `project_status`**: each in-use layer is `not_started` (no items),
  `in_progress`, `under_review`, `verified` (every item passing, no gap
  attributed to the layer) or `approved`; `project_status` is the lowest layer
  status, `complete` once every layer is approved. Purely additive
  (`schema_version` stays 2).
- **`handoff_trace_update` `set_layer_status` op** (`{layer, status:
  under_review|approved|reset}`): explicit review records live in
  `.handoff/trace/layer_status.json`, require the layer to be `verified`, and
  are dropped automatically (demotion) when the layer stops being verified.

### Added — verification campaigns (FR-512)
- **`handoff_trace_test_run` is now a verification campaign**: `create`
  auto-generates a pending `checklist` (`auto_checklist`, default true) from the
  scoped items' acceptance text; new actions `get`, `record_check`
  (`pending|pass|fail|blocked|waived`, structured `{path,type,caption}`
  evidence), `add_evidence` and `set_status` (`draft -> in_progress ->
  completed -> approved`, reopen `completed -> in_progress`). `progress`
  `{total,checked,pass,fail,blocked,waived,pending}` is recomputed on every
  write. Legacy test run files still load (new fields default).

### Added — report engine foundation (FR-513)
- **`handoff_report`** (and CLI `report generate|list|get|submit|approve|reject`):
  renders Markdown reports from Handlebars templates embedded in the binary
  (placeholder `verification` / `weekly` layouts for now), stored as
  `.handoff/reports/<report_id>.md` + `<report_id>.json`. A
  `<name>.md.hbs` file in `.handoff/templates/` overrides the built-in of the
  same name. Approval workflow: `draft -> submitted -> approved |
  revision_requested -> submitted`, with `reviewer`, `approved_at`, and a
  `revision_history`.

### Added — verification report (FR-514)
- **`handoff_report generate report_type=verification`** now collects its own
  data and renders the full R1 (STR/ATR) layout: header, summary counts
  (pass/fail/blocked/waived/pending with shares), per-layer coverage with the
  layer status, per-item results (date, verifier, evidence links, note),
  failed/blocked items with their follow-up tasks and task status, waived
  items with reason and approver, and an approval block. `scope.layers`,
  `scope.items`, `scope.campaign` (a verification campaign's checklist is the
  source of the rows) and the new `scope.statuses` select what is covered.
  Evidence paths become links relative to `.handoff/reports/`. Templates can
  use the new `{{cell value}}` helper to print text safely inside a table cell.

### Added — weekly progress report (FR-515)
- **`handoff_report generate report_type=weekly`** now collects its own data
  and renders the R3 layout: summary table (this week / cumulative completed
  tasks, hours, estimate consumption), completed tasks, in-progress tasks
  (progress %, remaining hours, due), blockers (with unmet dependencies), time
  log per task, per-layer verification progress, milestone progress, and next
  week's scheduled tasks. The period is the new `scope.period` (ISO week
  `2026-W41`, Monday..Sunday, or a range `2026-10-05..2026-10-11`), or
  `scope.from` + `scope.to`; it defaults to the current ISO week and is stored
  on the report as `scope.from`/`scope.to`. Completed tasks are those done with
  `completed_at` in the period, supplemented by `task.status_changed` -> `done`
  events; hours come from `time_log.jsonl`. Keys passed in `data` overlay the
  collected ones. Templates can use the new `{{percent value}}` helper.

## [0.38.0] — 2026-10-07

### Added — inspection certificate and effort report (FR-523, FR-524)
- **`handoff_report generate report_type=inspection`** (R2) renders an
  inspection certificate from an **approved** verification campaign
  (`scope.campaign`, required; any other campaign status is an error):
  document control (document no. `INSP-<campaign id>`, version, inspectors,
  approver, overall judgement `pass|fail|incomplete`), revision history, the
  judgement of every checklist item with evidence links, non-conforming items
  with follow-up tasks and a blank disposition column, waived items, and a
  signature block. Scope fields that would narrow the certificate
  (`layers/items/statuses/period/from/to/assignee`) are rejected.
- **`handoff_report generate report_type=effort`** (R5) aggregates
  `time_log.jsonl` for `scope.period` / `scope.from`+`scope.to` (default: the
  whole log) and `scope.assignee` (new scope field; the entry's agent id, else
  the task's assignee): hours by week, day, task and assignee, plus an
  estimate-vs-actual deviation table (variance and variance %, cumulative
  `actual_hours`). Verification-only scope fields are rejected.

### Added — V-model integration M3 (approvals, baselines, change proposals, test runs)
- **3-state approval workflow**: a layer-document item's `approval` attribute
  now moves through `draft -> review -> approved` via
  `handoff_trace_update(ops: [{op: "set", item, approval}])`. Moving to
  `approved` stamps `approved_hash`/`approved_by`/`approved_at` and writes an
  audit record under `.handoff/trace/approvals/`. If the item's body changes
  afterward (its `def_hash` changes), the next sync automatically rolls the
  approval back to `draft` (the `approved_hash` stamp itself is kept, not
  cleared) — no separate audit file is written for this automatic rollback.
  Projects upgrading from M2 read an item with no `approval` field as
  `"draft"` (the same name M2's binary `approval` axis already used for its
  `verified`/`pending` reading — no data migration needed).
- **Approval-aware done guard**: `handoff_update_task`'s existing
  `[trace] done_guard` ("warn"/"block") now also counts a linked
  requirement's `draft` approval as an `approval_blocker`, reported
  alongside the existing `not_run`/`failing`/`blocked`/`reverify`/`suspect`
  categories.
- **`needs` attribute** (`- needs: acceptance, system_test`): an item can
  declare exactly which verification layers count toward its own coverage,
  overriding the project's profile-wide default. An empty `- needs:` line
  explicitly opts an item out of coverage requirements. A verifier from a
  layer outside the declared `needs` set still runs, but surfaces as an
  `unwanted_coverage` lint finding instead of silently satisfying coverage.
- **`assignee` attribute** (`- assignee: <roster-key>`): ties a layer-document
  item to a key in the existing `[assignees.<key>]` roster (the same roster
  task links already use). `handoff_trace_next(assignee: "...")` filters its
  action list to that assignee's own items, including the new
  `manual_pending` kind (a manual/visual/review-method verification item,
  assigned, never yet run).
- **New tool `handoff_trace_baseline`** (`action: "create" | "list" | "diff"`):
  snapshots the current coverage/state of every tracked item. `create`
  writes a baseline file and appends a `.handoff/trace/baselines/_index.json`
  entry (coverage-over-time data); `diff` compares two baselines (or a
  baseline against the live project via `to: "current"`) and reports
  `added`/`removed`/`changed` items plus the net `state_changes`.
- **New tool `handoff_trace_delta`** (`action: "create" | "list" | "apply" |
  "reject"`), plus `handoff_trace_update(propose: true)` as a shortcut for
  `create`: proposes a batch of `trace_update`-shaped ops without writing
  them. A pending delta records a `def_hash` baseline per touched item;
  `apply` rejects a delta whose target items have since changed unless
  `force: true` is passed, and a partial `apply` (`op_indices`) carries the
  remaining ops forward into a new pending delta.
- **New tool `handoff_trace_test_run`** (`action: "create" | "list" |
  "progress"`): defines a named scope of verification items (by layer, by
  `trace_next` kind, or by assignee) and tracks pass/fail/not-run progress
  against it over time. `handoff_trace_record`/`handoff_trace_ingest` accept
  a new `test_run_id` argument to tag a result as belonging to a specific run.
- **Quality lint rules**: `handoff_trace_lint` now also flags
  `ambiguous_word` (vague qualifiers like "適切に"/"as appropriate"),
  `missing_acceptance` (a `requirement`-layer item with no acceptance-
  criteria block), and `passive_voice_hint` (info-severity by default).
  `handoff_trace_lint(action: "quality_prompt")` returns an ISO/IEC/IEEE
  29148-aligned prompt template per item/aspect (singular, verifiable,
  unambiguous, complete, feasible, traceable) for an LLM-assisted quality
  review — the caller records the outcome back via the normal
  `trace_update(set)` path.
- **`attribute_after_body` lint rule** (warning by default): `handoff_trace_lint`
  now flags a `- priority: ...`/`- assignee: ...`/etc. attribute line that
  was written after an item's body text instead of in the attribute block
  right after its heading — such a line was previously parsed as plain body
  text and the attribute it was trying to set was silently never applied.
  See the `handoff-trace` skill's "Attribute line placement" section for the
  correct heading -> attributes -> body order and copy-pasteable per-layer
  templates.
- **`trace.lint.require`'s `when.approval`** now accepts an array (e.g.
  `when: {approval: ["review", "approved"]}`) in addition to the existing
  single string, so a `require` rule can match either of two approval
  states.
- **`relink_candidate`** (`handoff_trace_next`): surfaces a lower-layer item
  or task that was linked directly to a higher layer before an intermediate
  layer (e.g. `detailed_spec`) was introduced, with a ready-to-run
  `trace_update(upsert_item, dry_run=true)` suggestion to re-point it.
- **`[trace] max_generated_per_call`**: caps how many items
  `handoff_trace_scaffold`/`handoff_trace_tasks` generate in a single call,
  with a warning when the cap is hit.

### Fixed
- **`created_at`/`updated_at` missing-field crash**: documents written before
  these fields existed (or by external tools that omit them) no longer fail
  to parse — the fields now default to empty and are backfilled from the
  file's mtime on first read. `handoff_doc_repair_frontmatter` can persist
  the backfilled value to disk.
- **Empty-`stable_id` SubItems polluting `_requirements_summary.json`**:
  SubItems with no `stable_id` (or an empty one) are now excluded from
  `aggregate_requirements`'s `items`, `total`, and every per-status/priority/
  category count, matching `handoff_doc_req_list`'s existing skip behavior.
- **`handoff_doc_req_list` / `doc_req_status` / `doc_req_scan` /
  `doc_req_impact` now warn when layer-unset documents exist**: a diagnostic
  message in `warnings` explains that documents without a `layer` set have
  no verification matrix and suggests `doc_save(layer=...)`, with a pointer
  to the `handoff-trace` skill's §15 migration guide.
- **`handoff_doc_req_import` layer-document rejection** now includes a
  pointer to the `handoff-trace` skill's migration guide.
- **`handoff_doc_list` aggregates unreadable-document warnings**: previously
  only exposed as a raw array, now also surfaced as human-readable warning
  strings.

### Changed — diagnostics improvement (M1-M7)
- `handoff_load_context` now also returns `docs_health`, `trace_health`, and
  `requirements_health` — a lightweight summary (has_data/warnings, plus
  basic stats) read from the derived files `_trace_report.json` and
  `_requirements_summary.json`, without re-deriving either from scratch. A
  project-health issue surfaced there (unconfigured trace layers, documents
  missing a `layer`/verification matrix) is also folded into
  `session_guidance.message`.
- `_trace_report.json` and `_requirements_summary.json` now persist a
  `warnings` field (structured diagnostics, e.g. `DIAG-T001`-`T003`,
  `DIAG-R001`-`R002`) alongside their existing content. Older files without
  this field still parse correctly.
- `handoff_doc_req_list` / `handoff_doc_req_status` / `handoff_doc_req_scan` /
  `handoff_doc_req_impact` now return structured warnings (`severity`,
  `code`, `message`, `fix_hint`) instead of plain strings when a result is
  empty or partial, explaining why and how to fix it.

### Docs
- **README**: added `handoff-trace` to the Skills table, added a "V-model
  Traceability (optional)" section with a Getting Started guide, expanded
  the Tools table from 4 to all 17 `trace_*` tools, added `[trace]` to the
  config.toml example, removed the deleted `handoff_doc_req_test_sync` tool
  and `link_task` action.
- **`handoff-trace` skill §15**: new "Migrating from req_* SubItems to a
  V-model layer document" section — explains the two paths, their mutual
  exclusivity, step-by-step migration, and when NOT to migrate.
- **`handoff-docs` skill**: added a note about req_* vs layer-document
  mutual exclusivity at the top of the import section; updated the tool
  summary table.
- **`handoff` skill**: added a cross-reference to `handoff-trace` §15 at
  the `requirement_ids` mention.

### Breaking
- **`handoff_load_context`'s top-level `warning` field** (a single string) is
  now `warnings` (an array of strings/structured objects). Any consumer reading
  the old `warning` key (e.g. handoff-vscode, external MCP clients) must
  switch to `warnings` to keep seeing this data.
- Removed `handoff_doc_verify(action="link_task")`,
  `handoff_task_checklist(action="generate")`, and the
  `handoff_doc_req_test_sync` tool — all three were deprecated at the 0.37.0
  (M2) release and are now gone. An existing automation that still calls
  one of these three names will get an error instead of a result. Migration:

  | Removed | Use instead |
  |---|---|
  | `handoff_doc_verify(action="link_task")` | `handoff_update_task(task={id, requirement_ids: [...]})` |
  | `handoff_task_checklist(action="generate")` | `handoff_trace_scaffold` |
  | `handoff_doc_req_test_sync` | `handoff_trace_ingest(format="cargo_json")` |

### Upgrading from M2
- Every new field (`approval`, `approved_hash`/`approved_by`/`approved_at`,
  `needs`, `assignee`) is optional — an M2-era project opens unchanged, with
  `approval` reading as `"draft"`, `needs` falling back to the active
  profile's default coverage requirement, and `assignee` reading as absent.
  Nothing is rewritten on disk until the first write through one of the new
  tools/attributes.
- Mixing an M3 binary with an older M2/M1 binary on the same project remains
  the same risk M2 already carried (wiki/260 §7): make sure every worktree
  and CI runner is upgraded together, since an older binary that rewrites a
  layer document drops the newer fields it doesn't know about.

## [0.37.0] — 2026-10-02

### Added
- **V-model layer documents**: pass `layer` to `handoff_doc_save` (one of
  `requirement`, `basic_spec`, `detailed_spec`, `acceptance`, `system_test`,
  `unit_test`) to turn a document's Markdown body into the source of truth
  for its requirement/verification items. Headings that start with a
  recognized ID prefix (`REQ-001`, `SPEC-012`, `AT-001`, `ST-040`, …) become
  individually tracked items, with `refines`/`verifies`/`priority`/`method`/
  `test` attribute lines. A single item can carry its own `test`/`method`
  attribute to act as both a requirement and its own verification check,
  closing the requirement-to-verification loop without a second document.
- **New tools**: `handoff_trace_record` (record a pass/fail/blocked/…
  execution result against a layer-document item), `handoff_trace_report`
  (coverage and gap report across every layer document, task link, and
  recorded result), `handoff_trace_slice` (a focused neighborhood view
  around one task or item, for progressive traversal instead of pulling in
  the whole project), and `handoff_trace_history` (execution history for one
  item). All four are also available as CLI subcommands (`handoff-mcp trace
  report|record|slice|history`) for editor integrations that spawn the
  binary directly.
- **`.handoff/docs/_trace_report.json`**: a derived file with the same shape
  as `handoff_trace_report`, refreshed whenever that tool (or `trace report`)
  runs, so editor integrations can read V-model coverage/state without
  re-implementing the derivation logic.
- **Task↔requirement link roles**: `handoff_update_task(task={requirement_ids:
  [...], requirement_roles: {...}})` now also accepts `task.requirement_roles`
  to mark a link as `implements` (default) or `executes` (e.g. a task that
  runs a test, rather than implementing a requirement). Only `implements`
  links move a requirement's development stage when the task's status
  changes.
- **Execution records**: each `handoff_trace_record` call is stored as its
  own file under `.handoff/runs/`, so results from multiple worktrees or CI
  runs never collide or overwrite each other.
- **Cross-document stable ID collision warnings**: creating or importing a
  requirement whose ID already exists in a different document now returns a
  warning instead of silently creating an ambiguous ID.
- **New tool**: `handoff_doc_repair_task_ids` forces a full, all-tasks-scanning
  resync of every requirement/verification item's task links across the whole
  project — for the rare case where that state has drifted (manual edits, a
  bug, a corpus imported from elsewhere) and the usual incremental updates
  aren't enough.
- **Project-defined V-model layers and profiles**: declare a layer beyond the
  6 built-ins with `[[trace.layer]]` in `config.toml` (an id, side, level,
  and the built-in or custom layer it pairs with) — an invalid declaration
  (duplicate id, a `pair` that doesn't point back, colliding ID prefixes,
  etc.) is disabled with a warning instead of failing the whole project.
  Choose which layers are "in use" with a project default profile (`[trace]
  profile = "minimal"|"standard"|"full"|"bugfix"`, or a custom one under
  `[trace.profiles.<name>]`), overridable per document via
  `handoff_doc_save(trace_profile=...)`; an explicit `[trace] layers` still
  takes priority over any profile, which in turn takes priority over
  auto-detection.
- **V-model body notation: acceptance criteria and richer attributes**: a
  layer-document item's body can now include an "受入基準:"/"Acceptance
  criteria:" bullet list, parsed into per-item acceptance criteria
  (`AC1`, `AC2`, …, each classified as `gwt`/`ears`/`text`); a `verifies:`
  line may target one specific criterion (`REQ-003#AC1`) instead of the
  whole item. New attribute lines: `rationale` (free-text justification),
  `derived`/`waive-verify`/`waive-refine` (each with a required reason —
  an empty reason is dropped with a warning rather than stored
  unexplained), `from` (scaffold provenance), and the reserved `assignee`/
  `needs` keys (stored verbatim, no behavior yet). Each item now also
  carries a `def_hash` (title + body-minus-acceptance-criteria +
  acceptance criteria, NFKC-normalized) distinct from the existing
  `body_hash` (unchanged M1 key set) — `body_hash` stays byte-identical
  even for a pre-existing item whose body already had a literal
  `- rationale:`/`- derived:` line, so no already-recorded execution result
  becomes spuriously suspect. Under a `minimal`/`bugfix` profile (project
  default, or the document's own `trace_profile` override), each acceptance
  criterion is also materialized as its own acceptance-verification item
  (`REQ-003#AC1`, `origin: "body"`) so it can be recorded against and linked
  to tasks the same way an explicit verification item is.
- **V-model coverage: `partial`, `derived`/`waive-*` exemptions, and
  per-document profile trees**: `handoff_trace_report`/`handoff_trace_slice`'s
  `coverage.<layer>.horizontal`/`.vertical` now report `{covered, partial,
  uncovered, waived, na}` instead of the old `{covered, uncovered, na}` — an
  item with some but not all of its declared acceptance criteria verified
  (via `verifies: REQ-003#AC2`) is `partial`, not `covered`; a left-side item
  whose refining child is itself `uncovered`/`partial` is now also `partial`
  ("deep coverage" — a stricter definition of vertical `covered` than M1's,
  so the `covered` count can be lower after upgrading). A `- derived:` item
  no longer reports an `orphan` gap; a `- waive-verify:`/`- waive-refine:`
  axis that would otherwise be `uncovered` reports `waived` instead (and
  never reports `unverified`/`unrefined`) — unless a real verifier/refining
  child already makes that axis `covered`/`partial`, in which case the
  waiver has no effect. A document's `trace_profile` override (see "Custom
  layers and profiles" above) now applies to its **whole reachable
  `refines`/`verifies` tree**, not just its own items — a child living in a
  different, non-overridden document but only reachable from an overridden
  root inherits that root's profile (and drops out of coverage entirely if
  its own layer isn't in that profile's layer list); an item reachable from
  both an overridden root and a default-profile root carries both profiles'
  layers, unioned. Every `items[]` entry from
  `handoff_trace_report(include_items=true)`, `handoff_trace_slice`, and
  `.handoff/docs/_trace_report.json` also carries `profile`: that item's own
  sorted, deduped effective profile name(s) (empty when no named profile
  applies to it).
- **New tool**: `handoff_trace_ingest` records a cargo or JUnit XML test run
  against V-model trace items in one call — one aggregated result per layer
  item (matched by its declared `test:` value, or the existing `stable_id`
  convention), one `test_refs` update per layer-less item. JUnit XML (e.g.
  from `cargo nextest run`) is the recommended input format. Also available
  as `handoff-mcp trace ingest`.
- **Unreadable document reporting**: `handoff_doc_list` now returns an
  `unreadable` array (`{slug, error, line}`) alongside `documents` for any
  `_doc.<slug>.md` whose frontmatter fails to parse, instead of silently
  omitting it from every listing.
- **New tool**: `handoff_doc_repair_frontmatter` reports and (optionally)
  fixes a document whose frontmatter fails to parse — a bare `key:` line
  whose flow-style value (e.g. `[]`) landed on its own line, or tab
  indentation. `dry_run` (default) reports what would change; `dry_run:
  false` rewrites the document so it re-enters normal listings. A leading
  BOM before the opening `---` fence is now also tolerated when reading, so
  a BOM-prefixed but otherwise standard document is read normally rather
  than treated as having no frontmatter at all.
- **New tool**: `handoff_trace_scaffold` generates one verification-layer
  item per acceptance-criteria bullet of a source item, instead of writing
  `AT-.../ST-...` items by hand — `AC1` of `REQ-003` becomes
  `AT-REQ-003-1` (`verifies: REQ-003`, `from: REQ-003#AC1`), with a
  `gwt`-kind criterion split into 手順 (steps)/期待結果 (expected result)
  and an `ears`/`text`-kind criterion using its full text as the expected
  result. Idempotent (an AC that already has a scaffolded item anywhere in
  the project is skipped, not duplicated) and collision-safe (a taken id
  falls back to a lettered suffix). `mode: "preview"` (default) computes
  without writing; `mode: "apply"` appends the generated items to the
  target document.
- **V-model change-suspect baselines**: a `refines`/`verifies` reference
  newly added to a layer-document item now records its upstream's current
  hash as a baseline (`def_hash` for a whole-item reference, or the
  acceptance criterion's own hash for a `REQ-003#AC2`-style sub-reference) —
  the input a future `handoff_trace_suspect` (M2-05) uses to tell whether the
  upstream has changed since this item last referenced it. Only newly added
  references are baselined this way; a pre-existing link from before this
  release stays unbaselined (it never had a recorded starting point) rather
  than being silently backfilled with today's value. Linking a task to a
  requirement (`handoff_update_task(requirement_ids=[...])`) likewise
  records that requirement's `def_hash` as the link's own baseline, kept
  across a later role change (`implements` <-> `executes`). Each
  `handoff_trace_record` result and `runs/_latest.json` entry now also
  carries the linked item's `def_hash` alongside the existing `body_hash`. A
  layer document whose body is untouched but whose *project configuration*
  changed in a way that actually affects synchronization (a layer
  declaration, `[trace.id_prefixes]`, the default profile, or a profile's
  `implicit_acceptance`) is now resynced once on its next save or read,
  instead of only reacting to a body edit — a project-level `[trace] profile`
  change in `config.toml` alone (with no document touched at all) now takes
  effect on that document's very next `handoff_doc_save`.
- **New tool**: `handoff_trace_suspect` derives and manages the 3 kinds of
  V-model "suspect" — a `refines`/`verifies` link whose upstream changed
  since it was baselined, a task's requirement link whose linked item
  changed since it was linked, and a passing verification item whose latest
  result was recorded against a definition that has since changed. Only the
  suspected link/task/result itself is flagged (`action="list"`) — the
  effect stops one hop downstream, not the whole tree, though a downstream
  item's *own* change is detected independently the next time it's
  evaluated. `action="clear"` (`targets`, `reason` required) accepts one
  suspect at a time or a bulk selector (every link pointing at one upstream,
  every suspect in one layer, every link of one item) and moves each
  cleared item's baseline forward, writing an audit file to
  `.handoff/trace/clears/`; clearing a `result` suspect records one new
  execution result that carries the last result forward against the item's
  current definition, rather than rewriting history. `action="baseline"`
  (dry-run by default) is the migration helper for links/task-links that
  predate this release and never got a baseline at all — it only fills in
  the missing baseline, it never treats an existing suspect as resolved.
  Both `action="clear"` and `action="baseline"` (when applied, not dry-run)
  first resync any layer document edited directly on disk since its last
  save (an editor save, `git pull`, …), so the suspect/baseline they record
  always reflects the document's current text, not a stale cached value —
  `action="list"` and a dry-run `action="baseline"` stay read-only and do not
  do this resync. Also available as `handoff-mcp trace suspect --action
  list|clear|baseline`.
- **New tool**: `handoff_trace_impact` is a read-only "what would happen
  if..." impact analysis for a proposed change, with 4 entry points: `item`
  (+ an optional proposed Markdown block for just that item, or its file),
  `doc` (+ the whole proposed document body, or its file), `file`, and
  `git_diff: true` (the last two match every requirement whose
  implementation/test file references changed, the same matching
  `handoff_doc_req_impact` already does). Returns the directly affected
  V-model links/task-links that would become suspect, a `removed` list of any
  item the proposal deletes outright (with its own direct downstream
  references/task links, which would become dangling rather than suspect), a
  list of verification items worth re-running, and a `potential` list of
  items 2+ hops away that would only be affected if an intermediate item also
  changes (informational — suspects never actually propagate past one hop).
  Also available as `handoff-mcp trace impact --item ID [--proposed-file F] |
  --doc D --proposed-body-file F | --file PATH | --git-diff`.
- **`handoff_doc_save`/`handoff_doc_update_section`** now include a
  `suspect_introduced` summary in their response whenever saving a layer
  document actually changes an item's definition: which items changed, which
  already-baselined downstream links/task-links would now read as suspect,
  and which currently-passing verification items should be re-run. This is a
  fast, save-time-only summary (it never reads task files) — `handoff_trace_suspect`
  and `handoff_trace_report` remain the authoritative, complete listing.
- **New tool**: `handoff_trace_propose` is a read-only suggestion helper for
  "did we already write this down, and if not, what would a new item look
  like?" — pass a `task_id` (uses that task's own title/notes/scope_paths) or
  a `title` (+ optional `notes`, for a task that doesn't exist yet). Returns
  `candidates`: existing V-model items ranked by title similarity to the
  query, de-duplicated by id and never including a tool-materialized implicit
  acceptance-verification item (its parent item already represents the same
  match). Also returns a ready-to-review `proposal`: a Markdown template
  sized to the project's applicable profile (a `minimal`-shaped profile
  proposes one requirement item with an inline acceptance-criteria block; a
  `standard`-shaped one proposes a spec item paired with its own verification
  item — whichever shape applies is decided by the target document's own
  per-document profile override when it has one, else the project default),
  with freshly allocated ids and a target document — an existing one whose
  `scope_paths` overlaps the task's own, or a suggested new slug when none
  does. When the new item's layer isn't the top of its profile's definition
  side (e.g. a `standard`-shaped spec item), the template also suggests a
  `refines:` link to the closest existing upper-layer candidate (never a
  same-or-deeper-layer or right-side item the engine would reject as an
  invalid link), or leaves a blank one to fill in when no such candidate
  exists. Creation is intentionally out of scope
  for this tool — review the proposal, then apply it yourself via
  `handoff_doc_save`/`handoff_doc_update_section`. Also available as
  `handoff-mcp trace propose --task-id ID | --title T [--notes N]`.
- **`.handoff/docs/_trace_report.json` schema_version 2**: `layer_defs`
  (every registered layer, built-in or project-defined, with its effective
  id prefixes — a reader no longer needs to hardcode the 6 built-ins),
  `profile` (the project default profile name/source, plus every
  per-document `trace_profile` override with its display-name overrides),
  `suspect_counts` (project-wide `{links, tasks, results, items,
  unbaselined}`), and `tasks[]` (every task with at least one requirement
  link: its linked items grouped by `{layer, role, count}`, and a `blockers`
  tally — `not_run`/`failing`/`blocked`/`reverify`/`suspect` counts across
  its linked items' own verifiers). Every `items[]` entry also gained
  `def_hash`, `coverage: {horizontal, vertical}` (also added to
  `handoff_trace_report`'s own `include_items=true` response and to
  `handoff_trace_slice`'s items), `suspect` (the suspects targeting this
  item), `reverify`, `approval` (`draft`|`approved`, read from the item's
  verification status), `acceptance` (its declared acceptance-criteria
  labels), `implicit_of`, `derived`, `waivers`, and `from`; `last_run`
  gained `stale` (true when the recorded result's definition has since
  changed). `inputs` gained `config_fnv` (FNV-1a 64bit hex of
  `.handoff/config.toml`'s raw bytes, shared with
  `_requirements_summary.json`'s own `inputs` — absent when the project has
  no `config.toml`; `_task_ids_rebuild.json`'s own fingerprint comparison
  does not use this field). `next_actions` is not part of this change (a
  later addition).
- **New tool**: `handoff_trace_lint` is a read-only lint over the whole
  V-model trace graph. Built-in rules cover structural gaps (unverified,
  unrefined, orphan, task-unlinked, dangling/invalid/cyclic/duplicate links),
  change drift (a suspect link/task/result, an unbaselined reference),
  tailoring issues (a waiver on a layer that isn't in use, a covered item
  with a now-unused waiver, an acceptance-criteria reference that doesn't
  exist, an item outside its resolved profile's layer set), and other drift
  (a document that was out of sync with its stored verification matrix, a
  task linking a nonexistent item, `task_ids` disagreeing with the task
  side, legacy orphaned items, a run against a nonexistent item, an
  ID-like heading that was ignored, and a document whose frontmatter
  couldn't be parsed at all). Per-rule severity (`error`/`warning`/`info`/
  `off`) is overridable via `config.toml`'s `[trace.lint.rules]`, and
  project-defined policy rules can be added under `[[trace.lint.require]]`
  (e.g. "every approved P0/P1 requirement needs a verifier"). Also available
  as `handoff-mcp trace lint [--format text|json] [--fail-on error|warning]
  [--rules a,b]`, with its own exit-code contract: `0` = no finding at or
  above `--fail-on`, `1` = at least one, `2` = a usage/config error.
- **New tool**: `handoff_trace_matrix` is a read-only flat export of the
  whole V-model trace graph as a CSV or Markdown table, for editor
  integrations that want to render or re-export the trace matrix without
  reimplementing the CSV/Markdown generation themselves. `shape: "tree"`
  (default) is one row per top-level item, with a column per in-use layer
  plus linked tasks, aggregate state, and suspect count; `shape: "edges"` is
  one row per `refines`/`verifies` link (`from`, `to`, `link_type`, layers,
  state, suspect), for import into an external tool. `output_file` writes
  the rendered table to a path inside the project instead of returning it
  inline. Also available as `handoff-mcp trace matrix --format markdown|csv
  [--shape tree|edges] [--root-layer ID] [--layers a,b] [--output FILE]`.
- **`handoff_doc_list`'s `unreadable` reporting now also applies to every
  other corpus read** (`handoff_doc_save`/`handoff_doc_update_section`/
  `handoff_doc_verify(action="sync")`'s own collision check, and
  `handoff_trace_report`/`handoff_trace_slice`/`handoff_trace_impact`/
  `handoff_trace_suspect(action="baseline")`) — a document whose frontmatter
  fails to parse is reported in that call's own `warnings` instead of
  silently vanishing from the read with no trace at all.
  `handoff_trace_lint` reports it as a `frontmatter_invalid` finding.
- **Task-level V-model trace view**: `handoff_get_task` and
  `handoff_task_checklist` (`action="view"`) now include a `trace: {layers,
  blockers}` field for a task with at least one requirement-type link —
  `layers` groups the linked items by `{layer, role}`, `blockers` tallies
  not_run/failing/blocked/reverify/suspect among them. `null` when the task
  has no requirement link. `handoff_list_tasks` accepts new `layer`/`role`
  filters to narrow the task list the same way. All three are read-only and
  never write `.handoff/runs/_latest.json`.
- **Done guard** (`config.toml`'s `[trace] done_guard`, default `"warn"`):
  when `handoff_update_task` moves a task's status to `review` or `done`
  (including creating a brand-new task directly in that status), and it has
  an outstanding blocker (per the trace view above, evaluated against this
  same call's own `requirement_ids` if it also changes them), `"warn"`
  appends a note to the response (the transition still applies), `"block"`
  rejects the whole call unless `force: true` is also passed, and `"off"`
  disables the check entirely. A task with no requirement link is never
  affected.
- **New tool**: `handoff_trace_update` bulk-applies up to 5 kinds of change
  in one call — `upsert_item` (rewrite one item in a layer document's body;
  an omitted `title`/`statement`/`acceptance`/`attrs` sub-key keeps the
  item's current value), `link`/`unlink` (a task's requirement link),
  `set` (an item's `dev_stage`/`approval`/`impl_refs`, or `priority`/
  `test_refs` on a non-layer item), `record` (every `record` op in the call
  merges into one run file), and `clear_suspect` (one
  `handoff_trace_suspect(action="clear")` target per op). Every op is
  validated — including document/item/task existence and enum values like
  `role`/`priority` — before anything is written: if any op fails
  validation, nothing is written. Writing a new or changed `derived`/
  `waive-verify`/`waive-refine` value always adds a `waiver_added: <id>
  <axis> <reason>` warning, including when the item is being created with
  the waiver already set. `dry_run: true` previews
  every op (a unified-diff hunk for each `upsert_item`) without writing
  anything. Multiple `upsert_item` ops across different documents in the
  same call are batch-synced together, so a same-call upstream change's
  brand-new hash becomes a same-call downstream link's baseline instead of a
  stale on-disk one. Also available as `handoff-mcp trace update --ops
  '[{"op":...}, ...]' [--task-id T] [--dry-run] [--executor-kind human]
  [--commit SHA]`.
- **New tool**: `handoff_trace_tasks` generates one task per V-model item
  still missing the task role it needs — a left-side (definition) item with
  no task implementing it yet, or a right-side (verification) item with no
  task executing it yet whose latest result isn't `pass`. Restrict the scan
  with explicit `items` (stable_ids) or `select: {layers, gap_kinds,
  dev_stage}`; an item that already has a task holding the role this call
  would generate is reported in `skipped` instead of duplicated. Each
  generated task gets a title, a requirement link back to the source item,
  a `layer:<id>` label, and `scope_paths` copied from the item's own
  document. `mode: "preview"` (default) computes without writing;
  `mode: "apply"` creates the tasks (requires `estimate_hours` when the
  project's effort-estimate rule is on). Also available as `handoff-mcp
  trace tasks [--items a,b | --layers a,b --gap-kinds k1,k2 --dev-stage s]
  [--parent-id ID] [--estimate-hours N] [--mode preview|apply] [--limit 20]`.
- **New tool**: `handoff_trace_next` ranks "what to do next" across the whole
  V-model trace graph into 8 kinds, each with a concrete suggested follow-up
  call: a failing/blocked verification item, a suspect upstream link to
  review, a verifier due for a rerun, a left-side item missing verification
  or a refining child, a not-started item with no implementing task yet, a
  structural link problem (dangling/invalid/cycle/duplicate/orphan), and an
  unbaselined reference. Within the same kind, ordering is deterministic:
  item priority, then its layer's position in the V (upper first), then its
  id. `task_id` narrows the scan to one task's own linked items; `layers`/
  `kinds` restrict the scan further; `limit` (default 10) caps the result.
  `.handoff/docs/_trace_report.json` now also carries the top 20 actions as
  `next_actions`, refreshed whenever `handoff_trace_report` runs. Also
  available as `handoff-mcp trace next [--task-id T] [--layers a,b] [--kinds
  a,b] [--limit N]`.

### Changed
- **`handoff_task_checklist(action="generate")` is deprecated**: it keeps
  working exactly as before for both layer and non-layer documents, but its
  response now includes a `deprecated` object — for a layer document, it
  names `handoff_trace_scaffold` (the new acceptance-criteria-driven
  generator) as the replacement. Removal is planned for the M3 release.
- **`handoff_doc_req_test_sync`** now shares its cargo-test-output parsing
  and item-matching with `handoff_trace_ingest` under the hood (adding
  support for an item's declared `test:` value, in addition to the existing
  `stable_id` convention); its own request/response shape is unchanged.
- **`handoff_doc_verify(action="link_task")` is deprecated**: it keeps
  replacing a SubItem's `task_ids` wholesale exactly as before, but now
  delegates to the same task-side-primary path
  `handoff_update_task(requirement_ids=...)` already uses instead of writing
  `SubItem.task_ids` directly, and its response includes a `deprecated`
  object naming `handoff_update_task` as the replacement. A task id that
  doesn't resolve is still reported as a warning but is no longer recorded
  in the SubItem's `task_ids`, and a SubItem without a `stable_id` must
  first be given one with `action="backfill_stable_ids"`. Removal is
  planned for the M3 release.
- **`handoff_doc_save(task_ids=...)` derives the document's resulting
  `task_ids`** from the task-side link it just wrote, instead of echoing
  the caller's argument back verbatim — a task id that fails to resolve no
  longer gets stuck in the document's `task_ids` with no corresponding
  link on the task side.
- **`handoff_doc_repair_task_ids`** also repairs a document's own
  `task_ids` from the task side's `TaskLink{link_type:"doc"}` entries, but
  append-only: an id already present with no matching link is left in
  place (reported by `handoff_trace_lint`'s `task_ids_drift` rule instead
  of being silently removed) — only an explicit `doc_save(task_ids=...)`
  call ever removes one. Its response gains a `doc_task_ids_appended`
  count. `handoff_trace_lint`'s `task_ids_drift` rule now also reports
  this document-level disagreement (`doc` set, `item: null`), not just the
  existing per-requirement one.
- **Faster on large projects**: common operations (listing tasks, loading
  session context, saving documents, syncing a verification matrix) stay
  fast even on projects with thousands of requirements and hundreds of
  tasks, thanks to per-request caching and differential updates instead of
  full-project rescans.
- **`handoff_doc_req_import`** now auto-generates a verification matrix when
  a document doesn't have one yet, and places every imported item under its
  proper section instead of a single catch-all bucket — imported
  requirements are immediately linkable from a task.
- **`handoff_doc_req_list`** sorts stable IDs in natural order (`FR-2` before
  `FR-10`) instead of lexicographic order.
- **`.handoff/docs/_requirements_summary.json`** is now written as compact
  (unformatted) JSON with an input fingerprint used to detect staleness
  after external edits, is deleted entirely once a project has no
  requirement items left, and excludes V-model verification-only items
  (`category: "check"`) from requirement counts (they still appear in the
  full item list).
- **V-model guidance consolidated into one skill**: `skills/handoff-trace/`
  is the single place covering layers, profiles, body notation, links/
  baselines, suspect/reverify, the `trace_*` tool family, and the V-model
  templates — `skills/handoff-docs/`'s former "V-model Layer Documents"
  section is now a short pointer to it. The `/session-loop` and
  `/research-loop` commands now drive a project's requirement traceability
  through this consolidated tool family: one `handoff_trace_slice` call per
  task for context, one `handoff_trace_update` call per task to record a
  developer's reported progress, and one `handoff_trace_ingest` call per
  session for a whole test run — replacing the previous `update_task` →
  `set_dev_stage` → `set_refs` (×2) → `req_scan` → `req_status` sequence for
  any project using layer documents. The `cargo test --format json` example
  in the test-sync guidance was also corrected (that flag does not exist on
  stable — see the skill for the actual unstable-flag form, and the
  recommended `cargo nextest run` + JUnit alternative).

### Fixed
- **`handoff_doc_verify(action="check"/"check_all")` on a layer document now
  warns that it does not feed layer aggregation**: on a layer document, the
  V-model `approval` state is derived from each item's `SubItem.status`
  (`verified` -> `approved`, otherwise `draft`), not from the legacy
  `VerificationItem.status` these two actions mutate. The actions still run
  (unchanged, for back-compat), but a caller relying on the old API to drive
  layer approval would previously see no error and no effect; now the
  response's `warnings` says so explicitly.
- **`handoff_list_tasks`'s `priority_filter` and `label_filter` now work**:
  they previously matched no task at all, so a filtered list always came
  back empty.
- **Cross-document `refines`/`verifies` baselines on a fresh project**:
  `handoff_trace_report`/`handoff_trace_slice`/`handoff_trace_suspect`'s
  first-run resync of a project whose layer documents had never been saved
  through `handoff_doc_save` (e.g. right after cloning a repository) could
  leave every link between two such documents permanently unbaselined
  instead of recording a real baseline, so later editing the upstream
  document never surfaced the expected `handoff_trace_suspect` link suspect.
  Links already left unbaselined this way can be recorded with
  `handoff_trace_suspect(action="baseline")`.
- **Cross-document baseline against an upstream item added by a direct body
  edit**: `handoff_trace_record` and a single `handoff_doc_save`/
  `handoff_doc_update_section` call could leave a new downstream reference
  unbaselined when the upstream item it points to was added to a *different*
  document by a direct `.md` edit that document had not otherwise been
  resynced since — ownership used to be decided from that document's stored
  verification matrix (which simply didn't have the new item yet), even
  though parsing its current body would have found it immediately.
- **`handoff_trace_suspect(action="list"|"baseline" with dry_run=true)`
  now detects a suspect introduced by a direct `.md` edit of a layer document
  in the same call** (resynced in memory only, never written to disk) instead
  of only after some other write-classified tool happened to run first.
- **`handoff_doc_verify(action="link_task")` diffs against the task side's
  own links, not only the SubItem's possibly-drifted `task_ids`**: it now
  reads current linkage from each task's own `task_links` (the source of
  truth), scoped to this call's own `doc_id` and unioned with the SubItem's
  own `task_ids`, before computing what to add/remove. `link_task(task_ids=
  [])` reliably clears a stale task-side link even when `SubItem.task_ids`
  never recorded it (or still names a task that was since deleted), and
  linking a `stable_id` that also exists, unrelated, in a different document
  no longer drops that other document's own link to it.
- **`handoff_doc_verify(action="link_task")` now links to its own `doc_id`
  even when the `stable_id` also exists in a different document**: a
  cross-document `stable_id` collision used to make `link_task` refuse the
  link as "ambiguous" (the same whole-corpus guard
  `handoff_update_task(requirement_ids=...)` needs, since it has no document
  of its own to disambiguate with) even though `link_task` already knows
  exactly which document's item it means.
- **`handoff_trace_lint`'s `rules` filter now rejects a non-array value**
  (a string, object, etc.) instead of silently treating it the same as
  omitting `rules` entirely and running every rule — a wrong-shaped `rules`
  argument from a raw JSON-RPC caller could previously look like a clean run
  with no findings.

### Migrating an existing project from the V-model's first release

If your project already used `layer`/`trace_profile`/`handoff_trace_*` before
this release, nothing breaks on upgrade — every new field above is additive
and optional. To pick up the new suspect-tracking baselines cleanly:

1. Call any of `handoff_doc_save`, `handoff_trace_report`, or
   `handoff_trace_slice` once against the project (any one of them resyncs
   every layer document that predates this release and fills in the new
   per-item fields). This does not change any existing link's suspect state.
2. Run `handoff_trace_suspect(action="baseline", dry_run=true)` to see how
   many existing `refines`/`verifies` references have no recorded baseline
   yet (pre-existing links are never backfilled silently — this is a
   read-only preview of what the next step would do).
3. Run `handoff_trace_suspect(action="baseline", dry_run=false)` to record
   the current state of those references as their baseline. From this point
   on, editing an upstream requirement or spec makes its downstream
   references show up as suspect, and `handoff_trace_lint`'s `unbaselined`
   finding disappears for the links just baselined.

If more than one `handoff-mcp` binary version is in use against the same
`.handoff/` directory at once (e.g. two worktrees, one not yet upgraded), the
older binary's writes can drop the newer fields (`def_hash`, suspect
baselines, and the acceptance-criteria-derived verification items) from a
layer document it rewrites. The current binary detects and resyncs this
automatically (the dropped fields come back), but a dropped baseline is
never silently restored — the affected link becomes `unbaselined` again
(reported by `handoff_trace_lint`, never flagged as a false suspect) until
step 3 above is run again. Upgrade every worktree's binary before relying on
suspect tracking.

## [0.36.0] — 2026-09-26

### Added
- **Requirements traceability**: requirement items in a document's verification
  matrix now have a stable ID, priority (P0–P3), development stage
  (`not_started` / `in_progress` / `implemented` / `tested` / `verified`),
  implementation and test references, and linked tasks.
- **New tools**: `handoff_doc_req_status` (progress across documents by status,
  priority and category, with coverage), `handoff_doc_req_list` (filter, sort
  and page individual requirements), `handoff_doc_req_import` (build requirement
  items from a Markdown requirement tree, with priorities from a gap-analysis
  table; dry-run by default), `handoff_doc_req_scan` (suggest code/test
  references from requirement IDs found in source files),
  `handoff_doc_req_impact` (requirements affected by changed files or the git
  diff) and `handoff_doc_req_test_sync` (record `cargo test` results against
  requirements).
- **`handoff_doc_verify` actions**: `add_item`, `set_dev_stage`,
  `set_priority`, `link_task`, `backfill_stable_ids`, and `set_refs` for a
  single requirement item.
- **`handoff_update_task(requirement_ids)`**: link a task to requirements by
  stable ID. Links are kept on both the task and the requirement; removing an
  ID from the list removes the link.
- **Automatic development stage**: when a task's status changes, the stage of
  its linked requirements follows (for example, all linked tasks done →
  `implemented`).
- **`.handoff/docs/_requirements_summary.json`**: kept up to date after every
  requirement change, including per-task coverage and the full item list, so
  the VS Code extension can show requirements without reading every document.
- **`handoff_doc_save` metadata-only update**: pass `doc_id` without a body to
  change tags, linked tasks or `auto_inject` without rewriting the document.
- **Session-loop skills**: developers report the requirements they addressed,
  and the session manager, tester and reviewer update and check requirement
  state.

### Changed
- Requirement stable IDs use known prefixes (FR, NFR, REQ, UC, …) to produce
  short IDs such as `C01-FR-001`.
- Requirement coverage in the summary is computed from the development stage.

### Fixed
- Task links to several requirements in the same document are no longer
  collapsed into one.
- Removing a task from a requirement also removes the reverse link on the task.

## [0.35.1] — 2026-08-25

### Fixed
- **session-loop skill**: split multi-WT steps (1b–1d, 5-wt, 9, 10) into a
  separate `session-loop-multi-wt.md` file, reducing the core skill from 1173
  to 463 lines. The previous size caused hallucinated execution — Claude
  reported "Workflow launched" without calling any tool. Multi-WT file is loaded
  on demand via `Skill(handoff-task-loop:session-loop-multi-wt)` when
  `auto_assign=true`.

### Changed
- **CLAUDE.md template**: reduced to a minimal pointer — declares handoff-mcp
  usage and defers to the `handoff` skill for procedures. The full session
  lifecycle, timer, decisions, spec registration, and memory instructions are
  already in the skill; duplicating them in the template was unnecessary.
- **README**: replaced inline recommended CLAUDE.md code block with a link to
  the template file.

## [0.35.0] — 2026-08-22

### Added
- **Session scope auto-detection**: `SessionData` gains `agent_id`, `worktree`,
  and `scope` fields. Scope (`primary`/`worktree`/`ephemeral`) is auto-detected
  from the git worktree relationship — never a caller parameter. Worktree
  sessions auto-parent to the primary's active session.
- **`handoff_overview` tool**: single-project cross-worktree view showing
  registered agents, a task×agent claim matrix, worktree×branch×session
  mapping, and summary statistics.
- **`handoff_reclaim_task` tool**: admin operation to force-release a lease
  regardless of ownership. Records `task.reclaimed` in `events.jsonl`.
- **Advisory conflict notification**: `TaskData` gains a `scope_paths` field.
  `handoff_claim_task` detects overlapping `scope_paths` with other active
  tasks and returns advisory warnings (`info` for directory containment,
  `warn` for exact file match).
- **`handoff_events` query tool**: filter events by `since`, `task_id`,
  `agent_id`, `event_type`, and `limit`. Additional event types:
  `session.created`, `session.closed`, `agent.registered`.
- **Auto-schedule agent awareness**: `handoff_auto_schedule` response now
  includes `agent_capacity` (claimed vs max-concurrent per agent) and
  `ready_tasks` (dependency-resolved todo tasks sorted by priority).
- **`[worktree.session_loop]` config section**: `auto_assign`,
  `merge_strategy`, `max_concurrent_wts`, `auto_cleanup` settings for
  multi-WT session-loop orchestration, with `serde(default)` backward compat.
- **session-loop multi-WT orchestration** (plugin-task-loop): Steps 1b/1c/1d
  (functional grouping, user approval, WT lifecycle), Step 5-wt (parallel
  subagent execution via `EnterWorktree`), Step 9 (merge orchestration with
  rebase/merge/squash strategies), Step 10 (WT cleanup). Gated on
  `auto_assign = true`; default `false` preserves existing behavior.

### Changed
- `handoff_list_sessions` response includes `scope`, `agent_id`, and
  `worktree` fields when present.
- `handoff_get_task` response includes `scope_paths` when non-empty.
- `handoff_auto_schedule` response includes `agent_capacity` and
  `ready_tasks` sections.

## [0.34.0] — 2026-08-21

### Added
- **Multi-worktree shared storage**: secondary git worktrees automatically
  detect the primary worktree's `.handoff/` and create a symlink to share
  task, session, memory, and document state across all worktrees.
- **Task claim/release with lease-based locking**: `handoff_claim_task` and
  `handoff_release_task` tools provide exclusive task ownership via flock-guarded
  leases (default 30-minute TTL, auto-extended on `handoff_update_task`).
- **Agent registration**: `handoff_load_context` auto-registers agents in
  `.handoff/agents/`, with heartbeat tracking, status classification
  (active/stale/disconnected), and 7-day GC for disconnected agents.
- **`handoff_list_agents` tool**: query registered agents with status filtering
  and optional claimed-task listing.
- **Event log**: `.handoff/events.jsonl` records `task.claimed`, `task.released`,
  and `task.expired` events for audit and debugging.
- **Expired lease auto-recovery**: lazy scan on target operations (load_context,
  claim, release, dashboard, list_tasks) detects expired leases and reverts
  tasks to `todo`.
- **Dashboard agent info**: `handoff_dashboard` shows per-task claim state
  (claimed_by, lease_remaining), stale/expired warnings, and an agents section.
- **`handoff_get_task` lock visibility**: response now includes the `lock` field
  (null when unclaimed).
- **Version marker**: `.handoff/version` written on init, checked on
  load_context with a warning when binary and marker versions differ.
- **Config `[worktree]` section**: optional `handoff_root` override and
  `auto_link` toggle, backward-compatible via `serde(default)`.
- **Advisory warnings**: `handoff_update_task` warns (but does not block) when
  updating a task claimed by a different agent.

### Changed
- **HandlerContext refactor**: all 46 MCP handlers now receive a shared
  `HandlerContext { agent_id, project_dir, handoff_dir }` instead of
  each handler resolving paths independently.
- **`update_task` flock protection**: the read-modify-write cycle in
  `handle_update` is now flock-guarded, preventing lost updates against
  concurrent claim/release operations.

### Fixed
- **Submodule misdetection**: `detect_worktree` now checks
  `--show-superproject-working-tree` to avoid misclassifying git submodules
  as linked worktrees.
- **Agent file collision**: `read_agent` validates the deserialized `agent_id`
  against the requested ID, preventing filename-sanitization collisions.
- **Warning overwrite**: `handoff_load_context` accumulates version-mismatch
  and session-not-found warnings instead of the latter silently replacing
  the former.
- **GIT_DIR interference**: `detect_worktree` and worktree tests clear
  `GIT_DIR`/`GIT_WORK_TREE`/`GIT_INDEX_FILE` to avoid interference from
  parent git processes (e.g. pre-commit hooks).

## [0.33.0] — 2026-08-11

### Added
- **Cross-lingual semantic memory search**: memory queries now blend BM25 lexical
  scores with semantic cosine similarity from a bundled 607 KB embedding model
  (lexsim 0.8, 585M-pair trained). English memories are retrievable via Japanese
  queries and vice versa when a shared anchor term is present.
- **Hybrid near-duplicate detection**: `memory_save` uses `hybrid_jaccard`
  (lexical + semantic) instead of pure Jaccard for near-duplicate conflict
  detection, and `memory_cleanup` uses pre-computed embeddings for O(N)
  embedding + O(N²) dot-product clustering.
- **Semantic model accessor**: `semantic_model()` provides a process-wide
  `SemanticModelView` via `OnceLock`, parsed once from the `include_bytes!`
  embedded model binary.

### Fixed
- **Document slug contract**: `handoff_doc_save` creation now requires an explicit,
  unique slug in both the tool schema and skill guidance, while updates retain the
  document's stored slug.
- **Session-loop response language**: `/session-loop` now follows an explicit user
  language or infers it from selected task titles and notes, applies it consistently
  to developer, tester, and reviewer roles, and validates safe language names/tags.
- **Node module-type warnings**: the npm wrapper and packaging scripts now use ESM,
  and the root package declares `"type": "module"`, avoiding Node's reparsing warning
  when running ESM workflow and Codex-adapter files directly.

## [0.31.2] — 2026-08-05

### Added
- **Owner-limited rework**: On tester/reviewer failure, only the developer(s)
  whose tasks have findings are re-launched. Previous reports from unaffected
  developers are preserved, eliminating redundant full-team restarts.
- **Stage telemetry**: Workflow results include `stage_telemetry[]` with per-agent
  invocation metadata (round, stage, role, model, effort, verdict, crash status).
- **Enhanced finding schema**: Findings now accept optional `affected_paths`,
  `repair_class`, `verification_commands`, and `doc_impacts` fields for structured
  repair routing.
- **Reviewer micro-fix**: `REVIEW_VERDICT_SCHEMA` accepts `repairs[]` for small
  self-fixes the reviewer applies with test evidence, avoiding a full rework round.
- **Micro-safe boundary enforcement**: `validateMicroSafe()` enforces file count
  limits and forbidden-path patterns (migrations, lockfiles, CI, auth) on reviewer
  self-repairs.
- **Finding closure states**: Four terminal states (`fixed`, `accepted_in_session`,
  `observed_out_of_scope`, `deferred_blocked`) with `classifyFindingClosure()`.
- **Follow-up creation gate**: `canCreateFollowup()` prevents deferring blocking
  findings, enforces a 2-per-session limit, and checks for duplicate tasks.
- **Session repairer agent**: `session-repairer` fixes individual findings with
  targeted verification, scoped to `affected_paths` only.
- **Doc reconciler agent**: `session-doc-reconciler` with audit (read-only) and
  apply (single-writer) modes, `DOC_IMPACT_SCHEMA` / `DOC_UPDATE_SCHEMA`, and
  safety rules preventing spec auto-justification.
- **Baseline fixture**: 64-run reference data (`baseline-fixture.js`) with
  `aggregateByRounds()` and `computeKPIs()` for comparing future optimizations
  against the pre-optimization baseline.
- **Documentation contract template**: CLAUDE.md template includes doc
  source-of-truth mapping, update rules, and AGENTS.md guidance for Codex agents.

### Fixed
- **Profile drift resolved**: `profile.js` documentation and `serialTurnsForProfile()`
  now correctly report `standard` as 2 serial turns (not 3) and `full` as
  `developer → tester → reviewer` (not `integrate ∥ review`), matching the actual
  serial execution in `session-execute.js`.

## [0.31.1] — 2026-08-01

### Fixed
- **Task Loop reviewer/tester no longer raise new categories of findings on
  later review rounds.** The first review round must now surface every
  issue it can find; later rounds only verify prior findings and catch
  problems introduced by rework, so requirements no longer shift on later
  rounds after developers thought they were done.
- **Removed the escalation handoff-write requirement that could leave a
  non-converging session stuck.** If a session still has unresolved review
  findings after the maximum number of rounds, it now completes and files
  one backlog task per unresolved finding (with a linked document describing
  the problem and a recommended fix) instead of requiring a write the
  reviewer could not always perform.

## [0.31.0] — 2026-08-01

### Added
- **`handoff_get_task` accepts an opt-in `include_dependents` flag** that
  populates the response's `dependents` field (`null` when omitted) — tasks
  elsewhere in the project that list this task in their own dependencies,
  each with its own notes and done criteria. Lets a reviewer confirm whether
  a piece of work that looks unconnected is actually wired up by a later,
  already-planned task, instead of guessing from the task's description alone.

### Changed
- **Task Loop reviewer/tester agents no longer flag deferred wiring as a
  defect on faith.** When a piece of a task looks unwired, the agents now
  check for a real downstream task and design doc that both name it as
  intentionally deferred before downgrading the finding — and still treat it
  as a defect if that confirmation is missing. When the staging is legitimate
  but nobody wrote it down, the reviewer records the missing note itself
  instead of only flagging it.

## [0.30.0] — 2026-07-30

### Added
- **Opt-in Codex execution adapter for `/session-loop`** — a standalone
  building block that lets a single agent call in the session-loop Workflow
  be routed through the Codex CLI instead of a Claude subagent, when
  explicitly requested. Not yet wired into the default session-loop path; the
  default remains Claude subagents for every role.

## [0.29.0] — 2026-07-29

### Added
- **Codex-native Handoff Task Loop plugin** — install
  `handoff-task-loop-codex` and explicitly invoke `$handoff-session-loop` to
  coordinate ready Handoff tasks through Codex developer, tester, and reviewer
  stages. The plugin ships role templates, marketplace installation guidance,
  clean-profile installation coverage, and remains independent from Claude
  Code's `/session-loop` implementation.
- **Non-interactive Task Loop guard** — the Codex Task Loop documents the
  Handoff MCP write-approval requirement before a `codex exec` run transitions
  task state.

## [0.28.1] — 2026-07-29

### Fixed
- **`handoff-task-loop`'s `/session-loop` now keeps task state current while a
  session runs**, instead of only at the very end. Tasks move to `in_progress`
  before work starts, `done_criteria` are checked off as developer reports come
  in (even on a failed round), issues discovered during implementation are
  filed as new tasks more reliably, and durable design findings are recorded to
  project docs/memory on the normal success path (previously only on reviewer
  escalation).

## [0.28.0] — 2026-07-25

### Added
- **Codex CLI memory auto-injection hook** — relevant project memories are now
  injected into every Codex turn, matching the behavior the
  `handoff-mcp-hooks` plugin provides in Claude Code. See
  `plugin-hooks/codex/README.md` to install it.

  Codex does not support the `mcp_tool` hook type that the Claude Code hooks
  use, so this ships as a `command` hook that calls `handoff-mcp memory query`.
  Two setup details are easy to miss: the hook path must be **absolute**, and
  Codex **silently skips hooks you have not trusted** — approve it via `/hooks`
  in the TUI, or pass `--dangerously-bypass-hook-trust` for non-interactive
  runs.
- **Agent Plugins standard packaging** — the plugin now ships `plugin.json` and
  `mcp.json` conforming to the [Agent Plugins](https://agent-plugins.org)
  1.0.0 manifest schemas, alongside the existing `.claude-plugin/` manifest.
  Claude Code and Codex CLI installs are unaffected.
- **CLI `--` end-of-options marker** — write `--text -- "$value"` to pass a
  value that itself begins with `--`.

### Fixed
- **CLI values starting with `--` are no longer dropped** — `handoff-mcp memory
  query --text "--force is not working"` previously parsed the text as a flag
  and searched for nothing, returning no results with no error. Any flag value
  beginning with `--` was affected; pass such values after `--`.

## [0.27.0] — 2026-07-25

### Added
- **Prebuilt binaries on npm** — `npm install -g handoff-mcp-server` no longer
  requires a Rust toolchain, a C++ linker, or any compilation. The matching
  binary for your platform is downloaded directly. Prebuilt for Linux, macOS,
  and Windows on both x64 and arm64; see the README "Platform support" table.
  For platforms outside that list (musl/Alpine, FreeBSD, glibc older than
  2.35), use `cargo install handoff-mcp`, or point the npm wrapper at your own
  build with `HANDOFF_MCP_BINARY_PATH`.
- **Windows support** — `npm install -g handoff-mcp-server` now works on
  Windows, which previously failed with `EBADPLATFORM`. Linux, macOS, and WSL
  are unaffected.
- **Codex CLI support** — the plugin now works with both Claude Code and
  Codex CLI. Each skill includes `agents/openai.yaml` with Codex UI metadata
  (`display_name`, `short_description`, `default_prompt`) and an MCP tool
  dependency declaration.
- **`plugin/AGENTS.md`** — session handoff instructions template for Codex
  users. Copy into `~/.codex/AGENTS.md` or a project `AGENTS.md` to enable
  automatic session management behavior.

### Fixed
- **Installs no longer break under npm v12** — npm v12 disables package install
  scripts by default, which left `npm install handoff-mcp-server` reporting
  success while the CLI failed with "binary not found". Installation now runs
  no scripts at all, so nothing is left to be skipped. Installing with
  `--omit=optional` still skips the binary, but now reports the cause instead
  of failing silently.
- **`~/` paths in `config.toml` on Windows** — `scan_dirs` entries starting
  with `~/` were left unexpanded because only the POSIX `HOME` variable was
  consulted, so `handoff_dashboard` and `handoff_refer` silently skipped every
  configured directory. `USERPROFILE` is now used as a fallback, and `~\` is
  accepted alongside `~/`.
- **Concurrent writes to the same `.handoff/` file** — two threads writing
  simultaneously could pick the same temporary filename and corrupt each
  other's data. Temporary names are now unique per write.
- **Transient write failures on Windows** — saving a task or session while the
  VSCode extension had the file open could fail with a permission error. The
  write is now retried briefly.

### Changed
- **Plugin README** updated to document Codex CLI compatibility and
  `AGENTS.md` setup instructions.
- **Lefthook `plugin-skills-sync` glob** now includes `*.yaml` files, so
  `agents/openai.yaml` additions are caught by the pre-commit sync check.

## [0.25.1] — 2026-07-21

### Fixed
- **Source build on platforms without prebuilt binaries** — `templates/`
  directory was missing from the npm package `files` list, causing
  `cargo build` to fail with a missing `include_str!` target on
  platforms like aarch64 Linux where no prebuilt binary is available.

## [0.25.0] — 2026-07-19

### Added
- **Document storage migrated to YAML frontmatter single-file format** —
  metadata and content now live in one `.md` file per document, replacing
  the previous split JSON+content model. Includes automated migration.
- **`doc_update_section` tool** — update a single section of a managed document
  by heading path, with batch `doc_verify` support.
- **E2E migration tests** — comprehensive test suite covering the frontmatter
  migration path and document tool reference in SKILL.md.
- **Verification Matrix v2** — sub-items, freeform items, and checklist output
  for structured review tracking via `handoff_doc_verify`.
- **`suggest_refs` action** — scan project source files and suggest relevant
  cross-references for a document heading.
- **`verify_status` action** — report per-criterion verification progress.
- **`checklist` action** — output a markdown checklist from the verification
  matrix.

### Fixed
- **`read_config` now accepts weekday names in `closed_weekdays`** — VSCode
  extension writes `["sun", "sat"]` but the serde deserializer expected
  `Vec<u32>`. A custom deserializer now normalizes strings, integers, and
  mixed arrays.

## [0.24.10] — 2026-07-18

### Fixed
- **`read_config` now accepts weekday names in `closed_weekdays`** — VSCode
  extension writes `["sun", "sat"]` but the serde deserializer expected
  `Vec<u32>`, breaking all tools that call `read_config` (hooks, load_context,
  save_context, metrics, timer). A custom deserializer now normalizes strings,
  integers, and mixed arrays to `Vec<u32>`.
- **Deduplicated `weekday_to_num`** — consolidated three identical copies
  (capacity.rs, auto_schedule.rs) into a single shared function in
  `storage::config`.

## [0.24.9] — 2026-07-18

### Changed
- **Doc-side keyword TF boost via `build_weighted_tokens`** — keywords now get
  explicit weight 2.0 through `Corpus::build_weighted_tokens` instead of the
  previous 2x text-concatenation hack. Same effective TF contribution, cleaner
  API contract with lexsim.
- **BM25 relevance audit gates raised** — recall@5 gate 0.66 → 0.80, recall@1
  gate 0.50 → 0.55, reflecting lexsim 0.7.0's content-derived CL-CnG trigram
  restoration. Noise ceiling changed from exact 0.0 to ≤ 1.5 (measured max
  1.21, well below production `min_score` 2.0).

### Dependencies
- `lexsim` bumped from `>=0.6.0` to `>=0.7.0` for `Corpus::build_weighted_tokens`
  and content-derived trigram weighting.

## [0.24.8] — 2026-07-18

### Added
- **Relative threshold for memory injection** — new config key
  `memory_query_relative_threshold` (default 0.3). After ranking, candidates
  scoring below `top_score × threshold` are dropped, preventing low-relevance
  "tail noise" from riding a strong top hit.
- **Keywords missing warning** — `memory_query` results include a `warnings`
  array when any injected memory has no `keywords` field, nudging callers to
  add keywords for better match precision.
- **Noise-query false-positive audit** — new `weighted_bm25_noise_query_audit`
  test validates that filler/function-word-only prompts score exactly 0.0 under
  weighted BM25 (plain BM25 scores 5–15 for the same prompts).

### Changed
- **`memory_query_min_score` raised from 0.1 to 2.0** — the previous 0.1 was
  effectively no filter under weighted BM25. Real-corpus analysis (36 memories,
  16 queries) showed unrelated prompts injecting up to 9 memories; at 2.0 the
  false-positive rate drops substantially while all true positives survive
  (lowest measured relevant score: 3.3).
- **Zero-score documents are always excluded** — a BM25 score of exactly 0.0
  means no query term matched; such documents are now unconditionally filtered
  regardless of `min_score`.
- **BM25 relevance audit measures both scorers** — `bm25_relevance_audit` now
  reports plain (baseline) and weighted (production) recall/MRR side by side,
  with the production scorer gated at its measured level (recall@5 ≥ 0.66,
  recall@1 ≥ 0.50). Known gap documented: weighted recall@5 0.71 vs plain 0.88
  due to CL-CnG trigram zeroing; restore gates to 0.82/0.55 when lexsim ships
  content-derived trigram weighting.

### Dependencies
- `lexsim` lock updated 0.6.1 → 0.6.2 (でし stopword fix).

## [0.24.7] — 2026-07-17

### Changed
- **Memory and document search now uses weighted BM25** — all BM25 call sites
  (`memory_query`, `doc_query`, `doc_graph`) switched from `lexsim::Corpus::build`
  / `bm25_scores_tokens` to `Corpus::build_weighted` / `bm25_scores_weighted_tokens`.
  Japanese case particles (は/が/を/で/に/…) now boost the content words they
  mark, and stopwords + CL-CnG trigrams are excluded from corpus statistics.
  On the real project memory corpus (35 entries, 13-query eval set), MRR
  improved from 0.923 to 0.936; recall@5 dipped by 1 case (0.08) where five
  topically overlapping mutation-testing memories compete for the top-5 slots.
- **`memory_query_min_score` default lowered from 0.5 to 0.1** — weighted BM25
  scores are typically 0.25–0.4× the plain BM25 scale because stopword and
  trigram contributions are zeroed out. The previous 0.5 floor filtered out
  valid matches in small corpora. Existing `config.toml` overrides are
  unaffected (the default only applies when the key is absent).

### Dependencies
- `lexsim` bumped from `>=0.1.0` to `>=0.6.0` for the weighted BM25 API.

## [0.24.6] — 2026-07-17

### Fixed
- **`handoff_save_context` no longer overwrites accumulated session fields** —
  when updating an active session, fields not explicitly provided (decisions,
  handoff_notes, checklist, references, context_pointers) are now preserved.
  Previously, omitting these fields would silently replace them with empty
  defaults, losing data accumulated via `handoff_update_session`.
- **`handoff_update_session` no longer panics on multibyte text** — the note
  truncation for display messages now slices by character count instead of byte
  position, fixing a crash when `add_handoff_note` received Japanese or other
  multibyte UTF-8 text longer than 60 bytes.

## [0.24.5] — 2026-07-16

### Added
- **`--global` flag for `handoff-mcp setup`** — writes the handoff MCP server
  entry to `~/.claude/settings.json` `mcpServers` instead of the project-local
  `.mcp.json`. Works with `--check`, `--uninstall`, and `--mcp-json`.
- **CLAUDE.md template injection** — `handoff-mcp setup` now appends a
  "Session Handoff" section to the project's `CLAUDE.md` with session lifecycle
  instructions. Skips if the section already exists. Interactive by default;
  `-y` to auto-accept.
- **`--force` flag** — replaces an existing `## Session Handoff` section in
  `CLAUDE.md` with the latest template. Other sections are preserved.
- **`--check` now reports CLAUDE.md status** in addition to hooks and MCP config.

### Changed
- CLAUDE.md template text is loaded from `templates/claude-md-section.md`
  (external file, embedded at compile time via `include_str!`).

## [0.24.4] — 2026-07-16

### Fixed
- **`--mcp-json` no longer installs hooks** — the flag now only touches
  `.mcp.json` as intended, without falling through to the full hook install.

## [0.24.3] — 2026-07-16

### Added
- **`handoff-mcp setup` now configures `.mcp.json`** — adds a `handoff` server
  entry to the project's `.mcp.json` (required for hooks to connect). Interactive
  by default; use `-y` / `--yes` to skip prompts, or `--mcp-json` to only add the
  `.mcp.json` entry without touching hooks. `--check` now reports `.mcp.json`
  status too.

## [0.24.2] — 2026-07-16

### Fixed
- **Hooks plugin: reverted v0.24.1 server name change** — the scoped name
  `plugin:handoff-mcp:handoff` does not work either; Claude Code hooks cannot
  connect to plugin-provided MCP servers at all (platform limitation). Reverted
  hooks back to `"server": "handoff"` (bare name) which works when the project's
  `.mcp.json` defines a `handoff` server entry.

### Changed
- **README: hooks setup instructions** — documented that the hooks plugin
  requires a `handoff` entry in the project `.mcp.json` to function. Without it,
  hooks show "not connected" errors.

## [0.24.1] — 2026-07-16

### Fixed
- **Hooks plugin: MCP server name resolution** — `handoff-mcp-hooks` referenced
  the MCP server as `"handoff"` (bare name), which only resolves when a project
  `.mcp.json` defines that name. Plugin-only installs (npm + marketplace, no
  `.mcp.json`) saw two "not connected" errors on every prompt because the plugin
  server is scoped as `plugin:handoff-mcp:handoff`. All four hook entries now use
  the full scoped name.

## [0.24.0] — 2026-07-13

### Added
- **`append_body` parameter on `handoff_doc_save`** — append new sections to an
  existing document without rewriting the entire body. Includes a `separator`
  parameter (default `"\n\n"`). Mutually exclusive with `body`; requires `doc_id`.
- **Soft h1 heading warning** — `handoff_doc_save` now includes a non-blocking
  warning in `warnings[]` when the saved body does not start with a level-1
  heading (`# ...`). The save itself is never rejected.

### Changed
- **`handoff_doc_save` description rewritten** — now explicitly guides callers to
  save complete documents (one doc = one Markdown file starting with `# Title`),
  group related content into a single document, and use `append_body` for
  incremental additions.
- **`handoff_doc_import` description rewritten** — emphasises that each source
  file becomes one document; callers should not pre-split files.
- **`body` is no longer in the `required` array** of `handoff_doc_save`'s schema
  — validation moved to the handler (either `body` or `append_body` is required).

## [0.23.0] — 2026-07-13

### Added
- **`handoff_task_checklist` tool** — unified readiness view combining a task's
  `done_criteria` with verification progress from linked documents. Two actions:
  `view` shows the combined checklist; `generate` auto-creates `done_criteria`
  from a linked spec's sections.

### Changed
- **`estimate_hours` rule relaxed for `todo` status** — leaf tasks in `todo` no
  longer require `schedule.estimate_hours`. The estimate is enforced when moving
  to `in_progress`, `review`, or `done`. This unblocks the natural parent-first
  creation workflow where the parent is created before its children exist.

## [0.22.1] — 2026-07-13

### Added
- **`handoff_doc_graph` tool** — returns all managed documents as a graph with
  nodes, edges (explicit parent/child and related links, plus implicit
  shared-task and shared-scope connections), layers grouped by `doc_type`, and
  optional per-document verification progress.
- **`handoff_doc_trace` tool** — traces a document's lineage chain up, down, or
  both directions, following related-doc detours, reporting multi-child fork
  branches, and detecting cycles.

## [0.22.0] — 2026-07-12

### Changed
- **session-loop v2: 3-stage serial architecture** — the `session-execute`
  workflow now runs implement → test → review as three sequential stages in a
  single loop, replacing the nested inner-loop + verify-rework-loop structure.
  Scoped testers are removed; a single tester handles both per-task adversarial
  verification and whole-project integration testing. Reduces agent spawns from
  up to 26 (2 tasks, worst case) to 8, and drops `standard` profile from 3 to 2
  serial turns.
- **`test_assignments` arg deprecated** — the workflow ignores it for backward
  compatibility but no longer uses scoped testers. Remove it from your session
  manager calls.
- **`tester_model` arg deprecated** — use `integration_tester_model` instead.
- **`max_review_rounds` arg deprecated** — the single `max_rounds` controls the
  entire loop (implement → test → review = 1 round).

## [0.21.0] — 2026-07-12

### Added
- **`handoff_doc_verify` tool** — attach a verification matrix to any managed
  document. Each section heading becomes a verification item that can be checked,
  skipped, or flagged with notes and code references. Call with `action: "check"`
  to mark items, `action: "sync"` to reconcile items with current section
  headings after a document edit, or `action: "reset"` to clear all checks.
- **`handoff_doc_verify_status` tool** — query the verification state of a
  document: total items, checked/unchecked/skipped counts, and per-item detail.
  Returns a progress summary without modifying state.

### Changed
- **Breaking — document storage migrated to v5 slug-based 2-file layout.**
  Documents are now stored as `_doc.<slug>.json` (metadata) +
  `_frag.<slug>.md` (full markdown body) instead of per-section fragment files.
  Existing v4 documents are migrated automatically on first access — no manual
  action needed. The `doc_id` format is unchanged; only the on-disk layout
  changed.
- `doc_save` now accepts an optional `slug` parameter for human-readable
  filenames. When omitted, the slug is derived from the document title.
- `doc_reassemble` now works against the single-file markdown body, making
  drift detection faster and more reliable.
- `doc_query` corpus cache updated for the new storage layout.

## [0.20.0] — 2026-07-10

### Changed
- **Breaking — `handoff_import_context` now enforces the estimate
  requirement.** When `settings.require_estimate_hours` is on (the default),
  importing a leaf task in status `todo`, `in_progress`, `review`, or `done`
  without a `schedule.estimate_hours` is now rejected, exactly as
  `handoff_update_task` already rejected it. Previously import wrote such tasks
  straight to disk, so a bulk import was a way around the rule. Parent tasks
  (any task with `children`) and the statuses `blocked` and `skipped` remain
  exempt. The whole payload is validated before anything is created, so a
  rejected import writes no tasks at all — including the ones listed before the
  offending entry — and consumes no task IDs. The error names the offending task
  and shows a ready-to-send payload including its `title`, so a caller that
  forgot an estimate can resend in one retry. Imports of historical `done` tasks
  now need an estimate too; set `settings.require_estimate_hours = false` to
  import legacy data without one.
- **Breaking — `handoff_bulk_update_tasks` now enforces the estimate
  requirement.** When `settings.require_estimate_hours` is on (the default), an
  update that would leave a leaf task in status `todo`, `in_progress`, `review`,
  or `done` without a `schedule.estimate_hours` is now rejected, exactly as
  `handoff_update_task` already rejected it. Previously the bulk tool applied
  such an update, so a task could be moved out of `blocked`/`skipped` without
  ever supplying an estimate. Scripts that bulk-change status or dates on
  estimateless tasks will now see those updates fail. Supply
  `schedule.estimate_hours` in the same update to move a task into a status that
  requires one. Parent tasks (any task with children) and the statuses `blocked`
  and `skipped` remain exempt, and a rejection is reported per task in
  `errors[]` — the other updates in the batch still apply, and a rejected task
  is left untouched. The tool description and schema now state the rule, so a
  caller learns it before being rejected rather than after.
- **Breaking — `session-execute` no longer runs the reviewer by default.** The
  workflow takes a new `profile` argument choosing the pipeline depth:
  `express` (developer only, 1 serial agent turn), `standard` (developer →
  tester, 2 turns), or `full` (developer → tester → reviewer, 3 turns — the
  previous behavior). **Omitting `profile` now selects `standard`**, so an
  existing `/session-loop` invocation that passed no profile loses its review
  stage and finishes in two turns instead of three. Pass `profile: 'full'` to
  keep the old pipeline. `express` does not accept `test_assignments`, and an
  unrecognized profile is rejected rather than silently downgraded.
  The workflow result gained `profile` and `stages_run` so callers can tell how
  deep a `passed: true` actually goes; `/session-loop` documents the rules for
  choosing a profile and requires it to be confirmed with you before the run.
  The developer runs the project's quality gates under every profile — `express`
  drops the adversarial layers, not the gates.
- `session-execute` now fetches the session context **once** and injects it into
  every agent's prompt, instead of each developer, tester, and reviewer calling
  `handoff_load_context` themselves to read the same bytes. `/session-loop`
  passes its own step-0 context through the new `context.handoff_context`
  argument (inherited decisions, handoff notes, next actions, and optionally
  pre-fetched memories). Agents still fetch what depends on their own work:
  `handoff_get_task`, `handoff_memory_query`, and — reviewer only —
  `handoff_list_tasks`. **Agents now receive strictly more context than before**:
  `context.prev_session_summary` was previously accepted and then never shown to
  anyone, and `context.design_decisions` reached only the developer.
  A `handoff_load_context` response can be forwarded verbatim — decisions and
  handoff notes nested under `previous_session` are picked up from there, and
  keys the agents cannot use are ignored rather than pasted into the prompt.
- `session-execute` now sets each agent's reasoning effort from the profile
  rather than from a fixed `effort: high` on every agent. The `express`
  developer runs at `medium`; the tester and the reviewer stay at `high`, since
  they are the adversarial layers a deeper profile is paying for.
- On its final review-rework round the reviewer is no longer told both to write
  escalation context to handoff and to never call state-modifying handoff tools.
  The prohibition is lifted for exactly the two escalation writes
  (`handoff_save_context`, `handoff_memory_save`); task and session state remain
  the manager's.
- `session-execute`: `max_rounds` and `max_review_rounds` are now validated.
  A `0`, a negative number, or a non-number is rejected with a clear error.
  Previously `0` silently became the default, and a negative or non-numeric
  value made the loop body never execute — the session returned "not passed"
  having launched no agents at all, with nothing explaining why.
- `handoff_update_task` now advertises that `schedule.estimate_hours` is
  required for leaf tasks. The tool description, the `task` object, and the
  `estimate_hours` field itself all say so, and each names the exemptions
  (parent tasks, and tasks in status `blocked` or `skipped`). Previously the
  requirement was only enforced at call time, so a caller had to be rejected
  once before learning about it.
- When `handoff_update_task` does reject a task for a missing estimate, the
  error now names the offending task by id and title, lists the exemptions,
  and includes a ready-to-send JSON example that can be resent as-is. The
  example matches the rejected call: it carries `title` when creating a task
  and omits it when updating one.
- `handoff_bulk_update_tasks` schedule fields now carry descriptions
  explaining that omitted fields are preserved rather than cleared, and that
  `estimate_hours` takes raw human-effort hours.

### Fixed
- **`handoff_import_context` now rejects circular dependencies.** Previously an
  import could write tasks with self-dependencies or mutual cycles to disk,
  because `validate_dependencies` was never called. The handler now collects
  every task's projected ID and dependencies during the pre-validation pass,
  merges them into the on-disk dependency graph, and checks for cycles in one
  batch — so a cycle that lives entirely inside the payload or spans the payload
  and existing tasks is caught. Legitimate same-payload dependencies (e.g. task
  B depends on task A, both created in one import) continue to work. Dangling
  dependencies (pointing at a task that does not exist) are accepted, matching
  the behavior of `handoff_update_task`.
- **Installing the `handoff-mcp` plugin from the marketplace now delivers its
  skills.** The plugin advertised five skills (`handoff`, `handoff-load`,
  `handoff-memory`, `handoff-refer`, `handoff-import`) but shipped none of
  them, so `/plugin install` registered the MCP server without the skills that
  drive it. `claude plugin details handoff-mcp@handoff-mcp-marketplace` now
  reports `Skills (5)` instead of `Skills (0)`. Existing installs pick the
  skills up on `/plugin update handoff-mcp@handoff-mcp-marketplace` followed by
  a restart. The `handoff-task-loop` and `handoff-mcp-hooks` plugins were never
  affected.
- A `handoff_update_task` create that gets rejected — for a missing estimate,
  an invalid status, a bad priority, or an unknown dependency — no longer
  leaves an empty task directory behind. Previously the rejected task also
  consumed its auto-generated ID, so after two failed creates the next task
  that succeeded was numbered `t3` instead of `t1`.
- `session-execute`: a tester agent that crashed was counted as a pass, so a
  session could be approved with no verification behind it. Crashed, empty,
  and unparseable tester results now all fail the round.
- `session-execute`: the reviewer's own report template contains the line
  `**verdict**: APPROVE | REQUEST_CHANGES`, which the approval check matched —
  a session could self-approve. Testers and the reviewer are now called with a
  structured output schema, so the verdict is a typed field instead of text
  matched against prose.
- `session-execute`: bundled task IDs (`t1+t2`, the syntax documented in
  `/session-loop`) never received rework feedback, because the `+` was
  interpreted as a regular-expression quantifier. Task IDs are now escaped, and
  are matched whole so `t1` no longer steals the findings reported for `t12`.
- `session-execute`: a task that failed one round and passed the next kept
  receiving the old feedback — on the round it passed, its own passing report
  was fed back as "previous feedback" to fix. Rework notes are now re-derived
  each round and cleared for tasks that pass.
- `session-execute`: when a tester reports an overall failure without naming
  which task failed, every task now receives that failure text. Previously the
  rework round re-ran the developers with no feedback at all.
- `session-execute`: a session whose developer agent crashed reported
  `passed: true` despite no work having been done. A developer that returns no
  report now fails the session under every profile.

## [0.19.1] - 2026-07-08

### Changed
- Upgraded the lexical similarity engine to lexsim 0.4.0. Japanese memory
  text now segments into real words instead of character bigrams, improving
  `memory_query` relevance ranking and near-duplicate detection for
  Japanese-language memories.

## [0.19.0] - 2026-07-07

### Changed
- `session-execute` / `research-execute` workflows now validate required
  parameters (`tasks`, `facets`, etc.) at startup and throw a clear error
  message when any are missing. The message specifically notes that
  `resumeFromRunId` does not auto-inherit `args` from the previous run.
  `/session-loop` and `/research-loop` documentation updated with a
  resume-warning note.

### Fixed
- Removed the synchronous `handoff_memory_cleanup` hook from `SessionStart`
  — this was the confirmed trigger for VSCode hangs when many parallel
  sub-agents fired cleanup requests at the single-threaded stdio server
  simultaneously. `memory_cleanup` remains available for manual / CLI use.
- `handoff-mcp setup` now auto-detects and removes the legacy `SessionStart`
  cleanup hook from existing installs. `setup --check` warns if one is found.
- Added a per-request timeout (30s, configurable via
  `HANDOFF_MCP_REQUEST_TIMEOUT_SECS`) to the stdio server loop. On timeout,
  the server returns a JSON-RPC error (`-32603`) instead of hanging
  indefinitely.

## [0.18.7] - 2026-07-06

### Fixed
- `/session-loop` and `/research-loop` now correctly invoke their workflows
  with the `handoff-task-loop:` namespace prefix, fixing "Workflow not found"
  errors at runtime.

## [0.18.6] - 2026-07-06

### Fixed
- `handoff-mcp-hooks` plugin: removed `project_dir` and `session_id` from
  hook inputs — these `${...}` placeholders are not expanded in plugin
  `mcp_tool` hook inputs. The MCP server now reads `CLAUDE_PROJECT_DIR`
  from its process environment (set by Claude Code at server startup),
  so hooks no longer need to pass the project path explicitly.

## [0.18.5] - 2026-07-06

### Fixed
- `resolve_project_dir` now reads the `CLAUDE_PROJECT_DIR` environment variable
  (set by Claude Code on MCP server processes) as a fallback when the
  `project_dir` argument is missing or unexpanded. Fallback chain:
  `project_dir` argument → `CLAUDE_PROJECT_DIR` env var → current directory.
  Fixes hook-triggered `Invalid project path` errors when `${CLAUDE_PROJECT_DIR}`
  was not expanded in `mcp_tool` hook inputs.
- `handoff-mcp-hooks` plugin: removed `hooks` field from `plugin.json`
  (Claude Code auto-loads `hooks/hooks.json`; the explicit reference caused a
  duplicate-load error). Added proper wrapper structure and `matcher` fields
  to `hooks.json`.

## [0.18.4] - 2026-07-06

### Fixed
- `handoff-mcp-hooks` plugin hooks are now auto-loaded from `hooks/hooks.json`
  (the standard plugin convention). Removed the explicit `hooks` field from
  `plugin.json` which caused a duplicate-load error. Added proper wrapper
  structure (`{ "hooks": { ... } }`) and `matcher` fields to `hooks.json`.

## [0.18.3] - 2026-07-06

### Fixed
- `handoff-mcp-hooks` plugin still failed to load after the inline fix in
  0.18.2. Root cause: plugin hooks require an explicit `matcher` field on
  every matcher group (`"matcher": "*"` for catch-all). Added `matcher` to
  `UserPromptSubmit` and `SessionStart` entries.

## [0.18.2] - 2026-07-06

### Fixed
- `handoff-mcp-hooks` plugin failed to load because `plugin.json` referenced
  hooks via a file path string (`"./hooks/hooks.json"`). Claude Code expects
  the `hooks` field to be an inline object. Hooks are now inlined directly
  in `plugin.json`.

## [0.18.1] - 2026-07-06

### Added
- **Research loop** (`/research-loop`): New multi-agent workflow for technical
  investigation and specification authoring. Parallel investigators explore
  research facets, adversarial verifiers cross-check findings, an Opus-level
  director gates quality, and a drafter synthesizes verified evidence into
  specifications, technical reports, or decision documents. Includes iterative
  re-investigation (max 2 rounds) and revision loops with convergence
  obligations. New agents: `research-investigator`, `research-verifier`,
  `research-drafter`, `research-director`. New workflow: `research-execute`.

## [0.18.0] - 2026-07-06

### Added
- `handoff_dashboard` now scans `scan_dirs` recursively (previously only the
  immediate children were scanned), discovering nested `.handoff/` projects
  at any depth. New optional `max_depth` argument (defaults to the config's
  `dashboard.max_depth`, itself defaulting to `5`) caps the recursion depth;
  `exclude_patterns` (directory-name exact match) skips whole subtrees, e.g.
  `["node_modules"]`. Existing single-level scans are unaffected.
- `handoff_list_tasks` accepts `include_children` (default `false`). When
  `true`, it recursively scans `project_dir` for nested `.handoff/` child
  projects (e.g. sub-packages in a monorepo) and merges their tasks into the
  response. Each task in the merged tree gains `project_name`, `project_dir`,
  and `task_ref` fields; `task_ref` is a composite identifier
  (`{project_name}-{hash}:{id}`) unique across projects for display purposes.
  The original `id` is left unchanged so it stays directly usable with
  `handoff_get_task` / `handoff_update_task` (paired with the task's
  `project_dir`) and so `dependencies` entries keep resolving correctly.
- `handoff_load_context` now always returns a `child_projects` array
  describing nested `.handoff/` projects discovered under `project_dir`
  (empty array when there are none). Each entry includes `name`, `dir`,
  `task_count`, and `status_summary`.

## [0.17.3] - 2026-07-05

### Fixed
- Task-loop workflow agents failed to launch with "agent type not found"
  error. Plugin-scoped agent types now use fully qualified names
  (`handoff-task-loop:session-developer`, etc.).

## [0.17.2] - 2026-07-04

### Changed
- Task-loop workflow: review now runs once after all tests pass instead of
  every rework round. Test failures trigger an inner rework loop (up to 3
  rounds); the reviewer only sees the final result. If the reviewer requests
  changes, up to 2 review-rework rounds run before escalating unresolved
  issues to the handoff session context for the next session.
- Task-loop agents (developer, tester) can now read handoff context
  (previous session decisions, project memory) for better cross-session
  awareness. The reviewer can additionally write escalation context when
  review rework is exhausted.
- Task-loop model defaults: developers and testers always use Sonnet.
  Removed automatic Opus upgrade for high-complexity tasks.

### Fixed
- `project_dir` parameter now falls back to the current working directory
  when it arrives as an empty string or an unexpanded template variable
  (e.g. `${CLAUDE_PROJECT_DIR}`). Previously this caused an "Invalid
  project path:" error in hook-triggered tool calls.

## [0.17.1] - 2026-07-04

### Fixed
- Forked sessions (`handoff_fork_session`) were immediately deleted by
  `enforce_history_limit` when closed via `handoff_save_context`. The
  session file was written with an all-zeros timestamp prefix, causing it
  to sort as the oldest entry and be pruned on the next close.
- Memory auto-injection hooks used `${cwd}` for the project directory,
  which broke when Claude Code changed its working directory. Now uses
  `${CLAUDE_PROJECT_DIR}` (stable project root). Run `handoff-mcp setup`
  to update existing hook installations.

## [0.17.0] - 2026-07-04

### Added
- Multi-session support: multiple active sessions can coexist in a single
  project (`multi_session = true`, default for new projects).
  - `handoff_fork_session`: fork a new session from an existing one,
    inheriting decisions, context_pointers, references, and handoff_notes.
    Sets `parent_session_id` for timeline tracking.
  - `handoff_merge_sessions`: merge multiple sessions into one, combining
    decisions and notes with duplicate-decision conflict detection.
  - `handoff_list_sessions`: new `timeline` filter and `include_children`
    option for visualizing session branching.
  - `handoff_load_context` / `handoff_save_context`: `session_id` parameter
    for targeting a specific active session; `timeline`, `label`, and
    `related_task_ids` fields on sessions.
  - Session switch via `pause_session_id` + `load_context(session_id)`.
- `notes_append` parameter on `handoff_update_task` and
  `handoff_bulk_update_tasks`: append text to existing task notes with a
  server-generated timestamp heading, avoiding the read-modify-write
  pattern that risks history loss. `notes` (replace) takes precedence
  when both are provided.

## [0.16.0] - 2026-07-02

### Added
- Claude Code plugin distribution: install handoff-mcp with `/plugin install`
  instead of manual MCP registration. The plugin bundles the MCP server
  definition and all 5 skills (handoff, handoff-load, handoff-memory,
  handoff-refer, handoff-import).
- Optional `handoff-mcp-hooks` plugin for automatic memory injection
  (disabled by default). Install and enable separately to inject project
  memories on every prompt and file edit. Disable anytime with
  `/plugin disable handoff-mcp-hooks`.
- Marketplace support: add `alphaelements/handoff-mcp` as a Claude Code
  marketplace to discover and install both plugins.

## [0.15.1] - 2026-07-01

### Added
- `skills/handoff-memory/` skill: usage guide for the memory tools
  (`handoff_memory_save`, `handoff_memory_query`, `handoff_memory_delete`,
  `handoff_memory_cleanup`) covering save arguments, near-duplicate conflict
  handling, cleanup procedures, scope_paths best practices, and automatic
  injection hooks.

## [0.15.0] - 2026-06-30

### Added
- CLI API: all 37 MCP tools are now callable as shell commands via
  `handoff-mcp <group> <action> [--key value ...]`. Groups: `init`, `task`,
  `session`, `config`, `memory`, `referral`, `assignee`, `milestone`,
  `calendar`, `labels`, `project`, `metrics`, `capacity`, `schedule`,
  `dashboard`, `timer`. All output is JSON on stdout for programmatic
  consumption (e.g. `child_process.execFile` from a VSCode extension).
- Per-group `--help` (e.g. `handoff-mcp memory --help`) shows available
  actions and their flags.
- `--project-dir` global option works across all CLI commands.

## [0.14.1] - 2026-06-29

### Fixed
- Task ID resolution now works correctly for IDs containing hyphens
  (e.g. `m2-burst`, `feat-login`). Previously, `handoff_update_task`,
  `handoff_get_task`, `handoff_check_criterion`, `handoff_log_time`, and
  timer tools could not find tasks whose IDs contained hyphens, returning
  "does not exist" even though `handoff_list_tasks` listed them correctly.

### Changed
- "Task not found" errors now suggest similar task IDs when available,
  helping you correct typos without needing a separate `handoff_list_tasks`
  call.

## [0.14.0] - 2026-06-28

### Added
- Timer coordination tools: `handoff_timer_start`, `handoff_timer_stop`,
  `handoff_timer_get_time`. When the VSCode extension is running, timer
  operations are delegated to it via `.handoff/timer/requests/`. When the
  extension is absent, MCP runs a fallback internal timer and logs elapsed
  hours to `actual_hours` on stop.
- Timer config settings: `timer_provider` (`auto`/`vscode`/`mcp`/`off`),
  `timer_authority_ttl_secs` (heartbeat freshness TTL, default 30),
  `timer_idle_timeout_minutes` (fallback idle threshold, default 10).

## [0.13.1] - 2026-06-28

### Added
- `handoff-mcp setup` command — automatically installs Claude Code hooks for
  memory auto-injection into `~/.claude/settings.json`. No manual JSON editing
  needed. Subcommands: `--check` (show status), `--uninstall` (remove hooks).

### Changed
- Memory tool names now use the `handoff_` prefix for consistency with all other
  tools: `handoff_memory_save`, `handoff_memory_query`, `handoff_memory_delete`,
  `handoff_memory_cleanup` (previously `memory_save`, `memory_query`, etc.).

### Fixed
- Settings file writes are now atomic (temp-file + rename) to prevent corruption
  on crash.
- `serde_json` `preserve_order` feature enabled so `settings.json` key order is
  preserved across reads and writes.

## [0.13.0] - 2026-06-27

### Added
- Project memory: a per-project store of durable lessons that the AI can carry
  across sessions, with a multilingual (Japanese / English) similarity engine
  for de-duplication and relevance ranking. New tools:
  - `memory_save` — persist a memory (`text`, optional `kind`, `tags`,
    `scope_paths`). Exact duplicates are not rewritten; a near-duplicate is
    returned as a `conflict` with both bodies so the AI can merge it via
    `merge_into` (pass `force` to save it separately anyway).
  - `memory_query` — return the memories most relevant to the current prompt
    and/or edited files, ranked by relevance with a boost for memories scoped to
    the file being edited. When a `session_id` is supplied, a memory already
    surfaced this session is not repeated until it changes.
  - `memory_delete` — remove a memory by ID (or unique ID prefix).
  - `memory_cleanup` — housekeep the store (intended to run at session start).
    Silently merges exact-duplicate memories (lossless — the survivor inherits
    the union of the absorbed memories' tags, scope paths, and supersession
    history, the sum of their hit counts, and the latest reference time), then
    returns recommendations to act on: near-duplicate clusters (merge with
    `memory_save merge_into=…`) and stale memories not referenced for
    `stale_days` (consider `memory_delete`). Also garbage-collects old
    per-session injection sidecars. Parameters: `apply_exact_merges`
    (default true), `stale_days` (default 60).
- New settings (all settable via `handoff_update_config`, all with safe
  defaults so existing projects need no change):
  - `settings.memory_enabled` (default true) — master switch; when false, all
    four memory tools return a benign empty (disabled) result and write nothing.
  - `settings.memory_dup_threshold` (default 0.72) — similarity at/above which
    `memory_save` treats a save as a near-duplicate conflict, and `memory_cleanup`
    groups a near-duplicate cluster.
  - `settings.memory_query_min_score` (default 0.5) — relevance floor below which
    `memory_query` does not return a memory.
  - `settings.memory_query_limit` (default 5) — maximum memories per query.
  - `settings.memory_stale_days` (default 60) — age at which `memory_cleanup`
    flags an unreferenced memory as stale.
  - `settings.memory_injected_gc_days` (default 14) — age at which `memory_cleanup`
    garbage-collects a per-session injection record.

## [0.12.0] - 2026-06-27

### Added
- `handoff_get_referral` tool: fetch the full body of a single incoming referral
  by ID (or unique ID prefix) — summary, details, suggested tasks with their
  done_criteria, priority, context, and status. Previously `handoff_list_referrals`
  returned only summaries, so referral details could not be read through the MCP.
- `handoff_get_metrics` now reports `ai_estimate_multiplier`,
  `total_adjusted_estimate_hours`, and a per-milestone `adjusted_estimate_hours`.
  The adjusted estimate is the raw human-effort estimate multiplied by the
  configurable AI-effort multiplier (default 0.2); raw estimates are unchanged.
- New settings: `settings.require_estimate_hours` (default true) and
  `settings.ai_estimate_multiplier` (default 0.2), settable via
  `handoff_update_config`.

### Changed
- `handoff_update_task` now requires `schedule.estimate_hours` (> 0) when
  creating or updating a leaf task in a non-`blocked`/`skipped` status. Parent
  tasks (with children) are exempt, and an estimate already on the task satisfies
  the requirement. Set `settings.require_estimate_hours = false` to opt out.
- `handoff_get_capacity` allocates AI-effort hours: a task's raw estimate is
  multiplied by `ai_estimate_multiplier` when distributing it across days
  (`remaining_hours`, being actual progress, is used as-is).

## [0.11.0] - 2026-06-24

GUI-MCP parity with the handoff-vscode v0.5 extension: every config.toml section
the GUI writes is now a typed model with dedicated MCP CRUD tools, and writes are
crash-safe.

### Added

- Team CRUD tools: `handoff_add_assignee`, `handoff_update_assignee`, `handoff_remove_assignee` (removal also unassigns the member from every task)
- Milestone CRUD tools: `handoff_list_milestones`, `handoff_add_milestone`, `handoff_update_milestone`, `handoff_remove_milestone`
- Project tools: `handoff_update_calendar` (work hours, closed days, `day_hours`, schedule_mode), `handoff_update_labels`, `handoff_start_project` (sets `started_at`, optionally shifts all task dates)
- `Config` model now covers `started_at`, `schedule_mode`, top-level `labels`, `[calendar]`, `[assignees.*]`, `[milestones.*]`, `[gantt_view]`, and `[effort_budget]` (all `serde(default)` for backward compatibility)
- `handoff_auto_schedule` records an applied-changes decision on the active session and returns the assignee capacity / calendar conditions it used; added an optional `start_date` anchor

### Changed

- `handoff_update_task`'s `schedule` field now **merges** instead of replacing: partial updates (e.g. milestone only) no longer wipe `actual_hours` / `remaining_hours`
- `handoff_auto_schedule` honors per-day capacity overrides (`calendar.day_hours`), e.g. a half-day Friday extends a task

### Fixed

- All handoff writes (tasks, config, sessions, referrals) are now atomic (temp file + fsync + rename), so a concurrent reader never sees a partially written file
- Task writes use optimistic concurrency control (`updated_at` check + retry), preventing lost updates when the VSCode extension writes the same task

## [0.8.0] - 2026-06-18

### Added

- Upsert mode for `handoff_update_task`: specifying a non-existent ID now creates a new task with that exact ID, enabling batch creation with pre-defined dependencies

### Changed

- All "Task not found" errors now include actionable guidance (suggesting `handoff_list_tasks` to discover valid IDs). Affected tools: `handoff_update_task`, `handoff_get_task`, `handoff_check_criterion`
- Updated `id` field description in `handoff_update_task` schema to document upsert behavior

## [0.7.3] - 2026-06-17

### Added

- `session_status` parameter on `save_context` to preserve open sessions across saves
- Session `paused` status for temporary context switching between projects

### Fixed

- npm postinstall script cross-platform compatibility; exclude prebuilt binary from package
- Active session uniqueness enforcement to prevent cross-session close conflicts

## [0.6.2] - 2026-06-15

### Fixed

- Prebuilt binary updated to match version 0.6.2

## [0.6.1] - 2026-06-15

### Added

- Spec document reference validation and path resolution in `handoff_refer`
- Validation warnings on `handoff_refer` for malformed or missing targets

## [0.6.0] - 2026-06-15

### Added

- Session IDs for targeted close and activate operations
- Warnings when `session_id` or `close_session_id` not found

### Changed

- Reduced duplicate notes across sessions

## [0.5.0] - 2026-06-15

### Added

- `next_actions` field in `load_context` response for recommended next steps
- Open / active / closed session lifecycle management
- Soft validation warnings on `save_context` for incomplete or inconsistent data
- Enriched schema descriptions across all MCP tools

### Fixed

- Next session no longer re-verifies work already completed by the previous session

## [0.4.0] - 2026-06-14

### Added

- `schedule`, `dependencies`, and `order` fields on the task model for sequencing and planning

## [0.3.0] - 2026-06-13

### Added

- `handoff_get_task` tool for retrieving a single task by ID
- `handoff_check_criterion` tool for marking individual done-criteria
- Cross-project referrals via `handoff_refer`
- Priority validation on task creation and updates

## [0.2.0] - 2026-06-13

### Added

- `handoff_import_context` tool for bulk import from handoff documents
- Unicode slug support for task IDs
- npm distribution as `handoff-mcp-server` package

### Fixed

- `.mcp.json` format corrected to use `mcpServers` wrapper with `type` field

## [0.1.0] - 2026-06-13

### Added

- Initial MCP server implementation with stdio transport
- Core tools: `handoff_init`, `handoff_load_context`, `handoff_save_context`
- Task management: `handoff_list_tasks`, `handoff_update_task`
- Configuration: `handoff_get_config`, `handoff_update_config`
- Cross-project dashboard: `handoff_dashboard`
- `.handoff/` directory-based persistence

[Unreleased]: https://github.com/alphaelements/handoff-mcp/compare/v0.41.0...HEAD
[0.41.0]: https://github.com/alphaelements/handoff-mcp/compare/v0.40.0...v0.41.0
[0.40.0]: https://github.com/alphaelements/handoff-mcp/compare/v0.39.0...v0.40.0
[0.39.0]: https://github.com/alphaelements/handoff-mcp/compare/v0.38.0...v0.39.0
[0.38.0]: https://github.com/alphaelements/handoff-mcp/compare/v0.35.1...v0.38.0
[0.8.0]: https://github.com/alphaelements/handoff-mcp/compare/v0.7.3...v0.8.0
[0.7.3]: https://github.com/alphaelements/handoff-mcp/compare/v0.6.2...v0.7.3
[0.6.2]: https://github.com/alphaelements/handoff-mcp/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/alphaelements/handoff-mcp/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/alphaelements/handoff-mcp/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/alphaelements/handoff-mcp/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/alphaelements/handoff-mcp/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/alphaelements/handoff-mcp/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/alphaelements/handoff-mcp/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/alphaelements/handoff-mcp/releases/tag/v0.1.0
