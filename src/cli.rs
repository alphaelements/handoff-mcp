//! CLI subcommand routing layer.
//!
//! Translates `handoff-mcp <group> <action> [--key value ...]` into a
//! `serde_json::Value` and delegates to the existing MCP handler. All output
//! goes to stdout as JSON for programmatic consumption.

use std::io::Write;

use serde_json::{json, Value};

use crate::mcp::handlers;

mod claim;
mod doc_lock;

/// Entry point called from `main()` when `args[1]` matches a known CLI group.
/// Returns the exit code — 0 = success, 1 = error, **except** for `trace
/// lint` (wiki/260-vmodel-m2-design.md §4.3/§5.3, M2-08), which returns its
/// own 3-way contract instead: 0 = no finding at/above `fail_on`, 1 = at
/// least one, 2 = usage/config error. `dispatch`'s `Ok` case for this one
/// action is the handler's full JSON response (`{findings, counts,
/// exit_code, warnings, text?}`) — `exit_code` there is what this function
/// surfaces as the process exit code, and `text` (present only when
/// `format=text` was requested) is printed instead of the raw JSON so a
/// human running the CLI doesn't have to parse it back out themselves. Any
/// `Err` for this action (an unknown `rules` id, an invalid `fail_on`/
/// `format` value, an invalid `[trace.lint]` config entry, plus any other
/// failure — a missing `.handoff/`, a corrupt `config.toml`) is treated
/// as usage/config error territory (exit 2), not the generic exit-1 "error"
/// every other CLI action uses — "the whole 0/1/2 contract is this one
/// action's own thing" was judged simpler and more predictable for a CI
/// script's `$?` check than trying to subdivide this handler's own error
/// paths into "really a 1" vs "really a 2".
pub fn run(args: &[String]) -> i32 {
    // A CLI invocation has no stable identity of its own: tools must not
    // invent an agent for it (`handoff_load_context` would otherwise register
    // a new one per call).
    crate::mcp::router::mark_cli_process();
    // `release-check <milestone>` takes a positional argument and has its own
    // exit-code contract (and, with `--run`, executes the project's commands),
    // so it does not go through the generic flag-to-tool mapping.
    if args.first().map(String::as_str) == Some(RELEASE_CHECK_COMMAND) {
        return crate::release::cli::run(&args[1..]);
    }
    // `doc lock` runs until its caller lets go and has no MCP tool.
    if args.first().map(String::as_str) == Some("doc")
        && args.get(1).map(String::as_str) == Some(doc_lock::ACTION)
    {
        return doc_lock::run(&args[2..]);
    }
    let is_trace = args.first().map(String::as_str) == Some("trace");
    let action = args.get(1).map(String::as_str);
    let is_trace_lint = is_trace && action == Some("lint");
    // `trace tree` (wiki/300 SPEC-TREE-009): any failure — an invalid
    // parameter, an unknown root / layer, a missing `.handoff/` — is exit 2.
    let is_trace_tree = is_trace && action == Some("tree");
    // `trace update` reports a rejected or half-applied batch as a normal
    // response with a `failed` object; the exit code has to say so too.
    let is_trace_update = is_trace && action == Some("update");
    let result = dispatch(args);
    match result {
        Ok(output) if is_trace_lint => print_trace_lint_output(&output),
        Ok(output) if is_trace_update && trace_update_failed(&output) => {
            println!("{output}");
            1
        }
        Ok(output) => {
            println!("{output}");
            0
        }
        Err(e) => {
            let err = json!({ "error": format!("{e:#}") });
            println!(
                "{}",
                serde_json::to_string_pretty(&err).unwrap_or_else(|_| err.to_string())
            );
            if is_trace_lint || is_trace_tree {
                2
            } else {
                1
            }
        }
    }
}

/// The `release-check` command (see [`crate::release::cli`]).
const RELEASE_CHECK_COMMAND: &str = "release-check";

/// Whether a `trace update` response carries a `failed` op. The handler
/// answers `Ok` with `{"applied": [...], "failed": {...}}` for both a
/// validation rejection (nothing written) and a write-time failure (earlier
/// categories already on disk), so the CLI has to inspect the body. A body
/// that is not JSON cannot name a failed op, so it counts as "no failure
/// reported" (the handler always answers JSON on `Ok`).
fn trace_update_failed(output: &str) -> bool {
    serde_json::from_str::<Value>(output)
        .ok()
        .and_then(|v| v.get("failed").map(|f| !f.is_null()))
        .unwrap_or(false)
}

/// The `trace tree` output format (`--format json|text`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum TreeFormat {
    Json,
    Text,
}

/// Takes `--format` out of `trace tree`'s arguments: it is a CLI-only flag
/// (the MCP tool always answers JSON). For `text`, `fields` is dropped too —
/// a text line always needs the full roll-up.
fn take_tree_format(arguments: &mut Value) -> anyhow::Result<TreeFormat> {
    let Some(map) = arguments.as_object_mut() else {
        return Ok(TreeFormat::Json);
    };
    let format = match map.remove("format") {
        None => TreeFormat::Json,
        Some(Value::String(s)) if s == "json" => TreeFormat::Json,
        Some(Value::String(s)) if s == "text" => TreeFormat::Text,
        Some(other) => anyhow::bail!("--format must be 'json' or 'text', got {other}"),
    };
    if format == TreeFormat::Text {
        map.remove("fields");
    }
    Ok(format)
}

/// Renders `trace tree`'s JSON response as text; its `warnings` go to
/// stderr so stdout stays a pure tree.
fn render_tree_text(output: &str) -> anyhow::Result<String> {
    let response: Value = serde_json::from_str(output)?;
    if let Some(warnings) = response.get("warnings").and_then(Value::as_array) {
        for warning in warnings {
            match warning {
                Value::String(message) => eprintln!("warning: {message}"),
                other => {
                    let text = |key: &str| other.get(key).and_then(Value::as_str).unwrap_or("");
                    eprintln!("warning: {} {}", text("code"), text("message"));
                }
            }
        }
    }
    Ok(crate::trace::tree_view::render_text(&response)
        .trim_end_matches('\n')
        .to_string())
}

/// Prints `trace lint`'s own response (`output`'s JSON) and returns its
/// `exit_code` — prints the `text` field instead of the raw JSON when
/// present (`format=text`'s CLI-oriented rendering, see `run()`'s doc
/// comment), with the response's `warnings` on stderr so that stdout holds
/// findings only. Falls back to exit code 2 (not 0, M2-08 rework, reviewer round 1
/// MAJOR finding) and the raw JSON on a parse failure that should never
/// happen in practice (the handler always returns this shape on `Ok`) — a
/// shape this binary can no longer produce is exactly the "something about
/// this run's configuration/output is wrong" territory `run()`'s own doc
/// comment reserves exit 2 for, not a silent "nothing to report" exit 0.
fn print_trace_lint_output(output: &str) -> i32 {
    let Ok(parsed) = serde_json::from_str::<Value>(output) else {
        println!("{output}");
        return 2;
    };
    match parsed.get("text").and_then(|t| t.as_str()) {
        Some(text) => {
            print!("{text}");
            print_lint_warnings(&parsed);
        }
        None => println!("{output}"),
    }
    parsed
        .get("exit_code")
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32
}

