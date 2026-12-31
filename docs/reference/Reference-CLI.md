# Command Reference

*Generated from the program. Changes belong in the source of handoff-mcp, not here.*

The same program in a terminal. The commands do what the tools of the same line do and print the same answer. Names of options are the argument names of the tool with hyphens: `task_id` becomes `--task-id`. `handoff-mcp <command> --help` shows the actions of a command.

Every command takes `--project-dir <path>`. Without a command the program is the MCP server.

## `init`

Initialize handoff tracking for a project

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp init` | Initialize handoff tracking (--project-name &lt;name> [--preset beginner]) | `handoff_init` |

## `task`

Task management

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp task list` | List tasks (--status-filter, --assignee-filter, --milestone-filter, --priority-filter, --label-filter) | `handoff_list_tasks` |
| `handoff-mcp task get` | Get task detail (--task-id &lt;id>) | `handoff_get_task` |
| `handoff-mcp task update` | Create or update a task (--id, --title, --status, --priority, --assignee, ...; --origin-task-id &lt;id> on creation puts it on the plan item of that task; --agent-id &lt;id> renews your claim's lease and warns about someone else's claim) | `handoff_update_task` |
| `handoff-mcp task check` | Toggle done_criteria item (--task-id, --criterion-index, --checked) | `handoff_check_criterion` |
| `handoff-mcp task bulk-update` | Bulk update tasks (--updates '[{...}]') | `handoff_bulk_update_tasks` |
| `handoff-mcp task log-time` | Log hours worked (--task-id, --hours) | `handoff_log_time` |
| `handoff-mcp task import` | Import context from document (--source '{...}') | `handoff_import_context` |
| `handoff-mcp task claim` | Claim a task for exclusive work (--task-id, --agent-id &lt;id> required, --session-id, --lease-ttl &lt;seconds>) | `handoff_claim_task` |
| `handoff-mcp task release` | Release a claim as its owner (--task-id, --agent-id &lt;id> required, --revert-status, --reason) | `handoff_release_task` |
| `handoff-mcp task reclaim` | Forcibly release anyone's claim (--task-id, --reason, --agent-id &lt;id> to record who did it) | `handoff_reclaim_task` |

## `session`

Session management

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp session load` | Load context at session start (--session-id) | `handoff_load_context` |
| `handoff-mcp session save` | Save context at session end (--summary, --session-status, --plan-scope '&lt;JSON>', --plan-approval record\|clear, --plan-approval-add &lt;ids>, --track main\|bugs\|both, ...) | `handoff_save_context` |
| `handoff-mcp session list` | List sessions (--status-filter, --limit) | `handoff_list_sessions` |
| `handoff-mcp session get` | Get session detail (--session-id) | `handoff_get_session` |
| `handoff-mcp session update` | Update active session (--add-decision '{...}', ...) | `handoff_update_session` |

## `config`

Configuration

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp config get` | Read project config | `handoff_get_config` |
| `handoff-mcp config update` | Update config (--updates '{...}' \| --preset beginner [--confirm]) | `handoff_update_config` |

## `roadmap`

Plan roadmap

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp roadmap next` | What to do next, read-only (--selector &lt;name>, --session-id, --limit 1-20, --override name=value, repeatable); exit 0 decided, 3 ambiguous, 1 error | `handoff_roadmap` |
| `handoff-mcp roadmap status` | Progress of the plans, read-only (--selector &lt;name> or --all, --session-id, --format json\|markdown); exit 0 decided, 3 ambiguous, 1 error | `handoff_roadmap` |
| `handoff-mcp roadmap configure` | Change the settings of a plan document (--doc-id &lt;id\|slug>, --set name=value and --reset name, repeatable, --confirmed, --questionnaire, --session-id); --set profile=null stores none | `handoff_roadmap` |

## `worktree`

Git worktrees

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp worktree merge` | Merge a branch into the branch of the primary worktree (--branch, --into, --commit, --allow-default-branch, --dry-run, --cleanup false); exit 0 merged or would merge, 1 refused or error | `handoff_worktree_merge` |

## `memory`

