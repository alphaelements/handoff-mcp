pub mod affected_tests;
pub mod arg_check;
pub mod assignees;
mod auto_place;
pub mod auto_schedule;
pub mod brainstorm;
pub mod bulk_update;
pub mod calendar;
pub mod capacity;
pub mod check_criterion;
pub mod claim_release;
pub mod config;
pub mod config_crud;
pub mod config_keys;
mod creation_guidance;
pub mod dashboard;
pub mod doc_export;
mod doc_export_enrich;
mod doc_export_task;
pub mod doc_repair;
pub mod docs;
pub mod docs_query;
pub mod doctor;
mod done_guard;
pub mod events;
mod evidence_paths;
pub mod fork_session;
pub mod get_session;
pub mod get_task;
pub mod import_context;
pub mod init;
pub mod lineage;
pub mod list_agents;
pub(crate) mod list_args;
pub mod list_sessions;
pub mod list_tasks;
pub mod load_context;
pub mod log_time;
pub mod memory;
pub mod merge_sessions;
pub mod metrics;
mod metrics_plans;
pub mod milestones;
pub mod next_step;
mod orphan_guard;
pub mod overview;
pub(crate) mod plan_links;
pub mod refer;
pub mod referrals;
pub mod release_check;
pub mod report;
mod requested_links;
pub mod review_board;
pub mod review_list;
pub mod review_resolve;
pub mod review_section;
pub mod review_session_decision;
pub mod roadmap;
mod roadmap_health;
mod roadmap_status;
pub mod save_context;
pub(crate) mod session_roadmap;
pub mod task_checklist;
pub(crate) mod task_reader;
pub mod timer;
pub mod trace;
pub mod trace_baseline;
pub mod trace_delta;
pub mod trace_impact;
pub mod trace_ingest;
pub mod trace_lint;
pub mod trace_matrix;
pub mod trace_next;
pub mod trace_propose;
pub mod trace_readonly;
pub mod trace_scaffold;
pub mod trace_suspect;
pub mod trace_tasks;
pub mod trace_test_run;
pub mod trace_tree;
pub mod trace_update;
pub(crate) mod tree_guard;
pub mod update_session;
pub mod update_task;
pub mod worktree_merge;

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::mcp::types::JsonRpcResponse;

pub fn resolve_project_dir(arguments: &Value) -> Result<PathBuf> {
    let raw = match arguments
        .get("project_dir")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && !s.starts_with("${"))
    {
        Some(dir) => PathBuf::from(dir),
        None => match std::env::var("CLAUDE_PROJECT_DIR") {
            Ok(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => std::env::current_dir().context("Failed to get current directory")?,
        },
    };
    normalize_project_path(&raw)
}

/// Canonicalize a project path while preserving the caller's prefix on macOS.
///
/// `std::fs::canonicalize` resolves every symlink, which on macOS turns
/// `/var/folders/…` into `/private/var/folders/…` (because `/var` →
/// `/private/var`). That is technically correct but breaks round-trip
/// equality: the caller passes `/var/…`, the tool writes `/private/var/…`
/// into the session file, and a later comparison fails.
///
/// This function canonicalizes for correctness (absolute path, `..`
/// resolved, existence verified) but strips the `/private` prefix that
/// macOS adds when the *input* did not have it. On Windows the result has no
/// `\\?\` prefix (see [`crate::storage::paths::canonicalize`]).
pub(crate) fn normalize_project_path(raw: &std::path::Path) -> Result<PathBuf> {
    let canon = crate::storage::paths::canonicalize(raw)
        .with_context(|| format!("Invalid project path: {}", raw.display()))?;

    #[cfg(target_os = "macos")]
    {
        let raw_str = raw.to_string_lossy();
        let canon_str = canon.to_string_lossy();
        if !raw_str.starts_with("/private/") && canon_str.starts_with("/private/") {
            return Ok(PathBuf::from(&canon_str["/private".len()..]));
        }
    }

    Ok(canon)
}

