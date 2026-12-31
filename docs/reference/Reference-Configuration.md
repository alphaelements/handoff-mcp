# Configuration Reference

*Generated from the program. Changes belong in the source of handoff-mcp, not here.*

The settings of a project are in `.handoff/config.toml`. Ask the agent to change one, or use the command. Both check the key and the value:

```bash
handoff-mcp config get
handoff-mcp config update --updates '{"settings.done_task_limit": 20}'
```

A key is written with dots: `settings.done_task_limit` is the key `done_task_limit` in the section `[settings]`. `*` stands for a name you choose, and `null` removes a key. You can start without changing anything.

## `[project]`

| Key | Default | Meaning |
|---|---|---|
| `project.name` | not set | Name of the project. Required |
| `project.description` | not set | One sentence about it |
| `started_at` | not set | Start date of the project. `handoff_start_project` sets it |
| `schedule_mode` | not set | Kept for editors, like `calendar.schedule_mode` |
| `labels` | `[]` | The labels that tasks may use, for selection in an editor |

## `[settings]`

| Key | Default | Meaning |
|---|---|---|
| `settings.session_prune_limit` | not set | How many closed sessions to keep. Unset or `0` keeps all of them |
| `settings.history_limit` | not set | No longer used. Delete it with `null` |
| `settings.done_task_limit` | `10` | How many finished tasks `handoff_load_context` lists |
| `settings.compact_task_limit` | `40` | How many tasks it lists beside the active ones |
| `settings.auto_git_summary` | `true` | Kept for older projects. The server does not read it |
| `settings.context_files` | `[]` | Files the agent is told to read at the start (`suggested_reads`), as relative paths |
| `settings.multi_session` | `false` | Allow several active sessions. `handoff_init` writes `true` |
| `settings.require_estimate_hours` | `true` | A task needs an estimate before it is started or finished |
| `settings.default_estimate_hours` | not set | Hours the scheduler assumes for a task without an estimate. Unset means 8 |
| `settings.ai_estimate_multiplier` | `0.2` | Factor from estimated hours to hours with an agent, in metrics and capacity only |
| `settings.schedule_stale_notice` | `true` | Say `schedule_stale` after a change that moves the schedule |
| `settings.layer_missing_notice` | `true` | Warn when a specification is saved without a layer |
| `settings.memory_enabled` | `true` | Switch for the project memory |
| `settings.memory_dup_threshold` | `0.72` | From this similarity on, a new memory counts as a duplicate to be merged |
| `settings.memory_query_limit` | `5` | How many memories one query returns |
| `settings.memory_query_min_score` | `2.0` | Memories below this relevance are not returned |
| `settings.memory_query_relative_threshold` | `0.3` | Leave out a memory below this share of the best score. `0` switches it off |
| `settings.memory_stale_days` | `60` | After so many days without a change a memory is listed for review |
| `settings.memory_injected_gc_days` | `14` | Days to keep the note of what a session was shown. `0` keeps it |
| `settings.timer_provider` | `"auto"` | Who measures time: `auto`, `vscode`, `mcp`, `off` |
| `settings.timer_authority_ttl_secs` | `30` | How old the sign of life of the editor may be before the server measures itself |
| `settings.timer_idle_timeout_minutes` | `10` | Idle minutes after which an editor may pause the timer. The server does not read it |
| `settings.custom_fields.*` | `{}` | Your own keys and values. Nothing reads them |

## `[commands]`

| Key | Default | Meaning |
|---|---|---|
| `commands.install` | not set | Install the dependencies. The server hands the commands out and never runs them |
| `commands.build` | not set | Build the project |
| `commands.test` | not set | The whole test suite. `/bugfix-loop` needs it |
| `commands.lint` | not set | Linter |
| `commands.format` | not set | Formatter |
| `commands.typecheck` | not set | Type check |
| `commands.smoke` | not set | One command that shows that the application starts |
| `commands.audit` | not set | Check of the dependencies for known weaknesses |
| `commands.test_scoped` | not set | Test some targets only, for `handoff-mcp verify run`: a list, the program first, with `{targets}` or `{target}` |
| `commands.env.*` | not set | A variable for every command `handoff-mcp verify run` starts |
| `commands.worktree_env.*` | not set | A variable `handoff-mcp verify run` adds in a linked git worktree; `{slot}`, `{slot_dir}` and `{worktree}` are filled in |
| `commands.worktree_setup` | not set | Prepares a linked git worktree: `verify run` starts it first until it has passed there |
| `commands.worktree_parallel` | not set | `false` when worktrees cannot be used at the same time; `verify isolation` then says `shared` |
| `commands.verification.mode` | `"per_developer"` | Who verifies the work in `/session-loop`: every developer (`per_developer`), or one role after the developers have written their code (`batched`) |
| `commands.verification.red` | by mode | Tasks whose test must be seen to fail before the implementation: `always` (default with `per_developer`) or `bugfix_only` (default with `batched`) |
| `commands.*` | not set | Any other command of your own |

