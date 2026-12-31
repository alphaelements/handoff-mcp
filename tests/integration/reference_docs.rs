//! The reference pages of the public wiki, generated from the program.
//!
//! `docs/reference/` holds the result, so a change of a tool, a command or a
//! setting shows up in review, and a page nobody regenerated fails here:
//!
//! ```text
//! HANDOFF_UPDATE_REFERENCE=1 cargo test --test integration reference_docs
//! ```
//!
//! The pages are copied to the wiki at a release (see CONTRIBUTING.md).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::PathBuf;

use handoff_mcp::cli::{group_actions, group_usage, tool_of, GROUPS};
use handoff_mcp::mcp::handlers::config_keys::KEYS;
use handoff_mcp::mcp::tools::all_tool_definitions;
use handoff_mcp::storage::config::Config;
use serde_json::Value;

/// Tools by what a reader looks for, in the order of the page.
const AREAS: &[(&str, &str, &[&str])] = &[
    (
        "Find your way",
        "Where the project stands and what to do next.",
        &["next_step", "doctor", "overview", "events", "dashboard"],
    ),
    (
        "Sessions",
        "What one conversation leaves to the next: [Sessions and Handover](Sessions-and-Handover).",
        &[
            "init", "load_context", "save_context", "update_session", "list_sessions",
            "get_session", "fork_session", "merge_sessions", "import_context",
        ],
    ),
    (
        "Tasks",
        "Units of work with done criteria: [Tasks](Tasks).",
        &[
            "list_tasks", "get_task", "update_task", "bulk_update_tasks", "check_criterion",
            "task_checklist", "log_time",
        ],
    ),
    (
        "Parallel work",
        "Several agents in one project: [Parallel Work](Parallel-Work).",
        &["claim_task", "release_task", "reclaim_task", "list_agents", "worktree_merge"],
    ),
    (
        "Roadmap, milestones and release",
        "The order of the work and the release: [Roadmap](Roadmap), [Accept and Release](Accept-and-Release).",
        &[
            "roadmap", "list_milestones", "add_milestone", "update_milestone",
            "remove_milestone", "release_check",
        ],
    ),
    (
        "Estimates and schedule",
        "Hours, dates and people: [Estimates and Capacity](Estimates-and-Capacity).",
        &[
            "auto_schedule", "start_project", "get_capacity", "get_metrics", "snapshot_metrics",
            "get_metrics_snapshot", "update_calendar", "list_assignees", "add_assignee",
            "update_assignee", "remove_assignee", "timer_start", "timer_stop", "timer_get_time",
        ],
    ),
    (
        "Review Board",
        "Questions that wait for a person: [Review Board](Review-Board).",
        &[
            "review_list", "review_read", "review_add", "review_update", "review_resolve",
            "review_init",
        ],
    ),
    (
        "Documents",
        "Specifications, plans and notes: [Documents](Documents).",
        &[
            "doc_save", "doc_update_section", "doc_get", "doc_list", "doc_query", "doc_tree",
            "doc_graph", "doc_trace", "doc_export", "doc_delete", "doc_analyze", "doc_import",
            "doc_verify", "doc_verify_status", "doc_req_list", "doc_req_status", "doc_req_impact",
            "doc_req_scan", "doc_req_import", "doc_reassemble", "doc_repair_frontmatter",
            "doc_repair_task_ids",
        ],
    ),
    (
        "Traceability",
        "From requirement to test result: [Traceability](Traceability).",
        &[
            "trace_report", "trace_next", "trace_lint", "trace_tree", "trace_slice",
            "trace_update", "trace_record", "trace_ingest", "trace_history", "trace_impact",
            "trace_suspect", "trace_scaffold", "trace_tasks", "trace_propose", "trace_matrix",
            "trace_baseline", "trace_delta", "trace_test_run",
        ],
    ),
    (
        "Reports",
        "Documents for people outside the project: [Reports and PDF](Reports-and-PDF).",
        &["report"],
    ),
    (
        "Memory",
        "Lessons and rules that outlive a session: [Memory](Memory).",
        &[
            "memory_save", "memory_query", "memory_delete", "memory_cleanup",
            "memory_strip_usage_stats",
        ],
    ),
    (
        "Brainstorm",
        "The record behind `/brainstorm-loop`: [Decide What to Build](Decide-What-to-Build).",
        &[
            "brainstorm_start", "brainstorm_turn", "brainstorm_status", "brainstorm_finalize",
        ],
    ),
    (
        "Other projects",
        "Notes sent to another project: [Referrals](Referrals).",
        &["refer", "list_referrals", "get_referral", "update_referral"],
    ),
    (
        "Settings",
        "The file `.handoff/config.toml`: [Configuration](Reference-Configuration).",
        &["get_config", "update_config", "update_labels"],
    ),
];

