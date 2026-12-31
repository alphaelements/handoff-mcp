use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde_json::Value;

use super::auto_place::unreadable_plans_warning;
use super::claim_release::{follow_up_expired_leases, reader_deadline};
use super::metrics_plans::Plans;
use super::plan_links::linked_stable_ids;
use super::task_reader::Tasks;
use super::HandlerContext;
use crate::mcp::router::acquire_write_lock_extending;
use crate::roadmap::PLAN_DOC_TYPE;
use crate::storage::agents::{compute_status, list_agents};
use crate::storage::config::{read_config, read_config_lenient, Config, DashboardConfig};
use crate::storage::docs::model::{DocMetadata, SubItem, UNSET_DEV_STAGE};
use crate::storage::docs::read_all_docs_without_migration;
use crate::storage::expand_tilde;
use crate::storage::referrals::read_referral_summaries;
use crate::storage::sessions::{read_active_sessions, read_open_sessions, read_paused_sessions};
use crate::storage::tasks::{build_task_index, build_task_index_with_expiry, TaskIndex, TaskLock};

/// Dev stages that count a requirement as "covered" in a milestone's
/// `requirement_coverage` (`implemented` and everything beyond it). Mirrors
/// `handoff_get_metrics`' definition of `coverage_percent`.
const COVERED_DEV_STAGES: &[&str] = &["implemented", "tested", "verified"];

/// Dev stages that count a plan `SubItem` as tested in a roadmap row's
/// `item_progress.tested` (a subset of [`COVERED_DEV_STAGES`]).
const TESTED_DEV_STAGES: &[&str] = &["tested", "verified"];

/// `handoff_dashboard` scans multiple projects under `scan_dirs`: the argument,
/// else `[dashboard] scan_dirs` of the calling project's config, else the
/// built-in default. Nothing else of the calling project matters here.
pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let mut warnings = Vec::new();
    // `own` is the calling project's section when its `scan_dirs` are used: its
    // depth and exclusions belong to them.
    let (scan_dirs, own): (Vec<String>, Option<DashboardConfig>) =
        match arguments.get("scan_dirs").and_then(|v| v.as_array()) {
            Some(dirs) => (
                dirs.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect(),
                None,
            ),
            None => {
                let (config, warning) = read_config_lenient(&ctx.handoff_dir);
                warnings.extend(warning);
                match config {
                    Some(config) => (config.dashboard.scan_dirs.clone(), Some(config.dashboard)),
                    None => (DashboardConfig::default().scan_dirs, None),
                }
            }
        };

    let mut projects = Vec::new();
    let mut total_active = 0u32;
    let mut total_blocked = 0u32;

    let mut deadline = reader_deadline();
    for scan_dir in &scan_dirs {
        // A relative directory counts from the calling project.
        let expanded = ctx.project_dir.join(expand_tilde(scan_dir));
        let expanded_path = expanded.as_path();

        if !expanded_path.exists() {
            continue;
        }

        let (max_depth, exclude_patterns) =
            resolve_scan_config(expanded_path, arguments, own.as_ref());

        let mut discovered = Vec::new();
        scan_recursive(
            expanded_path,
            1,
            max_depth,
            &exclude_patterns,
            &mut discovered,
        );

        for project_path in discovered {
            let own = is_same_dir(&project_path.join(".handoff"), &ctx.handoff_dir);
            if let Ok(info) = collect_project_info(&project_path, own, &mut deadline) {
                total_active += info["active_tasks"].as_u64().unwrap_or(0) as u32;
                total_blocked += info["blocked_tasks"].as_u64().unwrap_or(0) as u32;
                projects.push(info);
            }
        }
    }

    let mut result = serde_json::json!({
        "projects": projects,
        "total_active_tasks": total_active,
        "total_blocked": total_blocked,
    });
    if !warnings.is_empty() {
        result["warnings"] = serde_json::json!(warnings);
    }

    serde_json::to_string_pretty(&result).context("Failed to serialize dashboard")
}

/// Resolves effective `max_depth` / `exclude_patterns` for a single scan_dir.
///
/// Precedence: explicit tool `arguments` override (applies uniformly across
/// all scan_dirs, since it's an explicit user choice), then `caller` (the
/// calling project's section, given when it says something about depth or
/// exclusions and its `scan_dirs` are the ones scanned), then this scan_dir's
/// own `.handoff/config.toml` (if present), then — in the common umbrella-
/// workspace topology where the scan_dir itself is not a handoff project (e.g.
/// `~/pro/`) — the first *discovered child* project's config within this same
/// scan_dir's subtree, then built-in defaults.
///
/// Scoped to a single `expanded_path` so config discovered under one scan_dir
/// never leaks into sibling scan_dirs in a multi-root dashboard call.
fn resolve_scan_config(
    expanded_path: &Path,
    arguments: &Value,
    caller: Option<&DashboardConfig>,
) -> (usize, Vec<String>) {
    let mut defaults = DashboardConfig::default();

    let own_config_path = expanded_path.join(".handoff").join("config.toml");
    let caller = caller.filter(|c| {
        c.max_depth != DashboardConfig::default().max_depth || !c.exclude_patterns.is_empty()
    });
    if let Some(caller) = caller {
        defaults = caller.clone();
    } else if let Ok(config) = read_config(&own_config_path) {
        defaults = config.dashboard;
    } else {
        // scan_dir itself has no config of its own (typical umbrella-workspace
        // case) — do a discovery pass scoped to this scan_dir's own subtree and
        // look for a child project whose own dashboard config overrides the
        // built-in default, so per-project settings still take effect without
        // requiring an explicit tool argument. Discovery order is filesystem-
        // dependent, so sort child paths for deterministic selection.
        //
        // Probe depth is capped at the caller's explicit max_depth argument
        // (if given) so a shallow-depth request doesn't still pay for a full
        // default-depth (5) filesystem walk just to look for fallback config.
        let probe_depth = arguments
            .get("max_depth")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or_else(|| DashboardConfig::default().max_depth)
            .min(DashboardConfig::default().max_depth);
        let mut discovered = Vec::new();
        scan_recursive(expanded_path, 1, probe_depth, &[], &mut discovered);
        discovered.sort();
        for child_path in discovered {
            let child_config_path = child_path.join(".handoff").join("config.toml");
            if let Ok(config) = read_config(&child_config_path) {
                if config.dashboard.max_depth != DashboardConfig::default().max_depth
                    || !config.dashboard.exclude_patterns.is_empty()
                {
                    defaults = config.dashboard;
                    break;
                }
            }
        }
    }

    let max_depth = arguments
        .get("max_depth")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(defaults.max_depth);

    let exclude_patterns = arguments
        .get("exclude_patterns")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or(defaults.exclude_patterns);

    (max_depth, exclude_patterns)
}