## `[onboarding]`

| Key | Default | Meaning |
|---|---|---|
| `onboarding.preset` | not set | The preset that was applied last: `beginner` |
| `onboarding.preflight` | `"off"` | Readiness check before `/session-loop` plans: `off`, `check`, `run` |
| `onboarding.next_step` | `false` | Add the next step to the context |
| `onboarding.smoke_check` | `false` | Run `commands.smoke` before the work of a session starts |
| `onboarding.release_guard` | `"off"` | Release check when a milestone becomes `released`: `off`, `warn`, `block` |
| `onboarding.security_min_nfr` | `false` | `/requirement-loop` asks for three decisions about security |
| `onboarding.command_timeout_sec` | `600` | Seconds a command may take in the readiness check |
| `onboarding.smoke_timeout_sec` | `120` | Seconds the smoke command may take |
| `onboarding.secret_file_patterns` | `.env`, `*.pem`, ... | File names that must not be in the repository |

## `[release]`

| Key | Default | Meaning |
|---|---|---|
| `release.manual_checks` | `[]` | Points a person confirms before a release |

## `[session_loop]`

| Key | Default | Meaning |
|---|---|---|
| `session_loop.profile` | not set | How thorough a run is: `express`, `standard`, `full`, `elite`. Unset lets the loop choose, never `elite` |
| `session_loop.decision_mode` | `"board"` | Open design questions: `board` goes on and files them, `ask` asks first |

## `[roadmap]`

| Key | Default | Meaning |
|---|---|---|
| `roadmap.*` | not set | `auto_place`, `task_gate` and `[roadmap.defaults]`, see [Roadmap](Roadmap) |

## `[trace]`

| Key | Default | Meaning |
|---|---|---|
| `trace.profile` | not set | Which layers are kept: `minimal`, `standard`, `full`, `bugfix`, or your own |
| `trace.layers` | `[]` | The layers by name. Wins over the profile |
| `trace.done_guard` | `"warn"` | What happens when a task is finished whose requirements are not verified: `off`, `warn`, `block` |
| `trace.done_guard.mode` | `"warn"` | The same, when the switches below are set as well |
| `trace.done_guard.check_suspects` | `true` | Count links that need another look |
| `trace.done_guard.check_profile_layers` | `true` | Count layers that the profile asks for and nobody wrote |
| `trace.done_guard.check_code_drift` | `true` | Count code that changed after its test ran |
| `trace.suspect_notice.*` | `"actionable"` | Which suspects are reported unasked: `actionable` (those that affect work in progress or a recorded pass) or `all` |
| `trace.orphan_guard.*` | `"warn"` | What happens when a task without a requirement reaches `review` or `done`: `off`, `warn`, `block` |
| `trace.auto_layer` | `false` | Choose the layer of a document from its type |
| `trace.plan_default_layer` | `"detailed_spec"` | The layer `auto_layer` gives to a plan |
| `trace.id_prefixes.*` | not set | More ID prefixes for a layer, beside the built-in ones |
| `trace.layer.*` | not set | Layers of your own |
| `trace.profiles.*.extends` | not set | The profile your own profile starts from |
| `trace.profiles.*.layers` | not set | Its layers |
| `trace.profiles.*.implicit_acceptance` | not set | Make acceptance items from acceptance criteria |
| `trace.profiles.*.max_generated_per_call` | not set | Warn when one call creates more items than this |
| `trace.profiles.*.default_needs.*` | not set | Which layers must cover an item of this layer. An empty list means none |
| `trace.lint.rules.*` | not set | Severity of a rule: `error`, `warning`, `info`, `off` |
| `trace.lint.require` | not set | Rules of your own, such as "every P0 item needs an automated test" |
| `trace.requirement_gate.fail_on` | `"error"` | From which severity on `/requirement-loop` sends requirements back: `error`, `warning` |
| `trace.requirement_gate.required_checks` | `[]` | Checks that must run: `iso29148`, `nfr`, `completeness` |
| `trace.requirement_gate.skip_checks` | `[]` | Checks to leave out |

