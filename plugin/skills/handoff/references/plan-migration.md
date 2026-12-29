# Migrating existing milestones and tasks to a plan document

The first procedure below starts from milestones. When the order of work lives in a hand-written progress file, use [Moving a progress file to a plan document](#moving-a-progress-file-to-a-plan-document).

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
5. **Link the tasks to the SubItems**: `handoff_update_task(task={id, plan_items: ["PL-001"]})` for each task of the milestone (its requirement links stay). A bug fix planned from the start, or an improvement that is part of the planned work, gets the label `mainline` too (`labels` replaces the list: pass the others along), so that it is worked in the order of the plan and not as a newly found issue. The `scaffold_suggestions` of the save list the SubItems that still have no task.
6. **Date the tasks in the order of the plan**: `handoff_auto_schedule` (dry run first, then apply).
7. **Ask how the plan is to be worked**, including what to do with the bugs and improvements it now holds, and record the answer: [plan-settings.md](plan-settings.md).

## Check the result

`handoff_dashboard` now returns `roadmap.source: plan_subitems`, each milestone row has `item_progress`, and `migration_available` is gone. `handoff_doctor` reports `plan_exists` as `pass`, and `handoff_load_context` no longer returns `migration_hint`.

## Moving a progress file to a plan document

Use this when a hand-written file (progress notes, a work table, a runbook) says what comes next, and the user wants "continue the plan" to work without reading it. The result is one plan document plus updates of existing tasks. The procedure starts no work, changes a task status only where step 6 says so and the user confirms it, and it must never delete the progress file or its contents.

1. **Read the whole file.** When two parts disagree, follow the file's own rule for which wins (usually the newer instruction); if it has none, ask.
2. **Read what handoff already holds**: `handoff_doc_list(doc_type="plan")`, `handoff_roadmap(action="status", all=true)` and `handoff_list_tasks`. Match every piece of work still ahead in the file to a task, and create the tasks that are missing, one-off steps such as a merge or a check included. Where the file and a task disagree (done in one, open in the other), report it; the file alone does not change a status. `off_roadmap` in the status lists unfinished tasks on no plan item: give each an item in step 6, or tell the user (two tasks with the same id cannot be addressed until one is renumbered).
3. **Choose the document.** Add to an existing plan when it covers all of the work the file orders. Save a new one when there is none, or when the file takes its work from several plans. The sections of guidance and the items the work is moved to belong in the same document: `next` returns only the sections of the plans in scope.
4. **Sort each part of the file**:

   | in the file | goes to |
   |---|---|
   | purpose, definition of done | the overview, and a `- section: done` section |
   | how the work is done: conventions, checks before starting, how lanes run, the worktree and branch of each lane | a `- section: rules` section |
   | decisions already made | a `- section: decisions` section |
   | when to stop and ask | a `- section: stop` section |
   | the order of the work, the work table | plan items, and `order` and `dependencies` of the tasks (step 6) |
   | completion criteria of a phase or lane | the body of its plan item (of one task: its done criteria) |
   | things waiting for the user | a task labelled `user-action` for each (label the existing one, or create it with a requirement link or `no-trace`), with `schedule.due_date` when the file gives a date and `dependencies` on what it follows |
   | current state, progress table, history, time spent | not moved: `handoff_roadmap(action="status")` and the task records hold them |
   | facts already established (not to be investigated again) | `handoff_memory_save`, or the body of the plan |
   | approval, running work in parallel, what to do with found bugs and improvements, design decisions, how much checking | the settings of the plan (step 7) |
   | notes for starting a task, where it is worked | `handoff_update_task(task={id, notes_append})` |

   All sections of guidance of an answer share 8 KB (`stop` is never cut). The plan takes the place of the file, so no rule may tell anyone to read the file at the start or to update it at the end, even when the file itself says so. Write each rule as a short line, and put a long procedure in a document of its own that a rule names.
5. **Write and save the plan**, with `doc_type="plan"` and `layer="requirement"`. Where lanes run in parallel, make one plan item per lane, so that each lane can be asked for by its item; otherwise one item per phase. `PL-` numbers are unique in the project: continue after the highest one that `status` listed.

   ```markdown
   # Acme lanes

   ## Overview

   The order of the work that was kept in a progress file.

   ## Done when

   - section: done

   Every lane is finished and the release check passes.

   ## How we work

   - section: rules

   The former progress file need not be read: the order of the work and the rules are in this plan and its tasks.

   One session per lane: lane A in the main worktree, lane B in a second worktree.

   ## Decided

   - section: decisions

   The export format stays as it is.

   ## When to stop

   - section: stop

   Stop before changing an approved baseline image.

   ## PL-001 Lane A: features

   - order: 1
   - milestone: v0.1.0

   The new features, in the order of the tasks.

   ## PL-002 Lane B: fixes

   - order: 2
   - milestone: v0.1.0

   The known defects.
   ```

6. **Give each unfinished task its lane** (or phase), one lane at a time: `handoff_update_task(task={id, plan_items: ["PL-001"], order: <n>})`. Where the file names a group instead of tasks ("the remaining defects"), ask before you change any task of the group: in one message, the tasks you take for it (id and title) and the open ones you leave out. Wait for the answer. Without one, give these tasks no lane item and name them in your report. `plan_items` replaces all plan items of the task (its requirement links stay), so decide about the one it has:
   - on no item: give the lane item alone;
   - on an item already, with or without completion criteria (a phase, or one that only sorts work into a category): pass both, `plan_items: ["PL-003", "PL-001"]`. The old item keeps its tasks and its progress, and the lane gives the order. Moving the task away would make the old item look complete, or as if it never had tasks. Give the lane item alone only when the user agrees that the lanes replace the old item.

   A child without a plan item of its own follows its parent; change each child that has one.
   - **Sequence**: give every task of a lane an `order`, its position in the file's sequence for that lane (work the file does not place gets a higher number, then goes by priority). `handoff_auto_schedule` ranks by the plan order and never writes the `order` of a task, but a task may already carry one that was set by hand or by an import: replace it too, or it ranks the task against the file's sequence.
   - **Prerequisites**: what really cannot start before something else, above all across lanes or against the order of the plan items, becomes `dependencies`. So does what follows a step that can stop (it waits for the user, an outside answer, an approval or a review, or it is a check that can fail) and must not start without it: `order` does not hold it back, and `next` offers it as soon as the stopped task leaves the batch. Do not turn every other step of a sequence into a dependency: one task waiting for review would then hold the whole lane.
   - **Under way**: a task in progress is resumed before anything else in its lane, whatever its `order`. A step the file puts before it goes into the notes of that task. So check that each one can be gone on with now:
     - it waits for an answer from outside: add the label `user-action` when the user has to get or pass on the answer (the status stays), else set it `blocked` and say in its notes what it waits for;
     - it is filled in bit by bit as material arrives, so that it never ends: set it back to `todo` with a later `order`, or split off what can be done now and leave the rest as a `user-action` or `blocked` task.

     Name each change of status or new task and let the user confirm it before you make it.
   - **Bugs and improvements**: a task labelled `bug`, `found-during-loop` or `review-followup` that the file already plans is planned work: add the label `mainline` (`labels` replaces the list, so pass the others along). Without it, `next` puts it on the track of newly found issues, and the lane does not begin where the file says.
7. **Ask for the settings** with [plan-settings.md](plan-settings.md). What the file already says about a setting is the recommendation for that question, with the file as the reason. Record only after the user answers. In the same message ask whether the old file may be put away as step 11 describes, and recommend it. A plan that is already confirmed is not asked again: where the file says otherwise, report it.
8. **Check each lane**: `handoff_roadmap(action="next", selector="PL-001")`. The first of `tracks.main.resume`, or without one of `tracks.main.batch`, must be the next work the file names for that lane. Asked for the whole plan (`selector="<slug>"`), `item_heads` names the same task for every lane, which is what "continue the plan" shows. When it is not, look at `order` and `dependencies`, at the `bugs` track (a missing `mainline`), and at `waiting` and `blocked` (they say why the task cannot start: tell the user). The `remaining.total` of the lanes must add up to the number of tasks you gave a lane item, and `guidance` must hold the rules, the decisions and the stop conditions.
9. **Check the other plans**: `handoff_roadmap(action="status", all=true)`. An item that lost its tasks shows as complete although their work is open, or, with no finished task, as one that still has to be split into tasks: give those tasks the item back (step 6). Compare with the status of step 2: an item that had no task before is not the doing of this move.
10. **Record what to go on with**: `handoff_save_context(session_status="active", summary="...", plan_scope=[{doc_id: "<slug>"}])`. A later "continue the plan" that names none then means this plan, also when the project has several.
11. **Put the old file away.** An assistant that finds a progress file in the project reads all of it before anything else, whatever its first line says, and then follows the old order. So, when the user agreed in step 7:
    - move the file, unchanged, to `archive/<its name>` in the same directory (`git mv` when it is tracked; do not commit, and never overwrite a file that is already there);
    - write a new file at the old path that holds the pointer and nothing else, so that whatever still names the path leads to the plan:

      `> Moved to the plan "acme-lanes" (lane A: PL-001, lane B: PL-002). The order of the work and the rules are in the plan and its tasks: call handoff_roadmap(action="next"), or ask to "continue PL-001". The former contents are kept in archive/ for reference and no longer apply.`

    When the user did not agree, change nothing but the top of the file: add that pointer as its first line, with "Do not read this file to go on: nothing below applies any more." in place of the last sentence.

    Either way name the file in no next action, note or context pointer of this session, and where the notes or done criteria of an unfinished task say to follow it, add that the plan replaces it.