/// Recursively scans `dir` up to `max_depth` levels for `.handoff/config.toml`
/// markers, skipping directories whose name exactly matches an entry in
/// `exclude_patterns`. Never descends into a directory literally named
/// `.handoff` — a project's own bookkeeping tree (tasks/sessions/memory/etc.)
/// can never contain a nested project marker, so walking it would only waste
/// I/O proportional to the project's task/session history.
fn scan_recursive(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    exclude_patterns: &[String],
    results: &mut Vec<PathBuf>,
) {
    if depth > max_depth {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        if !entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".handoff" || exclude_patterns.iter().any(|p| p == name_str.as_ref()) {
            continue;
        }
        let path = entry.path();
        if path.join(".handoff").join("config.toml").exists() {
            results.push(path.clone());
        }
        scan_recursive(&path, depth + 1, max_depth, exclude_patterns, results);
    }
}

/// Whether both paths lead to one directory, also through a link.
fn is_same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// `own`: this is the calling project, whose expired leases are reclaimed.
/// Another project is only read: its expired leases are shown and stay as they
/// are, for a call from that project to reclaim. `deadline` bounds the wait for
/// the documents lock; the wait for the project's writer is added to it.
fn collect_project_info(project_path: &Path, own: bool, deadline: &mut Instant) -> Result<Value> {
    let handoff_dir = project_path.join(".handoff");
    let config = read_config(&handoff_dir.join("config.toml"))?;
    // Only reclaiming leases writes; see `SELF_LOCKING_TOOLS` in the router.
    let _write_lock = own.then(|| acquire_write_lock_extending(&handoff_dir, deadline));

    // Single pass (P-M6, wiki/240-performance-design.md §3 C6 / §4): lease
    // reclamation, the task tree, and the summary all come out of one
    // recursive scan of tasks/ instead of three (a former
    // `scan_expired_leases` pass, a `build_task_index` pass for `summary`,
    // and a `collect_all_tasks` pass for the per-task claim view below).
    // `u32::MAX` (unlimited) matches `collect_all_tasks`'s previous
    // unrestricted view — the dashboard's per-task claim list and lease
    // warnings must see every task, not just the `done_task_limit`-many most
    // recent done tasks that list_tasks/load_context cap their *displayed*
    // tree at.
    let mut expired = Vec::new();
    let tasks_dir = handoff_dir.join("tasks");
    let built = if own {
        build_task_index_with_expiry(&tasks_dir, u32::MAX, &mut expired)
    } else {
        build_task_index(&tasks_dir, u32::MAX)
    };
    let lease_warnings = follow_up_expired_leases(&handoff_dir, &expired, *deadline);
    let (tree, summary) = built?;

    let sessions_dir = handoff_dir.join("sessions");
    let mut sessions = read_open_sessions(&sessions_dir)?;
    sessions.extend(read_active_sessions(&sessions_dir)?);
    let paused = read_paused_sessions(&sessions_dir)?;
    let paused_count = paused.len() as u32;
    sessions.extend(paused);

    let last_session_ended = sessions.last().and_then(|s| s.ended_at.clone());

    let branch = sessions.last().and_then(|s| s.branch.clone());

    let active_tasks = *summary.by_status.get("in_progress").unwrap_or(&0)
        + *summary.by_status.get("todo").unwrap_or(&0)
        + *summary.by_status.get("review").unwrap_or(&0);

    let blocked_tasks = *summary.by_status.get("blocked").unwrap_or(&0);

    let blockers: Vec<String> = sessions
        .iter()
        .flat_map(|s| s.blockers.iter().cloned())
        .collect();

    let unread_referrals = read_referral_summaries(&handoff_dir.join("referrals"), Some("open"))
        .map(|r| r.len() as u32)
        .unwrap_or(0);

    // Agent worktree lookup for claimed tasks' `worktree` field (spec
    // FR-1.6 §3): built once per project so `tasks_with_claims` doesn't
    // re-read the agents/ directory per locked task.
    let agent_records = list_agents(&handoff_dir).unwrap_or_default();

    let (tasks, mut warnings) = tasks_with_claims(&tree, &agent_records);
    warnings.extend(lease_warnings);
    for lease in &expired {
        warnings.push(format!(
            "⚠ LEASE EXPIRED: task {} (lease reclaimed)",
            lease.task_id
        ));
    }

    let agents = agents_summary(&agent_records);

    // Requirement coverage and the roadmap source (plan SubItems) need the layer
    // documents; only read them for a project that actually defines milestones.
    let (docs, unreadable_docs) = if config.milestones.is_empty() {
        Default::default()
    } else {
        read_all_docs_without_migration(&handoff_dir).unwrap_or_else(|e| {
            warnings.push(format!(
                "⚠ MILESTONES: could not read documents, requirement coverage unavailable and roadmap source assumed milestone_fallback (a plan with SubItems cannot be detected): {e}"
            ));
            Default::default()
        })
    };
    warnings.extend(unreadable_plans_warning(&handoff_dir, &unreadable_docs));
    let milestones = milestones_summary(&config, &tree, &docs);
    let plans = Plans::build(&docs, &config.milestones, || {
        Tasks::read(&handoff_dir.join("tasks"))
    })
    .inspect_err(|e| {
        warnings.push(format!(
            "⚠ ROADMAP: could not read tasks, the progress of the plans is left out: {e:#}"
        ));
    })
    .ok();
    let roadmap = roadmap_summary(&config, &tree, &docs, plans.as_ref());

    let mut info = serde_json::json!({
        "name": config.project.name,
        "path": project_path.to_string_lossy(),
        "last_session_ended": last_session_ended,
        "branch": branch,
        "active_tasks": active_tasks,
        "blocked_tasks": blocked_tasks,
        "blockers": blockers,
        "unread_referrals": unread_referrals,
        "paused_sessions": paused_count,
        "tasks": tasks,
        "warnings": warnings,
        "agents": agents,
    });
    // REQ-MS-DASH-001 AC3: a project without milestones keeps the exact
    // pre-milestone shape — no `milestones` key at all.
    if !milestones.is_empty() {
        info["milestones"] = Value::Array(milestones);
    }
    // FR-RM-001/002: the roadmap sits next to `milestones` and only exists for
    // a project that defines milestones (the plan SubItem scan is skipped
    // otherwise, so `docs` is empty and nothing would be worth reporting).
    if let Some(roadmap) = roadmap {
        info["roadmap"] = roadmap;
    }
    Ok(info)
}

