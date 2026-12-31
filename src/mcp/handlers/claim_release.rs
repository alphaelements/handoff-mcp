//! `handoff_claim_task` / `handoff_release_task` / `handoff_reclaim_task`
//! handlers (spec 6.2, 6.3; multi-WT spec FR-2.3).
//!
//! Wraps [`crate::storage::tasks::claim_task`] and
//! [`crate::storage::tasks::release_task_checked`], which do the actual flock-guarded
//! read-modify-write. This module only resolves arguments and the task
//! directory, and formats the result for the tool-call response.
//! `handle_reclaim` performs its own flock-guarded read-modify-write inline
//! (see its doc comment) rather than through `release_task_checked`, since
//! it intentionally skips the ownership check that function enforces.

use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use chrono::Utc;
use serde_json::Value;

use super::session_roadmap::caller_session_id;
use super::{update_task, HandlerContext};
use crate::storage::session_target::{caller_session, Caller, CallerSession};
use crate::storage::sessions::{is_closed_session_prefix, read_session_entries};
use crate::storage::tasks::{ExpiredLease, TaskData, TaskLink, UNKNOWN_IDENTITY};

/// Default lease TTL (seconds) applied when `lease_ttl` is omitted: 30 minutes.
const DEFAULT_LEASE_TTL_SECONDS: u64 = 1800;

// `UNKNOWN_IDENTITY` (fallback agent/session identity used when the caller
// does not yet carry one) is defined in `storage::tasks` and re-exported
// here so ownership-check code (`release_task_checked`) and this handler agree on
// the exact sentinel value. `ctx.agent_id` is always set in the server (fixed
// at startup, see `crate::mcp::router::set_agent_id`); on the CLI it is the
// `--agent-id` flag (`crate::cli`), and `None` only for a `task reclaim`
// without one and for in-process tests that never set an identity;
// `session_id` has no equivalent context field at all yet, so it is always
// taken from `arguments` with this same fallback.

pub fn handle_claim(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let tasks_dir = ctx.handoff_dir.join("tasks");
    // Lazy scan (spec 3.3.5, 7.2): reclaim any expired leases before this
    // claim attempt reads lock state, so a stale expired lock never blocks
    // (or is raced against) a fresh claim.
    let lease_warnings = reclaim_expired_leases(&ctx.handoff_dir, &tasks_dir);

    let task_id = arguments
        .get("task_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'task_id' is required"))?;
    let lease_ttl = arguments
        .get("lease_ttl")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_LEASE_TTL_SECONDS);

    let agent_id = ctx.agent_id.as_deref().unwrap_or(UNKNOWN_IDENTITY);
    let (session_id, session_warning) =
        claiming_session(ctx, arguments.get("session_id").and_then(|v| v.as_str()));

    let task_dir = crate::storage::tasks::find_task_dir(&tasks_dir, task_id)?;

    let (data, status_changed) = crate::storage::tasks::claim_task(
        &task_dir,
        agent_id,
        &session_id,
        lease_ttl,
        &ctx.handoff_dir,
    )?;

    // Advisory scope conflict detection (multi-WT spec FR-2.4): never
    // rejects the claim, only informs the caller of overlap with another
    // active task's declared scope_paths. Best-effort — a scan failure (e.g.
    // a transient I/O error while walking `tasks_dir`) must not undo an
    // already-committed claim, so it degrades to "no warnings" rather than
    // failing the whole call.
    let mut warnings: Vec<Value> =
        crate::storage::tasks::detect_scope_conflicts(&tasks_dir, task_id, &data.scope_paths)
            .unwrap_or_default()
            .iter()
            .map(serde_json::to_value)
            .collect::<std::result::Result<_, _>>()?;
    warnings.extend(session_warning);
    warnings.extend(missing_estimate_warning(&ctx.handoff_dir, &task_dir, &data));

    if status_changed {
        if let Some(message) = super::changed_requirements::notice(&ctx.handoff_dir, task_id) {
            warnings.push(serde_json::json!({ "level": "info", "message": message }));
        }
    }

    let mut response = serde_json::to_value(&data)?;
    if !warnings.is_empty() {
        response["warnings"] = Value::Array(warnings);
    }
    if !lease_warnings.is_empty() {
        response["lease_warnings"] = serde_json::to_value(&lease_warnings)?;
    }
    if status_changed {
        let dev_stage_warnings = propagate_dev_stage(&ctx.handoff_dir, &data.task_links);
        if !dev_stage_warnings.is_empty() {
            response["dev_stage_warnings"] = serde_json::to_value(&dev_stage_warnings)?;
        }
        if crate::storage::config::schedule_stale_notice_enabled(&ctx.handoff_dir) {
            response["schedule_stale"] = Value::Bool(true);
        }
    }

    serde_json::to_string_pretty(&response).map_err(Into::into)
}

