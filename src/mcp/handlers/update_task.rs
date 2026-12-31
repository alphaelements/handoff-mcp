use std::collections::HashMap;

use anyhow::{Context, Result};
use chrono::Utc;
use serde_json::Value;

use super::auto_place::{self, check_origin_argument, reject_origin_on_update, stamp_origin};
use super::milestones::{
    frozen_assignment_warning, requested_task_milestone, unknown_milestone_warnings,
};
use super::requested_links::{changes_links, requested_links};
use super::roadmap_health::DetachWatch;
use super::session_roadmap::{caller_session_id, stamp_created_by};
use super::HandlerContext;
use crate::mcp::handlers::docs::{
    apply_requirement_diff_and_propagate, plan_link_change_from, LinkDiff, LinkPlan, TaskScan,
};
use crate::storage::config::read_config;
use crate::storage::docs::DocSet;
use crate::storage::review_autosync::is_awaiting_merge;
use crate::storage::tasks::*;

/// wiki/260-vmodel-m2-design.md §3.4 (M2-13): `[trace] done_guard`
/// (`"warn"` default | `"block"` | `"off"`). Any other configured value
/// (a typo, or a future mode) falls back to `"warn"` — fail-safe: never
/// silently escalates to a stricter guard than the project actually
/// configured, and never silently disables the advisory by treating an
/// unrecognized string as `"off"` either. Shared with
/// `handoff_bulk_update_tasks` so both entry points read the same mode.
pub(super) fn resolve_done_guard(handoff_dir: &std::path::Path) -> String {
    read_config(&handoff_dir.join("config.toml"))
        .map(|c| super::done_guard::effective_mode(&c.trace.done_guard).to_string())
        .unwrap_or_else(|_| "warn".to_string())
}

/// `[settings] require_estimate_hours` of the project, on when the config
/// cannot be read.
pub(super) fn resolve_require_estimate_hours(handoff_dir: &std::path::Path) -> bool {
    read_config(&handoff_dir.join("config.toml"))
        .map(|c| c.settings.require_estimate_hours)
        .unwrap_or(true)
}

/// What one call has read of the project, shared by the tasks it creates and
/// by what follows their creation, so that the documents and the tasks are read
/// once however many there are (SPEC-RMAP-018).
#[derive(Default)]
pub(super) struct CallReads {
    pub(super) scan: Option<TaskScan>,
    pub(super) docs: Option<DocSet>,
}

pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;
    let tasks_dir = handoff.join("tasks");

    let require_estimate_hours = resolve_require_estimate_hours(handoff);
    let done_guard = resolve_done_guard(handoff);
    let force = arguments
        .get("force")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let task_val = arguments
        .get("task")
        .ok_or_else(|| anyhow::anyhow!("'task' parameter is required"))?;

    if !task_val.is_object() {
        anyhow::bail!("'task' must be an object (got {task_val})");
    }
    check_list_arguments(task_val)?;
    check_origin_argument(task_val)?;
    for field in ["task", "parent_id", "move_to", "force"] {
        super::arg_check::reject_undeclared("handoff_update_task", field, arguments)?;
    }
    if task_val
        .get("title")
        .and_then(Value::as_str)
        .is_some_and(|title| title.trim().is_empty())
    {
        anyhow::bail!("'task.title' must not be blank; omit it to keep the stored title");
    }

    let task_id = task_val.get("id").and_then(|v| v.as_str());
    let move_to = arguments.get("move_to").and_then(|v| v.as_str());

    if move_to.is_some() {
        check_move_only(&tasks_dir, task_val, arguments)?;
    }

    // A link change (`requirement_ids`, `plan_items`; roles alone change nothing) writes the
    // task and documents, so the document lock is taken before anything is
    // written (a lock timeout then changes nothing) and before the task lock
    // (`storage::docs::lock`). A status-only update takes it after the task is
    // saved, and reports a timeout as a warning.
    let _docs_lock = changes_links(task_val)
        .then(|| crate::storage::docs::lock_documents(handoff))
        .transpose()?;
    let mut reads = CallReads::default();

    if let Some(existing_id) = task_id {
        if let Some(new_parent_id) = move_to {
            return warning_when_detached(handoff, &mut reads, |_| {
                handle_move(&tasks_dir, existing_id, new_parent_id)
            });
        }
        // Only a status change records the session.
        let session_id = task_val.get("status").and_then(|_| caller_session_id(ctx));
        let update = |reads: &mut CallReads| {
            reject_origin_on_update(task_val)?;
            check_parent_of_existing(&tasks_dir, existing_id, arguments)?;
            handle_update(
                &tasks_dir,
                existing_id,
                task_val,
                require_estimate_hours,
                ctx.agent_id.as_deref(),
                session_id.as_deref(),
                &ctx.project_dir,
                handoff,
                &done_guard,
                force,
                &mut reads.docs,
            )
        };
        // An emptied `plan_items` asks for the task to leave the plan.
        let watched = changes_links(task_val)
            && !task_val
                .get("plan_items")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty);
        let update = |reads: &mut CallReads| {
            if watched {
                warning_when_detached(handoff, reads, update)
            } else {
                update(reads)
            }
        };
        if find_task_dir_by_id(&tasks_dir, existing_id)?.is_some() {
            return update(&mut reads);
        }
        super::task_gate::check(
            ctx,
            task_val,
            arguments.get("parent_id").and_then(Value::as_str),
            &mut reads.docs,
        )?;
        let creation = lock_task_creation(&tasks_dir)?;
        // Another process may have created it before the lock was taken.
        if find_task_dir_by_id(&tasks_dir, existing_id)?.is_some() {
            drop(creation);
            return update(&mut reads);
        }
        return handle_upsert_create(
            creation,
            &tasks_dir,
            existing_id,
            task_val,
            arguments,
            require_estimate_hours,
            &ctx.project_dir,
            handoff,
            &done_guard,
            force,
            &mut reads,
            caller_session_id(ctx).as_deref(),
        )
        .map(|msg| with_creation_guidance(handoff, existing_id, task_val, &mut reads.docs, msg))
        .map(|msg| with_roadmap_placement(ctx, existing_id, task_val, &mut reads.docs, msg));
    }

    let title = task_val
        .get("title")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'task.title' is required for new tasks"))?;

    super::task_gate::check(
        ctx,
        task_val,
        arguments.get("parent_id").and_then(Value::as_str),
        &mut reads.docs,
    )?;
    handle_create(
        &tasks_dir,
        title,
        task_val,
        arguments,
        require_estimate_hours,
        &ctx.project_dir,
        handoff,
        &done_guard,
        force,
        &mut reads,
        caller_session_id(ctx).as_deref(),
    )
    .map(|(new_id, msg)| {
        let msg = with_creation_guidance(handoff, &new_id, task_val, &mut reads.docs, msg);
        with_roadmap_placement(ctx, &new_id, task_val, &mut reads.docs, msg)
    })
}

/// Runs a change of an existing task that moves it or changes its links, and
/// adds `ROADMAP_DETACHED` when it takes unfinished tasks off the plan
/// (SPEC-RMAP-006). The check never fails the change.
fn warning_when_detached(
    handoff: &std::path::Path,
    reads: &mut CallReads,
    change: impl FnOnce(&mut CallReads) -> Result<String>,
) -> Result<String> {
    let watch = DetachWatch::start(handoff, &mut reads.docs);
    let mut msg = change(reads)?;
    let warning = watch.and_then(|watch| match watch {
        Some(watch) => watch.warning(handoff),
        None => Ok(None),
    });
    match warning {
        Ok(None) => {}
        Ok(Some(line)) => msg.push_str(&format!("\n{line}")),
        Err(e) => msg.push_str(&format!(
            "\nWarning: could not check which tasks left the roadmap: {e:#}"
        )),
    }
    Ok(msg)
}

/// Rejects a list field of another shape. Each of these replaces the stored
/// list, so reading such a value as an empty list would clear it, and dropping
/// single entries would lose them, both under a success message.
fn check_list_arguments(task_val: &Value) -> Result<()> {
    for key in [
        "labels",
        "links",
        "scope_paths",
        "dependencies",
        "requirement_ids",
        "plan_items",
    ] {
        let Some(value) = task_val.get(key) else {
            continue;
        };
        if !value
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string))
        {
            anyhow::bail!(
                "'task.{key}' must be an array of strings (got {value}); omit it to keep the \
                 stored value, pass [] to clear it"
            );
        }
    }
    let Some(criteria) = task_val.get("done_criteria") else {
        return Ok(());
    };
    let is_criterion = |c: &Value| {
        c.get("item").is_some_and(Value::is_string)
            && c.get("checked")
                .is_none_or(|v| v.is_boolean() || v.is_null())
    };
    if !criteria
        .as_array()
        .is_some_and(|items| items.iter().all(is_criterion))
    {
        anyhow::bail!(
            "'task.done_criteria' must be an array of {{item: string, checked?: boolean}} (got \
             {criteria}); omit it to keep the stored value, pass [] to clear it"
        );
    }
    Ok(())
}

/// `move_to` moves and does nothing else, so whatever else the call asks for
/// would be lost, and without an id there is nothing to move.
fn check_move_only(tasks_dir: &std::path::Path, task_val: &Value, arguments: &Value) -> Result<()> {
    let Some(id) = task_val.get("id").and_then(Value::as_str) else {
        anyhow::bail!("'move_to' needs 'task.id', the task to move");
    };
    let stored_title = match find_task_dir_by_id(tasks_dir, id)? {
        Some(dir) => read_task(&dir)?.map(|(data, _)| data.title),
        None => None,
    };
    // The title it has may be repeated, as a label for the reader.
    let is_stored_title =
        |key: &str, value: &Value| key == "title" && value.as_str() == stored_title.as_deref();
    let mut others: Vec<&str> = task_val
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, value)| *key != "id" && !value.is_null() && !is_stored_title(key, value))
        .map(|(key, _)| key.as_str())
        .collect();
    let parent_id = arguments.get("parent_id").filter(|v| !v.is_null());
    others.extend(parent_id.map(|_| "parent_id"));
    if !others.is_empty() {
        anyhow::bail!(
            "'move_to' cannot be combined with other changes ({}); send them in a second call. \
             Nothing was changed.",
            others.join(", ")
        );
    }
    Ok(())
}

/// `parent_id` places a new task. On an existing one it may only repeat where
/// the task is; anything else asks for a move that would not happen.
fn check_parent_of_existing(
    tasks_dir: &std::path::Path,
    task_id: &str,
    arguments: &Value,
) -> Result<()> {
    let Some(parent_id) = arguments.get("parent_id").and_then(Value::as_str) else {
        return Ok(());
    };
    let task_dir = find_task_dir_by_id(tasks_dir, task_id)?;
    let parent_dir = task_dir.as_deref().and_then(std::path::Path::parent);
    let is_parent = match find_task_dir_by_id(tasks_dir, parent_id)? {
        Some(named) => parent_dir == Some(named.as_path()),
        None => false,
    };
    // A child an older version stored beside its parent still belongs to it.
    if !is_parent && implied_parent_id(task_id) != Some(parent_id) {
        anyhow::bail!(
            "Task {task_id} exists and '{parent_id}' is not its parent. parent_id only places a \
             new task; use move_to to move this one. Nothing was changed."
        );
    }
    Ok(())
}

/// Appends the requirement-link guidance (REQ-TRC-003 / REQ-TRC-004) to the
/// response of a `handoff_update_task` call that created task `task_id`.
/// Applied here, at the tool's own entry point, and not inside
/// [`handle_create`]: that function is shared with `handoff_trace_tasks`,
/// whose generated tasks must not get the hint.
fn with_creation_guidance(
    handoff_dir: &std::path::Path,
    task_id: &str,
    task_val: &Value,
    docs: &mut Option<DocSet>,
    mut msg: String,
) -> String {
    let labels = extract_string_array(task_val, "labels");
    let lines = super::creation_guidance::lines_for_created_task(
        handoff_dir,
        &super::creation_guidance::CreatedTask {
            id: task_id,
            title: task_val.get("title").and_then(|v| v.as_str()).unwrap_or(""),
            status: task_val
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or(DEFAULT_NEW_TASK_STATUS),
            labels: &labels,
            requirement_ids: &extract_string_array(task_val, "requirement_ids"),
        },
        docs,
    );
    for line in lines {
        msg.push('\n');
        msg.push_str(&line);
    }
    msg
}

/// Start of the response line of a task that is on a plan item.
const PLACED_LINE: &str = "roadmap_placement: {\"placed\":true";

/// Puts the task `handoff_update_task` has created on the roadmap and appends
/// what came of it (SPEC-RMAP-005). Like [`with_creation_guidance`], applied at
/// the tool's own entry point: the other creating tools place their tasks in
/// bulk.
fn with_roadmap_placement(
    ctx: &HandlerContext,
    task_id: &str,
    task_val: &Value,
    docs: &mut Option<DocSet>,
    mut msg: String,
) -> String {
    let mut lines = auto_place::lines_for_created_task(ctx, task_id, docs);
    if let Some(at) = lines.iter().position(|l| l.starts_with(PLACED_LINE)) {
        if let Some(thin) = super::task_gate::thin_line(task_val) {
            lines.insert(at, thin);
        }
    }
    for line in lines {
        msg.push('\n');
        msg.push_str(&line);
    }
    msg
}

/// What to tell a caller whose update lands on a task claimed by someone else:
/// that it may be in the way, or that it ended the claim (a status other than
/// `in_progress` does). A caller without an identity only hears of the latter.
pub(super) fn foreign_claim_notice(
    task_id: &str,
    lock: Option<&TaskLock>,
    caller: Option<&str>,
    from: &str,
    to: Option<&str>,
) -> Option<String> {
    let owner = &lock
        .filter(|l| Some(l.agent_id.as_str()) != caller)?
        .agent_id;
    let to = to.unwrap_or(from);
    if to != from && to != "in_progress" {
        return Some(format!(
            "Advisory: Task {task_id} was claimed by agent {owner}. Your update set it to {to}, \
             which ended that claim."
        ));
    }
    caller?;
    Some(format!(
        "Advisory: Task {task_id} is claimed by agent {owner}. Your update was applied but \
         may conflict with the claiming agent's work."
    ))
}

/// Status of a task created without one.
const DEFAULT_NEW_TASK_STATUS: &str = "todo";

/// The requirement links a task about to be created is going to get
/// (`task.requirement_ids` and `task.requirement_roles`, t330.1), decided
/// before anything is written so that the guards judge what is written.
#[derive(Default)]
struct NewTaskLinks {
    plan: LinkPlan,
    roles: HashMap<String, String>,
    /// Warnings about the ids and roles asked for, for the response.
    role_warnings: String,
}

/// Call it under the document lock, and keep the lock until the links are
/// written.
fn plan_new_task_links(
    handoff_dir: &std::path::Path,
    task_val: &Value,
    reads: &mut CallReads,
) -> Result<NewTaskLinks> {
    let Some(requested) = requested_links(handoff_dir, task_val, &[], &mut reads.docs)? else {
        return Ok(NewTaskLinks::default());
    };
    let stable_ids = requested.ids();
    let mut role_warnings = requested.notes;
    let roles = extract_requirement_roles(task_val, &mut role_warnings);
    let docs = reads.docs.take();
    let scan = &mut reads.scan;
    let plan = plan_link_change_from(handoff_dir, docs, &[], &stable_ids, &[], &roles, scan)?;
    Ok(NewTaskLinks {
        plan,
        roles,
        role_warnings,
    })
}

/// Links a brand-new task, once written to disk, as planned, for both creation
/// paths (`handle_create` and `handle_upsert_create`). The link write also
/// recomputes each linked requirement's dev_stage from the task's initial
/// status; a new task has no other requirement link, so creation needs no
/// further propagation. Non-fatal: warnings (e.g. unresolved stable_ids) are
/// appended to the confirmation message rather than failing the create.
fn append_requirement_link_warnings(
    handoff_dir: &std::path::Path,
    task_id: &str,
    links: NewTaskLinks,
    reads: &mut CallReads,
    msg: &mut String,
) -> Result<()> {
    let NewTaskLinks {
        plan,
        roles,
        role_warnings,
    } = links;
    msg.push_str(&role_warnings);
    let ids: Vec<String> = plan.added.iter().filter_map(|l| l.label.clone()).collect();
    let diff = LinkDiff {
        plan,
        roles: &roles,
        role_changes: &[],
        also_recompute: &[],
    };
    let applied =
        apply_requirement_diff_and_propagate(handoff_dir, task_id, None, diff, &mut reads.scan);
    let warnings = match applied {
        Ok(applied) => {
            reads.docs = applied.doc_set;
            applied.warnings
        }
        Err(e) if ids.is_empty() => return Err(e),
        // The task is written: the documents must not keep a link its file
        // does not have.
        Err(e) => {
            reads.scan = None;
            reads.docs = None;
            auto_place::settle_failed_link(handoff_dir, task_id, &ids, e)
                .unwrap_or_else(|e| vec![format!("Warning: {e:#}")])
        }
    };
    for warning in &warnings {
        msg.push_str(&format!("\n{warning}"));
    }
    Ok(())
}

/// `task.requirement_roles`: `{stable_id: "implements" | "executes"}`
/// (t360.7, wiki/220 §2.5). A value that is neither is dropped with a
/// warning appended to `msg` rather than failing the whole update — mirrors
/// this module's existing non-fatal treatment of unresolved `requirement_ids`.
fn extract_requirement_roles(val: &Value, msg: &mut String) -> HashMap<String, String> {
    let mut roles = HashMap::new();
    let Some(obj) = val.get("requirement_roles").and_then(|v| v.as_object()) else {
        return roles;
    };
    for (stable_id, role_val) in obj {
        match role_val.as_str() {
            Some(role @ ("implements" | "executes")) => {
                roles.insert(stable_id.clone(), role.to_string());
            }
            other => {
                msg.push_str(&format!(
                    "\nInvalid role {other:?} for requirement_roles[{stable_id:?}] (must be \
                     \"implements\" or \"executes\"); ignored"
                ));
            }
        }
    }
    roles
}

/// Pure result of diffing a `handoff_update_task(task.requirement_ids,
/// requirement_roles={...})` request against a task's currently-linked
/// requirement stable_ids — no I/O. What of it can be written is decided by
/// [`plan_requirement_change`].
struct RequirementDiff {
    to_add: Vec<String>,
    to_remove: Vec<String>,
    roles: HashMap<String, String>,
    role_changes: Vec<(String, String)>,
    /// t360.42 S7 (M1 adversarial review, wiki/220 §2.5 compat clause):
    /// stable_ids whose membership is unchanged by this call (present in
    /// both old and new `requirement_ids`) but whose *stored* role is
    /// literally `None` (a pre-M1 link, or one written by `link_task` before
    /// its own S7 fix) and aren't already covered by `role_changes` (an
    /// explicit override that actually differs from the None-defaults-to-
    /// "implements" assumption already handles those). These get their role
    /// backfilled from an explicit override if this call happens to supply
    /// one, else inferred from the SubItem's current category.
    unchanged_role_none: Vec<String>,
}

/// Computes [`RequirementDiff`] for an existing task that is to link to
/// `requested` ([`requested_links`]). `task.requirement_roles` is only
/// consulted (and only warned about, via `msg`, on an invalid value) in a call
/// that sets links.
fn compute_requirement_diff(
    task_val: &Value,
    requested: Vec<String>,
    existing_task_links: &[TaskLink],
    msg: &mut String,
) -> RequirementDiff {
    let new_ids: std::collections::HashSet<String> = requested.into_iter().collect();

    let old_ids: std::collections::HashSet<String> = existing_task_links
        .iter()
        .filter(|l| l.link_type == "requirement")
        .filter_map(|l| l.label.clone())
        .collect();

    let to_add: Vec<String> = new_ids.difference(&old_ids).cloned().collect();
    let to_remove: Vec<String> = old_ids.difference(&new_ids).cloned().collect();

    let roles = extract_requirement_roles(task_val, msg);

    let role_changes: Vec<(String, String)> = new_ids
        .intersection(&old_ids)
        .filter_map(|stable_id| {
            let requested = roles.get(stable_id)?;
            let current = existing_task_links
                .iter()
                .find(|l| {
                    l.link_type == "requirement" && l.label.as_deref() == Some(stable_id.as_str())
                })
                .and_then(|l| l.role.as_deref())
                .unwrap_or("implements");
            if current != requested.as_str() {
                Some((stable_id.clone(), requested.clone()))
            } else {
                None
            }
        })
        .collect();

    let unchanged_role_none: Vec<String> = new_ids
        .intersection(&old_ids)
        .filter(|stable_id| {
            let already_covered = role_changes.iter().any(|(id, _)| id == *stable_id);
            if already_covered {
                return false;
            }
            existing_task_links
                .iter()
                .find(|l| {
                    l.link_type == "requirement" && l.label.as_deref() == Some(stable_id.as_str())
                })
                .is_some_and(|l| l.role.is_none())
        })
        .cloned()
        .collect();

    RequirementDiff {
        to_add,
        to_remove,
        roles,
        role_changes,
        unchanged_role_none,
    }
}

/// What one update of an existing task does to its requirement links: what the
/// call asks for, and what of it is written. Computed once per call and read by
/// the done guard, the orphan guard and the write.
pub(super) struct RequirementChange {
    diff: RequirementDiff,
    plan: LinkPlan,
    /// Warnings about the ids and roles asked for, for the response.
    role_warnings: String,
}