/// Builds the per-project `milestones` section (REQ-MS-DASH-001): one row per
/// `[milestones.<name>]` entry, ordered by `order` (unordered last, ties by
/// name — same as `handoff_list_milestones`). Empty when none are defined.
///
/// Row fields: `name`, `version`, `status` (effective, so an unset status
/// reads `planning`), `due` (the milestone `date`), `tasks` (`done`/`total`
/// over tasks whose `schedule.milestone` is this milestone, at any depth) and
/// `requirement_coverage` (`total`/`covered`/`coverage_percent` over
/// requirement SubItems whose effective milestone is this one; `covered` =
/// dev_stage `implemented` or beyond). `coverage_percent` is `null` — not 0 —
/// for a milestone with no requirements, since there is nothing to cover.
fn milestones_summary(config: &Config, tree: &[TaskIndex], docs: &[DocMetadata]) -> Vec<Value> {
    ordered_milestone_names(config)
        .into_iter()
        .map(|name| {
            let ms = &config.milestones[name];
            let (done, total) = milestone_task_counts(tree, name);
            let (req_total, req_covered) = milestone_requirement_counts(docs, name);
            let coverage_percent = (req_total > 0)
                .then(|| (req_covered as f64 / req_total as f64 * 1000.0).round() / 10.0);
            serde_json::json!({
                "name": name,
                "version": ms.version,
                "status": ms.effective_status(),
                "due": ms.date,
                "tasks": { "done": done, "total": total },
                "requirement_coverage": {
                    "total": req_total,
                    "covered": req_covered,
                    "coverage_percent": coverage_percent,
                },
            })
        })
        .collect()
}

/// Milestone names ordered by `order` (unordered last, ties by name) — the one
/// ordering shared by the `milestones` and `roadmap` sections.
fn ordered_milestone_names(config: &Config) -> Vec<&String> {
    let mut names: Vec<&String> = config.milestones.keys().collect();
    names.sort_by_key(|n| {
        let order = config.milestones[*n].order;
        (order.is_none(), order, *n)
    });
    names
}

/// Builds the per-project `roadmap` section (FR-RM-001/002, SPEC-RBFIX-010..013):
/// `{ source, milestones[, plan_doc_id, plan_slug] }`. `None` when the project defines no
/// milestones (same omission rule as the `milestones` section).
///
/// `source` is `plan_subitems` when a `doc_type: plan` document has at least
/// one requirement SubItem (a `stable_id`; `plan_doc_id`/`plan_slug` then name the
/// most recently updated such plan), otherwise `milestone_fallback`. The milestone
/// rows are returned in both cases. Each row carries `name`, `status`
/// (effective), `date`, `version`, `description`, `depends_on` (as written in
/// config.toml, not validated) and `progress` = `{ done, total, rate }`, where
/// `rate` is `done / total` and `0` for a milestone with no task so the field
/// is always a number.
///
/// In `plan_subitems` mode (FR-PLA-004) every row also carries
/// `item_progress` = `{ total, implemented, tested }`, counted from the
/// `dev_stage`s of the items of every plan (FR-RMAP-012), and its `tasks` are
/// ordered by the `order` of the `SubItem`s of the selected plan they link to.
/// `progress` stays task-count based.
///
/// With a plan item in any plan the roadmap also carries `plans` and
/// `off_roadmap` (SPEC-RMAP-009). `plans` is `None` when the tasks could not be
/// read; the keys that need them are then left out.
///
/// In `milestone_fallback` mode (FR-PLA-022) the roadmap carries
/// `migration_available: true` (omitted in `plan_subitems` mode).
pub(super) fn roadmap_summary(
    config: &Config,
    tree: &[TaskIndex],
    docs: &[DocMetadata],
    plans: Option<&Plans>,
) -> Option<Value> {
    if config.milestones.is_empty() {
        return None;
    }
    let plan = latest_plan_with_subitems(docs);
    let item_orders = plan.map(plan_item_orders).unwrap_or_default();
    let rows: Vec<Value> = ordered_milestone_names(config)
        .into_iter()
        .map(|name| {
            let ms = &config.milestones[name];
            let (done, total) = milestone_task_counts(tree, name);
            let rate = if total == 0 {
                0.0
            } else {
                f64::from(done) / f64::from(total)
            };
            let mut row = serde_json::json!({
                "name": name,
                "status": ms.effective_status(),
                "date": ms.date,
                "version": ms.version,
                "description": ms.description,
                "depends_on": ms.depends_on,
                "progress": { "done": done, "total": total, "rate": rate },
                "tasks": milestone_tasks(tree, name, &item_orders),
            });
            if let (Some(_), Some(plans)) = (plan, plans) {
                row["item_progress"] = plan_item_progress(plans, name);
            }
            row
        })
        .collect();

    let mut roadmap = serde_json::json!({
        "source": "milestone_fallback",
        "milestones": rows,
    });
    if let Some(plan) = plan {
        roadmap["source"] = Value::String("plan_subitems".into());
        roadmap["plan_doc_id"] = Value::String(plan.id.clone());
        roadmap["plan_slug"] = Value::String(plan.slug.clone());
    } else {
        // FR-PLA-022: a plan document would switch the roadmap to
        // `plan_subitems`; the key is omitted (not `false`) once it has.
        roadmap["migration_available"] = Value::Bool(true);
    }
    if let Some(plans) = plans {
        plans.add_to(&mut roadmap);
    }
    Some(roadmap)
}

/// Every `SubItem` (with a `stable_id`) of `doc`, in document order.
fn doc_sub_items(doc: &DocMetadata) -> impl Iterator<Item = &SubItem> {
    doc.verification
        .iter()
        .flat_map(|v| &v.items)
        .flat_map(|i| &i.sub_items)
        .filter(|s| s.stable_id.is_some())
}