/// `trace lint --format text`'s warnings. `eprintln!` panics when standard
/// error is closed, which would replace the exit code; a warning nobody can
/// read is dropped and the exit code still carries the verdict.
fn print_lint_warnings(response: &Value) {
    let warnings = response.get("warnings").and_then(Value::as_array);
    for warning in warnings.into_iter().flatten().filter_map(Value::as_str) {
        let _ = writeln!(std::io::stderr(), "warning: {warning}");
    }
}

fn dispatch(args: &[String]) -> anyhow::Result<String> {
    let group = args.first().map(String::as_str).unwrap_or("");
    let second = args.get(1).map(String::as_str).unwrap_or("");

    // If the second arg is a flag (starts with --), treat it as no action.
    let (action, flag_args) = if second.starts_with("--") || second.is_empty() {
        ("", if args.len() > 1 { &args[1..] } else { &[][..] })
    } else {
        (second, if args.len() > 2 { &args[2..] } else { &[][..] })
    };

    // --help anywhere in the flags → show group help.
    if flag_args.iter().any(|a| a == "--help" || a == "-h") {
        print_group_help(group);
        std::process::exit(0);
    }

    let tool_name = resolve_tool_name(group, action)?;
    let mut arguments = parse_flags(flag_args, &tool_name)?;
    if tool_name == "handoff_report" {
        arguments["action"] = json!(action);
    }
    // `doc save --body-file <path>`: read the file into `body`.
    if tool_name == "handoff_doc_save" {
        if let Some(path) = arguments
            .get("body_file")
            .and_then(Value::as_str)
            .map(String::from)
        {
            let body = std::fs::read_to_string(&path)
                .map_err(|e| anyhow::anyhow!("cannot read --body-file {path}: {e}"))?;
            arguments.as_object_mut().unwrap().remove("body_file");
            arguments["body"] = json!(body);
        }
    }
    let tree_format = if tool_name == "handoff_trace_tree" {
        Some(take_tree_format(&mut arguments)?)
    } else {
        None
    };

    let agent_id = claim::take_identity(&tool_name, &mut arguments)?;

    // Delegate to the single dispatch table in handlers::handle_tool_call.
    // It returns a JsonRpcResponse wrapping the result; we extract the text.
    let ctx = handlers::HandlerContext {
        agent_id,
        ..build_handler_context(&tool_name, &arguments)?
    };
    let response = handlers::handle_tool_call(&ctx, &tool_name, &arguments);
    let output = extract_tool_result(response)?;
    match tree_format {
        Some(TreeFormat::Text) => render_tree_text(&output),
        _ => Ok(output),
    }
}

/// CLI equivalent of `mcp::router::build_handler_context`: resolve
/// `project_dir` and, for every tool except `handoff_init` /
/// `handoff_load_context`, verify `.handoff/` exists.
fn build_handler_context(
    tool_name: &str,
    arguments: &Value,
) -> anyhow::Result<handlers::HandlerContext> {
    let project_dir = handlers::resolve_project_dir(arguments)?;

    let handoff_dir = handlers::handoff_dir_for_tool(tool_name, &project_dir)?;

    Ok(handlers::HandlerContext {
        agent_id: None,
        project_dir,
        handoff_dir,
    })
}

/// Extract the content text from a JsonRpcResponse returned by the MCP handler
/// dispatch. Surfaces handler-level errors as `Err` so the CLI prints them with
/// exit code 1.
fn extract_tool_result(response: crate::mcp::types::JsonRpcResponse) -> anyhow::Result<String> {
    let result = response.result.ok_or_else(|| {
        let msg = response
            .error
            .map(|e| e.message)
            .unwrap_or_else(|| "Unknown error".to_string());
        anyhow::anyhow!("{msg}")
    })?;

    if result
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        let text = result
            .get("content")
            .and_then(|c| c.as_array())
            .and_then(|arr| arr.first())
            .and_then(|item| item.get("text"))
            .and_then(|t| t.as_str())
            .unwrap_or("Unknown error");
        anyhow::bail!("{text}");
    }

    let text = result
        .get("content")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("text"))
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();

    Ok(text)
}