Project memory

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp memory save` | Save a memory (--text, --kind, --tags, --scope-paths, --force) | `handoff_memory_save` |
| `handoff-mcp memory query` | Query memories (--text, --limit, --session-id) | `handoff_memory_query` |
| `handoff-mcp memory delete` | Delete a memory (--id) | `handoff_memory_delete` |
| `handoff-mcp memory cleanup` | Housekeep memory store (--apply-exact-merges, --stale-days) | `handoff_memory_cleanup` |
| `handoff-mcp memory strip-usage-stats` | Remove obsolete hit_count/last_referenced_at keys from memory files (dry-run unless --apply) | `handoff_memory_strip_usage_stats` |

## `referral`

Cross-project referrals

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp referral send` | Send a referral to another project (--summary, --target-project, ...) | `handoff_refer` |
| `handoff-mcp referral list` | List incoming referrals (--status-filter) | `handoff_list_referrals` |
| `handoff-mcp referral get` | Get referral detail (--referral-id) | `handoff_get_referral` |
| `handoff-mcp referral update` | Update referral status (--referral-id, --status) | `handoff_update_referral` |

## `assignee`

Team members

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp assignee list` | List team members | `handoff_list_assignees` |
| `handoff-mcp assignee add` | Add assignee (--key, --display-name, ...) | `handoff_add_assignee` |
| `handoff-mcp assignee update` | Update assignee (--key, --display-name, ...) | `handoff_update_assignee` |
| `handoff-mcp assignee remove` | Remove assignee (--key) | `handoff_remove_assignee` |

## `milestone`

Milestones

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp milestone list` | List milestones | `handoff_list_milestones` |
| `handoff-mcp milestone add` | Add milestone (--name, --date, --description) | `handoff_add_milestone` |
| `handoff-mcp milestone update` | Update milestone (--name, --date, --description, --status, --force; a move to `released` consults the release check when [onboarding] release_guard is warn or block) | `handoff_update_milestone` |
| `handoff-mcp milestone remove` | Remove milestone (--name) | `handoff_remove_milestone` |

## `release-check`

Pre-release check of a milestone: <milestone> [--run] [--confirm <ids>]

```text
handoff-mcp release-check — pre-release check of a milestone

USAGE:
    handoff-mcp release-check <milestone> [--run] [--confirm <id>[,<id>...]]
                                          [--project-dir <path>]

    Prints the check as JSON: {milestone, ok, items, commands_to_run}.

OPTIONS:
    --run                   Run the [commands] test / smoke / audit commands and judge
                            their results (without it, those items are `skip`)
    --confirm <ids>         Record manual items as confirmed, e.g. manual:docs_updated
    --project-dir <path>    Project directory (default: current directory)
    -h, --help              Print this help

EXIT CODE:
    0  every item passed
    1  an item failed, was skipped, or waits for a person
    2  the check could not be carried out (usage error, unknown milestone)
```

## `verify`

Run a check of [commands] and record it: run <name> [--target <target>], status [<name>], isolation, plan, snapshot --name <name>, changes --since <name>, session start|end|decline