impl RequirementChange {
    /// The task's links once the change is written.
    fn links_after(&self, existing: &[TaskLink]) -> Vec<TaskLink> {
        let retained: Vec<TaskLink> = existing
            .iter()
            .filter(|l| {
                !(l.link_type == "requirement"
                    && l.label
                        .as_ref()
                        .is_some_and(|id| self.plan.to_remove.contains(id)))
            })
            .cloned()
            .collect();
        let mut links = apply_role_changes_in_memory(&retained, &self.diff.role_changes);
        links.extend(self.plan.added.iter().cloned());
        links
    }
}

/// `None` when `task_val` sets no links. Call it under the
/// document lock, and keep the lock until the change is written.
fn plan_requirement_change(
    handoff_dir: &std::path::Path,
    task_val: &Value,
    existing_task_links: &[TaskLink],
    docs: &mut Option<DocSet>,
) -> Result<Option<RequirementChange>> {
    let Some(mut requested) = requested_links(handoff_dir, task_val, existing_task_links, docs)?
    else {
        return Ok(None);
    };
    let decide = |ids: Vec<String>, role_warnings: &mut String, loaded| -> Result<_> {
        let diff = compute_requirement_diff(task_val, ids, existing_task_links, role_warnings);
        let plan = plan_link_change_from(
            handoff_dir,
            loaded,
            existing_task_links,
            &diff.to_add,
            &diff.to_remove,
            &diff.roles,
            &mut None,
        )?;
        Ok((diff, plan))
    };
    let mut role_warnings = String::new();
    let (mut diff, mut plan) = decide(requested.ids(), &mut role_warnings, docs.take())?;
    // Only now is it known which ids get a link.
    let added: Vec<&str> = plan
        .added
        .iter()
        .filter_map(|link| link.label.as_deref())
        .collect();
    if requested.keep_what_is_not_replaced(&added) {
        role_warnings.clear();
        let loaded = plan.doc_set.take();
        (diff, plan) = decide(requested.ids(), &mut role_warnings, loaded)?;
    }
    role_warnings.insert_str(0, &requested.notes);
    Ok(Some(RequirementChange {
        diff,
        plan,
        role_warnings,
    }))
}

/// Writes the [`RequirementChange`] of an existing task.
///
/// The added and removed links go through one
/// `apply_requirement_diff_and_propagate` call (P-M3, wiki/240 §4): swapping
/// one requirement for another must not pay for two `DocSet` loads, two
/// summary writes and two task read-modify-writes.
///
/// `task.requirement_roles` supplies an explicit role per stable_id (t360.7,
/// wiki/220 §2.5). A link whose membership is unchanged but whose requested
/// role differs goes through the same call as a role change: the role lives
/// only on the task's own `task_links`, but the requirement's `dev_stage` is
/// recomputed from it (FR-V0512-001).
///
/// t370.10: used only when this same `handoff_update_task` call does **not**
/// also change `status` — see [`apply_requirement_updates_and_propagate`] for
/// the combined path used when it does.
fn apply_requirement_ids_diff(
    handoff_dir: &std::path::Path,
    task_id: &str,
    flock: Option<&TaskFlock>,
    change: RequirementChange,
    msg: &mut String,
) -> Result<Option<DocSet>> {
    let RequirementChange {
        diff,
        plan,
        role_warnings,
    } = change;
    msg.push_str(&role_warnings);

    if !diff.unchanged_role_none.is_empty() {
        crate::mcp::handlers::docs::backfill_missing_requirement_link_roles(
            handoff_dir,
            task_id,
            flock,
            &diff.unchanged_role_none,
            &diff.roles,
        )?;
    }

    let link_diff = LinkDiff {
        plan,
        roles: &diff.roles,
        role_changes: &diff.role_changes,
        also_recompute: &[],
    };
    let applied =
        apply_requirement_diff_and_propagate(handoff_dir, task_id, flock, link_diff, &mut None)?;
    for warning in &applied.warnings {
        msg.push_str(&format!("\n{warning}"));
    }

    Ok(applied.doc_set)
}

/// The stable_ids named by `role_changes`: their `dev_stage` has to be
/// recomputed even though their link membership is unchanged.
fn role_changed_ids(role_changes: &[(String, String)]) -> Vec<String> {
    role_changes.iter().map(|(id, _)| id.clone()).collect()
}

/// Clones `links`, overriding the `role` of any `"requirement"`-type entry
/// whose `label` matches an entry in `role_changes` — used to build the
/// "effective" (post-role-change) view of a task's requirement links
/// in-memory, without re-reading the task file (`apply_requirement_role_changes`
/// has already committed the same change to disk by the time this is
/// called).
fn apply_role_changes_in_memory(
    links: &[TaskLink],
    role_changes: &[(String, String)],
) -> Vec<TaskLink> {
    links
        .iter()
        .map(|link| {
            let mut link = link.clone();
            if link.link_type == "requirement" {
                if let Some(label) = link.label.as_deref() {
                    if let Some((_, new_role)) = role_changes.iter().find(|(s, _)| s == label) {
                        link.role = Some(new_role.clone());
                    }
                }
            }
            link
        })
        .collect()
}

/// This is the only place `requirement_ids`/`requirement_roles` diffing and
/// dev_stage propagation happen for an existing-task update. Its
/// `requirement_ids`-diffing side (`apply_requirement_ids_diff` /
/// `apply_requirement_diff_and_propagate`) *does* mutate the task's own
/// `task_links`, under the `flock` that `handle_update` passes down — and
/// it must run *inside* that flock whenever `task_val` carries
/// `requirement_ids` (round-3 rework, review round 2 MAJOR): otherwise two
/// concurrent `handoff_update_task(task.requirement_ids)` calls on the same
/// task can each diff against the same stale pre-lock snapshot and silently
/// lose one side's add/remove (see
/// `concurrent_requirement_ids_updates_do_not_lose_writes`). A `status`-only
/// call (no `requirement_ids`) still runs its `propagate_dev_stage_for_task`
/// pass *after* the flock is released (P-M7, wiki/240 §3 C8) — that path
/// never touches this task's own file, so holding the flock across it gains
/// nothing but makes every other writer contending for this task wait
/// longer. See `handle_update`'s own call sites for exactly which branch
/// holds the flock.
///
/// t370.10 (wiki/240 §6 PR-8 revision "1 request, 1 file, at most once"):
/// when this same call changes **both** `status` and `requirement_ids`, the
/// link-diff mutation and dev_stage propagation run against one shared
/// `DocSet` (`apply_requirement_diff_and_propagate`) instead of the
/// two independent `DocSet` load/flush/summary-write passes a `status`-only
/// propagate followed by a separate `requirement_ids`-only diff would have
/// cost — measured `writes=2` in M-S7 before this fix.
#[allow(clippy::too_many_arguments)] // established codebase convention (6 other call sites use this attribute); these parameters are independent request-shaped values, not something a struct would meaningfully group without adding indirection for its own sake.
fn apply_requirement_updates_and_propagate(
    handoff_dir: &std::path::Path,
    task_id: &str,
    flock: Option<&TaskFlock>,
    change: Option<RequirementChange>,
    existing_task_links: &[TaskLink],
    status_changed: bool,
    done_guard: &str,
    transitioning_to_guarded_status: bool,
    preloaded_doc_set: Option<crate::storage::docs::DocSet>,
    msg: &mut String,
) -> Result<Propagated> {
    // Status unchanged this call: delegate wholesale to the (single-DocSet,
    // no-propagate) diff-only path — no combined pass is needed since there
    // is nothing to combine it with. `transitioning_to_guarded_status` is
    // always false here (status didn't change), so the done guard has
    // nothing to check either — `preloaded_doc_set` (which would only ever
    // be `Some` when transitioning, see `handle_update_locked`) is simply
    // dropped unused.
    if !status_changed {
        let mut propagated = Propagated::default();
        if let Some(change) = change {
            propagated.docs = apply_requirement_ids_diff(handoff_dir, task_id, flock, change, msg)?;
        }
        return Ok(propagated);
    }

    let warn_on_blockers = done_guard == "warn" && transitioning_to_guarded_status;
    let Some(RequirementChange {
        diff,
        plan,
        role_warnings,
    }) = change
    else {
        let propagated = propagate_and_check_done_guard(
            handoff_dir,
            task_id,
            existing_task_links,
            &[],
            preloaded_doc_set,
            warn_on_blockers,
            msg,
        );
        return Ok(propagated_or_warn(propagated, msg));
    };
    msg.push_str(&role_warnings);

    if !diff.unchanged_role_none.is_empty() {
        crate::mcp::handlers::docs::backfill_missing_requirement_link_roles(
            handoff_dir,
            task_id,
            flock,
            &diff.unchanged_role_none,
            &diff.roles,
        )?;
    }

    // status_changed: propagate must run regardless of whether there is a link
    // to add or remove.
    if plan.to_add.is_empty() && plan.to_remove.is_empty() {
        for warning in plan.warnings_for(task_id) {
            msg.push_str(&format!("\n{warning}"));
        }
        // No link write follows on this path, and the propagation reads the
        // roles from the task file.
        crate::mcp::handlers::docs::apply_requirement_role_changes(
            handoff_dir,
            task_id,
            flock,
            &diff.role_changes,
        )?;
        let effective_links = apply_role_changes_in_memory(existing_task_links, &diff.role_changes);
        let propagated = propagate_and_check_done_guard(
            handoff_dir,
            task_id,
            &effective_links,
            &role_changed_ids(&diff.role_changes),
            // The documents the change was decided from. The done guard loads
            // none of its own when there is a change.
            plan.doc_set,
            warn_on_blockers,
            msg,
        );
        return Ok(propagated_or_warn(propagated, msg));
    }

    // Both a link diff and a status change in the same call: single combined
    // DocSet pass (t370.10). Besides the added and removed links, the status
    // change affects every `implements` link the task keeps.
    let retained: Vec<TaskLink> =
        apply_role_changes_in_memory(existing_task_links, &diff.role_changes)
            .into_iter()
            .filter(|l| {
                !l.label
                    .as_ref()
                    .is_some_and(|id| plan.to_remove.contains(id))
            })
            .collect();
    let retained_requirement_stable_ids: Vec<String> =
        crate::mcp::handlers::docs::status_dependent_requirement_links(&retained)
            .into_iter()
            .filter_map(|l| l.label)
            .collect();

    let link_diff = LinkDiff {
        plan,
        roles: &diff.roles,
        role_changes: &diff.role_changes,
        also_recompute: &retained_requirement_stable_ids,
    };
    let mut scan = None;
    let applied =
        apply_requirement_diff_and_propagate(handoff_dir, task_id, flock, link_diff, &mut scan)?;
    for warning in &applied.warnings {
        msg.push_str(&format!("\n{warning}"));
    }

    // M2-13 done guard `warn` mode on this combined link-diff+status-change
    // path: it judges the post-diff `task_links`, read back from the task file
    // (one file, not the project corpus), over the documents as the write
    // above left them.
    if warn_on_blockers {
        let post_diff_links = find_task_dir_by_id(&handoff_dir.join("tasks"), task_id)
            .ok()
            .flatten()
            .and_then(|dir| read_task(&dir).ok().flatten())
            .map(|(data, _status)| data.task_links)
            .unwrap_or_default();
        // The task/link write above has already committed: a failure to
        // *compute* the advisory warning (e.g. an unreadable run file) must
        // not turn this call into an error after the fact.
        let docs = applied.doc_set.as_ref();
        if let Err(e) = append_done_guard_warning(handoff_dir, task_id, &post_diff_links, docs, msg)
        {
            msg.push_str(&format!("\nWarning: done_guard check failed: {e}"));
        }
    }

    Ok(Propagated {
        scan,
        docs: applied.doc_set,
    })
}

/// What writing the requirement side of a change leaves for what follows it.
#[derive(Default)]
pub(super) struct Propagated {
    /// The task scan of the dev_stage recompute, when there was one.
    pub scan: Option<TaskScan>,
    /// The documents as the call left them, when it read them.
    pub docs: Option<DocSet>,
}

/// The result of a propagation that followed a committed task write; its
/// failure is reported, not returned.
pub(super) fn propagated_or_warn(propagated: Result<Propagated>, msg: &mut String) -> Propagated {
    propagated.unwrap_or_else(|e| {
        msg.push_str(&format!(
            "\n{}",
            crate::mcp::handlers::docs::propagation_failed_warning(&e)
        ));
        Propagated::default()
    })
}

/// M2-13 rework (review round 2 MAJOR, wiki/260 §3.4): `handle_create`'s and
/// `handle_upsert_create`'s own `block`-mode done-guard pre-check, without
/// which a task created directly in `review`/`done` had no gate at all.
///
/// Runs before the task directory is created (nothing to roll back on
/// rejection) and blocker-checks the links `plan` is going to make, the same
/// way `handle_update_locked`'s pre-check does. `task_id_for_check` only labels
/// the projected view, so it is safe to pass the id of the task about to be
/// created. `None` when there is nothing to guard.
fn check_create_done_guard_blockers(
    handoff_dir: &std::path::Path,
    task_id_for_check: &str,
    plan: &LinkPlan,
) -> Result<Option<String>> {
    let Some(doc_set) = plan.doc_set.as_ref().filter(|_| !plan.added.is_empty()) else {
        return Ok(None);
    };
    let findings =
        done_guard_findings(handoff_dir, doc_set.docs(), task_id_for_check, &plan.added)?;
    Ok(findings.and_then(|f| done_guard_blocker_message(task_id_for_check, &f)))
}

/// The orphan guard (`[trace] orphan_guard`, REQ-TRC-002) for a task about to
/// be created: consulted only when it is created directly in `review`/`done`,
/// before anything is written. The task does not exist yet, so its
/// requirement links are the ones `plan` is going to make and it has no
/// children. Returns the `warn`-mode line to append to the response; `block`
/// returns the rejection as an error.
fn check_create_orphan_guard(
    handoff_dir: &std::path::Path,
    task_id: &str,
    data: &TaskData,
    status: &str,
    plan: &LinkPlan,
    force: bool,
) -> Result<Option<String>> {
    if !super::orphan_guard::is_guarded_status(status) {
        return Ok(None);
    }
    super::orphan_guard::check_entering(
        handoff_dir,
        force,
        super::orphan_guard::Entering::Creation,
        &super::orphan_guard::EnteringTask {
            id: task_id,
            title: &data.title,
            status,
            labels: &data.labels,
            task_dir: None,
            docs: plan.doc_set.as_ref(),
        },
        &plan.added,
    )
}

/// M2-16 (wiki/260-vmodel-m2-design.md §4.9, FR-605): `pub(super)` (rather
/// than private) and returns `(new_id, msg)` instead of just `msg` — this is
/// `handoff_update_task`'s own task-creation path, shared verbatim with
/// `handoff_trace_tasks` (`src/mcp/handlers/trace_tasks.rs`) via "作成は
/// `update_task` の作成処理を共通関数として使う" (§4.9/§12 M2-16's own
/// completion criterion) — `trace_tasks` needs the freshly allocated id back
/// (to report `{task_id, item, role, title}` for each generated task), which
/// `handle()`'s own plain-string-message call site here does not.
#[allow(clippy::too_many_arguments)] // established codebase convention (6 other call sites use this attribute); these parameters are independent request-shaped values, not something a struct would meaningfully group without adding indirection for its own sake.
pub(super) fn handle_create(
    tasks_dir: &std::path::Path,
    title: &str,
    task_val: &Value,
    arguments: &Value,
    require_estimate_hours: bool,
    project_dir: &std::path::Path,
    handoff_dir: &std::path::Path,
    done_guard: &str,
    force: bool,
    reads: &mut CallReads,
    created_by_session: Option<&str>,
) -> Result<(String, String)> {
    let parent_id = arguments.get("parent_id").and_then(|v| v.as_str());

    let creation = lock_task_creation(tasks_dir)?;
    let (new_id, parent_dir) = match parent_id {
        Some(pid) => {
            let parent_dir = find_task_dir_by_id(tasks_dir, pid)?
                .ok_or_else(|| anyhow::anyhow!("{}", suggest_task_id(tasks_dir, pid)))?;
            let id = next_child_id(tasks_dir, pid)?;
            (id, parent_dir)
        }
        None => {
            let id = next_top_level_id(tasks_dir)?;
            (id, tasks_dir.to_path_buf())
        }
    };

    let slug = title_to_slug(title);
    let dir_name = format!("{new_id}-{slug}");
    let task_dir = parent_dir.join(&dir_name);

    let now = Utc::now().to_rfc3339();
    let status = task_val
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or(DEFAULT_NEW_TASK_STATUS);

    if !is_valid_status(status) {
        anyhow::bail!("Invalid status: {status}");
    }

    let priority = task_val.get("priority").and_then(|v| v.as_str());
    validate_priority(priority)?;

    let dependencies = extract_string_array(task_val, "dependencies");
    let dangling_dependencies = if dependencies.is_empty() {
        Vec::new()
    } else {
        validate_dependencies(tasks_dir, &new_id, &dependencies)?
    };

    let mut data = TaskData {
        id: new_id.clone(),
        title: title.to_string(),
        notes: task_val
            .get("notes")
            .and_then(|v| v.as_str())
            .map(String::from),
        priority: priority.map(String::from),
        created_at: Some(now.clone()),
        updated_at: Some(now.clone()),
        completed_at: completed_at_on_create(status, &now),
        labels: extract_string_array(task_val, "labels"),
        links: extract_string_array(task_val, "links"),
        task_links: Vec::new(),
        done_criteria: extract_done_criteria(task_val),
        schedule: extract_schedule(task_val),
        dependencies,
        order: task_val
            .get("order")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32),
        assignee: task_val
            .get("assignee")
            .and_then(|v| v.as_str())
            .map(String::from),
        lock: None,
        scope_paths: extract_string_array(task_val, "scope_paths"),
        extra: HashMap::new(),
    };
    stamp_created_by(&mut data.extra, created_by_session);
    let origin_warning = stamp_origin(tasks_dir, task_val, &mut data.extra)?;

    // A newly created task is always a leaf (no children yet).
    validate_estimate_required(
        require_estimate_hours,
        &new_id,
        title,
        status,
        false,
        true,
        data.schedule.as_ref(),
    )?;

    let links = plan_new_task_links(handoff_dir, task_val, reads)?;

    // M2-13 rework (review round 2 MAJOR): gate a create-straight-into-
    // review/done call the same way `handle_update_locked` gates an
    // existing task's transition — before any write, so a rejected create
    // leaves nothing behind (same "A rejected create must leave nothing
    // behind" rule the directory-creation comment below already states for
    // every other validation here).
    if (status == "review" || status == "done") && done_guard == "block" && !force {
        if let Some(blocker_msg) =
            check_create_done_guard_blockers(handoff_dir, &new_id, &links.plan)?
        {
            anyhow::bail!(
                "{blocker_msg} [trace] done_guard = \"block\" rejects creating this task \
                 directly in status {status:?}; pass force: true to override, fix the \
                 blockers first, or change [trace] done_guard."
            );
        }
    }

    // Orphan guard: same gate, same "nothing left behind on rejection" rule.
    let orphan_warning =
        check_create_orphan_guard(handoff_dir, &new_id, &data, status, &links.plan, force)?;

    // Create the directory only once every validation has passed. A rejected
    // create must leave nothing behind: an orphan dir would burn the task ID,
    // because `next_top_level_id` counts directories, not task files.
    create_task_dir_all(&task_dir, &new_id)?;

    write_task(&task_dir, status, &data)?;
    drop(creation);

    // Requirements-traceability P0 (t330.1 rework): `requirement_ids` must be
    // honored on create too, not only on a follow-up update. Runs after
    // `write_task` above so the task file exists before
    // `link_requirements_to_task` resolves and reverse-links it.
    let mut msg = format!("Created task {new_id}: {title} [{status}]");
    let board_change = ReviewTransition::of_created(status, &data);
    append_dangling_dependency_warnings(&dangling_dependencies, &mut msg);
    append_origin_warning(origin_warning, &mut msg);
    append_requirement_link_warnings(handoff_dir, &new_id, links, reads, &mut msg)?;
    append_milestone_warnings(
        handoff_dir,
        None,
        task_val,
        data.schedule.as_ref(),
        &mut msg,
    );
    if let Some(warning) = orphan_warning {
        msg.push_str(&format!("\n{warning}"));
    }
    // After the links are written: the board item lists them.
    append_review_board_sync(
        project_dir,
        handoff_dir,
        tasks_dir,
        &new_id,
        board_change,
        reads.docs.as_ref(),
        &mut msg,
    );

    Ok((new_id, msg))
}

fn append_origin_warning(warning: Option<String>, msg: &mut String) {
    if let Some(warning) = warning {
        msg.push('\n');
        msg.push_str(&warning);
    }
}

/// A task created straight as `done` was completed when it was created.
fn completed_at_on_create(status: &str, created_at: &str) -> Option<String> {
    (status == "done").then(|| created_at.to_string())
}

