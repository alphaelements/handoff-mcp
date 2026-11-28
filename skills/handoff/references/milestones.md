# Milestones: dashboard, Roadmap gap and workflow

## Reading the Dashboard Milestones section

`handoff_dashboard` adds a `milestones` array to a project that defines milestones (omitted otherwise), ordered by `order`. Each row has `name`, `version`, `status`, `due`, `tasks: {done, total}` (tasks whose `schedule.milestone` is this milestone) and `requirement_coverage: {total, covered, coverage_percent}` (`covered` = requirement at `implemented` or beyond; `coverage_percent` is `null`, not 0, when the milestone has no requirements). Use it to spot a frozen milestone with low task progress, or an `active` one past its `due`.

**Roadmap visibility gap**: registering milestones (`handoff_add_milestone`, or `[milestones.<name>]` in config.toml) alone does not populate the VSCode Roadmap tab. Either create a plan document (`doc_type: plan`) with requirement SubItems, or use a handoff-vscode release that reads the dashboard `roadmap` object: its `source` is `plan_subitems` when such a plan exists, otherwise `milestone_fallback`, and the milestone rows (`tasks`, `progress`, `depends_on`, `date`, `description`) are then drawn from config.toml and the tasks' `schedule.milestone`. With an older handoff-vscode and no plan SubItems, the tab stays empty.

## Milestone workflow

1. At release planning, create each milestone as `planning` (`handoff_add_milestone`, with `date`/`version`).
2. Set `depends_on` for ordering constraints between milestones.
3. When scope is settled, move it to `active`.
4. When scope is locked, move it to `frozen`; later task additions warn.
5. Before shipping, run `handoff_release_check(milestone)` until `ok` is true. After shipping, move it to `released` (see the Release guard in the handoff skill's Milestone lifecycle).
6. Run `handoff_auto_schedule` (dry run) and check `milestone_summary` for overdue milestones; fix any `depends_on` cycle it reports.
7. Generate the milestone report with `handoff_report(action="generate", report_type="milestone", scope={milestone: "<name>"})`.