/// Resolves a caller-supplied file path argument (`output_file`,
/// `proposed_file`, ...) against the project directory, so every tool reads
/// the same file whatever the server process's working directory is. An
/// absolute path is used as given (a CI log outside the project is a
/// legitimate input); a relative one is relative to `project_dir`.
pub fn resolve_project_path(project_dir: &std::path::Path, raw: &str) -> PathBuf {
    let candidate = std::path::Path::new(raw);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        project_dir.join(candidate)
    }
}

/// Tools that work on a project with no `.handoff/` yet. For these the
/// dispatch layers only compute where `.handoff/` would be instead of
/// requiring it to exist.
const TOOLS_USABLE_BEFORE_INIT: &[&str] =
    &["handoff_init", "handoff_load_context", "handoff_dashboard"];

/// Tools that find the project's `.handoff/` themselves, by reading files
/// only. The dispatch layers must not resolve it for them: the usual
/// resolution asks `git` about worktrees, and these tools guarantee that
/// they start no process.
const SELF_LOCATING_TOOLS: &[&str] = &[
    "handoff_doctor",
    "handoff_release_check",
    "handoff_next_step",
];

/// The `.handoff/` path a tool call is given as `HandlerContext::handoff_dir`,
/// shared by the MCP and CLI dispatch layers. Every tool except the ones
/// listed above requires `.handoff/` to exist.
pub fn handoff_dir_for_tool(tool: &str, project_dir: &std::path::Path) -> Result<PathBuf> {
    if SELF_LOCATING_TOOLS.contains(&tool) {
        Ok(project_dir.join(".handoff"))
    } else if TOOLS_USABLE_BEFORE_INIT.contains(&tool) {
        Ok(crate::storage::handoff_dir(project_dir))
    } else {
        crate::storage::ensure_handoff_exists(project_dir)
    }
}

/// Shared per-call context threaded through every handler. Carries the
/// resolved project/handoff directories (computed once by the MCP/CLI
/// dispatch layer) plus the calling agent's identity, so handlers no longer
/// each re-resolve `project_dir` / `.handoff/` themselves.
///
/// `agent_id` is `None` until this process has called `handoff_load_context`
/// at least once; from then on it carries the agent id that call registered
/// (see [`crate::mcp::router::set_agent_id`]/`get_agent_id`).
pub struct HandlerContext {
    pub agent_id: Option<String>,
    pub project_dir: PathBuf,
    pub handoff_dir: PathBuf,
}

pub fn handle_tool_call(ctx: &HandlerContext, name: &str, arguments: &Value) -> JsonRpcResponse {
    let result = match arg_check::check_arguments(name, arguments) {
        Ok(()) => dispatch_tool(ctx, name, arguments),
        Err(e) => Err(e),
    };
    tool_response(result)
}

/// Whether this call reads documents and writes them back, and so must hold the
/// document lock for its whole duration (`storage::docs::lock`). Previews must
/// not, as taking it creates the lock file. Tools that only recompute derived
/// values, after writing tasks or while answering a read (`trace_report`,
/// `trace_slice`), lock inside those passes instead.
fn rewrites_documents(name: &str, arguments: &Value) -> bool {
    let flag = |key: &str, default: bool| {
        arguments
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    };
    let text = |key: &str| arguments.get(key).and_then(Value::as_str);
    match name {
        "handoff_doc_save"
        | "handoff_doc_update_section"
        | "handoff_doc_delete"
        | "handoff_doc_import"
        | "handoff_brainstorm_start"
        | "handoff_brainstorm_turn"
        | "handoff_brainstorm_finalize"
        | "handoff_trace_record" => true,
        "handoff_doc_verify" => text("action") != Some("suggest_refs"),
        "handoff_doc_req_import"
        | "handoff_doc_repair_task_ids"
        | "handoff_trace_update"
        | "handoff_trace_ingest" => !flag("dry_run", false),
        "handoff_doc_repair_frontmatter" => !flag("dry_run", true),
        "handoff_trace_suspect" => match text("action") {
            Some("clear") => !flag("dry_run", false),
            Some("baseline") => !flag("dry_run", true),
            _ => false,
        },
        "handoff_trace_delta" => text("action") == Some("apply"),
        "handoff_roadmap" => text("action") == Some("configure"),
        "handoff_trace_scaffold" | "handoff_trace_tasks" => text("mode") == Some("apply"),
        _ => false,
    }
}