/// FR-PLA-004: `{ total, implemented, tested }` over the items of every plan
/// whose effective milestone is `milestone`. `implemented` covers
/// [`COVERED_DEV_STAGES`], `tested` the [`TESTED_DEV_STAGES`] subset; an unset
/// `dev_stage` counts as `not_started`, so `tested <= implemented <= total`.
fn plan_item_progress(plans: &Plans, milestone: &str) -> Value {
    let (mut total, mut implemented, mut tested) = (0u32, 0u32, 0u32);
    for stage in plans.item_stages(milestone) {
        total += 1;
        implemented += u32::from(COVERED_DEV_STAGES.contains(&stage));
        tested += u32::from(TESTED_DEV_STAGES.contains(&stage));
    }
    serde_json::json!({ "total": total, "implemented": implemented, "tested": tested })
}

/// `stable_id -> order` of the `SubItem`s of `plan` that carry an order.
fn plan_item_orders(plan: &DocMetadata) -> HashMap<String, u32> {
    doc_sub_items(plan)
        .filter_map(|s| Some((s.stable_id.clone()?, s.plan_order()?)))
        .collect()
}

/// The most recently updated `doc_type: plan` document that has at least one
/// requirement SubItem (one with a `stable_id`). Ties on `updated_at` resolve
/// to the lexicographically smaller slug so the choice is deterministic.
fn latest_plan_with_subitems(docs: &[DocMetadata]) -> Option<&DocMetadata> {
    docs.iter()
        .filter(|d| d.doc_type == "plan")
        .filter(|d| {
            d.verification.as_ref().is_some_and(|v| {
                v.items
                    .iter()
                    .flat_map(|i| &i.sub_items)
                    .any(|s| s.stable_id.is_some())
            })
        })
        .max_by(|a, b| {
            a.updated_at
                .cmp(&b.updated_at)
                .then_with(|| b.slug.cmp(&a.slug))
        })
}

/// The tasks of `nodes` (recursively, tree order) scheduled on `milestone`, as
/// `{ id, title, status, start_date, due_date }`; a date the task lacks is
/// `null`, so the keys are always present.
///
/// SPEC-PLA-007: with plan `item_orders`, a task linked (requirement link) to
/// ordered `SubItem`s sorts by the smallest such order; tasks with no ordered
/// link keep their tree order after the ordered ones (the sort is stable).
fn milestone_tasks(
    nodes: &[TaskIndex],
    milestone: &str,
    item_orders: &HashMap<String, u32>,
) -> Vec<Value> {
    let mut found: Vec<&TaskIndex> = Vec::new();
    collect_milestone_tasks(nodes, milestone, &mut found);
    if !item_orders.is_empty() {
        found.sort_by_key(|node| {
            let order = linked_stable_ids(&node.task_links, false)
                .iter()
                .filter_map(|id| item_orders.get(id).copied())
                .min();
            (order.is_none(), order)
        });
    }
    found
        .into_iter()
        .map(|node| {
            let schedule = node.schedule.as_ref();
            serde_json::json!({
                "id": node.id,
                "title": node.title,
                "status": node.status,
                "start_date": schedule.and_then(|s| s.start_date.as_deref()),
                "due_date": schedule.and_then(|s| s.due_date.as_deref()),
            })
        })
        .collect()
}

fn collect_milestone_tasks<'a>(
    nodes: &'a [TaskIndex],
    milestone: &str,
    out: &mut Vec<&'a TaskIndex>,
) {
    for node in nodes {
        if node.schedule.as_ref().and_then(|s| s.milestone.as_deref()) == Some(milestone) {
            out.push(node);
        }
        collect_milestone_tasks(&node.children, milestone, out);
    }
}

/// `(done, total)` over every task in `nodes` (recursively) scheduled on
/// `milestone`.
fn milestone_task_counts(nodes: &[TaskIndex], milestone: &str) -> (u32, u32) {
    nodes.iter().fold((0, 0), |(done, total), node| {
        let on_milestone =
            node.schedule.as_ref().and_then(|s| s.milestone.as_deref()) == Some(milestone);
        let (child_done, child_total) = milestone_task_counts(&node.children, milestone);
        (
            done + child_done + u32::from(on_milestone && node.status == "done"),
            total + child_total + u32::from(on_milestone),
        )
    })
}

/// `(total, covered)` over requirement SubItems (those with a `stable_id`,
/// outside plan documents) whose effective milestone is `milestone`.
fn milestone_requirement_counts(docs: &[DocMetadata], milestone: &str) -> (u32, u32) {
    let mut total = 0;
    let mut covered = 0;
    for doc in docs.iter().filter(|d| d.doc_type != PLAN_DOC_TYPE) {
        let Some(verification) = &doc.verification else {
            continue;
        };
        for sub in verification.items.iter().flat_map(|i| &i.sub_items) {
            if sub.stable_id.is_none() || sub.effective_milestone(doc) != Some(milestone) {
                continue;
            }
            total += 1;
            let stage = sub.dev_stage.as_deref().unwrap_or(UNSET_DEV_STAGE);
            if COVERED_DEV_STAGES.contains(&stage) {
                covered += 1;
            }
        }
    }
    (total, covered)
}

/// Builds the per-task claim view (spec FR-1.6 §1-2) plus the project's
/// stale/expired lease warnings. A task with no `lock` renders with none of
/// `claimed_by`/`lease_remaining`/`worktree` present, preserving the exact
/// pre-t240.11 shape for unlocked tasks (done_criteria #3).
///
/// Flattens the `TaskIndex` tree `build_task_index_with_expiry` already
/// built for this call (P-M6, wiki/240-performance-design.md §3 C6 / §4)
/// instead of walking `tasks/` again via `collect_all_tasks` — the tree
/// already carries `lock` per node (see `TaskIndex::lock`), so no second
/// disk pass is needed.
fn tasks_with_claims(
    tree: &[crate::storage::tasks::TaskIndex],
    agent_records: &[crate::storage::agents::AgentRecord],
) -> (Vec<Value>, Vec<String>) {
    let now = Utc::now();
    let mut tasks = Vec::new();
    let mut warnings = Vec::new();

    flatten_task_claims(tree, agent_records, now, &mut tasks, &mut warnings);

    (tasks, warnings)
}

