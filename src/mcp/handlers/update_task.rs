use std::collections::HashMap;

use anyhow::{Context, Result};
use chrono::Utc;
use fs2::FileExt;
use serde_json::Value;

use super::milestones::{
    frozen_assignment_warning, requested_task_milestone, unknown_milestone_warnings,
};
use super::HandlerContext;
use crate::mcp::handlers::docs::TaskScan;
use crate::storage::config::read_config;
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

    let task_id = task_val.get("id").and_then(|v| v.as_str());
    let move_to = arguments.get("move_to").and_then(|v| v.as_str());

    // A link change (`requirement_ids`; roles alone change nothing) writes the
    // task and documents, so the document lock is taken before anything is
    // written (a lock timeout then changes nothing) and before the task lock
    // (`storage::docs::lock`). A status-only update takes it after the task is
    // saved, and reports a timeout as a warning.
    let _docs_lock = task_val
        .get("requirement_ids")
        .is_some()
        .then(|| crate::storage::docs::lock_documents(handoff))
        .transpose()?;

    if let Some(existing_id) = task_id {
        if let Some(new_parent_id) = move_to {
            return handle_move(&tasks_dir, existing_id, new_parent_id);
        }
        let task_exists = find_task_dir_by_id(&tasks_dir, existing_id)?.is_some();
        if task_exists {
            return handle_update(
                &tasks_dir,
                existing_id,
                task_val,
                require_estimate_hours,
                ctx.agent_id.as_deref(),
                handoff,
                &done_guard,
                force,
            );
        }
        return handle_upsert_create(
            &tasks_dir,
            existing_id,
            task_val,
            arguments,
            require_estimate_hours,
            handoff,
            &done_guard,
            force,
        )
        .map(|msg| with_creation_guidance(handoff, existing_id, task_val, msg));
    }

    let title = task_val
        .get("title")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'task.title' is required for new tasks"))?;

    handle_create(
        &tasks_dir,
        title,
        task_val,
        arguments,
        require_estimate_hours,
        handoff,
        &done_guard,
        force,
        &mut None,
    )
    .map(|(new_id, msg)| with_creation_guidance(handoff, &new_id, task_val, msg))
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
            names_requirement_ids: !extract_string_array(task_val, "requirement_ids").is_empty(),
        },
    );
    for line in lines {
        msg.push('\n');
        msg.push_str(&line);
    }
    msg
}

/// Status of a task created without one.
const DEFAULT_NEW_TASK_STATUS: &str = "todo";

/// Applies `task.requirement_ids` (t330.1) right after a brand-new task has
/// been written to disk, for both creation paths (`handle_create` and
/// `handle_upsert_create`). The link write also recomputes each linked
/// requirement's dev_stage from the task's initial status; a new task has no
/// other requirement link, so creation needs no further propagation.
/// Non-fatal: any warnings returned by
/// `apply_requirement_links` (e.g. unresolved stable_ids) are appended to
/// the handler's plain confirmation message rather than failing the create.
///
/// t360.42 B2 (M1 adversarial review, BLOCKER): also extracts
/// `task.requirement_roles` and threads it through to `apply_requirement_links`
/// — the create paths used to call `link_requirements_to_task` (its
/// `roles: &HashMap::new()` wrapper), so an explicit `requirement_roles`
/// override given at creation time was silently dropped and every link fell
/// back to inferred-from-layer-side, unlike the update path
/// (`extract_requirement_roles` in this same module), which already honored
/// it.
fn append_requirement_link_warnings(
    handoff_dir: &std::path::Path,
    task_id: &str,
    task_val: &Value,
    scan: &mut Option<TaskScan>,
    msg: &mut String,
) -> Result<()> {
    if task_val.get("requirement_ids").is_none() {
        return Ok(());
    }
    let stable_ids = extract_string_array(task_val, "requirement_ids");
    if stable_ids.is_empty() {
        return Ok(());
    }
    let roles = extract_requirement_roles(task_val, msg);
    let warnings = crate::mcp::handlers::docs::apply_requirement_links(
        handoff_dir,
        task_id,
        &stable_ids,
        &[],
        &roles,
        scan,
    )?;
    for warning in &warnings {
        msg.push_str(&format!("\n{warning}"));
    }
    Ok(())
}

/// Like `append_requirement_link_warnings`, but for updating an existing task:
/// computes the diff between the task's currently-linked requirement stable_ids
/// (from `task_links` with `link_type == "requirement"`) and the new
/// `requirement_ids`, then applies the added and removed stable_ids in one
/// call.
///
/// P-M3 (wiki/240 §4, review round 2 MAJOR fix): `to_add` and `to_remove` are
/// both passed to a single `apply_requirement_links` call rather than to the
/// add-only/remove-only helpers separately — a `requirement_ids` update that
/// both adds and removes stable_ids in the same `handoff_update_task` call
/// (the common "swap one requirement for another" case) must not pay for two
/// `DocSet` loads, two summary writes, and two task read-modify-writes when
/// one of each does the whole job.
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