#[allow(clippy::too_many_arguments)] // established codebase convention (6 other call sites use this attribute); these parameters are independent request-shaped values, not something a struct would meaningfully group without adding indirection for its own sake.
fn handle_upsert_create(
    creation: TaskCreationLock,
    tasks_dir: &std::path::Path,
    task_id: &str,
    task_val: &Value,
    arguments: &Value,
    require_estimate_hours: bool,
    project_dir: &std::path::Path,
    handoff_dir: &std::path::Path,
    done_guard: &str,
    force: bool,
    reads: &mut CallReads,
    created_by_session: Option<&str>,
) -> Result<String> {
    let title = task_val
        .get("title")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            let hint = suggest_task_id(tasks_dir, task_id);
            anyhow::anyhow!("{hint}\nProvide 'title' to create a new task with this ID.")
        })?;

    let parent_id = arguments.get("parent_id").and_then(|v| v.as_str());
    let parent_dir = resolve_upsert_parent_dir(tasks_dir, task_id, parent_id)?;

    let slug = title_to_slug(title);
    let dir_name = format!("{task_id}-{slug}");
    let task_dir = parent_dir.join(&dir_name);

    let now = Utc::now().to_rfc3339();
    let status = task_val
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or(DEFAULT_NEW_TASK_STATUS);

    if !is_valid_status(status) {
        anyhow::bail!("Invalid status: {status}");
    }

    let priority = task_val.get("priority").and_then(|v| v.as_str());
    validate_priority(priority)?;

    let dependencies = extract_string_array(task_val, "dependencies");
    let dangling_dependencies = if dependencies.is_empty() {
        Vec::new()
    } else {
        validate_dependencies(tasks_dir, task_id, &dependencies)?
    };

    let mut data = TaskData {
        id: task_id.to_string(),
        title: title.to_string(),
        notes: task_val
            .get("notes")
            .and_then(|v| v.as_str())
            .map(String::from),
        priority: priority.map(String::from),
        created_at: Some(now.clone()),
        updated_at: Some(now.clone()),
        completed_at: completed_at_on_create(status, &now),
        labels: extract_string_array(task_val, "labels"),
        links: extract_string_array(task_val, "links"),
        task_links: Vec::new(),
        done_criteria: extract_done_criteria(task_val),
        schedule: extract_schedule(task_val),
        dependencies,
        order: task_val
            .get("order")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32),
        assignee: task_val
            .get("assignee")
            .and_then(|v| v.as_str())
            .map(String::from),
        lock: None,
        scope_paths: extract_string_array(task_val, "scope_paths"),
        extra: HashMap::new(),
    };
    stamp_created_by(&mut data.extra, created_by_session);
    let origin_warning = stamp_origin(tasks_dir, task_val, &mut data.extra)?;

    // Upsert-create: a brand-new task is a leaf.
    validate_estimate_required(
        require_estimate_hours,
        task_id,
        title,
        status,
        false,
        true,
        data.schedule.as_ref(),
    )?;

    let links = plan_new_task_links(handoff_dir, task_val, reads)?;

    // M2-13 rework (review round 2 MAJOR): same gate as `handle_create` —
    // see its own comment for the rationale.
    if (status == "review" || status == "done") && done_guard == "block" && !force {
        if let Some(blocker_msg) =
            check_create_done_guard_blockers(handoff_dir, task_id, &links.plan)?
        {
            anyhow::bail!(
                "{blocker_msg} [trace] done_guard = \"block\" rejects creating this task \
                 directly in status {status:?}; pass force: true to override, fix the \
                 blockers first, or change [trace] done_guard."
            );
        }
    }

    // Orphan guard: same gate as `handle_create`.
    let orphan_warning =
        check_create_orphan_guard(handoff_dir, task_id, &data, status, &links.plan, force)?;

    // Create the directory only once every validation has passed, so a rejected
    // upsert-create leaves no orphan dir shadowing the requested ID.
    create_task_dir_all(&task_dir, task_id)?;

    write_task(&task_dir, status, &data)?;
    drop(creation);

    // Requirements-traceability P0 (t330.1 rework): same rationale as
    // `handle_create` above — upsert-create is a create path too and must
    // honor `requirement_ids` in the same call.
    let mut msg = format!("Created task {task_id}: {title} [{status}]");
    let board_change = ReviewTransition::of_created(status, &data);
    append_dangling_dependency_warnings(&dangling_dependencies, &mut msg);
    append_origin_warning(origin_warning, &mut msg);
    append_requirement_link_warnings(handoff_dir, task_id, links, reads, &mut msg)?;
    append_milestone_warnings(
        handoff_dir,
        None,
        task_val,
        data.schedule.as_ref(),
        &mut msg,
    );
    if let Some(warning) = orphan_warning {
        msg.push_str(&format!("\n{warning}"));
    }
    append_review_board_sync(
        project_dir,
        handoff_dir,
        tasks_dir,
        task_id,
        board_change,
        reads.docs.as_ref(),
        &mut msg,
    );

    Ok(msg)
}

/// The directory a task created with the caller-chosen id `task_id` goes in.
///
/// A dotted id names its parent (`t-book.16` is a child of `t-book`), so the
/// id alone decides the placement: the task goes under that parent, wherever
/// the parent lives, and `parent_id` may only repeat what the id already
/// says. A dotted id is never created at the top level: once it sits outside
/// its parent, that parent's next auto-numbered child gets the same id. When
/// the parent does not exist, or `parent_id` names another task, the create
/// is rejected instead.
///
/// An id without a dot names no parent: it goes under `parent_id` when one
/// is given, else at the top level.
fn resolve_upsert_parent_dir(
    tasks_dir: &std::path::Path,
    task_id: &str,
    parent_id: Option<&str>,
) -> Result<std::path::PathBuf> {
    validate_new_task_id(task_id)?;
    let implied = implied_parent_id(task_id);
    match (implied, parent_id) {
        (Some(implied), Some(pid)) if implied != pid => anyhow::bail!(
            "Task id '{task_id}' names '{implied}' as its parent, but parent_id is '{pid}'. \
             Omit parent_id (the task is created under '{implied}'), or pass an id that \
             belongs under '{pid}'."
        ),
        (Some(implied), None) => find_task_dir_by_id(tasks_dir, implied)?.ok_or_else(|| {
            anyhow::anyhow!(
                "Task id '{task_id}' names '{implied}' as its parent, but task '{implied}' \
                 does not exist. Create '{implied}' first, or use an id without a dot for a \
                 top-level task."
            )
        }),
        (_, Some(pid)) => find_task_dir_by_id(tasks_dir, pid)?
            .ok_or_else(|| anyhow::anyhow!("{}", suggest_task_id(tasks_dir, pid))),
        (None, None) => Ok(tasks_dir.to_path_buf()),
    }
}

/// Update an existing task. The whole read-modify-write cycle below is
/// guarded by an exclusive `flock` on the task directory's `.lock` file, so a
/// concurrent `handoff_claim_task`/`handoff_release_task`/lease-expiry scan —
/// or another `handoff_update_task` call in a different process — cannot
/// interleave with this one and silently drop either side's write (spec
/// 3.3/7.1, mirrors `read_modify_write_task_locked`).
#[allow(clippy::too_many_arguments)] // established codebase convention (6 other call sites use this attribute); these parameters are independent request-shaped values, not something a struct would meaningfully group without adding indirection for its own sake.
fn handle_update(
    tasks_dir: &std::path::Path,
    task_id: &str,
    task_val: &Value,
    require_estimate_hours: bool,
    agent_id: Option<&str>,
    session_id: Option<&str>,
    project_dir: &std::path::Path,
    handoff_dir: &std::path::Path,
    done_guard: &str,
    force: bool,
    docs: &mut Option<DocSet>,
) -> Result<String> {
    let task_dir = find_task_dir_by_id(tasks_dir, task_id)?
        .ok_or_else(|| anyhow::anyhow!("{}", suggest_task_id(tasks_dir, task_id)))?;

    let flock = crate::storage::tasks::lock_task(&task_dir)?;

    // M2-13 (wiki/260 §3.4): whether this call is changing `status` to
    // `review`/`done` at all — computed from the *request*, not the result,
    // so both branches below can pass it to `apply_requirement_updates_and_propagate`
    // without re-deriving it from `status_changed` + the (by-then-consumed)
    // new status string. The done guard itself (and the actual
    // old-status-vs-new-status comparison) still lives in
    // `handle_update_locked`, which has the task's real current status.
    let requested_status = task_val.get("status").and_then(|v| v.as_str());
    let transitioning_to_guarded_status_requested =
        matches!(requested_status, Some("review") | Some("done"));

    let result = handle_update_locked(
        tasks_dir,
        task_id,
        &task_dir,
        task_val,
        require_estimate_hours,
        agent_id,
        session_id,
        handoff_dir,
        done_guard,
        force,
        docs,
    );

    // Round-3 rework (review round 2 MAJOR): `requirement_ids` is a
    // REPLACE-the-set operation over `TaskData.task_links` (D3, the source of
    // truth) — a stale-snapshot diff computed *outside* this task's flock can
    // lose a concurrent writer's change (e.g. old={X}; A sends [X,Y] to add
    // Y, B sends [] to remove X; diffing both against the same stale {X}
    // snapshot and applying both independently yields {Y}, which neither
    // serial order (A-then-B={}, B-then-A={X,Y}) produces). Before t370.10
    // this diff+apply ran inside `handle_update_locked`, i.e. under this same
    // flock; only `propagate_dev_stage_for_task` ran after unlock (P-M7,
    // wiki/240 §3 C8). t370.10's single-DocSet consolidation must not widen
    // that flock-released window to cover the requirement_ids diff too — so
    // whenever this call carries `requirement_ids`, the diff+apply (and, if
    // `status` changed too, the combined propagate) stays inside the flock;
    // only a `status`-only update still defers to after unlock, since that
    // path never touches this task's own `task_links`
    // (`propagate_dev_stage_runs_after_task_flock_is_released`).
    if changes_links(task_val) {
        let outcome = (|| -> Result<String> {
            let UpdateLockedResult {
                mut msg,
                change,
                existing_task_links,
                status_changed,
                schedule_stale,
                preloaded_doc_set,
                review_transition,
            } = result?;
            let propagated = apply_requirement_updates_and_propagate(
                handoff_dir,
                task_id,
                Some(&flock),
                change,
                &existing_task_links,
                status_changed,
                done_guard,
                status_changed && transitioning_to_guarded_status_requested,
                preloaded_doc_set,
                &mut msg,
            )?;
            let followups = StatusFollowups {
                schedule_stale,
                entered_done: status_changed && requested_status == Some("done"),
                started: status_changed && requested_status == Some("in_progress"),
                scan: propagated.scan.as_ref(),
                review_transition,
                docs: propagated.docs.as_ref(),
            };
            followups.append(project_dir, handoff_dir, tasks_dir, task_id, &mut msg);
            Ok(msg)
        })();
        drop(flock);
        return outcome;
    }

    // P-M7 (wiki/240-performance-design.md §3 C8, §4): release the flock
    // *before* running dev_stage propagation. `handle_update_locked` above
    // only performs this task's own read-modify-write; `propagate_dev_stage_for_task`
    // is a separate, self-contained document read-modify-write that never
    // touches *this* task's own file, and gains nothing from holding its
    // flock. Every other writer contending for this same task (a concurrent
    // `handoff_update_task`, `handoff_claim_task`, lease-expiry scan)
    // previously had to wait out the full propagation pass for no
    // correctness reason.
    drop(flock);

    let UpdateLockedResult {
        mut msg,
        change,
        existing_task_links,
        status_changed,
        schedule_stale,
        preloaded_doc_set,
        review_transition,
    } = result?;

    let propagated = apply_requirement_updates_and_propagate(
        handoff_dir,
        task_id,
        None,
        change,
        &existing_task_links,
        status_changed,
        done_guard,
        status_changed && transitioning_to_guarded_status_requested,
        preloaded_doc_set,
        &mut msg,
    )?;
    let followups = StatusFollowups {
        schedule_stale,
        entered_done: status_changed && requested_status == Some("done"),
        started: status_changed && requested_status == Some("in_progress"),
        scan: propagated.scan.as_ref(),
        review_transition,
        docs: propagated.docs.as_ref(),
    };
    followups.append(project_dir, handoff_dir, tasks_dir, task_id, &mut msg);

    Ok(msg)
}

/// What a reply gains once a task write is committed. Shared by
/// `handoff_update_task` and `handoff_release_task`.
pub(super) struct StatusFollowups<'a> {
    /// Something `handoff_auto_schedule` reads changed.
    pub schedule_stale: bool,
    /// This call moved the task to `done`.
    pub entered_done: bool,
    /// This call moved the task to `in_progress`.
    pub started: bool,
    /// The task scan of the dev_stage propagation, when there was one.
    pub scan: Option<&'a TaskScan>,
    /// The change the Review Board follows, if any.
    pub review_transition: Option<ReviewTransition>,
    /// The documents as this call left them, when it has read them.
    pub docs: Option<&'a DocSet>,
}

impl StatusFollowups<'_> {
    pub(super) fn append(
        self,
        project_dir: &std::path::Path,
        handoff_dir: &std::path::Path,
        tasks_dir: &std::path::Path,
        task_id: &str,
        msg: &mut String,
    ) {
        if self.started {
            if let Some(notice) = super::changed_requirements::notice(handoff_dir, task_id) {
                msg.push_str(&format!("\n{notice}"));
            }
        }
        append_schedule_stale(handoff_dir, self.schedule_stale, msg);
        append_plan_update_needed(
            handoff_dir,
            tasks_dir,
            task_id,
            self.entered_done,
            self.scan,
            self.docs,
            msg,
        );
        append_review_board_sync(
            project_dir,
            handoff_dir,
            tasks_dir,
            task_id,
            self.review_transition,
            self.docs,
            msg,
        );
    }
}

/// FR-RB-001/002: keeps the Review Board in step with a task created in
/// `review`, a status change into or out of it, or with `awaiting-merge`
/// changing on a task in `review`
/// (see [`crate::storage::review_autosync`]). A successful sync adds nothing to
/// the reply; only warnings are shown. Best-effort: the change is already
/// committed, so a board failure becomes a warning line instead of failing (and
/// inviting a retry of) the update. `docs` are the documents when the caller
/// has read them. Shared with `handoff_bulk_update_tasks` and
/// `handoff_import_context`.
pub(super) fn append_review_board_sync(
    project_dir: &std::path::Path,
    handoff_dir: &std::path::Path,
    tasks_dir: &std::path::Path,
    task_id: &str,
    transition: Option<ReviewTransition>,
    docs: Option<&DocSet>,
    msg: &mut String,
) {
    let Some(t) = transition else {
        return;
    };
    let (task, enrich_warnings) =
        review_task_for(project_dir, handoff_dir, tasks_dir, task_id, &t, docs);
    for warning in &enrich_warnings {
        msg.push_str(&format!("\nWarning: review board: {warning}"));
    }
    let today = Utc::now().date_naive();
    let synced = if t.from == t.to {
        crate::storage::review_autosync::on_merge_wait_change(handoff_dir, &task, today)
    } else {
        crate::storage::review_autosync::on_status_change(handoff_dir, &task, &t.from, &t.to, today)
    };
    match synced {
        Ok(outcome) => {
            for warning in outcome.warnings {
                msg.push_str(&format!("\nWarning: review board: {warning}"));
            }
        }
        Err(e) => msg.push_str(&format!("\nWarning: review board auto-sync failed: {e:#}")),
    }
}

/// The task as the Review Board item needs it (FR-RB-101). A task entering
/// `review` is read back from disk, so requirement links applied by this very
/// call are included; when it cannot be read, the title and criteria captured
/// under the task lock still make a (less rich) item, with a warning. A task
/// leaving `review` only needs its id.
fn review_task_for(
    project_dir: &std::path::Path,
    handoff_dir: &std::path::Path,
    tasks_dir: &std::path::Path,
    task_id: &str,
    t: &ReviewTransition,
    docs: Option<&DocSet>,
) -> (crate::storage::review_autosync::ReviewTask, Vec<String>) {
    use crate::storage::review_autosync::ReviewTask;
    let captured = || ReviewTask {
        id: task_id.to_string(),
        title: t.title.clone(),
        done_criteria: t.done_criteria.clone(),
        awaiting_merge: t.awaiting_merge,
        ..Default::default()
    };
    if t.to != "review" {
        return (captured(), Vec::new());
    }
    let read = find_task_dir_by_id(tasks_dir, task_id)
        .and_then(|dir| dir.map(|d| read_task(&d)).transpose())
        .map(Option::flatten);
    match read {
        Ok(Some((data, _))) => ReviewTask::from_task(project_dir, handoff_dir, &data, docs),
        Ok(None) => (
            captured(),
            vec![format!(
                "task {task_id} could not be re-read; item has no notes, links or files"
            )],
        ),
        Err(e) => (
            captured(),
            vec![format!(
                "task {task_id} could not be re-read ({e:#}); item has no notes, links or files"
            )],
        ),
    }
}

/// Appends the `schedule_stale: true` line when this update made the schedule
/// stale, unless the project opted out with `[settings] schedule_stale_notice =
/// false`. Whether the schedule *is* stale is computed regardless.
fn append_schedule_stale(handoff_dir: &std::path::Path, schedule_stale: bool, msg: &mut String) {
    if schedule_stale && crate::storage::config::schedule_stale_notice_enabled(handoff_dir) {
        msg.push('\n');
        msg.push_str(SCHEDULE_STALE_LINE);
    }
}

/// SPEC-SI-008: when this call moved the task to `done`, appends a
/// `plan_update_needed: [{doc_id, stable_id, current_dev_stage,
/// suggested_dev_stage}]` line naming the plan-document `SubItem`s the task
/// is linked to whose implementing tasks are all finished. Reads the task's links as they stand *after* the update, so
/// a link added by this same call counts. Notification only: a failure here
/// must not fail the already-committed status change, so it is reported as a
/// warning line instead. No line when there is no such `SubItem`.
fn append_plan_update_needed(
    handoff_dir: &std::path::Path,
    tasks_dir: &std::path::Path,
    task_id: &str,
    transitioned_to_done: bool,
    scan: Option<&TaskScan>,
    docs: Option<&DocSet>,
    msg: &mut String,
) {
    if !transitioned_to_done {
        return;
    }
    let needed = (|| -> Result<(Vec<Value>, Vec<String>)> {
        let task_dir = find_task_dir_by_id(tasks_dir, task_id)?
            .ok_or_else(|| anyhow::anyhow!("task {task_id} not found"))?;
        let (data, _) = read_task(&task_dir)?
            .ok_or_else(|| anyhow::anyhow!("task {task_id} has no task file"))?;
        let links = &data.task_links;
        crate::mcp::handlers::plan_links::plan_update_needed(handoff_dir, links, scan, docs)
    })();
    match needed {
        Ok((entries, unjudged)) => {
            if !entries.is_empty() {
                msg.push_str("\nplan_update_needed: ");
                msg.push_str(&Value::Array(entries).to_string());
            }
            for reason in unjudged {
                msg.push_str(&format!(
                    "\nWarning: plan_update_needed not checked for {reason}"
                ));
            }
        }
        Err(e) => msg.push_str(&format!("\nWarning: plan_update_needed check failed: {e}")),
    }
}

/// The task fields besides `status` that move the schedule (REQ-PLA-005):
/// compared before/after an update so only a real change flags
/// `schedule_stale`, not a patch that re-sends the same value.
#[derive(PartialEq)]
struct ScheduleInputs {
    dependencies: Vec<String>,
    start_date: Option<String>,
    due_date: Option<String>,
    estimate_hours: Option<f64>,
}

impl ScheduleInputs {
    fn of(data: &TaskData) -> Self {
        let schedule = data.schedule.as_ref();
        ScheduleInputs {
            dependencies: data.dependencies.clone(),
            start_date: schedule.and_then(|s| s.start_date.clone()),
            due_date: schedule.and_then(|s| s.due_date.clone()),
            estimate_hours: schedule.and_then(|s| s.estimate_hours),
        }
    }
}

/// Line appended to the `handoff_update_task` response when the update
/// invalidated the schedule. Absent means not stale.
const SCHEDULE_STALE_LINE: &str = "schedule_stale: true (run handoff_auto_schedule to recompute)";

/// [`handle_update_locked`]'s return value: the response message so far,
/// the task's requirement `task_links` as they stood *before* this update
/// (needed by the caller to diff against any new `requirement_ids`), and
/// whether this call changed the task's `status` (needed to decide whether
/// dev_stage propagation runs at all). Requirement-link diffing and
/// propagation both run in `handle_update`, via
/// [`apply_requirement_updates_and_propagate`] — *while this struct's flock
/// is still held* when `task_val` carries `requirement_ids` (round-3
/// rework: that diff mutates this task's own `task_links` too and must stay
/// serialized with any concurrent `handoff_update_task` call on the same
/// task), or *after* the flock has been released (P-M7, wiki/240 §3 C8) for
/// a `status`-only call, which never touches this task's own file. See
/// `handle_update` for which branch does which.
struct UpdateLockedResult {
    msg: String,
    /// The requirement links to write, when the call names any.
    change: Option<RequirementChange>,
    existing_task_links: Vec<TaskLink>,
    status_changed: bool,
    /// REQ-PLA-005: this update changed something `handoff_auto_schedule`
    /// reads (status, dependencies, start/due/estimate), so a re-run is
    /// recommended. Surfaced as a `schedule_stale: true` line by `handle_update`.
    schedule_stale: bool,
    /// M2-13 done guard `block` mode's own pre-write `DocSet` (wiki/260
    /// §3.4), carried out so `handle_update` can hand it to
    /// `recompute_requirement_dev_stages` instead of loading a second one.
    /// `None` under `warn`/`off`, when this call isn't transitioning into
    /// `review`/`done`, or when the task has no requirement link at all.
    preloaded_doc_set: Option<crate::storage::docs::DocSet>,
    /// FR-RB-001/002: the task as it stood after a change the Review Board
    /// follows (see [`ReviewTransition`]). `None` for every other update.
    review_transition: Option<ReviewTransition>,
}

