use anyhow::Result;
use chrono::Utc;
use serde_json::{json, Value};

use super::docs::{
    propagation_failed_warning, recompute_requirement_dev_stages,
    status_dependent_requirement_links,
};
use super::milestones::{
    frozen_assignment_warning, requested_task_milestone, unknown_milestone_warnings,
};
use super::session_roadmap::caller_session_id;
use super::update_task::{
    append_review_board_sync, done_guard_blocker_message, done_guard_findings,
    done_task_overwrite_warnings, log_direct_actual_hours_change, non_empty, resolve_done_guard,
    ReviewTransition,
};
use super::HandlerContext;
use crate::storage::config::read_config;
use crate::storage::docs::DocSet;
use crate::storage::tasks::*;

/// Keys of one `updates[]` entry that `apply_single_update` actually applies
/// (and the tool schema documents). Anything else would be silently dropped
/// while the call still reports `applied`, so it is rejected up front instead.
const SUPPORTED_UPDATE_FIELDS: &[&str] = &[
    "task_id",
    TASK_ID_ALIAS,
    "status",
    "priority",
    "assignee",
    "notes",
    "notes_append",
    "schedule",
];

/// Accepted alias of `task_id` on an `updates[]` element (FR-V0473-014).
const TASK_ID_ALIAS: &str = "id";

/// Shape example appended to the `missing task_id` error so a caller sees what
/// an element should look like (FR-V0473-014).
const MISSING_TASK_ID_MESSAGE: &str = "missing task_id (each updates[] element needs \"task_id\"; \
     \"id\" is accepted as an alias. Example: {\"task_id\": \"t1\", \"status\": \"done\"})";

/// Resolves the task id of one `updates[]` element from `task_id` or its
/// `id` alias. Both given and naming different tasks is an error rather than
/// a silent preference for one of them.
fn resolve_update_task_id(update: &Value) -> Result<Option<&str>, String> {
    let task_id = update.get("task_id").and_then(|v| v.as_str());
    let alias = update.get(TASK_ID_ALIAS).and_then(|v| v.as_str());
    match (task_id, alias) {
        (Some(t), Some(a)) if t != a => Err(format!(
            "conflicting task ids: task_id '{t}' and id '{a}' differ; pass only task_id"
        )),
        (Some(t), _) => Ok(Some(t)),
        (None, alias) => Ok(alias),
    }
}

/// Keys of `updates[].schedule` that `apply_single_update` actually applies.
const SUPPORTED_SCHEDULE_FIELDS: &[&str] = &[
    "start_date",
    "due_date",
    "estimate_hours",
    "actual_hours",
    "remaining_hours",
    "milestone",
    "pinned",
    "baseline_start",
    "baseline_due",
];

/// Names (sorted) of the keys in `update` — and in its `schedule` object, as
/// `schedule.<key>` — that bulk update does not support.
fn unsupported_fields(update: &Value) -> Vec<String> {
    let unknown = |obj: &Value, supported: &[&str], prefix: &str| -> Vec<String> {
        obj.as_object()
            .into_iter()
            .flat_map(|m| m.keys())
            .filter(|k| !supported.contains(&k.as_str()))
            .map(|k| format!("{prefix}{k}"))
            .collect()
    };
    let mut fields = unknown(update, SUPPORTED_UPDATE_FIELDS, "");
    if let Some(schedule) = update.get("schedule") {
        fields.extend(unknown(schedule, SUPPORTED_SCHEDULE_FIELDS, "schedule."));
    }
    fields.sort();
    fields
}

/// One bulk call: the settings every update shares, and the requirement-side
/// state accumulated over them so the documents are read and written once
/// however many tasks it updates. The Review Board follows after the writes.
struct BulkCall<'a> {
    handoff_dir: &'a std::path::Path,
    require_estimate_hours: bool,
    agent_id: Option<&'a str>,
    /// The caller's session, recorded on status changes.
    session_id: Option<String>,
    done_guard: &'a str,
    force: bool,
    /// Loaded by the first done-guard check, reused by the recompute.
    doc_set: Option<DocSet>,
    /// Requirements whose `dev_stage` the committed status changes affect.
    affected: Vec<TaskLink>,
    /// Committed status changes the Review Board follows, per task.
    board_changes: Vec<(String, ReviewTransition)>,
    /// Tasks this call moved to `in_progress`.
    started: Vec<String>,
}

pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let require_estimate_hours = read_config(&handoff.join("config.toml"))
        .map(|c| c.settings.require_estimate_hours)
        .unwrap_or(true);

    // `[trace] done_guard`, same mode and same `force` override as
    // `handoff_update_task`: a bulk patch must not be a way around the guard
    // (t-vfix.4).
    let done_guard = resolve_done_guard(handoff);
    let force = arguments
        .get("force")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let updates = arguments
        .get("updates")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow::anyhow!("'updates' parameter is required (array)"))?;

    let mut applied: u32 = 0;
    let mut errors: Vec<Value> = Vec::new();
    let mut warnings: Vec<Value> = Vec::new();
    let mut call = BulkCall {
        handoff_dir: handoff,
        require_estimate_hours,
        agent_id: ctx.agent_id.as_deref(),
        session_id: caller_session_id(ctx),
        done_guard: &done_guard,
        force,
        doc_set: None,
        affected: Vec::new(),
        board_changes: Vec::new(),
        started: Vec::new(),
    };

    for update in updates {
        let task_id = match resolve_update_task_id(update) {
            Ok(Some(id)) => id,
            Ok(None) => {
                errors.push(json!({"task_id": null, "error": MISSING_TASK_ID_MESSAGE}));
                continue;
            }
            Err(message) => {
                errors.push(json!({"task_id": null, "error": message}));
                continue;
            }
        };

        // An update carrying fields this tool would silently ignore is
        // rejected whole (nothing applied, not counted in `applied`).
        let unsupported = unsupported_fields(update);
        if !unsupported.is_empty() {
            errors.push(json!({
                "task_id": task_id,
                "error": format!(
                    "Task {task_id}: unsupported fields in bulk update: [{}]. \
                     Use handoff_update_task for these fields.",
                    unsupported.join(", ")
                ),
            }));
            continue;
        }

        // A rejected update is reported per task and the rest still land: that is
        // this tool's established `applied` + `errors[]` contract.
        match apply_single_update(&mut call, task_id, update) {
            Ok(warning) => {
                applied += 1;
                if let Some(warning) = warning {
                    warnings.push(json!({"task_id": task_id, "warning": warning}));
                }
            }
            Err(e) => errors.push(json!({"task_id": task_id, "error": e.to_string()})),
        }
    }

    for task_id in &call.started {
        if let Some(notice) = super::changed_requirements::notice(handoff, task_id) {
            warnings.push(json!({"task_id": task_id, "warning": notice}));
        }
    }

    // FR-V0512-002: one recompute after every task write, so tasks sharing a
    // requirement are judged in their final statuses. The writes have landed,
    // so a failure here is a warning rather than a failed call.
    let (docs, propagation) =
        match recompute_requirement_dev_stages(handoff, call.doc_set, &call.affected) {
            Ok(p) => (p.doc_set, p.warnings),
            Err(e) => (None, vec![propagation_failed_warning(&e)]),
        };
    warnings.extend(
        propagation
            .into_iter()
            .map(|warning| json!({"task_id": null, "warning": warning})),
    );

    // SPEC-RBFIX-001/004: the board follows each committed change, after the
    // recompute so that its documents are reused. A board failure is a warning.
    let tasks_dir = handoff.join("tasks");
    for (task_id, change) in call.board_changes {
        let mut lines = String::new();
        append_review_board_sync(
            &ctx.project_dir,
            handoff,
            &tasks_dir,
            &task_id,
            Some(change),
            docs.as_ref(),
            &mut lines,
        );
        if !lines.is_empty() {
            warnings.push(json!({"task_id": task_id, "warning": lines.trim_start()}));
        }
    }

    let mut result = json!({
        "applied": applied,
        "errors": errors,
    });
    // Present only when a `warn`-mode guard, an actual_hours log failure, a
    // frozen-milestone assignment, an undefined milestone name, a notes
    // overwrite of a finished task, a claim of another agent or a dev_stage recompute produced one, so the response shape for
    // every other call is unchanged.
    if !warnings.is_empty() {
        result["warnings"] = Value::Array(warnings);
    }

    serde_json::to_string_pretty(&result).map_err(Into::into)
}