/// A warning (`{level, message}`) when the claimed task is a leaf without the
/// estimate the project requires: it is claimed all the same, but every change
/// of it is refused until it has one. Best-effort, like the other warnings of
/// a committed claim.
fn missing_estimate_warning(
    handoff_dir: &std::path::Path,
    task_dir: &std::path::Path,
    data: &TaskData,
) -> Option<Value> {
    let (_, status) = crate::storage::tasks::read_task(task_dir).ok()??;
    let has_children = crate::storage::tasks::task_has_children(task_dir).ok()?;
    let refused = crate::storage::tasks::validate_estimate_required(
        update_task::resolve_require_estimate_hours(handoff_dir),
        &data.id,
        &data.title,
        &status,
        has_children,
        false,
        data.schedule.as_ref(),
    )
    .is_err();
    refused.then(|| {
        let id = &data.id;
        serde_json::json!({
            "level": "warn",
            "message": format!(
                "[CLAIM_NO_ESTIMATE] Task {id} has no schedule.estimate_hours. It is claimed, \
                 but handoff_update_task refuses to change it until the estimate is set: \
                 handoff_update_task(task: {{id: \"{id}\", schedule: {{estimate_hours: <hours>}}}})."
            ),
        })
    })
}

/// The session to record on a claim, and a warning (`{level, message}`) when it
/// is not the one the caller may expect. A closed session is not recorded,
/// because a claim ends with its session.
fn claiming_session(ctx: &HandlerContext, given: Option<&str>) -> (String, Option<Value>) {
    let unknown = || UNKNOWN_IDENTITY.to_string();
    let warning = |level: &str, message: String| {
        Some(serde_json::json!({ "level": level, "message": message }))
    };
    let sessions_dir = ctx.handoff_dir.join("sessions");
    let entries = match read_session_entries(&sessions_dir) {
        Ok(entries) => entries,
        Err(e) => {
            // Whether a given session is closed cannot be told either.
            return (
                unknown(),
                warning(
                    "warn",
                    format!(
                        "[CLAIM_SESSION_UNKNOWN] The claim names no session, because the \
                         sessions could not be read ({e:#}). It holds until its lease expires."
                    ),
                ),
            );
        }
    };

    let Some(given) = given.filter(|id| !id.is_empty() && *id != UNKNOWN_IDENTITY) else {
        let worktree = ctx.project_dir.to_string_lossy();
        let caller = Caller {
            agent_id: ctx.agent_id.as_deref(),
            worktree: &worktree,
        };
        return match caller_session(&entries, &caller) {
            CallerSession::One(id) => (id, None),
            CallerSession::Ambiguous(ids) => (
                unknown(),
                warning(
                    "info",
                    format!(
                        "[ROADMAP_SESSION_AMBIGUOUS] {} of your sessions are active in this \
                         worktree ({}), so the claim names none of them. Pass session_id to \
                         choose one.",
                        ids.len(),
                        ids.join(", ")
                    ),
                ),
            ),
            CallerSession::None => (unknown(), None),
        };
    };

    // The other session tools take the first part of an id too.
    let open: Vec<&str> = entries
        .iter()
        .filter_map(|e| e.data.id.as_deref())
        .filter(|id| id.starts_with(given))
        .collect();
    if let Some(id) = open.iter().find(|id| **id == given) {
        return (id.to_string(), None);
    }
    if let [only] = open.as_slice() {
        return (only.to_string(), None);
    }
    if !open.is_empty() {
        return (
            unknown(),
            warning(
                "info",
                format!(
                    "[ROADMAP_SESSION_AMBIGUOUS] {} open sessions have an id that starts with \
                     {given} ({}), so the claim names none of them. Pass the whole session_id to \
                     choose one.",
                    open.len(),
                    open.join(", ")
                ),
            ),
        );
    }
    if is_closed_session_prefix(&sessions_dir, given) {
        return (
            unknown(),
            warning(
                "warn",
                format!(
                    "[CLAIM_SESSION_CLOSED] Session {given} is closed, so the claim does not name \
                     it. It holds until its lease expires; open a session with \
                     handoff_save_context(session_status: \"active\") before claiming."
                ),
            ),
        );
    }
    (given.to_string(), None)
}