/// Map `(group, action)` to the internal MCP tool name.
fn resolve_tool_name(group: &str, action: &str) -> anyhow::Result<String> {
    let name = match (group, action) {
        // init (no action needed)
        ("init", "") => "handoff_init",

        // task
        ("task", "list") => "handoff_list_tasks",
        ("task", "get") => "handoff_get_task",
        ("task", "update" | "create") => "handoff_update_task",
        ("task", "check") => "handoff_check_criterion",
        ("task", "bulk-update") => "handoff_bulk_update_tasks",
        ("task", "log-time") => "handoff_log_time",
        ("task", "import") => "handoff_import_context",
        ("task", "claim") => "handoff_claim_task",
        ("task", "release") => "handoff_release_task",
        ("task", "reclaim") => "handoff_reclaim_task",

        // session
        ("session", "load") => "handoff_load_context",
        ("session", "save") => "handoff_save_context",
        ("session", "list") => "handoff_list_sessions",
        ("session", "get") => "handoff_get_session",
        ("session", "update") => "handoff_update_session",

        // config
        ("config", "get") => "handoff_get_config",
        ("config", "update") => "handoff_update_config",

        // memory
        ("memory", "save") => "handoff_memory_save",
        ("memory", "query") => "handoff_memory_query",
        ("memory", "delete") => "handoff_memory_delete",
        ("memory", "cleanup") => "handoff_memory_cleanup",
        ("memory", "strip-usage-stats") => "handoff_memory_strip_usage_stats",

        // referral
        ("referral", "send" | "refer") => "handoff_refer",
        ("referral", "list") => "handoff_list_referrals",
        ("referral", "get") => "handoff_get_referral",
        ("referral", "update") => "handoff_update_referral",

        // assignee
        ("assignee", "list") => "handoff_list_assignees",
        ("assignee", "add") => "handoff_add_assignee",
        ("assignee", "update") => "handoff_update_assignee",
        ("assignee", "remove") => "handoff_remove_assignee",

        // milestone
        ("milestone", "list") => "handoff_list_milestones",
        ("milestone", "add") => "handoff_add_milestone",
        ("milestone", "update") => "handoff_update_milestone",
        ("milestone", "remove") => "handoff_remove_milestone",

        // calendar / labels / project
        ("calendar", "update") => "handoff_update_calendar",
        ("labels", "update") => "handoff_update_labels",
        ("project", "start") => "handoff_start_project",

        // metrics / capacity / schedule
        ("metrics", "" | "get") => "handoff_get_metrics",
        ("metrics", "snapshot") => "handoff_snapshot_metrics",
        ("metrics", "snapshot-at") => "handoff_get_metrics_snapshot",
        ("capacity", "" | "get") => "handoff_get_capacity",
        ("schedule", "" | "auto") => "handoff_auto_schedule",

        // dashboard
        ("dashboard", "") => "handoff_dashboard",

        // next step
        ("next-step", "") => "handoff_next_step",

        // timer
        ("timer", "start") => "handoff_timer_start",
        ("timer", "stop") => "handoff_timer_stop",
        ("timer", "get") => "handoff_timer_get_time",

        // trace (wiki/220-vmodel-integration-design.md §3.4)
        ("trace", "report") => "handoff_trace_report",
        ("trace", "record") => "handoff_trace_record",
        ("trace", "slice") => "handoff_trace_slice",
        ("trace", "history") => "handoff_trace_history",
        ("trace", "ingest") => "handoff_trace_ingest",
        ("trace", "scaffold") => "handoff_trace_scaffold",
        // wiki/260 §5.3 documents 3-level `trace suspect list|clear|baseline`;
        // this CLI dispatcher only splits 2 levels (group, action) before
        // handing the rest to `parse_flags`, so the action instead goes
        // through `--action list|clear|baseline` like every other
        // multi-action tool exposed via this table (see this task's dev
        // report for the implementation-note amendment to §5.3).
        ("trace", "suspect") => "handoff_trace_suspect",
        // M2-06 (wiki/260-vmodel-m2-design.md §5.3): `trace impact --item ID
        // [--proposed-file F]` / `--doc D --proposed-body-file F` / `--file
        // PATH` / `--git-diff`.
        ("trace", "impact") => "handoff_trace_impact",
        // M2-17 (wiki/260-vmodel-m2-design.md §5.3): `trace propose --task-id
        // ID` / `--title T [--notes N]`.
        ("trace", "propose") => "handoff_trace_propose",
        // M2-16 (wiki/260-vmodel-m2-design.md §5.3): `trace tasks [--items
        // a,b | --layers a,b --gap-kinds x,y --dev-stage s] [--parent-id ID]
        // [--estimate-hours N] [--mode preview|apply] [--limit N]`. The flat
        // `--layers`/`--gap-kinds`/`--dev-stage` flags nest into the tool's
        // `select` object (see `insert_value` below) — unlike every other
        // `--layers` consumer in this table, this tool's own argument shape
        // is `select.layers`, not a top-level `layers`.
        ("trace", "tasks") => "handoff_trace_tasks",
        // M2-08 (wiki/260-vmodel-m2-design.md §5.3): `trace lint [--format
        // text|json] [--fail-on error|warning] [--rules a,b]`. `run()`
        // special-cases this one action to extract `exit_code`/`text` from
        // the handler's JSON response — see `run()`'s own doc comment.
        ("trace", "lint") => "handoff_trace_lint",
        // M2-09 (wiki/260-vmodel-m2-design.md §5.3): `trace matrix --format
        // markdown|csv [--shape tree|edges] [--output FILE]`. §5.3 names the
        // flag `--output` (not `--output-file`, unlike `trace ingest`) while
        // the underlying tool's argument is `output_file` — `insert_value`
        // below renames the `output` key for this one tool so both spellings
        // reach the handler.
        ("trace", "matrix") => "handoff_trace_matrix",
        // M2-10 (wiki/260-vmodel-m2-design.md §5.3): `trace next [--task-id
        // T] [--limit N] [--kinds a,b] [--layers a,b]`. M3 (wiki/270 §4.5,
        // M3-02) added `[--assignee KEY]` — `assignee` is already a plain
        // `STRING_FIELDS` entry, so no `insert_value`/`ARRAY_FIELDS` special
        // case is needed for it. M3-13 (wiki/270 §4.7, FR-204) added the
        // `relink_candidate` kind (no new CLI flag — reachable via the
        // existing `--kinds relink_candidate`).
        ("trace", "next") => "handoff_trace_next",
        // M2-14 (wiki/260-vmodel-m2-design.md §5.3): `trace update --ops
        // '[{"op":"upsert_item",...}, ...]' [--task-id ID] [--dry-run]
        // [--executor-kind ai|human] [--executor-id ID] [--commit SHA]`.
        // `--ops` is a JSON array string (each op is itself a JSON object —
        // `parse_value`'s own "try serde_json::from_str first" branch
        // handles this generically, no `ARRAY_FIELDS`/`insert_value` special
        // case needed, unlike `trace suspect`'s `--targets`).
        ("trace", "update") => "handoff_trace_update",
        // FR-520 (t531): `trace test-run --action create|list|get|progress|
        // record_check|add_evidence|set_status ...` — the verification campaign
        // operations handoff-vscode's campaign tab drives. The action is the
        // tool's own `--action` flag (like `trace suspect`), since this
        // dispatcher splits only two levels.
        ("trace", "test-run") => "handoff_trace_test_run",
        // Requirement tree (wiki/300 SPEC-TREE-009): `trace tree [--root ID |
        // --scope PREFIX] [--depth N] [--layer L] [--filter-state S,..]
        // [--filter-priority P,..] [--filter-suspect] [--gaps-only]
        // [--filter-kind K,..] [--fields F,..] [--format json|text]`. The
        // `--filter-*` / `--gaps-only` flags nest into the tool's `filter`
        // object (see `insert_value`); `--format` is CLI-only.
        ("trace", "tree") => "handoff_trace_tree",

        // doc — document management (needed by workflow subagents that lack
        // MCP tool access but can reach the CLI via Bash).
        ("doc", "save") => "handoff_doc_save",
        ("doc", "get") => "handoff_doc_get",
        ("doc", "list") => "handoff_doc_list",
        ("doc", "query") => "handoff_doc_query",
        ("doc", "tree") => "handoff_doc_tree",
        ("doc", "verify") => "handoff_doc_verify",
        ("doc", "verify-status") => "handoff_doc_verify_status",
        ("doc", "req-list") => "handoff_doc_req_list",
        ("doc", "req-scan") => "handoff_doc_req_scan",
        ("doc", "req-status") => "handoff_doc_req_status",
        ("doc", "req-impact") => "handoff_doc_req_impact",
        ("doc", "req-import") => "handoff_doc_req_import",
        ("doc", "import") => "handoff_doc_import",
        ("doc", "export") => "handoff_doc_export",
        ("doc", "delete") => "handoff_doc_delete",
        ("doc", "analyze") => "handoff_doc_analyze",
        ("doc", "graph") => "handoff_doc_graph",
        ("doc", "update-section") => "handoff_doc_update_section",
        ("doc", "reassemble") => "handoff_doc_reassemble",
        ("doc", "repair-frontmatter") => "handoff_doc_repair_frontmatter",
        ("doc", "repair-task-ids") => "handoff_doc_repair_task_ids",

        // report (FR-513): the action word doubles as the tool's `action`
        // argument (see `dispatch`).
        ("report", "generate" | "list" | "get" | "submit" | "approve" | "reject" | "publish") => {
            "handoff_report"
        }

        _ => {
            if action.is_empty() {
                anyhow::bail!(
                    "Unknown command: {group}\n\nRun `handoff-mcp --help` for available commands."
                );
            } else {
                anyhow::bail!(
                    "Unknown command: {group} {action}\n\nRun `handoff-mcp {group} --help` for available actions."
                );
            }
        }
    };
    Ok(name.to_string())
}

/// Free-text flags whose value is always the next argument, even when it
/// starts with `--`, and which must not be given without a value.
const VALUE_REQUIRED_FLAGS: &[&str] = &["reason"];