```text
handoff-mcp verify — run a check of the project and record it

USAGE:
    handoff-mcp verify run <name> [--target <target>]... [--timeout <seconds>]
                                  [--project-dir <path>]
    handoff-mcp verify status [<name>...] [--project-dir <path>]
    handoff-mcp verify isolation [--project-dir <path>]
    handoff-mcp verify plan [--mode <mode>] [--red <policy>]
                            [--task <id>]... [--project-dir <path>]
    handoff-mcp verify snapshot --name <name> [--project-dir <path>]
    handoff-mcp verify changes --since <name> [--project-dir <path>]
    handoff-mcp verify session start --name <name> [--project-dir <path>]
    handoff-mcp verify session end --name <name> --mode <mode> [--red <policy>]
                                   [--rework <count>] [--not-comparable <reason>]
                                   [--project-dir <path>]
    handoff-mcp verify session decline [--project-dir <path>]

    run     Run a command of [commands] in .handoff/config.toml with the variables of
            [commands.env], print the result as JSON and record it. <name> is test, lint,
            format, typecheck, ... or test_scoped, which tests the given targets only.
            Without test_scoped, test runs instead; without typecheck, lint.
            In a linked git worktree it also gets [commands.worktree_env], and
            [commands] worktree_setup runs first until it has passed there.
    status  Compare the newest record of each command with the project as it is now:
            fresh, stale (files, the command or its variables changed), missing, unknown.
            Without names: every command that was run in this directory. A failure of
            test_scoped counts until its targets are run again.
    isolation
            Say whether worktrees used at the same time write their build output to
            different places: shared, separate or unverified. Runs and writes nothing.
    plan    Say how the work of a session is verified, as the `verification` argument
            of the session-execute workflow: mode and red from the options,
            else [commands.verification], else the default; which commands are defined; and for each task, whether it fixes a bug and which tests
            cover its scope. Runs and writes nothing.
    snapshot
            Remember what every file of the working tree holds now. The first snapshot
            of a name stays; the 20 newest are kept.
    changes Say which files changed since a snapshot, whether only commands of
            `verify run` changed them, how often each command ran since, and
            what identifies the definition of each command now. Not seen:
            an edit before the snapshot, and one by hand while a command runs.
    session Measure how long the checks of a session took. start remembers the time;
            end sums up the runs recorded since: how many of each command, how long,
            and for how much of the time one was running. When that is more than half
            of it in three sessions, plan shows the other mode as `suggestion`;
            decline keeps it from doing so until the mode or a command changes.

OPTIONS:
    --target <target>       What test_scoped tests; once per target
    --timeout <seconds>     Stop the command after this time, with all it started
                            (default: [onboarding] command_timeout_sec, else 600)
    --mode <mode>           per_developer (default) or batched
    --red <policy>          Tasks whose test must be seen to fail first: always
                            (default with per_developer) or bugfix_only (with batched)
    --task <id>             A task of the session; once per task
    --rework <count>        How often work was fixed or sent back in the session
    --not-comparable <reason>
                            The session could not have run in the other mode: measure it,
                            but base no suggestion on it
    --name, --since <name>  A snapshot or session: letters, digits, '-', '_' and '.'
    --project-dir <path>    Project directory (default: the current directory, even
                            when CLAUDE_PROJECT_DIR names another one)
    -h, --help              Print this help

EXIT CODE:
    0  run: it passed. status: every command listed passed and is fresh.
       isolation: separate or unverified. plan, snapshot, changes: done,
       whether or not anything changed
    1  run: it failed. status: a command failed, or its record does not hold.
       isolation: shared
    2  nothing could be run or compared (usage, configuration or setup error)
    3  run: stopped because its time was up
```

## `calendar`

Calendar settings

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp calendar update` | Update calendar settings (--work-hours-per-day, --closed-weekdays, ...) | `handoff_update_calendar` |

## `labels`

Project labels

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp labels update` | Set project labels (--labels a,b,c) | `handoff_update_labels` |

## `project`

Project lifecycle

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp project start` | Set project start date (--start-date, --shift-dates) | `handoff_start_project` |

## `metrics`

Project metrics

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp metrics` | Get project metrics (--assignee) | `handoff_get_metrics` |
| `handoff-mcp metrics snapshot` | Write today's metrics + task-list snapshot | `handoff_snapshot_metrics` |
| `handoff-mcp metrics snapshot-at` | Restore the task state as of a past day (--date YYYY-MM-DD) | `handoff_get_metrics_snapshot` |

## `capacity`

Work capacity

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp capacity` | Get work capacity (--start-date, --end-date, --assignee) | `handoff_get_capacity` |

## `schedule`

Auto-scheduler

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp schedule` | Run auto-scheduler (--dry-run, --assignee-filter, --start-date) | `handoff_auto_schedule` |

## `dashboard`

Cross-project dashboard

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp dashboard` | Show cross-project dashboard (--scan-dirs, --include-completed) | `handoff_dashboard` |

## `next-step`

Recommended next step for the project

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp next-step` | Print the project's state and the one operation to do next, as JSON {state, action, facts} | `handoff_next_step` |

## `timer`