pub fn handle_release(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let tasks_dir = ctx.handoff_dir.join("tasks");
    // Lazy scan (spec 3.3.5, 7.2): see handle_claim.
    let lease_warnings = reclaim_expired_leases(&ctx.handoff_dir, &tasks_dir);

    let task_id = arguments
        .get("task_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'task_id' is required"))?;
    let reason = arguments.get("reason").and_then(|v| v.as_str());
    let revert_status = arguments
        .get("revert_status")
        .and_then(|v| v.as_str())
        .unwrap_or("todo");

    if !crate::storage::tasks::is_valid_status(revert_status) {
        anyhow::bail!("Invalid status: {revert_status}");
    }

    let agent_id = ctx.agent_id.as_deref().unwrap_or(UNKNOWN_IDENTITY);

    let task_dir = crate::storage::tasks::find_task_dir(&tasks_dir, task_id)?;

    // A release into another status passes the guards of a status update. It
    // changes no requirement links and has no `force`.
    let done_guard = update_task::resolve_done_guard(&ctx.handoff_dir);
    let require_estimate_hours = update_task::resolve_require_estimate_hours(&ctx.handoff_dir);
    let mut checked = None;
    let mut previous_status = None;
    let (data, status_changed) = crate::storage::tasks::release_task_checked(
        &task_dir,
        agent_id,
        revert_status,
        &ctx.handoff_dir,
        |data, status| {
            let passed = update_task::check_status_transition(&update_task::StatusTransition {
                handoff_dir: &ctx.handoff_dir,
                task_dir: &task_dir,
                data,
                from: status,
                to: revert_status,
                change: None,
                require_estimate_hours,
                done_guard: &done_guard,
                force: false,
            })
            .map_err(|e| {
                // One message with the whole cause: the tool response shows
                // only the outermost error text.
                anyhow::anyhow!(
                    "{e:#}\nThe task was not released. Release has no force option: to \
                         override a guard, release without that revert_status and set the \
                         status with handoff_update_task."
                )
            })?;
            checked = Some(passed);
            previous_status = Some(status.to_string());
            Ok(())
        },
    )?;

    let mut msg = format!("Task {task_id} released successfully.");
    if let Some(r) = reason {
        msg.push_str(&format!(" Reason: {r}"));
    }
    // Both are set exactly when the status changed.
    if let (Some(checked), Some(from), true) = (checked, previous_status, status_changed) {
        // Best-effort, as in update_task: the release is already committed.
        let _ = crate::storage::events::append_status_changed(
            &ctx.handoff_dir,
            task_id,
            &from,
            revert_status,
            Some(agent_id),
            caller_session_id(ctx).as_deref(),
        );
        let entering_guarded = matches!(revert_status, "review" | "done");
        let propagated = update_task::propagate_and_check_done_guard(
            &ctx.handoff_dir,
            task_id,
            &data.task_links,
            &[],
            checked.preloaded_doc_set,
            done_guard == "warn" && entering_guarded,
            &mut msg,
        );
        let propagated = update_task::propagated_or_warn(propagated, &mut msg);
        if let Some(warning) = checked.orphan_warning {
            msg.push_str(&format!("\n{warning}"));
        }
        let followups = update_task::StatusFollowups {
            schedule_stale: true,
            entered_done: revert_status == "done",
            started: false,
            scan: propagated.scan.as_ref(),
            review_transition: update_task::ReviewTransition::of(&from, revert_status, &data),
            docs: propagated.docs.as_ref(),
        };
        followups.append(
            &ctx.project_dir,
            &ctx.handoff_dir,
            &tasks_dir,
            task_id,
            &mut msg,
        );
    }
    for warning in lease_warnings {
        msg.push_str(&format!("\nWarning: {warning}"));
    }
    Ok(msg)
}