fn apply_single_update(
    call: &mut BulkCall<'_>,
    task_id: &str,
    update: &Value,
) -> Result<Option<String>> {
    let BulkCall {
        handoff_dir,
        require_estimate_hours,
        agent_id,
        done_guard,
        force,
        ..
    } = *call;
    let tasks_dir = &handoff_dir.join("tasks");
    let task_dir = find_task_dir_by_id(tasks_dir, task_id)?
        .ok_or_else(|| anyhow::anyhow!("{}", suggest_task_id(tasks_dir, task_id)))?;

    let _lock = crate::storage::tasks::lock_task(&task_dir)?;
    let (mut data, current_status) = read_task(&task_dir)?
        .ok_or_else(|| anyhow::anyhow!("Task file not found for {task_id}"))?;
    let claim_notice = super::update_task::foreign_claim_notice(
        task_id,
        data.lock.as_ref(),
        agent_id,
        &current_status,
        update.get("status").and_then(|v| v.as_str()),
    );

    if let Some(priority) = update.get("priority").and_then(|v| v.as_str()) {
        validate_priority(Some(priority))?;
        data.priority = Some(priority.to_string());
    }

    // Same advisory as `handoff_update_task`, taken before the notes below
    // are replaced.
    let overwrite_warnings =
        done_task_overwrite_warnings(task_id, &current_status, &data, update, force);

    if let Some(notes) = update.get("notes").and_then(|v| v.as_str()) {
        data.notes = Some(notes.to_string());
    } else if let Some(append) = update.get("notes_append").and_then(|v| v.as_str()) {
        let timestamp = Utc::now().format("%Y-%m-%dT%H:%M:%S");
        let block = format!("--- {timestamp}\n{append}");
        match &mut data.notes {
            Some(existing) if !existing.is_empty() => {
                existing.push_str(&format!("\n\n{block}"));
            }
            _ => data.notes = Some(block),
        }
    }

    if update.get("assignee").is_some() {
        data.assignee = update
            .get("assignee")
            .and_then(|v| v.as_str())
            .map(String::from);
    }

    // Stored `actual_hours` before this patch — a direct change is logged to
    // `time_log.jsonl` as a signed delta once the write commits.
    let actual_hours_before = data.schedule.as_ref().and_then(|s| s.actual_hours);
    let milestone_before = data.schedule.as_ref().and_then(|s| s.milestone.clone());

    if let Some(sched_val) = update.get("schedule") {
        let schedule = data.schedule.get_or_insert_with(Default::default);
        if let Some(sd) = sched_val.get("start_date").and_then(|v| v.as_str()) {
            schedule.start_date = non_empty(sd);
        }
        if let Some(dd) = sched_val.get("due_date").and_then(|v| v.as_str()) {
            schedule.due_date = non_empty(dd);
        }
        if let Some(eh) = sched_val.get("estimate_hours").and_then(|v| v.as_f64()) {
            schedule.estimate_hours = Some(eh);
        }
        if let Some(ah) = sched_val.get("actual_hours").and_then(|v| v.as_f64()) {
            schedule.actual_hours = Some(ah);
        }
        if let Some(rh) = sched_val.get("remaining_hours").and_then(|v| v.as_f64()) {
            schedule.remaining_hours = Some(rh);
        }
        if let Some(ms) = sched_val.get("milestone").and_then(|v| v.as_str()) {
            schedule.milestone = non_empty(ms);
        }
        if let Some(p) = sched_val.get("pinned").and_then(|v| v.as_bool()) {
            schedule.pinned = Some(p);
        }
        // Baseline dates: "" resets to None (same contract as handoff_update_task).
        if let Some(b) = sched_val.get("baseline_start").and_then(|v| v.as_str()) {
            schedule.baseline_start = non_empty(b);
        }
        if let Some(b) = sched_val.get("baseline_due").and_then(|v| v.as_str()) {
            schedule.baseline_due = non_empty(b);
        }
    }

    let new_status = update
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or(&current_status);

    if !is_valid_status(new_status) {
        anyhow::bail!("Invalid status: {new_status}");
    }

    if new_status == "done" && current_status != "done" {
        validate_done_transition(&task_dir, &data)?;
        data.completed_at = Some(Utc::now().to_rfc3339());
    }
    if new_status != current_status {
        crate::storage::tasks::clear_completion_on_reopen(&mut data, new_status);
    }
    if new_status == "skipped" && current_status != "skipped" {
        validate_skipped_transition(&task_dir, &data)?;
    }

    // `[trace] done_guard` (wiki/260 §3.4): entering review/done with
    // outstanding requirement blockers is rejected in `block` mode (unless
    // `force`) and reported as a warning in `warn` mode, exactly like
    // `handoff_update_task`. Judged before any write so a rejection leaves
    // the task untouched. A bulk update carries no `requirement_ids`, so the
    // task's stored links are the whole link set.
    let mut guard_warning = None;
    let transitioning_to_guarded_status =
        (new_status == "review" || new_status == "done") && new_status != current_status;
    if transitioning_to_guarded_status
        && done_guard != "off"
        && !(done_guard == "block" && force)
        && data.task_links.iter().any(|l| l.link_type == "requirement")
    {
        let doc_set = match &mut call.doc_set {
            Some(doc_set) => doc_set,
            empty => empty.insert(DocSet::load(handoff_dir)?),
        };
        if let Some(findings) =
            done_guard_findings(handoff_dir, doc_set.docs(), task_id, &data.task_links)?
        {
            if let Some(blocker_msg) = done_guard_blocker_message(task_id, &findings) {
                if done_guard == "block" {
                    anyhow::bail!(
                        "{blocker_msg} [trace] done_guard = \"block\" rejects this status \
                         change; pass force: true to override, fix the blockers first, or \
                         change [trace] done_guard."
                    );
                }
                guard_warning = Some(blocker_msg);
            }
        }
    }

    // Orphan guard (`[trace] orphan_guard`, REQ-TRC-002), same predicate and
    // same `force` as `handoff_update_task`: `block` rejects this one update
    // into `errors[]`, `warn` adds a `warnings[]` entry. A bulk update carries
    // neither labels nor `requirement_ids`, so the stored task is judged.
    let orphan_warning = if transitioning_to_guarded_status {
        super::orphan_guard::check_entering(
            handoff_dir,
            force,
            super::orphan_guard::Entering::StatusChange,
            &super::orphan_guard::EnteringTask {
                id: task_id,
                title: &data.title,
                status: new_status,
                labels: &data.labels,
                task_dir: Some(&task_dir),
                docs: call.doc_set.as_ref(),
            },
            &data.task_links,
        )?
    } else {
        None
    };

    // Guard the same invariant handoff_update_task enforces, or a bulk patch
    // becomes a way around it. The check is on the task as it would be written —
    // status and schedule already merged — not on the patch. Parent tasks (with
    // children) and tasks in todo/blocked/skipped are exempt.
    let has_children = task_has_children(&task_dir)?;
    validate_estimate_required(
        require_estimate_hours,
        task_id,
        &data.title,
        new_status,
        has_children,
        false,
        data.schedule.as_ref(),
    )?;

    data.updated_at = Some(Utc::now().to_rfc3339());
    let given_up = crate::storage::tasks::give_up_lease(&mut data, &current_status, new_status);

    // t374/t375: write-then-remove, never remove-then-write — see
    // `write_task_transition`'s doc comment (src/storage/tasks.rs).
    write_task_transition(&task_dir, &current_status, new_status, &data)?;
    if let Some(lock) = given_up {
        crate::storage::tasks::record_lease_given_up(
            handoff_dir,
            task_id,
            &lock,
            format!("revert_status={new_status}"),
        );
    }
    if new_status != current_status {
        call.affected
            .extend(status_dependent_requirement_links(&data.task_links));
        if new_status == "in_progress" {
            call.started.push(task_id.to_string());
        }
    }

    // A bulk update takes no labels, so only the status can move the board.
    if let Some(change) = ReviewTransition::of(&current_status, new_status, &data) {
        call.board_changes.push((task_id.to_string(), change));
    }

    // FR-502: record the committed transition. Best-effort — the write has
    // landed, so a log failure must not turn this update into an error.
    let _ = crate::storage::events::append_status_changed(
        handoff_dir,
        task_id,
        &current_status,
        new_status,
        agent_id,
        call.session_id.as_deref(),
    );

    let log_warning = log_direct_actual_hours_change(
        handoff_dir,
        task_id,
        actual_hours_before,
        data.schedule.as_ref().and_then(|s| s.actual_hours),
        agent_id,
    );

    // REQ-MS-CFG-002: advisory only — the write above has already landed.
    let frozen_warning = frozen_assignment_warning(
        handoff_dir,
        milestone_before.as_deref(),
        data.schedule.as_ref().and_then(|s| s.milestone.as_deref()),
    );

    // Advisory as well: a milestone name this update passed that config.toml
    // does not define, as in `handoff_update_task`.
    let unknown_milestone =
        unknown_milestone_warnings(handoff_dir, requested_task_milestone(update));

    let warnings: Vec<String> = [
        claim_notice,
        guard_warning,
        orphan_warning,
        log_warning,
        frozen_warning,
    ]
    .into_iter()
    .flatten()
    .chain(unknown_milestone)
    .chain(overwrite_warnings)
    .collect();
    Ok((!warnings.is_empty()).then(|| warnings.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::handlers::HandlerContext;
    use crate::storage::docs::{
        doc_set_io_counts, read_doc, write_doc, DocMetadata, SubItem, Verification,
        VerificationItem,
    };
    use std::collections::HashMap;

    fn ctx(handoff_dir: std::path::PathBuf) -> HandlerContext {
        HandlerContext {
            agent_id: None,
            project_dir: handoff_dir.parent().unwrap().to_path_buf(),
            handoff_dir,
        }
    }

    fn make_todo_task(task_dir: &std::path::Path, id: &str) {
        std::fs::create_dir_all(task_dir).unwrap();
        let data = TaskData {
            id: id.to_string(),
            title: "Test".to_string(),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links: Vec::new(),
            done_criteria: Vec::new(),
            schedule: Some(Schedule {
                estimate_hours: Some(2.0),
                ..Default::default()
            }),
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: HashMap::new(),
        };
        write_task(task_dir, "todo", &data).unwrap();
    }

    #[test]
    fn bulk_update_rejects_unsupported_fields_without_applying_any_of_the_update() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let task_dir = handoff_dir.join("tasks").join("t1-test");
        make_todo_task(&task_dir, "t1");
        make_todo_task(&handoff_dir.join("tasks").join("t2-test"), "t2");
        let c = ctx(handoff_dir);

        let out: Value = serde_json::from_str(
            &handle(
                &c,
                &json!({"updates": [
                    {"task_id": "t1", "priority": "high", "dependencies": ["t2"], "labels": ["x"]},
                    {"task_id": "t2", "priority": "low"}
                ]}),
            )
            .unwrap(),
        )
        .unwrap();

        assert_eq!(out["applied"], 1, "{out}");
        let errors = out["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1, "{out}");
        assert_eq!(errors[0]["task_id"], "t1");
        assert_eq!(
            errors[0]["error"],
            "Task t1: unsupported fields in bulk update: [dependencies, labels]. \
             Use handoff_update_task for these fields."
        );
        let (t1, _) = read_task(&task_dir).unwrap().unwrap();
        assert_eq!(
            t1.priority, None,
            "rejected update must not be partly applied"
        );
        assert!(t1.dependencies.is_empty());
    }

    #[test]
    fn bulk_update_rejects_unknown_schedule_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        make_todo_task(&handoff_dir.join("tasks").join("t1-test"), "t1");
        let c = ctx(handoff_dir);
        let out: Value = serde_json::from_str(
            &handle(
                &c,
                &json!({"updates": [{"task_id": "t1", "schedule": {"milestone": "m1", "estimte_hours": 3}}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["applied"], 0, "{out}");
        assert!(out["errors"][0]["error"]
            .as_str()
            .unwrap()
            .contains("[schedule.estimte_hours]"));
    }

    #[test]
    fn bulk_update_accepts_every_supported_field() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        make_todo_task(&handoff_dir.join("tasks").join("t1-test"), "t1");
        let c = ctx(handoff_dir);
        let out: Value = serde_json::from_str(
            &handle(
                &c,
                &json!({"updates": [{
                    "task_id": "t1", "status": "in_progress", "priority": "low",
                    "assignee": "a", "notes": "n", "notes_append": "m",
                    "schedule": {
                        "start_date": "2026-01-01", "due_date": "2026-01-02",
                        "estimate_hours": 2.0, "actual_hours": 1.0, "remaining_hours": 1.0,
                        "milestone": "m", "pinned": true,
                        "baseline_start": "2026-01-01", "baseline_due": "2026-01-02"
                    }
                }]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["applied"], 1, "{out}");
        assert!(out["errors"].as_array().unwrap().is_empty(), "{out}");
    }

    fn read_log(handoff_dir: &std::path::Path) -> Vec<crate::storage::time_log::TimeLogEntry> {
        crate::storage::time_log::read_time_log(handoff_dir).unwrap()
    }

    #[test]
    fn bulk_update_of_actual_hours_appends_signed_direct_update_deltas() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        make_todo_task(&tasks_dir.join("t1-test"), "t1");
        make_todo_task(&tasks_dir.join("t2-test"), "t2");
        let c = ctx(handoff_dir.clone());

        // Raise t1 from unset (0) to 3, then lower it to 1; set t2 to 2 once.
        for (id, hours) in [("t1", 3.0), ("t1", 1.0), ("t2", 2.0), ("t2", 2.0)] {
            let out = handle(
                &c,
                &json!({"updates": [{"task_id": id, "schedule": {"actual_hours": hours}}]}),
            )
            .unwrap();
            assert!(out.contains("\"applied\": 1"), "{out}");
        }

        let log = read_log(&handoff_dir);
        let t1: Vec<f64> = log
            .iter()
            .filter(|e| e.task_id == "t1")
            .map(|e| e.hours)
            .collect();
        let t2: Vec<f64> = log
            .iter()
            .filter(|e| e.task_id == "t2")
            .map(|e| e.hours)
            .collect();
        assert_eq!(t1, vec![3.0, -2.0]);
        assert_eq!(t2, vec![2.0], "an unchanged value must not log again");
        assert!(log
            .iter()
            .all(|e| e.source.as_deref() == Some(crate::storage::time_log::SOURCE_DIRECT_UPDATE)));
    }

    #[test]
    fn bulk_update_without_actual_hours_logs_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        make_todo_task(&handoff_dir.join("tasks").join("t1-test"), "t1");
        let c = ctx(handoff_dir.clone());
        handle(
            &c,
            &json!({"updates": [{"task_id": "t1", "schedule": {"milestone": "m1"}}]}),
        )
        .unwrap();
        assert!(read_log(&handoff_dir).is_empty());
    }

    fn read_schedule(task_dir: &std::path::Path) -> Schedule {
        read_task(task_dir)
            .unwrap()
            .unwrap()
            .0
            .schedule
            .expect("schedule")
    }

    /// Baseline dates follow `handoff_update_task`'s contract: a value sets
    /// them, an omitted key leaves them alone, `""` resets them to unset (so
    /// the next `auto_schedule` run records a fresh baseline). Unlike
    /// `auto_schedule`, a bulk patch overwrites an existing baseline.
    #[test]
    fn bulk_update_sets_keeps_overwrites_and_resets_baseline_dates() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let task_dir = handoff_dir.join("tasks").join("t1-test");
        make_todo_task(&task_dir, "t1");
        let c = ctx(handoff_dir);
        let patch = |schedule: Value| {
            let out = handle(
                &c,
                &json!({"updates": [{"task_id": "t1", "schedule": schedule}]}),
            )
            .unwrap();
            assert!(out.contains("\"applied\": 1"), "{out}");
        };

        patch(json!({"baseline_start": "2026-03-02", "baseline_due": "2026-03-06"}));
        let s = read_schedule(&task_dir);
        assert_eq!(s.baseline_start.as_deref(), Some("2026-03-02"));
        assert_eq!(s.baseline_due.as_deref(), Some("2026-03-06"));

        // Unrelated schedule keys leave the baseline untouched.
        patch(json!({"milestone": "m1"}));
        let s = read_schedule(&task_dir);
        assert_eq!(s.baseline_start.as_deref(), Some("2026-03-02"));
        assert_eq!(s.baseline_due.as_deref(), Some("2026-03-06"));

        // Each baseline field is independent; a new value overwrites.
        patch(json!({"baseline_due": "2026-03-09"}));
        let s = read_schedule(&task_dir);
        assert_eq!(s.baseline_start.as_deref(), Some("2026-03-02"));
        assert_eq!(s.baseline_due.as_deref(), Some("2026-03-09"));

        // "" resets only the named field.
        patch(json!({"baseline_start": ""}));
        let s = read_schedule(&task_dir);
        assert_eq!(s.baseline_start, None);
        assert_eq!(s.baseline_due.as_deref(), Some("2026-03-09"));
    }

    /// `apply_single_update` renames the task file (`todo` <-> `in_progress`,
    /// changing `_task.<status>.json`'s name) on every call here. Before
    /// t375's fix it did `find_task_file` -> `remove_file` -> `write_task`,
    /// briefly leaving zero task files on disk; a concurrent unlocked reader
    /// (`read_task`) landing in that window would see `None` and report a
    /// spurious "Task not found". `write_task_transition` closes that window
    /// by writing the new-named file before removing the stale one.
    #[test]
    fn concurrent_bulk_update_status_transitions_and_read_do_not_report_task_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        make_todo_task(&tasks_dir.join("t1-test"), "t1");
        let task_dir = tasks_dir.join("t1-test");

        let c = ctx(handoff_dir);
        let writer = std::thread::spawn(move || {
            for i in 0..50 {
                let status = if i % 2 == 0 { "in_progress" } else { "todo" };
                handle(
                    &c,
                    &json!({
                        "updates": [
                            { "task_id": "t1", "status": status }
                        ]
                    }),
                )
                .unwrap();
            }
        });

        let reader_task_dir = task_dir.clone();
        let reader = std::thread::spawn(move || {
            for _ in 0..200 {
                let result = crate::storage::tasks::read_task(&reader_task_dir).unwrap();
                assert!(
                    result.is_some(),
                    "read_task observed zero task files mid-write (Task not found race)"
                );
            }
        });

        writer.join().unwrap();
        reader.join().unwrap();

        assert!(read_task(&task_dir).unwrap().is_some());
    }

    /// A todo task linked (role `implements`) to each of `requirements`.
    fn make_linked_task(handoff_dir: &std::path::Path, id: &str, requirements: &[&str]) {
        let task_dir = handoff_dir.join("tasks").join(format!("{id}-test"));
        make_todo_task(&task_dir, id);
        let (mut data, status) = read_task(&task_dir).unwrap().unwrap();
        data.task_links = requirements
            .iter()
            .map(|r| TaskLink {
                target: "doc-1".to_string(),
                link_type: "requirement".to_string(),
                label: Some(r.to_string()),
                ..Default::default()
            })
            .collect();
        write_task(&task_dir, &status, &data).unwrap();
    }

    fn make_requirement_doc(handoff_dir: &std::path::Path, items: &[(&str, &[&str])]) {
        let mut doc = DocMetadata::new(
            "doc-1".to_string(),
            "reqs".to_string(),
            "Reqs".to_string(),
            "spec".to_string(),
            Utc::now().to_rfc3339(),
        );
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
            items: vec![VerificationItem {
                fragment_seq: Some(1),
                heading: "Section".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "section".to_string(),
                sub_items: items
                    .iter()
                    .enumerate()
                    .map(|(index, (id, task_ids))| SubItem {
                        index,
                        stable_id: Some(id.to_string()),
                        task_ids: task_ids.iter().map(|t| t.to_string()).collect(),
                        ..Default::default()
                    })
                    .collect(),
                label: None,
            }],
        });
        std::fs::create_dir_all(handoff_dir.join("docs")).unwrap();
        write_doc(handoff_dir, &doc).unwrap();
    }

    fn dev_stages(handoff_dir: &std::path::Path) -> Vec<Option<String>> {
        let doc = read_doc(handoff_dir, "reqs").unwrap().unwrap();
        doc.verification.unwrap().items[0]
            .sub_items
            .iter()
            .map(|s| s.dev_stage.clone())
            .collect()
    }

    fn finish_both(done_guard: &str) {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        make_linked_task(&handoff_dir, "t1", &["REQ-1"]);
        make_linked_task(&handoff_dir, "t2", &["REQ-1", "REQ-2"]);
        make_requirement_doc(
            &handoff_dir,
            &[("REQ-1", &["t1", "t2"]), ("REQ-2", &["t2"])],
        );
        std::fs::write(
            handoff_dir.join("config.toml"),
            format!("[trace]\ndone_guard = \"{done_guard}\"\n"),
        )
        .unwrap();
        let before = doc_set_io_counts::of(&handoff_dir);

        handle(
            &ctx(handoff_dir.clone()),
            &json!({"updates": [
                {"task_id": "t1", "status": "done"},
                {"task_id": "t2", "status": "done"},
            ]}),
        )
        .unwrap();

        let after = doc_set_io_counts::of(&handoff_dir);
        assert_eq!(
            dev_stages(&handoff_dir),
            vec![Some("implemented".to_string()); 2]
        );
        assert_eq!(after.loads - before.loads, 1, "one DocSet load per call");
        assert_eq!(after.writing_flushes - before.writing_flushes, 1);
    }

    #[test]
    fn bulk_update_propagates_with_one_doc_set_read_and_write() {
        finish_both("off");
    }

    /// The done guard's `DocSet` is the one propagation reuses.
    #[test]
    fn bulk_update_shares_the_done_guard_doc_set_with_propagation() {
        finish_both("warn");
    }

    #[test]
    fn bulk_update_without_a_status_change_loads_no_documents() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        make_linked_task(&handoff_dir, "t1", &["REQ-1"]);
        make_requirement_doc(&handoff_dir, &[("REQ-1", &["t1"])]);
        let before = doc_set_io_counts::of(&handoff_dir);

        handle(
            &ctx(handoff_dir.clone()),
            &json!({"updates": [{"task_id": "t1", "priority": "low", "status": "todo"}]}),
        )
        .unwrap();

        assert_eq!(doc_set_io_counts::of(&handoff_dir), before);
    }

    fn bulk(c: &HandlerContext, updates: Value) -> Value {
        serde_json::from_str(&handle(c, &json!({ "updates": updates })).unwrap()).unwrap()
    }

    fn file(handoff_dir: &std::path::Path, name: &str) -> String {
        std::fs::read_to_string(handoff_dir.join(name)).unwrap_or_default()
    }

    /// SPEC-RBFIX-001 / SPEC-RBFIX-004: a bulk update keeps the Review Board
    /// in step like `handoff_update_task`.
    #[test]
    fn bulk_update_into_review_adds_a_board_item_and_leaving_resolves_it() {
        for (to, resolution) in [
            ("done", "approved"),
            ("in_progress", "rework"),
            ("todo", "superseded"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let handoff_dir = tmp.path().join(".handoff");
            make_todo_task(&handoff_dir.join("tasks").join("t1-test"), "t1");
            make_todo_task(&handoff_dir.join("tasks").join("t2-test"), "t2");
            let c = ctx(handoff_dir.clone());

            let out = bulk(
                &c,
                json!([
                    {"task_id": "t1", "status": "review"},
                    {"task_id": "t2", "status": "review"},
                ]),
            );
            assert_eq!(out["applied"], 2, "{out}");
            assert!(out.get("warnings").is_none(), "success is silent: {out}");
            let board = file(&handoff_dir, "review_board.md");
            assert!(board.contains("- task_id: t1"), "{to}: {board}");
            assert!(board.contains("- task_id: t2"), "{to}: {board}");

            let out = bulk(&c, json!([{"task_id": "t1", "status": to}]));
            assert!(out.get("warnings").is_none(), "{out}");
            let board = file(&handoff_dir, "review_board.md");
            assert!(!board.contains("- task_id: t1"), "{to}: {board}");
            assert!(board.contains("- task_id: t2"), "{to}: {board}");
            let decisions = file(&handoff_dir, "review_board_decisions.md");
            assert!(
                decisions.contains(&format!("resolution: {resolution}")),
                "{to}: {decisions}"
            );
        }
    }

    #[test]
    fn bulk_update_into_review_of_a_task_waiting_for_its_merge_adds_no_item() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let task_dir = handoff_dir.join("tasks").join("t1-test");
        make_todo_task(&task_dir, "t1");
        let (mut data, status) = read_task(&task_dir).unwrap().unwrap();
        data.labels = vec!["awaiting-merge".to_string()];
        write_task(&task_dir, &status, &data).unwrap();

        let out = bulk(
            &ctx(handoff_dir.clone()),
            json!([{"task_id": "t1", "status": "review"}]),
        );

        assert_eq!(out["applied"], 1, "{out}");
        assert!(!handoff_dir.join("review_board.md").exists());
    }

    /// SPEC-RBFIX-003: the status change stands when the board cannot follow.
    #[test]
    fn bulk_update_board_failure_is_a_warning_of_the_task_and_the_status_lands() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let task_dir = handoff_dir.join("tasks").join("t1-test");
        make_todo_task(&task_dir, "t1");
        // A directory where the board file should be fails every board write.
        std::fs::create_dir(handoff_dir.join("review_board.md")).unwrap();

        let out = bulk(
            &ctx(handoff_dir),
            json!([{"task_id": "t1", "status": "review"}]),
        );

        assert_eq!(out["applied"], 1, "{out}");
        assert!(out["errors"].as_array().unwrap().is_empty(), "{out}");
        let warnings = out["warnings"].as_array().expect("warnings");
        assert_eq!(warnings.len(), 1, "{out}");
        assert_eq!(warnings[0]["task_id"], "t1");
        assert!(
            warnings[0]["warning"]
                .as_str()
                .unwrap()
                .starts_with("Warning: review board auto-sync failed"),
            "{out}"
        );
        assert_eq!(read_task(&task_dir).unwrap().unwrap().1, "review");
    }

    /// SPEC-RMAP-018: the done guard, the orphan guard, the dev_stage
    /// recompute and the board items share one read of the documents.
    #[test]
    fn bulk_update_into_review_reads_the_documents_once() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        make_linked_task(&handoff_dir, "t1", &["REQ-1"]);
        make_linked_task(&handoff_dir, "t2", &["REQ-2"]);
        make_requirement_doc(&handoff_dir, &[("REQ-1", &["t1"]), ("REQ-2", &["t2"])]);
        let before = doc_set_io_counts::of(&handoff_dir);

        let out = bulk(
            &ctx(handoff_dir.clone()),
            json!([
                {"task_id": "t1", "status": "review"},
                {"task_id": "t2", "status": "review"},
            ]),
        );

        assert_eq!(out["applied"], 2, "{out}");
        let after = doc_set_io_counts::of(&handoff_dir);
        assert_eq!(after.corpus_reads - before.corpus_reads, 1);
        let board = file(&handoff_dir, "review_board.md");
        assert!(board.contains("- REQ-1"), "{board}");
        assert!(board.contains("- REQ-2"), "{board}");
    }
}