/// Recursive flattening step for [`tasks_with_claims`]: visits every node in
/// `nodes` (and its children) exactly once, appending one claim-view JSON
/// object per task to `tasks` and any lease warning to `warnings`.
fn flatten_task_claims(
    nodes: &[crate::storage::tasks::TaskIndex],
    agent_records: &[crate::storage::agents::AgentRecord],
    now: DateTime<Utc>,
    tasks: &mut Vec<Value>,
    warnings: &mut Vec<String>,
) {
    for node in nodes {
        let mut task_json = serde_json::json!({
            "id": node.id,
            "title": node.title,
            "status": node.status,
        });

        if let Some(lock) = &node.lock {
            task_json["claimed_by"] = serde_json::json!(lock.agent_id);
            task_json["lease_remaining"] = serde_json::json!(format_lease_remaining(lock, now));
            if let Some(worktree) = agent_records
                .iter()
                .find(|a| a.agent_id == lock.agent_id)
                .map(|a| a.worktree.to_string_lossy().to_string())
            {
                task_json["worktree"] = serde_json::json!(worktree);
            }

            if let Some(warning) = lease_warning(&node.id, lock, now) {
                warnings.push(warning);
            }
        }

        tasks.push(task_json);
        flatten_task_claims(&node.children, agent_records, now, tasks, warnings);
    }
}

/// A lease that has already passed `lease_expires_at` gets `"⚠ LEASE
/// EXPIRED"`; one that has not yet expired but has less than one full TTL of
/// buffer left (i.e. it has been claimed for more than its own
/// `lease_ttl_seconds`, mirroring how [`compute_status`] classifies an agent
/// heartbeat as `Stale` once it exceeds its own TTL window) gets `"⚠
/// STALE"`. Only called for tasks that carry a `lock` — `claim_task` always
/// transitions a task to `in_progress` when it sets one, so in practice this
/// only ever fires for `in_progress` tasks, matching the task spec.
fn lease_warning(task_id: &str, lock: &TaskLock, now: DateTime<Utc>) -> Option<String> {
    let expires_at = DateTime::parse_from_rfc3339(&lock.lease_expires_at)
        .ok()?
        .with_timezone(&Utc);
    let remaining = (expires_at - now).num_seconds();

    if remaining <= 0 {
        Some(format!(
            "⚠ LEASE EXPIRED: task {task_id} (agent {})",
            lock.agent_id
        ))
    } else if remaining < lock.lease_ttl_seconds as i64 {
        Some(format!("⚠ STALE: task {task_id} (agent {})", lock.agent_id))
    } else {
        None
    }
}

/// Formats remaining lease time as a coarse human-readable string
/// (`"25m"`, `"1h"`, `"expired"`). Coarse because a dashboard consumer only
/// needs "about how long", not second-level precision.
fn format_lease_remaining(lock: &TaskLock, now: DateTime<Utc>) -> String {
    let expires_at = match DateTime::parse_from_rfc3339(&lock.lease_expires_at) {
        Ok(dt) => dt.with_timezone(&Utc),
        Err(_) => return "unknown".to_string(),
    };
    let remaining = (expires_at - now).num_seconds();
    if remaining <= 0 {
        return "expired".to_string();
    }
    if remaining < 3600 {
        format!("{}m", (remaining + 59) / 60)
    } else {
        format!("{}h", (remaining + 3599) / 3600)
    }
}