/// Parse `--key value` flags into a JSON object.
///
/// Conventions:
/// - `--key value` → `{"key": "value"}` (string)
/// - `--key 42` → `{"key": 42}` (number if parseable)
/// - `--key true/false` → `{"key": true}` (bool)
/// - `--key a,b,c` → `{"key": ["a","b","c"]}` (comma-separated → array)
/// - `--json-key '{"a":1}'` → parsed as JSON value (for nested objects)
/// - `--key=value` → `{"key": "value"}` (value taken verbatim, may start with `--`)
/// - `--reason <text>` → always consumes the next argument, even one starting
///   with `--` (see `VALUE_REQUIRED_FLAGS`)
/// - `--flag` (no value or next arg starts with `--`) → `{"flag": true}`
///
/// Dashes in key names are converted to underscores (e.g. `--project-dir` →
/// `project_dir`) to match the MCP parameter naming.
fn parse_flags(args: &[String], tool_name: &str) -> anyhow::Result<Value> {
    let mut map = serde_json::Map::new();
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];
        if !arg.starts_with("--") {
            anyhow::bail!("Unexpected positional argument: {arg}");
        }
        // `--key=value` carries its value inline, so the value is taken
        // verbatim (it may itself start with `--`) and never consumes the next
        // argument. Only the first `=` splits, so a value may contain more.
        if let Some((raw_key, raw_value)) = arg[2..].split_once('=') {
            let key = raw_key.replace('-', "_");
            let value = parse_flag_value(raw_value, &key, tool_name)?;
            insert_value(&mut map, &key, value, tool_name);
            i += 1;
            continue;
        }
        let key = arg[2..].replace('-', "_");

        // Free-text flags always take the next argument as their value, even
        // when it starts with `--`: a reason like "--force is not working" is
        // text, not the next flag. A bare boolean makes no sense for them, so
        // a missing value is an error rather than a silent `true`.
        if VALUE_REQUIRED_FLAGS.contains(&key.as_str()) {
            let Some(raw_value) = args.get(i + 1) else {
                anyhow::bail!("--{} requires a value", arg[2..].replace('_', "-"));
            };
            let value = parse_flag_value(raw_value, &key, tool_name)?;
            insert_value(&mut map, &key, value, tool_name);
            i += 2;
            continue;
        }

        // `--key -- <value>` forces the next argument to be read as a value even
        // when it starts with `--`. Without this, user-supplied text that begins
        // with a dash (a pasted flag, "--force is not working") is silently
        // swallowed as a boolean flag instead of reaching the tool.
        let forced = i + 2 < args.len() && args[i + 1] == "--";
        let value = if forced {
            i += 2;
            parse_flag_value(&args[i], &key, tool_name)?
        } else if i + 1 < args.len() && !args[i + 1].starts_with("--") {
            i += 1;
            parse_flag_value(&args[i], &key, tool_name)?
        } else {
            Value::Bool(true)
        };

        // Nest into a `task` or `updates` object for tools that expect it.
        insert_value(&mut map, &key, value, tool_name);
        i += 1;
    }

    Ok(Value::Object(map))
}

/// Insert a value into the correct position in the JSON object.
///
/// Some MCP tools expect nested objects (e.g. `handoff_update_task` wants
/// `{"task": {"id": ..., "title": ...}}`). This function routes known fields
/// into the right nesting level so the CLI user writes flat flags:
/// `--id t1 --title "foo"` instead of `--task '{"id":"t1","title":"foo"}'`.
fn insert_value(
    map: &mut serde_json::Map<String, Value>,
    key: &str,
    value: Value,
    tool_name: &str,
) {
    match tool_name {
        "handoff_update_task" => {
            // Fields that go into the top-level `task` object.
            let task_fields = [
                "id",
                "title",
                "status",
                "notes",
                "priority",
                "labels",
                "links",
                "done_criteria",
                "assignee",
                "dependencies",
                "order",
                "requirement_ids",
                "requirement_roles",
            ];
            // Fields that go into `task.schedule`.
            let schedule_fields = [
                "start_date",
                "due_date",
                "estimate_hours",
                "actual_hours",
                "remaining_hours",
                "milestone",
                "pinned",
            ];

            if task_fields.contains(&key) {
                let task = map
                    .entry("task")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .expect("task must be object");
                task.insert(key.to_string(), value);
            } else if schedule_fields.contains(&key) {
                let task = map
                    .entry("task")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .expect("task must be object");
                let schedule = task
                    .entry("schedule")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .expect("schedule must be object");
                schedule.insert(key.to_string(), value);
            } else {
                map.insert(key.to_string(), value);
            }
        }
        // M2-09 (wiki/260-vmodel-m2-design.md §5.3): `trace matrix`'s CLI flag
        // is `--output` (this function's own `dashes -> underscores` already
        // ran, so `key` here is `"output"`), but the tool argument it must
        // populate is `output_file` (§4.4, shared with `trace ingest`'s own
        // read-side argument of the same name).
        "handoff_trace_matrix" if key == "output" => {
            map.insert("output_file".to_string(), value);
        }
        // M2-16 (wiki/260-vmodel-m2-design.md §4.9/§5.3): `handoff_trace_tasks`'s
        // filter argument is `select: {layers?, gap_kinds?, dev_stage?}`, not
        // a top-level `layers`/`gap_kinds`/`dev_stage` like every other tool
        // these three flag names otherwise feed (`trace report`/`trace lint`,
        // etc.) — nest the three flat CLI flags into `select` for this tool
        // only, same pattern as `handoff_update_task`'s `task`/`schedule`
        // nesting above.
        // Requirement tree (wiki/300 SPEC-TREE-008/009): the tool's filter
        // conditions live in a `filter` object; the flat CLI flags
        // `--filter-state` / `--filter-priority` / `--filter-suspect` /
        // `--filter-kind` / `--gaps-only` nest into it.
        "handoff_trace_tree"
            if matches!(
                key,
                "filter_state" | "filter_priority" | "filter_suspect" | "filter_kind" | "gaps_only"
            ) =>
        {
            let name = key.strip_prefix("filter_").unwrap_or(key);
            let filter = map
                .entry("filter".to_string())
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .expect("filter must be object");
            filter.insert(name.to_string(), value);
        }
        "handoff_trace_tasks" if key == "layers" || key == "gap_kinds" || key == "dev_stage" => {
            let select = map
                .entry("select".to_string())
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .expect("select must be object");
            select.insert(key.to_string(), value);
        }
        _ => {
            map.insert(key.to_string(), value);
        }
    }
}

/// Fields that are always strings even when they look like numbers. Handlers
/// call `.as_str()` on these, so coercing "42" to `Number(42)` would silently
/// break them.
const STRING_FIELDS: &[&str] = &[
    "task_id",
    "id",
    "session_id",
    // task claim / release / reclaim: an owner id such as "42" is still text.
    "agent_id",
    "referral_id",
    "key",
    "name",
    "text",
    "kind",
    "summary",
    "status",
    "status_filter",
    "assignee_filter",
    "milestone_filter",
    "priority_filter",
    "label_filter",
    "assignee",
    "priority",
    "project_dir",
    "project_name",
    "preset",
    "description",
    "notes",
    "title",
    "display_name",
    "color",
    "target_project",
    "target_project_dir",
    "referral_type",
    "details",
    "merge_into",
    "tool_name",
    "start_date",
    "due_date",
    "date",
    "end_date",
    "schedule_mode",
    "session_status",
    "close_session_id",
    "pause_session_id",
    "move_to",
    "parent_id",
    // trace propose --parent (requirement tree): a stable_id, never a number.
    "parent",
    // trace propose / update (requirement tree): a free-text branch label
    // such as "yes", "true" or "1" must stay a string, never a bool/number.
    "condition",
    // trace tree (requirement tree): an id / id prefix / layer id, never a
    // number or bool.
    "root",
    "scope",
    "layer",
    "milestone",
    // trace test-run (FR-520): free text / ids that must never be coerced
    // (a note "true" or "a,b" would otherwise become a bool / an array).
    "test_run_id",
    "item_id",
    "result",
    "note",
    "label",
    "approved_by",
    "verified_by",
    // report (FR-513)
    "report_id",
    "report_type",
    "reviewer",
    "comment",
];