Timer coordination

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp timer start` | Start timer for task (--task-id) | `handoff_timer_start` |
| `handoff-mcp timer stop` | Stop timer for task (--task-id) | `handoff_timer_stop` |
| `handoff-mcp timer get` | Get timer state (--task-id) | `handoff_timer_get_time` |

## `doc`

Document management

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp doc save` | Create or update a document (--slug, --title, --layer, --body or --body-file &lt;path>) | `handoff_doc_save` |
| `handoff-mcp doc get` | Read a document (--doc-id, --format full\|meta\|section, --seq) | `handoff_doc_get` |
| `handoff-mcp doc list` | List documents (--layer, --doc-type, --tags, --query, --limit) | `handoff_doc_list` |
| `handoff-mcp doc query` | Search documents (--text, --task-id, --limit) | `handoff_doc_query` |
| `handoff-mcp doc tree` | Document hierarchy tree (--doc-id) | `handoff_doc_tree` |
| `handoff-mcp doc verify` | Verify a document's sections and sub-items (--doc-id, --action check\|uncheck\|skip\|..., --fragment-seq N[,M], --sub-item-id ID \| --sub-item-index N, --priority P0..P3\|null, --notes) | `handoff_doc_verify` |
| `handoff-mcp doc verify-status` | Get verification status of a document (--doc-id) | `handoff_doc_verify_status` |
| `handoff-mcp doc req-list` | List requirement items (--category, --dev-stage, --sort, --limit) | `handoff_doc_req_list` |
| `handoff-mcp doc req-scan` | Scan for requirements in a document (--doc-id) | `handoff_doc_req_scan` |
| `handoff-mcp doc req-status` | Requirement status summary | `handoff_doc_req_status` |
| `handoff-mcp doc req-impact` | Requirements affected by a file or the uncommitted changes (--file, --git-diff) | `handoff_doc_req_impact` |
| `handoff-mcp doc req-import` | Import requirements from a document (--doc-id) | `handoff_doc_req_import` |
| `handoff-mcp doc import` | Import the files `doc analyze` found (--analyzed '{...}' with its output, --overrides, --task-ids) | `handoff_doc_import` |
| `handoff-mcp doc delete` | Delete a document (--doc-id) | `handoff_doc_delete` |
| `handoff-mcp doc analyze` | Analyze the document files under a directory (--path) | `handoff_doc_analyze` |
| `handoff-mcp doc graph` | Document relationship graph | `handoff_doc_graph` |
| `handoff-mcp doc update-section` | Update one section (--doc-id, --seq, --new-content, --expected-hash) | `handoff_doc_update_section` |
| `handoff-mcp doc reassemble` | Reassemble document from sections (--doc-id) | `handoff_doc_reassemble` |
| `handoff-mcp doc export` | Export documents as PDF (--doc-id &lt;id> \| --doc-ids a,b,c, --format pdf, --output-dir, --template, --include-toc, --cover-version/--cover-status/--cover-organization, --bundle [--bundle-title &lt;t>] to merge --doc-ids into one PDF, --enrich false for plain output without requirement meta blocks) | `handoff_doc_export` |
| `handoff-mcp doc repair-frontmatter` | Repair document frontmatter (--slug, --dry-run) | `handoff_doc_repair_frontmatter` |
| `handoff-mcp doc repair-task-ids` | Repair requirement task_ids and dev_stage (--dry-run previews without writing; --task-id t1,t2 only recomputes the dev_stage of the requirements those tasks link) | `handoff_doc_repair_task_ids` |
| `handoff-mcp doc lock` | Hold .handoff/docs.lock until stdin closes, for programs without flock (--hold, --max-hold-ms N). While holding it, do not call commands that write documents |  |

## `report`

Reports

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp report generate` | Generate a report (--report-type verification\|weekly\|inspection\|effort\|monthly\|milestone\|defect\|completion\|daily\|quarterly\|yearly, --scope '{...}', --data '{...}') | `handoff_report` |
| `handoff-mcp report list` | List reports (--report-type, --status) | `handoff_report` |
| `handoff-mcp report get` | Get report metadata and Markdown body (--report-id) | `handoff_report` |
| `handoff-mcp report submit` | Submit a draft/revision_requested report for review (--report-id, --comment) | `handoff_report` |
| `handoff-mcp report approve` | Approve a submitted report (--report-id, --reviewer, --comment) | `handoff_report` |
| `handoff-mcp report reject` | Request revision of a submitted report (--report-id, --reviewer, --comment) | `handoff_report` |
| `handoff-mcp report publish` | Publish an approved report (--report-id, --comment) | `handoff_report` |

## `review`

User Review Board

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp review lock` | Hold .handoff/review_board.lock until stdin closes, for programs without flock (--hold, --max-hold-ms N). While holding it, do not call commands that write the review board |  |