/// Key, default and meaning, in the order of the page. An empty default means
/// that the key is not set.
const SETTINGS: &[(&str, &str, &str)] = &[
    ("project.name", "", "Name of the project. Required"),
    ("project.description", "", "One sentence about it"),
    ("started_at", "", "Start date of the project. `handoff_start_project` sets it"),
    ("schedule_mode", "", "Kept for editors, like `calendar.schedule_mode`"),
    ("labels", "`[]`", "The labels that tasks may use, for selection in an editor"),
    ("settings.session_prune_limit", "", "How many closed sessions to keep. Unset or `0` keeps all of them"),
    ("settings.history_limit", "", "No longer used. Delete it with `null`"),
    ("settings.done_task_limit", "`10`", "How many finished tasks `handoff_load_context` lists"),
    ("settings.compact_task_limit", "`40`", "How many tasks it lists beside the active ones"),
    ("settings.auto_git_summary", "`true`", "Kept for older projects. The server does not read it"),
    ("settings.context_files", "`[]`", "Files the agent is told to read at the start (`suggested_reads`), as relative paths"),
    ("settings.multi_session", "`false`", "Allow several active sessions. `handoff_init` writes `true`"),
    ("settings.require_estimate_hours", "`true`", "A task needs an estimate before it is started or finished"),
    ("settings.default_estimate_hours", "", "Hours the scheduler assumes for a task without an estimate. Unset means 8"),
    ("settings.ai_estimate_multiplier", "`0.2`", "Factor from estimated hours to hours with an agent, in metrics and capacity only"),
    ("settings.schedule_stale_notice", "`true`", "Say `schedule_stale` after a change that moves the schedule"),
    ("settings.layer_missing_notice", "`true`", "Warn when a specification is saved without a layer"),
    ("settings.memory_enabled", "`true`", "Switch for the project memory"),
    ("settings.memory_dup_threshold", "`0.72`", "From this similarity on, a new memory counts as a duplicate to be merged"),
    ("settings.memory_query_limit", "`5`", "How many memories one query returns"),
    ("settings.memory_query_min_score", "`2.0`", "Memories below this relevance are not returned"),
    ("settings.memory_query_relative_threshold", "`0.3`", "Leave out a memory below this share of the best score. `0` switches it off"),
    ("settings.memory_stale_days", "`60`", "After so many days without a change a memory is listed for review"),
    ("settings.memory_injected_gc_days", "`14`", "Days to keep the note of what a session was shown. `0` keeps it"),
    ("settings.timer_provider", "`\"auto\"`", "Who measures time: `auto`, `vscode`, `mcp`, `off`"),
    ("settings.timer_authority_ttl_secs", "`30`", "How old the sign of life of the editor may be before the server measures itself"),
    ("settings.timer_idle_timeout_minutes", "`10`", "Idle minutes after which an editor may pause the timer. The server does not read it"),
    ("settings.custom_fields.**", "`{}`", "Your own keys and values. Nothing reads them"),
    ("commands.install", "", "Install the dependencies. The server hands the commands out and never runs them"),
    ("commands.build", "", "Build the project"),
    ("commands.test", "", "The whole test suite. `/bugfix-loop` needs it"),
    ("commands.lint", "", "Linter"),
    ("commands.format", "", "Formatter"),
    ("commands.typecheck", "", "Type check"),
    ("commands.smoke", "", "One command that shows that the application starts"),
    ("commands.audit", "", "Check of the dependencies for known weaknesses"),
    ("commands.test_scoped", "", "Test some targets only, for `handoff-mcp verify run`: a list, the program first, with `{targets}` or `{target}`"),
    ("commands.env.*", "", "A variable for every command `handoff-mcp verify run` starts"),
    ("commands.worktree_env.*", "", "A variable `handoff-mcp verify run` adds in a linked git worktree; `{slot}`, `{slot_dir}` and `{worktree}` are filled in"),
    ("commands.worktree_setup", "", "Prepares a linked git worktree: `verify run` starts it first until it has passed there"),
    ("commands.worktree_parallel", "", "`false` when worktrees cannot be used at the same time; `verify isolation` then says `shared`"),
    ("commands.verification.mode", "`\"per_developer\"`", "Who verifies the work in `/session-loop`: every developer (`per_developer`), or one role after the developers have written their code (`batched`)"),
    ("commands.verification.red", "by mode", "Tasks whose test must be seen to fail before the implementation: `always` (default with `per_developer`) or `bugfix_only` (default with `batched`)"),
    ("commands.**", "", "Any other command of your own"),
    ("onboarding.preset", "", "The preset that was applied last: `beginner`"),
    ("onboarding.preflight", "`\"off\"`", "Readiness check before `/session-loop` plans: `off`, `check`, `run`"),
    ("onboarding.next_step", "`false`", "Add the next step to the context"),
    ("onboarding.smoke_check", "`false`", "Run `commands.smoke` before the work of a session starts"),
    ("onboarding.release_guard", "`\"off\"`", "Release check when a milestone becomes `released`: `off`, `warn`, `block`"),
    ("onboarding.security_min_nfr", "`false`", "`/requirement-loop` asks for three decisions about security"),
    ("onboarding.command_timeout_sec", "`600`", "Seconds a command may take in the readiness check"),
    ("onboarding.smoke_timeout_sec", "`120`", "Seconds the smoke command may take"),
    ("onboarding.secret_file_patterns", "`.env`, `*.pem`, ...", "File names that must not be in the repository"),
    ("release.manual_checks", "`[]`", "Points a person confirms before a release"),
    ("session_loop.profile", "", "How thorough a run is: `express`, `standard`, `full`, `elite`. Unset lets the loop choose, never `elite`"),
    ("session_loop.decision_mode", "`\"board\"`", "Open design questions: `board` goes on and files them, `ask` asks first"),
    ("roadmap.**", "", "`auto_place`, `task_gate` and `[roadmap.defaults]`, see [Roadmap](Roadmap)"),
    ("trace.profile", "", "Which layers are kept: `minimal`, `standard`, `full`, `bugfix`, or your own"),
    ("trace.layers", "`[]`", "The layers by name. Wins over the profile"),
    ("trace.done_guard", "`\"warn\"`", "What happens when a task is finished whose requirements are not verified: `off`, `warn`, `block`"),
    ("trace.done_guard.mode", "`\"warn\"`", "The same, when the switches below are set as well"),
    ("trace.done_guard.check_suspects", "`true`", "Count links that need another look"),
    ("trace.done_guard.check_profile_layers", "`true`", "Count layers that the profile asks for and nobody wrote"),
    ("trace.done_guard.check_code_drift", "`true`", "Count code that changed after its test ran"),
    ("trace.suspect_notice.**", "`\"actionable\"`", "Which suspects are reported unasked: `actionable` (those that affect work in progress or a recorded pass) or `all`"),
    ("trace.orphan_guard.**", "`\"warn\"`", "What happens when a task without a requirement reaches `review` or `done`: `off`, `warn`, `block`"),
    ("trace.auto_layer", "`false`", "Choose the layer of a document from its type"),
    ("trace.plan_default_layer", "`\"detailed_spec\"`", "The layer `auto_layer` gives to a plan"),
    ("trace.id_prefixes.*", "", "More ID prefixes for a layer, beside the built-in ones"),
    ("trace.layer.**", "", "Layers of your own"),
    ("trace.profiles.*.extends", "", "The profile your own profile starts from"),
    ("trace.profiles.*.layers", "", "Its layers"),
    ("trace.profiles.*.implicit_acceptance", "", "Make acceptance items from acceptance criteria"),
    ("trace.profiles.*.max_generated_per_call", "", "Warn when one call creates more items than this"),
    ("trace.profiles.*.default_needs.*", "", "Which layers must cover an item of this layer. An empty list means none"),
    ("trace.lint.rules.*", "", "Severity of a rule: `error`, `warning`, `info`, `off`"),
    ("trace.lint.require", "", "Rules of your own, such as \"every P0 item needs an automated test\""),
    ("trace.requirement_gate.fail_on", "`\"error\"`", "From which severity on `/requirement-loop` sends requirements back: `error`, `warning`"),
    ("trace.requirement_gate.required_checks", "`[]`", "Checks that must run: `iso29148`, `nfr`, `completeness`"),
    ("trace.requirement_gate.skip_checks", "`[]`", "Checks to leave out"),
    ("calendar.work_hours_per_day", "`8`", "Working hours of a day"),
    ("calendar.closed_weekdays", "`[\"sat\", \"sun\"]`", "Days of the week without work"),
    ("calendar.closed_dates", "`[]`", "Single dates without work"),
    ("calendar.open_dates", "`[]`", "Single dates with work although the day is closed"),
    ("calendar.day_hours.*", "", "Hours of one weekday or date"),
    ("calendar.max_utilization", "`120`", "How full the scheduler may fill a day, in percent"),
    ("calendar.overwork_limit_percent", "`150`", "The limit that `handoff_get_capacity` reports as overwork"),
    ("calendar.max_parallel_tasks", "`1`", "Tasks one person has on the same day"),
    ("calendar.work_start_hour", "`8`", "Start of the day, for display"),
    ("calendar.work_end_hour", "`20`", "End of the day, for display"),
    ("calendar.schedule_mode", "", "`auto` or `manual`. Kept for editors, the scheduler does not read it"),
    ("assignees.*.display_name", "", "Name of a person. The part after `assignees.` is the key used in tasks"),
    ("assignees.*.color", "", "Colour in charts"),
    ("assignees.*.work_hours_per_day", "", "Differs from the calendar of the project, like the next keys"),
    ("assignees.*.closed_weekdays", "", "Days of the week without work"),
    ("assignees.*.closed_dates", "", "Single dates without work"),
    ("assignees.*.open_dates", "", "Single dates with work"),
    ("assignees.*.day_hours.*", "", "Hours of one weekday or date"),
    ("assignees.*.work_start_hour", "", "Start of the day, for display"),
    ("assignees.*.work_end_hour", "", "End of the day, for display"),
    ("milestones.*.date", "", "Target date"),
    ("milestones.*.description", "", "What it stands for"),
    ("milestones.*.version", "", "The version it ships"),
    ("milestones.*.status", "`\"planning\"`", "`planning`, `active`, `completed`, `frozen`, `released`, `cancelled`"),
    ("milestones.*.order", "", "Place in lists. Lower comes first"),
    ("milestones.*.depends_on", "`[]`", "Milestones that come before"),
    ("milestones.*.color", "", "Colour in charts"),
    ("effort_budget.total_hours", "", "Hours the project may take. `handoff_get_metrics` compares with it"),
    ("dashboard.scan_dirs", "`[\"~/pro/\"]`", "Where `handoff_dashboard` and `handoff_refer` look for projects"),
    ("dashboard.exclude_patterns", "`[]`", "Directories to leave out"),
    ("dashboard.max_depth", "`5`", "How deep to look"),
    ("worktree.handoff_root", "", "Where the shared `.handoff/` is, when it cannot be found by itself"),
    ("worktree.auto_link", "`true`", "Link a second worktree to the shared `.handoff/`"),
    ("worktree.session_loop.auto_assign", "", "No longer used"),
    ("worktree.session_loop.merge_strategy", "", "No longer used"),
    ("worktree.session_loop.max_concurrent_wts", "", "No longer used"),
    ("worktree.session_loop.auto_cleanup", "", "No longer used"),
    ("gui.default_capture_method", "", "How screenshots are taken when a requirement does not say it"),
    ("gui.capture_methods.*.command", "", "The command of a capture method"),
    ("gui.capture_methods.*.description", "", "What it is for"),
    ("test.environments.*", "", "Names of test environments, for people and scripts"),
    ("gantt_view.sort", "", "Display in the editor: `start`, `id`, `id-desc`, `status`"),
    ("gantt_view.zoom", "", "`day`, `week`, `month`"),
    ("gantt_view.mode", "", "`plan`, `actual`, `compare`"),
    ("gantt_view.group_by_milestone", "", "Display in the editor"),
    ("gantt_view.group_by_assignee", "", "Display in the editor"),
    ("gantt_view.show_workload", "", "Display in the editor"),
    ("gantt_view.filter_assignee", "", "Display in the editor"),
    ("gantt_view.workload_view", "", "Display in the editor"),
];