/// Fields that are always numeric. Only these are coerced from string to number.
const NUMERIC_FIELDS: &[&str] = &[
    "hours",
    "estimate_hours",
    "actual_hours",
    "remaining_hours",
    "limit",
    "criterion_index",
    "order",
    "work_hours_per_day",
    "overwork_limit_percent",
    "max_utilization",
    "work_start_hour",
    "work_end_hour",
    "max_parallel_tasks",
    // task claim: the lease length in seconds, an integer in the tool schema.
    "lease_ttl",
    "stale_days",
    "checklist_index",
    // trace (wiki/220-vmodel-integration-design.md §3.4: "depth / max_items /
    // limit を NUMERIC_FIELDS に加える" — limit was already numeric above).
    "depth",
    "max_items",
    // `doc update-section` / `doc get`: section sequence number (integer in the
    // tool schema; a string "1" is rejected as "'seq' is required").
    "seq",
    // `doc verify`: section and sub-item positions, integers in the schema.
    "fragment_seq",
    "sub_item_index",
];

/// Fields whose tool input is always a string array. A single value (no
/// comma, e.g. `--expand REQ-001`) must still become a one-element array —
/// the generic comma-split fallback below only fires when the value contains
/// a comma, and the trace handlers read these keys via `as_array()`, so a
/// bare string would otherwise be silently ignored (wiki/220 §3.4: the
/// `trace` CLI is handoff-vscode's contract, where one-item `--expand` is
/// the common case).
const ARRAY_FIELDS: &[&str] = &[
    "layers",
    "gap_kinds",
    "expand",
    // M2-12 (wiki/260-vmodel-m2-design.md §4.7): `handoff_trace_scaffold`'s
    // `items` reads via `as_array()` — a single source id (`--items
    // REQ-003`, no comma) must still arrive as a one-element array, same
    // rationale as `expand` above.
    "items",
    // M2-05 (wiki/260-vmodel-m2-design.md §4.1): `handoff_trace_suspect`'s
    // `kinds` filter (`--kinds link`, no comma) reads via `as_array()` too.
    "kinds",
    // M2-08 (wiki/260-vmodel-m2-design.md §4.3): `handoff_trace_lint`'s
    // `rules` filter (`--rules unverified`, no comma) reads via
    // `as_array()` too.
    "rules",
    // Requirement tree (`trace tree`): the filter lists and the `fields`
    // projection are read via `as_array()`, so one value (`--filter-state
    // failing`) must still become a one-element array.
    "filter_state",
    "filter_priority",
    "filter_kind",
    "fields",
    // Milestone CRUD: `depends_on` reads via `as_array()` — a single
    // dependency (`--depends-on base`, no comma) must arrive as a
    // one-element array, same rationale as `expand` above.
    "depends_on",
    // `doc export --doc-ids a` (no comma) must still be a one-element array.
    "doc_ids",
    // `session load --task-scope t75` (no comma) must still be a one-element
    // array: `load_context` reads `task_scope` as a list of task ids.
    "task_scope",
    // `task list --ids t75` (no comma) must still be a one-element array.
    "ids",
    // `doc save --add-task-ids t1` / `--remove-task-ids t1` (no comma) must
    // still be one-element arrays.
    "add_task_ids",
    "remove_task_ids",
    // `doc save` REPLACES these stored lists, `memory save`, `doc list` and
    // `doc query` read them with `as_array()`, and no tool takes them as a
    // string, so one value must arrive as a one-element array.
    "task_ids",
    "tags",
    "scope_paths",
    // `task update --requirement-ids FR-1` (no comma) must still be a
    // one-element array: it REPLACES the task's whole requirement link set.
    "requirement_ids",
];

/// `parse_value` plus the validations that need the tool name: a blank value
/// of a flag that REPLACES a stored list (`task update --requirement-ids`,
/// `doc save --task-ids` / `--tags` / `--scope-paths`) is an error, so an unset
/// shell variable or a stray comma cannot silently clear the list. An explicit
/// JSON `[]` still clears it on purpose.
fn parse_flag_value(raw: &str, key: &str, tool_name: &str) -> anyhow::Result<Value> {
    // The one `task_id` that takes several IDs; everywhere else a comma is part
    // of the string.
    if tool_name == "handoff_doc_repair_task_ids"
        && key == "task_id"
        && raw.contains(',')
        && !raw.trim_start().starts_with('[')
    {
        return Ok(raw.split(',').map(str::trim).collect());
    }
    // `priority` is a string field, so `null` needs this to reach the handler
    // as JSON null, which clears a requirement's priority.
    if tool_name == "handoff_doc_verify" && key == "priority" && raw == "null" {
        return Ok(Value::Null);
    }
    let value = parse_value(raw, key);
    let replaces_list = match tool_name {
        "handoff_update_task" => key == "requirement_ids",
        "handoff_doc_save" => matches!(key, "task_ids" | "tags" | "scope_paths"),
        _ => false,
    };
    if replaces_list
        && matches!(&value, Value::Array(items) if items.is_empty())
        && !raw.trim_start().starts_with('[')
    {
        anyhow::bail!(
            "--{} needs at least one value: an empty one would clear the whole list. \
             Pass '[]' to clear it on purpose.",
            key.replace('_', "-")
        );
    }
    Ok(value)
}

/// Parse a CLI flag value into a JSON type, using the field name to decide
/// whether numeric coercion is appropriate.
fn parse_value(s: &str, key: &str) -> Value {
    // Free-text flags are always plain strings — not even a JSON-looking
    // reason (`{"a":1}`) may be reinterpreted as a structured value.
    if VALUE_REQUIRED_FLAGS.contains(&key) {
        return Value::String(s.to_string());
    }

    // Try JSON parse first (handles objects, arrays, quoted strings).
    if let Ok(v) = serde_json::from_str::<Value>(s) {
        if v.is_object() || v.is_array() {
            return v;
        }
    }

    if ARRAY_FIELDS.contains(&key) {
        return Value::Array(
            s.split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(|p| Value::String(p.to_string()))
                .collect(),
        );
    }

    // Known string fields — never coerce to number/bool.
    if STRING_FIELDS.contains(&key) {
        return Value::String(s.to_string());
    }

    // Boolean.
    if s == "true" {
        return Value::Bool(true);
    }
    if s == "false" {
        return Value::Bool(false);
    }

    // Numeric coercion — only for known numeric fields.
    if NUMERIC_FIELDS.contains(&key) {
        // `doc verify --fragment-seq 1,2` checks several sections at once.
        if s.contains(',') {
            let numbers: Result<Vec<i64>, _> = s.split(',').map(|n| n.trim().parse()).collect();
            if let Ok(numbers) = numbers {
                return numbers.into();
            }
        }
        if let Ok(n) = s.parse::<i64>() {
            return Value::Number(n.into());
        }
        if let Ok(f) = s.parse::<f64>() {
            if let Some(n) = serde_json::Number::from_f64(f) {
                return Value::Number(n);
            }
        }
    }

    // Comma-separated array (only if no spaces and contains comma).
    if s.contains(',') && !s.contains(' ') {
        let arr: Vec<Value> = s.split(',').map(|p| Value::String(p.to_string())).collect();
        return Value::Array(arr);
    }

    Value::String(s.to_string())
}