fn dispatch_tool(ctx: &HandlerContext, name: &str, arguments: &Value) -> Result<String> {
    let _docs_lock = rewrites_documents(name, arguments)
        .then(|| crate::storage::docs::lock_documents(&ctx.handoff_dir))
        .transpose()?;
    match name {
        "handoff_init" => init::handle(ctx, arguments),
        "handoff_update_task" => update_task::handle(ctx, arguments),
        "handoff_list_tasks" => list_tasks::handle(ctx, arguments),
        "handoff_save_context" => save_context::handle(ctx, arguments),
        "handoff_load_context" => load_context::handle(ctx, arguments),
        "handoff_dashboard" => dashboard::handle(ctx, arguments),
        "handoff_get_config" => config::handle_get(ctx, arguments),
        "handoff_update_config" => config::handle_update(ctx, arguments),
        "handoff_doctor" => doctor::handle(ctx, arguments),
        "handoff_release_check" => release_check::handle(ctx, arguments),
        "handoff_next_step" => next_step::handle(ctx, arguments),
        "handoff_get_task" => get_task::handle(ctx, arguments),
        "handoff_check_criterion" => check_criterion::handle(ctx, arguments),
        "handoff_import_context" => import_context::handle(ctx, arguments),
        "handoff_refer" => refer::handle(ctx, arguments),
        "handoff_list_referrals" => referrals::handle_list(ctx, arguments),
        "handoff_get_referral" => referrals::handle_get(ctx, arguments),
        "handoff_update_referral" => referrals::handle_update(ctx, arguments),
        "handoff_update_session" => update_session::handle(ctx, arguments),
        "handoff_log_time" => log_time::handle(ctx, arguments),
        "handoff_get_metrics" => metrics::handle(ctx, arguments),
        "handoff_snapshot_metrics" => metrics::handle_snapshot(ctx, arguments),
        "handoff_get_metrics_snapshot" => metrics::handle_get_snapshot(ctx, arguments),
        "handoff_list_sessions" => list_sessions::handle(ctx, arguments),
        "handoff_list_assignees" => assignees::handle(ctx, arguments),
        "handoff_bulk_update_tasks" => bulk_update::handle(ctx, arguments),
        "handoff_get_session" => get_session::handle(ctx, arguments),
        "handoff_get_capacity" => capacity::handle(ctx, arguments),
        "handoff_auto_schedule" => auto_schedule::handle(ctx, arguments),
        "handoff_add_assignee" => assignees::handle_add(ctx, arguments),
        "handoff_update_assignee" => assignees::handle_update(ctx, arguments),
        "handoff_remove_assignee" => assignees::handle_remove(ctx, arguments),
        "handoff_list_milestones" => milestones::handle_list(ctx, arguments),
        "handoff_add_milestone" => milestones::handle_add(ctx, arguments),
        "handoff_update_milestone" => milestones::handle_update(ctx, arguments),
        "handoff_remove_milestone" => milestones::handle_remove(ctx, arguments),
        "handoff_update_calendar" => calendar::handle_update_calendar(ctx, arguments),
        "handoff_update_labels" => calendar::handle_update_labels(ctx, arguments),
        "handoff_start_project" => calendar::handle_start_project(ctx, arguments),
        "handoff_memory_save" => memory::handle_save(ctx, arguments),
        "handoff_memory_query" => memory::handle_query(ctx, arguments),
        "handoff_memory_delete" => memory::handle_delete(ctx, arguments),
        "handoff_memory_cleanup" => memory::handle_cleanup(ctx, arguments),
        "handoff_memory_strip_usage_stats" => memory::handle_strip_usage_stats(ctx, arguments),
        "handoff_fork_session" => fork_session::handle(ctx, arguments),
        "handoff_merge_sessions" => merge_sessions::handle(ctx, arguments),
        "handoff_timer_start" => timer::handle_start(ctx, arguments),
        "handoff_timer_stop" => timer::handle_stop(ctx, arguments),
        "handoff_timer_get_time" => timer::handle_get_time(ctx, arguments),
        "handoff_brainstorm_start" => brainstorm::handle_start(ctx, arguments),
        "handoff_brainstorm_turn" => brainstorm::handle_turn(ctx, arguments),
        "handoff_brainstorm_status" => brainstorm::handle_status(ctx, arguments),
        "handoff_brainstorm_finalize" => brainstorm::handle_finalize(ctx, arguments),
        "handoff_doc_save" => docs::handle_doc_save(ctx, arguments),
        "handoff_doc_update_section" => docs::handle_doc_update_section(ctx, arguments),
        "handoff_doc_get" => docs::handle_doc_get(ctx, arguments),
        "handoff_doc_list" => docs::handle_doc_list(ctx, arguments),
        "handoff_doc_delete" => docs::handle_doc_delete(ctx, arguments),
        "handoff_doc_reassemble" => docs::handle_doc_reassemble(ctx, arguments),
        "handoff_doc_tree" => docs::handle_doc_tree(ctx, arguments),
        "handoff_doc_graph" => docs::handle_doc_graph(ctx, arguments),
        "handoff_doc_trace" => docs::handle_doc_trace(ctx, arguments),
        "handoff_doc_verify" => docs::handle_doc_verify(ctx, arguments),
        "handoff_doc_verify_status" => docs::handle_doc_verify_status(ctx, arguments),
        "handoff_doc_repair_task_ids" => docs::handle_doc_repair_task_ids(ctx, arguments),
        "handoff_doc_repair_frontmatter" => doc_repair::handle(ctx, arguments),
        "handoff_doc_query" => docs_query::handle_doc_query(ctx, arguments),
        "handoff_doc_analyze" => docs_query::handle_doc_analyze(ctx, arguments),
        "handoff_doc_export" => doc_export::handle_doc_export(ctx, arguments),
        "handoff_doc_import" => docs_query::handle_doc_import(ctx, arguments),
        "handoff_doc_req_list" => docs_query::handle_doc_req_list(ctx, arguments),
        "handoff_doc_req_status" => docs_query::handle_doc_req_status(ctx, arguments),
        "handoff_doc_req_import" => docs_query::handle_doc_req_import(ctx, arguments),
        "handoff_doc_req_scan" => docs_query::handle_doc_req_scan(ctx, arguments),
        "handoff_doc_req_impact" => docs_query::handle_doc_req_impact(ctx, arguments),
        "handoff_trace_record" => trace::handle_trace_record(ctx, arguments),
        "handoff_trace_report" => trace::handle_trace_report(ctx, arguments),
        "handoff_trace_slice" => trace::handle_trace_slice(ctx, arguments),
        "handoff_trace_history" => trace::handle_trace_history(ctx, arguments),
        "handoff_trace_baseline" => trace_baseline::handle_trace_baseline(ctx, arguments),
        "handoff_trace_delta" => trace_delta::handle_trace_delta(ctx, arguments),
        "handoff_trace_ingest" => trace_ingest::handle_trace_ingest(ctx, arguments),
        "handoff_trace_scaffold" => trace_scaffold::handle_trace_scaffold(ctx, arguments),
        "handoff_trace_suspect" => trace_suspect::handle_trace_suspect(ctx, arguments),
        "handoff_trace_impact" => trace_impact::handle_trace_impact(ctx, arguments),
        "handoff_trace_lint" => trace_lint::handle_trace_lint(ctx, arguments),
        "handoff_trace_matrix" => trace_matrix::handle_trace_matrix(ctx, arguments),
        "handoff_trace_next" => trace_next::handle_trace_next(ctx, arguments),
        "handoff_trace_propose" => trace_propose::handle_trace_propose(ctx, arguments),
        "handoff_trace_tasks" => trace_tasks::handle_trace_tasks(ctx, arguments),
        "handoff_trace_tree" => trace_tree::handle_trace_tree(ctx, arguments),
        "handoff_trace_test_run" => trace_test_run::handle_trace_test_run(ctx, arguments),
        "handoff_trace_update" => trace_update::handle_trace_update(ctx, arguments),
        "handoff_task_checklist" => task_checklist::handle(ctx, arguments),
        "handoff_claim_task" => claim_release::handle_claim(ctx, arguments),
        "handoff_release_task" => claim_release::handle_release(ctx, arguments),
        "handoff_reclaim_task" => claim_release::handle_reclaim(ctx, arguments),
        "handoff_list_agents" => list_agents::handle(ctx, arguments),
        "handoff_overview" => overview::handle(ctx, arguments),
        "handoff_events" => events::handle(ctx, arguments),
        "handoff_report" => report::handle_report(ctx, arguments),
        "handoff_review_init" => review_board::handle_init(ctx, arguments),
        "handoff_review_add" => review_board::handle_add(ctx, arguments),
        "handoff_review_list" => review_list::handle(ctx, arguments),
        "handoff_review_read" => review_section::handle_read(ctx, arguments),
        "handoff_review_update" => review_section::handle_update(ctx, arguments),
        "handoff_review_resolve" => review_resolve::handle(ctx, arguments),
        "handoff_roadmap" => roadmap::handle(ctx, arguments),
        "handoff_worktree_merge" => worktree_merge::handle(ctx, arguments),
        _ => Err(anyhow::anyhow!("Tool not implemented: {name}")),
    }
}