/// A committed change that the Review Board follows: a task created in
/// `review`, a status change that touches `review`, or `awaiting-merge` added to or removed from a task that
/// stays in `review` (`from == to`). Carries what the board item needs from
/// the task (captured under the task flock).
pub(super) struct ReviewTransition {
    from: String,
    to: String,
    title: String,
    done_criteria: Vec<crate::storage::tasks::DoneCriterion>,
    awaiting_merge: bool,
}

impl ReviewTransition {
    /// `None` when the change does not touch `review`.
    pub(super) fn of(from: &str, to: &str, data: &TaskData) -> Option<Self> {
        (from != to && (from == "review" || to == "review")).then(|| Self::capture(from, to, data))
    }

    /// For a task that has just been created in `status`: there is none it
    /// comes from, and it is filed like one that was moved to `review`.
    pub(super) fn of_created(status: &str, data: &TaskData) -> Option<Self> {
        Self::of("", status, data)
    }

    /// [`Self::of`] for a call that may also replace the labels;
    /// `was_awaiting_merge` is what the task carried before it.
    fn of_update(from: &str, to: &str, was_awaiting_merge: bool, data: &TaskData) -> Option<Self> {
        if from == "review" && to == "review" {
            return (was_awaiting_merge != is_awaiting_merge(data))
                .then(|| Self::capture(from, to, data));
        }
        Self::of(from, to, data)
    }

    fn capture(from: &str, to: &str, data: &TaskData) -> Self {
        ReviewTransition {
            from: from.to_string(),
            to: to.to_string(),
            title: data.title.clone(),
            done_criteria: data.done_criteria.clone(),
            awaiting_merge: is_awaiting_merge(data),
        }
    }
}

/// A status change of an existing task, as it would be written.
pub(super) struct StatusTransition<'a> {
    pub handoff_dir: &'a std::path::Path,
    pub task_dir: &'a std::path::Path,
    /// The task with the call's other field changes applied.
    pub data: &'a TaskData,
    pub from: &'a str,
    /// The status the task will have; equal to `from` when it does not change.
    pub to: &'a str,
    /// The requirement links the call changes, if it changes any.
    pub change: Option<&'a RequirementChange>,
    pub require_estimate_hours: bool,
    pub done_guard: &'a str,
    pub force: bool,
}

/// What a permitted [`StatusTransition`] hands back to its caller.
pub(super) struct TransitionCheck {
    /// The orphan guard's `warn`-mode line.
    pub orphan_warning: Option<String>,
    /// The documents the done guard's `block` mode read, for reuse.
    pub preloaded_doc_set: Option<crate::storage::docs::DocSet>,
}

/// The guards a status change passes before anything is written: the done guard
/// (`block`), the orphan guard, checked criteria and finished children, and
/// the estimate requirement. Shared by `handoff_update_task` and
/// `handoff_release_task`. Called under the task lock.
pub(super) fn check_status_transition(
    transition: &StatusTransition<'_>,
) -> Result<TransitionCheck> {
    let &StatusTransition {
        handoff_dir,
        task_dir,
        data,
        from: current_status,
        to: new_status,
        change,
        require_estimate_hours,
        done_guard,
        force,
    } = transition;
    let task_id = data.id.as_str();

    // Both guards judge the task with the links it will have once this call
    // is written: a refused addition is not there and a refused removal still
    // is.
    let transitioning_to_guarded_status =
        (new_status == "review" || new_status == "done") && new_status != current_status;
    let links_after = match change {
        Some(change) if transitioning_to_guarded_status => change.links_after(&data.task_links),
        _ => data.task_links.clone(),
    };

    // M2-13 done guard, `block` mode (wiki/260 §3.4): gate the review/done
    // transition *before* any write — unlike `warn` (checked after the
    // write, in `handle_update`, reusing `propagate_dev_stage_for_task`'s
    // own `DocSet`), `block` must reject the whole call with nothing on
    // disk changed when it finds a blocker. A `DocSet` loaded here (none when
    // `change` already holds one) is carried out via
    // `UpdateLockedResult::preloaded_doc_set` so the caller's subsequent
    // `recompute_requirement_dev_stages` call reuses it. `warn`/`off` never
    // load anything here.
    let mut preloaded_doc_set: Option<crate::storage::docs::DocSet> = None;
    if transitioning_to_guarded_status && done_guard == "block" && !force {
        let planned = change.and_then(|c| c.plan.doc_set.as_ref());
        let (loaded, findings) =
            load_done_guard_block_check(handoff_dir, task_id, &links_after, planned)?;
        if let Some(findings) = findings {
            if let Some(blocker_msg) = done_guard_blocker_message(task_id, &findings) {
                anyhow::bail!(
                    "{blocker_msg} [trace] done_guard = \"block\" rejects this status change; \
                     pass force: true to override, fix the blockers first, or change \
                     [trace] done_guard."
                );
            }
        }
        preloaded_doc_set = loaded;
    }

    // Orphan guard (`[trace] orphan_guard`, REQ-TRC-002): judged before any
    // write, on the task as this call would leave it — `data.labels` already
    // carries this call's labels. `block` rejects here with nothing changed;
    // `warn` yields the line appended to the response below.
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
                task_dir: Some(task_dir),
                docs: change
                    .and_then(|c| c.plan.doc_set.as_ref())
                    .or(preloaded_doc_set.as_ref()),
            },
            &links_after,
        )?
    } else {
        None
    };

    if new_status == "done" && current_status != "done" {
        validate_done_transition(task_dir, data)?;
    }

    if new_status == "skipped" && current_status != "skipped" {
        validate_skipped_transition(task_dir, data)?;
    }

    // Parent tasks (with children) are exempt; only leaf tasks need an estimate.
    let has_children = task_has_children(task_dir)?;
    validate_estimate_required(
        require_estimate_hours,
        task_id,
        &data.title,
        new_status,
        has_children,
        false,
        data.schedule.as_ref(),
    )?;

    Ok(TransitionCheck {
        orphan_warning,
        preloaded_doc_set,
    })
}

/// Runs the flock-protected read-modify-write for `handoff_update_task` on an
/// existing task. Returns [`UpdateLockedResult`] — the caller
/// (`handle_update`) applies any `requirement_ids` diff and dev_stage
/// propagation itself. When `task_val` carries `requirement_ids`, that runs
/// *while still holding* the flock this function was called under (round-3
/// rework — see [`UpdateLockedResult`]'s doc comment); otherwise (a
/// `status`-only call) it runs *after* releasing it (P-M7, wiki/240 §3 C8).
#[allow(clippy::too_many_arguments)] // established codebase convention (6 other call sites use this attribute); these parameters are independent request-shaped values, not something a struct would meaningfully group without adding indirection for its own sake.
fn handle_update_locked(
    tasks_dir: &std::path::Path,
    task_id: &str,
    task_dir: &std::path::Path,
    task_val: &Value,
    require_estimate_hours: bool,
    agent_id: Option<&str>,
    session_id: Option<&str>,
    handoff_dir: &std::path::Path,
    done_guard: &str,
    force: bool,
    docs: &mut Option<DocSet>,
) -> Result<UpdateLockedResult> {
    let (mut data, current_status) = read_task(task_dir)?
        .ok_or_else(|| anyhow::anyhow!("Task file not found in {}", task_dir.display()))?;

    // Advisory warning (spec 3.3.5, 7.2): the caller's write is never
    // rejected over a claim held by another agent — only flagged, so the
    // claiming agent can be told a concurrent edit landed on their task.
    // Captured from the lock as read, before any mutation below can change it.
    let advisory_warning = foreign_claim_notice(
        task_id,
        data.lock.as_ref(),
        agent_id,
        &current_status,
        task_val.get("status").and_then(|v| v.as_str()),
    );

    // REQ-PLA-005: the schedule-relevant inputs as they stood before this
    // update, compared against the result below to decide `schedule_stale`.
    let schedule_inputs_before = ScheduleInputs::of(&data);
    // `actual_hours` as stored before this patch: a direct change to it is
    // recorded in `time_log.jsonl` as a signed delta once the write commits.
    let actual_hours_before = data.schedule.as_ref().and_then(|s| s.actual_hours);
    // Milestone as stored before this patch, to tell a move into a frozen
    // milestone from a re-send of the unchanged name.
    let milestone_before = data.schedule.as_ref().and_then(|s| s.milestone.clone());

    let was_awaiting_merge = is_awaiting_merge(&data);

    // Captured before the patch is applied, while `data` still holds what
    // the overwrite would destroy.
    let overwrite_warnings =
        done_task_overwrite_warnings(task_id, &current_status, &data, task_val, force);

    if let Some(title) = task_val.get("title").and_then(|v| v.as_str()) {
        data.title = title.to_string();
    }
    if let Some(notes) = task_val.get("notes").and_then(|v| v.as_str()) {
        data.notes = Some(notes.to_string());
    } else if let Some(append) = task_val.get("notes_append").and_then(|v| v.as_str()) {
        let timestamp = Utc::now().format("%Y-%m-%dT%H:%M:%S");
        let block = format!("--- {timestamp}\n{append}");
        match &mut data.notes {
            Some(existing) if !existing.is_empty() => {
                existing.push_str(&format!("\n\n{block}"));
            }
            _ => data.notes = Some(block),
        }
    }
    if let Some(priority) = task_val.get("priority").and_then(|v| v.as_str()) {
        validate_priority(Some(priority))?;
        data.priority = Some(priority.to_string());
    }
    if task_val.get("labels").is_some() {
        data.labels = extract_string_array(task_val, "labels");
    }
    if task_val.get("links").is_some() {
        data.links = extract_string_array(task_val, "links");
    }
    if task_val.get("scope_paths").is_some() {
        data.scope_paths = extract_string_array(task_val, "scope_paths");
    }
    if task_val.get("done_criteria").is_some() {
        data.done_criteria = extract_done_criteria(task_val);
    }
    if let Some(sched_val) = task_val.get("schedule") {
        // Field-level merge (not full replacement) so that fields not present in
        // the patch — e.g. actual_hours/remaining_hours accrued by the VSCode timer —
        // are preserved. Mirrors bulk_update_tasks. (referral ref-20260623-232823)
        let schedule = data.schedule.get_or_insert_with(Default::default);
        // An empty string clears a date, the milestone or a baseline.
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
        // Baseline dates (DS-P4-008): "" resets to None so `auto_schedule`
        // can record a fresh baseline; an absent key keeps the existing value.
        if let Some(b) = sched_val.get("baseline_start").and_then(|v| v.as_str()) {
            schedule.baseline_start = non_empty(b);
        }
        if let Some(b) = sched_val.get("baseline_due").and_then(|v| v.as_str()) {
            schedule.baseline_due = non_empty(b);
        }
    }
    let mut dangling_dependencies = Vec::new();
    if task_val.get("dependencies").is_some() {
        let new_deps = extract_string_array(task_val, "dependencies");
        if !new_deps.is_empty() {
            dangling_dependencies = validate_dependencies(tasks_dir, task_id, &new_deps)?;
        }
        data.dependencies = new_deps;
    }
    if let Some(order) = task_val.get("order").and_then(|v| v.as_u64()) {
        data.order = Some(order as u32);
    }
    if task_val.get("assignee").is_some() {
        data.assignee = task_val
            .get("assignee")
            .and_then(|v| v.as_str())
            .map(String::from);
    }

    let new_status = task_val
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or(&current_status);

    if !is_valid_status(new_status) {
        anyhow::bail!("Invalid status: {new_status}");
    }

    let change = plan_requirement_change(handoff_dir, task_val, &data.task_links, docs)?;

    let TransitionCheck {
        orphan_warning,
        preloaded_doc_set,
    } = check_status_transition(&StatusTransition {
        handoff_dir,
        task_dir,
        data: &data,
        from: &current_status,
        to: new_status,
        change: change.as_ref(),
        require_estimate_hours,
        done_guard,
        force,
    })?;

    let now = Utc::now().to_rfc3339();
    crate::storage::tasks::record_completion(&mut data, &current_status, new_status, &now);

    // A lease protects work in progress; a task that waits, is done or goes
    // back to the backlog has nothing left to protect.
    let given_up = crate::storage::tasks::give_up_lease(&mut data, &current_status, new_status);

    // Lease auto-extension (spec: update_task keeps a claim alive while its
    // owning agent keeps working the task). Only extends when the caller's
    // agent_id matches the lock owner; an unset ctx.agent_id (agent identity
    // not yet wired end-to-end, t240.12) or an update from a different agent
    // leaves the existing lease/expiry untouched rather than guessing.
    if let (Some(agent_id), Some(lock)) = (agent_id, data.lock.as_mut()) {
        if lock.agent_id == agent_id {
            let now = Utc::now();
            lock.lease_expires_at =
                (now + chrono::Duration::seconds(lock.lease_ttl_seconds as i64)).to_rfc3339();
        }
    }

    // Snapshot existing task_links before write_task — needed for diff-based
    // requirement_ids handling below.
    let existing_task_links = data.task_links.clone();

    data.updated_at = Some(Utc::now().to_rfc3339());

    // t374/t375: write-then-remove, never remove-then-write — see
    // `write_task_transition`'s doc comment (src/storage/tasks.rs) for why.
    write_task_transition(task_dir, &current_status, new_status, &data)?;
    if let Some(lock) = given_up {
        crate::storage::tasks::record_lease_given_up(
            handoff_dir,
            task_id,
            &lock,
            format!("revert_status={new_status}"),
        );
    }

    // FR-502: record the committed transition. Best-effort (same rationale as
    // the lease events above): the write already landed, so a log failure
    // must not fail the update.
    let _ = crate::storage::events::append_status_changed(
        handoff_dir,
        task_id,
        &current_status,
        new_status,
        agent_id,
        session_id,
    );

    // Requirements-traceability: `handle_update` diffs `existing_task_links`
    // against any new `requirement_ids` and runs dev_stage propagation when
    // `status_changed` — see `apply_requirement_updates_and_propagate`. That
    // runs while this function's flock is still held when `requirement_ids`
    // is present (round-3 rework), or after it is released (P-M7) for a
    // `status`-only call. Nothing here (inside the still-locked section)
    // mutates requirement links or dev_stage itself.
    let mut msg = format!("Updated task {task_id}: {} [{new_status}]", data.title);
    if let Some(warning) = log_direct_actual_hours_change(
        handoff_dir,
        task_id,
        actual_hours_before,
        data.schedule.as_ref().and_then(|s| s.actual_hours),
        agent_id,
    ) {
        msg.push_str(&format!("\n{warning}"));
    }
    append_dangling_dependency_warnings(&dangling_dependencies, &mut msg);
    append_milestone_warnings(
        handoff_dir,
        milestone_before.as_deref(),
        task_val,
        data.schedule.as_ref(),
        &mut msg,
    );
    if let Some(warning) = advisory_warning {
        msg.push_str(&format!("\n{warning}"));
    }
    if let Some(warning) = orphan_warning {
        msg.push_str(&format!("\n{warning}"));
    }
    for warning in &overwrite_warnings {
        msg.push_str(&format!("\n{warning}"));
    }

    let status_changed = new_status != current_status;
    let review_transition =
        ReviewTransition::of_update(&current_status, new_status, was_awaiting_merge, &data);
    Ok(UpdateLockedResult {
        msg,
        change,
        existing_task_links,
        status_changed,
        schedule_stale: status_changed || schedule_inputs_before != ScheduleInputs::of(&data),
        preloaded_doc_set,
        review_transition,
    })
}

/// Stable code of the warning for an overwrite of a finished task's
/// `title`, `notes` or list fields, so consumers can match on it without parsing the sentence.
pub(super) const DONE_TASK_OVERWRITE_CODE: &str = "DONE_TASK_OVERWRITE";

/// One `Warning [DONE_TASK_OVERWRITE]: ...` line per field of a finished task
/// (`done` or `review` when the call arrives) that `patch` replaces: `title`,
/// `notes`, and the list fields `done_criteria`, `labels`, `links`,
/// `scope_paths` and `dependencies` (each of which a patch replaces whole). A
/// finished task is a record of the work; replacing either
/// destroys it, most often because a task id was reused by mistake. The write
/// is applied all the same — the caller reports the lines, it never rejects —
/// and the title line quotes the title it replaced so it can be put back.
///
/// Nothing is reported when:
///
/// - `force` is set (the caller states the overwrite is intended),
/// - the task is in any other status as stored — `current_status` is the
///   status before this call, so finishing a task and retitling it in one call
///   is silent, while reopening a finished task under a new title is not,
/// - the value sent equals the stored one, or there are no notes / list
///   entries to replace: nothing is lost,
/// - `labels` keeps every stored label and only adds some (or reorders them),
/// - the patch uses `notes_append`, which adds to the notes and is how a
///   finished task is meant to be annotated.
///
/// For a task in any other status, a replaced `done_criteria` list that loses a
/// checked item is reported instead ([`checked_criteria_lost`]).
///
/// `before` must be the task as read, before `patch` is applied. Shared with
/// `handoff_bulk_update_tasks`.
pub(super) fn done_task_overwrite_warnings(
    task_id: &str,
    current_status: &str,
    before: &TaskData,
    patch: &Value,
    force: bool,
) -> Vec<String> {
    if force {
        return Vec::new();
    }
    if !matches!(current_status, "done" | "review") {
        return checked_criteria_lost(task_id, before, patch)
            .into_iter()
            .collect();
    }
    let mut warnings = Vec::new();
    if let Some(title) = patch.get("title").and_then(|v| v.as_str()) {
        if title != before.title {
            warnings.push(format!(
                "Warning [{DONE_TASK_OVERWRITE_CODE}]: Overwriting title of {current_status} \
                 task {task_id} (was: {:?}). Use force=true to suppress this warning.",
                before.title
            ));
        }
    }
    if let Some(notes) = patch.get("notes").and_then(|v| v.as_str()) {
        let stored = before.notes.as_deref().unwrap_or("");
        if !stored.is_empty() && notes != stored {
            warnings.push(format!(
                "Warning [{DONE_TASK_OVERWRITE_CODE}]: Overwriting notes of {current_status} \
                 task {task_id}; the previous notes were replaced. Use notes_append to add to \
                 the notes without replacing them, or force=true to suppress this warning."
            ));
        }
    }

    // The list fields are replaced whole, so any difference from a non-empty
    // stored list loses entries (or their checked state). Compared the way the
    // handler stores them (`extract_*`), so a malformed entry the handler
    // would drop is not reported as a change either.
    let mut list_overwrite = |field: &str, replaced: bool| {
        if replaced {
            warnings.push(format!(
                "Warning [{DONE_TASK_OVERWRITE_CODE}]: Overwriting {field} of {current_status} \
                 task {task_id}. Use force=true to suppress this warning."
            ));
        }
    };
    if patch.get("done_criteria").is_some() {
        let sent = extract_done_criteria(patch);
        let same = sent.len() == before.done_criteria.len()
            && sent
                .iter()
                .zip(&before.done_criteria)
                .all(|(a, b)| a.item == b.item && a.checked == b.checked);
        list_overwrite("done_criteria", !before.done_criteria.is_empty() && !same);
    }
    for (field, stored) in [
        ("labels", &before.labels),
        ("links", &before.links),
        ("scope_paths", &before.scope_paths),
        ("dependencies", &before.dependencies),
    ] {
        if patch.get(field).is_some() {
            let sent = extract_string_array(patch, field);
            // Labels are a set that marks the task: adding one loses nothing.
            let lost = if field == "labels" {
                stored.iter().any(|label| !sent.contains(label))
            } else {
                &sent != stored
            };
            list_overwrite(field, !stored.is_empty() && lost);
        }
    }
    warnings
}

/// Stable code of the warning for a checked criterion that an update dropped.
const CHECKED_CRITERION_LOST_CODE: &str = "CHECKED_CRITERION_LOST";

/// The warning when the `done_criteria` of `patch`, which replace the stored
/// list whole, leave out a criterion that was checked, or give it without
/// `checked`. A criterion sent with `checked: false` is unchecked on purpose.
fn checked_criteria_lost(task_id: &str, before: &TaskData, patch: &Value) -> Option<String> {
    let sent = patch.get("done_criteria")?.as_array()?;
    let kept = |item: &str| {
        sent.iter()
            .any(|c| c["item"].as_str() == Some(item) && c["checked"].is_boolean())
    };
    let lost: Vec<&str> = before
        .done_criteria
        .iter()
        .filter(|c| c.checked && !kept(&c.item))
        .map(|c| c.item.as_str())
        .collect();
    (!lost.is_empty()).then(|| {
        format!(
            "Warning [{CHECKED_CRITERION_LOST_CODE}]: done_criteria replaces the whole list, so \
             task {task_id} lost checked items: {lost:?}. Send every item with its `checked` \
             value, and tick one with handoff_check_criterion."
        )
    })
}