/// All known CLI groups (for help display).
pub const GROUPS: &[(&str, &str)] = &[
    ("init", "Initialize handoff tracking for a project"),
    (
        "task",
        "Task management (list, get, update, check, bulk-update, log-time, import, claim, release, reclaim)",
    ),
    (
        "session",
        "Session management (load, save, list, get, update)",
    ),
    ("config", "Configuration (get, update)"),
    (
        "memory",
        "Project memory (save, query, delete, cleanup, strip-usage-stats)",
    ),
    (
        "referral",
        "Cross-project referrals (send, list, get, update)",
    ),
    ("assignee", "Team members (list, add, update, remove)"),
    ("milestone", "Milestones (list, add, update, remove)"),
    (
        RELEASE_CHECK_COMMAND,
        // No trailing parenthesized list: this command takes a milestone, not
        // one of several actions, and `--help` readers (and the help tests)
        // take such a list for the group's actions.
        "Pre-release check of a milestone: <milestone> [--run] [--confirm <ids>]",
    ),
    ("calendar", "Calendar settings (update)"),
    ("labels", "Project labels (update)"),
    ("project", "Project lifecycle (start)"),
    ("metrics", "Project metrics"),
    ("capacity", "Work capacity"),
    ("schedule", "Auto-scheduler"),
    ("dashboard", "Cross-project dashboard"),
    ("next-step", "Recommended next step for the project"),
    ("timer", "Timer coordination (start, stop, get)"),
    (
        "doc",
        "Document management (save, get, list, query, tree, verify, verify-status, req-list, req-scan, req-status, req-impact, req-import, import, delete, analyze, graph, update-section, reassemble, export, repair-frontmatter, repair-task-ids, lock)",
    ),
    (
        "report",
        "Reports (generate, list, get, submit, approve, reject, publish)",
    ),
    (
        "trace",
        "V-model trace graph (report, record, slice, history, ingest, scaffold, suspect, impact, lint, propose, tasks, matrix, next, update, test-run, tree)",
    ),
];

pub fn print_cli_help() {
    println!(
        "handoff-mcp v{version} — CLI API

USAGE:
    handoff-mcp <command> <action> [--key value ...]

COMMANDS:",
        version = env!("CARGO_PKG_VERSION")
    );
    for (name, desc) in GROUPS {
        println!("    {name:<16}{desc}");
    }
    println!(
        "
GLOBAL OPTIONS:
    --project-dir <path>    Project directory (default: current directory)
    --help                  Show help for a command

EXAMPLES:
    handoff-mcp memory save --text \"Always use atomic_write\" --kind lesson
    handoff-mcp memory query --text \"atomic\" --limit 5
    handoff-mcp task list --status-filter todo
    handoff-mcp session load
    handoff-mcp metrics"
    );
}