fn tool_response(result: Result<String>) -> JsonRpcResponse {
    match result {
        Ok(content) => {
            let tool_result = serde_json::json!({
                "content": [{
                    "type": "text",
                    "text": content
                }]
            });
            JsonRpcResponse::success(None, tool_result)
        }
        Err(e) => {
            // A requirement-tree rejection carries its machine-readable
            // `{code, item, message, path?}` errors both as a trailing
            // `errors: [...]` line of the text and as `structuredContent`, so
            // a caller can branch on `code` without parsing prose.
            let tree = e.downcast_ref::<tree_guard::TreeValidationFailed>();
            let text = match tree {
                Some(failed) => format!("Error: {}", tree_guard::doc_error_message(failed)),
                None => format!("Error: {e}"),
            };
            let mut tool_result = serde_json::json!({
                "isError": true,
                "content": [{
                    "type": "text",
                    "text": text
                }]
            });
            if let Some(failed) = tree {
                tool_result["structuredContent"] = serde_json::json!({
                    "error": {
                        "code": "tree_validation_failed",
                        "errors": failed.errors_json(),
                    }
                });
            }
            JsonRpcResponse::success(None, tool_result)
        }
    }
}

/// Structured form of a `warnings` entry. Carries machine-readable severity
/// and code plus a human-readable message and optional fix hint, so
/// consumers (VSCode UI, skills) can branch on `code` instead of parsing
/// free-text strings. See design doc `diagnostics-improvement-plan` D1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructuredWarning {
    /// "error", "warning", "info"
    pub severity: String,
    /// Stable machine-readable code, e.g. "DIAG-T001"
    pub code: String,
    /// Human-readable message
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fix_hint: Option<String>,
    /// Ids of the documents the diagnostic is about, for diagnostics that
    /// aggregate over several documents (e.g. `DIAG-R001`). Omitted from the
    /// JSON when empty so every other diagnostic keeps its existing shape.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub affected_doc_ids: Vec<String>,
    /// Ids of the sub-document items (e.g. SubItem `stable_id`s) the
    /// diagnostic is about (e.g. `DIAG-D004`). Omitted from the JSON when
    /// empty so every other diagnostic keeps its existing shape.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub affected_items: Vec<String>,
}