/// Records a direct `schedule.actual_hours` change (`before` -> `after`) in
/// `time_log.jsonl` as a signed delta (negative = correction), after the
/// task write has committed. Shared with `handoff_bulk_update_tasks`.
/// Best-effort like `handoff_log_time`'s own append: the task is already
/// updated, so a log failure is returned as a warning for the caller to
/// surface rather than failing (and inviting a retry of) the update.
pub(super) fn log_direct_actual_hours_change(
    handoff_dir: &std::path::Path,
    task_id: &str,
    before: Option<f64>,
    after: Option<f64>,
    agent_id: Option<&str>,
) -> Option<String> {
    let after = after?;
    crate::storage::time_log::record_direct_actual_hours_change(
        handoff_dir,
        task_id,
        before,
        after,
        agent_id,
    )
    .err()
    .map(|e| {
        format!(
            "Warning: actual_hours was updated but the time log entry could not be written: {e:#}"
        )
    })
}

/// M2-13 (wiki/260 §3.4 `block` mode): computes `task_id`'s requirement-link
/// blockers for `task_links`, the links it will have once the call is written.
/// Uses `planned`, the documents the link change was decided from, when there
/// is one; else loads a `DocSet` and returns it so the caller can reuse it.
/// Nothing is loaded when there is no requirement link (PR-2, wiki/260 §6).
fn load_done_guard_block_check(
    handoff_dir: &std::path::Path,
    task_id: &str,
    task_links: &[TaskLink],
    planned: Option<&crate::storage::docs::DocSet>,
) -> Result<(
    Option<crate::storage::docs::DocSet>,
    Option<super::done_guard::DoneGuardFindings>,
)> {
    if !task_links.iter().any(|l| l.link_type == "requirement") {
        return Ok((None, None));
    }
    let loaded = match planned {
        Some(_) => None,
        None => Some(crate::storage::docs::DocSet::load(handoff_dir)?),
    };
    let Some(doc_set) = planned.or(loaded.as_ref()) else {
        return Ok((None, None));
    };
    let findings = done_guard_findings(handoff_dir, doc_set.docs(), task_id, task_links)?;
    Ok((loaded, findings))
}

/// `task_id`'s requirement-link blockers for `task_links` over an already
/// loaded corpus.
pub(super) fn done_guard_findings(
    handoff_dir: &std::path::Path,
    docs: &[crate::storage::docs::DocMetadata],
    task_id: &str,
    task_links: &[TaskLink],
) -> Result<Option<super::done_guard::DoneGuardFindings>> {
    let trace_config = read_config(&handoff_dir.join("config.toml"))
        .map(|c| c.trace)
        .unwrap_or_default();
    let registry = crate::storage::docs::layer::LayerRegistry::build(&trace_config.layer);
    let runs_cache = crate::storage::runs::load_latest_readonly(handoff_dir)?;
    Ok(super::done_guard::compute_findings(
        docs,
        &registry,
        &trace_config,
        &runs_cache,
        handoff_dir,
        task_id,
        task_links,
    ))
}

/// Renders a human-readable one-line summary of `findings` when anything
/// blocks, else `None` (no message — the task has no outstanding blocker, the
/// common case every `review`/`done` transition takes).
pub(super) fn done_guard_blocker_message(
    task_id: &str,
    findings: &super::done_guard::DoneGuardFindings,
) -> Option<String> {
    super::done_guard::blocker_message(task_id, findings)
}

/// M2-13 (wiki/260 §3.4 `warn` mode): appends a done-guard warning to `msg`
/// when `task_id`'s requirement-linked items still have an outstanding
/// blocker, using the `DocSet` a just-completed
/// `propagate_dev_stage_for_task`(`_from`) call already loaded (`Some` —
/// the common case, zero extra I/O) or loading a fresh one itself (`None` —
/// only when that call never loaded any `DocSet` at all, i.e. this task's
/// requirement links are all `"executes"`-role). No-op (never loads
/// anything) when `task_links` has no `requirement`-type entry at all.
fn append_done_guard_warning(
    handoff_dir: &std::path::Path,
    task_id: &str,
    task_links: &[TaskLink],
    propagated_doc_set: Option<&DocSet>,
    msg: &mut String,
) -> Result<()> {
    if !task_links.iter().any(|l| l.link_type == "requirement") {
        return Ok(());
    }
    let owned_doc_set;
    let docs: &[crate::storage::docs::DocMetadata] = match propagated_doc_set {
        Some(doc_set) => doc_set.docs(),
        None => {
            owned_doc_set = crate::storage::docs::DocSet::load(handoff_dir)?;
            owned_doc_set.docs()
        }
    };
    let Some(findings) = done_guard_findings(handoff_dir, docs, task_id, task_links)? else {
        return Ok(());
    };
    if let Some(blocker_msg) = done_guard_blocker_message(task_id, &findings) {
        msg.push_str(&format!("\n{blocker_msg}"));
    }
    Ok(())
}

/// M2-13 (wiki/260 §3.4): recomputes the dev_stage of the requirements a
/// status change affects (`task_links`' non-`"executes"` ones, plus
/// `also_recompute`) — on `preloaded`, the done-guard `block`-mode path's own
/// pre-write `DocSet`, when given — and then, when `warn_on_blockers` (a
/// `warn`-mode done guard and a transition into `review`/`done`), appends a
/// blocker warning computed from that same `DocSet`.
pub(super) fn propagate_and_check_done_guard(
    handoff_dir: &std::path::Path,
    task_id: &str,
    task_links: &[TaskLink],
    also_recompute: &[String],
    preloaded: Option<crate::storage::docs::DocSet>,
    warn_on_blockers: bool,
    msg: &mut String,
) -> Result<Propagated> {
    let mut affected = crate::mcp::handlers::docs::status_dependent_requirement_links(task_links);
    affected.extend(
        task_links
            .iter()
            .filter(|l| l.link_type == "requirement")
            .filter(|l| {
                l.label
                    .as_ref()
                    .is_some_and(|id| also_recompute.contains(id))
            })
            .cloned(),
    );
    let (propagated, outcome) = match crate::mcp::handlers::docs::recompute_requirement_dev_stages(
        handoff_dir,
        preloaded,
        &affected,
    ) {
        Ok(propagation) => {
            for warning in &propagation.warnings {
                msg.push_str(&format!("\n{warning}"));
            }
            (propagation.doc_set, Ok(propagation.scan))
        }
        // The guard only reads, so it still reports its blockers.
        Err(e) => (None, Err(e)),
    };
    if warn_on_blockers {
        // Reported under its own label, not folded into the caller's
        // "dev_stage propagation failed" warning.
        let docs = propagated.as_ref();
        if let Err(e) = append_done_guard_warning(handoff_dir, task_id, task_links, docs, msg) {
            msg.push_str(&format!("\nWarning: done_guard check failed: {e}"));
        }
    }
    outcome.map(|scan| Propagated {
        scan,
        docs: propagated,
    })
}

fn handle_move(tasks_dir: &std::path::Path, task_id: &str, new_parent_id: &str) -> Result<String> {
    // A child being created below the task needs the directory to stay.
    let _creation = lock_task_creation(tasks_dir)?;
    let task_dir = find_task_dir_by_id(tasks_dir, task_id)?
        .ok_or_else(|| anyhow::anyhow!("{}", suggest_task_id(tasks_dir, task_id)))?;

    let new_parent_dir = find_task_dir_by_id(tasks_dir, new_parent_id)?
        .ok_or_else(|| anyhow::anyhow!("{}", suggest_task_id(tasks_dir, new_parent_id)))?;

    let dir_name = task_dir
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("Invalid task dir"))?;

    let dest = new_parent_dir.join(dir_name);

    std::fs::rename(&task_dir, &dest).with_context(|| {
        format!(
            "Failed to move {} -> {}",
            task_dir.display(),
            dest.display()
        )
    })?;

    Ok(format!("Moved task {task_id} under {new_parent_id}"))
}

/// Machine-readable code of the warning emitted for a dependency that names no
/// existing task (t390.4 / REQ-VGAP-004). Plain-text responses carry it in
/// brackets so consumers can match on it without parsing the prose.
const DANGLING_DEPENDENCY_CODE: &str = "DANGLING_DEPENDENCY";

/// Appends one `DANGLING_DEPENDENCY` warning line per dependency ID that
/// `validate_dependencies` found to match no existing task. Non-fatal: the
/// dependency is still saved, because the target task may legitimately be
/// created later.
fn append_dangling_dependency_warnings(dangling: &[String], msg: &mut String) {
    for dep in dangling {
        msg.push_str(&format!(
            "\nWarning [{DANGLING_DEPENDENCY_CODE}]: Dependency '{dep}' does not match any \
             existing task. Check the task ID spelling or create the task first. If this ID \
             is later assigned to a different task, the dependency may become circular."
        ));
    }
}

/// Appends the advisories on the milestone of a task that was just written:
/// `UNKNOWN_MILESTONE` when this call (`task_val`) passes a milestone name
/// that config.toml does not define, and the REQ-MS-CFG-002 advisory when the
/// task now sits in a frozen milestone it was not in before (`previous`;
/// `None` for a new task).
fn append_milestone_warnings(
    handoff_dir: &std::path::Path,
    previous: Option<&str>,
    task_val: &Value,
    schedule: Option<&Schedule>,
    msg: &mut String,
) {
    for warning in unknown_milestone_warnings(handoff_dir, requested_task_milestone(task_val)) {
        msg.push_str(&format!("\n{warning}"));
    }
    let current = schedule.and_then(|s| s.milestone.as_deref());
    if let Some(warning) = frozen_assignment_warning(handoff_dir, previous, current) {
        msg.push_str(&format!("\n{warning}"));
    }
}

pub(super) fn extract_string_array(val: &Value, key: &str) -> Vec<String> {
    val.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn extract_done_criteria(val: &Value) -> Vec<DoneCriterion> {
    val.get("done_criteria")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let item = v.get("item")?.as_str()?;
                    let checked = v.get("checked").and_then(|c| c.as_bool()).unwrap_or(false);
                    Some(DoneCriterion {
                        item: item.to_string(),
                        checked,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn extract_schedule(val: &Value) -> Option<Schedule> {
    let sched = val.get("schedule")?;
    if sched.is_null() {
        return None;
    }
    Some(Schedule {
        start_date: sched
            .get("start_date")
            .and_then(|v| v.as_str())
            .and_then(non_empty),
        due_date: sched
            .get("due_date")
            .and_then(|v| v.as_str())
            .and_then(non_empty),
        estimate_hours: sched.get("estimate_hours").and_then(|v| v.as_f64()),
        actual_hours: sched.get("actual_hours").and_then(|v| v.as_f64()),
        remaining_hours: sched.get("remaining_hours").and_then(|v| v.as_f64()),
        milestone: sched
            .get("milestone")
            .and_then(|v| v.as_str())
            .and_then(non_empty),
        pinned: sched.get("pinned").and_then(|v| v.as_bool()),
        baseline_start: sched
            .get("baseline_start")
            .and_then(|v| v.as_str())
            .and_then(non_empty),
        baseline_due: sched
            .get("baseline_due")
            .and_then(|v| v.as_str())
            .and_then(non_empty),
    })
}

/// `Some(s)` for a non-empty string, `None` for `""` (the explicit-reset
/// sentinel of the schedule's text fields).
pub(super) fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

#[cfg(test)]
mod review_transition_tests {
    use super::*;

    fn task(labels: &[&str]) -> TaskData {
        serde_json::from_value(serde_json::json!({
            "id": "t1", "title": "T", "labels": labels
        }))
        .unwrap()
    }

    #[test]
    fn a_task_staying_in_review_is_followed_only_when_awaiting_merge_flips() {
        let followed = |was: bool, labels: &[&str]| {
            ReviewTransition::of_update("review", "review", was, &task(labels)).is_some()
        };
        assert!(followed(false, &["awaiting-merge"]));
        assert!(followed(true, &[]));
        assert!(!followed(false, &["ux"]));
        assert!(!followed(true, &["awaiting-merge"]));
        let waiting = task(&["awaiting-merge"]);
        assert!(ReviewTransition::of_update("todo", "todo", false, &waiting).is_none());
    }

    #[test]
    fn a_task_that_cannot_be_read_back_still_counts_as_awaiting_merge() {
        let dir = tempfile::tempdir().unwrap();
        let waiting = task(&["awaiting-merge"]);
        let t = ReviewTransition::of("in_progress", "review", &waiting).unwrap();
        let (item, warnings) = review_task_for(
            dir.path(),
            dir.path(),
            &dir.path().join("tasks"),
            "t1",
            &t,
            None,
        );
        assert!(item.awaiting_merge);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }
}

#[cfg(test)]
mod done_task_overwrite_tests {
    use super::*;
    use serde_json::json;

    fn task(title: &str, notes: Option<&str>) -> TaskData {
        TaskData {
            id: "t467".to_string(),
            title: title.to_string(),
            notes: notes.map(String::from),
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
            extra: HashMap::new(),
        }
    }

    fn warn(status: &str, before: &TaskData, patch: Value, force: bool) -> Vec<String> {
        done_task_overwrite_warnings("t467", status, before, &patch, force)
    }

    #[test]
    fn a_changed_title_or_notes_of_a_finished_task_is_reported_per_field() {
        let before = task("Ship the parser", Some("root cause: prefix grammar"));
        for status in ["done", "review"] {
            let w = warn(status, &before, json!({ "title": "Other" }), false);
            assert_eq!(
                w,
                vec![format!(
                    "Warning [DONE_TASK_OVERWRITE]: Overwriting title of {status} task t467 \
                     (was: \"Ship the parser\"). Use force=true to suppress this warning."
                )]
            );
            let w = warn(status, &before, json!({ "notes": "gone" }), false);
            assert_eq!(w.len(), 1, "{w:?}");
            assert!(
                w[0].starts_with(&format!(
                    "Warning [DONE_TASK_OVERWRITE]: Overwriting notes of {status} task t467"
                )),
                "{w:?}"
            );
            let w = warn(
                status,
                &before,
                json!({ "title": "Other", "notes": "gone" }),
                false,
            );
            assert_eq!(w.len(), 2, "{w:?}");
        }
    }

    #[test]
    fn the_previous_title_is_quoted_with_its_quotes_escaped() {
        let before = task("Fix \"RB2\" 接頭辞", None);
        let w = warn("done", &before, json!({ "title": "Other" }), false);
        assert!(w[0].contains(r#"(was: "Fix \"RB2\" 接頭辞")"#), "{w:?}");
    }

    #[test]
    fn force_other_statuses_and_notes_append_are_silent() {
        let before = task("Ship the parser", Some("kept"));
        let patch = json!({ "title": "Other", "notes": "gone" });
        assert!(warn("done", &before, patch.clone(), true).is_empty());
        for status in ["todo", "in_progress", "blocked", "skipped"] {
            assert!(
                warn(status, &before, patch.clone(), false).is_empty(),
                "{status}"
            );
        }
        assert!(warn("done", &before, json!({ "notes_append": "more" }), false).is_empty());
        assert!(warn("done", &before, json!({ "status": "todo" }), false).is_empty());
    }

    #[test]
    fn an_unchanged_value_or_empty_stored_notes_lose_nothing() {
        let before = task("Ship the parser", Some("kept"));
        let same = json!({ "title": "Ship the parser", "notes": "kept" });
        assert!(warn("done", &before, same, false).is_empty());
        for empty in [None, Some("")] {
            let before = task("Ship the parser", empty);
            assert!(warn("done", &before, json!({ "notes": "first" }), false).is_empty());
        }
        // A non-string title/notes is not applied by the handler either.
        let odd = json!({ "title": 5, "notes": null });
        assert!(warn("done", &before, odd, false).is_empty());
    }

    fn task_with_lists() -> TaskData {
        let mut t = task("Ship the parser", None);
        t.labels = vec!["a".into()];
        t.links = vec!["l".into()];
        t.scope_paths = vec!["src/".into()];
        t.dependencies = vec!["t1".into()];
        t.done_criteria = vec![DoneCriterion {
            item: "x".into(),
            checked: true,
        }];
        t
    }

    #[test]
    fn replacing_a_stored_list_field_is_reported_per_field() {
        let before = task_with_lists();
        let patches = [
            ("done_criteria", json!([{ "item": "x", "checked": false }])),
            ("labels", json!([])),
            ("links", json!(["other"])),
            ("scope_paths", json!(["a", "b"])),
            ("dependencies", json!(["t2"])),
        ];
        for (field, value) in patches {
            let w = warn("review", &before, json!({ field: value }), false);
            assert_eq!(
                w,
                vec![format!(
                    "Warning [DONE_TASK_OVERWRITE]: Overwriting {field} of review task t467. \
                     Use force=true to suppress this warning."
                )]
            );
            assert!(warn("done", &before, json!({ field: [] }), true).is_empty());
            // Of a task still being worked on, only checked criteria are missed.
            let open = warn("todo", &before, json!({ field: [] }), false);
            if field == "done_criteria" {
                assert_eq!(open.len(), 1, "{open:?}");
                assert!(open[0].contains(CHECKED_CRITERION_LOST_CODE), "{open:?}");
            } else {
                assert!(open.is_empty(), "{open:?}");
            }
        }
    }

    /// Labels are added to mark a finished task (`awaiting-merge`): only a
    /// label that goes away is lost.
    #[test]
    fn only_a_removed_label_is_an_overwrite() {
        let mut before = task("Ship the parser", None);
        before.labels = vec!["a".into(), "b".into()];
        for kept in [
            json!(["a", "b", "awaiting-merge"]),
            json!(["new", "b", "a"]),
        ] {
            let w = warn("review", &before, json!({ "labels": kept }), false);
            assert!(w.is_empty(), "{kept}: {w:?}");
        }
        for lost in [json!(["a"]), json!(["a", "c"]), json!([])] {
            let w = warn("done", &before, json!({ "labels": lost }), false);
            assert_eq!(w.len(), 1, "{lost}: {w:?}");
            assert!(w[0].contains("Overwriting labels of done task"), "{w:?}");
        }
    }

    #[test]
    fn unchanged_or_previously_empty_lists_lose_nothing() {
        let before = task_with_lists();
        let same = json!({
            "labels": ["a"],
            "links": ["l"],
            "scope_paths": ["src/"],
            "dependencies": ["t1"],
            "done_criteria": [{ "item": "x", "checked": true }],
        });
        assert!(warn("done", &before, same, false).is_empty());

        let empty = task("Ship the parser", None);
        let fill = json!({
            "labels": ["a"],
            "links": ["l"],
            "scope_paths": ["src/"],
            "dependencies": ["t1"],
            "done_criteria": [{ "item": "x" }],
        });
        assert!(warn("done", &empty, fill, false).is_empty());
    }
}

#[cfg(test)]
mod lease_tests {
    use super::*;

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
            schedule: None,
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
    fn handle_update_extends_lease_when_agent_id_matches_lock_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        let task_dir = tasks_dir.join("t1-test");
        make_todo_task(&task_dir, "t1");

        crate::storage::tasks::claim_task(&task_dir, "agent-1", "session-1", 1800, tmp.path())
            .unwrap();
        let (before, _) = read_task(&task_dir).unwrap().unwrap();
        let expires_before = before.lock.as_ref().unwrap().lease_expires_at.clone();

        // Simulate time passing by asserting the update handler recomputes a
        // fresh `now + ttl` expiry (a later timestamp) rather than merely
        // preserving the same value.
        std::thread::sleep(std::time::Duration::from_millis(1100));

        handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "notes": "still working" }),
            false,
            Some("agent-1"),
            None,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        let (after, _) = read_task(&task_dir).unwrap().unwrap();
        let lock = after.lock.expect("lock should still be present");
        assert_eq!(lock.agent_id, "agent-1");
        assert!(
            lock.lease_expires_at > expires_before,
            "lease should have been extended: before={expires_before} after={}",
            lock.lease_expires_at
        );
    }

    #[test]
    fn handle_update_does_not_extend_lease_for_different_agent() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        let task_dir = tasks_dir.join("t1-test");
        make_todo_task(&task_dir, "t1");

        crate::storage::tasks::claim_task(&task_dir, "agent-1", "session-1", 1800, tmp.path())
            .unwrap();
        let (before, _) = read_task(&task_dir).unwrap().unwrap();
        let expires_before = before.lock.as_ref().unwrap().lease_expires_at.clone();

        handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "notes": "someone else editing" }),
            false,
            Some("agent-2"),
            None,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        let (after, _) = read_task(&task_dir).unwrap().unwrap();
        let lock = after.lock.expect("lock should still be present");
        assert_eq!(lock.agent_id, "agent-1");
        assert_eq!(lock.lease_expires_at, expires_before);
    }

    #[test]
    fn handle_update_by_non_owning_agent_includes_advisory_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        let task_dir = tasks_dir.join("t1-test");
        make_todo_task(&task_dir, "t1");

        crate::storage::tasks::claim_task(&task_dir, "agent-1", "session-1", 1800, tmp.path())
            .unwrap();

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "notes": "someone else editing" }),
            false,
            Some("agent-2"),
            None,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        assert!(
            result.contains("Advisory") && result.contains("t1") && result.contains("agent-1"),
            "expected advisory warning naming the claiming agent, got: {result}"
        );

        // The update must still be applied (advisory, not a rejection).
        let (after, _) = read_task(&task_dir).unwrap().unwrap();
        assert_eq!(after.notes.as_deref(), Some("someone else editing"));
    }

    #[test]
    fn handle_update_by_owning_agent_has_no_advisory_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        let task_dir = tasks_dir.join("t1-test");
        make_todo_task(&task_dir, "t1");

        crate::storage::tasks::claim_task(&task_dir, "agent-1", "session-1", 1800, tmp.path())
            .unwrap();

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "notes": "still working" }),
            false,
            Some("agent-1"),
            None,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        assert!(
            !result.contains("Advisory"),
            "owner's own update should not carry an advisory warning: {result}"
        );
    }

    #[test]
    fn handle_update_on_unclaimed_task_has_no_advisory_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        let task_dir = tasks_dir.join("t1-test");
        make_todo_task(&task_dir, "t1");

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "notes": "no lock here" }),
            false,
            Some("agent-2"),
            None,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        assert!(!result.contains("Advisory"), "got: {result}");
    }

    #[test]
    fn handle_update_to_done_clears_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        let task_dir = tasks_dir.join("t1-test");
        make_todo_task(&task_dir, "t1");

        crate::storage::tasks::claim_task(&task_dir, "agent-1", "session-1", 1800, tmp.path())
            .unwrap();

        handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "done" }),
            false,
            Some("agent-1"),
            None,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        let (after, status) = read_task(&task_dir).unwrap().unwrap();
        assert!(after.lock.is_none());
        assert_eq!(status, "done");
    }

    #[test]
    fn handle_update_to_done_records_task_released_event() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        let task_dir = tasks_dir.join("t1-test");
        make_todo_task(&task_dir, "t1");

        crate::storage::tasks::claim_task(&task_dir, "agent-1", "session-1", 1800, tmp.path())
            .unwrap();

        handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "done" }),
            false,
            Some("agent-1"),
            None,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        let events_path = tmp.path().join("events.jsonl");
        let content = std::fs::read_to_string(&events_path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        // Lines 0-1: task.claimed and task.status_changed (from claim_task
        // above). Line 2: task.released (from this done transition). Line 3:
        // task.status_changed (in_progress -> done, FR-502).
        assert_eq!(lines.len(), 4);
        let released: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(released["event"], "task.released");
        assert_eq!(released["task_id"], "t1");
        assert_eq!(released["agent_id"], "agent-1");
        let changed: serde_json::Value = serde_json::from_str(lines[3]).unwrap();
        assert_eq!(changed["event"], "task.status_changed");
        assert_eq!(changed["agent_id"], "agent-1");
        let detail: serde_json::Value =
            serde_json::from_str(changed["detail"].as_str().unwrap()).unwrap();
        assert_eq!(
            detail,
            serde_json::json!({ "from": "in_progress", "to": "done" })
        );
    }

    /// `handle_update`'s read-modify-write cycle must be flock-protected: a
    /// concurrent `handoff_update_task` (notes change) and `claim_task`
    /// racing on the same task must not lose either write. Without flock,
    /// the two read-modify-write cycles can interleave and one write clobbers
    /// the other's on-disk state.
    ///
    /// Every call unwraps (t374, no retry/`let _ =` swallowing): before the
    /// fix, `claim_task`/`release_task`'s status-rename (`change_status`)
    /// could transiently make `read_task` observe zero files for the task —
    /// a list-then-open TOCTOU in `find_task_file`/`read_task` — surfacing
    /// as a spurious "Task not found" here. `read_task`'s bounded retry
    /// (`TASK_FILE_READ_RETRIES`, src/storage/tasks.rs) closes that window,
    /// so this must now pass deterministically.
    #[test]
    fn concurrent_update_and_claim_do_not_lose_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        let task_dir = tasks_dir.join("t1-test");
        make_todo_task(&task_dir, "t1");

        let tmp_path = tmp.path().to_path_buf();
        let tasks_dir_a = tasks_dir.clone();
        let tasks_dir_b = tasks_dir.clone();

        let handle_a = std::thread::spawn(move || {
            for _ in 0..25 {
                handle_update(
                    &tasks_dir_a,
                    "t1",
                    &serde_json::json!({ "notes": "concurrent notes update" }),
                    false,
                    Some("agent-updater"),
                    None,
                    &tmp_path,
                    &tmp_path,
                    "warn",
                    false,
                    &mut None,
                )
                .unwrap();
            }
        });

        let tmp_path_b = tmp.path().to_path_buf();
        let handle_b = std::thread::spawn(move || {
            for _ in 0..25 {
                let task_dir = tasks_dir_b.join("t1-test");
                crate::storage::tasks::claim_task(
                    &task_dir,
                    "agent-1",
                    "session-1",
                    1800,
                    &tmp_path_b,
                )
                .unwrap();
                crate::storage::tasks::release_task_checked(
                    &task_dir,
                    "agent-1",
                    "todo",
                    &tmp_path_b,
                    |_, _| Ok(()),
                )
                .unwrap();
            }
        });

        handle_a.join().unwrap();
        handle_b.join().unwrap();

        // The task file must still be readable and internally consistent
        // (proves no write was interrupted mid-flight and left corrupt JSON,
        // and no in-flight update was silently dropped).
        let (data, status) = read_task(&task_dir).unwrap().unwrap();
        assert_eq!(data.notes.as_deref(), Some("concurrent notes update"));
        assert!(status == "todo" || status == "in_progress");
    }

    // --- t390.4: DANGLING_DEPENDENCY warning ---

    #[test]
    fn handle_update_warns_on_dangling_dependency() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        make_todo_task(&tasks_dir.join("t1-test"), "t1");

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "dependencies": ["t99"] }),
            false,
            None,
            None,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        assert!(
            result.contains("DANGLING_DEPENDENCY") && result.contains("t99"),
            "expected dangling dependency warning, got: {result}"
        );
        // Warning only: the dependency is still saved.
        let (after, _) = read_task(&tasks_dir.join("t1-test")).unwrap().unwrap();
        assert_eq!(after.dependencies, vec!["t99".to_string()]);
    }

    #[test]
    fn handle_update_no_dangling_warning_for_existing_dependency() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        make_todo_task(&tasks_dir.join("t1-test"), "t1");
        make_todo_task(&tasks_dir.join("t2-test"), "t2");

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "dependencies": ["t2"] }),
            false,
            None,
            None,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        assert!(!result.contains("DANGLING_DEPENDENCY"), "{result}");
    }

    #[test]
    fn handle_update_cycle_still_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        make_todo_task(&tasks_dir.join("t1-test"), "t1");
        make_todo_task(&tasks_dir.join("t2-test"), "t2");
        handle_update(
            &tasks_dir,
            "t2",
            &serde_json::json!({ "dependencies": ["t1"] }),
            false,
            None,
            None,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        let err = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "dependencies": ["t2"] }),
            false,
            None,
            None,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("Circular dependency"), "{err}");
    }

    #[test]
    fn handle_create_warns_on_dangling_dependency() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();

        let (_id, msg) = handle_create(
            &tasks_dir,
            "New",
            &serde_json::json!({ "title": "New", "dependencies": ["t99"] }),
            &serde_json::json!({}),
            false,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut CallReads::default(),
            None,
        )
        .unwrap();

        assert!(
            msg.contains("DANGLING_DEPENDENCY") && msg.contains("t99"),
            "{msg}"
        );
    }

    #[test]
    fn handle_upsert_create_warns_on_dangling_dependency() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();

        let msg = handle_upsert_create(
            lock_task_creation(&tasks_dir).unwrap(),
            &tasks_dir,
            "t5",
            &serde_json::json!({ "title": "New", "dependencies": ["t99"] }),
            &serde_json::json!({}),
            false,
            tmp.path(),
            tmp.path(),
            "warn",
            false,
            &mut CallReads::default(),
            None,
        )
        .unwrap();

        assert!(
            msg.contains("DANGLING_DEPENDENCY") && msg.contains("t99"),
            "{msg}"
        );
    }
}