pub fn print_group_help(group: &str) {
    if group == RELEASE_CHECK_COMMAND {
        println!("{}", crate::release::cli::USAGE);
        return;
    }
    let actions: &[(&str, &str)] = match group {
        "init" => &[(
            "",
            "Initialize handoff tracking (--project-name <name> [--preset beginner])",
        )],
        "task" => &[
            ("list", "List tasks (--status-filter, --assignee-filter, --milestone-filter, --priority-filter, --label-filter)"),
            ("get", "Get task detail (--task-id <id>)"),
            ("update", "Create or update a task (--id, --title, --status, --priority, --assignee, ...; --agent-id <id> renews your claim's lease and warns about someone else's claim)"),
            ("check", "Toggle done_criteria item (--task-id, --criterion-index, --checked)"),
            ("bulk-update", "Bulk update tasks (--updates '[{...}]')"),
            ("log-time", "Log hours worked (--task-id, --hours)"),
            ("import", "Import context from document (--source '{...}')"),
            ("claim", "Claim a task for exclusive work (--task-id, --agent-id <id> required, --session-id, --lease-ttl <seconds>)"),
            ("release", "Release a claim as its owner (--task-id, --agent-id <id> required, --revert-status, --reason)"),
            ("reclaim", "Forcibly release anyone's claim (--task-id, --reason, --agent-id <id> to record who did it)"),
        ],
        "session" => &[
            ("load", "Load context at session start (--session-id)"),
            ("save", "Save context at session end (--summary, --session-status, ...)"),
            ("list", "List sessions (--status-filter, --limit)"),
            ("get", "Get session detail (--session-id)"),
            ("update", "Update active session (--add-decision '{...}', ...)"),
        ],
        "config" => &[
            ("get", "Read project config"),
            (
                "update",
                "Update config (--updates '{...}' | --preset beginner [--confirm])",
            ),
        ],
        "memory" => &[
            ("save", "Save a memory (--text, --kind, --tags, --scope-paths, --force)"),
            ("query", "Query memories (--text, --limit, --session-id)"),
            ("delete", "Delete a memory (--id)"),
            ("cleanup", "Housekeep memory store (--apply-exact-merges, --stale-days)"),
            ("strip-usage-stats", "Remove obsolete hit_count/last_referenced_at keys from memory files (dry-run unless --apply)"),
        ],
        "referral" => &[
            ("send", "Send a referral to another project (--summary, --target-project, ...)"),
            ("list", "List incoming referrals (--status-filter)"),
            ("get", "Get referral detail (--referral-id)"),
            ("update", "Update referral status (--referral-id, --status)"),
        ],
        "assignee" => &[
            ("list", "List team members"),
            ("add", "Add assignee (--key, --display-name, ...)"),
            ("update", "Update assignee (--key, --display-name, ...)"),
            ("remove", "Remove assignee (--key)"),
        ],
        "milestone" => &[
            ("list", "List milestones"),
            ("add", "Add milestone (--name, --date, --description)"),
            ("update", "Update milestone (--name, --date, --description, --status, --force; a move to `released` consults the release check when [onboarding] release_guard is warn or block)"),
            ("remove", "Remove milestone (--name)"),
        ],
        "calendar" => &[
            ("update", "Update calendar settings (--work-hours-per-day, --closed-weekdays, ...)"),
        ],
        "labels" => &[
            ("update", "Set project labels (--labels a,b,c)"),
        ],
        "project" => &[
            ("start", "Set project start date (--start-date, --shift-dates)"),
        ],
        "metrics" => &[
            ("", "Get project metrics (--assignee)"),
            ("snapshot", "Write today's metrics + task-list snapshot"),
            ("snapshot-at", "Restore the task state as of a past day (--date YYYY-MM-DD)"),
        ],
        "capacity" => &[
            ("", "Get work capacity (--start-date, --end-date, --assignee)"),
        ],
        "schedule" => &[
            ("", "Run auto-scheduler (--dry-run, --assignee-filter, --start-date)"),
        ],
        "dashboard" => &[
            ("", "Show cross-project dashboard (--scan-dirs, --include-completed)"),
        ],
        "next-step" => &[(
            "",
            "Print the project's state and the one operation to do next, as JSON {state, action, facts}",
        )],
        "timer" => &[
            ("start", "Start timer for task (--task-id)"),
            ("stop", "Stop timer for task (--task-id)"),
            ("get", "Get timer state (--task-id)"),
        ],
        "report" => &[
            ("generate", "Generate a report (--report-type verification|weekly|inspection|effort|monthly|milestone|defect|completion|daily|quarterly|yearly, --scope '{...}', --data '{...}')"),
            ("list", "List reports (--report-type, --status)"),
            ("get", "Get report metadata and Markdown body (--report-id)"),
            ("submit", "Submit a draft/revision_requested report for review (--report-id, --comment)"),
            ("approve", "Approve a submitted report (--report-id, --reviewer, --comment)"),
            ("reject", "Request revision of a submitted report (--report-id, --reviewer, --comment)"),
            ("publish", "Publish an approved report (--report-id, --comment)"),
        ],
        "doc" => &[
            ("save", "Create or update a document (--slug, --title, --layer, --body or --body-file <path>)"),
            ("get", "Read a document (--doc-id, --format full|meta|section, --seq)"),
            ("list", "List documents (--layer, --tag, --limit)"),
            ("query", "Search documents (--text, --layer, --limit)"),
            ("tree", "Document hierarchy tree (--doc-id)"),
            ("verify", "Verify a document's sections and sub-items (--doc-id, --action check|uncheck|skip|..., --fragment-seq N[,M], --sub-item-id ID | --sub-item-index N, --priority P0..P3|null, --notes)"),
            ("verify-status", "Get verification status of a document (--doc-id)"),
            ("req-list", "List requirement items (--category, --dev-stage, --sort, --limit)"),
            ("req-scan", "Scan for requirements in a document (--doc-id)"),
            ("req-status", "Requirement status summary"),
            ("req-impact", "Requirement impact analysis (--stable-ids)"),
            ("req-import", "Import requirements from a document (--doc-id)"),
            ("import", "Import a document from file (--source-path, --slug)"),
            ("delete", "Delete a document (--doc-id)"),
            ("analyze", "Analyze document structure (--doc-id)"),
            ("graph", "Document relationship graph"),
            ("update-section", "Update one section (--doc-id, --seq, --body)"),
            ("reassemble", "Reassemble document from sections (--doc-id)"),
            ("export", "Export documents as PDF (--doc-id <id> | --doc-ids a,b,c, --format pdf, --output-dir, --template, --include-toc, --cover-version/--cover-status/--cover-organization, --bundle [--bundle-title <t>] to merge --doc-ids into one PDF, --enrich false for plain output without requirement meta blocks)"),
            ("repair-frontmatter", "Repair document frontmatter (--doc-id)"),
            ("repair-task-ids", "Repair requirement task_ids and dev_stage (--dry-run previews without writing; --task-id t1,t2 only recomputes the dev_stage of the requirements those tasks link)"),
            (doc_lock::ACTION, doc_lock::HELP_SUMMARY),
        ],
        "trace" => &[
            ("report", "Rebuild and write _trace_report.json, print the result (--layers, --gap-kinds, --limit, --include-items)"),
            ("record", "Record execution results (--results '[{...}]', --task-id, --executor-kind)"),
            ("slice", "Progressive-disclosure neighborhood view (--task-id or --item, --direction, --depth, --expand, --max-items)"),
            ("history", "Execution history for one item, newest first (--item, --limit)"),
            ("ingest", "Ingest a cargo/JUnit test run and record matched results (--format cargo_json|junit_xml, --output-file, --task-id, --dry-run)"),
            ("scaffold", "Generate verification items from acceptance criteria (--items or --doc, --target-doc, --mode preview|apply, --limit)"),
            ("suspect", "Derive/manage suspect links, tasks, and results (--action list|clear|baseline, --item, --task-id, --kinds, --targets '[...]', --reason, --dry-run)"),
            ("impact", "Impact analysis for a proposed change (--item [--proposed-file F] | --doc --proposed-body-file F | --file PATH | --git-diff, --limit)"),
            ("lint", "Lint the trace graph; exit code 0=clean 1=findings 2=no verdict: usage/config error, or a task could not be read (--format text|json, --fail-on error|warning, --rules a,b, --limit, --changed-only to gate on code_drift/missing_profile_layer for files in git diff HEAD)"),
            ("propose", "Suggest existing items that may already cover a task, plus a template for a new one (--task-id or --title, --notes, --parent ID to propose a decomposition child, --prefix ID_PREFIX for the new item's id, --limit)"),
            ("tasks", "Generate tasks for items missing their implements/executes task (--items a,b or --layers/--gap-kinds/--dev-stage, --parent-id, --estimate-hours, --mode preview|apply, --limit)"),
            ("matrix", "Export the trace graph as a flat tree/edges table (--format markdown|csv, --shape tree|edges, --root-layer, --layers a,b, --include-tasks, --output FILE)"),
            ("next", "Rank next actions across the trace graph into 10 kinds, each with a suggested follow-up call (--task-id T, --layers a,b, --assignee KEY, --kinds a,b, --limit N)"),
            ("update", "Bulk-mutate items/links/runtime fields/results/suspects in one call (--ops '[{\"op\":...}, ...]', --task-id, --dry-run, --executor-kind, --executor-id, --commit)"),
            ("tree", "Nested requirement tree with per-node roll-up; exit code 2 on invalid parameters (--root ID | --scope PREFIX, --depth N, --layer L, --filter-state S,.., --filter-priority P,.., --filter-suspect, --gaps-only, --filter-kind K,.., --fields own.x,subtree.y, --format json|text)"),
            ("test-run", "Verification campaigns (--action create|list|get|progress|record_check|add_evidence|set_status|delete, --test-run-id, --item-id, --result, --note, --evidence, --status, --scope, --label)"),
        ],
        _ => {
            eprintln!("Unknown command group: {group}");
            eprintln!("Run `handoff-mcp --help` for available commands.");
            return;
        }
    };

    let desc = GROUPS
        .iter()
        .find(|(n, _)| *n == group)
        .map(|(_, d)| *d)
        .unwrap_or("");
    println!("handoff-mcp {group} — {desc}\n");
    println!("ACTIONS:");
    for (action, help) in actions {
        if action.is_empty() {
            println!("    (default)       {help}");
        } else {
            println!("    {action:<24}{help}");
        }
    }
    println!(
        "\nGLOBAL OPTIONS:\n    --project-dir <path>    Project directory (default: current directory)"
    );
}