/// `handoff_reclaim_task` handler (multi-WT spec FR-2.3): forcibly clears a
/// task's lease regardless of which agent holds it or whether it has
/// expired. Unlike [`handle_release`], this performs no ownership check —
/// it is a management operation for recovering a task whose owning agent
/// crashed, disconnected, or is otherwise stuck, without waiting out the
/// lease TTL.
pub fn handle_reclaim(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let tasks_dir = ctx.handoff_dir.join("tasks");

    let task_id = arguments
        .get("task_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'task_id' is required"))?;
    let reason = arguments.get("reason").and_then(|v| v.as_str());

    let reclaimer_agent_id = ctx.agent_id.as_deref().unwrap_or(UNKNOWN_IDENTITY);

    let task_dir = crate::storage::tasks::find_task_dir(&tasks_dir, task_id)?;

    let lock_file = crate::storage::tasks::open_lock_file(&task_dir)?;
    fs2::FileExt::lock_exclusive(&lock_file)
        .with_context(|| format!("Failed to acquire flock on {}", task_dir.display()))?;

    // The previous owner, the previous status, and the task as written.
    let result = (|| -> Result<(String, String, TaskData)> {
        let (mut data, status) = crate::storage::tasks::read_task(&task_dir)?
            .ok_or_else(|| anyhow::anyhow!("Task not found in {}", task_dir.display()))?;

        let previous_owner = match &data.lock {
            Some(lock) => lock.agent_id.clone(),
            None => anyhow::bail!("Task {task_id} is not locked (no active claim to reclaim)."),
        };

        data.lock = None;
        data.updated_at = Some(Utc::now().to_rfc3339());

        if status != "todo" {
            crate::storage::tasks::clear_completion_on_reopen(&mut data, "todo");
            crate::storage::tasks::change_status(&task_dir, "todo")?;
        }
        crate::storage::tasks::write_task(&task_dir, "todo", &data)?;

        Ok((previous_owner, status, data))
    })();

    let _ = fs2::FileExt::unlock(&lock_file);

    let (previous_owner, from, data) = result?;

    // Mirror of the update in claim_task/release_task_checked (storage::tasks): a
    // forced reclaim also ends the previous owner's claim, so their
    // AgentRecord.claimed_tasks must drop it too — otherwise agent_capacity
    // (handoff_auto_schedule) would keep counting a task the agent no longer
    // holds after being reclaimed out from under it. Best-effort, same as
    // the event log below: the task's own lock (already cleared above) is
    // the source of truth for ownership, not this bookkeeping.
    let _ = crate::storage::agents::remove_claimed_task(&ctx.handoff_dir, &previous_owner, task_id);

    let detail = match reason {
        Some(r) => format!("reason: {r}"),
        None => "reason: (none given)".to_string(),
    };
    let _ = crate::storage::events::append_event(
        &ctx.handoff_dir,
        crate::storage::events::EventRecord {
            ts: Utc::now().to_rfc3339(),
            event: "task.reclaimed".to_string(),
            task_id: Some(task_id.to_string()),
            agent_id: Some(reclaimer_agent_id.to_string()),
            session_id: None,
            detail: Some(detail),
        },
    );

    let mut msg =
        format!("Task {task_id} reclaimed successfully (previous owner: {previous_owner}).");
    if let Some(r) = reason {
        msg.push_str(&format!(" Reason: {r}"));
    }
    if from != "todo" {
        let _ = crate::storage::events::append_status_changed(
            &ctx.handoff_dir,
            task_id,
            &from,
            "todo",
            Some(reclaimer_agent_id),
            caller_session_id(ctx).as_deref(),
        );
        for warning in propagate_dev_stage(&ctx.handoff_dir, &data.task_links) {
            msg.push_str(&format!("\n{warning}"));
        }
        back_to_todo(&from, &data).append(
            &ctx.project_dir,
            &ctx.handoff_dir,
            &tasks_dir,
            task_id,
            &mut msg,
        );
    }
    Ok(msg)
}