const GENERATED: &str =
    "*Generated from the program. Changes belong in the source of handoff-mcp, not here.*\n";

/// `text` with `<name>` kept visible: Markdown takes it for a tag, except in
/// code.
fn visible(text: &str) -> String {
    let parts = text.split('`').enumerate();
    let parts: Vec<_> = parts
        .map(|(n, part)| match n % 2 {
            0 => part.replace('<', "&lt;"),
            _ => part.to_string(),
        })
        .collect();
    parts.join("`")
}

/// Text for one cell of a table.
fn cell(text: &str) -> String {
    visible(&text.replace('\n', " ").replace('|', "\\|"))
}

/// The first sentences of `text`, up to about `limit` characters.
fn lead(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut end = 0;
    for (at, _) in text.match_indices(". ") {
        // "e.g. " and the like do not end a sentence.
        if text[..at].ends_with("e.g") || text[..at].ends_with("i.e") {
            continue;
        }
        if end > 0 && text[..at].chars().count() > limit {
            break;
        }
        end = at + 1;
    }
    let whole = text.chars().count() <= limit;
    if whole || end == 0 {
        end = text.len();
    }
    let mut shown: String = text[..end].to_string();
    if shown.chars().count() > limit * 2 {
        let cut: String = shown.chars().take(limit).collect();
        let at = cut.rfind(' ').unwrap_or(cut.len());
        shown = format!("{} ...", &cut[..at]);
    }
    shown
}

