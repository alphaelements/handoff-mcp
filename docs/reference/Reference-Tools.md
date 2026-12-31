# Tool Reference

*Generated from the program. Changes belong in the source of handoff-mcp, not here.*

The 109 tools of the MCP server, by what they are for. You do not call them yourself: tell the agent what you want, and it chooses. This page is for looking up what a tool can do. The agent gets the full text of each description from the server.

Every tool also takes `project_dir`, the directory of the project. Without it the project directory your agent reports counts, else the current one. The same operations in a terminal: [Command Reference](Reference-CLI).

- [Find your way](#find-your-way)
- [Sessions](#sessions)
- [Tasks](#tasks)
- [Parallel work](#parallel-work)
- [Roadmap, milestones and release](#roadmap-milestones-and-release)
- [Estimates and schedule](#estimates-and-schedule)
- [Review Board](#review-board)
- [Documents](#documents)
- [Traceability](#traceability)
- [Reports](#reports)
- [Memory](#memory)
- [Brainstorm](#brainstorm)
- [Other projects](#other-projects)
- [Settings](#settings)

## Find your way

Where the project stands and what to do next.

### `handoff_next_step`

Tell which state the project is in and the one operation to do next. Returns JSON {state, action: {title, command, reason}, facts}.

### `handoff_doctor`

Diagnose whether the project is ready for agent-driven work: handoff initialized, MCP server registered, CLAUDE.md sections present and filled in (no `TODO(handoff)` left), `[commands]` defined, whether the project's commands succeed, whether Git tracks a file that usually holds secrets (`secrets_untracked`: `.env`, `*.pem`, `*.key`, ...

| Argument | Values | Meaning |
|---|---|---|
| `checks` | array | Only run these checks. Omit to run all of them. |
| `results` | array | Results of the commands from `commands_to_run` that you ran. Omit on the first call. |

### `handoff_overview`

Cross-worktree overview of a single project's multi-agent state: registered agents, a task x agent claim matrix, and a worktree x branch x session mapping. Call from the primary worktree to monitor every worktree working the same project.

### `handoff_events`

Query .handoff/events.jsonl (lease/agent/session lifecycle events: task.claimed, task.released, task.expired, task.reclaimed, agent.registered, session.created, session.activated, session.resumed, session.closed, session.pruned, memory.merged) with optional filters.

| Argument | Values | Meaning |
|---|---|---|
| `agent_id` | string | Only events for this agent. |
| `event_type` | string | Only events of this kind, e.g. "task.claimed". |
| `limit` | integer | Maximum number of events to return, keeping the most recent. Defaults to 100. |
| `since` | string | ISO 8601 timestamp; only events at or after this time are returned. |
| `task_id` | string | Only events for this task. |

### `handoff_dashboard`

Show handoff status across all projects in configured scan directories.

| Argument | Values | Meaning |
|---|---|---|
| `exclude_patterns` | array | Directory names to skip during recursive scanning (exact match). Defaults to config's dashboard.exclude_patterns. |
| `include_completed` | boolean | Include completed tasks in summary |
| `max_depth` | integer | Maximum directory depth for recursive scanning. Defaults to config's dashboard.max_depth (5). |
| `scan_dirs` | array | Directories to scan. Default: `[dashboard] scan_dirs` of this project's config.toml, else ~/pro/. |

## Sessions

What one conversation leaves to the next: [Sessions and Handover](Sessions-and-Handover).

### `handoff_init`

Initialize handoff tracking for a new project. Creates .handoff/ directory structure.

| Argument | Values | Meaning |
|---|---|---|
| `project_name` (required) | string | Project name |
| `description` | string | Project description |
| `preset` | `beginner` | Optional settings preset applied to the new config.toml. |

### `handoff_load_context`

Load handoff context for the current project. Call at session start to resume work. Can also resume a paused session by ID.

| Argument | Values | Meaning |
|---|---|---|
| `adopt` | boolean | Take over a session that is still ACTIVE under another agent (e.g. after a restart, --continue or MCP reconnect gave you a new agent_id). |
| `continue_from` | string | ID of the closed session your work continues. Normally NOT needed: the previous session is chosen automatically (previous_session.inferred:true). |
| `session_id` | string | Session ID to activate and load. Searches active, open and paused sessions. |
| `task_scope` | array | Task IDs (e.g. ['t75','t439.1']) whose unfinished subtrees compact task_tree includes with scope_reason 'scope', regardless of compact_task_limit. |
| `task_tree` | `compact`, `full` | Which tasks task_tree lists. |

### `handoff_save_context`

Save current session state for the next session. Call at session end. Closing a session ends the claims made for it (handoff_claim_task) and leaves the tasks in their status.

| Argument | Values | Meaning |
|---|---|---|
| `summary` (required) | string | One-line summary of this session |
| `blockers` | array | Issues preventing progress. The next session should address these before starting new work. |
| `checklist` | array | Verification items for the next session or user. Mark completed items as checked:true before saving. |
| `close_session_id` | string | Session ID to close. If omitted (and no pause options set), active sessions are closed. |
| `context_pointers` | array | Files the next session should open first to resume work. Point to files that NEED WORK, not completed files. |
| `continues` | array | Ids of the closed sessions a NEWLY CREATED session continues. Normally NOT needed: the session load_context settled on is recorded automatically. |
| `decisions` | array | Decisions made during this session |
| `environment` | object | Free-form environment state |
| `force_other_owner` | boolean | Override the protection of another agent's ACTIVE session: allow close_session_id / session_id (closed) / pause_session_id to act on it, applying summary and decisions to that session first. |
| `handoff_notes` | array | Notes for the next session. Include at least one 'suggestion' with a concrete next action. |
| `label` | string | Short human-readable session label for switching UI (e.g. 'WT2作業', 'API設計'). |
| `lineage_token` | string | The lineage_token handoff_load_context returned. |
| `pause_active` | boolean | If true, pause your own active sessions in this worktree instead of closing them (other agents' sessions are not touched). |
| `pause_only` | boolean | If true, only pause sessions (via pause_session_id or pause_active) without creating a new session. Useful for session switching. |
| `pause_session_id` | string | Session ID to pause instead of close. The paused session can be resumed later via load_context with the same session_id. |
| `plan_approval` | `record`, `clear` | record: the user approved the plan scope in this conversation; the time, the open tasks and the plans' settings and rules/stop sections are kept. |
| `plan_approval_add` | array | Task ids the user told you to do, one by one, added to the approval of their plan while it holds (approvals are judged per plan). |
| `plan_scope` | array | The plans (and plan items) this session works on, highest priority first: [{doc_id, items}]. |
| `reason` | string | Why force_other_owner is needed (e.g. "owner window crashed"). Recorded in the event log. |
| `references` | array | Links to related docs, issues, MRs, or external resources for reference (not active work files — use context_pointers for those). |
| `related_task_ids` | array | Task IDs this session is primarily working on. |
| `session_id` | string | Target active session ID. When multiple active sessions exist, specifies which to update/close. If omitted, uses the latest active session. |
| `session_status` | `closed`, `active` | Session status after save. 'closed' (default) = close the active session as history. |
| `timeline` | string | Session timeline/group label (e.g. 'feature-x', 'hotfix-y'). |
| `track` | `main`, `bugs`, `both` | Which work of the plan this session did: the plan's own (main), found bugs and improvements (bugs), or both. |

### `handoff_update_session`

Incrementally update the active session. Toggle checklist items, add decisions, notes, or context pointers without resending everything. Use during work for progressive updates.

| Argument | Values | Meaning |
|---|---|---|
| `add_checklist_item` | string | Text of a new checklist item to add (unchecked). |
| `add_context_pointer` | object | A context pointer to append to the session. |
| `add_decision` | object | A decision to append to the session. |
| `add_handoff_note` | object | A handoff note to append to the session. |
| `checklist_checked` | boolean | Set the checklist item to checked (true) or unchecked (false). Defaults to true. |
| `checklist_index` | integer | 0-based index of a checklist item to toggle. |
| `checklist_owner` | `user`, `ai` | Owner for the new checklist item: 'user' or 'ai'. Defaults to 'ai'. |
| `session_id` | string | Target active session ID. When multiple active sessions exist, specifies which to update. If omitted and multiple exist, uses the latest. |

### `handoff_list_sessions`

List all sessions (open, active, paused, closed) with summary info. Use handoff_get_session for full detail.

| Argument | Values | Meaning |
|---|---|---|
| `include_children` | boolean | If true, include a 'children' array on each session showing its forked child sessions. |
| `limit` | integer | Max sessions to return (default 20). |
| `status_filter` | `open`, `active`, `paused`, `closed` | Filter sessions by status. |
| `timeline` | string | Filter sessions by timeline label. |

### `handoff_get_session`

Get full detail of a specific session by ID. Returns decisions, checklist, handoff notes, context pointers, etc.

| Argument | Values | Meaning |
|---|---|---|
| `session_id` (required) | string | Session ID to retrieve. |

### `handoff_fork_session`

Fork a new session from an existing one. Inherits decisions, context_pointers, references, and handoff_notes by default. The forked session becomes active with parent_session_id set.

| Argument | Values | Meaning |
|---|---|---|
| `source_session_id` (required) | string | Session ID to fork from (active, paused, or closed). |
| `summary` (required) | string | Summary for the new forked session. |
| `inherit` | array | Fields to inherit from the source. Default: ["decisions", "context_pointers", "references", "handoff_notes", "environment"]. |
| `label` | string | Short human-readable label for the forked session. |
| `related_task_ids` | array | Task IDs the forked session will work on. |
| `timeline` | string | Timeline label. Defaults to the source session's timeline. |

### `handoff_merge_sessions`

Merge multiple sessions into one. Combines decisions, notes, references, and context_pointers. Detects duplicate decisions as conflicts. Source sessions (except the target) are closed by default.

| Argument | Values | Meaning |
|---|---|---|
| `source_session_ids` (required) | array | Session IDs to merge (must include at least 2). |
| `target_session_id` (required) | string | Which source session becomes the merge target (must be one of source_session_ids). |
| `close_sources` | boolean | Close non-target source sessions after merge. Default: true. |
| `force_other_owner` | boolean | Allow merging (and closing) another agent's ACTIVE session. Requires 'reason'. Without it the whole merge is refused and nothing changes. |
| `reason` | string | Why force_other_owner is needed. Recorded in the event log. |

### `handoff_import_context`

Import existing handoff documents into .handoff/ management. AI reads the source material, structures it, and submits everything in one call. Supports nested task hierarchies via children field.

| Argument | Values | Meaning |
|---|---|---|
| `source` (required) | object | Metadata about the original document being imported |
| `raw_notes` | string | Free-form text that couldn't be structured. Saved as a handoff_note with category 'context'. |
| `session` | object | Session context to save. Same fields as handoff_save_context. |
| `skip_session_close` | boolean | If true, do not close active sessions before creating the import session. Default false. |
| `tasks` | array | Tasks to import. Supports nested hierarchies via children field. |

## Tasks

Units of work with done criteria: [Tasks](Tasks).

### `handoff_list_tasks`

List all tasks for the current project with optional filters. Clears expired claim leases on the way; warnings (absent when there is none) names what could not be updated after that.

| Argument | Values | Meaning |
|---|---|---|
| `assignee_filter` | string | Filter by assignee key. |
| `fields` | array | Keys to keep on each task node (duplicates collapse). Allowed: id, title, status, schedule, dependencies, order, assignee, lock, children. id is always kept. |
| `ids` | array | Return only these task ids (exact match; whitespace is trimmed, blanks and duplicates dropped; unknown ids are silently absent) plus the ancestors of each match so the tree stays connected. |
| `include_children` | boolean | If true, recursively scan project_dir for child .handoff/ projects and include their tasks. |
| `include_descendants` | boolean | Only meaningful with ids; default false. |
| `label_filter` | string | Filter by label (task must contain this label). |
| `layer` | string | Filter to tasks with at least one requirement-type task_links entry whose linked stable_id's effective layer (SubItem.layer, falling back to the owning document's layer) equals this value (e.g. "requirement", "acceptance"). |
| `limit` | integer | Return at most this many task_tree nodes (after the filters and ids), counted depth-first: a parent and each of its descendants count one each, so nested output is bounded too. |
| `milestone_filter` | string | Filter by milestone name. |
| `priority_filter` | `low`, `medium`, `high` | Filter by priority. |
| `role` | `implements`, `executes` | Filter to tasks with at least one requirement-type task_links entry whose role (defaulting to "implements" when unset) equals this value. |
| `status_filter` | `todo`, `in_progress`, `review`, `done`, `blocked`, `skipped` | Filter by status. |

### `handoff_get_task`

Get full task details (notes, done_criteria, labels, links) by task ID. Use when list_tasks summary is not enough.

| Argument | Values | Meaning |
|---|---|---|
| `task_id` (required) | string | Task ID to retrieve (e.g. 't1', 't1.2'). |
| `include_dependents` | boolean | If true, scan the whole project and populate the response's 'dependents' field: tasks elsewhere that list this task in their own dependencies (each with its own title/status/notes/done_criteria). |
| `include_orphan` | boolean | If true, add an 'orphan' boolean to the response: whether this task is outside requirement traceability, by the same rule as the task_orphan rule of ... |

### `handoff_update_task`

Create, change or move one task. Everything about the task goes inside `task`. New: task={title, plan_items or requirement_ids}. Change: task={id, status} or any other field. Move: task={id} with move_to. Add, update, or move a task.

| Argument | Values | Meaning |
|---|---|---|
| `task` (required) | object | The task to add or update. schedule.estimate_hours is REQUIRED when a leaf task is in status in_progress/review/done. |
| `force` | boolean | When [trace] done_guard = "block" and this call moves task.status to "review"/"done" with an outstanding blocker, the call is rejected unless force=true. |
| `move_to` | string | Move existing task subtree to a new parent. |
| `parent_id` | string | Parent task ID for placement of a new task. Omit for a top-level task, or when a new task.id with a dot already names its parent. |

### `handoff_bulk_update_tasks`

Update multiple tasks in one call. Useful for applying auto-schedule results or bulk status/assignee changes. Status changes recompute the dev_stage of the linked requirements once, after all updates.

| Argument | Values | Meaning |
|---|---|---|
| `updates` (required) | array | Array of task updates to apply. |
| `force` | boolean | Override [trace] done_guard = "block" and [trace] orphan_guard = "block" for every update in this call (same as handoff_update_task's force). |

### `handoff_check_criterion`

Toggle a single done_criteria item by index. No need to resend the entire criteria list.

| Argument | Values | Meaning |
|---|---|---|
| `checked` (required) | boolean | true to mark as checked, false to uncheck. |
| `criterion_index` (required) | integer | 0-based index of the done_criteria item to toggle. |
| `task_id` (required) | string | Task ID containing the criterion. |

### `handoff_task_checklist`

action="view" (default, and only supported action — action="generate" was removed; use handoff_trace_scaffold instead): pure-view aggregation of a task's done_criteria and its linked documents' verification matrices.

| Argument | Values | Meaning |
|---|---|---|
| `task_id` (required) | string | Task ID to build the checklist for (e.g. 't1', 't1.2'). |
| `action` | `view` | Checklist action. |

### `handoff_log_time`

Log hours worked on a task. Adds to actual_hours and deducts from remaining_hours atomically, and appends an entry to .handoff/time_log.jsonl.

| Argument | Values | Meaning |
|---|---|---|
| `hours` (required) | number | Hours worked (e.g. 0.5 for 30 minutes). |
| `task_id` (required) | string | Task ID to log time against. |
| `note` | string | Optional note recorded with this entry in .handoff/time_log.jsonl. |

## Parallel work

Several agents in one project: [Parallel Work](Parallel-Work).

### `handoff_claim_task`

Claim a task for exclusive work, guarded by a cross-process file lock (flock). Fails if the task is already claimed by another agent with a non-expired lease; an expired lease, or one whose session has been closed, is silently taken over.

| Argument | Values | Meaning |
|---|---|---|
| `task_id` (required) | string | Task ID to claim (e.g. 't1', 't1.2'). |
| `lease_ttl` | integer | Lease duration in seconds before the claim expires and can be taken over. Defaults to 1800 (30 minutes). |
| `session_id` | string | Session the claim belongs to; the claim ends when it is closed. |

### `handoff_release_task`

Release a task previously claimed by this agent, clearing its lock and reverting its status; the dev_stage of the requirements it implements is recomputed.

| Argument | Values | Meaning |
|---|---|---|
| `task_id` (required) | string | Task ID to release. |
| `reason` | string | Optional free-text reason for releasing, echoed back in the response. |
| `revert_status` | `todo`, `in_progress`, `review`, `done`, `blocked`, `skipped` | Status to revert the task to after releasing. |

### `handoff_reclaim_task`

Forcibly release a task's claim lease as a management operation, regardless of which agent holds it or whether the lease has expired (no ownership check, unlike handoff_release_task).

| Argument | Values | Meaning |
|---|---|---|
| `task_id` (required) | string | Task ID to reclaim. |
| `reason` | string | Optional free-text reason for reclaiming, recorded in the events.jsonl entry and echoed back in the response. |

### `handoff_list_agents`

List registered agents across worktrees (`.handoff/agents/`), with freshly-computed active/stale/disconnected status based on heartbeat age.

| Argument | Values | Meaning |
|---|---|---|
| `include_tasks` | boolean | Include each agent's claimed_tasks list in the response. Defaults to false. |
| `status` | `all`, `active`, `stale`, `disconnected` | Filter by agent status. Omit or use "all" for every agent. |

### `handoff_worktree_merge`

Merge the local branch of a worktree into the branch checked out in the primary worktree. Nothing is lost that git would overwrite in silence. Merge only with this tool: never write git merge, git worktree remove or git reset by hand.

| Argument | Values | Meaning |
|---|---|---|
| `branch` (required) | string | The local branch to merge. |
| `into` (required) | string | The local branch the primary worktree has checked out. |
| `allow_default_branch` | boolean | The user approved this merge into a default branch (default false). |
| `cleanup` | boolean | Remove the worktree and the branch after the merge when nothing is lost (default true). |
| `commit` | string | The commit id the branch has to hold, as its developer reported it. |
| `dry_run` | boolean | Only check (default false). |

## Roadmap, milestones and release

The order of the work and the release: [Roadmap](Roadmap), [Accept and Release](Accept-and-Release).

### `handoff_roadmap`

The roadmap: what to do next (action="next"), how far the plans are (action="status"), and how a plan is worked (action="configure"). Start with action="next" and no other argument. To make a roadmap, save a plan with handoff_doc_save first.

| Argument | Values | Meaning |
|---|---|---|
| `action` (required) | `configure`, `next`, `status` | The operation. |
| `all` | boolean | status: every plan that has items. Not together with selector. |
| `confirmed` | boolean | configure: the user chose or approved the values of `settings`. |
| `doc_id` | string | configure: the id or slug of the plan document. |
| `limit` | integer | next: batch size (default 5). |
| `overrides` | object | next: settings for this call only, as {name: value}. CLI: --override name=value, repeated. |
| `questionnaire` | boolean | configure: the user answered the questions about the whole plan; needs confirmed=true. |
| `reset` | array | configure: names of settings to remove from the plan. CLI: --reset name, repeated or comma-separated. |
| `selector` | string | next, status: the scope to work on or report on. Leave it out for the recorded one. |
| `session_id` | string | configure: session recorded with the change. next, status: the session you are (must be active). Defaults to your active session in this worktree. |
| `settings` | object | configure: settings to change, as {name: value}, e.g. {"found_bugs": "first", "profile": null}. CLI: --set name=value, repeated (--set profile=null for none). |

### `handoff_list_milestones`

List all milestones defined in config.toml [milestones.*], ordered by `order` (milestones without one last, then by name). Each entry carries date, color, description, version, status (planning when unset), order and depends_on.

| Argument | Values | Meaning |
|---|---|---|
| `status_filter` | `planning`, `active`, `completed`, `frozen`, `released`, `cancelled` | Only list milestones in this status (a milestone with no status counts as planning). |

### `handoff_add_milestone`

Add a milestone to config.toml [milestones.&lt;name>]. Fails if it already exists. Optional version, status (default planning), order and depends_on; a depends_on entry naming an undefined milestone is saved with a warning.

| Argument | Values | Meaning |
|---|---|---|
| `name` (required) | string | Milestone name (used as [milestones.&lt;name>]). |
| `color` | string | Display color. |
| `date` | string | Target date YYYY-MM-DD. |
| `depends_on` | array | Names of milestones this one depends on. |
| `description` | string | Free-form description. |
| `force` | boolean | handoff_update_milestone only: allow a backward status transition, and release a milestone although `[onboarding] release_guard = "block"` found items that did not pass (they are then reported as warnings). |
| `order` | integer | Display order for handoff_list_milestones; lower first. |
| `status` | `planning`, `active`, `completed`, `frozen`, `released`, `cancelled` | Lifecycle status (default planning). Adding a task to a frozen milestone warns. |
| `version` | string | Semantic version string this milestone ships, e.g. 1.2.0. |

### `handoff_update_milestone`

Update an existing [milestones.&lt;name>] entry. Pass null to clear a field.

| Argument | Values | Meaning |
|---|---|---|
| `name` (required) | string | Milestone name (used as [milestones.&lt;name>]). |
| `color` | string | Display color. |
| `date` | string | Target date YYYY-MM-DD. |
| `depends_on` | array | Names of milestones this one depends on. |
| `description` | string | Free-form description. |
| `force` | boolean | handoff_update_milestone only: allow a backward status transition, and release a milestone although `[onboarding] release_guard = "block"` found items that did not pass (they are then reported as warnings). |
| `order` | integer | Display order for handoff_list_milestones; lower first. |
| `status` | `planning`, `active`, `completed`, `frozen`, `released`, `cancelled` | Lifecycle status (default planning). Adding a task to a frozen milestone warns. |
| `version` | string | Semantic version string this milestone ships, e.g. 1.2.0. |

### `handoff_remove_milestone`

Remove a milestone from config.toml.

| Argument | Values | Meaning |
|---|---|---|
| `name` (required) | string | Milestone name to remove. |

### `handoff_release_check`

Pre-release check of a milestone: is everything it promised done, verified and safe to ship? Returns JSON {milestone, ok, items: [{id, status, detail, refs?, source?, checked_at?}], commands_to_run: [{id, command, timeout_sec}], pending_decisions?: [{id, title, task_id}], warnings?: [string]}.

| Argument | Values | Meaning |
|---|---|---|
| `milestone` (required) | string | Name of the milestone to check (a `[milestones.<name>]` entry). |
| `confirm` | array | Ids of manual items a person has confirmed, e.g. ["manual:docs_updated"]. Each must be a `manual:<name>` of `[release] manual_checks`. |
| `results` | array | Results of the commands from `commands_to_run` that you ran. Omit on the first call. |

## Estimates and schedule

Hours, dates and people: [Estimates and Capacity](Estimates-and-Capacity).

### `handoff_auto_schedule`

Run auto-scheduler to compute optimal task dates based on dependencies, estimates, and calendar capacity. Returns the changes; writes them only with dry_run=false. Also reports agent_capacity (registered agents' claimed task count vs.

| Argument | Values | Meaning |
|---|---|---|
| `assignee_filter` | string | Only schedule tasks assigned to this assignee. |
| `dry_run` | boolean | If true (default), return computed spans without writing. If false, apply changes to task files. |
| `start_date` | string | Anchor date YYYY-MM-DD for the earliest task. Defaults to today (UTC). |

### `handoff_start_project`

Set the project started_at date and optionally shift all task dates so the earliest start aligns to it.

| Argument | Values | Meaning |
|---|---|---|
| `shift_dates` | boolean | If true, shift every task's start/due dates so the earliest start lands on start_date. |
| `start_date` | string | Project start date YYYY-MM-DD. Defaults to today (UTC). |

### `handoff_get_capacity`

Get work capacity for a date range. Shows available hours per day based on calendar config, and allocated hours from scheduled tasks.

| Argument | Values | Meaning |
|---|---|---|
| `end_date` (required) | string | End date (YYYY-MM-DD). |
| `start_date` (required) | string | Start date (YYYY-MM-DD). |
| `assignee` | string | Filter capacity to a specific assignee's calendar. |

### `handoff_get_metrics`

Get project metrics: completion %, effort tracking, overdue tasks, budget status, milestone breakdown, and roadmap.

| Argument | Values | Meaning |
|---|---|---|
| `assignee` | string | Filter metrics to a specific assignee. |
| `plan_id` | string | Plan document id or slug (doc_type=plan). Only the tasks listed in the document's task_ids, plus their subtasks, are counted. Combines with assignee (AND). |

### `handoff_snapshot_metrics`

Save today's project-wide metrics snapshot to .handoff/metrics_snapshots/&lt;YYYY-MM-DD>.json (UTC date; overwrites an earlier snapshot of the same day) and return it.

### `handoff_get_metrics_snapshot`

Restore the task state (id, title, status, assignee, priority per task) as of the end of a past UTC day. Read-only.

| Argument | Values | Meaning |
|---|---|---|
| `date` (required) | string | Day to restore, YYYY-MM-DD (UTC). The state is as of the end of that day. |

### `handoff_update_calendar`

Patch the project [calendar] section (work hours, work_start_hour/work_end_hour, max_parallel_tasks, closed days, day_hours, schedule_mode). Only provided fields change.

| Argument | Values | Meaning |
|---|---|---|
| `closed_dates` | array | Non-working YYYY-MM-DD dates. |
| `closed_weekdays` | array | Non-working weekdays (0=Sun..6=Sat, or names like "sat"). |
| `day_hours` | object | Per-weekday-name or per-date hour overrides, e.g. {"fri": 4, "2026-07-01": 0}. |
| `max_parallel_tasks` | integer | Max tasks scheduled concurrently per assignee, >= 1 (default 1). |
| `max_utilization` | number |  |
| `open_dates` | array | Working YYYY-MM-DD dates that override closed weekdays. |
| `overwork_limit_percent` | number |  |
| `schedule_mode` | `manual`, `auto` | "manual" or "auto". |
| `work_end_hour` | integer | End of the working day, hour 1-24 (default 20). Must be greater than work_start_hour. |
| `work_hours_per_day` | number | Default working hours per day. |
| `work_start_hour` | integer | Start of the working day, hour 0-23 (default 8). Must be less than work_end_hour. |

### `handoff_list_assignees`

List all team members/assignees from config.toml with their task counts and effort stats.

### `handoff_add_assignee`

Add a team member to config.toml [assignees.&lt;key>]. Fails if the key already exists.

| Argument | Values | Meaning |
|---|---|---|
| `key` (required) | string | Stable assignee key (used as [assignees.&lt;key>]). |
| `closed_dates` | array | Non-working YYYY-MM-DD dates. |
| `closed_weekdays` | array | Non-working weekdays (0=Sun..6=Sat or names). |
| `color` | string | Display color (hex or name). |
| `day_hours` | object | Per-weekday/date hour overrides. |
| `display_name` | string | Human-readable name. |
| `open_dates` | array | Working YYYY-MM-DD override dates. |
| `work_end_hour` | integer | This member's work end hour (1-24). Must be greater than work_start_hour. |
| `work_hours_per_day` | number | This member's daily working hours. |
| `work_start_hour` | integer | This member's work start hour (0-23). Must be less than work_end_hour. |

### `handoff_update_assignee`

Update an existing [assignees.&lt;key>] entry. Only provided fields change; pass null to clear a field.

| Argument | Values | Meaning |
|---|---|---|
| `key` (required) | string | Stable assignee key (used as [assignees.&lt;key>]). |
| `closed_dates` | array | Non-working YYYY-MM-DD dates. |
| `closed_weekdays` | array | Non-working weekdays (0=Sun..6=Sat or names). |
| `color` | string | Display color (hex or name). |
| `day_hours` | object | Per-weekday/date hour overrides. |
| `display_name` | string | Human-readable name. |
| `open_dates` | array | Working YYYY-MM-DD override dates. |
| `work_end_hour` | integer | This member's work end hour (1-24). Must be greater than work_start_hour. |
| `work_hours_per_day` | number | This member's daily working hours. |
| `work_start_hour` | integer | This member's work start hour (0-23). Must be less than work_end_hour. |

### `handoff_remove_assignee`

Remove a team member from config.toml and unassign them from every task.

| Argument | Values | Meaning |
|---|---|---|
| `key` (required) | string | Assignee key to remove. |

### `handoff_timer_start`

Start a timer for a task. The server keeps it. Only a running VSCode extension up to v0.18.5 (live heartbeat), which has a timer of its own, is asked by a request file instead; later extensions have no timer. A record such an extension left behind is dropped.

| Argument | Values | Meaning |
|---|---|---|
| `task_id` (required) | string | Task ID to start timing (e.g. 't1', 't1.2'). |

### `handoff_timer_stop`

Stop the timer for a task and add the elapsed time to its actual_hours. While a VSCode extension up to v0.18.5 is running, the stop is handed to it. A record such an extension left behind is dropped without adding time.

| Argument | Values | Meaning |
|---|---|---|
| `task_id` (required) | string | Task ID to stop timing. |

### `handoff_timer_get_time`

Get the current timer state for a task. Returns elapsed time, timer state (tracking/paused/stopped), authority info, and projected total hours. Reads from .handoff/timer/state.json.

| Argument | Values | Meaning |
|---|---|---|
| `task_id` (required) | string | Task ID to query timer for. |

## Review Board

Questions that wait for a person: [Review Board](Review-Board).

### `handoff_review_list`

List the items on the User Review Board (`.handoff/review_board.md`) with their status, without loading the whole file into context.

| Argument | Values | Meaning |
|---|---|---|
| `assignee_filter` | string | Only items whose `- assignee:` value equals this (exact match). |
| `category_filter` | string | Only items inside the `##` category section with this heading text (exact match). |
| `status_filter` | `pending`, `answered`, `resolved` | Only items with this status. `resolved` always yields an empty list (resolved items are no longer on the board). |

### `handoff_review_read`

Read ONE item section of the User Review Board (`.handoff/review_board.md`) by stable id or 0-based seq, without loading the whole board.

| Argument | Values | Meaning |
|---|---|---|
| `format` | `full`, `meta` | "full" (default) or "meta" (no body, no memo). |
| `id` | string | Stable id of the item, e.g. "R-001". Takes precedence over seq. |
| `seq` | integer | 0-based index among the ### item sections in file order. |

### `handoff_review_add`

Add an item to the User Review Board (`.handoff/review_board.md`) for the user to review. Appends a `### <title> <!-- rb-id: R-NNN -->` section at the end of the `##` category section named `category` (the section is created when missing, and so is the board).

| Argument | Values | Meaning |
|---|---|---|
| `category` (required) | string | Text of the `##` heading to file the item under. |
| `title` (required) | string | Item title (single line, no HTML comment markers). |
| `actual_image` | string | Actual screenshot of a visual comparison, e.g. "out/login.png": relative to the project directory, or absolute, as `expected_image`. |
| `assignee` | string | Assignee key, written as `- assignee: <value>` (matches an `[assignees.<key>]` entry in config.toml). |
| `body` | string | Markdown body: the question or the material to review. |
| `diff_image` | string | Computed diff image of a visual comparison, e.g. "out/login-diff.png": relative to the project directory, or absolute, as `expected_image`. |
| `doc_id` | string | Related document id or slug, written as `- doc_id: <value>`. |
| `expected_image` | string | Expected / golden image of a visual comparison, e.g. "design/golden/login.png": relative to the project directory (`project_dir`), not to your shell's current directory, or absolute. |
| `image_paths` | array | Images shown after the body, e.g. ["design/login.png", "/abs/path/shot.png"]. |
| `item_type` | `decision`, `confirmation`, `information`, `action` | What you need from the user, written as `- item_type: <value>`. |
| `priority` | string | Priority, written as `- priority: <value>` (e.g. high, medium, low). |
| `provisional` | boolean | item_type=decision only, requires recommended: the work already goes on with the recommendation. Written as `- provisional: true`; no choice may be ticked. |
| `recommended` | string | item_type=decision only: the choice you advise, in full or as the start of exactly one `- [ ] text` line of the body. Written as `- recommended: <full choice>`. |
| `similarity_pct` | number | Similarity percentage of the comparison (e.g. pixelmatch), written as `- similarity_pct: <value>`. |
| `task_id` | string | Related task id, written as `- task_id: <value>`. |
| `threshold` | number | Pass/fail threshold of the comparison, written as `- threshold: <value>`. |

### `handoff_review_update`

Update ONE item section of the User Review Board (`.handoff/review_board.md`) under an optimistic lock. Read the section first with handoff_review_read and pass its content_hash as expected_hash.

| Argument | Values | Meaning |
|---|---|---|
| `expected_hash` (required) | string | content_hash of the section as last read (handoff_review_read). A mismatch fails the call and returns current_hash. |
| `id` (required) | string | Stable id of the item to update, e.g. "R-001". |
| `updates` (required) | object | Fields to change; omitted keys leave the section content unchanged. |

### `handoff_review_resolve`

Resolve ONE item of the User Review Board: move it from `.handoff/review_board.md` to the decisions archive `.handoff/review_board_decisions.md` together with the resolution text.

| Argument | Values | Meaning |
|---|---|---|
| `decision` (required) | string | The resolution text, written to the decisions entry. Must not be empty. |
| `id` (required) | string | Stable id of the item to resolve, e.g. "R-001". |
| `escalate` | boolean | When true, also create a `user-action` task from the item (title, body, selected choices, memo and `decision` as the reason go into the notes) and report its id as `escalated_task_id`; the item leaves the board. |
| `record_session_decision` | boolean | When true, also record the decision in the active session's decisions (confidence "confirmed"), like handoff_update_session add_decision. |

### `handoff_review_init`

Create the User Review Board, `.handoff/review_board.md`, with the default category sections (設計判断, 実装確認, テスト確認, その他).

## Documents

Specifications, plans and notes: [Documents](Documents).

### `handoff_doc_save`

Create or update a whole Markdown document. New: slug, title, body. Update: doc_id (id or slug) and body. Add a section: doc_id and append_body. For a plan pass doc_type="plan", layer="requirement" and one `## PL-001 <step>` heading per step.

| Argument | Values | Meaning |
|---|---|---|
| `add_task_ids` | array | Task ids to add to the stored task_ids and link bidirectionally, leaving the other ids alone; an id already listed whose task lacks the link gets it. |
| `append_body` | string | New section(s) to append to an existing document's body (e.g. `## ADR-003: ...`). Joined onto the existing body with `separator` before the usual split/save. |
| `auto_inject` | `auto`, `full`, `outline`, `none` | Auto-injection control. |
| `body` | string | Full Markdown document, starting with a level-1 heading. Mutually exclusive with append_body. |
| `doc_id` | string | Id or slug of an existing document to update. Omit to create a new document. Required when append_body is given. |
| `doc_type` | string | Document type: spec, design, adr, guide, note or plan (another word is stored as it is, but no tool treats it specially). |
| `layer` | string | V-model layer id: one of the 6 built-ins requirement/basic_spec/detailed_spec/acceptance/system_test/unit_test, or a project-defined id declared via ... |
| `milestone` | string | Document-level milestone name (a [milestones.&lt;name>] key in config.toml): the fallback for every item in this document that has no '- milestone: &lt;name>' attribute line of its own (visible as doc_req_list's milestone / milestone_filter). |
| `parent_id` | string | Parent document id (family tree). |
| `related` | array | Sibling/relative relationships to other documents. |
| `remove_task_ids` | array | Task ids to remove from the stored task_ids and unlink on the task side, leaving the other ids alone. Not combinable with task_ids. |
| `scope_paths` | array | Path prefixes this document applies to; boosts relevance in doc_list(query=...) when a file path matches. |
| `separator` | string | append_body only: text inserted between the existing body and append_body. |
| `slug` | string | Human-readable file-naming slug ([a-z0-9-], max 60 chars), used to name _doc.&lt;slug>.json/.md. |
| `split_level` | integer | ATX heading level at/above which the body is split into sections. |
| `tags` | array | Tags for filtering/search. |
| `task_ids` | array | Task ids to link bidirectionally. Must be an array of strings, like tags and scope_paths: any other value, null included, is rejected and nothing is written. |
| `title` | string | Document title. Required when creating; optional on update or append (defaults to the existing title). |
| `trace_profile` | string | Per-document V-model profile override: one of the 4 built-ins minimal/standard/full/bugfix, or a key under [trace.profiles.&lt;name>] in config.toml. |

### `handoff_doc_update_section`

Replace a single section of a document by its seq number, without re-sending the whole document body. new_content is the replacement Markdown (including the section's own heading line); an empty string deletes the section.

| Argument | Values | Meaning |
|---|---|---|
| `doc_id` (required) | string | Document id or slug to update. |
| `new_content` (required) | string | Replacement Markdown text for this section, including its own heading line. An empty string deletes the section. |
| `seq` (required) | integer | Section sequence number to replace (0 = preamble). |
| `expected_hash` | string | Optimistic lock: the section's expected current content_hash. If it does not match, the update is rejected with the actual current hash. |

### `handoff_doc_get`

Read a document by doc_id or slug.

| Argument | Values | Meaning |
|---|---|---|
| `doc_id` (required) | string | Document id or slug to read. |
| `format` | `full`, `meta`, `section` | Read mode. |
| `seq` | integer | Section sequence number. Required when format='section'. |

### `handoff_doc_list`

List/search documents. Filters (doc_type, tags [AND — every tag must be present], task_id, layer) are applied first; an optional query BM25-ranks the survivors by title + tags + body text.

| Argument | Values | Meaning |
|---|---|---|
| `doc_id` | string | Exact match on the document id (case-sensitive, not trimmed; an empty string matches nothing). |
| `doc_type` | string | Filter by document type. |
| `fields` | array | Metadata keys to keep on each document (duplicates collapse). |
| `include_body` | boolean | Include each document's full body. |
| `layer` | string | Filter: only documents of this V-model layer (e.g. requirement, basic_spec). |
| `limit` | integer | Return at most this many documents, taken from the front of the result (after filters and, when query is given, relevance ranking). Omit for no cap. |
| `query` | string | BM25 text search over title + tags + body. |
| `slug` | string | Exact match on the document slug (case-sensitive, not trimmed; an empty string matches nothing). Combined with the other filters (AND). |
| `tags` | array | Filter: document must have every listed tag (AND). |
| `task_id` | string | Filter: only documents linked to this task. |

### `handoff_doc_query`

Inject document sections relevant to the current prompt/file/task (hook-driven context injection, mirrors memory_query at section granularity).

| Argument | Values | Meaning |
|---|---|---|
| `file_paths` | array | File paths in play; boosts documents whose scope_paths match. |
| `limit` | integer | Max number of sections to return. |
| `mark_injected` | boolean | Record returned sections in the session's injected sidecar. |
| `session_id` | string | Session id for per-session diff injection (skips sections already injected at their current content_hash). |
| `suppress_doc_ids` | array | Document ids to exclude entirely from this call's results. |
| `suppress_until_changed` | boolean | With suppress_doc_ids and session_id: persist the suppression in the session's injected sidecar so those documents stay excluded from future doc_query calls until their content_hash changes. |
| `task_id` | string | Boost sections belonging to documents linked to this task (highest-weight ranking signal). |
| `text` | string | Prompt/query text to rank sections against. |

### `handoff_doc_tree`

Traverse a document's family tree (parent/children) starting from doc_id (id or slug), up to depth levels of descendants, plus the immediate parent (if any). include_related additionally attaches the document's related (semantic) links.

| Argument | Values | Meaning |
|---|---|---|
| `doc_id` (required) | string | Root document id or slug to traverse from. |
| `depth` | integer | How many levels of children to descend. |
| `include_related` | boolean | Also include the root document's `related` entries. |

### `handoff_doc_graph`

Build a graph of every document in the project: nodes (one per document, with id/slug/title/doc_type/tags/task_ids/section_count/updated_at, plus verification_progress {total,verified} when include_verification=true and a matrix exists), edges (explicit ...

| Argument | Values | Meaning |
|---|---|---|
| `include_implicit` | boolean | Also emit shared_task/shared_scope implicit edges. |
| `include_verification` | boolean | Attach verification_progress {total,verified} to each node that has a verification matrix. |

### `handoff_doc_trace`

Trace a document's family-tree lineage from doc_id (id or slug): direction='up' walks the child->parent chain to the root; 'down' walks parent->children (DFS); 'both' (default) merges the up chain, the target doc, and the down chain into one ordered chain (root to leaf).

| Argument | Values | Meaning |
|---|---|---|
| `doc_id` (required) | string | Document id or slug to trace from. |
| `direction` | `up`, `down`, `both` | Traversal direction. |

### `handoff_doc_export`

Export documents as PDF. One document: doc_id. Several: doc_ids, or scope to select them; bundle=true makes one PDF of them. Export documents as PDF.

| Argument | Values | Meaning |
|---|---|---|
| `bundle` | boolean | Merge all doc_ids into one PDF: cover with the bundle title and document list, one unified table of contents, a page break and a titled section per document. |
| `bundle_title` | string | Cover title of the bundle (and the basis of its file name: bundle-&lt;title>.pdf). Only with bundle=true. Default: "Document Bundle". |
| `cover_organization` | string | Issuing organization shown on the cover page. Passed to conf as organization. Omit for none. |
| `cover_status` | string | Lifecycle status shown on the cover page, e.g. "Draft" or "Approved". Passed to conf as status. Omit for none. |
| `cover_version` | string | Version label shown on the cover page, e.g. "v1.2". Passed to the template's conf function as version. Omit for none. |
| `doc_id` | string | One document id or slug to export. Mutually exclusive with doc_ids. |
| `doc_ids` | array | Several document ids or slugs; each is exported to its own PDF (or all merged into one with bundle=true). Mutually exclusive with doc_id. |
| `doc_tree` | string | Root document id or slug of a document tree: the root and all its descendants (children lists, depth first) are exported as one bundled PDF whose headings reflect the hierarchy (root level 1, each generation one deeper). |
| `enrich` | boolean | Draw a meta block (priority/dev_stage badges, coverage bars, refines/verifies with titles, implementing tasks, acceptance criteria marked checked/unchecked) under each requirement item's heading. |
| `format` | `pdf` | Export format. Only "pdf" is supported. |
| `header` | object | Running header / footer of a bundle's body pages. Only with bundle=true. |
| `include_toc` | boolean | Force the table of contents on (true) or off (false) by passing show-toc to the template's conf function. |
| `output_dir` | string | Directory to place the PDF(s) in instead of .handoff/exports/. |
| `page_break_style` | `break`, `section`, `none` | How the documents of a bundle are separated. Only with bundle=true. "break" (default): every document starts on a new page. |
| `scope` | object | Select the documents to export by condition instead of by id. Replaces doc_id/doc_ids (mutually exclusive with both). |
| `task_id` | string | Export the documents linked to this task as one merged PDF: the document's own task_ids, the task's doc links (id or slug) and requirement links (target document or item stable id), and items listing the task. |
| `template` | string | Template name from .handoff/templates/ (default, report, spec — with or without .typ) or a path to a .typ file (absolute or relative to the project directory). |

### `handoff_doc_delete`

Delete a document (by doc_id or slug) and its body file.

| Argument | Values | Meaning |
|---|---|---|
| `doc_id` (required) | string | Document id or slug to delete. |

### `handoff_doc_analyze`

Read-only scan of a Markdown file or directory (never writes).

| Argument | Values | Meaning |
|---|---|---|
| `path` (required) | string | File or directory path (relative to project_dir) to scan. |
| `flatten` | boolean | Skip parent/children tree inference; every file is a standalone document. |
| `recursive` | boolean | Recurse into subdirectories when path is a directory. |

### `handoff_doc_import`

Bulk-import pre-existing Markdown files. Each file becomes ONE document in .handoff/docs/ — the file's content is stored as-is, including its h1 heading. Do NOT split a single source file into multiple documents; MCP indexes sections internally.

| Argument | Values | Meaning |
|---|---|---|
| `analyzed` (required) | object | The handoff_doc_analyze report, with each auto_resolved entry additionally carrying its file's 'body'. |
| `overrides` | array | Per-file AI overrides applied on top of analyzed.auto_resolved before writing. |
| `task_ids` | array | Link every imported document to these tasks (bidirectionally). |

### `handoff_doc_verify`

Work on the verification matrix of a document: which sections and items are checked, implemented and by what. Start with doc_id and action (check, uncheck, skip, set_dev_stage, set_refs, ...); each action's arguments follow.

| Argument | Values | Meaning |
|---|---|---|
| `action` (required) | `generate`, `check`, `check_all`, `skip`, `uncheck`, `sync`, `set_refs`, `set_dev_stage`, `set_priority`, `add_item`, `backfill_stable_ids`, `suggest_refs` | Verification matrix action. |
| `doc_id` (required) | string | Document id or slug to operate on. |
| `category` | string | add_item: item/sub_item category (free-extensible, e.g. 'requirement', 'visual', 'regression', 'manual'). |
| `description` | string | add_item (fragment_seq given): the new sub_item's description. Required in this form. |
| `dev_stage` | `not_started`, `in_progress`, `implemented`, `tested`, `verified` | set_dev_stage: the SubItem's implementation-progress stage. |
| `fragment_seq` | any | check/skip/uncheck/set_refs/set_dev_stage/set_priority: the section seq (VerificationItem.fragment_seq) to operate on when addressing a section item directly, or when addressing a SubItem via sub_item_index (fragment_seq is required in both of those cases). |
| `impl_refs` | array | set_refs: implementation code references (paths relative to the project directory) to attach to fragment_seq, or to its addressed sub_item when sub_item_id/sub_item_index is given. |
| `label` | string | add_item (fragment_seq omitted): the new freeform top-level item's label. Required in this form. |
| `notes` | string | check/check_all: optional free-text note. |
| `priority` | any | set_priority: the SubItem's requirement priority; null clears it. |
| `reviewer` | `ai`, `user` | check/check_all: who verified it. |
| `skip_seqs` | array | generate only: section seqs to create as 'skipped' instead of 'pending'. |
| `sub_item_id` | string | check/skip/uncheck/set_refs/set_dev_stage/set_priority: the SubItem's stable, immutable stable_id to address, instead of the parent item itself. |
| `sub_item_index` | integer | check/skip/uncheck/set_refs/set_dev_stage/set_priority: the 0-based SubItem.index within fragment_seq's sub_items to operate on, instead of the parent item itself. |
| `test_refs` | array | set_refs: test code references (paths relative to the project directory) to attach to fragment_seq, or to its addressed sub_item when sub_item_id/sub_item_index is given. |

### `handoff_doc_verify_status`

Get a document's verification matrix status: overall verification_status, progress counts (checked/skipped/pending/total/stale/percentage — v2: counts leaf items, i.e. sub_items and freeform items, spec §7.4), and (when include_items=true) every item with a computed stale flag (its content_hash_at_verify no longer matches the section's current content_hash — spec §3.5).

| Argument | Values | Meaning |
|---|---|---|
| `doc_id` (required) | string | Document id or slug to read verification status for. |
| `format` | `json`, `checklist` | Output format: 'json' (default, structured payload) or 'checklist' (Markdown checklist rendering with headings, sub_item checkboxes, refs, and categories). |
| `include_items` | boolean | Include the full per-item list (with stale detection). |

### `handoff_doc_req_list`

List requirement and test items of all documents, with filters, sorting and paging. Start with category (such as REQ) or task_id, and a limit.

| Argument | Values | Meaning |
|---|---|---|
| `category` | string | Filter: the part of SubItem.stable_id before its first '-', exact and case-sensitive (e.g. 'C07', 'REQ', 'CART'). |
| `dev_stage` | `not_started`, `in_progress`, `implemented`, `tested`, `verified` | Filter: exact match on SubItem.dev_stage; a SubItem with no dev_stage set is treated as 'not_started'. |
| `has_tests` | boolean | Filter: true = only SubItems with a non-empty test_refs; false = only SubItems with an empty test_refs. |
| `limit` | integer | Max number of items to return, after filtering/sorting. |
| `milestone_filter` | string | Filter: only SubItems whose effective milestone equals this name — the item's own '- milestone: &lt;name>' attribute, else its document's milestone (doc_save's milestone argument). |
| `offset` | integer | Number of filtered/sorted items to skip before taking limit. |
| `order` | `asc`, `desc` | Sort direction. |
| `priority` | string | Filter: exact match on SubItem.priority (e.g. 'P0'). |
| `sort` | `priority`, `category`, `dev_stage`, `stable_id` | Sort key. Ties always break on stable_id. |
| `task_id` | string | Filter: only SubItems whose task_ids contains this task id (set via handoff_update_task's requirement_ids field). |

### `handoff_doc_req_status`

Cross-document requirements progress summary — aggregates every SubItem with a stable_id across every document's verification matrix into by_status (SubItem.dev_stage counts; a SubItem with no dev_stage set counts as 'not_started'), by_priority (per-priority ...

| Argument | Values | Meaning |
|---|---|---|
| `category` | string | Filter: the part of SubItem.stable_id before its first '-', exact and case-sensitive (e.g. 'C07', 'REQ', 'CART'). |
| `priority` | string | Filter: exact match on SubItem.priority (e.g. 'P0'). |
| `tags` | array | Filter: only include documents whose tags contain at least one of these. |

### `handoff_doc_req_impact`

Reverse-trace impact analysis: given a file path (or every file changed per `git diff HEAD --name-only` when git_diff=true), finds every requirement (a SubItem with a stable_id, across every document's verification matrix) affected by a change to that file.

| Argument | Values | Meaning |
|---|---|---|
| `file` | string | File path to check impact for, relative to the project directory. Takes priority over git_diff when both are given. |
| `git_diff` | boolean | Auto-detect changed files via `git diff HEAD --name-only` in project_dir, and check impact for all of them. Ignored if file is given. |

### `handoff_doc_req_scan`

Scans source files under scope_paths for discoverable links to SubItem.stable_ids, returned as ranked suggestions only — never writes impl_refs/test_refs itself.

| Argument | Values | Meaning |
|---|---|---|
| `doc_id` | string | Scan requirements from this specific document (id or slug). Omit to scan every document's SubItems. |
| `patterns` | array | Search pattern types to apply. Defaults to all three. |
| `scope_paths` | array | File/dir paths to scan (relative to project_dir, or absolute). Defaults to the union of the target document(s)' own scope_paths. |

### `handoff_doc_req_import`

Turn the headings of an existing requirements document into tracked items. For a document without a layer; with a layer, saving the document does this.

| Argument | Values | Meaning |
|---|---|---|
| `doc_id` (required) | string | Document id or slug to import the requirement tree from. |
| `column_map` | object | Explicit gap-table column mapping, for header wording no built-in synonym recognizes (e.g. '重要度'/'Pri.' for priority, '項目' for name). |
| `dry_run` | boolean | When true (default), returns a preview without writing anything. |
| `gap_table_pattern` | string | Substring to match against heading text to locate the gap-analysis table section (used only when priority_source='gap_table'). |
| `heading_pattern` | string | Substring to match against heading text to locate the requirement-tree section. |
| `priority_source` | `gap_table`, `manual`, `none` | Where to pull each requirement's priority from. |

### `handoff_doc_reassemble`

Read a document's (by doc_id or slug) original Markdown body directly from _doc.&lt;slug>.md, restoring BOM/frontmatter, and detect drift (the body's current content hash no longer matches its recorded content_hash — e.g. edited directly outside doc_save).

| Argument | Values | Meaning |
|---|---|---|
| `doc_id` (required) | string | Document id or slug to reassemble. |
| `output_path` | string | File to write the reassembled body to: relative to the project directory, or absolute. The answer gives the absolute path. |

### `handoff_doc_repair_frontmatter`

Reports and (optionally) fixes documents whose frontmatter fails to parse — the same set handoff_doc_list's unreadable field reports.

| Argument | Values | Meaning |
|---|---|---|
| `dry_run` | boolean | Report what would change without writing anything. |
| `slug` | string | Only attempt repair on this document's slug; omit to scan every unreadable document. |

### `handoff_doc_repair_task_ids`

Repair the links between documents and tasks when they no longer agree. Call it without arguments; it is needed only after hand edits, imports or a reported mismatch.

| Argument | Values | Meaning |
|---|---|---|
| `dry_run` | boolean | Report the changes a real run would make without writing anything. |
| `task_id` | any | Only recompute the dev_stage of the requirements linked to this task, or to each of these tasks. Omit to repair the whole project. |

## Traceability

From requirement to test result: [Traceability](Traceability).

### `handoff_trace_report`

Show how far requirements are covered by specs, tests and results, and what is missing. Call it without arguments for the counts and gaps; include_items=true adds every item.

| Argument | Values | Meaning |
|---|---|---|
| `gap_kinds` | array | Restrict the gaps[] list to these kinds (V-model and requirement-tree kinds). gap_counts always covers every kind regardless of this filter. |
| `include_items` | boolean | Include a full items[] array in this call's own response, same shape _trace_report.json's items[] always carries. |
| `layers` | array | Restrict the 'in use' layer set to these layer ids for this call only. Omit/empty to use [trace] layers config, falling back to auto-detection. |
| `limit` | integer | Maximum number of gaps[] entries returned after kind-filtering. |

### `handoff_trace_next`

List what to do next for the requirements and tests, most urgent first, each with the call to make. Call it without arguments.

| Argument | Values | Meaning |
|---|---|---|
| `assignee` | string | Restricts the candidate set to items whose own SubItem.assignee matches exactly. |
| `kinds` | array | Restrict to these next-action kinds only. Omit entirely to run every kind. |
| `layers` | array | Restricts the candidate set to items whose own effective layer is one of these ids. |
| `limit` | integer | Maximum actions[] entries returned (counts toward truncated, not a hard cap on candidates considered). |
| `task_id` | string | Restricts the candidate set to this task's own requirement-linked items only. |

### `handoff_trace_lint`

Check the items and links for problems, such as requirements without a test. Call it without arguments; rules and fail_on narrow it. It writes nothing except with action="nfr_check".

| Argument | Values | Meaning |
|---|---|---|
| `action` | `lint`, `quality_prompt`, `nfr_check` | 'lint' (default): evaluate built-in + [[trace.lint.require]] rules. 'quality_prompt': return LLM prompt templates for the 29148 quality aspects. |
| `aspects` | array | action='quality_prompt' only. Restrict to these 29148 aspects. Omitted = the nine per-item aspects (every one except completeness_set). |
| `changed_only` | boolean | action='lint' only (CLI --changed-only, for pre-commit / CI gates). |
| `fail_on` | `error`, `warning` | action='lint' only. Severity that makes exit_code 1 (CLI). Default 'error'; 'warning' when changed_only=true. |
| `format` | `json`, `text` | action='lint' only. 'json' (default) \| 'text' (adds a rendered text field, for CLI display). |
| `items` | array | action='quality_prompt' or 'nfr_check'. Explicit stable_ids to generate prompts for. Omitted = every requirement-layer item. |
| `limit` | integer | action='lint' only. Maximum findings[] entries returned (counts, counts_by_rule and exit_code still reflect every match; the command line lists all). |
| `review` | object | action='nfr_check' only. Record review decisions per category, e.g. {"portability": "not_applicable"}. Persisted; not_reviewed clears a recorded decision. |
| `rules` | array | action='lint' only. Restrict evaluation to these rule/require ids. Omitted = every rule. |

### `handoff_trace_tree`

Show the requirement tree with the state of each branch. Call it without arguments, or with root and depth for a part of it. Read-only (same fully-read-only load handoff_trace_lint/handoff_trace_next use) nested view of the requirement tree (decomposition DAG).

| Argument | Values | Meaning |
|---|---|---|
| `depth` | integer | Maximum expansion depth below each root (0 = roots only). Default: unlimited. |
| `fields` | array | own.&lt;key> / subtree.&lt;key> entries to return. id/kind/parents/has_children/children are always returned. |
| `filter` | object | Keep nodes matching every given condition, plus their ancestors. |
| `layer` | string | Only roots of this layer. Unknown layer is an error. |
| `root` | string | Item id to use as the single root. Unknown id is an error. Mutually exclusive with scope. |
| `scope` | string | Item id prefix; matching items without a matching parent become the roots. Mutually exclusive with root. |

### `handoff_trace_slice`

Show the requirements, specs, tests and results around one task or item. Start with task_id or item; use it instead of the full handoff_trace_report.

| Argument | Values | Meaning |
|---|---|---|
| `depth` | integer | Maximum BFS depth from the starting set. Omit for unlimited (still stops at a cycle). |
| `direction` | `up`, `down`, `both` | Traversal direction relative to the starting set. |
| `expand` | array | stable_ids to include a re-extracted statement for. |
| `item` | string | Starting stable_id. Mutually exclusive with task_id. |
| `max_items` | integer | Maximum items[] entries returned. |
| `task_id` | string | Starting set = every stable_id this task has a requirement link to. Mutually exclusive with item. |

### `handoff_trace_update`

Change many requirement or test items, links and results in one call. Give ops, a list of {op, ...}; dry_run=true shows the change without writing. Bulk-mutation entry point over 7 op kinds in one call.

| Argument | Values | Meaning |
|---|---|---|
| `ops` (required) | array | Non-empty array of ops, each with an 'op' field naming one of upsert_item/link/unlink/set/record/clear_suspect/set_layer_status, plus that op's own arguments (see this tool's description). |
| `commit` | string | Commit used by record ops (passed through to handoff_trace_record). |
| `description` | string | propose=true: free-form description of what this delta proposes (forwarded to the created delta). |
| `dry_run` | boolean | Validate and preview every op (including a unified-diff hunk per upsert_item) without writing anything. Mutually exclusive with 'propose'. |
| `executor_id` | string | Identifier of the executor (e.g. an agent id). |
| `executor_kind` | `ai`, `human` | Who/what is applying these ops. |
| `propose` | boolean | Run the same phase-1 validation and preview as dry_run, but persist the result as a new pending handoff_trace_delta instead of discarding it or writing it to the document. |
| `task_id` | string | Default task: used by a link/unlink op that omits its own 'task', and the task the merged record run is linked to. |

### `handoff_trace_record`

Records one execution batch (a set of {item,result} pairs — e.g. one CI run or one manual verification pass) as a single new file under .handoff/runs/, and refreshes the derived runs/_latest.json cache (each item's most recent result, so trace lookups never need to rescan every run file).

| Argument | Values | Meaning |
|---|---|---|
| `results` (required) | array | One or more {item,result,note?,evidence?} entries recorded together as a single run. |
| `commit` | string | Commit this run was executed against. Defaults to `git rev-parse --short HEAD` in project_dir (empty string if that fails). |
| `executor_id` | string | Identifier of the executor (e.g. an agent id). |
| `executor_kind` | `ai`, `human` | Who/what ran this. |
| `task_id` | string | Task this run is associated with, if any. |
| `test_run_id` | string | Attributes this batch to a test run created via handoff_trace_test_run(action="create"). No existence check against its definition file. |

### `handoff_trace_ingest`

Record the results of a test run on the items the tests belong to. Start with format (cargo_json or junit_xml) and output_file.

| Argument | Values | Meaning |
|---|---|---|
| `format` (required) | `cargo_json`, `junit_xml` | Input format. |
| `commit` | string | Commit this run was executed against. Defaults to `git rev-parse --short HEAD` in project_dir (empty string if that fails). |
| `dry_run` | boolean | Parse and match without writing any run file or test_refs update. |
| `executor_id` | string | Identifier of the executor (e.g. an agent id). |
| `executor_kind` | `ai`, `human` | Who/what ran this. |
| `output` | string | Raw test-run output (libtest JSON-per-line for cargo_json, JUnit XML for junit_xml). Takes priority over output_file when both are given. |
| `output_file` | string | Path to a file containing the test-run output, relative to the project directory or absolute. Ignored if output is given. |
| `task_id` | string | Task this run is associated with, if any. |
| `test_run_id` | string | Attributes this ingestion's run to a test run created via handoff_trace_test_run(action="create"). No existence check against its definition file. |

### `handoff_trace_history`

Execution history for one V-model trace item (CLI `trace history`). Every recorded result for item across .handoff/runs/ (month subdirectories included), newest first by (executed_at, run_id).

| Argument | Values | Meaning |
|---|---|---|
| `item` (required) | string | The stable_id whose recorded results to list. |
| `limit` | integer | Maximum items[] entries returned. |

### `handoff_trace_impact`

Before a change: show which requirements, specs, tests and tasks it touches. Give one of item, doc, file or git_diff=true. Read-only impact analysis for a proposed change — never writes anything, including _trace_report.json.

| Argument | Values | Meaning |
|---|---|---|
| `doc` | string | Entry point 2: a layer document slug or id (a non-layer document is rejected). Requires proposed_body or proposed_body_file. |
| `file` | string | Entry point 3: a file path relative to the project directory. Mutually exclusive with item/doc/git_diff. |
| `git_diff` | boolean | Entry point 4: use every path `git diff HEAD --name-only` reports changed. Mutually exclusive with item/doc/file. |
| `item` | string | Entry point 1: a stable_id. Mutually exclusive with doc/file/git_diff. |
| `limit` | integer | Maximum potential[] entries returned. |
| `proposed` | string | item mode: a Markdown block that MUST start with item's own heading line (e.g. '### REQ-001 Title', then its attribute lines and body). |
| `proposed_body` | string | doc mode (required unless proposed_body_file is given): the full proposed document body. Takes priority over proposed_body_file when both are given. |
| `proposed_body_file` | string | doc mode: path (relative to the project directory, or absolute) to a file containing the full proposed document body. Ignored if proposed_body is given. |
| `proposed_file` | string | item mode: path (relative to the project directory, or absolute) to a file containing the proposed Markdown block (same rule: it must contain the item's own heading line). |

### `handoff_trace_suspect`

List what has to be looked at again because something it depends on changed, and clear it afterwards. Start with action="list"; clear needs a reason.

| Argument | Values | Meaning |
|---|---|---|
| `action` | `list`, `clear`, `baseline` | 'list' (default, read-only) \| 'clear' \| 'baseline'. |
| `dry_run` | boolean | action=baseline: preview without writing. Rejected for action=clear (use action=list to preview). |
| `evidence` | object | action=clear: optional {run_id?,commit?,note?} recorded in the audit file. |
| `executor_id` | string | Identifier of the executor (e.g. an agent id). |
| `executor_kind` | `ai`, `human` | Who/what is clearing this. |
| `include_informational` | boolean | action=list: also list suspects that affect neither a task in progress nor a recorded pass. |
| `item` | string | action=list: restrict to suspects about this stable_id. |
| `kinds` | array | action=list: restrict to these suspect kinds. |
| `layers` | array | action=list: restrict to suspects whose item is in one of these layers. |
| `limit` | integer | action=list: maximum suspects[] entries returned. |
| `reason` | string | action=clear (required): why this suspect is safe to clear, recorded in the audit file. |
| `scope` | object | action=baseline: restrict to {doc: "&lt;slug or id>"} or {layer: "&lt;id>"}. Omitted = whole project. |
| `targets` | array | action=clear (required): one or more of {item,upstream}, {item}, {upstream}, {task_id,item?}, {layer}, {result:item}. |
| `task_id` | string | action=list: restrict to suspects about this task. |

### `handoff_trace_scaffold`

Make test items from the acceptance criteria of requirements or specs. Start with doc and target_doc; mode="apply" writes them. Generates one verification-layer item per acceptance-criteria bullet of a source (left-side) item.

| Argument | Values | Meaning |
|---|---|---|
| `target_doc` (required) | string | The verification-layer document (slug or id) generated items are appended to. |
| `doc` | string | Source document (slug or id) — every item in it with an acceptance-criteria block is scaffolded. Mutually exclusive with 'items'. |
| `items` | array | Source stable_ids to scaffold acceptance criteria from. Mutually exclusive with 'doc'. |
| `limit` | integer | Maximum number of new items generated per call (skipped/idempotent ACs don't count). |
| `mode` | `preview`, `apply` | 'preview' (default) computes without writing; 'apply' appends the generated items to target_doc's body. |

### `handoff_trace_tasks`

Gather what is needed to write the tasks for requirements that nobody implements yet. Call it with mode="propose" and plan_item (or items); then write one task per deliverable with handoff_update_task.

| Argument | Values | Meaning |
|---|---|---|
| `allow_bulk` | boolean | Required for mode="apply": the user wants one task per item. |
| `default_milestone` | string | Milestone id set on every generated task whose item has no effective milestone of its own (the item's `- milestone:` attribute, else its document's milestone, always wins). |
| `estimate_hours` | number | Applied to every task this call creates (schedule.estimate_hours). Required for mode="apply" when [settings] require_estimate_hours is enabled. |
| `items` | array | Explicit stable_ids to consider. Mutually exclusive with 'select'. Omitting both scans every item in the project. |
| `limit` | integer | Maximum generated/planned entries (skipped items don't count against it). |
| `mode` | `propose`, `preview`, `apply` | 'propose' gathers what the tasks need, for you to write them. |
| `parent_id` | string | Every generated task becomes a child of this task, if given. |
| `plan_item` | string | Id of an open plan item. Without 'items', selects the requirements it covers that have no task. Implementing tasks made by mode="apply" go on it. |
| `select` | object | Restricts the scan. Mutually exclusive with 'items'. |

### `handoff_trace_propose`

Before you write a requirement: find existing items that may already cover a task, and get a template for a new one. Give task_id or title.

| Argument | Values | Meaning |
|---|---|---|
| `limit` | integer | Maximum candidates[] entries returned. |
| `notes` | string | Optional extra query text alongside 'title' (ignored when 'task_id' is given — the task's own notes are used instead). |
| `parent` | string | Requirement tree: stable_id of an existing definition-layer item to decompose. |
| `prefix` | string | Id prefix for the proposed item (e.g. 'CART'): the next free '&lt;prefix>-nnn' is proposed. |
| `task_id` | string | Loads this task's own title/notes/scope_paths as the query and placement input. Mutually exclusive with 'title'. |
| `title` | string | Query title for a task that doesn't exist yet. Mutually exclusive with 'task_id'. |

### `handoff_trace_matrix`

Export the links between requirements, specs, tests and tasks as a table. Start with format (markdown or csv); output_file writes it to a file.

| Argument | Values | Meaning |
|---|---|---|
| `format` (required) | `markdown`, `csv` | Required. Render target. |
| `include_tasks` | boolean | shape='tree' only. Include the 'tasks' column. |
| `layers` | array | Restricts/reorders the column set to these layer ids (canonical order wins over the array's own order). |
| `output_file` | string | Relative path (inside the project directory, not .handoff/) to write the rendered content to instead of returning it inline. |
| `root_layer` | string | shape='tree' only. A registered layer id to use as the row root. Default: the shallowest-level left-side layer currently in use. |
| `shape` | `tree`, `edges` | 'tree' (default): one row per root_layer item, columns = in-use layers + tasks + state + suspect. 'edges': one row per resolved refines/verifies link. |

### `handoff_trace_baseline`

Freeze the present state of all items as a baseline, list the baselines, or compare two of them. Start with action="create" and a label. Baseline snapshots, their coverage-trend index, and diffs between them.

| Argument | Values | Meaning |
|---|---|---|
| `action` | `create`, `list`, `diff` | 'create' (default, write) \| 'list' (read-only) \| 'diff' (read-only). |
| `commit` | string | action=create: commit this baseline corresponds to. Not auto-resolved if omitted. |
| `executor_id` | string | action=create: identifier of the executor (e.g. an agent id). |
| `executor_kind` | `ai`, `human` | action=create: who/what created this baseline. |
| `from` | string | action=diff (required): a baseline_id, or the literal "current" for the on-disk _trace_report.json. |
| `label` | string | action=create: free-form label (e.g. "Sprint 5 release"). |
| `limit` | integer | action=list: maximum baselines[] entries returned, newest first. |
| `tag` | string | action=create: explicit tag to record verbatim (no check against git). |
| `to` | string | action=diff (required): a baseline_id, or the literal "current" for the on-disk _trace_report.json. |

### `handoff_trace_delta`

Keep a proposed change of requirements for a person to approve: action create, list, apply or reject. Change-proposal (delta) lifecycle: create a pending bundle of ops for later human review, list/apply/reject it.

| Argument | Values | Meaning |
|---|---|---|
| `action` | `create`, `list`, `apply`, `reject` | 'create' (write) \| 'list' (default, read-only) \| 'apply' (write) \| 'reject' (write). |
| `delta_id` | string | action=apply\|reject (required): the delta to act on. |
| `description` | string | action=create: free-form description of what this delta proposes. |
| `executor_id` | string | Identifier of the executor (e.g. an agent id). |
| `executor_kind` | `ai`, `human` | Who/what is performing this action. |
| `force` | boolean | action=apply: apply even if the delta is stale (one or more target items changed since it was created). |
| `limit` | integer | action=list: maximum deltas[] entries returned, newest first. |
| `op_indices` | array | action=apply: 0-based positions within this delta's own ops array to apply. Omitted = apply all of them. |
| `ops` | array | action=create (required, non-empty): upsert_item/link/unlink/set ops only (same shapes as handoff_trace_update's own ops) — record/clear_suspect are rejected. |
| `reason` | string | action=reject: why this delta is being rejected, recorded in the delta file. |
| `status` | `pending`, `applied`, `rejected`, `all` | action=list: filter by status. |
| `task_id` | string | action=create: default task for a link/unlink op that omits its own 'task'; expanded into each such op before the delta is saved. |

### `handoff_trace_test_run`

Run a verification campaign: a checklist of items to verify, their results, and the approval. Start with action="create" and scope, then record_check for each item, then set_status. Test run definitions and dynamically-computed progress.

| Argument | Values | Meaning |
|---|---|---|
| `accept_failures` | boolean | action=set_status with status=approved: approve even though some checklist rows are fail/blocked (default false: such a campaign is refused). |
| `action` | `create`, `list`, `progress`, `get`, `record_check`, `add_evidence`, `set_status`, `delete` | 'create' (default, write) \| 'list' (read-only) \| 'progress' (read-only) \| 'get' (read-only) \| 'record_check' (write) \| 'add_evidence' (write) \| 'set_status' (write) \| 'delete' (write). |
| `approved_by` | string | action=set_status with status=approved (required): the approver. |
| `auto_checklist` | boolean | action=create: generate a pending checklist from the target items (default true). |
| `evidence` | any | action=record_check: array of evidence entries; action=add_evidence: a single entry. Each is {path, type, caption, vrt?}. |
| `item_id` | string | action=record_check/add_evidence (required): the checklist item (stable_id). |
| `label` | string | action=create: free-form label (e.g. "Sprint 5 regression"). |
| `limit` | integer | action=list: maximum test_runs[] entries returned, newest first. |
| `note` | string | action=record_check: free-form note replacing the item's note. |
| `result` | `pending`, `pass`, `fail`, `blocked`, `waived` | action=record_check (required): the verdict. |
| `scope` | object | action=create: restricts the enumerated target_items. |
| `status` | `draft`, `in_progress`, `completed`, `approved` | action=set_status (required): the target campaign_status. |
| `test_run_id` | string | action=progress/get/record_check/add_evidence/set_status/delete (required): the test run / campaign to read or update. |
| `verified_by` | string | action=record_check: who verified (defaults to the calling agent id). |

## Reports

Documents for people outside the project: [Reports and PDF](Reports-and-PDF).

### `handoff_report`

Make reports (progress, verification, weekly, effort, release and others) and take them through approval. Start with action="generate" and report_type. Report engine: generate Markdown reports from Handlebars templates and run them through an approval workflow.

| Argument | Values | Meaning |
|---|---|---|
| `action` (required) | `generate`, `templates`, `list`, `get`, `submit`, `approve`, `reject`, `publish` | Operation to perform. |
| `charts` | any | action=generate only: which charts to include. Absent or null: include all available charts (default). |
| `comment` | string | action=submit\|approve\|publish: optional note. action=reject: required reason. |
| `cover_organization` | string | format=pdf only: issuing organization shown on the cover page. Passed to conf as organization. Omit for none. |
| `cover_status` | string | format=pdf only: lifecycle status shown on the cover page, e.g. "Draft" or "Approved". Passed to conf as status. Omit for none. |
| `cover_version` | string | format=pdf only: version label shown on the cover page, e.g. "v1.2". Passed to the template's conf function as version. Omit for none. |
| `data` | object | action=generate: data made available to the template as `data`. |
| `format` | `markdown`, `pdf` | action=generate\|get: "markdown" (default, unchanged output) or "pdf". |
| `include_charts` | boolean | action=generate only (REQ-VIS-010, legacy): insert chart image references into the report (default: true; false skips them). |
| `include_toc` | boolean | format=pdf only: force the PDF's table of contents on/off (default: the template's own setting). |
| `include_trace_diagram` | boolean | action=generate only: insert the traceability link diagram into verification and completion reports as a ```mermaid `graph TD` block (default: true; false skips it). |
| `output_dir` | string | format=pdf only: directory for the PDF instead of .handoff/exports/ (relative to the project directory, no '..'; or absolute). |
| `report_id` | string | action=get\|submit\|approve\|reject\|publish (required): id returned by generate/list. |
| `report_template` | string | action=generate only: render with this template instead of the one named after report_type: .handoff/templates/&lt;name>.md.hbs first, then the built-in templates (list them with action=templates). |
| `report_type` | `verification`, `weekly`, `inspection`, `effort`, `monthly`, `milestone`, `defect`, `completion`, `daily`, `quarterly`, `yearly` | action=generate (required) \| list (filter): report kind. |
| `reviewer` | string | action=approve\|reject: reviewer name. Defaults to the calling agent id. |
| `scope` | object | action=generate: what the report covers. |
| `sections` | array | action=generate only: compose the report from these entries, in this order (see the tool description). Omit for the template's full report. |
| `status` | `draft`, `submitted`, `approved`, `revision_requested`, `published` | action=list: only reports in this status. |
| `template` | string | format=pdf only: Typst template name or path (default: report). |

## Memory

Lessons and rules that outlive a session: [Memory](Memory).

### `handoff_memory_save`

Save a long-lived project memory (lesson/rule/convention/gotcha) that future sessions should respect.

| Argument | Values | Meaning |
|---|---|---|
| `text` (required) | string | The memory body (any language). Required, non-empty. |
| `absorb_ids` | array | Memory ids to delete and record as superseded when merging. |
| `force` | boolean | Save even if a near-duplicate exists (skip the conflict response). |
| `keywords` | array | Subject keywords — nouns, technical terms, proper nouns that identify what this memory is about. |
| `kind` | `lesson`, `rule`, `convention`, `gotcha` | Memory kind. |
| `merge_into` | string | Commit an AI merge: overwrite this memory id with `text` and absorb `absorb_ids`. |
| `scope_paths` | array | Path prefixes this memory applies to (e.g. 'src/storage/'). Boosts relevance when a query touches a matching file. |
| `tags` | array | Optional tags; also indexed for similarity. |

### `handoff_memory_query`

Return the project memories most relevant to the given text/file (BM25 + scope-path boosting). Intended for automatic injection via hooks, but callable directly. Returns a JSON string {"memories":[{id,text,kind,score}],"injected_count"}.

| Argument | Values | Meaning |
|---|---|---|
| `text` (required) | string | The current prompt or context text to match against. |
| `file_paths` | array | File paths in play; basenames are added to the query and scope_paths are matched against these. |
| `limit` | integer | Maximum memories to return. |
| `mark_injected` | boolean | Record returned memories in the session sidecar (local .handoff/memory/injected/ state) so they are not re-injected in the same session. |
| `session_id` | string | Hook session id. When given, memories already injected this session (same content hash) are filtered out; an edited memory is re-injected. |
| `tool_name` | string | Name of the tool about to run (e.g. 'Edit'); added to the query. |

### `handoff_memory_delete`

Delete a project memory by id (full id or unique prefix). Use for AI-driven cleanup of stale memories. Returns a JSON string {"status":"deleted","id"}.

| Argument | Values | Meaning |
|---|---|---|
| `id` (required) | string | Memory id to delete (full id or unique prefix). |

### `handoff_memory_cleanup`

Housekeep the project memory store (safe to run at SessionStart: by default it deletes and rewrites no memory).

| Argument | Values | Meaning |
|---|---|---|
| `apply_exact_merges` | boolean | Merge exact-duplicate memories (same content hash) losslessly, deleting the absorbed files and logging memory.merged. |
| `stale_days` | integer | List memories whose updated_at is older than this many days as review candidates. |

### `handoff_memory_strip_usage_stats`

Opt-in migration for projects upgraded from v0.47.2 or earlier: remove the obsolete hit_count / last_referenced_at keys from existing memory files (they are no longer written or read). Dry-run unless apply=true.

| Argument | Values | Meaning |
|---|---|---|
| `apply` | boolean | Rewrite the files. Without it the call only reports how many files would change. |

## Brainstorm

The record behind `/brainstorm-loop`: [Decide What to Build](Decide-What-to-Build).

### `handoff_brainstorm_start`

Start a brainstorming session. Creates the session state (.handoff/brainstorm/&lt;brainstorm_id>.json), a deliberation-log document and a brainstorm-report document (both plain handoff-docs, no layer), and initializes the coverage tracker.

| Argument | Values | Meaning |
|---|---|---|
| `topic` (required) | string | Brainstorm theme (e.g. 'IoT temperature monitoring system'). |
| `initial_context` | string | The user's core idea / background, recorded at the top of the deliberation log. |
| `project_name` | string | Project name. Defaults to the topic. |
| `project_type` | string | Free-form project kind (e.g. 'gui-app', 'cli-tool'). |
| `target_milestones` | array | Milestone names this brainstorm scopes work for (no duplicates). When given, the finalized report's '## 5. |

### `handoff_brainstorm_turn`

Record one dialogue turn: appends 'Turn N' (timestamp, [topic_tag], summary, decisions, open questions) to the deliberation log, mirrors decisions into the matching report section, and updates the coverage tracker (a turn on a topic moves it not_started -> in_progress; a turn carrying decisions moves it to covered).

| Argument | Values | Meaning |
|---|---|---|
| `brainstorm_id` (required) | string | Brainstorm session id returned by handoff_brainstorm_start. |
| `summary` (required) | string | Summary of the turn (the user's statements and the AI's response). |
| `topic_tag` (required) | string | Topic discussed this turn (e.g. 'vision', 'target-users', 'scope', 'hardware'). A tag outside the required five is tracked as an optional topic. |
| `attachments` | array | Files discussed this turn. Recorded in the deliberation log and accumulated in the session state (reported as attachments_count by handoff_brainstorm_status). |
| `coverage_update` | object | Explicit coverage overrides {topic: status}, applied after the automatic update (may also activate an optional topic). |
| `decisions` | array | Matters settled this turn. |
| `open_questions` | array | Unresolved questions raised this turn. |
| `phase` | `dialogue`, `research`, `convergence` | Move the session to this phase. 'finalized' is reached only through handoff_brainstorm_finalize. |
| `resolved_questions` | array | Questions from open_questions that have been resolved by decisions in this or previous turns. |

### `handoff_brainstorm_status`

Read the current state of a brainstorming session from .handoff/brainstorm/&lt;brainstorm_id>.json (survives process restarts): {brainstorm_id, topic, phase (dialogue/research/convergence/finalized), turn_count, attachments_count, coverage, uncovered_topics, ...

| Argument | Values | Meaning |
|---|---|---|
| `brainstorm_id` (required) | string | Brainstorm session id. |

### `handoff_brainstorm_finalize`

Finish a brainstorming session: rewrites the report document into its final form (executive summary, scope in/out/undecided, priorities, research topics and requirement hints; research results already written under '## 6.

| Argument | Values | Meaning |
|---|---|---|
| `brainstorm_id` (required) | string | Brainstorm session id. |
| `executive_summary` (required) | string | Executive summary of the brainstorm. |
| `scope_in` (required) | array | In-scope items (at least one). |
| `milestone_scope` | object | Scope items per milestone {milestone: [items]}, rendered as the '### 5.5 マイルストーン別スコープ' table. |
| `priorities` | array | Priorities, highest first. |
| `requirement_hints` | array | Hand-off notes for requirement-loop. |
| `research_topics` | array | Research questions to hand to research-loop. |
| `scope_out` | array | Out-of-scope items. |
| `screen_flow` | array | GUI projects only: screen transitions as text lines (e.g. 'Home -> Settings'), rendered as section 8.2. |
| `screens` | array | GUI projects only (project_type gui-*): the screens discussed in the brainstorm, rendered as the screen table of report section 8.1. |
| `undecided` | array | Undecided matters. |
| `ux_policy` | array | GUI projects only: UX policy statements, rendered as section 8.3. |

## Other projects

Notes sent to another project: [Referrals](Referrals).

### `handoff_refer`

Send a cross-project referral (improvement request, bug report, work request) to another project's .handoff/. The target project sees it on load_context.

| Argument | Values | Meaning |
|---|---|---|
| `summary` (required) | string | One-line summary of the referral. |
| `context` | object | Additional context (branch, commit, references). |
| `details` | string | Detailed description of the referral. |
| `priority` | `low`, `medium`, `high` | Priority of the referral. |
| `referral_type` | `improvement`, `bug`, `request`, `info` | Type of referral. Defaults to 'request'. |
| `target_project` | string | Target project name (resolved via scan_dirs). Use this OR target_project_dir. |
| `target_project_dir` | string | Target project directory path (absolute). Takes precedence over target_project. |
| `tasks` | array | Suggested tasks for the target project. |

### `handoff_list_referrals`

List incoming referrals from other projects with optional status filter.

| Argument | Values | Meaning |
|---|---|---|
| `status_filter` | `open`, `acknowledged`, `resolved` | Filter by referral status. |

### `handoff_get_referral`

Get the full details of a single incoming referral by ID (summary, details, tasks with done_criteria, priority, context, status). Use this instead of reading .handoff/referrals/*.json directly.

| Argument | Values | Meaning |
|---|---|---|
| `referral_id` (required) | string | ID of the referral to retrieve (full id or a unique prefix). |

### `handoff_update_referral`

Update the status of an incoming referral (open -> acknowledged -> resolved).

| Argument | Values | Meaning |
|---|---|---|
| `referral_id` (required) | string | ID of the referral to update. |
| `status` (required) | `open`, `acknowledged`, `resolved` | New status for the referral. |

## Settings

The file `.handoff/config.toml`: [Configuration](Reference-Configuration).

### `handoff_get_config`

Read the project's handoff configuration.

### `handoff_update_config`

Update the project's handoff configuration. Pass either `updates` (individual keys) or `preset` (a named set of values), not both. `updates` replies with plain text.

| Argument | Values | Meaning |
|---|---|---|
| `confirm` | boolean | With `preset`: write even though existing values are replaced. Default false. |
| `preset` | `beginner` | Settings preset to apply to this project instead of `updates`. |
| `updates` | object | Key-value pairs to update (dot-notation keys like 'settings.session_prune_limit'). Required unless `preset` is given. |

### `handoff_update_labels`

Set the project-level label vocabulary (top-level labels array in config.toml).

| Argument | Values | Meaning |
|---|---|---|
| `labels` (required) | array | Full replacement list of project labels. |
