# Migrating existing milestones and tasks to a plan document

Use this when a project already has milestones (`[milestones.<name>]` in config.toml) and tasks, but no `doc_type: plan` document. Three signals point here: `handoff_doctor` reports `plan_exists` as `warn`, `handoff_load_context` returns a `migration_hint`, and the `handoff_dashboard` roadmap carries `migration_available: true` (its `source` is `milestone_fallback`). No new tool is needed: the migration is a combination of the existing ones, and it changes no task or milestone.

For the heading structure, attribute lines and the plan-vs-requirement-vs-spec roles, see the [plan authoring guide](../../handoff-docs/references/plan-authoring.md). For the general plan procedure, see [milestones.md](milestones.md).

## Steps

1. **Read the milestones**: `handoff_list_milestones`. Note each milestone's `name` and `order`.
2. **Read each milestone's tasks**: `handoff_list_tasks(milestone_filter="<name>")`. Note each task's `id` and `title`.
3. **Build the plan skeleton**: H1 title, one H2 overview, then one H2 per milestone headed `## PL-<NUMBER> <milestone name>` (number them in milestone order, `PL-001`, `PL-002`, ...). Directly under each heading write the two attribute lines `- order: <n>` and `- milestone: <milestone name>`, then list the milestone's tasks, one line per task with its ID and title:

   ```markdown
   # Acme Roadmap

   ## Overview

   Plan generated from the existing milestones and tasks.

   ## PL-001 v0.1.0

   - order: 1
   - milestone: v0.1.0

   Tasks:
   - t12 Implement login
   - t13 Add the session store

   ## PL-002 v0.2.0

   - order: 2
   - milestone: v0.2.0

   Tasks:
   - t20 Export reports
   ```

4. **Save it**: `handoff_doc_save(slug="<project>-roadmap", title="<Project> Roadmap", doc_type="plan", layer="requirement", body=...)`. Every `PL-` heading carries `order` and `milestone`, so the response has no `DIAG-D004` warning; fix any it does return and save again.
5. **Link the tasks to the SubItems**: `handoff_update_task(task={id, plan_items: ["PL-001"]})` for each task of the milestone (its requirement links stay). The `scaffold_suggestions` of the save list the SubItems that still have no task.
6. **Reflect the order and dates**: `handoff_auto_schedule` (dry run first, then apply).
7. **Ask how the plan is to be worked**, including what to do with the bugs and improvements it now holds, and record the answer: [plan-settings.md](plan-settings.md).

## Check the result

`handoff_dashboard` now returns `roadmap.source: plan_subitems`, each milestone row has `item_progress`, and `migration_available` is gone. `handoff_doctor` reports `plan_exists` as `pass`, and `handoff_load_context` no longer returns `migration_hint`.
