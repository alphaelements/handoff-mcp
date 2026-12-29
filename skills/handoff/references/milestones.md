# Milestones: dashboard, Roadmap gap and workflow

## Reading the Dashboard Milestones section

`handoff_dashboard` adds a `milestones` array to a project that defines milestones (omitted otherwise), ordered by `order`. Each row has `name`, `version`, `status`, `due`, `tasks: {done, total}` (tasks whose `schedule.milestone` is this milestone) and `requirement_coverage: {total, covered, coverage_percent}` (`covered` = requirement at `implemented` or beyond; `coverage_percent` is `null`, not 0, when the milestone has no requirements). Use it to spot a frozen milestone with low task progress, or an `active` one past its `due`.

**Roadmap visibility gap**: registering milestones (`handoff_add_milestone`, or `[milestones.<name>]` in config.toml) alone does not populate the VSCode Roadmap tab. Either create a plan document (`doc_type: plan`) with requirement SubItems (procedure below), or use a handoff-vscode release that reads the dashboard `roadmap` object: its `source` is `plan_subitems` when such a plan exists, otherwise `milestone_fallback`, and the milestone rows (`tasks`, `progress`, `depends_on`, `date`, `description`) are then drawn from config.toml and the tasks' `schedule.milestone`. With an older handoff-vscode and no plan SubItems, the tab stays empty.

## Plan document procedure

A plan document with `PL-` SubItems turns the Roadmap into `plan_subitems` mode (per-milestone `item_progress`, tasks ordered by SubItem `order`). `/requirement-loop` writes one for you; to create one by hand for milestones that already exist:

1. Create the document: `handoff_doc_save(slug="<project>-roadmap", title="<Project> Roadmap", doc_type="plan", layer="requirement", body=...)`. Body structure: H1 title, one H2 overview, then one H2 per phase headed `PL-<NUMBER> <name>`.
2. Under each `PL-` heading add the attribute lines `- order: <n>` and `- milestone: <name>` (a `[milestones.<name>]` key; or pass the `milestone` argument once for the whole document), plus optionally `- priority: P0|P1|P2`. A missing `order` or milestone returns a `DIAG-D004` warning with `affected_items`; the save is not blocked.
3. Link the existing tasks to the SubItems: `handoff_update_task(task={id, plan_items: ["PL-001"]})`. Saving the plan lists the unlinked items in `scaffold_suggestions`. A bug fix planned from the start gets the label `mainline` (beside `bug`; `labels` replaces the list), so that it is worked in the order of the plan and not as a newly found issue.
4. Run `handoff_auto_schedule` (dry run first, then apply) so that the dates follow the SubItem `order` (it never writes the `order` of a task); re-run it when a save returns `schedule_stale`.
5. Check the result in `handoff_dashboard`: `roadmap.source` must be `plan_subitems` and each milestone row carries `item_progress {total, implemented, tested}`.
6. Ask the user how the plan is to be worked, and record the answer: [plan-settings.md](plan-settings.md).

`plan_subitems` mode needs every SubItem to have a `stable_id`, that is, an ID-prefixed heading such as `## PL-001 ...`. A plan document without such headings leaves the roadmap in `milestone_fallback` mode (and `doc_save` adds `DIAG-D003` when it also has no layer). `dev_stage` and `depends_on` are not body attribute lines; do not write them. See the [plan authoring guide](../../handoff-docs/references/plan-authoring.md) for the heading structure, attribute lines, a full example and the plan-vs-requirement-vs-spec roles.

## Roadmap settings of a plan

`handoff_roadmap(action="configure", doc_id, settings={<name>: <value>}, reset=[<name>], confirmed?, questionnaire?)` changes how the work of one plan document is done: `found_bugs`, `found_improvements`, `track_mode`, `integration_branch`, `approval`, `decision_mode`, `profile`. Only the named settings change, and the reply lists every value in force with its source (plan, `config.toml`, built-in default). A call without `settings` changes nothing and reports them.

- The questions to put to the user, what each answer records and how a later wish is applied: [plan-settings.md](plan-settings.md).
- Pass `confirmed=true` only when the user chose or approved the values, and `questionnaire=true` only when they answered the questions about the whole plan.
- Set `profile="elite"` only when the user asked for elite by that name.
- Project-wide values: `[roadmap.defaults]`; `decision_mode` and `profile` go in `[session_loop]`.

## Migrating an existing project

A project that already has milestones and tasks but no plan document (`handoff_doctor` `plan_exists` is `warn`, `handoff_load_context` returns `migration_hint`, or the dashboard roadmap has `migration_available: true`) follows [plan-migration.md](plan-migration.md) to generate the plan document from them.

## Milestone workflow

1. At release planning, create each milestone as `planning` (`handoff_add_milestone`, with `date`/`version`).
2. Set `depends_on` for ordering constraints between milestones.
3. When scope is settled, move it to `active`.
4. When scope is locked, move it to `frozen`; later task additions warn.
5. Before shipping, run `handoff_release_check(milestone)` until `ok` is true. After shipping, move it to `released` (see the Release guard in the handoff skill's Milestone lifecycle).
6. Run `handoff_auto_schedule` (dry run) and check `milestone_summary` for overdue milestones; fix any `depends_on` cycle it reports.
7. Generate the milestone report with `handoff_report(action="generate", report_type="milestone", scope={milestone: "<name>"})`.