/// The follow-ups of a claim that ended without its owner, which puts the task
/// (`data`, as written) back to `todo`.
fn back_to_todo(from: &str, data: &TaskData) -> update_task::StatusFollowups<'static> {
    update_task::StatusFollowups {
        schedule_stale: true,
        entered_done: false,
        started: false,
        scan: None,
        review_transition: update_task::ReviewTransition::of(from, "todo", data),
        docs: None,
    }
}

/// Clears expired leases before a claim or a release reads the lock state, so
/// a stale lock never blocks a fresh claim. Best-effort: the call has its own
/// task to work on. Returns what went wrong afterwards.
fn reclaim_expired_leases(
    handoff_dir: &std::path::Path,
    tasks_dir: &std::path::Path,
) -> Vec<String> {
    let mut expired = Vec::new();
    let _ = crate::storage::tasks::scan_expired_leases(tasks_dir, &mut expired);
    follow_up_expired_leases(handoff_dir, &expired, reader_deadline())
}

/// How long a call that merely came across expired leases waits, in all, for
/// the documents lock.
const READER_LOCK_WAIT: Duration = Duration::from_secs(5);

/// [`READER_LOCK_WAIT`] from now, for the [`follow_up_expired_leases`] calls
/// of one request.
pub(crate) fn reader_deadline() -> Instant {
    Instant::now() + READER_LOCK_WAIT
}

/// What a status change is followed by, for the tasks an expired lease put
/// back to `todo`: the `task.status_changed` event, the linked requirements'
/// `dev_stage` and the review board. To be called by every reader that
/// reclaims leases, before it gives up on an error of its own: the leases are
/// gone, so no later call would do it. The answer is one warning per problem;
/// each is also written to standard error, because the reader may fail.
pub(crate) fn follow_up_expired_leases(
    handoff_dir: &std::path::Path,
    expired: &[ExpiredLease],
    deadline: Instant,
) -> Vec<String> {
    let changed: Vec<&ExpiredLease> = expired.iter().filter(|e| e.from != e.to).collect();
    if changed.is_empty() {
        return Vec::new();
    }
    let mut problems = String::new();
    let mut links = Vec::new();
    for lease in changed {
        let _ = crate::storage::events::append_status_changed(
            handoff_dir,
            &lease.task_id,
            &lease.from,
            "todo",
            None,
            // An expiry is nobody's change.
            None,
        );
        links.extend(lease.data.task_links.iter().cloned());
        let followups = update_task::StatusFollowups {
            schedule_stale: false,
            ..back_to_todo(&lease.from, &lease.data)
        };
        followups.append(
            // Back to `todo`: no item is filed, so no image is looked up.
            handoff_dir.parent().unwrap_or(handoff_dir),
            handoff_dir,
            &handoff_dir.join("tasks"),
            &lease.task_id,
            &mut problems,
        );
    }
    if links.iter().any(|l| l.link_type == "requirement") {
        // Taken here for its shorter wait; the propagation finds it held.
        let wait = deadline.saturating_duration_since(Instant::now());
        match crate::storage::docs::lock_documents_within(handoff_dir, wait) {
            Ok(_lock) => {
                for warning in propagate_dev_stage(handoff_dir, &links) {
                    problems.push_str(&format!("\n{warning}"));
                }
            }
            Err(e) => {
                problems.push_str(&format!(
                    "\n{}",
                    super::docs::propagation_failed_warning(&e)
                ));
            }
        }
    }
    let problems: Vec<String> = problems
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| format!("after a lease expired: {line}"))
        .collect();
    for problem in &problems {
        let _ = writeln!(std::io::stderr(), "handoff: {problem}");
    }
    problems
}