fn kind(schema: &Value) -> String {
    if let Some(values) = schema["enum"].as_array() {
        let values: Vec<_> = values
            .iter()
            .map(|v| format!("`{}`", v.as_str().map_or(v.to_string(), str::to_string)))
            .collect();
        return values.join(", ");
    }
    match &schema["type"] {
        Value::String(name) => name.clone(),
        Value::Array(names) => {
            let names: Vec<_> = names.iter().filter_map(Value::as_str).collect();
            names.join(" or ")
        }
        _ => "any".to_string(),
    }
}

fn tools_page() -> String {
    let tools = all_tool_definitions();
    let listed: BTreeSet<String> = AREAS
        .iter()
        .flat_map(|(_, _, names)| names.iter().map(|n| format!("handoff_{n}")))
        .collect();
    let known: BTreeSet<String> = tools.iter().map(|t| t.name.clone()).collect();
    assert_eq!(listed, known, "AREAS must name every tool once");

    let mut page = format!(
        "# Tool Reference\n\n{GENERATED}\nThe {} tools of the MCP server, by what they are for. \
         You do not call them yourself: tell the agent what you want, and it chooses. This page is \
         for looking up what a tool can do. The agent gets the full text of each description from \
         the server.\n\nEvery tool also takes `project_dir`, the directory of the project. Without \
         it the project directory your agent reports counts, else the current one. The same operations in a terminal: \
         [Command Reference](Reference-CLI).\n",
        tools.len()
    );
    for (title, _, _) in AREAS {
        let anchor: String = title
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == ' ')
            .map(|c| if c == ' ' { '-' } else { c })
            .collect();
        write!(page, "\n- [{title}](#{anchor})").unwrap();
    }
    page.push('\n');
    for (title, about, names) in AREAS {
        write!(page, "\n## {title}\n\n{about}\n").unwrap();
        for name in *names {
            let name = format!("handoff_{name}");
            let tool = tools.iter().find(|t| t.name == name).unwrap();
            write!(
                page,
                "\n### `{name}`\n\n{}\n",
                visible(&lead(&tool.description, 260))
            )
            .unwrap();
            let schema = &tool.input_schema;
            let required: Vec<&str> = schema["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let mut arguments: Vec<(&String, &Value)> = schema["properties"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(argument, _)| *argument != "project_dir")
                .collect();
            arguments.sort_by_key(|(argument, _)| {
                (!required.contains(&argument.as_str()), argument.to_string())
            });
            if arguments.is_empty() {
                continue;
            }
            page.push_str("\n| Argument | Values | Meaning |\n|---|---|---|\n");
            for (argument, about) in arguments {
                let must = if required.contains(&argument.as_str()) {
                    " (required)"
                } else {
                    ""
                };
                let text = lead(about["description"].as_str().unwrap_or(""), 160);
                writeln!(
                    page,
                    "| `{argument}`{must} | {} | {} |",
                    cell(&kind(about)),
                    cell(&text)
                )
                .unwrap();
            }
        }
    }
    page
}