## `trace`

V-model trace graph

| Command | What it does | Tool |
|---|---|---|
| `handoff-mcp trace report` | Rebuild and write _trace_report.json, print the result (--layers, --gap-kinds, --limit, --include-items) | `handoff_trace_report` |
| `handoff-mcp trace record` | Record execution results (--results '[{...}]', --task-id, --executor-kind) | `handoff_trace_record` |
| `handoff-mcp trace slice` | Progressive-disclosure neighborhood view (--task-id or --item, --direction, --depth, --expand, --max-items) | `handoff_trace_slice` |
| `handoff-mcp trace history` | Execution history for one item, newest first (--item, --limit) | `handoff_trace_history` |
| `handoff-mcp trace ingest` | Ingest a cargo/JUnit test run and record matched results (--format cargo_json\|junit_xml, --output-file, --task-id, --dry-run) | `handoff_trace_ingest` |
| `handoff-mcp trace scaffold` | Generate verification items from acceptance criteria (--items or --doc, --target-doc, --mode preview\|apply, --limit) | `handoff_trace_scaffold` |
| `handoff-mcp trace suspect` | Derive/manage suspect links, tasks, and results (--action list\|clear\|baseline, --item, --task-id, --kinds, --targets '[...]', --reason, --dry-run) | `handoff_trace_suspect` |
| `handoff-mcp trace impact` | Impact analysis for a proposed change (--item [--proposed-file F] \| --doc --proposed-body-file F \| --file PATH \| --git-diff, --limit) | `handoff_trace_impact` |
| `handoff-mcp trace lint` | Lint the trace graph; exit code 0=clean 1=findings 2=no verdict: usage/config error, or a task could not be read (--format text\|json, --fail-on error\|warning, --rules a,b, --limit, --changed-only to gate on code_drift/missing_profile_layer for files in git diff HEAD) | `handoff_trace_lint` |
| `handoff-mcp trace propose` | Suggest existing items that may already cover a task, plus a template for a new one (--task-id or --title, --notes, --parent ID to propose a decomposition child, --prefix ID_PREFIX for the new item's id, --limit) | `handoff_trace_propose` |
| `handoff-mcp trace tasks` | Gather what the tasks of requirements nobody implements yet need (--mode propose, --plan-item ID or --items a,b), or make one task per item (--mode preview\|apply --allow-bulk, --items or --layers/--gap-kinds/--dev-stage, --plan-item while a plan is active, --parent-id, --estimate-hours), --limit | `handoff_trace_tasks` |
| `handoff-mcp trace matrix` | Export the trace graph as a flat tree/edges table (--format markdown\|csv, --shape tree\|edges, --root-layer, --layers a,b, --include-tasks, --output FILE) | `handoff_trace_matrix` |
| `handoff-mcp trace next` | Rank next actions across the trace graph into 10 kinds, each with a suggested follow-up call (--task-id T, --layers a,b, --assignee KEY, --kinds a,b, --limit N) | `handoff_trace_next` |
| `handoff-mcp trace update` | Bulk-mutate items/links/runtime fields/results/suspects in one call (--ops '[{"op":...}, ...]', --task-id, --dry-run, --executor-kind, --executor-id, --commit) | `handoff_trace_update` |
| `handoff-mcp trace tree` | Nested requirement tree with per-node roll-up; exit code 2 on invalid parameters (--root ID \| --scope PREFIX, --depth N, --layer L, --filter-state S,.., --filter-priority P,.., --filter-suspect, --gaps-only, --filter-kind K,.., --fields own.x,subtree.y, --format json\|text) | `handoff_trace_tree` |
| `handoff-mcp trace test-run` | Verification campaigns (--action create\|list\|get\|progress\|record_check\|add_evidence\|set_status\|delete, --test-run-id, --item-id, --result, --note, --evidence, --status, --scope, --label) | `handoff_trace_test_run` |