/// A single `warnings` array entry. `#[serde(untagged)]` lets plain strings
/// and structured objects coexist in the same JSON array without a
/// discriminant field, so existing clients that only understand
/// `Vec<String>` keep working (they just render the structured variant as a
/// JSON object instead of a string) while newer clients can branch on
/// `typeof w === "object"` to read `severity`/`code`/`fix_hint`.
///
/// Deliberately not introducing a parallel `diagnostics` field — this enum
/// extends the existing `warnings` field in place (D1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Warning {
    Plain(String),
    Structured(StructuredWarning),
}

impl From<String> for Warning {
    fn from(message: String) -> Self {
        Warning::Plain(message)
    }
}

impl From<&str> for Warning {
    fn from(message: &str) -> Self {
        Warning::Plain(message.to_string())
    }
}

impl From<StructuredWarning> for Warning {
    fn from(warning: StructuredWarning) -> Self {
        Warning::Structured(warning)
    }
}

#[cfg(test)]
mod handler_context_tests {
    use super::*;

    #[test]
    fn handler_context_carries_agent_id_and_dirs() {
        // HandlerContext must expose agent_id / project_dir / handoff_dir so
        // handlers stop each re-resolving these from `arguments` themselves.
        let ctx = HandlerContext {
            agent_id: Some("agent-1".to_string()),
            project_dir: PathBuf::from("/tmp/proj"),
            handoff_dir: PathBuf::from("/tmp/proj/.handoff"),
        };
        assert_eq!(ctx.agent_id.as_deref(), Some("agent-1"));
        assert_eq!(ctx.project_dir, PathBuf::from("/tmp/proj"));
        assert_eq!(ctx.handoff_dir, PathBuf::from("/tmp/proj/.handoff"));
    }