fn cli_page() -> String {
    let mut page = format!(
        "# Command Reference\n\n{GENERATED}\nThe same program in a terminal. The commands do what \
         the tools of the same line do and print the same answer. Names of options are the argument names of \
         the tool with hyphens: `task_id` becomes `--task-id`. `handoff-mcp <command> --help` shows \
         the actions of a command.\n\nEvery command takes `--project-dir <path>`. Without a command \
         the program is the MCP server.\n"
    );
    for (group, about) in GROUPS {
        let about = about.split(" (").next().unwrap();
        write!(page, "\n## `{group}`\n\n{about}\n").unwrap();
        let Some(actions) = group_actions(group) else {
            let usage = group_usage(group).expect("a group without actions has a usage text");
            write!(page, "\n```text\n{}\n```\n", usage.trim_end()).unwrap();
            continue;
        };
        page.push_str("\n| Command | What it does | Tool |\n|---|---|---|\n");
        for (action, help) in actions {
            let command = format!("handoff-mcp {group} {action}");
            let tool = match *group {
                "init" => "`handoff_init`".to_string(),
                _ => tool_of(group, action).map_or(String::new(), |t| format!("`{t}`")),
            };
            writeln!(
                page,
                "| `{}` | {} | {tool} |",
                command.trim_end(),
                cell(help)
            )
            .unwrap();
        }
    }
    page
}