## `[calendar]`

| Key | Default | Meaning |
|---|---|---|
| `calendar.work_hours_per_day` | `8` | Working hours of a day |
| `calendar.closed_weekdays` | `["sat", "sun"]` | Days of the week without work |
| `calendar.closed_dates` | `[]` | Single dates without work |
| `calendar.open_dates` | `[]` | Single dates with work although the day is closed |
| `calendar.day_hours.*` | not set | Hours of one weekday or date |
| `calendar.max_utilization` | `120` | How full the scheduler may fill a day, in percent |
| `calendar.overwork_limit_percent` | `150` | The limit that `handoff_get_capacity` reports as overwork |
| `calendar.max_parallel_tasks` | `1` | Tasks one person has on the same day |
| `calendar.work_start_hour` | `8` | Start of the day, for display |
| `calendar.work_end_hour` | `20` | End of the day, for display |
| `calendar.schedule_mode` | not set | `auto` or `manual`. Kept for editors, the scheduler does not read it |

## `[assignees]`

| Key | Default | Meaning |
|---|---|---|
| `assignees.*.display_name` | not set | Name of a person. The part after `assignees.` is the key used in tasks |
| `assignees.*.color` | not set | Colour in charts |
| `assignees.*.work_hours_per_day` | not set | Differs from the calendar of the project, like the next keys |
| `assignees.*.closed_weekdays` | not set | Days of the week without work |
| `assignees.*.closed_dates` | not set | Single dates without work |
| `assignees.*.open_dates` | not set | Single dates with work |
| `assignees.*.day_hours.*` | not set | Hours of one weekday or date |
| `assignees.*.work_start_hour` | not set | Start of the day, for display |
| `assignees.*.work_end_hour` | not set | End of the day, for display |

## `[milestones]`

| Key | Default | Meaning |
|---|---|---|
| `milestones.*.date` | not set | Target date |
| `milestones.*.description` | not set | What it stands for |
| `milestones.*.version` | not set | The version it ships |
| `milestones.*.status` | `"planning"` | `planning`, `active`, `completed`, `frozen`, `released`, `cancelled` |
| `milestones.*.order` | not set | Place in lists. Lower comes first |
| `milestones.*.depends_on` | `[]` | Milestones that come before |
| `milestones.*.color` | not set | Colour in charts |

## `[effort_budget]`

| Key | Default | Meaning |
|---|---|---|
| `effort_budget.total_hours` | not set | Hours the project may take. `handoff_get_metrics` compares with it |

## `[dashboard]`

| Key | Default | Meaning |
|---|---|---|
| `dashboard.scan_dirs` | `["~/pro/"]` | Where `handoff_dashboard` and `handoff_refer` look for projects |
| `dashboard.exclude_patterns` | `[]` | Directories to leave out |
| `dashboard.max_depth` | `5` | How deep to look |

## `[worktree]`

| Key | Default | Meaning |
|---|---|---|
| `worktree.handoff_root` | not set | Where the shared `.handoff/` is, when it cannot be found by itself |
| `worktree.auto_link` | `true` | Link a second worktree to the shared `.handoff/` |
| `worktree.session_loop.auto_assign` | not set | No longer used |
| `worktree.session_loop.merge_strategy` | not set | No longer used |
| `worktree.session_loop.max_concurrent_wts` | not set | No longer used |
| `worktree.session_loop.auto_cleanup` | not set | No longer used |

## `[gui]`

| Key | Default | Meaning |
|---|---|---|
| `gui.default_capture_method` | not set | How screenshots are taken when a requirement does not say it |
| `gui.capture_methods.*.command` | not set | The command of a capture method |
| `gui.capture_methods.*.description` | not set | What it is for |

## `[test]`

| Key | Default | Meaning |
|---|---|---|
| `test.environments.*` | not set | Names of test environments, for people and scripts |

## `[gantt_view]`

| Key | Default | Meaning |
|---|---|---|
| `gantt_view.sort` | not set | Display in the editor: `start`, `id`, `id-desc`, `status` |
| `gantt_view.zoom` | not set | `day`, `week`, `month` |
| `gantt_view.mode` | not set | `plan`, `actual`, `compare` |
| `gantt_view.group_by_milestone` | not set | Display in the editor |
| `gantt_view.group_by_assignee` | not set | Display in the editor |
| `gantt_view.show_workload` | not set | Display in the editor |
| `gantt_view.filter_assignee` | not set | Display in the editor |
| `gantt_view.workload_view` | not set | Display in the editor |