/// FR-V0512-002: recomputes the linked requirements' dev_stage after a status
/// change that has already committed, so a failure is returned as a warning
/// line rather than failing the call.
fn propagate_dev_stage(handoff_dir: &std::path::Path, task_links: &[TaskLink]) -> Vec<String> {
    super::docs::propagate_dev_stage_for_task(handoff_dir, task_links)
        .map(|p| p.warnings)
        .unwrap_or_else(|e| vec![super::docs::propagation_failed_warning(&e)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn ctx(handoff_dir: PathBuf, agent_id: Option<&str>) -> HandlerContext {
        HandlerContext {
            agent_id: agent_id.map(String::from),
            project_dir: handoff_dir.parent().unwrap().to_path_buf(),
            handoff_dir,
        }
    }

    fn write_todo_task(tasks_dir: &std::path::Path, id: &str, dir_name: &str) {
        let task_dir = tasks_dir.join(dir_name);
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = crate::storage::tasks::TaskData {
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
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: Default::default(),
        };
        crate::storage::tasks::write_task(&task_dir, "todo", &data).unwrap();
    }

    #[test]
    fn handle_claim_requires_task_id() {
        let tmp = tempfile::tempdir().unwrap();
        let c = ctx(tmp.path().join(".handoff"), Some("agent-1"));
        let err = handle_claim(&c, &serde_json::json!({})).unwrap_err();
        assert!(err.to_string().contains("task_id"));
    }

    #[test]
    fn handle_claim_and_release_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        write_todo_task(&tasks_dir, "t1", "t1-test");

        let c = ctx(handoff_dir.clone(), Some("agent-1"));
        let result = handle_claim(
            &c,
            &serde_json::json!({"task_id": "t1", "session_id": "s-1"}),
        )
        .unwrap();
        assert!(result.contains("\"agent_id\": \"agent-1\""));

        let release_result = handle_release(&c, &serde_json::json!({"task_id": "t1"})).unwrap();
        assert!(release_result.contains("released successfully"));

        let (data, status) = crate::storage::tasks::read_task(&tasks_dir.join("t1-test"))
            .unwrap()
            .unwrap();
        assert!(data.lock.is_none());
        assert_eq!(status, "todo");
    }

    #[test]
    fn handle_claim_rejects_a_lease_that_cannot_be_recorded() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        write_todo_task(&tasks_dir, "t1", "t1-test");
        let c = ctx(handoff_dir, Some("agent-1"));

        // Too large for a signed count, for a time span, and for RFC 3339.
        for ttl in [u64::MAX, 9_000_000_000_000_000_000, 1_000_000_000_000] {
            let err = handle_claim(&c, &serde_json::json!({"task_id": "t1", "lease_ttl": ttl}))
                .unwrap_err();
            assert!(err.to_string().contains("out of range"), "{ttl}: {err}");
        }
        let (data, status) = crate::storage::tasks::read_task(&tasks_dir.join("t1-test"))
            .unwrap()
            .unwrap();
        assert!(data.lock.is_none());
        assert_eq!(status, "todo");
    }

    #[test]
    fn handle_release_invalid_revert_status_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        write_todo_task(&tasks_dir, "t1", "t1-test");

        let c = ctx(handoff_dir, Some("agent-1"));
        handle_claim(&c, &serde_json::json!({"task_id": "t1"})).unwrap();

        let err = handle_release(
            &c,
            &serde_json::json!({"task_id": "t1", "revert_status": "not_a_status"}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("Invalid status"));
    }

    #[test]
    fn handle_reclaim_requires_task_id() {
        let tmp = tempfile::tempdir().unwrap();
        let c = ctx(tmp.path().join(".handoff"), Some("admin"));
        let err = handle_reclaim(&c, &serde_json::json!({})).unwrap_err();
        assert!(err.to_string().contains("task_id"));
    }

    #[test]
    fn handle_reclaim_forcibly_releases_lock_ignoring_ownership() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        write_todo_task(&tasks_dir, "t1", "t1-test");

        // agent-1 claims it (non-expired lease).
        let owner_ctx = ctx(handoff_dir.clone(), Some("agent-1"));
        handle_claim(
            &owner_ctx,
            &serde_json::json!({"task_id": "t1", "session_id": "s-1"}),
        )
        .unwrap();

        // A different agent (the "reclaimer") forcibly reclaims it — this
        // must succeed even though the lease has not expired and the
        // reclaimer is not the owner (unlike handle_release, which would
        // reject this).
        let reclaimer_ctx = ctx(handoff_dir.clone(), Some("reclaimer-agent"));
        let result = handle_reclaim(
            &reclaimer_ctx,
            &serde_json::json!({"task_id": "t1", "reason": "owner crashed"}),
        )
        .unwrap();
        assert!(result.contains("reclaimed successfully"));
        assert!(result.contains("agent-1"));

        let (data, status) = crate::storage::tasks::read_task(&tasks_dir.join("t1-test"))
            .unwrap()
            .unwrap();
        assert!(data.lock.is_none());
        assert_eq!(status, "todo");

        // events.jsonl records the reclaim with the reclaiming agent's id
        // and the reason.
        let events_content = std::fs::read_to_string(handoff_dir.join("events.jsonl")).unwrap();
        let reclaim_line = events_content
            .lines()
            .find(|l| l.contains("task.reclaimed"))
            .expect("task.reclaimed event should be recorded");
        assert!(reclaim_line.contains("reclaimer-agent"));
        assert!(reclaim_line.contains("owner crashed"));
    }

    #[test]
    fn handle_claim_registers_task_on_agent_record_claimed_tasks() {
        // Regression test for the round-1 rework finding: agent_capacity in
        // handoff_auto_schedule always reported 0 because AgentRecord.claimed_tasks
        // was never mutated by handle_claim. Reproduces the reported scenario
        // end-to-end through the real claim path (not a synthetic AgentRecord).
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        write_todo_task(&tasks_dir, "t1", "t1-test");

        // Register the agent first, the way handoff_load_context does.
        crate::storage::agents::write_agent(
            &handoff_dir,
            &crate::storage::agents::AgentRecord {
                agent_id: "agent-1".to_string(),
                session_id: Some("s-1".to_string()),
                worktree: tmp.path().to_path_buf(),
                branch: None,
                pid: None,
                registered_at: Utc::now(),
                last_heartbeat: Utc::now(),
                status: crate::storage::agents::AgentStatus::Active,
                claimed_tasks: Vec::new(),
                metadata: Default::default(),
            },
        )
        .unwrap();

        let c = ctx(handoff_dir.clone(), Some("agent-1"));
        handle_claim(
            &c,
            &serde_json::json!({"task_id": "t1", "session_id": "s-1"}),
        )
        .unwrap();

        let record = crate::storage::agents::read_agent(&handoff_dir, "agent-1")
            .unwrap()
            .unwrap();
        assert_eq!(record.claimed_tasks, vec!["t1".to_string()]);

        handle_release(&c, &serde_json::json!({"task_id": "t1"})).unwrap();

        let record = crate::storage::agents::read_agent(&handoff_dir, "agent-1")
            .unwrap()
            .unwrap();
        assert!(record.claimed_tasks.is_empty());
    }

    #[test]
    fn handle_reclaim_removes_task_from_previous_owners_claimed_tasks() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        write_todo_task(&tasks_dir, "t1", "t1-test");

        crate::storage::agents::write_agent(
            &handoff_dir,
            &crate::storage::agents::AgentRecord {
                agent_id: "agent-1".to_string(),
                session_id: Some("s-1".to_string()),
                worktree: tmp.path().to_path_buf(),
                branch: None,
                pid: None,
                registered_at: Utc::now(),
                last_heartbeat: Utc::now(),
                status: crate::storage::agents::AgentStatus::Active,
                claimed_tasks: Vec::new(),
                metadata: Default::default(),
            },
        )
        .unwrap();

        let owner_ctx = ctx(handoff_dir.clone(), Some("agent-1"));
        handle_claim(
            &owner_ctx,
            &serde_json::json!({"task_id": "t1", "session_id": "s-1"}),
        )
        .unwrap();
        assert_eq!(
            crate::storage::agents::read_agent(&handoff_dir, "agent-1")
                .unwrap()
                .unwrap()
                .claimed_tasks,
            vec!["t1".to_string()]
        );

        let reclaimer_ctx = ctx(handoff_dir.clone(), Some("reclaimer-agent"));
        handle_reclaim(
            &reclaimer_ctx,
            &serde_json::json!({"task_id": "t1", "reason": "owner crashed"}),
        )
        .unwrap();

        let record = crate::storage::agents::read_agent(&handoff_dir, "agent-1")
            .unwrap()
            .unwrap();
        assert!(record.claimed_tasks.is_empty());
    }

    #[test]
    fn handle_reclaim_errors_when_task_is_not_locked() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        write_todo_task(&tasks_dir, "t1", "t1-test");

        let c = ctx(handoff_dir, Some("admin"));
        let err = handle_reclaim(&c, &serde_json::json!({"task_id": "t1"})).unwrap_err();
        assert!(err.to_string().contains("not locked"));
    }

    fn claim_warnings(c: &HandlerContext, id: &str) -> Vec<String> {
        let out: Value =
            serde_json::from_str(&handle_claim(c, &serde_json::json!({ "task_id": id })).unwrap())
                .unwrap();
        assert_eq!(out["lock"]["agent_id"], "agent-1", "claimed: {out}");
        out["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| w["message"].as_str().map(str::to_string))
            .collect()
    }

    /// A leaf task without an estimate is claimed, but every later change of
    /// it is refused, so the claim says so.
    #[test]
    fn claiming_a_leaf_task_without_an_estimate_warns() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        write_todo_task(&tasks_dir, "t1", "t1-test");
        // A parent needs no estimate.
        write_todo_task(&tasks_dir, "t2", "t2-test");
        write_todo_task(&tasks_dir.join("t2-test"), "t2.1", "t2.1-test");
        let c = ctx(handoff_dir, Some("agent-1"));

        let warnings = claim_warnings(&c, "t1");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("[CLAIM_NO_ESTIMATE] Task t1 "),
            "{warnings:?}"
        );
        assert!(warnings[0].contains("estimate_hours"), "{warnings:?}");
        assert!(claim_warnings(&c, "t2").is_empty());
    }

    #[test]
    fn claiming_warns_about_no_estimate_only_when_one_is_required() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        write_todo_task(&tasks_dir, "t1", "t1-test");
        std::fs::write(
            handoff_dir.join("config.toml"),
            "[project]\nname = \"t\"\n[settings]\nrequire_estimate_hours = false\n",
        )
        .unwrap();
        let c = ctx(handoff_dir, Some("agent-1"));
        assert!(claim_warnings(&c, "t1").is_empty());
    }

    #[test]
    fn claiming_a_task_with_an_estimate_warns_about_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        let tasks_dir = handoff_dir.join("tasks");
        write_todo_task(&tasks_dir, "t1", "t1-test");
        let task_dir = tasks_dir.join("t1-test");
        let (mut data, status) = crate::storage::tasks::read_task(&task_dir)
            .unwrap()
            .unwrap();
        data.schedule = Some(crate::storage::tasks::Schedule {
            estimate_hours: Some(1.0),
            ..Default::default()
        });
        crate::storage::tasks::write_task(&task_dir, &status, &data).unwrap();
        let c = ctx(handoff_dir, Some("agent-1"));
        assert!(claim_warnings(&c, "t1").is_empty());
    }
}