fn configuration_page() -> String {
    let known: BTreeSet<&str> = KEYS.iter().copied().collect();
    let listed: BTreeSet<&str> = SETTINGS.iter().map(|(key, _, _)| *key).collect();
    assert_eq!(listed, known, "SETTINGS must name every key once");

    let mut page = format!(
        "# Configuration Reference\n\n{GENERATED}\nThe settings of a project are in \
         `.handoff/config.toml`. Ask the agent to change one, or use the command. Both check the key \
         and the value:\n\n```bash\nhandoff-mcp config get\nhandoff-mcp config update --updates \
         '{{\"settings.done_task_limit\": 20}}'\n```\n\nA key is written with dots: \
         `settings.done_task_limit` is the key `done_task_limit` in the section `[settings]`. `*` \
         stands for a name you choose, and `null` removes a key. You can start without changing \
         anything.\n"
    );
    let mut section = "";
    for (key, default, meaning) in SETTINGS {
        let this = match key.split_once('.') {
            Some((section, _)) => section,
            None => "project",
        };
        if this != section {
            section = this;
            write!(
                page,
                "\n## `[{section}]`\n\n| Key | Default | Meaning |\n|---|---|---|\n"
            )
            .unwrap();
        }
        let shown = key.replace(".**", ".*");
        let default = if default.is_empty() {
            "not set"
        } else {
            default
        };
        writeln!(
            page,
            "| `{shown}` | {} | {} |",
            cell(default),
            cell(meaning)
        )
        .unwrap();
    }
    page
}

/// The defaults the page states are those of the program.
#[test]
fn the_defaults_of_the_configuration_page_are_true() {
    let config: Config = toml::from_str("[project]\nname = \"x\"\n").unwrap();
    let config = serde_json::to_value(&config).unwrap();
    let mut checked = 0;
    for (key, default, _) in SETTINGS {
        let Some((section @ ("settings" | "dashboard"), name)) = key.split_once('.') else {
            continue;
        };
        let actual = &config[section][name];
        if actual.is_null() {
            let optional = default.is_empty() || matches!(*default, "`[]`" | "`{}`");
            assert!(
                optional,
                "{key}: the program has no default, the page says {default}"
            );
            continue;
        }
        let stated: Value = serde_json::from_str(default.trim_matches('`')).unwrap();
        assert_eq!(&stated, actual, "{key}");
        checked += 1;
    }
    assert!(checked > 20, "only {checked} defaults were compared");
}

#[test]
fn the_reference_pages_are_up_to_date() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("docs/reference");
    // The crate package, which cargo gives this file, comes without docs/.
    if root.join("Cargo.toml.orig").exists() {
        return;
    }
    let update = std::env::var_os("HANDOFF_UPDATE_REFERENCE").is_some();
    let mut stale = Vec::new();
    for (name, page) in [
        ("Reference-Tools.md", tools_page()),
        ("Reference-CLI.md", cli_page()),
        ("Reference-Configuration.md", configuration_page()),
    ] {
        let path = dir.join(name);
        if update {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &page).unwrap();
        }
        let kept = std::fs::read_to_string(&path).unwrap_or_default();
        // A checkout on Windows may have changed the line ends.
        if kept.replace("\r\n", "\n") != page {
            stale.push(name);
        }
    }
    assert!(
        stale.is_empty(),
        "{stale:?} in docs/reference differ from the program. Regenerate them: \
         HANDOFF_UPDATE_REFERENCE=1 cargo test --test integration reference_docs"
    );
}