/// Guards the production call site (not just `apply_requirement_links`
/// itself): a `requirement_ids` diff that both adds and removes stable_ids
/// must reach the task file through exactly one read-modify-write
/// (t370.3 review round 2). Fails if `apply_requirement_ids_diff` is ever
/// reverted to separate add-only / remove-only passes.
#[cfg(test)]
mod requirement_ids_diff_tests {
    use super::*;
    use crate::storage::docs::{write_doc, DocMetadata, SubItem, Verification, VerificationItem};

    fn make_req_doc(
        handoff: &std::path::Path,
        doc_id: &str,
        stable_id: &str,
        task_ids: Vec<String>,
    ) {
        let now = Utc::now().to_rfc3339();
        let mut doc = DocMetadata::new(
            doc_id.to_string(),
            doc_id.to_string(),
            "Req".to_string(),
            "spec".to_string(),
            now.clone(),
        );
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: now.clone(),
            updated_at: now,
            items: vec![VerificationItem {
                fragment_seq: Some(1),
                heading: "Section 1".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "section".to_string(),
                sub_items: vec![SubItem {
                    index: 0,
                    description: "req".to_string(),
                    stable_id: Some(stable_id.to_string()),
                    task_ids,
                    ..Default::default()
                }],
                label: None,
            }],
        });
        write_doc(handoff, &doc).unwrap();
    }

    #[test]
    fn swap_diff_writes_task_file_exactly_once() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        make_req_doc(&handoff, "doc-a", "REQ-A", Vec::new());
        make_req_doc(&handoff, "doc-b", "REQ-B", vec!["t1".to_string()]);

        let task_dir = handoff.join("tasks").join("t1");
        std::fs::create_dir_all(&task_dir).unwrap();
        let existing = vec![TaskLink {
            target: "doc-b".to_string(),
            link_type: "requirement".to_string(),
            label: Some("REQ-B".to_string()),
            ..Default::default()
        }];
        let data = TaskData {
            id: "t1".to_string(),
            title: "Test".to_string(),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links: existing.clone(),
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();
        let writes_before = crate::storage::tasks::task_file_write_count(&task_dir);

        let mut msg = String::new();
        let change = plan_requirement_change(
            &handoff,
            &serde_json::json!({ "requirement_ids": ["REQ-A"] }),
            &existing,
            &mut None,
        )
        .unwrap()
        .expect("requirement_ids given");
        apply_requirement_ids_diff(&handoff, "t1", None, change, &mut msg).unwrap();

        assert_eq!(
            crate::storage::tasks::task_file_write_count(&task_dir) - writes_before,
            1,
            "add+remove diff must be applied in one task read-modify-write; msg={msg}"
        );
        let (after, _) = read_task(&task_dir).unwrap().unwrap();
        let labels: Vec<_> = after
            .task_links
            .iter()
            .filter(|l| l.link_type == "requirement")
            .filter_map(|l| l.label.as_deref())
            .collect();
        assert_eq!(labels, vec!["REQ-A"]);
    }
}

/// P-M7 (wiki/240-performance-design.md §3 C8, §4): `handle_update` must
/// release the task's flock *before* running `propagate_dev_stage_for_task`
/// (a separate, self-contained document read-modify-write that never
/// touches the task's own file), rather than holding the task's flock
/// across it. Round-2 review NIT: this invariant had no dedicated
/// deterministic concurrency test.
#[cfg(test)]
mod flock_released_before_propagate_tests {
    use super::*;
    use crate::storage::docs::{write_doc, DocMetadata, SubItem, Verification, VerificationItem};
    use fs2::FileExt;

    /// Writes `count` small requirement documents (`doc-0`..`doc-{count-1}`),
    /// each with one `SubItem`; `doc-0`'s `REQ-0` is linked to the test's task.
    fn make_req_docs(handoff: &std::path::Path, count: usize) {
        for i in 0..count {
            let now = Utc::now().to_rfc3339();
            let doc_id = format!("doc-{i}");
            let mut doc = DocMetadata::new(
                doc_id.clone(),
                doc_id.clone(),
                "Req".to_string(),
                "spec".to_string(),
                now.clone(),
            );
            doc.verification = Some(Verification {
                status: "pending".to_string(),
                created_at: now.clone(),
                updated_at: now,
                items: vec![VerificationItem {
                    fragment_seq: None,
                    heading: "Req".to_string(),
                    status: "pending".to_string(),
                    impl_refs: Vec::new(),
                    test_refs: Vec::new(),
                    reviewer: None,
                    verified_at: None,
                    notes: String::new(),
                    content_hash_at_verify: None,
                    category: "requirement".to_string(),
                    sub_items: vec![SubItem {
                        index: 0,
                        description: "req".to_string(),
                        stable_id: Some(format!("REQ-{i}")),
                        task_ids: if i == 0 {
                            vec!["t1".to_string()]
                        } else {
                            Vec::new()
                        },
                        dev_stage: Some("not_started".to_string()),
                        ..Default::default()
                    }],
                    label: Some("reqs".to_string()),
                }],
            });
            write_doc(handoff, &doc).unwrap();
        }
    }

    fn read_req0_dev_stage(handoff: &std::path::Path) -> Option<String> {
        let doc = crate::storage::docs::read_doc(handoff, "doc-0")
            .unwrap()
            .unwrap();
        doc.verification.unwrap().items[0].sub_items[0]
            .dev_stage
            .clone()
    }

    /// The test holds the documents lock, which the propagation needs, so the
    /// call stops exactly between its task write and its propagation. The task
    /// lock must be free there: were it held across the propagation, nobody
    /// could take it before the documents lock is let go.
    #[test]
    fn propagate_dev_stage_runs_after_task_flock_is_released() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        let tasks_dir = handoff.join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::create_dir_all(handoff.join("docs")).unwrap();

        make_req_docs(&handoff, 1);
        assert_eq!(
            read_req0_dev_stage(&handoff),
            Some("not_started".to_string())
        );

        let task_dir = tasks_dir.join("t1-test");
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: "t1".to_string(),
            title: "Test".to_string(),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links: vec![TaskLink {
                target: "doc-0".to_string(),
                link_type: "requirement".to_string(),
                label: Some("REQ-0".to_string()),
                ..Default::default()
            }],
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();

        let docs_lock = crate::storage::docs::lock_documents(&handoff).unwrap();
        let worker_tasks_dir = tasks_dir.clone();
        let worker_handoff = handoff.clone();
        let worker = std::thread::spawn(move || {
            handle_update(
                &worker_tasks_dir,
                "t1",
                &serde_json::json!({ "status": "in_progress" }),
                false,
                None,
                None,
                &worker_handoff,
                &worker_handoff,
                "warn",
                false,
                &mut None,
            )
        });

        // Below the 120 s (in tests) after which the propagation gives up on its lock.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(100);
        loop {
            let probe = open_lock_file(&task_dir).unwrap();
            let free = probe.try_lock_exclusive().is_ok();
            let written = task_dir.join("_task.in_progress.json").exists()
                && !task_dir.join("_task.todo.json").exists();
            drop(probe);
            if free && written {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the task lock is held while the propagation waits (written: {written})"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            read_req0_dev_stage(&handoff),
            Some("not_started".to_string()),
            "the propagation has not run yet"
        );
        drop(docs_lock);
        worker.join().unwrap().unwrap();

        // And propagate did genuinely run (not skipped): the linked
        // SubItem's dev_stage reflects the "in_progress" status change.
        assert_eq!(
            read_req0_dev_stage(&handoff),
            Some("in_progress".to_string())
        );
    }
}

/// Round-3 rework (review round 2 MAJOR): `requirement_ids` is a
/// REPLACE-the-set operation over `TaskData.task_links` (D3, the source of
/// truth) — two concurrent `handoff_update_task(task.requirement_ids)` calls
/// on the same task must not each diff against the same stale pre-lock
/// snapshot, or one side's add/remove is silently lost (see
/// `handle_update`'s doc comment on why the diff+apply now runs *inside* the
/// flock whenever `requirement_ids` is present, unlike a `status`-only call).
#[cfg(test)]
mod concurrent_requirement_ids_tests {
    use super::*;
    use crate::storage::docs::{write_doc, DocMetadata, SubItem, Verification, VerificationItem};
    use fs2::FileExt;

    /// Writes `count` small requirement documents (`doc-0`..`doc-{count-1}`),
    /// each with one `SubItem` (`REQ-0`..`REQ-{count-1}`). Only `REQ-0` starts
    /// linked to the test's task — the padding gives
    /// `apply_requirement_links`'s `DocSet::load` (a full `read_all_docs`
    /// pass) enough real work to take measurably longer than the task's own
    /// single-file read-modify-write, the same asymmetry
    /// `flock_released_before_propagate_tests` relies on to make the ordering
    /// deterministic rather than sleep-based luck.
    fn make_req_docs(handoff: &std::path::Path, count: usize) {
        for i in 0..count {
            let now = Utc::now().to_rfc3339();
            let doc_id = format!("doc-{i}");
            let mut doc = DocMetadata::new(
                doc_id.clone(),
                doc_id.clone(),
                "Req".to_string(),
                "spec".to_string(),
                now.clone(),
            );
            doc.verification = Some(Verification {
                status: "pending".to_string(),
                created_at: now.clone(),
                updated_at: now,
                items: vec![VerificationItem {
                    fragment_seq: None,
                    heading: "Req".to_string(),
                    status: "pending".to_string(),
                    impl_refs: Vec::new(),
                    test_refs: Vec::new(),
                    reviewer: None,
                    verified_at: None,
                    notes: String::new(),
                    content_hash_at_verify: None,
                    category: "requirement".to_string(),
                    sub_items: vec![SubItem {
                        index: 0,
                        description: "req".to_string(),
                        stable_id: Some(format!("REQ-{i}")),
                        task_ids: if i == 0 {
                            vec!["t1".to_string()]
                        } else {
                            Vec::new()
                        },
                        ..Default::default()
                    }],
                    label: Some("reqs".to_string()),
                }],
            });
            write_doc(handoff, &doc).unwrap();
        }
    }

    fn requirement_labels(links: &[TaskLink]) -> std::collections::HashSet<String> {
        links
            .iter()
            .filter(|l| l.link_type == "requirement")
            .filter_map(|l| l.label.clone())
            .collect()
    }

    fn task_ids_for(handoff: &std::path::Path, doc_id: &str) -> Vec<String> {
        crate::storage::docs::read_doc(handoff, doc_id)
            .unwrap()
            .unwrap()
            .verification
            .unwrap()
            .items[0]
            .sub_items[0]
            .task_ids
            .clone()
    }

    /// Deterministic interleaving (same trick as
    /// `flock_released_before_propagate_tests`): main pre-locks the task's
    /// flock so worker (adds `REQ-1`, keeping `REQ-0`) is the sole contender
    /// when it tries to acquire it; once main confirms worker holds it, it
    /// spawns waiter (removes everything), which blocks on its own
    /// `lock_exclusive()`. If the diff+apply for worker's `requirement_ids`
    /// update ran *outside* worker's flock (the bug this test guards
    /// against), waiter could run its own whole call — reading a stale
    /// `existing_task_links` snapshot that doesn't yet reflect worker's
    /// still-in-flight add of `REQ-1` — concurrently with worker's own apply.
    /// Both add/remove operations would then land additively on the task
    /// file (each protected only by `read_modify_write_task`'s per-write
    /// optimistic retry), yielding `{REQ-1}`: worker's add survives, waiter's
    /// remove of `REQ-0` also survives, but neither genuine serial order
    /// (`{}` for worker-then-waiter, or `{REQ-0,REQ-1}` for
    /// waiter-then-worker) produces that — a lost update relative to the
    /// tool's documented REPLACE-the-set semantics. With the diff+apply
    /// inside the flock, waiter cannot even start its own read until
    /// worker's entire call (including the add) has committed, so the
    /// observed outcome must be one of the two genuine serial results.
    ///
    /// Both `handle_update` calls below unwrap directly (t374): this used to
    /// go through a `call_update_retrying` helper that retried up to 200
    /// times to paper over `handle_update_locked`'s remove-then-write
    /// "Task not found" flake (waiter's own `find_task_dir_by_id`, run
    /// before it acquires the flock, could race worker's file-absent
    /// window). Now that `handle_update_locked` never removes the file
    /// without a replacement already written, and `read_task` retries the
    /// underlying list-then-open TOCTOU, this passes deterministically
    /// without a retry helper.
    #[test]
    fn concurrent_requirement_ids_updates_do_not_lose_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        let tasks_dir = handoff.join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::create_dir_all(handoff.join("docs")).unwrap();

        make_req_docs(&handoff, 40);

        let task_dir = tasks_dir.join("t1-test");
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: "t1".to_string(),
            title: "Test".to_string(),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links: vec![TaskLink {
                target: "doc-0".to_string(),
                link_type: "requirement".to_string(),
                label: Some("REQ-0".to_string()),
                ..Default::default()
            }],
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();

        // Main pre-locks so the worker below is the sole contender once it
        // tries to acquire the same flock.
        let pre_lock = open_lock_file(&task_dir).unwrap();
        pre_lock.lock_exclusive().unwrap();

        let worker_tasks_dir = tasks_dir.clone();
        let worker_handoff = handoff.clone();
        let worker = std::thread::spawn(move || {
            handle_update(
                &worker_tasks_dir,
                "t1",
                &serde_json::json!({ "requirement_ids": ["REQ-0", "REQ-1"] }),
                false,
                None,
                None,
                &worker_handoff,
                &worker_handoff,
                "warn",
                false,
                &mut None,
            )
            .unwrap()
        });