/// Pure result of diffing a `handoff_update_task(requirement_ids=[...],
/// requirement_roles={...})` request against a task's currently-linked
/// requirement stable_ids — no I/O. Shared by [`apply_requirement_ids_diff`]
/// (the status-unchanged path) and [`apply_requirement_updates_and_propagate`]
/// (the combined status+requirement_ids path, t370.10) so both apply
/// exactly the same add/remove/role-change semantics.
pub(super) struct RequirementDiff {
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

/// Computes [`RequirementDiff`] for an existing task, or `None` when
/// `task_val` carries no `requirement_ids` at all (this update doesn't touch
/// requirement links, matching the pre-t370.10 early-return behavior of
/// `apply_requirement_ids_diff`). `task.requirement_roles` is only consulted
/// (and only warned about, via `msg`, on an invalid value) when
/// `requirement_ids` is also present — mirrors the previous behavior exactly.
fn compute_requirement_diff(
    task_val: &Value,
    existing_task_links: &[TaskLink],
    msg: &mut String,
) -> Option<RequirementDiff> {
    task_val.get("requirement_ids")?;
    let new_ids: std::collections::HashSet<String> =
        extract_string_array(task_val, "requirement_ids")
            .into_iter()
            .collect();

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

    Some(RequirementDiff {
        to_add,
        to_remove,
        roles,
        role_changes,
        unchanged_role_none,
    })
}

/// Like `append_requirement_link_warnings`, but for updating an existing task:
/// computes the diff between the task's currently-linked requirement stable_ids
/// (from `task_links` with `link_type == "requirement"`) and the new
/// `requirement_ids`, then applies the added and removed stable_ids in one
/// call.
///
/// P-M3 (wiki/240 §4, review round 2 MAJOR fix): `to_add` and `to_remove` are
/// both passed to a single `apply_requirement_diff_and_propagate` call rather
/// than to the add-only/remove-only helpers separately — a `requirement_ids`
/// update that both adds and removes stable_ids in the same
/// `handoff_update_task` call (the common "swap one requirement for another"
/// case) must not pay for two `DocSet` loads, two summary writes, and two task
/// read-modify-writes when one of each does the whole job.
///
/// t360.7 (wiki/220 §2.5): `task.requirement_roles` supplies an explicit role
/// (`"implements"` | `"executes"`) per stable_id in `to_add`; omitted
/// stable_ids get their role inferred from the resolved SubItem's
/// effective-layer side. A stable_id whose membership is *unchanged* (present
/// in both the old and new `requirement_ids`) but whose requested role differs
/// from its current one goes through the same call as a role change: the role
/// itself lives only on the task's own `task_links`, but the requirement's
/// `dev_stage` is recomputed from it (FR-V0512-001).
///
/// t370.10: used only when this same `handoff_update_task` call does **not**
/// also change `status` — see [`apply_requirement_updates_and_propagate`]
/// for the combined path used when it does, which shares this function's
/// diff logic via [`compute_requirement_diff`] but runs the link-diff
/// mutation and dev_stage propagation against a single `DocSet` instead of
/// two.
fn apply_requirement_ids_diff(
    handoff_dir: &std::path::Path,
    task_id: &str,
    task_val: &Value,
    existing_task_links: &[crate::storage::tasks::TaskLink],
    msg: &mut String,
) -> Result<()> {
    let Some(diff) = compute_requirement_diff(task_val, existing_task_links, msg) else {
        return Ok(());
    };

    if !diff.unchanged_role_none.is_empty() {
        crate::mcp::handlers::docs::backfill_missing_requirement_link_roles(
            handoff_dir,
            task_id,
            &diff.unchanged_role_none,
            &diff.roles,
        )?;
    }

    let link_diff = crate::mcp::handlers::docs::LinkDiff {
        to_add: &diff.to_add,
        to_remove: &diff.to_remove,
        roles: &diff.roles,
        role_changes: &diff.role_changes,
        also_recompute: &[],
    };
    let warnings = crate::mcp::handlers::docs::apply_requirement_diff_and_propagate(
        handoff_dir,
        task_id,
        link_diff,
        &mut None,
    )?
    .warnings;
    for warning in &warnings {
        msg.push_str(&format!("\n{warning}"));
    }

    Ok(())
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

/// M2-13 rework (review round 2 MAJOR, wiki/260 §3.4): projects what a
/// task's requirement `task_links` would look like *after* applying `diff`
/// — existing links minus `diff.to_remove`, `diff.role_changes` applied
/// in-memory, plus `diff.to_add` resolved against `docs` and turned into
/// real `TaskLink`s (`crate::mcp::handlers::docs::preview_added_requirement_links`)
/// — without writing or mutating anything, including `docs` itself (pure
/// read-only resolution). Used by `handle_update_locked`'s `block`-mode
/// done-guard pre-check so it gates on the *same* post-diff link set `warn`
/// mode already gates on after the write.
///
/// Before this fix, `block` mode's pre-check gated on the task's *pre*-diff
/// `task_links` even when this same call also carried `requirement_ids`: a
/// call that both added a blocking link and transitioned to `review`/`done`
/// in one request wrongly passed (the pre-diff set had no blocking link
/// yet), and one that removed the blocking link in the same request was
/// wrongly rejected (the pre-diff set still had it).
fn effective_requirement_links_after_diff(
    existing_task_links: &[TaskLink],
    diff: &RequirementDiff,
    docs: &[crate::storage::docs::DocMetadata],
) -> Vec<TaskLink> {
    let to_remove_set: std::collections::HashSet<&str> =
        diff.to_remove.iter().map(String::as_str).collect();
    let retained: Vec<TaskLink> = existing_task_links
        .iter()
        .filter(|l| {
            !(l.link_type == "requirement"
                && l.label
                    .as_deref()
                    .is_some_and(|id| to_remove_set.contains(id)))
        })
        .cloned()
        .collect();
    let mut links = apply_role_changes_in_memory(&retained, &diff.role_changes);
    links.extend(crate::mcp::handlers::docs::preview_added_requirement_links(
        docs,
        &diff.to_add,
        &diff.roles,
    ));
    links
}

/// This is the only place `requirement_ids`/`requirement_roles` diffing and
/// dev_stage propagation happen for an existing-task update. Its
/// `requirement_ids`-diffing side (`apply_requirement_ids_diff` /
/// `apply_requirement_diff_and_propagate`) *does* mutate the task's own
/// `task_links` — through `apply_requirement_reverse_links`'s call to
/// `read_modify_write_task` (optimistic-retry, not this task's flock) — so
/// it must run *inside* `handle_update`'s flock whenever `task_val` carries
/// `requirement_ids` (round-3 rework, review round 2 MAJOR): otherwise two
/// concurrent `handoff_update_task(requirement_ids=...)` calls on the same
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
    task_val: &Value,
    existing_task_links: &[TaskLink],
    status_changed: bool,
    done_guard: &str,
    transitioning_to_guarded_status: bool,
    preloaded_doc_set: Option<crate::storage::docs::DocSet>,
    msg: &mut String,
) -> Result<Option<TaskScan>> {
    // Status unchanged this call: delegate wholesale to the (single-DocSet,
    // no-propagate) diff-only path — no combined pass is needed since there
    // is nothing to combine it with. `transitioning_to_guarded_status` is
    // always false here (status didn't change), so the done guard has
    // nothing to check either — `preloaded_doc_set` (which would only ever
    // be `Some` when transitioning, see `handle_update_locked`) is simply
    // dropped unused.
    if !status_changed {
        apply_requirement_ids_diff(handoff_dir, task_id, task_val, existing_task_links, msg)?;
        return Ok(None);
    }

    let warn_on_blockers = done_guard == "warn" && transitioning_to_guarded_status;
    let Some(diff) = compute_requirement_diff(task_val, existing_task_links, msg) else {
        let propagated = propagate_and_check_done_guard(
            handoff_dir,
            task_id,
            existing_task_links,
            &[],
            preloaded_doc_set,
            warn_on_blockers,
            msg,
        );
        return Ok(scan_or_warn(propagated, msg));
    };

    if !diff.unchanged_role_none.is_empty() {
        crate::mcp::handlers::docs::backfill_missing_requirement_link_roles(
            handoff_dir,
            task_id,
            &diff.unchanged_role_none,
            &diff.roles,
        )?;
    }

    // status_changed: propagate must run regardless of whether to_add/to_remove
    // is empty.
    if diff.to_add.is_empty() && diff.to_remove.is_empty() {
        // No link write follows on this path, and the propagation reads the
        // roles from the task file.
        crate::mcp::handlers::docs::apply_requirement_role_changes(
            handoff_dir,
            task_id,
            &diff.role_changes,
        )?;
        let effective_links = apply_role_changes_in_memory(existing_task_links, &diff.role_changes);
        let propagated = propagate_and_check_done_guard(
            handoff_dir,
            task_id,
            &effective_links,
            &role_changed_ids(&diff.role_changes),
            preloaded_doc_set,
            warn_on_blockers,
            msg,
        );
        return Ok(scan_or_warn(propagated, msg));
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
                    .is_some_and(|id| diff.to_remove.contains(id))
            })
            .collect();
    let retained_requirement_stable_ids: Vec<String> =
        crate::mcp::handlers::docs::status_dependent_requirement_links(&retained)
            .into_iter()
            .filter_map(|l| l.label)
            .collect();