/// Check if this group/action is a known CLI command.
pub fn is_cli_command(first_arg: &str) -> bool {
    GROUPS.iter().any(|(name, _)| *name == first_arg)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `--preset` names a preset; a value that looks like a literal must reach
    /// the tool as text so the error can name it.
    #[test]
    fn preset_flag_stays_a_string_and_confirm_is_a_boolean() {
        let args: Vec<String> = ["--preset", "true", "--confirm"]
            .iter()
            .map(|a| a.to_string())
            .collect();
        let parsed = parse_flags(&args, "handoff_update_config").unwrap();
        assert_eq!(parsed, json!({ "preset": "true", "confirm": true }));
        let args: Vec<String> = ["--project-name", "demo", "--preset", "beginner"]
            .iter()
            .map(|a| a.to_string())
            .collect();
        assert_eq!(
            parse_flags(&args, "handoff_init").unwrap(),
            json!({ "project_name": "demo", "preset": "beginner" })
        );
    }

    #[test]
    fn condition_values_stay_strings() {
        for raw in ["yes", "true", "false", "1", "no", "default"] {
            let args = vec!["--condition".to_string(), raw.to_string()];
            let flags = parse_flags(&args, "handoff_trace_update").unwrap();
            assert_eq!(flags["condition"], Value::String(raw.to_string()), "{raw}");
        }
    }

    #[test]
    fn list_narrowing_flags_map_to_the_tool_arguments() {
        let flags = parse_flags(
            &strs(&["--ids", "t75", "--limit", "3", "--fields", "id,status"]),
            "handoff_list_tasks",
        )
        .unwrap();
        assert_eq!(flags["ids"], json!(["t75"]));
        assert_eq!(flags["limit"], json!(3));
        assert_eq!(flags["fields"], json!(["id", "status"]));
        let flags = parse_flags(&strs(&["--ids", "t75,t78"]), "handoff_list_tasks").unwrap();
        assert_eq!(flags["ids"], json!(["t75", "t78"]));
        let flags = parse_flags(
            &strs(&["--slug", "my-doc", "--limit", "3"]),
            "handoff_doc_list",
        )
        .unwrap();
        assert_eq!(flags["slug"], json!("my-doc"));
        assert_eq!(flags["limit"], json!(3));
    }

    #[test]
    fn doc_export_flags_map_to_the_tool_arguments() {
        assert_eq!(
            resolve_tool_name("doc", "export").unwrap(),
            "handoff_doc_export"
        );
        let flags = parse_flags(
            &strs(&[
                "--doc-ids",
                "jp",
                "--include-toc",
                "false",
                "--output-dir",
                "out",
                "--template",
                "spec",
            ]),
            "handoff_doc_export",
        )
        .unwrap();
        assert_eq!(flags["doc_ids"], json!(["jp"]));
        assert_eq!(flags["include_toc"], json!(false));
        assert_eq!(flags["output_dir"], "out");
        assert_eq!(flags["template"], "spec");
    }

    #[test]
    fn session_load_task_scope_and_task_tree_flags_map_to_the_tool_arguments() {
        let flags = parse_flags(
            &strs(&["--task-scope", "t75", "--task-tree", "full"]),
            "handoff_load_context",
        )
        .unwrap();
        assert_eq!(flags["task_scope"], json!(["t75"]));
        assert_eq!(flags["task_tree"], "full");

        let flags =
            parse_flags(&strs(&["--task-scope", "t75,t78"]), "handoff_load_context").unwrap();
        assert_eq!(flags["task_scope"], json!(["t75", "t78"]));
    }

    #[test]
    fn doc_export_bundle_flags_map_to_the_tool_arguments() {
        let flags = parse_flags(
            &strs(&[
                "--doc-ids",
                "a,b",
                "--bundle",
                "--bundle-title",
                "Release Pack",
            ]),
            "handoff_doc_export",
        )
        .unwrap();
        assert_eq!(flags["doc_ids"], json!(["a", "b"]));
        assert_eq!(flags["bundle"], json!(true));
        assert_eq!(flags["bundle_title"], "Release Pack");
    }

    #[test]
    fn doc_export_enrich_flag_maps_to_a_boolean_argument() {
        let flags = parse_flags(
            &strs(&["--doc-id", "a", "--enrich", "false"]),
            "handoff_doc_export",
        )
        .unwrap();
        assert_eq!(flags["enrich"], json!(false));
        let flags =
            parse_flags(&strs(&["--doc-id", "a", "--enrich"]), "handoff_doc_export").unwrap();
        assert_eq!(flags["enrich"], json!(true));
    }

    #[test]
    fn doc_export_cover_flags_map_to_the_tool_arguments() {
        let flags = parse_flags(
            &strs(&[
                "--doc-id",
                "a",
                "--cover-version",
                "v1.2",
                "--cover-status",
                "Draft",
                "--cover-organization",
                "Acme Systems",
            ]),
            "handoff_doc_export",
        )
        .unwrap();
        assert_eq!(flags["cover_version"], "v1.2");
        assert_eq!(flags["cover_status"], "Draft");
        assert_eq!(flags["cover_organization"], "Acme Systems");
    }

    fn strs(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reason_value_starting_with_dashes_is_taken_verbatim() {
        let flags = parse_flags(
            &strs(&["--reason", "--force is not working", "--dry-run"]),
            "handoff_trace_suspect",
        )
        .unwrap();
        assert_eq!(flags["reason"], "--force is not working");
        assert_eq!(flags["dry_run"], Value::Bool(true));
    }

    #[test]
    fn reason_equals_form_is_accepted() {
        let flags = parse_flags(
            &strs(&["--reason=--force is not working", "--action", "clear"]),
            "handoff_trace_suspect",
        )
        .unwrap();
        assert_eq!(flags["reason"], "--force is not working");
        assert_eq!(flags["action"], "clear");
    }

    #[test]
    fn equals_form_keeps_later_equals_signs_and_empty_values() {
        let flags = parse_flags(
            &strs(&["--reason=a=b", "--notes="]),
            "handoff_trace_suspect",
        )
        .unwrap();
        assert_eq!(flags["reason"], "a=b");
        assert_eq!(flags["notes"], "");
    }

    #[test]
    fn reason_stays_a_string_even_when_it_looks_like_a_literal() {
        for raw in ["true", "42", "a,b", "{\"a\":1}"] {
            let flags = parse_flags(&strs(&["--reason", raw]), "handoff_trace_suspect").unwrap();
            assert_eq!(flags["reason"], Value::String(raw.to_string()), "{raw}");
            let flags = parse_flags(
                &strs(&[&format!("--reason={raw}")]),
                "handoff_trace_suspect",
            )
            .unwrap();
            assert_eq!(flags["reason"], Value::String(raw.to_string()), "{raw}");
        }
    }

    #[test]
    fn reason_without_a_value_is_an_error() {
        let err = parse_flags(&strs(&["--reason"]), "handoff_trace_suspect").unwrap_err();
        assert!(err.to_string().contains("--reason"), "{err}");
    }

    #[test]
    fn empty_requirement_ids_value_is_rejected_instead_of_wiping_links() {
        // `requirement_ids` REPLACES the whole link set, so an empty value
        // (shell variable that expanded to nothing, stray comma) must not
        // silently unlink every requirement.
        for raw in ["", "  ", ",", " , "] {
            let err = parse_flags(
                &strs(&["--id", "t1", "--requirement-ids", raw]),
                "handoff_update_task",
            )
            .unwrap_err();
            assert!(
                err.to_string().contains("--requirement-ids"),
                "{raw:?}: {err}"
            );
            let err = parse_flags(
                &strs(&["--id", "t1", &format!("--requirement-ids={raw}")]),
                "handoff_update_task",
            )
            .unwrap_err();
            assert!(
                err.to_string().contains("--requirement-ids"),
                "{raw:?}: {err}"
            );
        }
    }

    #[test]
    fn explicit_empty_json_array_still_clears_requirement_ids() {
        let flags = parse_flags(
            &strs(&["--id", "t1", "--requirement-ids", "[]"]),
            "handoff_update_task",
        )
        .unwrap();
        assert_eq!(flags["task"]["requirement_ids"], json!([]));
    }

    #[test]
    fn non_empty_requirement_ids_are_unchanged() {
        let flags = parse_flags(
            &strs(&["--id", "t1", "--requirement-ids", "FR-1, FR-2"]),
            "handoff_update_task",
        )
        .unwrap();
        assert_eq!(flags["task"]["requirement_ids"], json!(["FR-1", "FR-2"]));
    }

    #[test]
    fn regular_flags_still_treat_a_following_flag_as_a_boolean() {
        let flags = parse_flags(
            &strs(&["--dry-run", "--action", "list"]),
            "handoff_trace_suspect",
        )
        .unwrap();
        assert_eq!(flags["dry_run"], Value::Bool(true));
        assert_eq!(flags["action"], "list");
    }
}