    #[test]
    fn handle_tool_call_dispatches_with_context() {
        // handle_tool_call must accept a HandlerContext and route it through
        // to the handler (using an unknown tool name keeps this test
        // independent of any single handler's filesystem side effects).
        let ctx = HandlerContext {
            agent_id: None,
            project_dir: PathBuf::from("/tmp/proj"),
            handoff_dir: PathBuf::from("/tmp/proj/.handoff"),
        };
        let resp = handle_tool_call(&ctx, "not_a_real_tool", &Value::Null);
        let result = resp.result.expect("response should carry a result");
        assert_eq!(result["isError"], true);
    }
}

#[cfg(test)]
mod warning_tests {
    use super::*;

    #[test]
    fn structured_warning_serializes_all_fields() {
        let warning = StructuredWarning {
            severity: "warning".to_string(),
            code: "DIAG-T001".to_string(),
            message: "config.toml に [trace] セクションがありません".to_string(),
            fix_hint: Some("config.toml に [trace] セクションを追加してください".to_string()),
            affected_doc_ids: Vec::new(),
            affected_items: Vec::new(),
        };
        let json = serde_json::to_value(&warning).expect("should serialize");
        assert_eq!(json["severity"], "warning");
        assert_eq!(json["code"], "DIAG-T001");
        assert_eq!(
            json["message"],
            "config.toml に [trace] セクションがありません"
        );
        assert_eq!(
            json["fix_hint"],
            "config.toml に [trace] セクションを追加してください"
        );
    }

    #[test]
    fn structured_warning_omits_fix_hint_when_none() {
        let warning = StructuredWarning {
            severity: "info".to_string(),
            code: "DIAG-T002".to_string(),
            message: "layer 付きドキュメントが 0 件です".to_string(),
            fix_hint: None,
            affected_doc_ids: Vec::new(),
            affected_items: Vec::new(),
        };
        let json = serde_json::to_value(&warning).expect("should serialize");
        assert!(
            json.get("fix_hint").is_none(),
            "fix_hint should be omitted when None, got: {json:?}"
        );
    }