    let link_diff = crate::mcp::handlers::docs::LinkDiff {
        to_add: &diff.to_add,
        to_remove: &diff.to_remove,
        roles: &diff.roles,
        role_changes: &diff.role_changes,
        also_recompute: &retained_requirement_stable_ids,
    };
    let mut scan = None;
    let warnings = crate::mcp::handlers::docs::apply_requirement_diff_and_propagate(
        handoff_dir,
        task_id,
        link_diff,
        &mut scan,
    )?
    .warnings;
    for warning in &warnings {
        msg.push_str(&format!("\n{warning}"));
    }

    // M2-13 done guard `warn` mode: this combined link-diff+status-change
    // path (the least common of the three — a `requirement_ids` add/remove
    // in the *same* call as the status transition) doesn't plumb a
    // preloaded `DocSet` into `apply_requirement_diff_and_propagate` above
    // (`preloaded_doc_set`, loaded from this task's *pre*-diff links, would
    // no longer reflect the links this diff just changed) — it re-reads
    // this task's own file once (cheap: one task file, not the project
    // corpus) to get the post-diff `task_links`, then pays its own
    // `DocSet::load` inside `append_done_guard_warning`. `preloaded_doc_set`
    // is intentionally left unused on this path.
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
        if let Err(e) = append_done_guard_warning(handoff_dir, task_id, &post_diff_links, None, msg)
        {
            msg.push_str(&format!("\nWarning: done_guard check failed: {e}"));
        }
    }

    Ok(scan)
}

/// The scan of a propagation that followed a committed task write; its failure
/// is reported, not returned.
fn scan_or_warn(propagated: Result<Option<TaskScan>>, msg: &mut String) -> Option<TaskScan> {
    propagated.unwrap_or_else(|e| {
        msg.push_str(&format!(
            "\n{}",
            crate::mcp::handlers::docs::propagation_failed_warning(&e)
        ));
        None
    })
}

/// M2-13 rework (review round 2 MAJOR, wiki/260 §3.4): `handle_create`'s and
/// `handle_upsert_create`'s own `block`-mode done-guard pre-check. Before
/// this fix, a task created directly in `review`/`done` with
/// `requirement_ids` attached in the *same* `handoff_update_task` call had
/// no gate at all — only an existing task's `handle_update` path did, so
/// `handoff_update_task({title, status:"done", requirement_ids:[...]})` on
/// a brand-new task bypassed `[trace] done_guard = "block"` entirely.
///
/// Runs before the task directory is created (nothing to roll back on
/// rejection): resolves `task_val.requirement_ids` read-only against a
/// freshly loaded `DocSet` via
/// [`crate::mcp::handlers::docs::preview_added_requirement_links`] and
/// blocker-checks the projected links the same way
/// `handle_update_locked`'s pre-check does. `task_id_for_check` only labels
/// the projected `TaskTraceView` (`compute_task_blockers_for_task` groups
/// its input by this string, not by anything read from disk) — safe to pass
/// the about-to-be-created task's own id even though its file doesn't exist
/// yet. `None` when there is nothing to guard (no `requirement_ids`, or none
/// of them resolve to a `SubItem`).
fn check_create_done_guard_blockers(
    handoff_dir: &std::path::Path,
    task_id_for_check: &str,
    task_val: &Value,
) -> Result<Option<String>> {
    let to_add = extract_string_array(task_val, "requirement_ids");
    if to_add.is_empty() {
        return Ok(None);
    }
    let mut discard_msg = String::new();
    let roles = extract_requirement_roles(task_val, &mut discard_msg);
    let doc_set = crate::storage::docs::DocSet::load(handoff_dir)?;
    let effective_links = crate::mcp::handlers::docs::preview_added_requirement_links(
        doc_set.docs(),
        &to_add,
        &roles,
    );
    if effective_links.is_empty() {
        return Ok(None);
    }
    let trace_config = read_config(&handoff_dir.join("config.toml"))
        .map(|c| c.trace)
        .unwrap_or_default();
    let registry = crate::storage::docs::layer::LayerRegistry::build(&trace_config.layer);
    let runs_cache = crate::storage::runs::load_latest_readonly(handoff_dir)?;
    let findings = super::done_guard::compute_findings(
        doc_set.docs(),
        &registry,
        &trace_config,
        &runs_cache,
        handoff_dir,
        task_id_for_check,
        &effective_links,
    );
    Ok(findings.and_then(|f| done_guard_blocker_message(task_id_for_check, &f)))
}