/// Builds the `## Agents` section (spec FR-1.6 §3). Returns an empty vec
/// (never an error) when `.handoff/agents/` does not exist, so a project
/// with no registered agents renders identically to before t240.11
/// (done_criteria #4/#6).
fn agents_summary(agent_records: &[crate::storage::agents::AgentRecord]) -> Vec<Value> {
    let now = Utc::now();
    agent_records
        .iter()
        .map(|a| {
            serde_json::json!({
                "agent_id": a.agent_id,
                "status": compute_status(a, now),
                "worktree": a.worktree,
                "claimed_tasks": a.claimed_tasks,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::config::MilestoneConfig;
    use crate::storage::docs::model::{SubItem, Verification, VerificationItem};

    fn config_with(milestones: Vec<(&str, MilestoneConfig)>) -> Config {
        let mut config = Config::new("p", "");
        config.milestones = milestones
            .into_iter()
            .map(|(n, m)| (n.to_string(), m))
            .collect();
        config
    }

    fn task(
        id: &str,
        status: &str,
        milestone: Option<&str>,
        children: Vec<TaskIndex>,
    ) -> TaskIndex {
        let mut v = serde_json::json!({ "id": id, "title": id, "status": status });
        if let Some(m) = milestone {
            v["schedule"] = serde_json::json!({ "milestone": m });
        }
        let mut t: TaskIndex = serde_json::from_value(v).unwrap();
        t.children = children;
        t
    }

    /// `roadmap_summary` over tasks that are in memory.
    fn summary(config: &Config, tree: &[TaskIndex], docs: &[DocMetadata]) -> Option<Value> {
        let plans = Plans::build(docs, &config.milestones, || {
            Ok(Tasks {
                tree: tree.to_vec(),
                ..Default::default()
            })
        })
        .unwrap();
        roadmap_summary(config, tree, docs, Some(&plans))
    }

    fn requirement(id: &str, stage: Option<&str>, milestone: Option<&str>) -> SubItem {
        SubItem {
            stable_id: Some(id.to_string()),
            dev_stage: stage.map(String::from),
            milestone: milestone.map(String::from),
            ..Default::default()
        }
    }

    fn doc(milestone: Option<&str>, subs: Vec<SubItem>) -> DocMetadata {
        let mut d = DocMetadata::new(
            "d".into(),
            "d".into(),
            "D".into(),
            "requirement".into(),
            "2026-10-26T00:00:00Z".into(),
        );
        d.milestone = milestone.map(String::from);
        let item: VerificationItem = serde_json::from_value(serde_json::json!({
            "heading": "h", "status": "pending", "sub_items": subs,
        }))
        .unwrap();
        d.verification = Some(Verification {
            status: "pending".into(),
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![item],
        });
        d
    }

    fn ms(
        version: &str,
        status: Option<&str>,
        date: Option<&str>,
        order: Option<i64>,
    ) -> MilestoneConfig {
        MilestoneConfig {
            version: Some(version.into()),
            status: status.map(String::from),
            date: date.map(String::from),
            order,
            ..Default::default()
        }
    }

    /// REQ-MS-DASH-001 AC2: name, version, status, due, task progress and
    /// requirement coverage all appear on the row.
    #[test]
    fn row_carries_status_due_task_progress_and_requirement_coverage() {
        let config = config_with(vec![(
            "v0-1",
            ms("0.44.0", Some("active"), Some("2026-12-01"), None),
        )]);
        let tree = vec![task("t1", "done", Some("v0-1"), vec![])];
        let docs = vec![doc(
            None,
            vec![requirement("REQ-A", Some("tested"), Some("v0-1"))],
        )];

        let rows = milestones_summary(&config, &tree, &docs);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row["name"], "v0-1");
        assert_eq!(row["version"], "0.44.0");
        assert_eq!(row["status"], "active");
        assert_eq!(row["due"], "2026-12-01");
        assert_eq!(row["tasks"], serde_json::json!({ "done": 1, "total": 1 }));
        assert_eq!(row["requirement_coverage"]["total"], 1);
        assert_eq!(row["requirement_coverage"]["covered"], 1);
        assert_eq!(row["requirement_coverage"]["coverage_percent"], 100.0);
    }

    /// AC3 (unit level): no milestones defined -> no rows.
    #[test]
    fn no_milestones_yields_no_rows() {
        let tree = [task("t1", "done", None, vec![])];
        assert!(milestones_summary(&config_with(vec![]), &tree, &[]).is_empty());
    }

    /// Task counts: only tasks on the milestone, nested ones included, `done`
    /// is the only status that counts as done.
    #[test]
    fn task_progress_counts_nested_tasks_on_the_milestone_only() {
        let tree = vec![
            task(
                "t1",
                "in_progress",
                Some("a"),
                vec![
                    task("t1.1", "done", Some("a"), vec![]),
                    task("t1.2", "done", Some("b"), vec![]),
                ],
            ),
            task("t2", "done", Some("a"), vec![]),
            task("t3", "skipped", Some("a"), vec![]),
            task("t4", "done", None, vec![]),
        ];
        assert_eq!(milestone_task_counts(&tree, "a"), (2, 4));
        assert_eq!(milestone_task_counts(&tree, "b"), (1, 1));
        assert_eq!(milestone_task_counts(&tree, "missing"), (0, 0));
    }

    /// Coverage: implemented/tested/verified are covered; unset dev_stage is
    /// not_started; the SubItem milestone beats the document fallback; items
    /// without a stable_id are not requirements.
    #[test]
    fn requirement_coverage_uses_effective_milestone_and_covered_stages() {
        let docs = vec![
            doc(
                Some("a"),
                vec![
                    requirement("R1", Some("implemented"), None),
                    requirement("R2", Some("in_progress"), None),
                    requirement("R3", None, None),
                    requirement("R4", Some("verified"), Some("b")),
                    SubItem {
                        dev_stage: Some("verified".into()),
                        ..Default::default()
                    },
                ],
            ),
            doc(None, vec![requirement("R5", Some("tested"), Some("a"))]),
        ];
        assert_eq!(milestone_requirement_counts(&docs, "a"), (4, 2));
        assert_eq!(milestone_requirement_counts(&docs, "b"), (1, 1));
    }

    /// An empty milestone shows zero tasks and a null (not 0) percentage;
    /// partial coverage rounds to one decimal.
    #[test]
    fn empty_milestone_has_zero_tasks_and_null_coverage_percent() {
        let config = config_with(vec![("empty", MilestoneConfig::default())]);
        let rows = milestones_summary(&config, &[], &[]);
        assert_eq!(
            rows[0]["tasks"],
            serde_json::json!({ "done": 0, "total": 0 })
        );
        assert_eq!(rows[0]["requirement_coverage"]["total"], 0);
        assert!(rows[0]["requirement_coverage"]["coverage_percent"].is_null());
        assert_eq!(rows[0]["status"], "planning");
        assert!(rows[0]["version"].is_null());
        assert!(rows[0]["due"].is_null());

        let config = config_with(vec![("m", MilestoneConfig::default())]);
        let docs = vec![doc(
            None,
            vec![
                requirement("R1", Some("tested"), Some("m")),
                requirement("R2", None, Some("m")),
                requirement("R3", None, Some("m")),
            ],
        )];
        let rows = milestones_summary(&config, &[], &docs);
        assert_eq!(rows[0]["requirement_coverage"]["coverage_percent"], 33.3);
    }

    /// Rows are ordered by `order`, unordered last, ties by name.
    #[test]
    fn rows_are_ordered_like_list_milestones() {
        let config = config_with(vec![
            ("zz", ms("1", None, None, Some(1))),
            ("bb", ms("2", None, None, None)),
            ("aa", ms("3", None, None, None)),
            ("first", ms("4", None, None, Some(0))),
        ]);
        let names: Vec<String> = milestones_summary(&config, &[], &[])
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, ["first", "zz", "aa", "bb"]);
    }

    /// SPEC-RBFIX-010/011: row fields, effective status, depends_on, progress
    /// rate (0 for an empty milestone), tasks on undefined milestones ignored.
    #[test]
    fn roadmap_rows_carry_metadata_depends_on_and_progress_rate() {
        let mut m2 = ms("0.2.0", None, Some("2027-01-15"), Some(2));
        m2.depends_on = vec!["m1".into()];
        m2.description = Some("D".into());
        let config = config_with(vec![
            ("m1", ms("0.1.0", Some("active"), None, Some(1))),
            ("m2", m2),
        ]);
        let tree = vec![
            task(
                "a",
                "done",
                Some("m2"),
                vec![task("a1", "done", Some("m2"), vec![])],
            ),
            task("b", "todo", Some("m2"), vec![]),
            task("c", "todo", Some("m2"), vec![]),
            task("d", "done", Some("nope"), vec![]),
        ];
        let roadmap = summary(&config, &tree, &[]).unwrap();
        assert_eq!(roadmap["source"], "milestone_fallback");
        let rows = roadmap["milestones"].as_array().unwrap();
        assert_eq!(rows[0]["name"], "m1");
        assert_eq!(rows[0]["status"], "active");
        assert_eq!(
            rows[0]["progress"],
            serde_json::json!({"done": 0, "total": 0, "rate": 0.0})
        );
        assert_eq!(rows[1]["status"], "planning");
        assert_eq!(rows[1]["date"], "2027-01-15");
        assert_eq!(rows[1]["description"], "D");
        assert_eq!(rows[1]["depends_on"], serde_json::json!(["m1"]));
        assert_eq!(
            rows[1]["progress"],
            serde_json::json!({"done": 2, "total": 4, "rate": 0.5})
        );
    }

    /// t472: every roadmap row lists its tasks (nested ones included, in tree
    /// order) with status and dates, `null` for a date the task does not have,
    /// so a client can draw the milestone without reading any plan document.
    #[test]
    fn roadmap_rows_list_their_tasks_with_status_and_dates() {
        let config = config_with(vec![
            ("m1", ms("0.1.0", None, None, Some(1))),
            ("m2", ms("0.2.0", None, None, Some(2))),
        ]);
        let mut dated = task("a1", "done", Some("m1"), vec![]);
        dated.schedule = serde_json::from_value(serde_json::json!({
            "milestone": "m1", "start_date": "2026-11-01", "due_date": "2026-11-10"
        }))
        .unwrap();
        let tree = vec![
            task(
                "a",
                "in_progress",
                Some("m1"),
                vec![dated, task("a2", "todo", Some("m2"), vec![])],
            ),
            task("z", "todo", None, vec![]),
        ];
        let roadmap = summary(&config, &tree, &[]).unwrap();
        let rows = roadmap["milestones"].as_array().unwrap();
        assert_eq!(
            rows[0]["tasks"],
            serde_json::json!([
                { "id": "a", "title": "a", "status": "in_progress",
                  "start_date": null, "due_date": null },
                { "id": "a1", "title": "a1", "status": "done",
                  "start_date": "2026-11-01", "due_date": "2026-11-10" },
            ])
        );
        assert_eq!(rows[1]["tasks"].as_array().unwrap().len(), 1);
        assert_eq!(rows[1]["tasks"][0]["id"], "a2");
    }

    /// t472: a milestone with no task has an empty `tasks` array, not a
    /// missing key.
    #[test]
    fn roadmap_row_of_an_empty_milestone_has_an_empty_task_list() {
        let config = config_with(vec![("m1", ms("0.1.0", None, None, None))]);
        let roadmap = summary(&config, &[], &[]).unwrap();
        assert_eq!(roadmap["milestones"][0]["tasks"], serde_json::json!([]));
    }

    #[test]
    fn roadmap_is_none_without_milestones() {
        assert!(summary(&config_with(vec![]), &[], &[]).is_none());
    }

    /// SPEC-RBFIX-012: only a `plan` doc with a requirement SubItem switches
    /// the source; among several the latest `updated_at` wins.
    #[test]
    fn roadmap_source_switches_only_for_plan_docs_with_subitems() {
        let config = config_with(vec![("m1", ms("0.1.0", None, None, None))]);
        let sub = || vec![requirement("R-1", None, None)];
        let mut spec = doc(None, sub());
        spec.id = "spec-id".into();
        let mut empty_plan = doc(None, vec![]);
        empty_plan.doc_type = "plan".into();
        let docs = vec![spec.clone(), empty_plan.clone()];
        assert_eq!(
            summary(&config, &[], &docs).unwrap()["source"],
            "milestone_fallback"
        );

        let mut old = doc(None, sub());
        old.doc_type = "plan".into();
        old.id = "old-id".into();
        old.slug = "old".into();
        old.updated_at = "2026-01-01T00:00:00Z".into();
        let mut new = old.clone();
        new.id = "new-id".into();
        new.slug = "new".into();
        new.updated_at = "2026-02-01T00:00:00Z".into();
        let docs = vec![spec, empty_plan, new, old];
        let roadmap = summary(&config, &[], &docs).unwrap();
        assert_eq!(roadmap["source"], "plan_subitems");
        assert_eq!(roadmap["plan_doc_id"], "new-id");
        assert_eq!(roadmap["plan_slug"], "new");
        assert_eq!(roadmap["milestones"].as_array().unwrap().len(), 1);
    }

    fn plan(milestone: Option<&str>, subs: Vec<SubItem>) -> DocMetadata {
        let mut d = doc(milestone, subs);
        d.doc_type = "plan".into();
        d
    }

    fn ordered(id: &str, order: u32, stage: Option<&str>, milestone: Option<&str>) -> SubItem {
        SubItem {
            tree_order: Some(order),
            ..requirement(id, stage, milestone)
        }
    }

    fn linked_task(id: &str, milestone: &str, stable_ids: &[&str]) -> TaskIndex {
        let mut t = task(id, "todo", Some(milestone), vec![]);
        t.task_links = stable_ids
            .iter()
            .map(|sid| crate::storage::tasks::TaskLink {
                target: (*sid).to_string(),
                link_type: "requirement".to_string(),
                label: Some((*sid).to_string()),
                ..Default::default()
            })
            .collect();
        t
    }

    fn one_milestone_config() -> Config {
        config_with(vec![("m1", ms("0.1.0", None, None, None))])
    }

    /// SPEC-PLA-004 AC1/AC2: counts by dev_stage; unset counts as not_started.
    #[test]
    fn item_progress_counts_total_implemented_and_tested() {
        let docs = vec![plan(
            Some("m1"),
            vec![
                requirement("PL-1", Some("not_started"), None),
                requirement("PL-2", Some("implemented"), None),
                requirement("PL-3", Some("tested"), None),
                requirement("PL-4", Some("verified"), None),
                requirement("PL-5", None, None),
            ],
        )];
        let roadmap = summary(&one_milestone_config(), &[], &docs).unwrap();
        assert_eq!(
            roadmap["milestones"][0]["item_progress"],
            serde_json::json!({ "total": 5, "implemented": 3, "tested": 2 })
        );
    }

    /// SPEC-PLA-004 AC3: the SubItem's own milestone beats the document's;
    /// SubItems of another milestone or without a stable_id are not counted.
    #[test]
    fn item_progress_uses_effective_milestone_and_skips_items_without_id() {
        let config = config_with(vec![
            ("m1", ms("0.1.0", None, None, None)),
            ("m2", ms("0.2.0", None, None, None)),
        ]);
        let docs = vec![plan(
            Some("m1"),
            vec![
                requirement("PL-1", Some("tested"), None),
                requirement("PL-2", Some("tested"), Some("m2")),
                SubItem {
                    dev_stage: Some("tested".into()),
                    ..Default::default()
                },
            ],
        )];
        let rows = summary(&config, &[], &docs).unwrap()["milestones"].clone();
        assert_eq!(
            rows[0]["item_progress"],
            serde_json::json!({ "total": 1, "implemented": 1, "tested": 1 })
        );
        assert_eq!(
            rows[1]["item_progress"],
            serde_json::json!({ "total": 1, "implemented": 1, "tested": 1 })
        );
    }

    /// FR-RMAP-012: the items of every plan count, not those of the selected
    /// plan alone; other documents do not.
    #[test]
    fn item_progress_counts_every_plan_and_no_other_document() {
        let mut older = plan(Some("m1"), vec![requirement("PL-9", Some("tested"), None)]);
        older.id = "old".into();
        older.slug = "old".into();
        older.updated_at = "2026-01-01T00:00:00Z".into();
        let mut newer = plan(Some("m1"), vec![requirement("PL-1", None, None)]);
        newer.id = "new".into();
        newer.slug = "new".into();
        newer.updated_at = "2026-02-01T00:00:00Z".into();
        let spec = doc(Some("m1"), vec![requirement("REQ-1", Some("tested"), None)]);
        let roadmap = summary(&one_milestone_config(), &[], &[older, newer, spec]).unwrap();
        assert_eq!(
            roadmap["milestones"][0]["item_progress"],
            serde_json::json!({ "total": 2, "implemented": 1, "tested": 1 })
        );
    }

    /// SPEC-PLA-004 AC4: no `item_progress` in the fallback mode.
    #[test]
    fn item_progress_absent_in_milestone_fallback_mode() {
        let docs = vec![doc(Some("m1"), vec![requirement("REQ-1", None, None)])];
        let roadmap = summary(&one_milestone_config(), &[], &docs).unwrap();
        assert_eq!(roadmap["source"], "milestone_fallback");
        assert!(roadmap["milestones"][0].get("item_progress").is_none());
    }

    /// SPEC-PLA-017 AC1/AC3: `migration_available` is `true` in the fallback
    /// mode and the existing roadmap keys keep their shape.
    #[test]
    fn migration_available_is_true_in_milestone_fallback_mode() {
        let docs = vec![doc(Some("m1"), vec![requirement("REQ-1", None, None)])];
        let roadmap = summary(&one_milestone_config(), &[], &docs).unwrap();
        assert_eq!(roadmap["source"], "milestone_fallback");
        assert_eq!(roadmap["migration_available"], serde_json::json!(true));
        assert!(roadmap["milestones"].is_array());
    }

    /// SPEC-PLA-017 AC2: the key is omitted (not `false`) in `plan_subitems`.
    #[test]
    fn migration_available_is_absent_in_plan_subitems_mode() {
        let docs = vec![plan(Some("m1"), vec![requirement("PL-1", None, None)])];
        let roadmap = summary(&one_milestone_config(), &[], &docs).unwrap();
        assert_eq!(roadmap["source"], "plan_subitems");
        assert!(roadmap.get("migration_available").is_none());
    }

    /// SPEC-PLA-007 AC3: a milestone without SubItems carries zeros.
    #[test]
    fn item_progress_is_zero_for_a_milestone_without_subitems() {
        let config = config_with(vec![
            ("m1", ms("0.1.0", None, None, None)),
            ("m2", ms("0.2.0", None, None, None)),
        ]);
        let docs = vec![plan(Some("m1"), vec![requirement("PL-1", None, None)])];
        let rows = summary(&config, &[], &docs).unwrap()["milestones"].clone();
        assert_eq!(
            rows[1]["item_progress"],
            serde_json::json!({ "total": 0, "implemented": 0, "tested": 0 })
        );
    }

    /// SPEC-PLA-004 AC5: the task-count `progress` is unchanged.
    #[test]
    fn item_progress_leaves_task_progress_untouched() {
        let tree = vec![
            task("a", "done", Some("m1"), vec![]),
            task("b", "todo", Some("m1"), vec![]),
        ];
        let docs = vec![plan(
            Some("m1"),
            vec![requirement("PL-1", Some("tested"), None)],
        )];
        let roadmap = summary(&one_milestone_config(), &tree, &docs).unwrap();
        assert_eq!(
            roadmap["milestones"][0]["progress"],
            serde_json::json!({ "done": 1, "total": 2, "rate": 0.5 })
        );
    }

    fn task_ids(roadmap: &Value) -> Vec<String> {
        roadmap["milestones"][0]["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect()
    }

    /// SPEC-PLA-007 AC1/AC2: tasks follow the order of the SubItem they link
    /// to (smallest when several); unlinked and unordered tasks keep their
    /// tree order after the ordered ones.
    #[test]
    fn tasks_are_sorted_by_linked_subitem_order_in_plan_mode() {
        let docs = vec![plan(
            Some("m1"),
            vec![
                ordered("PL-1", 1, None, None),
                ordered("PL-2", 2, None, None),
                requirement("PL-3", None, None),
            ],
        )];
        let tree = vec![
            task("free", "todo", Some("m1"), vec![]),
            linked_task("t-pl2", "m1", &["PL-2"]),
            linked_task("t-pl3", "m1", &["PL-3"]),
            linked_task("t-both", "m1", &["PL-2", "PL-1"]),
            linked_task("t-pl1", "m1", &["PL-1"]),
        ];
        let roadmap = summary(&one_milestone_config(), &tree, &docs).unwrap();
        assert_eq!(
            task_ids(&roadmap),
            vec!["t-both", "t-pl1", "t-pl2", "free", "t-pl3"]
        );
    }

    /// The fallback mode keeps the plain tree order.
    #[test]
    fn task_order_is_unchanged_in_milestone_fallback_mode() {
        let tree = vec![
            linked_task("b", "m1", &["PL-2"]),
            linked_task("a", "m1", &["PL-1"]),
        ];
        let roadmap = summary(&one_milestone_config(), &tree, &[]).unwrap();
        assert_eq!(task_ids(&roadmap), vec!["b", "a"]);
    }
}