        // Release the pre-lock — the worker now acquires it.
        FileExt::unlock(&pre_lock).unwrap();

        // Bounded polling confirms *that* the worker holds the flock before
        // the waiter is spawned, guaranteeing worker-then-waiter ordering.
        let confirm_deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            let probe = open_lock_file(&task_dir).unwrap();
            if probe.try_lock_exclusive().is_err() {
                break;
            }
            FileExt::unlock(&probe).unwrap();
            assert!(
                std::time::Instant::now() < confirm_deadline,
                "worker never acquired the task flock after main released its pre-lock"
            );
            std::thread::yield_now();
        }

        let waiter_tasks_dir = tasks_dir.clone();
        let waiter_handoff = handoff.clone();
        let waiter = std::thread::spawn(move || {
            handle_update(
                &waiter_tasks_dir,
                "t1",
                &serde_json::json!({ "requirement_ids": [] }),
                false,
                None,
                None,
                &waiter_handoff,
                &waiter_handoff,
                "warn",
                false,
                &mut None,
            )
            .unwrap()
        });

        worker.join().unwrap();
        waiter.join().unwrap();

        let (after, _) = read_task(&task_dir).unwrap().unwrap();
        let final_labels = requirement_labels(&after.task_links);

        let empty: std::collections::HashSet<String> = std::collections::HashSet::new();
        let both: std::collections::HashSet<String> =
            ["REQ-0", "REQ-1"].iter().map(|s| s.to_string()).collect();

        assert!(
            final_labels == empty || final_labels == both,
            "final task_links must equal one of the two serial outcomes ({{}} or \
             {{REQ-0,REQ-1}}), got {final_labels:?} — indicates a lost update from diffing \
             against a stale pre-lock snapshot"
        );

        // SubItem.task_ids on both documents must mirror the winning outcome.
        let req0_task_ids = task_ids_for(&handoff, "doc-0");
        let req1_task_ids = task_ids_for(&handoff, "doc-1");
        if final_labels == empty {
            assert!(
                !req0_task_ids.contains(&"t1".to_string()),
                "REQ-0 task_ids={req0_task_ids:?}"
            );
            assert!(
                !req1_task_ids.contains(&"t1".to_string()),
                "REQ-1 task_ids={req1_task_ids:?}"
            );
        } else {
            assert!(
                req0_task_ids.contains(&"t1".to_string()),
                "REQ-0 task_ids={req0_task_ids:?}"
            );
            assert!(
                req1_task_ids.contains(&"t1".to_string()),
                "REQ-1 task_ids={req1_task_ids:?}"
            );
        }
    }
}

/// M2-13 (wiki/260-vmodel-m2-design.md §3.4, t360.20.13): `update_task`'s
/// done guard on a `review`/`done` transition. These call `handle_update`
/// directly with an explicit `done_guard` argument (mirroring every other
/// test module in this file) rather than going through `handle()`'s own
/// `config.toml` read — that config-wiring (and the `[trace] done_guard`
/// default/invalid-value fallback) is covered by the real-binary E2E
/// (`tests/update_task_done_guard_e2e.rs`).
#[cfg(test)]
mod done_guard_tests {
    use super::*;
    use crate::storage::docs::{write_doc, DocMetadata, SubItem, Verification, VerificationItem};

    fn make_layer_doc(handoff: &std::path::Path, doc_id: &str, layer: &str, sub: SubItem) {
        let now = Utc::now().to_rfc3339();
        let mut doc = DocMetadata::new(
            doc_id.to_string(),
            doc_id.to_string(),
            "Doc".to_string(),
            "spec".to_string(),
            now.clone(),
        );
        doc.layer = Some(layer.to_string());
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: now.clone(),
            updated_at: now,
            items: vec![VerificationItem {
                fragment_seq: Some(1),
                heading: "Section 1".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "section".to_string(),
                sub_items: vec![sub],
                label: None,
            }],
        });
        write_doc(handoff, &doc).unwrap();
    }

    fn make_task_with_requirement_link(
        task_dir: &std::path::Path,
        id: &str,
        status: &str,
        requirement_stable_id: &str,
    ) {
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
            task_links: vec![TaskLink {
                target: requirement_stable_id.to_string(),
                link_type: "requirement".to_string(),
                label: Some(requirement_stable_id.to_string()),
                role: None,
                baseline_hash: None,
            }],
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: HashMap::new(),
        };
        write_task(task_dir, status, &data).unwrap();
    }

    /// Sets up a project with a `todo` task `t1` `implements`-linked to
    /// `REQ-001` (doc "req-doc", layer "requirement"), whose only verifier
    /// `AT-001` (doc "at-doc", layer "acceptance") has no recorded run
    /// result — a `not_run` blocker, the simplest non-empty case.
    fn setup_project_with_one_not_run_blocker(
    ) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        make_layer_doc(
            &handoff,
            "req-doc",
            "requirement",
            SubItem {
                index: 0,
                description: "req".to_string(),
                stable_id: Some("REQ-001".to_string()),
                ..Default::default()
            },
        );
        make_layer_doc(
            &handoff,
            "at-doc",
            "acceptance",
            SubItem {
                index: 0,
                description: "verify".to_string(),
                stable_id: Some("AT-001".to_string()),
                verifies: vec!["REQ-001".to_string()],
                ..Default::default()
            },
        );
        let tasks_dir = handoff.join("tasks");
        let task_dir = tasks_dir.join("t1");
        make_task_with_requirement_link(&task_dir, "t1", "todo", "REQ-001");
        (tmp, tasks_dir, handoff)
    }

    /// Sets up a project with a `todo` task `t1` `implements`-linked to
    /// `REQ-001` (doc "req-doc", layer "requirement") whose `approval` is
    /// `"draft"` (the default when unset) and which is otherwise fully
    /// verified (`AT-001` passing) — isolating the `approval_blocker`
    /// category (M3-04, §3.3) from every other blocker kind.
    fn setup_project_with_one_approval_draft_blocker(
    ) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        make_layer_doc(
            &handoff,
            "req-doc",
            "requirement",
            SubItem {
                index: 0,
                description: "req".to_string(),
                stable_id: Some("REQ-001".to_string()),
                ..Default::default()
            },
        );
        let tasks_dir = handoff.join("tasks");
        let task_dir = tasks_dir.join("t1");
        make_task_with_requirement_link(&task_dir, "t1", "todo", "REQ-001");
        (tmp, tasks_dir, handoff)
    }

    #[test]
    fn warn_mode_appends_blocker_message_but_still_applies_the_transition() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_not_run_blocker();

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        assert!(
            result.contains("done_guard") && result.contains("not_run=1"),
            "expected a done_guard warning naming the not_run blocker, got: {result}"
        );
        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "review", "warn mode must not block the transition");
    }

    #[test]
    fn warn_mode_reports_a_draft_approval_blocker() {
        // M3-04 (§3.3): `[trace] done_guard = "warn"` must surface
        // `approval_draft` in its blocker message, the same way it already
        // does for `not_run`/`failing`/etc.
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_approval_draft_blocker();

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        assert!(
            result.contains("done_guard") && result.contains("approval_draft=1"),
            "expected a done_guard warning naming the approval_draft blocker, got: {result}"
        );
        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "review", "warn mode must not block the transition");
    }

    #[test]
    fn block_mode_rejects_on_a_draft_approval_blocker() {
        // M3-04 (§3.3): `[trace] done_guard = "block"` must reject a
        // review/done transition when the only outstanding blocker is a
        // draft-approval linked item, not just the M2-13 blocker kinds.
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_approval_draft_blocker();

        let err = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "block",
            false,
            &mut None,
        )
        .unwrap_err();

        assert!(
            err.to_string().contains("done_guard") && err.to_string().contains("approval_draft=1"),
            "expected a done_guard rejection naming the approval_draft blocker, got: {err}"
        );
        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "todo");
    }

    #[test]
    fn off_mode_ignores_a_draft_approval_blocker() {
        // §3.3: "`[trace] done_guard` が `warn` / `block` のときのみ有効" —
        // `off` must neither warn nor block on an `approval_draft` blocker.
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_approval_draft_blocker();

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "off",
            false,
            &mut None,
        )
        .unwrap();

        assert!(!result.contains("done_guard"), "{result}");
        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "review");
    }

    #[test]
    fn warn_mode_is_silent_when_there_are_no_blockers() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        // REQ-001 has no verifier at all and is not implicitly verified —
        // but also no `task` suspect (no baseline_hash set at all) and no
        // verifier to be not_run/failing/blocked, so `compute_task_views`
        // reports zero blockers (an unverified item is a `gap`, not a
        // `tasks[].blockers` concern, per §3.4's own scope).
        make_layer_doc(
            &handoff,
            "req-doc",
            "requirement",
            SubItem {
                index: 0,
                description: "req".to_string(),
                stable_id: Some("REQ-001".to_string()),
                // M3-04 (§3.3): a default (`approval: None`) item reads as
                // `draft`, which is now itself an `approval_blocker` — give
                // it `approved` so this fixture's "zero blockers" intent
                // (the not_run/failing/blocked/reverify/suspect scope this
                // test predates) still holds under the new approval check.
                approval: Some("approved".to_string()),
                ..Default::default()
            },
        );
        let tasks_dir = handoff.join("tasks");
        let task_dir = tasks_dir.join("t1");
        make_task_with_requirement_link(&task_dir, "t1", "todo", "REQ-001");

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "warn",
            false,
            &mut None,
        )
        .unwrap();

        assert!(
            !result.contains("done_guard"),
            "expected no done_guard warning when there are no blockers, got: {result}"
        );
    }

    #[test]
    fn block_mode_rejects_the_transition_when_a_blocker_remains() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_not_run_blocker();

        let err = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "block",
            false,
            &mut None,
        )
        .unwrap_err();

        assert!(
            err.to_string().contains("done_guard") && err.to_string().contains("force"),
            "expected a done_guard rejection mentioning force, got: {err}"
        );
        // Nothing written: the task must still be in its original status.
        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "todo");
    }

    #[test]
    fn block_mode_with_force_true_applies_the_transition_anyway() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_not_run_blocker();

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "block",
            true,
            &mut None,
        )
        .unwrap();
        assert!(result.contains("Updated task t1"));

        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "review");
    }

    #[test]
    fn off_mode_neither_warns_nor_blocks() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_not_run_blocker();

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "off",
            false,
            &mut None,
        )
        .unwrap();

        assert!(
            !result.contains("done_guard"),
            "off mode must never emit a done_guard warning, got: {result}"
        );
        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "review");
    }

    /// Review round 1: in the combined `status` + `requirement_ids` path the
    /// write commits before `warn` mode computes its advisory; a failure to
    /// compute it (here: an unreadable run file) must surface as a warning
    /// on a successful response, not as an error for a call whose write
    /// already landed.
    #[test]
    fn warn_mode_check_failure_after_a_committed_combined_write_is_a_warning_not_an_error() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_not_run_blocker();
        make_layer_doc(
            &handoff,
            "req-doc-2",
            "requirement",
            SubItem {
                index: 0,
                description: "req2".to_string(),
                stable_id: Some("REQ-002".to_string()),
                ..Default::default()
            },
        );
        std::fs::create_dir_all(handoff.join("runs")).unwrap();
        std::fs::write(handoff.join("runs").join("run-broken.json"), "not json").unwrap();

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({
                "status": "review",
                "requirement_ids": ["REQ-001", "REQ-002"]
            }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "warn",
            false,
            &mut None,
        )
        .expect("the write committed; the advisory failure must not become an error");

        assert!(
            result.contains("done_guard check failed"),
            "expected the advisory failure to be reported as a warning, got: {result}"
        );
        let (data, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "review");
        assert!(data
            .task_links
            .iter()
            .any(|l| l.label.as_deref() == Some("REQ-002")));
    }

    #[test]
    fn task_with_no_requirement_links_is_unaffected_even_in_block_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        let tasks_dir = handoff.join("tasks");
        let task_dir = tasks_dir.join("t1");
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: "t1".to_string(),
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
            extra: HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "block",
            false,
            &mut None,
        )
        .unwrap();

        assert!(!result.contains("done_guard"));
        let (_, status) = read_task(&task_dir).unwrap().unwrap();
        assert_eq!(status, "review");
    }

    /// Like `setup_project_with_one_not_run_blocker`, but `t1` starts with no
    /// requirement links at all — for
    /// `block_mode_rejects_when_the_same_call_adds_a_blocking_link`, which
    /// adds the link via `requirement_ids` in the very call that also
    /// transitions `status` (review round 2 MAJOR: `block` must gate on this
    /// call's own post-diff link set, not the pre-diff empty one).
    fn setup_project_with_blocker_doc_but_task_unlinked(
    ) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        make_layer_doc(
            &handoff,
            "req-doc",
            "requirement",
            SubItem {
                index: 0,
                description: "req".to_string(),
                stable_id: Some("REQ-001".to_string()),
                ..Default::default()
            },
        );
        make_layer_doc(
            &handoff,
            "at-doc",
            "acceptance",
            SubItem {
                index: 0,
                description: "verify".to_string(),
                stable_id: Some("AT-001".to_string()),
                verifies: vec!["REQ-001".to_string()],
                ..Default::default()
            },
        );
        let tasks_dir = handoff.join("tasks");
        let task_dir = tasks_dir.join("t1");
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: "t1".to_string(),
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
            extra: HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();
        (tmp, tasks_dir, handoff)
    }

    /// Review round 2 MAJOR rework (a): `block` mode's pre-check used to gate
    /// on the task's *pre*-diff `task_links` even when the same call also
    /// carried `requirement_ids` — a call that both links a blocking
    /// requirement and transitions to `review` in one request wrongly
    /// passed, because the pre-diff set (empty, here) had nothing to block
    /// on. The fix projects the post-diff set before deciding.
    #[test]
    fn block_mode_rejects_when_the_same_call_adds_a_blocking_link() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_blocker_doc_but_task_unlinked();

        let err = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({
                "status": "review",
                "requirement_ids": ["REQ-001"]
            }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "block",
            false,
            &mut None,
        )
        .unwrap_err();

        assert!(
            err.to_string().contains("done_guard") && err.to_string().contains("force"),
            "expected a done_guard rejection mentioning force, got: {err}"
        );
        // Nothing written: neither the status transition nor the new link.
        let (data, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "todo");
        assert!(
            data.task_links.is_empty(),
            "a rejected call must not have added the link either: {:?}",
            data.task_links
        );
    }

    /// Review round 2 MAJOR rework (b): the mirror image of (a) — a call
    /// that *removes* the task's only blocking link in the same request that
    /// transitions `status` must be judged on the resulting (empty) set, not
    /// the pre-diff set that still had the blocker. Before the fix this was
    /// wrongly rejected.
    #[test]
    fn block_mode_allows_when_the_same_call_removes_the_blocking_link() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_not_run_blocker();

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({
                "status": "review",
                "requirement_ids": []
            }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "block",
            false,
            &mut None,
        )
        .unwrap();
        assert!(result.contains("Updated task t1"), "{result}");

        let (data, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(
            status, "review",
            "block mode must not reject a call that removes the only blocker"
        );
        assert!(
            !data.task_links.iter().any(|l| l.link_type == "requirement"),
            "REQ-001 link should have been removed by this same call: {:?}",
            data.task_links
        );
    }

    /// Review round 2 MAJOR rework (c): the `preloaded_doc_set` a `block`-
    /// mode pass-through allowance carries out of `load_done_guard_block_check`
    /// must actually get reused by `recompute_requirement_dev_stages` — this
    /// was the one write path through `block` mode with no prior test
    /// coverage. A `todo` -> `review` transition with no blockers implies
    /// dev_stage "implemented"; REQ-001 starts with no `dev_stage` at all
    /// (defaults to `"not_started"`).
    #[test]
    fn block_mode_allowed_transition_actually_propagates_dev_stage() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        make_layer_doc(
            &handoff,
            "req-doc",
            "requirement",
            SubItem {
                index: 0,
                description: "req".to_string(),
                stable_id: Some("REQ-001".to_string()),
                task_ids: vec!["t1".to_string()],
                // M3-04 (§3.3): this test is about block mode's dev_stage
                // propagation, not approval — give REQ-001 an `approved`
                // approval so a default `draft` item doesn't also surface as
                // an (unrelated) `approval_blocker` here.
                approval: Some("approved".to_string()),
                ..Default::default()
            },
        );
        let tasks_dir = handoff.join("tasks");
        let task_dir = tasks_dir.join("t1");
        make_task_with_requirement_link(&task_dir, "t1", "todo", "REQ-001");

        let result = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "block",
            false,
            &mut None,
        )
        .unwrap();
        assert!(!result.contains("done_guard"), "{result}");

        let (_, status) = read_task(&task_dir).unwrap().unwrap();
        assert_eq!(status, "review");

        let doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .expect("req-doc");
        let dev_stage = doc.verification.unwrap().items[0].sub_items[0]
            .dev_stage
            .clone();
        assert_eq!(
            dev_stage.as_deref(),
            Some("implemented"),
            "block mode's reused preloaded DocSet must still propagate dev_stage"
        );
    }

    // --- wiki/430 §3.6: check_suspects / check_profile_layers /
    // check_code_drift -------------------------------------------------

    fn write_trace_config(handoff: &std::path::Path, trace_toml: &str) {
        std::fs::write(
            handoff.join("config.toml"),
            format!("[project]\nname = \"t\"\n{trace_toml}"),
        )
        .unwrap();
    }

    fn approved_item(id: &str) -> SubItem {
        SubItem {
            index: 0,
            description: id.to_string(),
            stable_id: Some(id.to_string()),
            approval: Some("approved".to_string()),
            ..Default::default()
        }
    }

    /// `t1` `implements` `REQ-001` (approved, no verifier -> no
    /// not_run/approval blocker) with a stale `baseline_hash` on the link,
    /// i.e. exactly one `suspect` blocker.
    fn setup_project_with_one_suspect_blocker(
    ) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        let mut item = approved_item("REQ-001");
        item.def_hash = Some("current-def-hash".to_string());
        make_layer_doc(&handoff, "req-doc", "requirement", item);
        let tasks_dir = handoff.join("tasks");
        let task_dir = tasks_dir.join("t1");
        make_task_with_requirement_link(&task_dir, "t1", "todo", "REQ-001");
        let (mut data, status) = read_task(&task_dir).unwrap().unwrap();
        data.task_links[0].baseline_hash = Some("stale-baseline".to_string());
        write_task(&task_dir, &status, &data).unwrap();
        (tmp, tasks_dir, handoff)
    }

    /// `t1` -> `REQ-001` (approved, no `refines` child). Under `profile =
    /// "standard"` its `basic_spec` coverage is missing (LINT-W030).
    fn setup_project_with_missing_profile_layer(
    ) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        make_layer_doc(&handoff, "req-doc", "requirement", approved_item("REQ-001"));
        let tasks_dir = handoff.join("tasks");
        make_task_with_requirement_link(&tasks_dir.join("t1"), "t1", "todo", "REQ-001");
        write_trace_config(&handoff, "[trace]\nprofile = \"standard\"\n");
        (tmp, tasks_dir, handoff)
    }

    /// `t1` -> `REQ-001` (approved) whose `impl_refs` entry recorded a
    /// `content_hash` that no longer matches `src/lib.rs`.
    fn setup_project_with_code_drift() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf)
    {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join("src/lib.rs"), "fn changed() {}").unwrap();
        let mut item = approved_item("REQ-001");
        item.impl_refs = vec![crate::storage::docs::CodeRef {
            path: "src/lib.rs".to_string(),
            lines: None,
            label: None,
            content_hash: Some("0".repeat(64)),
        }];
        make_layer_doc(&handoff, "req-doc", "requirement", item);
        let tasks_dir = handoff.join("tasks");
        make_task_with_requirement_link(&tasks_dir.join("t1"), "t1", "todo", "REQ-001");
        (tmp, tasks_dir, handoff)
    }

    fn move_to_review(
        tasks_dir: &std::path::Path,
        handoff: &std::path::Path,
        mode: &str,
    ) -> Result<String> {
        handle_update(
            tasks_dir,
            "t1",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            handoff,
            handoff,
            mode,
            false,
            &mut None,
        )
    }

    #[test]
    fn check_suspects_true_blocks_a_task_with_a_remaining_suspect() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_suspect_blocker();
        write_trace_config(
            &handoff,
            "[trace.done_guard]\nmode = \"block\"\ncheck_suspects = true\n",
        );
        let err = move_to_review(&tasks_dir, &handoff, "block").unwrap_err();
        assert!(err.to_string().contains("suspect=1"), "{err}");
        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "todo");
    }

    #[test]
    fn check_suspects_false_lets_a_remaining_suspect_through() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_suspect_blocker();
        write_trace_config(
            &handoff,
            "[trace.done_guard]\nmode = \"block\"\ncheck_suspects = false\n",
        );
        let out = move_to_review(&tasks_dir, &handoff, "block").unwrap();
        assert!(!out.contains("done_guard"), "{out}");
        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "review");
    }

    #[test]
    fn legacy_string_form_keeps_every_check_on() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_one_suspect_blocker();
        write_trace_config(&handoff, "[trace]\ndone_guard = \"block\"\n");
        let err = move_to_review(&tasks_dir, &handoff, "block").unwrap_err();
        assert!(err.to_string().contains("suspect=1"), "{err}");
    }

    #[test]
    fn check_profile_layers_true_blocks_when_a_required_layer_is_absent() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_missing_profile_layer();
        write_trace_config(
            &handoff,
            "[trace]\nprofile = \"standard\"\n[trace.done_guard]\nmode = \"block\"\n",
        );
        let err = move_to_review(&tasks_dir, &handoff, "block").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("missing_profile_layer=1") && msg.contains("REQ-001"),
            "{msg}"
        );
        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "todo");
    }

    #[test]
    fn check_profile_layers_false_ignores_an_absent_layer() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_missing_profile_layer();
        write_trace_config(
            &handoff,
            "[trace]\nprofile = \"standard\"\n[trace.done_guard]\nmode = \"block\"\ncheck_profile_layers = false\n",
        );
        let out = move_to_review(&tasks_dir, &handoff, "block").unwrap();
        assert!(!out.contains("done_guard"), "{out}");
    }

    #[test]
    fn profile_layer_check_is_quiet_without_any_profile_requirement() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_missing_profile_layer();
        write_trace_config(&handoff, "[trace.done_guard]\nmode = \"block\"\n");
        let out = move_to_review(&tasks_dir, &handoff, "block").unwrap();
        assert!(!out.contains("done_guard"), "{out}");
    }

    #[test]
    fn profile_layer_warn_mode_names_the_item() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_missing_profile_layer();
        let out = move_to_review(&tasks_dir, &handoff, "warn").unwrap();
        assert!(
            out.contains("missing_profile_layer=1") && out.contains("REQ-001"),
            "{out}"
        );
        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "review", "warn mode must not block");
    }

    #[test]
    fn check_code_drift_true_blocks_on_a_hash_mismatch() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_code_drift();
        write_trace_config(&handoff, "[trace.done_guard]\nmode = \"block\"\n");
        let err = move_to_review(&tasks_dir, &handoff, "block").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("code_drift=1") && msg.contains("REQ-001"),
            "{msg}"
        );
        let (_, status) = read_task(&tasks_dir.join("t1")).unwrap().unwrap();
        assert_eq!(status, "todo");
    }

    #[test]
    fn check_code_drift_false_ignores_a_hash_mismatch() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_code_drift();
        write_trace_config(
            &handoff,
            "[trace.done_guard]\nmode = \"block\"\ncheck_code_drift = false\n",
        );
        let out = move_to_review(&tasks_dir, &handoff, "block").unwrap();
        assert!(!out.contains("done_guard"), "{out}");
    }

    /// The same drift on an item of a plan document: a link to a plan item is
    /// judged by no check of the guard (SPEC-RMAP-013).
    #[test]
    fn code_drift_of_a_plan_item_does_not_block() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_code_drift();
        let mut doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        doc.doc_type = crate::roadmap::PLAN_DOC_TYPE.to_string();
        write_doc(&handoff, &doc).unwrap();
        let task_dir = tasks_dir.join("t1");
        let (mut task, status) = read_task(&task_dir).unwrap().unwrap();
        task.task_links[0].target = doc.id;
        write_task(&task_dir, &status, &task).unwrap();
        write_trace_config(&handoff, "[trace.done_guard]\nmode = \"block\"\n");
        let out = move_to_review(&tasks_dir, &handoff, "block").unwrap();
        assert!(!out.contains("done_guard"), "{out}");
    }

    #[test]
    fn code_drift_of_an_unlinked_item_does_not_block() {
        let (_tmp, tasks_dir, handoff) = setup_project_with_code_drift();
        // A second task links only to an item with no refs.
        make_layer_doc(
            &handoff,
            "req-doc-2",
            "requirement",
            approved_item("REQ-002"),
        );
        make_task_with_requirement_link(&tasks_dir.join("t2"), "t2", "todo", "REQ-002");
        write_trace_config(&handoff, "[trace.done_guard]\nmode = \"block\"\n");
        let out = handle_update(
            &tasks_dir,
            "t2",
            &serde_json::json!({ "status": "review" }),
            false,
            None,
            None,
            &handoff,
            &handoff,
            "block",
            false,
            &mut None,
        )
        .unwrap();
        assert!(!out.contains("done_guard"), "{out}");
    }
}