/// The orphan guard (`[trace] orphan_guard`, REQ-TRC-002) for a task about to
/// be created: consulted only when it is created directly in `review`/`done`,
/// before anything is written. The task does not exist yet, so its
/// requirement links are the ones `task_val.requirement_ids` resolves to and
/// it has no children. Returns the `warn`-mode line to append to the
/// response; `block` returns the rejection as an error.
fn check_create_orphan_guard(
    handoff_dir: &std::path::Path,
    task_id: &str,
    data: &TaskData,
    status: &str,
    task_val: &Value,
    force: bool,
) -> Result<Option<String>> {
    if !super::orphan_guard::is_guarded_status(status) {
        return Ok(None);
    }
    let to_add = extract_string_array(task_val, "requirement_ids");
    let mut discard_msg = String::new();
    let roles = extract_requirement_roles(task_val, &mut discard_msg);
    let to_add = crate::mcp::handlers::docs::linkable_requirement_ids(handoff_dir, &[], &to_add)?;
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
        },
        // A task that does not exist yet keeps no link.
        false,
        |docs| {
            !crate::mcp::handlers::docs::preview_added_requirement_links(docs, &to_add, &roles)
                .is_empty()
        },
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
    handoff_dir: &std::path::Path,
    done_guard: &str,
    force: bool,
    scan: &mut Option<TaskScan>,
) -> Result<(String, String)> {
    let parent_id = arguments.get("parent_id").and_then(|v| v.as_str());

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

    let data = TaskData {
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

    // M2-13 rework (review round 2 MAJOR): gate a create-straight-into-
    // review/done call the same way `handle_update_locked` gates an
    // existing task's transition — before any write, so a rejected create
    // leaves nothing behind (same "A rejected create must leave nothing
    // behind" rule the directory-creation comment below already states for
    // every other validation here).
    if (status == "review" || status == "done") && done_guard == "block" && !force {
        if let Some(blocker_msg) = check_create_done_guard_blockers(handoff_dir, &new_id, task_val)?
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
        check_create_orphan_guard(handoff_dir, &new_id, &data, status, task_val, force)?;

    // Create the directory only once every validation has passed. A rejected
    // create must leave nothing behind: an orphan dir would burn the task ID,
    // because `next_top_level_id` counts directories, not task files.
    create_task_dir_all(&task_dir, &new_id)?;

    write_task(&task_dir, status, &data)?;

    // Requirements-traceability P0 (t330.1 rework): `requirement_ids` must be
    // honored on create too, not only on a follow-up update. Runs after
    // `write_task` above so the task file exists before
    // `link_requirements_to_task` resolves and reverse-links it.
    let mut msg = format!("Created task {new_id}: {title} [{status}]");
    append_dangling_dependency_warnings(&dangling_dependencies, &mut msg);
    append_requirement_link_warnings(handoff_dir, &new_id, task_val, scan, &mut msg)?;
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

    Ok((new_id, msg))
}

/// A task created straight as `done` was completed when it was created.
fn completed_at_on_create(status: &str, created_at: &str) -> Option<String> {
    (status == "done").then(|| created_at.to_string())
}

#[allow(clippy::too_many_arguments)] // established codebase convention (6 other call sites use this attribute); these parameters are independent request-shaped values, not something a struct would meaningfully group without adding indirection for its own sake.
fn handle_upsert_create(
    tasks_dir: &std::path::Path,
    task_id: &str,
    task_val: &Value,
    arguments: &Value,
    require_estimate_hours: bool,
    handoff_dir: &std::path::Path,
    done_guard: &str,
    force: bool,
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

    let data = TaskData {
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

    // M2-13 rework (review round 2 MAJOR): same gate as `handle_create` —
    // see its own comment for the rationale.
    if (status == "review" || status == "done") && done_guard == "block" && !force {
        if let Some(blocker_msg) = check_create_done_guard_blockers(handoff_dir, task_id, task_val)?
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
        check_create_orphan_guard(handoff_dir, task_id, &data, status, task_val, force)?;

    // Create the directory only once every validation has passed, so a rejected
    // upsert-create leaves no orphan dir shadowing the requested ID.
    create_task_dir_all(&task_dir, task_id)?;

    write_task(&task_dir, status, &data)?;

    // Requirements-traceability P0 (t330.1 rework): same rationale as
    // `handle_create` above — upsert-create is a create path too and must
    // honor `requirement_ids` in the same call.
    let mut msg = format!("Created task {task_id}: {title} [{status}]");
    append_dangling_dependency_warnings(&dangling_dependencies, &mut msg);
    append_requirement_link_warnings(handoff_dir, task_id, task_val, &mut None, &mut msg)?;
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
    handoff_dir: &std::path::Path,
    done_guard: &str,
    force: bool,
) -> Result<String> {
    let task_dir = find_task_dir_by_id(tasks_dir, task_id)?
        .ok_or_else(|| anyhow::anyhow!("{}", suggest_task_id(tasks_dir, task_id)))?;

    let lock_file = crate::storage::tasks::open_lock_file(&task_dir)?;
    lock_file
        .lock_exclusive()
        .with_context(|| format!("Failed to acquire flock on {}", task_dir.display()))?;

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
        handoff_dir,
        done_guard,
        force,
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
    if task_val.get("requirement_ids").is_some() {
        let outcome = (|| -> Result<String> {
            let UpdateLockedResult {
                mut msg,
                existing_task_links,
                status_changed,
                schedule_stale,
                preloaded_doc_set,
                review_transition,
            } = result?;
            let scan = apply_requirement_updates_and_propagate(
                handoff_dir,
                task_id,
                task_val,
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
                scan: scan.as_ref(),
                review_transition,
            };
            followups.append(handoff_dir, tasks_dir, task_id, &mut msg);
            Ok(msg)
        })();
        let _ = fs2::FileExt::unlock(&lock_file);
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
    let _ = fs2::FileExt::unlock(&lock_file);

    let UpdateLockedResult {
        mut msg,
        existing_task_links,
        status_changed,
        schedule_stale,
        preloaded_doc_set,
        review_transition,
    } = result?;

    let scan = apply_requirement_updates_and_propagate(
        handoff_dir,
        task_id,
        task_val,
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
        scan: scan.as_ref(),
        review_transition,
    };
    followups.append(handoff_dir, tasks_dir, task_id, &mut msg);

    Ok(msg)
}

/// What a reply gains once a task write is committed. Shared by
/// `handoff_update_task` and `handoff_release_task`.
pub(super) struct StatusFollowups<'a> {
    /// Something `handoff_auto_schedule` reads changed.
    pub schedule_stale: bool,
    /// This call moved the task to `done`.
    pub entered_done: bool,
    /// The task scan of the dev_stage propagation, when there was one.
    pub scan: Option<&'a TaskScan>,
    /// The status change, when it touches `review`.
    pub review_transition: Option<ReviewTransition>,
}

impl StatusFollowups<'_> {
    pub(super) fn append(
        self,
        handoff_dir: &std::path::Path,
        tasks_dir: &std::path::Path,
        task_id: &str,
        msg: &mut String,
    ) {
        append_schedule_stale(handoff_dir, self.schedule_stale, msg);
        append_plan_update_needed(
            handoff_dir,
            tasks_dir,
            task_id,
            self.entered_done,
            self.scan,
            msg,
        );
        append_review_board_sync(handoff_dir, tasks_dir, task_id, self.review_transition, msg);
    }
}

/// FR-RB-001/002: keeps the Review Board in step with a status change into or
/// out of `review` (see [`crate::storage::review_autosync`]). A successful sync
/// adds nothing to the reply; only warnings are shown. Best-effort: the
/// status change is already committed, so a board failure becomes a warning
/// line instead of failing (and inviting a retry of) the update.
fn append_review_board_sync(
    handoff_dir: &std::path::Path,
    tasks_dir: &std::path::Path,
    task_id: &str,
    transition: Option<ReviewTransition>,
    msg: &mut String,
) {
    let Some(t) = transition else {
        return;
    };
    let (task, enrich_warnings) = review_task_for(handoff_dir, tasks_dir, task_id, &t);
    for warning in &enrich_warnings {
        msg.push_str(&format!("\nWarning: review board: {warning}"));
    }
    match crate::storage::review_autosync::on_status_change(
        handoff_dir,
        &task,
        &t.from,
        &t.to,
        Utc::now().date_naive(),
    ) {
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
    handoff_dir: &std::path::Path,
    tasks_dir: &std::path::Path,
    task_id: &str,
    t: &ReviewTransition,
) -> (crate::storage::review_autosync::ReviewTask, Vec<String>) {
    use crate::storage::review_autosync::ReviewTask;
    let captured = || ReviewTask {
        id: task_id.to_string(),
        title: t.title.clone(),
        done_criteria: t.done_criteria.clone(),
        ..Default::default()
    };
    if t.to != "review" {
        return (captured(), Vec::new());
    }
    let read = find_task_dir_by_id(tasks_dir, task_id)
        .and_then(|dir| dir.map(|d| read_task(&d)).transpose())
        .map(Option::flatten);
    match read {
        Ok(Some((data, _))) => ReviewTask::from_task(handoff_dir, &data),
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
    msg: &mut String,
) {
    if !transitioned_to_done {
        return;
    }
    let needed = (|| -> Result<Vec<Value>> {
        let task_dir = find_task_dir_by_id(tasks_dir, task_id)?
            .ok_or_else(|| anyhow::anyhow!("task {task_id} not found"))?;
        let (data, _) = read_task(&task_dir)?
            .ok_or_else(|| anyhow::anyhow!("task {task_id} has no task file"))?;
        crate::mcp::handlers::plan_links::plan_update_needed(handoff_dir, &data.task_links, scan)
    })();
    match needed {
        Ok(entries) if entries.is_empty() => {}
        Ok(entries) => {
            msg.push_str("\nplan_update_needed: ");
            msg.push_str(&Value::Array(entries).to_string());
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
    /// FR-RB-001/002: the task as it stood after a status change into or out
    /// of `review`, for the Review Board sync. `None` for every other update.
    review_transition: Option<ReviewTransition>,
}

/// A committed status change that touches `review`, with what the Review
/// Board item needs from the task (captured under the task flock).
pub(super) struct ReviewTransition {
    from: String,
    to: String,
    title: String,
    done_criteria: Vec<crate::storage::tasks::DoneCriterion>,
}

impl ReviewTransition {
    /// `None` when the change does not touch `review`.
    pub(super) fn of(from: &str, to: &str, data: &TaskData) -> Option<Self> {
        (from != to && (from == "review" || to == "review")).then(|| ReviewTransition {
            from: from.to_string(),
            to: to.to_string(),
            title: data.title.clone(),
            done_criteria: data.done_criteria.clone(),
        })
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
    /// The call's task patch, for the requirement links it changes.
    pub task_val: &'a Value,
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
        task_val,
        require_estimate_hours,
        done_guard,
        force,
    } = transition;
    let task_id = data.id.as_str();

    // M2-13 done guard, `block` mode (wiki/260 §3.4): gate the review/done
    // transition *before* any write — unlike `warn` (checked after the
    // write, in `handle_update`, reusing `propagate_dev_stage_for_task`'s
    // own `DocSet`), `block` must reject the whole call with nothing on
    // disk changed when it finds a blocker, so it has to decide first. Loads
    // its own `DocSet` here (§3.4: "RMW の前に DocSet を1回読み込み") and
    // carries it out via `UpdateLockedResult::preloaded_doc_set` so the
    // caller's subsequent `recompute_requirement_dev_stages` call (the
    // common "no `requirement_ids` in this call" path) reuses it instead of
    // loading a second one. `warn`/`off` never load anything here.
    //
    // Review round 2 MAJOR rework: when this same call also carries
    // `requirement_ids`, the gate must judge the *post*-diff link set, not
    // `data.task_links` as read at the top of this request —
    // `compute_requirement_diff` is a pure function (no I/O), cheap to run
    // here even on the common path where it immediately returns `None`
    // (`task_val` has no `requirement_ids` key at all). Its own warnings
    // (e.g. an invalid `requirement_roles` entry) are discarded here — the
    // real diff application later in `apply_requirement_updates_and_propagate`
    // recomputes the same diff and reports them on `msg` itself; reporting
    // them here too would duplicate them on a successful call.
    let transitioning_to_guarded_status =
        (new_status == "review" || new_status == "done") && new_status != current_status;
    let mut preloaded_doc_set: Option<crate::storage::docs::DocSet> = None;
    if transitioning_to_guarded_status && done_guard == "block" && !force {
        let mut discard_msg = String::new();
        let diff_for_block_check =
            compute_requirement_diff(task_val, &data.task_links, &mut discard_msg);
        if let Some((doc_set, view)) = load_done_guard_block_check(
            handoff_dir,
            task_id,
            &data.task_links,
            diff_for_block_check.as_ref(),
        )? {
            if let Some(blocker_msg) = done_guard_blocker_message(task_id, &view) {
                anyhow::bail!(
                    "{blocker_msg} [trace] done_guard = \"block\" rejects this status change; \
                     pass force: true to override, fix the blockers first, or change \
                     [trace] done_guard."
                );
            }
            preloaded_doc_set = Some(doc_set);
        }
    }

    // Orphan guard (`[trace] orphan_guard`, REQ-TRC-002): judged before any
    // write, on the task as this call would leave it — `data.labels` already
    // carries this call's labels, and the link set is the post-diff one.
    // `block` rejects here with nothing changed; `warn` yields the line
    // appended to the response below.
    let orphan_warning = if transitioning_to_guarded_status {
        let mut discard_msg = String::new();
        let diff = compute_requirement_diff(task_val, &data.task_links, &mut discard_msg);
        let adds = match &diff {
            Some(diff) => crate::mcp::handlers::docs::linkable_requirement_ids(
                handoff_dir,
                &data.task_links,
                &diff.to_add,
            )?,
            None => Vec::new(),
        };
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
            },
            // Links the task keeps: the stored ones minus what this call
            // removes (no document is needed to know that).
            crate::trace::orphan::has_requirement_link(&match &diff {
                Some(diff) => effective_requirement_links_after_diff(&data.task_links, diff, &[]),
                None => data.task_links.clone(),
            }),
            // Links this call adds: only ids that resolve.
            |docs| {
                diff.as_ref().is_some_and(|diff| {
                    !crate::mcp::handlers::docs::preview_added_requirement_links(
                        docs,
                        &adds,
                        &diff.roles,
                    )
                    .is_empty()
                })
            },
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
    handoff_dir: &std::path::Path,
    done_guard: &str,
    force: bool,
) -> Result<UpdateLockedResult> {
    let (mut data, current_status) = read_task(task_dir)?
        .ok_or_else(|| anyhow::anyhow!("Task file not found in {}", task_dir.display()))?;

    // Advisory warning (spec 3.3.5, 7.2): the caller's write is never
    // rejected over a claim held by another agent — only flagged, so the
    // claiming agent can be told a concurrent edit landed on their task.
    // Captured from the lock as read, before any mutation below (including
    // the done-transition's own `data.lock = None`) can change it.
    let advisory_warning = match (agent_id, data.lock.as_ref()) {
        (Some(caller), Some(lock)) if lock.agent_id != caller => Some(format!(
            "Advisory: Task {task_id} is claimed by agent {}. Your update was applied but \
             may conflict with the claiming agent's work.",
            lock.agent_id
        )),
        _ => None,
    };

    // REQ-PLA-005: the schedule-relevant inputs as they stood before this
    // update, compared against the result below to decide `schedule_stale`.
    let schedule_inputs_before = ScheduleInputs::of(&data);
    // `actual_hours` as stored before this patch: a direct change to it is
    // recorded in `time_log.jsonl` as a signed delta once the write commits.
    let actual_hours_before = data.schedule.as_ref().and_then(|s| s.actual_hours);
    // Milestone as stored before this patch, to tell a move into a frozen
    // milestone from a re-send of the unchanged name.
    let milestone_before = data.schedule.as_ref().and_then(|s| s.milestone.clone());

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
        if let Some(sd) = sched_val.get("start_date").and_then(|v| v.as_str()) {
            schedule.start_date = Some(sd.to_string());
        }
        if let Some(dd) = sched_val.get("due_date").and_then(|v| v.as_str()) {
            schedule.due_date = Some(dd.to_string());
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
            schedule.milestone = Some(ms.to_string());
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

    let TransitionCheck {
        orphan_warning,
        preloaded_doc_set,
    } = check_status_transition(&StatusTransition {
        handoff_dir,
        task_dir,
        data: &data,
        from: &current_status,
        to: new_status,
        task_val,
        require_estimate_hours,
        done_guard,
        force,
    })?;

    let now = Utc::now().to_rfc3339();
    crate::storage::tasks::record_completion(&mut data, &current_status, new_status, &now);

    if new_status == "done" && current_status != "done" {
        // Moving to done always releases any outstanding claim lease: a
        // finished task has nothing left to protect from concurrent work.
        // Record a task.released event, mirroring handoff_release_task, so
        // the event log reflects the lease being given up here too.
        if let Some(lock) = data.lock.take() {
            let _ = crate::storage::events::append_event(
                handoff_dir,
                crate::storage::events::EventRecord {
                    ts: Utc::now().to_rfc3339(),
                    event: "task.released".to_string(),
                    task_id: Some(task_id.to_string()),
                    agent_id: Some(lock.agent_id.clone()),
                    session_id: Some(lock.session_id),
                    detail: Some("revert_status=done".to_string()),
                },
            );
            // Same bookkeeping as handoff_release_task (t250.6, FR-2.6): the
            // lock owner's AgentRecord.claimed_tasks must drop this task too,
            // since a done task can no longer be "claimed". Best-effort, same
            // rationale as the event log above.
            let _ =
                crate::storage::agents::remove_claimed_task(handoff_dir, &lock.agent_id, task_id);
        }
    }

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

    // FR-502: record the committed transition. Best-effort (same rationale as
    // the lease events above): the write already landed, so a log failure
    // must not fail the update.
    let _ = crate::storage::events::append_status_changed(
        handoff_dir,
        task_id,
        &current_status,
        new_status,
        agent_id,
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
    let review_transition = ReviewTransition::of(&current_status, new_status, &data);
    Ok(UpdateLockedResult {
        msg,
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
/// - the patch uses `notes_append`, which adds to the notes and is how a
///   finished task is meant to be annotated.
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
    if force || !matches!(current_status, "done" | "review") {
        return Vec::new();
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
            list_overwrite(field, !stored.is_empty() && &sent != stored);
        }
    }
    warnings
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

/// M2-13 (wiki/260 §3.4 `block` mode): loads a fresh `DocSet` + run cache and
/// computes `task_id`'s requirement-link blockers against this call's
/// *post*-diff link set — `existing_task_links` as read at the top of this
/// request, projected through `diff` (when this same call also carries
/// `requirement_ids`) via [`effective_requirement_links_after_diff`], or
/// `existing_task_links` unchanged when `diff` is `None` (no
/// `requirement_ids` in this call at all).
///
/// Review round 2 MAJOR rework: before this fix, `block` mode's pre-check
/// always gated on `existing_task_links` even when the same call's own
/// `requirement_ids` diff was about to change them — see
/// [`effective_requirement_links_after_diff`]'s doc comment for the two
/// wrong outcomes that produced.
///
/// Returns the loaded `DocSet` alongside the view so the caller can pass it
/// to `recompute_requirement_dev_stages` afterward instead of loading a
/// second one — safe even when `diff.to_add` was resolved against it here,
/// since that resolution ([`crate::mcp::handlers::docs::preview_added_requirement_links`])
/// is read-only and never mutates the `DocSet`. `None` when this call's
/// post-diff link set is certain to have no `requirement`-type link at all
/// (§3.4: nothing to guard; PR-2 wiki/260 §6 "リンクなし ≤ 10ms" — never pays
/// for a `DocSet::load` in that case).
pub(super) fn load_done_guard_block_check(
    handoff_dir: &std::path::Path,
    task_id: &str,
    existing_task_links: &[TaskLink],
    diff: Option<&RequirementDiff>,
) -> Result<
    Option<(
        crate::storage::docs::DocSet,
        super::done_guard::DoneGuardFindings,
    )>,
> {
    let has_existing_requirement_link = existing_task_links
        .iter()
        .any(|l| l.link_type == "requirement");
    // A `to_add` entry might still resolve to nothing (an unknown/ambiguous
    // stable_id) — only knowable once the `DocSet` below is loaded — but
    // ruling out the "definitely nothing to add" case up front is enough to
    // keep the PR-2 fast path fast.
    let diff_could_add_a_link = diff.is_some_and(|d| !d.to_add.is_empty());
    if !has_existing_requirement_link && !diff_could_add_a_link {
        return Ok(None);
    }
    let doc_set = crate::storage::docs::DocSet::load(handoff_dir)?;
    let effective_links = match diff {
        Some(d) => effective_requirement_links_after_diff(existing_task_links, d, doc_set.docs()),
        None => existing_task_links.to_vec(),
    };
    let findings = done_guard_findings(handoff_dir, doc_set.docs(), task_id, &effective_links)?;
    Ok(findings.map(|f| (doc_set, f)))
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
    propagated_doc_set: Option<crate::storage::docs::DocSet>,
    msg: &mut String,
) -> Result<()> {
    if !task_links.iter().any(|l| l.link_type == "requirement") {
        return Ok(());
    }
    let owned_doc_set;
    let docs: &[crate::storage::docs::DocMetadata] = match &propagated_doc_set {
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
) -> Result<Option<TaskScan>> {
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
        if let Err(e) = append_done_guard_warning(handoff_dir, task_id, task_links, propagated, msg)
        {
            msg.push_str(&format!("\nWarning: done_guard check failed: {e}"));
        }
    }
    outcome
}

fn handle_move(tasks_dir: &std::path::Path, task_id: &str, new_parent_id: &str) -> Result<String> {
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

fn extract_string_array(val: &Value, key: &str) -> Vec<String> {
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

fn extract_schedule(val: &Value) -> Option<Schedule> {
    let sched = val.get("schedule")?;
    if sched.is_null() {
        return None;
    }
    Some(Schedule {
        start_date: sched
            .get("start_date")
            .and_then(|v| v.as_str())
            .map(String::from),
        due_date: sched
            .get("due_date")
            .and_then(|v| v.as_str())
            .map(String::from),
        estimate_hours: sched.get("estimate_hours").and_then(|v| v.as_f64()),
        actual_hours: sched.get("actual_hours").and_then(|v| v.as_f64()),
        remaining_hours: sched.get("remaining_hours").and_then(|v| v.as_f64()),
        milestone: sched
            .get("milestone")
            .and_then(|v| v.as_str())
            .map(String::from),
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
/// sentinel used by the baseline schedule fields).
pub(super) fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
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
            assert!(warn("todo", &before, json!({ field: [] }), false).is_empty());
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
            tmp.path(),
            "warn",
            false,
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
            tmp.path(),
            "warn",
            false,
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
            tmp.path(),
            "warn",
            false,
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
            tmp.path(),
            "warn",
            false,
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
            tmp.path(),
            "warn",
            false,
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
            tmp.path(),
            "warn",
            false,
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
            tmp.path(),
            "warn",
            false,
        )
        .unwrap();

        let events_path = tmp.path().join("events.jsonl");
        let content = std::fs::read_to_string(&events_path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        // Line 0: task.claimed (from claim_task above). Line 1: task.released
        // (from this done transition). Line 2: task.status_changed
        // (in_progress -> done, FR-502).
        assert_eq!(lines.len(), 3);
        let released: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(released["event"], "task.released");
        assert_eq!(released["task_id"], "t1");
        assert_eq!(released["agent_id"], "agent-1");
        let changed: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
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
                    &tmp_path,
                    "warn",
                    false,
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
            tmp.path(),
            "warn",
            false,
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
            tmp.path(),
            "warn",
            false,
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
            tmp.path(),
            "warn",
            false,
        )
        .unwrap();

        let err = handle_update(
            &tasks_dir,
            "t1",
            &serde_json::json!({ "dependencies": ["t2"] }),
            false,
            None,
            tmp.path(),
            "warn",
            false,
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
            "warn",
            false,
            &mut None,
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
            &tasks_dir,
            "t5",
            &serde_json::json!({ "title": "New", "dependencies": ["t99"] }),
            &serde_json::json!({}),
            false,
            tmp.path(),
            "warn",
            false,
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
        apply_requirement_ids_diff(
            &handoff,
            "t1",
            &serde_json::json!({ "requirement_ids": ["REQ-A"] }),
            &existing,
            &mut msg,
        )
        .unwrap();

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

    /// Writes `count` small requirement documents (`doc-0`..`doc-{count-1}`),
    /// each with one `SubItem`. Only `doc-0`'s `REQ-0` is actually linked to
    /// the test's task — the rest exist purely so `propagate_dev_stage_for_task`'s
    /// `DocSet::load` (a full `read_all_docs` pass) has enough real work to
    /// take measurably longer than the task's own (single small JSON file)
    /// read-modify-write. This is what makes the timing assertions below a
    /// genuine structural asymmetry rather than sleep-based luck.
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

    /// Deterministic (no sleep-based timing luck for *ordering* — only a
    /// relative-margin comparison for the timing asymmetry, backed by real
    /// structural work, not a guessed delay):
    ///
    /// 1. Main pre-locks the task's flock itself, then spawns the worker
    ///    thread that calls `handle_update` — the worker blocks queued on
    ///    the flock as the *sole* contender (guaranteed, since the waiter
    ///    thread below doesn't exist yet).
    /// 2. Main releases its pre-lock. The worker (only contender) acquires
    ///    it and proceeds into its own read-modify-write.
    /// 3. Main confirms (bounded polling — proving *that* the worker holds
    ///    it, not catching any narrow window) that the flock is now held,
    ///    then spawns the waiter thread, which blocks on its own
    ///    `lock_exclusive()` call with no other contender — so its wake-up
    ///    is deterministically exactly the worker's `unlock()` call (P-M7:
    ///    unlock happens *before* `propagate_dev_stage_for_task`, not after).
    /// 4. If the flock were (incorrectly) held across propagate, the waiter
    ///    could not acquire it until the *entire* call (RMW + propagate)
    ///    finished, so `waiter_acquired_at` would sit right next to
    ///    `call_end`. Because `make_req_docs` gives propagate real,
    ///    proportional work (a `DocSet::load` over many documents) while the
    ///    task's own RMW touches a single small JSON file, the correct
    ///    (current) behavior instead leaves a comfortable, structural gap:
    ///    the waiter acquires well before the call as a whole finishes.
    #[test]
    fn propagate_dev_stage_runs_after_task_flock_is_released() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        let tasks_dir = handoff.join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::create_dir_all(handoff.join("docs")).unwrap();

        make_req_docs(&handoff, 40);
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

        // Step 1: main pre-locks, guaranteeing the worker below is the sole
        // contender once it tries to acquire the same flock.
        let pre_lock = open_lock_file(&task_dir).unwrap();
        pre_lock.lock_exclusive().unwrap();

        let call_start = std::time::Instant::now();
        let worker_tasks_dir = tasks_dir.clone();
        let worker_handoff = handoff.clone();
        let worker = std::thread::spawn(move || {
            handle_update(
                &worker_tasks_dir,
                "t1",
                &serde_json::json!({ "status": "in_progress" }),
                false,
                None,
                &worker_handoff,
                "warn",
                false,
            )
        });

        // Step 2: release the pre-lock — the worker now acquires it.
        FileExt::unlock(&pre_lock).unwrap();

        // Step 3: bounded polling confirms *that* the worker holds the
        // flock (not a narrow-window race — the worker holds it for the
        // whole RMW, plenty of time for this to observe).
        let confirm_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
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

        let waiter_task_dir = task_dir.clone();
        let waiter = std::thread::spawn(move || {
            let lock_file = open_lock_file(&waiter_task_dir).unwrap();
            // Blocks until the worker's `handle_update` calls unlock() —
            // deterministic: no other contender exists at this point.
            lock_file.lock_exclusive().unwrap();
            let acquired_at = std::time::Instant::now();
            FileExt::unlock(&lock_file).unwrap();
            acquired_at
        });

        let waiter_acquired_at = waiter.join().unwrap();
        worker.join().unwrap().unwrap();
        let call_end = std::time::Instant::now();

        let total = call_end.duration_since(call_start);
        let until_waiter_acquired = waiter_acquired_at.duration_since(call_start);
        assert!(
            until_waiter_acquired < total,
            "waiter must acquire the flock before the overall call finishes: \
             until_waiter_acquired={until_waiter_acquired:?} total={total:?}"
        );
        // Relative margin (not an absolute ms threshold, to stay robust on a
        // slower/busier machine): the waiter must get in well before the
        // *whole* call (RMW + propagate over 40 documents) finishes. If the
        // flock were instead held across propagate, `until_waiter_acquired`
        // would sit right next to `total` (propagate dominates the call's
        // duration), not comfortably under it.
        assert!(
            until_waiter_acquired.as_secs_f64() < total.as_secs_f64() * 0.7,
            "flock does not appear to have been released before propagate ran: \
             until_waiter_acquired={until_waiter_acquired:?} total={total:?} \
             (expected the waiter to acquire the flock well before the full \
             RMW+propagate call finished)"
        );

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
/// truth) — two concurrent `handoff_update_task(requirement_ids=...)` calls
/// on the same task must not each diff against the same stale pre-lock
/// snapshot, or one side's add/remove is silently lost (see
/// `handle_update`'s doc comment on why the diff+apply now runs *inside* the
/// flock whenever `requirement_ids` is present, unlike a `status`-only call).
#[cfg(test)]
mod concurrent_requirement_ids_tests {
    use super::*;
    use crate::storage::docs::{write_doc, DocMetadata, SubItem, Verification, VerificationItem};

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
                &worker_handoff,
                "warn",
                false,
            )
            .unwrap()
        });

        // Release the pre-lock — the worker now acquires it.
        FileExt::unlock(&pre_lock).unwrap();

        // Bounded polling confirms *that* the worker holds the flock before
        // the waiter is spawned, guaranteeing worker-then-waiter ordering.
        let confirm_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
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
                &waiter_handoff,
                "warn",
                false,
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
            &handoff,
            "warn",
            false,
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
            &handoff,
            "warn",
            false,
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
            &handoff,
            "block",
            false,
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
            &handoff,
            "off",
            false,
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
            &handoff,
            "warn",
            false,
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
            &handoff,
            "block",
            false,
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
            &handoff,
            "block",
            true,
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
            &handoff,
            "off",
            false,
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
            &handoff,
            "warn",
            false,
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
            &handoff,
            "block",
            false,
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
            &handoff,
            "block",
            false,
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
            &handoff,
            "block",
            false,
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
            &handoff,
            "block",
            false,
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
            handoff,
            mode,
            false,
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
            &handoff,
            "block",
            false,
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
            tmp,
            "warn",
            false,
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
            tmp,
            "off",
            true,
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
