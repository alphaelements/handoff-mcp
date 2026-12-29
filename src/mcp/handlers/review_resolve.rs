//! `handoff_review_resolve` (RBD-002, SPEC-RBD-005): move a resolved item from
//! the review board to the decisions archive. The file work lives in
//! [`crate::storage::review_decisions`].

use anyhow::{bail, Result};
use serde_json::{json, Value};

use super::auto_place::{self, Created};
use super::review_session_decision;
use super::session_roadmap::caller_session_id;
use super::task_reader::ORIGIN_TASK_ID;
use super::update_task;
use super::HandlerContext;
use crate::storage::review_board::DECISIONS_FILE;
use crate::storage::review_board_items::section_choices;
use crate::storage::review_decisions::{prepare_decision, resolve_item};
use crate::storage::review_section::{read_item, ReviewSection, SectionRef};
use crate::storage::tasks::{find_task_dir_by_id, is_valid_priority};

/// Label of the task an escalated item becomes: work only the user can do.
const ESCALATION_LABEL: &str = "user-action";

fn required_str<'a>(arguments: &'a Value, key: &str) -> Result<&'a str> {
    match arguments.get(key) {
        Some(Value::String(s)) => Ok(s.as_str()),
        None | Some(Value::Null) => bail!("'{key}' parameter is required"),
        Some(_) => bail!("'{key}' must be a string"),
    }
}

fn optional_bool(arguments: &Value, key: &str) -> Result<Option<bool>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => bail!("'{key}' must be a boolean"),
    }
}

/// Notes of the user-action task an escalated item becomes: where it came
/// from, the item's content, what the user chose and wrote, and why it is
/// escalated.
fn escalation_notes(section: &ReviewSection, id: &str, reason: &str) -> String {
    let mut notes = format!(
        "Escalated from review board item {id} ({}).",
        section.category
    );
    for (label, link) in [("task", &section.task_id), ("doc", &section.doc_id)] {
        if let Some(link) = link {
            notes.push_str(&format!("\nRelated {label}: {link}"));
        }
    }
    let body = section.body.trim();
    if !body.is_empty() {
        notes.push_str(&format!("\n\n{body}"));
    }
    let choices = section_choices(section);
    if !choices.is_empty() {
        notes.push_str("\n\nSelected choices:");
        for choice in &choices {
            notes.push_str(&format!("\n- {choice}"));
        }
    }
    let memo = section.memo.trim();
    if !memo.is_empty() {
        notes.push_str(&format!("\n\nUser memo:\n{memo}"));
    }
    notes.push_str(&format!("\n\nEscalation reason: {}", reason.trim()));
    notes
}

/// The task an escalated item became.
struct Escalation {
    task_id: String,
    /// Warnings about its creation and about putting it on the roadmap.
    warnings: Vec<String>,
    /// Its `roadmap_placement`, when there is something to tell.
    placement: Option<Value>,
}

/// Creates the `user-action` task for the item `id` and puts it on the
/// roadmap, with the task the item is about as its origin (SPEC-RMAP-005).
fn create_escalation_task(ctx: &HandlerContext, id: &str, reason: &str) -> Result<Escalation> {
    let tasks_dir = ctx.handoff_dir.join("tasks");
    let mut warnings = Vec::new();
    let section = read_item(&ctx.handoff_dir, SectionRef::Id(id))?;
    let mut task = json!({
        "title": section.title,
        "labels": [ESCALATION_LABEL],
        "notes": escalation_notes(&section, id, reason),
    });
    // A hand-edited board may hold any priority text; only a valid one is kept.
    if let Some(priority) = section.priority.as_deref().filter(|p| is_valid_priority(p)) {
        task["priority"] = json!(priority);
    }
    if let Some(origin) = section.task_id.as_deref() {
        // The user asked for the escalation, not for the origin: a task that
        // cannot be read must not stop it.
        match find_task_dir_by_id(&tasks_dir, origin) {
            Ok(_) => task[ORIGIN_TASK_ID] = json!(origin),
            Err(e) => warnings.push(format!(
                "Warning: {ORIGIN_TASK_ID} '{origin}' cannot be looked up, so the task was \
                 created without an origin: {e:#}"
            )),
        }
    }
    let config = crate::storage::config::read_config(&ctx.handoff_dir.join("config.toml"));
    let require_estimate = config
        .as_ref()
        .map(|c| c.settings.require_estimate_hours)
        .unwrap_or(true);
    let mut reads = update_task::CallReads::default();
    let (task_id, message) = update_task::handle_create(
        &tasks_dir,
        &section.title,
        &task,
        &json!({}),
        require_estimate,
        &ctx.project_dir,
        &ctx.handoff_dir,
        &update_task::resolve_done_guard(&ctx.handoff_dir),
        false,
        &mut reads,
        caller_session_id(ctx).as_deref(),
    )?;
    // The lines after the confirmation are warnings.
    let told = message.lines().skip(1).filter(|line| !line.is_empty());
    warnings.extend(told.map(str::to_string));
    let created = Created {
        id: &task_id,
        payload: None,
    };
    let (report, lines) = auto_place::place_created(ctx, &[created], &mut reads.docs).into_single();
    warnings.extend(lines);
    Ok(Escalation {
        placement: report.map(serde_json::to_value).transpose()?,
        task_id,
        warnings,
    })
}

pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let id = required_str(arguments, "id")?;
    let decision = required_str(arguments, "decision")?;
    // Validated before the resolve writes anything.
    let record_session_decision =
        optional_bool(arguments, "record_session_decision")?.unwrap_or(false);
    let escalate = optional_bool(arguments, "escalate")?.unwrap_or(false);

    // NFR-RB-102 AC2: the task is created first so the archive entry can name
    // it; the decision text is validated up front so the archive write that
    // follows cannot be refused for it and leave an orphan task behind.
    let (decision, escalation) = if escalate {
        prepare_decision(decision)?;
        let escalation = create_escalation_task(ctx, id, decision)?;
        (
            format!(
                "Escalated to {ESCALATION_LABEL} task {}: {}",
                escalation.task_id,
                decision.trim()
            ),
            Some(escalation),
        )
    } else {
        (decision.to_string(), None)
    };
    let escalated_task_id = escalation.as_ref().map(|e| e.task_id.clone());
    let decision = decision.as_str();

    let resolved = resolve_item(
        &ctx.handoff_dir,
        id,
        decision,
        chrono::Utc::now().date_naive(),
    )
    .map_err(|e| match &escalated_task_id {
        // The task already exists; name it so the caller does not retry the
        // escalation and create a second one.
        Some(task_id) => e.context(format!(
            "escalation task {task_id} was created but '{id}' is still on the board; \
             do not retry with escalate=true (that would create a second task), \
             resolve '{id}' without escalate instead"
        )),
        None => e,
    })?;
    let mut warnings = resolved.warnings;
    let mut placement = None;
    if let Some(escalation) = escalation {
        warnings.extend(escalation.warnings);
        placement = escalation.placement;
    }
    // RBD-003: the resolve is already done; a missing session is only a warning.
    if record_session_decision {
        warnings.extend(review_session_decision::record(
            ctx,
            &resolved.id,
            &resolved.title,
            decision,
        ));
    }
    let mut result = json!({
        "id": resolved.id,
        "title": resolved.title,
        "task_id": resolved.task_id,
        "doc_id": resolved.doc_id,
        "memo": resolved.memo,
        "selected_choices": resolved.selected_choices,
        // Same shape as `handoff_save_context` / `add_decision` take, so the
        // caller can pass it on unchanged (FR-RB-103).
        "decision": review_session_decision::session_decision(&resolved.id, &resolved.title, decision),
        "escalated_task_id": escalated_task_id,
        "removed_images": resolved.removed_images,
        "decisions_path": format!(".handoff/{DECISIONS_FILE}"),
        "warnings": warnings,
    });
    if let Some(placement) = placement {
        result["roadmap_placement"] = placement;
    }
    serde_json::to_string_pretty(&result).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> (tempfile::TempDir, HandlerContext) {
        let dir = tempfile::tempdir().unwrap();
        let handoff_dir = dir.path().join(".handoff");
        std::fs::create_dir_all(&handoff_dir).unwrap();
        std::fs::write(
            handoff_dir.join("review_board.md"),
            "## X\n\n### A <!-- rb-id: R-001 -->\n- date: 2026-11-17\n\nBody.\n\n- [ ] 確認済み\n\nメモ:\n",
        )
        .unwrap();
        let ctx = HandlerContext {
            agent_id: None,
            project_dir: dir.path().to_path_buf(),
            handoff_dir,
        };
        (dir, ctx)
    }

    #[test]
    fn resolve_is_write_classified() {
        assert!(crate::mcp::router::is_write_tool("handoff_review_resolve"));
    }

    #[test]
    fn resolve_returns_the_id_and_moves_the_item() {
        let (_d, ctx) = ctx();
        let out: Value =
            serde_json::from_str(&handle(&ctx, &json!({"id": "R-001", "decision": "Go"})).unwrap())
                .unwrap();
        assert_eq!(out["id"], "R-001");
        assert_eq!(out["warnings"], json!([]));
        let board = std::fs::read_to_string(ctx.handoff_dir.join("review_board.md")).unwrap();
        assert!(!board.contains("R-001"));
        let dec = std::fs::read_to_string(ctx.handoff_dir.join(DECISIONS_FILE)).unwrap();
        assert!(dec.contains("original_id: R-001"));
    }

    #[test]
    fn response_carries_a_decision_object_ready_for_save_context() {
        let (_d, ctx) = ctx();
        let out: Value =
            serde_json::from_str(&handle(&ctx, &json!({"id": "R-001", "decision": "Go"})).unwrap())
                .unwrap();
        assert_eq!(
            out["decision"],
            json!({
                "decision": "Resolved R-001: A \u{2014} Go",
                "confidence": "confirmed",
                "reason": "User resolved via review board",
            })
        );
        assert_eq!(out["task_id"], Value::Null);
        assert_eq!(out["memo"], "");
        assert_eq!(out["selected_choices"], json!([]));
    }

    #[test]
    fn the_decision_object_is_accepted_by_save_context() {
        let (_d, ctx) = ctx();
        std::fs::create_dir_all(ctx.handoff_dir.join("sessions")).unwrap();
        let out: Value =
            serde_json::from_str(&handle(&ctx, &json!({"id": "R-001", "decision": "Go"})).unwrap())
                .unwrap();
        crate::mcp::handlers::save_context::handle(
            &ctx,
            &json!({"summary": "s", "decisions": [out["decision"].clone()]}),
        )
        .unwrap();
    }

    #[test]
    fn argument_errors_change_nothing() {
        let (_d, ctx) = ctx();
        let before = std::fs::read(ctx.handoff_dir.join("review_board.md")).unwrap();
        for args in [
            json!({"decision": "Go"}),
            json!({"id": "R-001"}),
            json!({"id": "R-404", "decision": "Go"}),
            json!({"id": 1, "decision": "Go"}),
            json!({"id": "R-001", "decision": 5}),
        ] {
            assert!(handle(&ctx, &args).is_err(), "{args}");
        }
        assert_eq!(
            std::fs::read(ctx.handoff_dir.join("review_board.md")).unwrap(),
            before
        );
        assert!(!ctx.handoff_dir.join(DECISIONS_FILE).exists());
    }

    #[test]
    fn record_session_decision_appends_to_the_active_session() {
        let (_d, ctx) = ctx();
        std::fs::create_dir_all(ctx.handoff_dir.join("sessions")).unwrap();
        crate::mcp::handlers::save_context::handle(
            &ctx,
            &json!({"summary": "s", "session_status": "active"}),
        )
        .unwrap();
        let out: Value = serde_json::from_str(
            &handle(
                &ctx,
                &json!({"id": "R-001", "decision": "Go", "record_session_decision": true}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["warnings"], json!([]));
        let sessions =
            crate::storage::sessions::read_active_sessions(&ctx.handoff_dir.join("sessions"))
                .unwrap();
        assert_eq!(
            sessions[0].decisions,
            vec![json!({
                "decision": "Resolved R-001: A \u{2014} Go",
                "confidence": "confirmed",
                "reason": "User resolved via review board",
            })]
        );
    }

    #[test]
    fn record_session_decision_without_session_warns_but_resolves() {
        let (_d, ctx) = ctx();
        let out: Value = serde_json::from_str(
            &handle(
                &ctx,
                &json!({"id": "R-001", "decision": "Go", "record_session_decision": true}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["warnings"].as_array().unwrap().len(), 1);
        assert!(out["warnings"][0]
            .as_str()
            .unwrap()
            .contains("No active session"));
        let board = std::fs::read_to_string(ctx.handoff_dir.join("review_board.md")).unwrap();
        assert!(!board.contains("R-001"));
    }

    #[test]
    fn session_decision_is_not_recorded_by_default_or_when_false() {
        for extra in [json!({}), json!({"record_session_decision": false})] {
            let (_d, ctx) = ctx();
            std::fs::create_dir_all(ctx.handoff_dir.join("sessions")).unwrap();
            crate::mcp::handlers::save_context::handle(
                &ctx,
                &json!({"summary": "s", "session_status": "active"}),
            )
            .unwrap();
            let mut args = json!({"id": "R-001", "decision": "Go"});
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            handle(&ctx, &args).unwrap();
            let sessions =
                crate::storage::sessions::read_active_sessions(&ctx.handoff_dir.join("sessions"))
                    .unwrap();
            assert!(sessions[0].decisions.is_empty());
        }
    }

    #[test]
    fn non_boolean_record_flag_is_rejected_before_any_write() {
        let (_d, ctx) = ctx();
        let args = json!({"id": "R-001", "decision": "Go", "record_session_decision": "yes"});
        assert!(handle(&ctx, &args).is_err());
        assert!(!ctx.handoff_dir.join(DECISIONS_FILE).exists());
    }

    // --- NFR-RB-102: coexistence with save_context, one-action escalation ---

    fn rich_ctx() -> (tempfile::TempDir, HandlerContext) {
        let (d, ctx) = ctx();
        std::fs::create_dir_all(ctx.handoff_dir.join("tasks")).unwrap();
        std::fs::write(
            ctx.handoff_dir.join("review_board.md"),
            "## X\n\n### Run migration <!-- rb-id: R-001 -->\n- item_type: decision\n- priority: high\n- task_id: t9\n- doc_id: some-doc\n- date: 2026-11-17\n\nPlease run it.\n\n- [x] **A** now\n- [ ] **B** later\n\n- [x] 確認済み\n\nメモ: do it tonight\n",
        )
        .unwrap();
        (d, ctx)
    }

    #[test]
    fn save_context_after_a_recorded_resolve_does_not_duplicate_the_decision() {
        let (_d, ctx) = ctx();
        std::fs::create_dir_all(ctx.handoff_dir.join("sessions")).unwrap();
        crate::mcp::handlers::save_context::handle(
            &ctx,
            &json!({"summary": "s", "session_status": "active"}),
        )
        .unwrap();
        let out: Value = serde_json::from_str(
            &handle(
                &ctx,
                &json!({"id": "R-001", "decision": "Go", "record_session_decision": true}),
            )
            .unwrap(),
        )
        .unwrap();
        // The caller passes the returned decision on, as the skill instructs.
        for _ in 0..2 {
            crate::mcp::handlers::save_context::handle(
                &ctx,
                &json!({
                    "summary": "s",
                    "session_status": "active",
                    "decisions": [out["decision"].clone()],
                }),
            )
            .unwrap();
        }
        let sessions =
            crate::storage::sessions::read_active_sessions(&ctx.handoff_dir.join("sessions"))
                .unwrap();
        assert_eq!(sessions[0].decisions, vec![out["decision"].clone()]);
    }

    #[test]
    fn a_failed_resolve_after_escalation_names_the_created_task() {
        let (_d, ctx) = rich_ctx();
        // A directory where the archive file should be makes the resolve fail
        // after the task has been created.
        std::fs::create_dir(ctx.handoff_dir.join(DECISIONS_FILE)).unwrap();
        let err = handle(
            &ctx,
            &json!({"id": "R-001", "decision": "Needs a human", "escalate": true}),
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        let tasks_dir = ctx.handoff_dir.join("tasks");
        let created: Vec<_> = std::fs::read_dir(&tasks_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(created.len(), 1, "one task was created before the failure");
        assert!(msg.contains("escalation task"), "{msg}");
        assert!(msg.contains("do not retry"), "{msg}");
        let name = created[0].file_name().to_string_lossy().to_string();
        let task_id = name.split('-').next().unwrap();
        assert!(msg.contains(task_id), "{msg} / {name}");
        let board = std::fs::read_to_string(ctx.handoff_dir.join("review_board.md")).unwrap();
        assert!(board.contains("R-001"));
    }

    #[test]
    fn escalate_creates_a_user_action_task_and_removes_the_item() {
        let (_d, ctx) = rich_ctx();
        let out: Value = serde_json::from_str(
            &handle(
                &ctx,
                &json!({"id": "R-001", "decision": "Needs a human", "escalate": true}),
            )
            .unwrap(),
        )
        .unwrap();
        let tid = out["escalated_task_id"]
            .as_str()
            .expect("task id")
            .to_string();
        let board = std::fs::read_to_string(ctx.handoff_dir.join("review_board.md")).unwrap();
        assert!(!board.contains("R-001"));

        let tasks_dir = ctx.handoff_dir.join("tasks");
        let dir = crate::storage::tasks::find_task_dir_by_id(&tasks_dir, &tid)
            .unwrap()
            .unwrap();
        let (task, _status) = crate::storage::tasks::read_task(&dir).unwrap().unwrap();
        assert_eq!(task.title, "Run migration");
        assert_eq!(task.labels, vec!["user-action".to_string()]);
        assert_eq!(task.priority.as_deref(), Some("high"));
        let notes = task.notes.unwrap();
        for needle in [
            "R-001",
            "Please run it.",
            "**A** now",
            "do it tonight",
            "Needs a human",
            "t9",
            "some-doc",
        ] {
            assert!(notes.contains(needle), "{needle} missing from {notes}");
        }
        assert!(notes.contains("Selected choices:\n- **A** now"), "{notes}");
    }

    #[test]
    fn escalate_keeps_the_id_reserved_and_links_the_task_in_the_archive() {
        let (_d, ctx) = rich_ctx();
        let out: Value = serde_json::from_str(
            &handle(
                &ctx,
                &json!({"id": "R-001", "decision": "Needs a human", "escalate": true}),
            )
            .unwrap(),
        )
        .unwrap();
        let tid = out["escalated_task_id"].as_str().unwrap();
        let dec = std::fs::read_to_string(ctx.handoff_dir.join(DECISIONS_FILE)).unwrap();
        assert!(dec.contains("rb-id: R-001"));
        assert!(dec.contains(&format!("Escalated to user-action task {tid}")));
        assert!(dec.contains("Needs a human"));
        // The decision object stays save_context-compatible.
        assert!(out["decision"]["decision"].as_str().unwrap().contains(tid));
    }

    #[test]
    fn without_escalate_no_task_is_created() {
        let (_d, ctx) = rich_ctx();
        let out: Value =
            serde_json::from_str(&handle(&ctx, &json!({"id": "R-001", "decision": "ok"})).unwrap())
                .unwrap();
        assert_eq!(out["escalated_task_id"], Value::Null);
        assert!(std::fs::read_dir(ctx.handoff_dir.join("tasks"))
            .unwrap()
            .next()
            .is_none());
    }

    #[test]
    fn escalate_with_unknown_id_or_bad_flag_creates_nothing() {
        let (_d, ctx) = rich_ctx();
        for args in [
            json!({"id": "R-404", "decision": "x", "escalate": true}),
            json!({"id": "R-001", "decision": "x", "escalate": "yes"}),
            json!({"id": "R-001", "decision": "  ", "escalate": true}),
        ] {
            assert!(handle(&ctx, &args).is_err(), "{args}");
        }
        assert!(std::fs::read_dir(ctx.handoff_dir.join("tasks"))
            .unwrap()
            .next()
            .is_none());
        let board = std::fs::read_to_string(ctx.handoff_dir.join("review_board.md")).unwrap();
        assert!(board.contains("R-001"));
    }
}