    #[test]
    fn warning_plain_serializes_as_bare_string() {
        // Backward compatibility: existing Vec<String> warnings must keep
        // serializing as plain JSON strings, not wrapped objects.
        let warning: Warning = "legacy warning text".into();
        let json = serde_json::to_value(&warning).expect("should serialize");
        assert_eq!(json, serde_json::json!("legacy warning text"));
    }

    #[test]
    fn warning_structured_serializes_as_object() {
        let warning: Warning = StructuredWarning {
            severity: "error".to_string(),
            code: "DIAG-T003".to_string(),
            message: "unreadable ドキュメントがあります".to_string(),
            fix_hint: None,
            affected_doc_ids: Vec::new(),
            affected_items: Vec::new(),
        }
        .into();
        let json = serde_json::to_value(&warning).expect("should serialize");
        assert_eq!(json["severity"], "error");
        assert_eq!(json["code"], "DIAG-T003");
    }

    #[test]
    fn warning_array_mixes_plain_and_structured_untagged() {
        // The untagged union must allow a Vec<Warning> to serialize as a
        // flat JSON array mixing bare strings and objects, so legacy
        // Vec<String> consumers still get strings for old-style warnings.
        let warnings: Vec<Warning> = vec![
            "plain legacy warning".into(),
            StructuredWarning {
                severity: "warning".to_string(),
                code: "DIAG-T001".to_string(),
                message: "structured warning".to_string(),
                fix_hint: Some("run handoff_doc_req_scan".to_string()),
                affected_doc_ids: Vec::new(),
                affected_items: Vec::new(),
            }
            .into(),
        ];
        let json = serde_json::to_value(&warnings).expect("should serialize");
        let arr = json.as_array().expect("should be array");
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0], serde_json::json!("plain legacy warning"));
        assert_eq!(arr[1]["code"], "DIAG-T001");
        assert_eq!(arr[1]["fix_hint"], "run handoff_doc_req_scan");
    }
}

#[cfg(test)]
mod resolve_project_path_tests {
    use super::resolve_project_path;
    use std::path::Path;

    #[test]
    fn relative_paths_are_taken_from_the_project_dir() {
        assert_eq!(
            resolve_project_path(Path::new("/proj"), "ci/out.xml"),
            Path::new("/proj/ci/out.xml")
        );
    }

    #[test]
    fn absolute_paths_are_kept() {
        assert_eq!(
            resolve_project_path(Path::new("/proj"), "/var/log/out.xml"),
            Path::new("/var/log/out.xml")
        );
    }
}

/// t-vskill.10: messages returned to users (errors, warnings) must not point at
/// the internal `wiki/` directory — distributed users do not have it.
#[cfg(test)]
mod wiki_reference_tests {
    use std::path::Path;

    /// Built from pieces so this test file does not match its own needle.
    const NEEDLE: &str = concat!("wi", "ki/");

    /// `refer.rs` legitimately classifies user-supplied reference strings that
    /// start with the needle; that is input detection, not a message.
    fn is_allowed(line: &str) -> bool {
        line.contains(concat!("starts_with(\"wi", "ki/\")"))
    }

    fn is_comment(line: &str) -> bool {
        let t = line.trim_start();
        t.starts_with("//")
    }

    #[test]
    fn handler_sources_do_not_embed_wiki_paths_in_runtime_strings() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/mcp/handlers");
        let mut offenders = Vec::new();
        for entry in std::fs::read_dir(&dir).expect("read handlers dir") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let src = std::fs::read_to_string(&path).expect("read handler source");
            for (n, line) in src.lines().enumerate() {
                if line.contains(NEEDLE) && !is_comment(line) && !is_allowed(line) {
                    offenders.push(format!(
                        "{}:{}: {}",
                        path.file_name().unwrap().to_string_lossy(),
                        n + 1,
                        line.trim()
                    ));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "runtime messages must not reference internal wiki paths:\n{}",
            offenders.join("\n")
        );
    }
}