#[cfg(test)]
mod baseline_schedule_tests {
    use super::*;

    fn make_task(tasks_dir: &std::path::Path, id: &str, schedule: Option<Schedule>) {
        let task_dir = tasks_dir.join(id);
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: id.to_string(),
            title: "Baseline".to_string(),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links: Vec::new(),
            done_criteria: Vec::new(),
            schedule,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();
    }

    fn patch(tmp: &std::path::Path, id: &str, schedule: serde_json::Value) {
        handle_update(
            &tmp.join("tasks"),
            id,
            &serde_json::json!({ "schedule": schedule }),
            false,
            None,
            None,
            tmp,
            tmp,
            "warn",
            false,
            &mut None,
        )
        .unwrap();
    }

    fn read_schedule(tmp: &std::path::Path, id: &str) -> Schedule {
        let (data, _) = read_task(&tmp.join("tasks").join(id)).unwrap().unwrap();
        data.schedule.expect("schedule")
    }

    fn direct_update_log(tmp: &std::path::Path) -> Vec<crate::storage::time_log::TimeLogEntry> {
        crate::storage::time_log::read_time_log(tmp).unwrap()
    }

    #[test]
    fn setting_actual_hours_directly_appends_the_positive_delta_to_the_time_log() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(
            &tmp.path().join("tasks"),
            "t1",
            Some(Schedule {
                actual_hours: Some(1.5),
                ..Default::default()
            }),
        );
        patch(tmp.path(), "t1", serde_json::json!({ "actual_hours": 4.0 }));
        assert_eq!(read_schedule(tmp.path(), "t1").actual_hours, Some(4.0));
        let log = direct_update_log(tmp.path());
        assert_eq!(log.len(), 1, "{log:?}");
        assert_eq!(log[0].task_id, "t1");
        assert_eq!(log[0].hours, 2.5);
        assert_eq!(
            log[0].source.as_deref(),
            Some(crate::storage::time_log::SOURCE_DIRECT_UPDATE)
        );
    }

    #[test]
    fn lowering_actual_hours_directly_appends_a_negative_correction() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(
            &tmp.path().join("tasks"),
            "t1",
            Some(Schedule {
                actual_hours: Some(5.0),
                ..Default::default()
            }),
        );
        patch(tmp.path(), "t1", serde_json::json!({ "actual_hours": 3.0 }));
        let log = direct_update_log(tmp.path());
        assert_eq!(log.len(), 1, "{log:?}");
        assert_eq!(log[0].hours, -2.0);
        assert!(log[0].note.as_deref().unwrap().contains("correction"));
    }

    #[test]
    fn first_actual_hours_on_a_task_without_any_counts_from_zero() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(&tmp.path().join("tasks"), "t1", None);
        patch(tmp.path(), "t1", serde_json::json!({ "actual_hours": 2.0 }));
        let log = direct_update_log(tmp.path());
        assert_eq!(log.len(), 1, "{log:?}");
        assert_eq!(log[0].hours, 2.0);
    }

    #[test]
    fn an_unchanged_or_absent_actual_hours_logs_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(
            &tmp.path().join("tasks"),
            "t1",
            Some(Schedule {
                actual_hours: Some(2.0),
                ..Default::default()
            }),
        );
        patch(tmp.path(), "t1", serde_json::json!({ "actual_hours": 2.0 }));
        patch(tmp.path(), "t1", serde_json::json!({ "milestone": "m1" }));
        assert!(direct_update_log(tmp.path()).is_empty());
    }

    #[test]
    fn update_sets_baseline_and_preserves_other_schedule_fields() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(
            &tmp.path().join("tasks"),
            "t1",
            Some(Schedule {
                start_date: Some("2026-02-01".into()),
                actual_hours: Some(1.5),
                ..Default::default()
            }),
        );
        patch(
            tmp.path(),
            "t1",
            serde_json::json!({ "baseline_start": "2026-01-01", "baseline_due": "2026-01-05" }),
        );
        let s = read_schedule(tmp.path(), "t1");
        assert_eq!(s.baseline_start.as_deref(), Some("2026-01-01"));
        assert_eq!(s.baseline_due.as_deref(), Some("2026-01-05"));
        assert_eq!(s.start_date.as_deref(), Some("2026-02-01"));
        assert_eq!(s.actual_hours, Some(1.5));
    }

    #[test]
    fn update_without_baseline_keys_keeps_existing_baseline() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(
            &tmp.path().join("tasks"),
            "t1",
            Some(Schedule {
                baseline_start: Some("2026-01-01".into()),
                baseline_due: Some("2026-01-05".into()),
                ..Default::default()
            }),
        );
        patch(tmp.path(), "t1", serde_json::json!({ "milestone": "m1" }));
        let s = read_schedule(tmp.path(), "t1");
        assert_eq!(s.baseline_start.as_deref(), Some("2026-01-01"));
        assert_eq!(s.baseline_due.as_deref(), Some("2026-01-05"));
    }

    #[test]
    fn empty_string_resets_baseline_independently() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(
            &tmp.path().join("tasks"),
            "t1",
            Some(Schedule {
                baseline_start: Some("2026-01-01".into()),
                baseline_due: Some("2026-01-05".into()),
                ..Default::default()
            }),
        );
        patch(
            tmp.path(),
            "t1",
            serde_json::json!({ "baseline_start": "" }),
        );
        let s = read_schedule(tmp.path(), "t1");
        assert_eq!(s.baseline_start, None);
        assert_eq!(s.baseline_due.as_deref(), Some("2026-01-05"));
        patch(tmp.path(), "t1", serde_json::json!({ "baseline_due": "" }));
        let s = read_schedule(tmp.path(), "t1");
        assert_eq!(s.baseline_due, None);
    }

    #[test]
    fn extract_schedule_reads_baseline_and_ignores_empty() {
        let val = serde_json::json!({
            "schedule": { "baseline_start": "2026-03-01", "baseline_due": "" }
        });
        let s = extract_schedule(&val).unwrap();
        assert_eq!(s.baseline_start.as_deref(), Some("2026-03-01"));
        assert_eq!(s.baseline_due, None);
    }
}

/// FR-RB-001 / FR-RB-002: `handle_update` keeps the Review Board in step with
/// status changes into and out of `review`.
#[cfg(test)]
mod review_board_sync_tests {
    use super::*;

    fn make_task(tmp: &std::path::Path, id: &str, criteria: Vec<DoneCriterion>) {
        let task_dir = tmp.join("tasks").join(id);
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: id.to_string(),
            title: "Sync me".to_string(),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links: Vec::new(),
            done_criteria: criteria,
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: HashMap::new(),
        };
        write_task(&task_dir, "in_progress", &data).unwrap();
    }

    fn set_status(tmp: &std::path::Path, id: &str, status: &str) -> String {
        handle_update(
            &tmp.join("tasks"),
            id,
            &serde_json::json!({ "status": status }),
            false,
            None,
            None,
            tmp,
            tmp,
            "off",
            true,
            &mut None,
        )
        .unwrap()
    }

    fn board(tmp: &std::path::Path) -> String {
        std::fs::read_to_string(tmp.join("review_board.md")).unwrap_or_default()
    }

    fn decisions(tmp: &std::path::Path) -> String {
        std::fs::read_to_string(tmp.join("review_board_decisions.md")).unwrap_or_default()
    }

    fn criterion(item: &str, checked: bool) -> DoneCriterion {
        DoneCriterion {
            item: item.to_string(),
            checked,
        }
    }

    #[test]
    fn moving_to_review_creates_the_board_and_adds_an_item_with_the_criteria_checklist() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(
            tmp.path(),
            "t1",
            vec![
                criterion("open item", false),
                criterion("closed item", true),
            ],
        );
        assert!(!tmp.path().join("review_board.md").exists());
        let msg = set_status(tmp.path(), "t1", "review");
        assert!(!msg.contains("review_board"), "success is silent: {msg}");
        let text = board(tmp.path());
        assert!(text.contains("### Sync me <!-- rb-id: R-001 -->"), "{text}");
        assert!(text.contains("- task_id: t1"));
        assert!(text.contains("- [ ] open item"), "{text}");
        assert!(text.contains("- [x] closed item"), "{text}");
    }

    #[test]
    fn repeating_the_review_update_does_not_duplicate_the_item() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(tmp.path(), "t1", vec![]);
        set_status(tmp.path(), "t1", "review");
        set_status(tmp.path(), "t1", "review");
        assert_eq!(board(tmp.path()).matches("task_id: t1").count(), 1);
    }

    #[test]
    fn review_to_done_resolves_the_item_as_approved() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(tmp.path(), "t1", vec![]);
        set_status(tmp.path(), "t1", "review");
        let msg = set_status(tmp.path(), "t1", "done");
        assert!(!msg.contains("review_board"), "success is silent: {msg}");
        assert!(!board(tmp.path()).contains("task_id: t1"));
        assert!(decisions(tmp.path()).contains("resolution: approved"));
    }

    #[test]
    fn review_to_in_progress_resolves_the_item_as_rework() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(tmp.path(), "t1", vec![]);
        set_status(tmp.path(), "t1", "review");
        set_status(tmp.path(), "t1", "in_progress");
        assert!(decisions(tmp.path()).contains("resolution: rework"));
    }

    #[test]
    fn review_to_blocked_resolves_the_item_as_superseded() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(tmp.path(), "t1", vec![]);
        set_status(tmp.path(), "t1", "review");
        set_status(tmp.path(), "t1", "blocked");
        assert!(decisions(tmp.path()).contains("resolution: superseded"));
    }

    #[test]
    fn a_manually_resolved_item_is_not_overwritten_by_the_status_change() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(tmp.path(), "t1", vec![]);
        set_status(tmp.path(), "t1", "review");
        crate::storage::review_decisions::resolve_item(
            tmp.path(),
            "R-001",
            "Manual verdict",
            Utc::now().date_naive(),
        )
        .unwrap();
        let before = decisions(tmp.path());
        let msg = set_status(tmp.path(), "t1", "done");
        assert!(!msg.contains("review_board"), "{msg}");
        assert_eq!(decisions(tmp.path()), before);
    }

    #[test]
    fn updates_that_do_not_touch_review_leave_the_board_alone() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(tmp.path(), "t1", vec![]);
        let msg = set_status(tmp.path(), "t1", "blocked");
        assert!(!msg.contains("review_board"), "{msg}");
        assert!(!tmp.path().join("review_board.md").exists());
    }

    #[test]
    fn a_board_failure_is_a_warning_and_the_status_change_still_lands() {
        let tmp = tempfile::tempdir().unwrap();
        make_task(tmp.path(), "t1", vec![]);
        // A directory where the board file should be makes every board
        // operation fail.
        std::fs::create_dir(tmp.path().join("review_board.md")).unwrap();
        let msg = set_status(tmp.path(), "t1", "review");
        assert!(
            msg.contains("Warning: review board auto-sync failed"),
            "{msg}"
        );
        assert!(msg.contains("[review]"), "{msg}");
        let (_, status) = read_task(&tmp.path().join("tasks").join("t1"))
            .unwrap()
            .unwrap();
        assert_eq!(status, "review");
    }
}

/// An update of the status and the links of a task hands the documents it has
/// read to the orphan guard, the review board and `plan_update_needed`.
#[cfg(test)]
mod one_document_read_tests {
    use serde_json::json;

    use super::*;
    use crate::storage::docs::doc_set_io_counts;

    /// A task `t1` in progress, a plan item `PL-1` and a requirement `FR-1`.
    fn project(config: &str) -> (tempfile::TempDir, HandlerContext) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).expect("tasks dir");
        std::fs::write(
            handoff.join("config.toml"),
            format!("[project]\nname = \"t\"\n{config}"),
        )
        .expect("config");
        let ctx = HandlerContext {
            agent_id: None,
            project_dir: tmp.path().to_path_buf(),
            handoff_dir: handoff,
        };
        for (slug, doc_type, body) in [
            ("plan", "plan", "# Plan\n\n## PL-1 One\n\nBody.\n"),
            ("reqs", "spec", "# Reqs\n\n### FR-1 Item\n\nBody.\n"),
        ] {
            crate::mcp::handlers::docs::handle_doc_save(
                &ctx,
                &json!({ "slug": slug, "title": slug, "doc_type": doc_type,
                         "layer": "requirement", "body": body }),
            )
            .expect("document");
        }
        handle(
            &ctx,
            &json!({ "task": { "id": "t1", "title": "a", "status": "in_progress",
                               "plan_items": ["PL-1"],
                               "schedule": { "estimate_hours": 1.0 } } }),
        )
        .expect("create");
        (tmp, ctx)
    }

    fn reads_of(ctx: &HandlerContext, task: Value) -> (usize, String) {
        let before = doc_set_io_counts::of(&ctx.handoff_dir).corpus_reads;
        let msg = handle(ctx, &json!({ "task": task })).expect("update");
        let after = doc_set_io_counts::of(&ctx.handoff_dir).corpus_reads;
        (after - before, msg)
    }

    #[test]
    fn a_status_and_link_update_reads_the_documents_once() {
        for status in ["done", "review"] {
            for guard in ["warn", "off"] {
                let (_tmp, ctx) = project(&format!("[trace]\ndone_guard = \"{guard}\"\n"));
                let (reads, msg) = reads_of(
                    &ctx,
                    json!({ "id": "t1", "status": status, "plan_items": ["PL-1"],
                            "requirement_ids": ["FR-1"] }),
                );
                assert!(msg.contains(&format!("[{status}]")), "{msg}");
                assert_eq!(reads, 1, "{status} {guard}: {msg}");
                assert_eq!(
                    msg.contains("plan_update_needed: "),
                    status == "done",
                    "{msg}"
                );
            }
        }
    }

    /// Naming the links the task already has changes none of them, so the
    /// documents read to tell that are the ones everything after it uses.
    #[test]
    fn a_status_update_with_the_links_it_has_reads_the_documents_once() {
        for status in ["done", "review"] {
            for guard in ["warn", "off", "block"] {
                let (_tmp, ctx) = project(&format!("[trace]\ndone_guard = \"{guard}\"\n"));
                let links = json!({ "id": "t1", "plan_items": ["PL-1"],
                                    "requirement_ids": ["FR-1"] });
                reads_of(&ctx, links.clone());
                let mut update = links;
                update["status"] = json!(status);
                if guard == "block" {
                    // A draft requirement would refuse the change.
                    crate::mcp::handlers::trace_update::handle_trace_update(
                        &ctx,
                        &json!({ "ops": [{ "op": "set", "item": "FR-1",
                                            "approval": "approved" }] }),
                    )
                    .expect("approve");
                }
                let (reads, msg) = reads_of(&ctx, update);
                assert!(msg.contains(&format!("[{status}]")), "{msg}");
                assert_eq!(reads, 1, "{status} {guard}: {msg}");
            }
        }
    }

    /// Without a link in the call, what the done guard or the dev_stage
    /// recompute has read is used again.
    #[test]
    fn a_status_update_reads_the_documents_at_most_twice() {
        let (_tmp, ctx) = project("");
        let (reads, msg) = reads_of(&ctx, json!({ "id": "t1", "status": "done" }));
        assert!(msg.contains("plan_update_needed: "), "{msg}");
        assert!(reads <= 2, "{reads}: {msg}");
    }
}

// Unix only: the tests take away the permission to write.
#[cfg(all(test, unix))]
mod new_task_link_failure_tests {
    use serde_json::json;

    use super::*;

    /// The task file cannot take the link after the plan document did: the item
    /// must not keep a task that does not link to it.
    #[cfg(unix)]
    #[test]
    fn a_link_a_new_task_file_cannot_take_is_withdrawn_from_the_item() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).expect("tasks dir");
        let ctx = HandlerContext {
            agent_id: None,
            project_dir: tmp.path().to_path_buf(),
            handoff_dir: handoff.clone(),
        };
        crate::mcp::handlers::docs::handle_doc_save(
            &ctx,
            &json!({ "slug": "plan", "title": "plan", "doc_type": "plan",
                     "layer": "requirement", "body": "# Plan\n\n## PL-1 One\n\nBody.\n" }),
        )
        .expect("plan");
        handle(&ctx, &json!({ "task": { "id": "t1", "title": "a" } })).expect("create");
        let dir = find_task_dir_by_id(&handoff.join("tasks"), "t1")
            .expect("lookup")
            .expect("task");
        let mut reads = CallReads::default();
        let links = plan_new_task_links(&handoff, &json!({ "plan_items": ["PL-1"] }), &mut reads)
            .expect("plan links");
        let mode = |bits| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(bits));
        mode(0o555).expect("read-only");

        let mut msg = String::new();
        let appended =
            append_requirement_link_warnings(&handoff, "t1", links, &mut reads, &mut msg);
        mode(0o755).expect("writable");

        appended.expect("the task is created, so the link is only a warning");
        assert!(
            msg.contains("its link to PL-1 could not be written"),
            "{msg}"
        );
        let docs = crate::storage::docs::read_all_docs(&handoff).expect("docs");
        let listed = docs
            .iter()
            .flat_map(|d| d.verification.iter().flat_map(|v| &v.items))
            .flat_map(|i| &i.sub_items)
            .any(|s| !s.task_ids.is_empty());
        assert!(!listed, "{msg}");
    }
}
