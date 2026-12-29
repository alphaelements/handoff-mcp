use std::path::Path;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use chrono::Utc;
use serde_json::Value;

use super::claim_release::{follow_up_expired_leases, reader_deadline};
use super::lineage::{self, Previous};
use super::plan_links::PLAN_DOC_TYPE;
use super::save_context::{
    ambiguous_message, append_session_event, append_session_event_with_detail, entry_for,
};
use super::session_roadmap::{self, LazyProject};
use super::{roadmap_health, HandlerContext, StructuredWarning, Warning};
use crate::storage::agents::{
    generate_agent_id, read_agent, write_agent, AgentRecord, AgentStatus,
};
use crate::storage::config::read_config;
use crate::storage::detect_session_scope;
use crate::storage::referrals::read_referral_summaries;
use crate::storage::session_target::{
    activatable_open, adoptable, effective_owner, resolve_session_target, updated_at, Caller,
    Relation, Resolution, TargetOp, EVENT_ADOPTED,
};
use crate::storage::sessions::{
    adopt_session, find_active_primary_session_id, read_session_entries,
    transition_session_checked, OwnerStamp, SeenSession, SessionData, SessionEntry,
};
use crate::storage::task_scope;
use crate::storage::tasks::{
    build_task_index, build_task_index_with_expiry, Heir, TaskIndex, TaskSummary,
};

/// Maximum depth (relative to the base project dir) scanned for nested
/// `.handoff/` child projects.
const MAX_CHILD_SCAN_DEPTH: usize = 5;

/// Cap on `adoptable_sessions` / `session_guidance.candidates`, newest first.
const ADOPTABLE_MAX: usize = 20;

/// Directory names skipped while scanning for child projects.
const DEFAULT_SCAN_EXCLUDES: &[&str] = &["node_modules", ".git", "target", "dist", ".next"];

/// `_trace_report.json` older than this is flagged `stale: true` in
/// `suspect_summary` (DS-P4-006) — the file only refreshes when a trace
/// report/suspect tool runs, so an old mtime means the summary may lag the
/// current documents.
const SUSPECT_SUMMARY_STALE_AFTER: Duration = Duration::from_secs(60 * 60);

/// Cap on `suspect_summary.items`, keeping `load_context` small on projects
/// with many suspects; `total`/`by_kind` always count every suspect.
const SUSPECT_SUMMARY_MAX_ITEMS: usize = 20;

/// Like `init`, `load_context` must tolerate a project that has no
/// `.handoff/` yet (it reports `not_initialized` instead of erroring), so it
/// checks `ctx.handoff_dir.exists()` itself rather than relying on the
/// dispatch layer to have pre-validated it via `ensure_handoff_exists`.
pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let project_dir = &ctx.project_dir;

    let hdir = &ctx.handoff_dir;
    if !hdir.exists() {
        let result = serde_json::json!({
            "status": "not_initialized",
            "message": format!(
                "No .handoff/ directory found in {}. Run handoff_init to set up handoff tracking.",
                project_dir.display()
            )
        });
        return serde_json::to_string_pretty(&result).context("serialize");
    }

    let handoff = hdir;
    let sessions_dir = handoff.join("sessions");
    let tasks_dir = handoff.join("tasks");
    let config_path = handoff.join("config.toml");

    // Lazy scan (spec 3.3.5, 7.2) is now folded into
    // `build_task_index_with_expiry` itself (P-M6, wiki/240-performance-
    // design.md §3 C6 / §4): the tree built below already reflects any lease
    // it reclaims along the way, in the same single pass, instead of a
    // separate `scan_expired_leases` walk before it. Reclaiming here is
    // limited to *this* project's own tree, per wiki/190's "Lazy scan の対象
    // 操作" allowlist — `discover_child_project_info`'s cross-project scan
    // below uses the read-only `build_task_index` instead (rework round 2:
    // must not mutate another project's task files).
    let config = if config_path.exists() {
        read_config(&config_path)?
    } else {
        anyhow::bail!("config.toml not found");
    };

    // Rejected before any session is touched: a bad argument must not leave
    // a half-applied load behind.
    let task_tree_mode = task_tree_mode(arguments)?;
    let explicit_scope = task_scope_ids(arguments)?;

    let target_session_id = arguments.get("session_id").and_then(|v| v.as_str());
    let adopt = arguments
        .get("adopt")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let continue_from = arguments
        .get("continue_from")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());

    let multi_session = config.settings.multi_session;

    // The process's identity was fixed once at startup (see `main.rs`). Only a
    // caller that never went through the server's startup (in-process tests)
    // reaches the fallback, which resolves it now; it is stored below so every
    // later call in the same process reuses it. The CLI is a one-shot process
    // with no stable identity: it neither registers an agent nor owns anything.
    let agent_id: Option<String> = ctx.agent_id.clone().or_else(|| {
        if crate::mcp::router::is_cli_process() {
            None
        } else {
            Some(crate::mcp::router::claim_agent_id(generate_agent_id()))
        }
    });
    let worktree = project_dir.to_string_lossy().to_string();
    let caller = Caller {
        agent_id: agent_id.as_deref(),
        worktree: &worktree,
    };
    let record_transition = |event: &str, session: Option<&SessionData>| {
        if let Some(id) = session.and_then(|s| s.id.as_deref()) {
            append_session_event(handoff, event, Some(id), agent_id.as_deref());
        }
    };

    let entries = read_session_entries(&sessions_dir)?;
    let mut ownership_warnings: Vec<Warning> = Vec::new();
    let mut taken_claims = TakenClaims::default();

    // Which session this call works with. Every choice goes through
    // `resolve_session_target`; a session owned by someone else is only taken
    // over by an explicit id (plus `adopt:true` while it is still active).
    let selected_session: Option<SessionData> = if let Some(sid) = target_session_id {
        match resolve_session_target(&entries, &caller, Some(sid), TargetOp::Select, false) {
            Resolution::Target(t) => {
                let entry = entry_for(&entries, &t.id)
                    .ok_or_else(|| anyhow::anyhow!("Session '{}' disappeared", t.id))?;
                // Someone else's session, taken over by a caller that has an
                // identity to take it over with.
                let take_over = t
                    .foreign_owner
                    .clone()
                    .filter(|_| caller.agent_id.is_some());
                if t.status == "active" {
                    match take_over {
                        None => Some(entry.data.clone()),
                        Some(owner) => {
                            if !adopt {
                                anyhow::bail!(
                                    "Session '{}' is active and owned by another agent ({owner}); \
                                     it may still be in use in another window. Pass adopt:true to \
                                     take it over (e.g. after a restart or --continue), or create \
                                     your own session with save_context(session_status='active').",
                                    t.id
                                );
                            }
                            Some(adopt_into(
                                ctx,
                                &sessions_dir,
                                entry,
                                &caller,
                                "active",
                                &mut taken_claims,
                            )?)
                        }
                    }
                } else {
                    let own_actives = entries
                        .iter()
                        .filter(|e| {
                            e.status == "active"
                                && caller.in_worktree(&e.data)
                                && caller.relation(&e.data) != Relation::Foreign
                        })
                        .count();
                    if !multi_session && own_actives > 0 {
                        let active_ids: Vec<String> = entries
                            .iter()
                            .filter(|e| {
                                e.status == "active"
                                    && caller.in_worktree(&e.data)
                                    && caller.relation(&e.data) != Relation::Foreign
                            })
                            .filter_map(|e| e.data.id.clone())
                            .collect();
                        anyhow::bail!(
                            "Cannot activate session '{sid}': another session is already active ({}).\n\
                             Use save_context with close_session_id or pause_session_id to \
                             close/pause the active session first, or enable multi_session in config.",
                            active_ids.join(", ")
                        );
                    }
                    let event = if t.status == "open" {
                        "session.activated"
                    } else {
                        "session.resumed"
                    };
                    // Foreign or ownerless: the activating caller becomes the owner.
                    let activated = if caller.agent_id.is_some()
                        && caller.relation(&entry.data) != Relation::Mine
                    {
                        adopt_into(
                            ctx,
                            &sessions_dir,
                            entry,
                            &caller,
                            "active",
                            &mut taken_claims,
                        )?
                    } else {
                        transition_session_checked(
                            &sessions_dir,
                            &SeenSession::of(entry),
                            "active",
                        )?;
                        entry.data.clone()
                    };
                    record_transition(event, Some(&activated));
                    Some(activated)
                }
            }
            Resolution::Ambiguous { ids } => anyhow::bail!(ambiguous_message(&ids)),
            _ => None,
        }
    } else {
        match resolve_session_target(&entries, &caller, None, TargetOp::Select, false) {
            Resolution::Target(t) => {
                ownership_warnings.extend(t.warnings.iter().cloned().map(Warning::from));
                entry_for(&entries, &t.id).map(|e| e.data.clone())
            }
            Resolution::NeedsExplicitId { .. } => None,
            _ => {
                let opens = activatable_open(&entries, &caller);
                if opens.len() > 1 {
                    let open_ids: Vec<String> =
                        opens.iter().filter_map(|e| e.data.id.clone()).collect();
                    anyhow::bail!(
                        "Multiple open sessions found ({}).\n\
                         Specify session_id to choose one, or use save_context to \
                         close/pause the others first.",
                        open_ids.join(", ")
                    );
                }
                match opens.first() {
                    Some(entry) => {
                        let activated = if caller.agent_id.is_some() {
                            adopt_into(
                                ctx,
                                &sessions_dir,
                                entry,
                                &caller,
                                "active",
                                &mut taken_claims,
                            )?
                        } else {
                            transition_session_checked(
                                &sessions_dir,
                                &SeenSession::of(entry),
                                "active",
                            )?;
                            entry.data.clone()
                        };
                        record_transition("session.activated", Some(&activated));
                        Some(activated)
                    }
                    None => None,
                }
            }
        }
    };

    let mut expired = Vec::new();
    let built =
        build_task_index_with_expiry(&tasks_dir, config.settings.done_task_limit, &mut expired);
    let lease_warnings = follow_up_expired_leases(handoff, &expired, reader_deadline());
    let (task_tree, task_summary) = built?;

    let mut claimed_tasks: Vec<String> = Vec::new();
    let mut registered_agent_id: Option<String> = None;
    if let Some(id) = agent_id.as_deref() {
        let session_id_for_agent = selected_session.as_ref().and_then(|s| s.id.clone());
        let agent = register_agent(handoff, project_dir, id, session_id_for_agent)?;
        crate::mcp::router::set_agent_id(agent.agent_id.clone());
        // Best-effort GC of long-disconnected agent records; never let a GC
        // failure fail the whole load_context call.
        let _ = crate::storage::agents::gc_agents(handoff);
        claimed_tasks = agent.claimed_tasks;
        // Claims taken over above, before this agent may have had a record to
        // list them. Best-effort: the tasks' own locks hold the claims.
        for task_id in taken_claims.tasks {
            let _ = crate::storage::agents::add_claimed_task(handoff, &agent.agent_id, &task_id);
            if !claimed_tasks.contains(&task_id) {
                claimed_tasks.push(task_id);
            }
        }
        registered_agent_id = Some(agent.agent_id);
    }

    // Accumulate every independent warning condition and join them, so one
    // condition (e.g. session-not-found) can never silently clobber another
    // (e.g. version mismatch) when both occur on the same call.
    let mut warnings: Vec<Warning> = Vec::new();

    if let Some(warning) = version_mismatch_warning(handoff) {
        warnings.push(warning.into());
    }
    if let Some(warning) = config.retired_settings_warning() {
        warnings.push(warning.into());
    }
    warnings.extend(ownership_warnings);
    warnings.extend(taken_claims.problems.into_iter().map(Warning::from));
    warnings.extend(lease_warnings.into_iter().map(Warning::from));

    if let Some(warning) = history_limit_deprecation_warning(config.settings.history_limit) {
        warnings.push(warning.into());
    }

    if let Some(warning) = crate::storage::tasks::overlong_task_dir_warning(&tasks_dir) {
        warnings.push(warning.into());
    }

    if selected_session.is_none() {
        if let Some(sid) = target_session_id {
            warnings.push(format!("session_id '{sid}' not found among open sessions").into());
        }
    }

    // Which closed session this one continues. Only a session that was really
    // returned feeds `incomplete_tasks_warning`; an ambiguous choice returns none.
    let mut lineage_warnings: Vec<String> = Vec::new();
    let previous = lineage::resolve_previous(
        &lineage::PreviousRequest {
            ctx,
            sessions_dir: &sessions_dir,
            entries: &entries,
            own_active: selected_session.as_ref(),
            continue_from,
            claimed: &claimed_tasks,
        },
        &mut lineage_warnings,
    )?;
    warnings.extend(lineage_warnings.into_iter().map(Warning::from));
    let mut lineage_token: Option<String> = None;
    match &previous {
        Previous::Confirmed { session, .. } | Previous::Explicit(session) => {
            if let Some(id) = session.id.as_deref() {
                lineage_token = Some(lineage::retain(handoff, &worktree, id));
            }
        }
        // Nothing for the next creation to carry over: it decides for itself
        // (or continues the active session it is updating).
        Previous::FromActive(_) | Previous::Ambiguous { .. } | Previous::None => {
            lineage::forget(handoff, &worktree);
        }
    }
    let previous_closed_session: Option<&SessionData> = match &previous {
        Previous::Confirmed { session, .. }
        | Previous::Explicit(session)
        | Previous::FromActive(session) => Some(session),
        Previous::Ambiguous { .. } | Previous::None => None,
    };
    if let Some(prev) = previous_closed_session {
        if let Some(warning) = incomplete_tasks_warning(&prev.related_task_ids, &task_tree) {
            warnings.push(warning.into());
        }
    }
    // SPEC-RMAP-012: the plan scope the caller goes on with. That of its own
    // session when it has one, else that of the session a new one would
    // continue: in a linked worktree the primary's active session comes first
    // (`lineage::continues_for_new`).
    let parent_session: Option<&SessionData> =
        if selected_session.is_none() && detect_session_scope(project_dir) == "worktree" {
            find_active_primary_session_id(&sessions_dir, agent_id.as_deref())?
                .and_then(|id| entry_for(&entries, &id))
                .map(|entry| &entry.data)
        } else {
            None
        };
    // An ambiguous choice still has a best candidate, which a save takes the
    // scope of but not the approval.
    let (guessed_session, guessed) = match &previous {
        Previous::Ambiguous { best, .. } => (best.as_ref(), true),
        _ => (None, false),
    };
    let known_session = selected_session
        .as_ref()
        .or(parent_session)
        .or(previous_closed_session);
    // The documents and the roadmap, read once for both roadmap keys. The
    // tree read above serves when no finished task was left out.
    let complete = count_tasks(&task_tree) == task_summary.total as usize;
    let mut plan_project = LazyProject::with(handoff, &config, complete.then_some(&task_tree[..]));
    // SPEC-RMAP-006. Built first: `roadmap_resume` takes what room is left.
    let roadmap_health = match plan_project.get() {
        Ok(project) => {
            warnings.extend(
                project
                    .unreadable_plans()
                    .map(|w| Warning::from(w.to_string())),
            );
            roadmap_health::health(project)
        }
        Err(e) => {
            warnings.push(format!("Warning: roadmap_health could not be determined: {e:#}").into());
            None
        }
    };
    let health_bytes = roadmap_health.as_ref().map_or(0, |v| {
        format!("{:#}", serde_json::json!({ "roadmap_health": v })).len()
    });
    let roadmap_resume = known_session
        .or(guessed_session)
        .map(|session| {
            session_roadmap::resume(session_roadmap::ResumeRequest {
                project: &mut plan_project,
                session,
                previous: previous_closed_session,
                guessed: guessed && known_session.is_none(),
                max_bytes: session_roadmap::ROADMAP_MAX_BYTES.saturating_sub(health_bytes),
            })
        })
        .unwrap_or_default();
    warnings.extend(roadmap_resume.warnings.into_iter().map(Warning::from));
    let has_plan_document = plan_project
        .into_project()
        .map(|project| project.has_plan_document());

    let previous_related: &[String] = previous_closed_session
        .map(|prev| prev.related_task_ids.as_slice())
        .unwrap_or_default();

    let (task_tree_json, task_tree_meta) = match task_tree_mode {
        TaskTreeMode::Full => (
            serde_json::to_value(&task_tree).context("serialize task_tree")?,
            task_scope::full_meta(&task_tree),
        ),
        TaskTreeMode::Compact => {
            let branch_ids = lineage::git_named_task_ids(project_dir);
            let current_milestone = task_scope::current_milestone(&config.milestones, &task_tree);
            let view = task_scope::compact_view(
                &task_tree,
                &task_summary,
                &task_scope::ScopeRequest {
                    explicit_scope: &explicit_scope,
                    previous_related,
                    branch_ids: &branch_ids,
                    current_milestone: current_milestone.as_deref(),
                    limit: config.settings.compact_task_limit as usize,
                },
            )?;
            for id in &view.unknown_scope {
                warnings.push(format!("task_scope id '{id}' is not a task of this project").into());
            }
            (Value::Array(view.tree), view.meta)
        }
    };

    let mut result = serde_json::json!({
        "project": config.project.name,
        "task_tree": task_tree_json,
        "task_tree_meta": task_tree_meta,
        "task_summary": task_summary,
    });
    if let Some(id) = registered_agent_id {
        result["agent_id"] = serde_json::json!(id);
    }
    result["claimed_tasks"] = serde_json::json!(claimed_tasks);

    if !warnings.is_empty() {
        result["warnings"] = serde_json::to_value(&warnings).context("serialize warnings")?;
    }
    if let Some(resume) = roadmap_resume.value {
        result["roadmap_resume"] = resume;
    }
    if let Some(health) = roadmap_health {
        result["roadmap_health"] = health;
    }

    if let Some(ref session) = selected_session {
        result["last_session"] = serde_json::json!({
            "ended_at": session.ended_at,
            "summary": session.summary,
            "branch": session.branch,
            "commit": session.commit,
        });

        if let Some(ref id) = session.id {
            result["session_id"] = serde_json::json!(id);
        }

        let session_val = serde_json::to_value(session).unwrap_or_default();

        for key in [
            "decisions",
            "blockers",
            "checklist",
            "handoff_notes",
            "references",
            "context_pointers",
        ] {
            if let Some(val) = session_val.get(key) {
                if val.as_array().is_some_and(|a| !a.is_empty()) {
                    result[key] = val.clone();
                }
            }
        }

        if let Some(env) = session_val.get("environment") {
            if !env.is_null() {
                result["environment"] = env.clone();
            }
        }
    }

    if let Some(prev) = previous_closed_session {
        let prev_val = serde_json::to_value(prev).unwrap_or_default();
        let mut prev_obj = serde_json::json!({
            "summary": prev.summary,
            "ended_at": prev.ended_at,
            "branch": prev.branch,
            "commit": prev.commit,
        });
        if let Some(ref id) = prev.id {
            prev_obj["id"] = serde_json::json!(id);
        }
        for key in [
            "decisions",
            "handoff_notes",
            "context_pointers",
            "checklist",
            "references",
            "blockers",
        ] {
            if let Some(val) = prev_val.get(key) {
                if val.as_array().is_some_and(|a| !a.is_empty()) {
                    prev_obj[key] = val.clone();
                }
            }
        }
        if let Some(env) = prev_val.get("environment") {
            if !env.is_null() {
                prev_obj["environment"] = env.clone();
            }
        }
        match &previous {
            Previous::Confirmed { evidence, .. } => {
                prev_obj["inferred"] = serde_json::json!(true);
                prev_obj["evidence"] = evidence.clone();
            }
            Previous::Explicit(_) => {
                prev_obj["inferred"] = serde_json::json!(false);
                prev_obj["explicit"] = serde_json::json!(true);
            }
            _ => prev_obj["inferred"] = serde_json::json!(false),
        }
        result["previous_session"] = prev_obj;
        if let Some(token) = &lineage_token {
            result["lineage_token"] = serde_json::json!(token);
        }
    }
    if let Previous::Ambiguous {
        other_heads,
        stale,
        in_flight,
        in_flight_here,
        ..
    } = &previous
    {
        result["ambiguous"] = serde_json::json!(true);
        result["other_heads"] = serde_json::json!(other_heads);
        result["message"] = serde_json::json!(ambiguous_message_text(
            other_heads.len(),
            *stale,
            *in_flight,
            *in_flight_here
        ));
    }

    let notes_sources: Vec<&Value> = [
        result.get("handoff_notes"),
        result
            .get("previous_session")
            .and_then(|ps| ps.get("handoff_notes")),
    ]
    .into_iter()
    .flatten()
    .collect();

    let suggestions: Vec<&str> = notes_sources
        .iter()
        .filter_map(|v| v.as_array())
        .flatten()
        .filter(|n| {
            n.get("category")
                .and_then(|c| c.as_str())
                .is_some_and(|c| c == "suggestion")
        })
        .filter_map(|n| n.get("note").and_then(|v| v.as_str()))
        .collect();

    if !suggestions.is_empty() {
        result["next_actions"] = serde_json::json!(suggestions);
    }

    if !config.settings.context_files.is_empty() {
        result["suggested_reads"] = serde_json::to_value(&config.settings.context_files)?;
    }

    let referrals_dir = handoff.join("referrals");
    let open_referrals = read_referral_summaries(&referrals_dir, Some("open"))?;
    if !open_referrals.is_empty() {
        result["referrals"] = serde_json::to_value(&open_referrals)?;
    }

    // Re-read after the transitions above. Only the caller's own (and
    // ownerless) sessions are listed as its sessions; everything another agent
    // owns is offered separately as `adoptable_sessions`, without its body.
    let current = read_session_entries(&sessions_dir)?;
    let summaries_of = |status: &str, include_foreign: bool| -> Vec<Value> {
        current
            .iter()
            .filter(|e| e.status == status)
            .filter(|e| include_foreign || caller.relation(&e.data) != Relation::Foreign)
            .map(|e| session_summary_json(&e.data))
            .collect()
    };

    let current_open = summaries_of("open", true);
    if !current_open.is_empty() {
        result["open_sessions"] = serde_json::json!(current_open);
    }

    let current_paused = summaries_of("paused", false);
    if !current_paused.is_empty() {
        result["paused_sessions"] = serde_json::json!(current_paused);
    }

    let my_active: Vec<&SessionEntry> = current
        .iter()
        .filter(|e| {
            e.status == "active"
                && caller.in_worktree(&e.data)
                && caller.relation(&e.data) != Relation::Foreign
        })
        .collect();
    if my_active.len() > 1 {
        let summaries: Vec<Value> = my_active
            .iter()
            .map(|e| session_summary_json(&e.data))
            .collect();
        result["active_sessions"] = serde_json::json!(summaries);
    }

    let adoptable_all = adoptable(&current, &caller);
    if !adoptable_all.is_empty() {
        let list: Vec<Value> = adoptable_all
            .iter()
            .take(ADOPTABLE_MAX)
            .map(|e| adoptable_json(e))
            .collect();
        result["adoptable_sessions"] = serde_json::json!(list);
    }
    let adoptable_here: Vec<Value> = adoptable_all
        .iter()
        .filter(|e| caller.in_worktree(&e.data))
        .take(ADOPTABLE_MAX)
        .map(|e| adoptable_json(e))
        .collect();

    if my_active.is_empty() {
        let (action, message) = if adoptable_here.is_empty() {
            (
                "create_session",
                "No active session. Before starting work, call handoff_save_context with session_status='active' to establish a session. Include inherited context (decisions, context_pointers, references) from the previous session so your work survives interruptions.",
            )
        } else {
            (
                "adopt_or_create",
                "You have no active session, but other agents' sessions exist in this worktree (see candidates / adoptable_sessions). If one of them is yours (after a restart, --continue or an MCP reconnect), resume it with handoff_load_context(session_id=<id>) (add adopt:true for an active one). Otherwise call handoff_save_context with session_status='active' to create your own session, including inherited context (decisions, context_pointers, references) from the previous session.",
            )
        };
        let mut guidance = serde_json::json!({ "action": action, "message": message });
        if let Some(prev) = result.get("previous_session") {
            let mut suggested = serde_json::json!({});
            if let Some(summary) = prev.get("summary").and_then(|v| v.as_str()) {
                suggested["summary"] = serde_json::json!(format!("Continuing: {summary}"));
            }
            let (task_ids, truncated) = task_scope::related_task_ids(
                &task_tree,
                previous_related,
                &claimed_tasks,
                &explicit_scope,
            );
            if !task_ids.is_empty() {
                suggested["related_task_ids"] = serde_json::json!(task_ids);
                if truncated {
                    suggested["related_task_ids_truncated"] = serde_json::json!(true);
                }
            }
            guidance["suggested_fields"] = suggested;
        }
        result["session_guidance"] = guidance;
    } else if my_active.len() > 1 && target_session_id.is_none() {
        let summaries: Vec<Value> = my_active
            .iter()
            .map(|e| session_summary_json(&e.data))
            .collect();
        result["session_guidance"] = serde_json::json!({
            "action": "select_session",
            "message": "Multiple active sessions. Use session_id to specify which to work with, or create a new session.",
            "active_sessions": summaries
        });
    }

    // Always include child_projects (empty array if none).
    let child_projects = discover_child_project_info(project_dir);
    result["child_projects"] = serde_json::json!(child_projects);

    // t378.4 (M4): a lightweight health summary read from the M5-written
    // derived files (`_trace_report.json`/`_requirements_summary.json`) —
    // never a fresh `rebuild_trace_graph`/`aggregate_requirements` call,
    // which would blow this tool's 200ms budget (wiki/240-performance-
    // design.md measured those at 107-271ms at L scale). See
    // `trace_health_summary`/`requirements_health_summary`/
    // `docs_health_summary`'s own doc comments for the exact read shape.
    let trace_health = trace_health_summary(handoff);
    let requirements_health = requirements_health_summary(handoff);
    let docs_health = docs_health_summary(handoff);
    if let Some(message) =
        health_guidance_message(&trace_health, &requirements_health, &docs_health)
    {
        let guidance = result
            .get_mut("session_guidance")
            .and_then(|g| g.as_object_mut());
        match guidance {
            Some(obj) => {
                let combined = match obj.get("message").and_then(|m| m.as_str()) {
                    Some(existing) => format!("{existing} {message}"),
                    None => message,
                };
                obj.insert("message".to_string(), serde_json::json!(combined));
            }
            None => {
                result["session_guidance"] = serde_json::json!({ "message": message });
            }
        }
    }
    result["trace_health"] = trace_health;
    result["suspect_summary"] = suspect_summary(handoff, SystemTime::now());
    result["requirements_health"] = requirements_health;
    result["docs_health"] = docs_health;

    // FR-PLA-005: milestones are defined but no plan document backs them.
    match plan_migration_hint(handoff, config.milestones.len(), has_plan_document) {
        Ok(Some(hint)) => result["migration_hint"] = hint,
        Ok(None) => {}
        // Documents that cannot be listed must not cost the caller its
        // context, and must not yield a hint that may be wrong: say so.
        Err(e) => push_warning(
            &mut result,
            format!(
                "migration_hint could not be determined: {e:#}. Fix the documents and call again."
            ),
        ),
    }

    // RB-007: answers the user left on the review board since the last
    // session. Read-only; `null` when the project has no board.
    match review_board_summary(
        handoff,
        &task_summary,
        task_tree_mode == TaskTreeMode::Compact,
    ) {
        Ok(summary) => result["review_board"] = summary,
        // A board that cannot be read must not cost the caller its context:
        // say so and report no board.
        Err(e) => {
            result["review_board"] = Value::Null;
            push_warning(
                &mut result,
                format!("review_board could not be read: {e:#}. Fix the file and call again."),
            );
        }
    }

    // SPEC-ONB-011: opt-in, and read last, so that it describes the project
    // as this call leaves it (a session it activated counts) and equals what
    // `handoff_next_step` answers right after. Without the setting nothing
    // is read and no key is added.
    if config.onboarding.next_step() {
        match super::next_step::for_project(project_dir, Some(handoff)) {
            Ok(step) => {
                result["next_step"] = serde_json::to_value(&step).context("serialize next_step")?;
            }
            // Guidance that cannot be worked out must not cost the caller
            // its context: say so and leave the key out.
            Err(e) => push_warning(
                &mut result,
                format!(
                    "next_step could not be determined: {e:#}. Call handoff_next_step once \
                     the cause is fixed."
                ),
            ),
        }
    }

    serde_json::to_string_pretty(&result).context("Failed to serialize context")
}

fn count_tasks(tree: &[TaskIndex]) -> usize {
    tree.iter().map(|t| 1 + count_tasks(&t.children)).sum()
}

/// FR-PLA-005: the `migration_hint` of the response — `Some` exactly when the
/// project defines at least one milestone (`milestone_count > 0`) and no
/// document has `doc_type` `plan`, whatever its layer or content. Documents
/// are only read for a project that has milestones, so every other project
/// pays nothing. `has_plan_document` saves the read when the caller already
/// knows the answer.
fn plan_migration_hint(
    handoff: &Path,
    milestone_count: usize,
    has_plan_document: Option<bool>,
) -> Result<Option<Value>> {
    if milestone_count == 0 {
        return Ok(None);
    }
    let has_plan_document = match has_plan_document {
        Some(known) => known,
        None => crate::storage::docs::read_all_docs(handoff)
            .context("Failed to read documents")?
            .iter()
            .any(|d| d.doc_type == PLAN_DOC_TYPE),
    };
    if has_plan_document {
        return Ok(None);
    }
    Ok(Some(serde_json::json!({
        "message": "Milestones are defined in config.toml but the project has no plan document, \
                    so the Roadmap has no per-item order or progress to show.",
        "action": "Create a plan document with handoff_doc_save (doc_type=\"plan\", \
                   layer=\"requirement\") whose PL-<NUMBER> headings carry `- order:` and \
                   `- milestone:` lines; see the handoff_doc_save description for the structure.",
    })))
}

/// Most answered items the compact `review_board` lists (NFR-RB-101 AC1).
const COMPACT_ANSWERED_ITEMS: usize = 3;
/// Characters of free text (selected choices + memo) one compact entry keeps.
const COMPACT_ENTRY_TEXT_CHARS: usize = 200;
/// The compact `review_board` field serializes to fewer bytes than this.
const COMPACT_REVIEW_BOARD_BYTES: usize = 2048;

/// The `review_board` field of the response (RB-007): pending/answered counts
/// and the answered items of `.handoff/review_board.md`. A missing file is the
/// normal "no board yet" state (FR-RB-003): when tasks wait in `review` status
/// the field falls back to their count (`source: "task_fallback"`) so the
/// pending review work is still visible, and is `null` only when there is no
/// board and no review task. Any other read failure is an error for the
/// caller to surface.
///
/// In `compact` mode (the default `task_tree` mode) the answered items are
/// limited as NFR-RB-101 asks: [`COMPACT_ANSWERED_ITEMS`] entries, free text
/// cut to [`COMPACT_ENTRY_TEXT_CHARS`] characters, the whole field under
/// [`COMPACT_REVIEW_BOARD_BYTES`]. `answered_count` stays the full count.
fn review_board_summary(
    handoff: &Path,
    task_summary: &TaskSummary,
    compact: bool,
) -> Result<Value> {
    let path = crate::storage::review_board::board_path(handoff);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let pending = task_summary.by_status.get("review").copied().unwrap_or(0);
            // A status absent from the map means no task has it.
            return Ok(if pending == 0 {
                Value::Null
            } else {
                serde_json::json!({
                    "pending_review_tasks_count": pending,
                    "source": "task_fallback",
                    "note": "No review_board.md found. Showing review-status task count as fallback.",
                })
            });
        }
        Err(e) => {
            return Err(anyhow::Error::new(e).context(format!("Failed to read {}", path.display())))
        }
    };
    let mut summary = crate::storage::review_board_items::summarize_board(&text);
    if compact {
        summary = summary.compacted(
            COMPACT_ANSWERED_ITEMS,
            COMPACT_ENTRY_TEXT_CHARS,
            COMPACT_REVIEW_BOARD_BYTES,
        );
        if summary.pending_count == 0 {
            summary.answered_items.clear();
        }
    }
    serde_json::to_value(summary).context("serialize review_board")
}

/// Appends `message` to the `warnings` array of the response, creating the
/// array when the call produced no warning before.
fn push_warning(result: &mut Value, message: String) {
    match result.get_mut("warnings").and_then(Value::as_array_mut) {
        Some(warnings) => warnings.push(Value::String(message)),
        None => result["warnings"] = serde_json::json!([message]),
    }
}

/// The instruction that goes with `ambiguous: true`: the server could not tell
/// which lineage the caller continues, so the caller (an AI with the user's
/// request in hand) chooses and says so with `continue_from`. The `adopt` hint
/// is only offered when an in-flight session belongs to the caller's own
/// checkout; adopting any other would pull someone else's session in.
fn ambiguous_message_text(
    candidates: usize,
    stale: bool,
    in_flight: bool,
    in_flight_here: bool,
) -> String {
    let mut msg = if candidates > 1 {
        String::from(
            "More than one earlier session could be the one you are continuing, and the server \
             cannot tell which. Compare each other_heads summary with the user's request and the \
             tasks you are about to work on, then call handoff_load_context again with \
             continue_from=<id> of the matching one. If you cannot decide, ask the user.",
        )
    } else {
        String::from(
            "Only one earlier session could be the one you are continuing, but the server will \
             not assume it is yours. Compare the other_heads summary with the user's request and \
             the tasks you are about to work on; if it matches, call handoff_load_context again \
             with continue_from=<id>. If you cannot decide, ask the user.",
        )
    };
    if in_flight {
        msg.push_str(
            " A candidate with in_flight_by is already continued by another agent's active \
             session.",
        );
        if in_flight_here {
            msg.push_str(
                " If that session is yours (after a restart, --continue or an MCP reconnect), \
                 resume it with handoff_load_context(session_id=<the active session id listed \
                 in in_flight_by, not the candidate's id>, adopt:true) instead.",
            );
        }
    }
    if stale {
        msg.push_str(
            " Every candidate ended more than 30 days ago: confirm with the user that this old \
             lineage is the one to continue.",
        );
    }
    msg
}

/// Reads `.handoff/docs/_trace_report.json` (written by
/// [`crate::mcp::handlers::trace::write_trace_report`], M5/t378.5) with a
/// plain `std::fs::read` + `serde_json::from_slice::<Value>` — deliberately
/// never `rebuild_trace_graph` (measured 107-180ms at L scale, wiki/240-
/// performance-design.md §5-5), since `load_context` has its own 200ms
/// budget to stay under regardless of whichever other tool last refreshed
/// this file.
///
/// `warnings`/`coverage` are copied through verbatim from whatever is on
/// disk; a file with no `warnings` key at all (every file written before
/// M5) reads as an empty array rather than failing — `Value`-based reading
/// has no schema to reject against, so backward compatibility here is
/// "whatever key is present is used, whatever is absent defaults to empty".
fn trace_health_summary(handoff: &Path) -> Value {
    let path = handoff.join("docs").join("_trace_report.json");
    let Some(persisted) = read_json_file(&path) else {
        return serde_json::json!({ "has_data": false, "warning_count": 0 });
    };
    let warning_count = persisted
        .get("warnings")
        .and_then(|w| w.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let mut out = serde_json::json!({ "has_data": true, "warning_count": warning_count });
    if let Some(coverage) = persisted.get("coverage").and_then(|c| c.as_object()) {
        let mut compact_cov = serde_json::json!({});
        for (layer, detail) in coverage {
            let total = detail.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
            let covered = detail
                .get("horizontal")
                .and_then(|h| h.get("covered"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let uncovered = detail
                .get("horizontal")
                .and_then(|h| h.get("uncovered"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let suspect_count = detail
                .get("suspect")
                .and_then(|s| s.get("items"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            compact_cov[layer] = serde_json::json!({
                "total": total,
                "covered": covered,
                "uncovered": uncovered,
                "suspect_count": suspect_count,
            });
        }
        out["coverage"] = compact_cov;
    }
    out
}

/// t391.3 (DS-P4-006): suspect summary read from the same persisted
/// `_trace_report.json` as [`trace_health_summary`] (never a graph rebuild —
/// see that function's budget note). Each `items[].suspect` entry becomes one
/// summary item; `Value::Null` when there are no suspects (or no report yet).
///
/// `stale` is mtime-based, since the file carries no capture timestamp: `true`
/// when `now` is more than [`SUSPECT_SUMMARY_STALE_AFTER`] past the file's
/// mtime. An mtime the filesystem cannot report is treated as stale (unknown
/// freshness must not read as fresh); an mtime in the future (clock skew) is
/// age zero, i.e. fresh. Informational only — the suspect data is returned
/// either way.
fn suspect_summary(handoff: &Path, now: SystemTime) -> Value {
    let path = handoff.join("docs").join("_trace_report.json");
    let Some(persisted) = read_json_file(&path) else {
        return Value::Null;
    };
    let (mut link, mut task, mut result) = (0usize, 0usize, 0usize);
    let mut items: Vec<Value> = Vec::new();
    let report_items = persisted
        .get("items")
        .and_then(|i| i.as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    for item in report_items {
        let Some(id) = item.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let suspects = item
            .get("suspect")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or_default();
        for s in suspects {
            let entry = match s.get("kind").and_then(|k| k.as_str()) {
                Some("link") => {
                    link += 1;
                    serde_json::json!({
                        "kind": "link",
                        "item": id,
                        "upstream": s.get("upstream").cloned().unwrap_or(Value::Null),
                        "reason": "def_hash changed",
                    })
                }
                Some("task") => {
                    task += 1;
                    serde_json::json!({
                        "kind": "task",
                        "task_id": s.get("task").cloned().unwrap_or(Value::Null),
                        "stable_id": id,
                        "reason": "baseline_hash changed",
                    })
                }
                Some("result") => {
                    result += 1;
                    serde_json::json!({
                        "kind": "result",
                        "item": id,
                        "reason": "definition changed since the last recorded result",
                    })
                }
                _ => continue,
            };
            items.push(entry);
        }
    }
    let total = link + task + result;
    if total == 0 {
        return Value::Null;
    }
    let stale = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .map(|mtime| {
            now.duration_since(mtime)
                .is_ok_and(|age| age > SUSPECT_SUMMARY_STALE_AFTER)
        })
        .unwrap_or(true);
    let truncated = items.len() > SUSPECT_SUMMARY_MAX_ITEMS;
    items.truncate(SUSPECT_SUMMARY_MAX_ITEMS);
    let mut out = serde_json::json!({
        "total": total,
        "by_kind": { "link": link, "task": task, "result": result },
        "items": items,
        "stale": stale,
    });
    if truncated {
        out["truncated"] = Value::Bool(true);
    }
    out
}

/// Reads `.handoff/docs/_requirements_summary.json` (written by
/// [`crate::mcp::handlers::docs::write_requirements_summary`], M5/t378.5) —
/// same lightweight `fs::read` + `from_slice::<Value>` discipline as
/// [`trace_health_summary`], never `aggregate_requirements`.
///
/// A missing or unparsable file is reported as `{ "has_data": false,
/// "warnings": [] }` — explicitly "no data yet" (the summary is derived and
/// only written once a layer document is saved or `handoff_doc_req_status`
/// runs), with no `total` / `by_status` counts, so callers must not read the
/// absence of warnings as a clean bill of health.
fn requirements_health_summary(handoff: &Path) -> Value {
    let path = handoff.join("docs").join("_requirements_summary.json");
    let Some(persisted) = read_json_file(&path) else {
        return serde_json::json!({ "has_data": false, "warning_count": 0 });
    };
    let warning_count = persisted
        .get("warnings")
        .and_then(|w| w.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let total = persisted.get("total").cloned().unwrap_or(Value::Null);
    let by_status = persisted
        .get("by_status")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    serde_json::json!({
        "has_data": true,
        "warning_count": warning_count,
        "total": total,
        "by_status": by_status,
    })
}

/// Reads `.handoff/docs/_requirements_summary.json` — the same file
/// [`requirements_health_summary`] reads — but surfaces the
/// *document*-level facet of it: the DIAG-R001/DIAG-R002 diagnostics persisted
/// there are fundamentally about documents being excluded from requirement
/// aggregation (no `layer` set, no verification matrix, a `SubItem` with no
/// `stable_id`), not about requirement-item stats, so `docs_health` repeats
/// the same `warnings` array under its own name alongside `total_docs`
/// (`inputs.docs_count`, the total document count the summary was computed
/// over) rather than `requirements_health`'s `total`/`by_status`. There is
/// no separate `_docs_*.json` file (the diagnostics-improvement-plan design
/// doc, §M4/M5, only ever defines two persisted files); `docs_health` is a
/// view over `_requirements_summary.json`, not a third file.
fn docs_health_summary(handoff: &Path) -> Value {
    let path = handoff.join("docs").join("_requirements_summary.json");
    let Some(persisted) = read_json_file(&path) else {
        return serde_json::json!({ "has_data": false, "warning_count": 0 });
    };
    let warning_count = persisted
        .get("warnings")
        .and_then(|w| w.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let total_docs = persisted
        .get("inputs")
        .and_then(|i| i.get("docs_count"))
        .cloned()
        .unwrap_or(Value::Null);
    serde_json::json!({
        "has_data": true,
        "warning_count": warning_count,
        "total_docs": total_docs,
    })
}

/// Shared by both health summaries above: a plain read + parse, `None` on
/// any failure (file absent, unreadable, or not valid JSON) — every failure
/// mode collapses to "no data yet", never an error, since a missing/stale
/// derived file is an expected, normal state (e.g. `handoff_trace_report`
/// has simply never run yet in this project).
fn read_json_file(path: &Path) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// D4 (session context, M4 design decision): when any health summary
/// carries an "error"/"warning"-severity [`crate::mcp::handlers::StructuredWarning`],
/// fold one short mention into `session_guidance.message` so a session
/// starting up notices project-health issues (unconfigured trace layers,
/// documents with no layer/matrix) without having to separately call
/// `handoff_trace_report`/`handoff_doc_req_status`. A plain-string warning
/// entry (the untagged `Warning::Plain` variant) has no `severity` to check,
/// so only object-shaped entries can trigger this — matching every other
/// `code`-based branch in this codebase (e.g. `trace.rs`'s `diag_codes`
/// test helper).
fn health_guidance_message(
    trace_health: &Value,
    requirements_health: &Value,
    docs_health: &Value,
) -> Option<String> {
    let has_warnings = |health: &Value| {
        health
            .get("warning_count")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            > 0
    };
    if has_warnings(trace_health) || has_warnings(requirements_health) || has_warnings(docs_health)
    {
        Some(
            "プロジェクトの健全性に注意が必要です — docs_health/trace_health/\
             requirements_health の warnings を確認してください。"
                .to_string(),
        )
    } else {
        None
    }
}

/// The claims that came to the caller with the sessions it took over.
#[derive(Default)]
struct TakenClaims {
    /// Ids of the claimed tasks.
    tasks: Vec<String>,
    /// One warning per claim that could not be handed over.
    problems: Vec<String>,
}

/// Hand `entry` to the caller and put it in `to_status`, logging
/// `session.adopted` when it really changed owner (the old owner, new owner,
/// and the worktree/scope the session had before are in the event detail).
/// The claims the old owner made through the session come with it, into
/// `claims`: it is the new owner that renews and releases them.
/// The owner comparison happens inside the storage lock, so two processes
/// adopting the same session cannot both win.
fn adopt_into(
    ctx: &HandlerContext,
    sessions_dir: &Path,
    entry: &SessionEntry,
    caller: &Caller<'_>,
    to_status: &str,
    claims: &mut TakenClaims,
) -> Result<SessionData> {
    let agent_id = caller
        .agent_id
        .ok_or_else(|| anyhow::anyhow!("Adopting a session needs an agent identity"))?;
    let session_id = entry
        .data
        .id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("Session has no id"))?;
    let scope = crate::storage::detect_session_scope(&ctx.project_dir);
    let outcome = adopt_session(
        sessions_dir,
        session_id,
        effective_owner(&entry.data),
        &OwnerStamp {
            agent_id,
            worktree: caller.worktree,
            scope,
        },
        to_status,
    )?;
    if let Some(previous) = outcome.previous_owner.as_deref() {
        append_session_event_with_detail(
            &ctx.handoff_dir,
            EVENT_ADOPTED,
            Some(session_id),
            Some(agent_id),
            Some(format!(
                "from={previous}; to={agent_id}; old_worktree={}; old_scope={}",
                outcome.previous_worktree.as_deref().unwrap_or("none"),
                outcome.previous_scope.as_deref().unwrap_or("none"),
            )),
        );
        let heir = Heir {
            session_id,
            owner: Some(agent_id),
            previous_owner: Some(previous),
        };
        match crate::storage::tasks::settle_session_leases(&ctx.handoff_dir, session_id, Some(heir))
        {
            Ok((tasks, problems)) => {
                claims.tasks.extend(tasks);
                claims.problems.extend(
                    problems
                        .iter()
                        .map(|p| format!("Warning: could not take over the claim on {p}")),
                );
            }
            Err(e) => claims.problems.push(format!(
                "Warning: could not look for the claims of {session_id}: {e:#}"
            )),
        }
    }
    Ok(outcome.data)
}

/// Register (or refresh) this process's agent record under
/// `.handoff/agents/<agent-id>.json` (spec §7.2).
///
/// The agent id itself is the stable per-process identity fixed at startup
/// (see [`generate_agent_id`]), so a reconnecting agent — same session id env var,
/// new process — resolves to the *same* record: this updates that existing
/// record (preserving its `claimed_tasks` and `registered_at`) rather than
/// creating a fresh one that would forget in-flight claims.
fn register_agent(
    handoff: &Path,
    project_dir: &Path,
    agent_id: &str,
    session_id: Option<String>,
) -> Result<AgentRecord> {
    let now = Utc::now();
    // `capture_git_state` itself never errors (it falls back to "unknown"
    // per-field on git failures); treat that sentinel as "no branch info"
    // rather than storing the literal string "unknown" as a branch name.
    let branch = crate::storage::git::capture_git_state(project_dir)
        .ok()
        .map(|g| g.branch)
        .filter(|b| b != "unknown");

    let existing_record = read_agent(handoff, agent_id)?;
    let is_new = existing_record.is_none();

    let record = if let Some(mut existing) = existing_record {
        existing.session_id = session_id.or(existing.session_id);
        existing.worktree = project_dir.to_path_buf();
        existing.branch = branch;
        existing.pid = Some(std::process::id());
        existing.last_heartbeat = now;
        existing.status = AgentStatus::Active;
        existing
    } else {
        AgentRecord {
            agent_id: agent_id.to_string(),
            session_id,
            worktree: project_dir.to_path_buf(),
            branch,
            pid: Some(std::process::id()),
            registered_at: now,
            last_heartbeat: now,
            status: AgentStatus::Active,
            claimed_tasks: Vec::new(),
            metadata: Default::default(),
        }
    };

    write_agent(handoff, &record)?;

    // Only a genuinely new agent identity is worth an events.jsonl entry
    // (spec 3.6.3, 4.2 FR-2.5); a reconnect from the same CLAUDE_SESSION_ID
    // just refreshes the existing record and would otherwise flood the log
    // with one `agent.registered` per tool call.
    if is_new {
        let _ = crate::storage::events::append_event(
            handoff,
            crate::storage::events::EventRecord {
                ts: now.to_rfc3339(),
                event: "agent.registered".to_string(),
                task_id: None,
                agent_id: Some(agent_id.to_string()),
                session_id: record.session_id.clone(),
                detail: None,
            },
        );
    }

    Ok(record)
}

/// Compare `.handoff/version` (written by `handoff_init`, spec §3.7) against
/// the running binary's `CARGO_PKG_VERSION`. Returns `None` when the marker
/// is absent (pre-existing `.handoff/` from before this feature, or a
/// version identical to this binary's) — the mismatch case is the only one
/// worth surfacing, since mixed versions sharing one `.handoff/` can
/// silently ignore each other's lock fields.
fn version_mismatch_warning(handoff: &Path) -> Option<String> {
    let version_path = handoff.join("version");
    let marker_version = std::fs::read_to_string(&version_path).ok()?;
    let marker_version = marker_version.trim();
    let binary_version = env!("CARGO_PKG_VERSION");

    if marker_version.is_empty() || marker_version == binary_version {
        return None;
    }

    Some(format!(
        "Warning: This handoff-mcp binary (v{binary_version}) differs from the .handoff/ \
         version marker (v{marker_version}). Mixed versions sharing the same .handoff/ may \
         cause lock fields to be silently ignored. Please update all instances to the same \
         version."
    ))
}

/// `[settings] history_limit` stopped pruning sessions in v0.47.3 (it is
/// replaced by the opt-in `session_prune_limit`). A config that still carries
/// it — typically the `20` older `handoff_init` runs wrote — gets one warning
/// per `load_context` call; the hint says when removing the key is safe (an
/// older binary prunes on a missing `history_limit`).
fn history_limit_deprecation_warning(history_limit: Option<u32>) -> Option<StructuredWarning> {
    let value = history_limit?;
    Some(StructuredWarning {
        severity: "warning".to_string(),
        code: "DEPRECATED_HISTORY_LIMIT".to_string(),
        message: format!(
            "settings.history_limit ({value}) is deprecated and ignored: sessions are no \
             longer deleted automatically (v0.47.3). Set settings.session_prune_limit to \
             opt in to pruning."
        ),
        fix_hint: Some(
            "A binary older than v0.47.3 treats a missing history_limit as 20 and prunes, so \
             keep a large history_limit while any instance or clone sharing this .handoff/ \
             still runs an older binary. Once all are upgraded, \
             handoff_update_config updates={\"settings.history_limit\": null} removes the key."
                .to_string(),
        ),
        affected_doc_ids: vec![],
        affected_items: Vec::new(),
    })
}

/// Warns when a task the previous (closed) session was working on is still
/// `in_progress` — the structural backstop for a session that ended without
/// completing Step 6 (done_criteria / status close-out) for its tasks.
///
/// Deliberately compares against the previous session's `related_task_ids`
/// rather than scanning `in_progress` task ages: an in_progress task that no
/// closed session ever claimed (e.g. work another session is doing right now)
/// is not evidence of a skipped close-out. Only `in_progress` counts —
/// `review`/`blocked` are deliberate resting states.
fn incomplete_tasks_warning(
    previous_related_task_ids: &[String],
    task_tree: &[TaskIndex],
) -> Option<StructuredWarning> {
    if previous_related_task_ids.is_empty() {
        return None;
    }
    let mut in_progress = Vec::new();
    collect_in_progress_ids(task_tree, &mut in_progress);
    let stale: Vec<String> = in_progress
        .into_iter()
        .filter(|id| previous_related_task_ids.contains(id))
        .collect();
    if stale.is_empty() {
        return None;
    }
    Some(StructuredWarning {
        severity: "warning".to_string(),
        code: "INCOMPLETE_TASKS".to_string(),
        message: format!(
            "{} task(s) from the previous session are still in progress: {}",
            stale.len(),
            stale.join(", ")
        ),
        fix_hint: Some("Review these tasks and mark them done or blocked.".to_string()),
        affected_doc_ids: vec![],
        affected_items: Vec::new(),
    })
}

fn collect_in_progress_ids(tasks: &[TaskIndex], ids: &mut Vec<String>) {
    for task in tasks {
        if task.status == "in_progress" {
            ids.push(task.id.clone());
        }
        collect_in_progress_ids(&task.children, ids);
    }
}

/// An adoptable session as `load_context` lists it: enough to recognise it,
/// never its body (decisions, notes, ...), which belongs to its owner.
fn adoptable_json(e: &SessionEntry) -> Value {
    let mut obj = serde_json::json!({
        "id": e.data.id,
        "status": e.status,
        "summary": e.data.summary,
        "branch": e.data.branch,
        "updated_at": updated_at(&e.data),
    });
    if let Some(ref label) = e.data.label {
        obj["label"] = serde_json::json!(label);
    }
    if let Some(ref worktree) = e.data.worktree {
        obj["worktree"] = serde_json::json!(worktree);
    }
    obj
}

fn session_summary_json(s: &crate::storage::sessions::SessionData) -> Value {
    let mut obj = serde_json::json!({
        "id": s.id,
        "summary": s.summary,
        "ended_at": s.ended_at,
        "branch": s.branch,
    });
    if let Some(ref label) = s.label {
        obj["label"] = serde_json::json!(label);
    }
    if let Some(ref timeline) = s.timeline {
        obj["timeline"] = serde_json::json!(timeline);
    }
    obj
}

/// The two shapes of the `task_tree` the response carries.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TaskTreeMode {
    /// The tasks that belong to this session (the default).
    Compact,
    /// Every task, as before v0.47.3.
    Full,
}

/// Values `task_tree` accepts, in the error message when it gets another.
const TASK_TREE_MODES: &str = "\"compact\", \"full\"";

fn task_tree_mode(arguments: &Value) -> Result<TaskTreeMode> {
    match arguments.get("task_tree") {
        None | Some(Value::Null) => Ok(TaskTreeMode::Compact),
        Some(Value::String(mode)) if mode == "compact" => Ok(TaskTreeMode::Compact),
        Some(Value::String(mode)) if mode == "full" => Ok(TaskTreeMode::Full),
        Some(other) => anyhow::bail!("task_tree must be one of {TASK_TREE_MODES}, got {other}"),
    }
}

/// `task_scope`: a list of task ids. A string is taken as a comma-separated
/// list (`"t75,t78"`, the way a session-loop task selection is written).
fn task_scope_ids(arguments: &Value) -> Result<Vec<String>> {
    match arguments.get("task_scope") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(ids)) => Ok(ids
            .split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .collect()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str().map(str::to_string).ok_or_else(|| {
                    anyhow::anyhow!("task_scope must be an array of task id strings")
                })
            })
            .collect(),
        Some(_) => anyhow::bail!("task_scope must be an array of task id strings"),
    }
}

fn discover_child_project_info(base: &Path) -> Vec<Value> {
    let mut results = Vec::new();
    scan_for_children(base, 1, MAX_CHILD_SCAN_DEPTH, &mut results);
    results
}

fn scan_for_children(dir: &Path, depth: usize, max_depth: usize, results: &mut Vec<Value>) {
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
        if name_str.starts_with('.') || DEFAULT_SCAN_EXCLUDES.contains(&name_str.as_ref()) {
            continue;
        }
        let path = entry.path();
        let handoff_dir = path.join(".handoff");
        let config_path = handoff_dir.join("config.toml");
        if config_path.exists() {
            if let Ok(config) = read_config(&config_path) {
                let tasks_dir = handoff_dir.join("tasks");
                let (_, summary) = match build_task_index(&tasks_dir, 10) {
                    Ok(result) => result,
                    Err(_) => continue,
                };
                results.push(serde_json::json!({
                    "name": config.project.name,
                    "dir": path.to_string_lossy(),
                    "task_count": summary.total,
                    "status_summary": summary.by_status,
                }));
            }
        }
        scan_for_children(&path, depth + 1, max_depth, results);
    }
}

#[cfg(test)]
mod suspect_summary_tests {
    use super::*;
    use serde_json::json;

    fn write_report(handoff: &Path, items: Value) -> std::path::PathBuf {
        let docs = handoff.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        let path = docs.join("_trace_report.json");
        std::fs::write(&path, json!({ "items": items }).to_string()).unwrap();
        path
    }

    fn sample_items() -> Value {
        json!([
            { "id": "REQ-1", "suspect": [
                { "kind": "task", "task": "t1", "baseline_hash": "a", "current_hash": "b" },
                { "kind": "task", "task": "t2", "baseline_hash": "a", "current_hash": "b" },
            ]},
            { "id": "DS-1", "suspect": [
                { "kind": "link", "upstream": "REQ-1", "link_type": "refines" },
            ]},
            { "id": "CLEAN-1", "suspect": [] },
        ])
    }

    #[test]
    fn null_without_report() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(suspect_summary(tmp.path(), SystemTime::now()), Value::Null);
    }

    #[test]
    fn null_when_no_suspects() {
        let tmp = tempfile::tempdir().unwrap();
        write_report(tmp.path(), json!([{ "id": "REQ-1", "suspect": [] }]));
        assert_eq!(suspect_summary(tmp.path(), SystemTime::now()), Value::Null);
    }

    #[test]
    fn summarises_suspects_by_kind() {
        let tmp = tempfile::tempdir().unwrap();
        write_report(tmp.path(), sample_items());
        let out = suspect_summary(tmp.path(), SystemTime::now());
        assert_eq!(out["total"], 3);
        assert_eq!(out["by_kind"], json!({ "link": 1, "task": 2, "result": 0 }));
        assert_eq!(out["stale"], false);
        let items = out["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert!(items.contains(&json!({
            "kind": "task", "task_id": "t1", "stable_id": "REQ-1",
            "reason": "baseline_hash changed",
        })));
        assert!(items.contains(&json!({
            "kind": "link", "item": "DS-1", "upstream": "REQ-1",
            "reason": "def_hash changed",
        })));
        assert!(out.get("truncated").is_none());
    }

    #[test]
    fn stale_is_mtime_based() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_report(tmp.path(), sample_items());
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();

        let just_inside = mtime + SUSPECT_SUMMARY_STALE_AFTER;
        assert_eq!(suspect_summary(tmp.path(), just_inside)["stale"], false);

        let past = mtime + SUSPECT_SUMMARY_STALE_AFTER + Duration::from_secs(1);
        let out = suspect_summary(tmp.path(), past);
        assert_eq!(out["stale"], true);
        // Stale data is still returned.
        assert_eq!(out["total"], 3);

        // Clock skew (mtime in the future) reads as fresh.
        let before = mtime - Duration::from_secs(10);
        assert_eq!(suspect_summary(tmp.path(), before)["stale"], false);
    }

    #[test]
    fn items_are_capped_but_total_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        let many: Vec<Value> = (0..SUSPECT_SUMMARY_MAX_ITEMS + 5)
            .map(|i| json!({ "id": format!("R-{i}"), "suspect": [{ "kind": "result" }] }))
            .collect();
        write_report(tmp.path(), json!(many));
        let out = suspect_summary(tmp.path(), SystemTime::now());
        assert_eq!(out["total"], SUSPECT_SUMMARY_MAX_ITEMS + 5);
        assert_eq!(out["by_kind"]["result"], SUSPECT_SUMMARY_MAX_ITEMS + 5);
        assert_eq!(
            out["items"].as_array().unwrap().len(),
            SUSPECT_SUMMARY_MAX_ITEMS
        );
        assert_eq!(out["truncated"], true);
    }

    #[test]
    fn load_context_exposes_suspect_summary() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().to_path_buf();
        let handoff = project.join(".handoff");
        crate::mcp::handlers::init::handle(
            &HandlerContext {
                agent_id: None,
                project_dir: project.clone(),
                handoff_dir: handoff.clone(),
            },
            &json!({ "project_name": "p" }),
        )
        .unwrap();
        let ctx = HandlerContext {
            agent_id: None,
            project_dir: project,
            handoff_dir: handoff.clone(),
        };
        let none: Value = serde_json::from_str(&handle(&ctx, &json!({})).unwrap()).unwrap();
        assert!(none["suspect_summary"].is_null());
        assert!(none.as_object().unwrap().contains_key("suspect_summary"));

        write_report(&handoff, sample_items());
        let some: Value = serde_json::from_str(&handle(&ctx, &json!({})).unwrap()).unwrap();
        assert_eq!(some["suspect_summary"]["total"], 3);
    }

    fn init_project(tmp: &tempfile::TempDir) -> HandlerContext {
        let project = tmp.path().to_path_buf();
        let handoff = project.join(".handoff");
        let ctx = HandlerContext {
            agent_id: None,
            project_dir: project,
            handoff_dir: handoff,
        };
        crate::mcp::handlers::init::handle(&ctx, &json!({ "project_name": "p" })).unwrap();
        ctx
    }

    fn load(ctx: &HandlerContext) -> Value {
        serde_json::from_str(&handle(ctx, &json!({})).unwrap()).unwrap()
    }

    fn create_task(ctx: &HandlerContext, title: &str, status: &str) {
        let out = crate::mcp::handlers::update_task::handle(
            ctx,
            &json!({ "task": {
                "title": title,
                "status": status,
                "schedule": { "estimate_hours": 1.0 },
            } }),
        )
        .unwrap();
        assert!(!out.contains("\"error\""), "{out}");
    }

    /// A project whose tasks in review have no board, as one from before the
    /// board was kept: creating them here files their items.
    fn remove_board(ctx: &HandlerContext) {
        std::fs::remove_file(ctx.handoff_dir.join("review_board.md")).expect("filed on creation");
    }

    #[test]
    fn review_board_falls_back_to_review_task_count_without_a_board_file() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        create_task(&ctx, "a", "review");
        create_task(&ctx, "b", "review");
        create_task(&ctx, "c", "todo");
        remove_board(&ctx);
        let out = load(&ctx);
        assert_eq!(
            out["review_board"],
            json!({
                "pending_review_tasks_count": 2,
                "source": "task_fallback",
                "note": "No review_board.md found. Showing review-status task count as fallback."
            })
        );
        assert!(!ctx.handoff_dir.join("review_board.md").exists());
    }

    #[test]
    fn review_board_file_wins_over_the_task_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        create_task(&ctx, "a", "review");
        remove_board(&ctx);
        crate::storage::review_board::init_board(&ctx.handoff_dir).unwrap();
        assert_eq!(
            load(&ctx)["review_board"],
            json!({ "pending_count": 0, "answered_count": 0, "provisional_pending_count": 0,
                    "answered_items": [] })
        );
    }

    #[test]
    fn review_board_is_null_without_a_board_file_and_review_tasks() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        create_task(&ctx, "a", "todo");
        assert!(load(&ctx)["review_board"].is_null());
    }

    #[test]
    fn review_board_is_null_without_a_board_file_and_none_is_created() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        let out = load(&ctx);
        assert!(out.as_object().unwrap().contains_key("review_board"));
        assert!(out["review_board"].is_null());
        assert!(!ctx.handoff_dir.join("review_board.md").exists());
    }

    #[test]
    fn review_board_reports_counts_and_answered_items_without_modifying_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        let long = "あ".repeat(250);
        let board = format!(
            "## C\n\
### A <!-- rb-id: R-001 -->\n- [ ] 確認済み\nメモ:\n\
### B <!-- rb-id: R-002 -->\n- [x] 確認済み\nメモ:\n\
### C <!-- rb-id: R-003 -->\n- [ ] 確認済み\nメモ: この方針で進めてください\n\
### D <!-- rb-id: R-004 -->\n- [x] 確認済み\nメモ: {long}\n"
        );
        let path = ctx.handoff_dir.join("review_board.md");
        std::fs::write(&path, &board).unwrap();
        let rb = load(&ctx)["review_board"].clone();
        assert_eq!(rb["pending_count"], 1);
        assert_eq!(rb["answered_count"], 3);
        let items = rb["answered_items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(
            items[0],
            json!({
                "id": "R-002", "title": "B", "answer_summary": "checked",
                "selected": [], "memo": "",
                "item_type": null, "task_id": null, "doc_id": null,
            })
        );
        assert_eq!(items[1]["answer_summary"], "この方針で進めてください");
        assert_eq!(items[1]["memo"], "この方針で進めてください");
        assert_eq!(items[2]["answer_summary"], "あ".repeat(100));
        assert_eq!(items[2]["memo"], "あ".repeat(200));
        assert_eq!(items[2]["truncated"], true);
        assert!(items[0].get("truncated").is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), board);

        // A user checking the pending item is picked up by the next call.
        std::fs::write(
            &path,
            board.replace("- [ ] 確認済み\nメモ:\n##", "- [x] 確認済み\nメモ:\n##"),
        )
        .unwrap();
        let rb = load(&ctx)["review_board"].clone();
        assert_eq!(rb["pending_count"], 0);
        assert_eq!(rb["answered_count"], 4);
    }

    const RICH_BOARD: &str = "## C\n\
### Pick <!-- rb-id: R-001 -->\n- item_type: decision\n- task_id: t1\n- doc_id: doc-1\n\n\
- [x] Option A\n- [ ] Option B\n\n- [ ] 確認済み\n\nメモ: go with A\n\
### Pending <!-- rb-id: R-002 -->\n- [ ] 確認済み\nメモ:\n";

    #[test]
    fn answered_item_carries_selected_choices_memo_type_and_links() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        let path = ctx.handoff_dir.join("review_board.md");
        std::fs::write(&path, RICH_BOARD).unwrap();
        let rb = load(&ctx)["review_board"].clone();
        assert_eq!(rb["pending_count"], 1);
        let item = &rb["answered_items"][0];
        assert_eq!(item["selected"], json!(["Option A"]));
        assert_eq!(item["memo"], "go with A");
        assert_eq!(item["item_type"], "decision");
        assert_eq!(item["task_id"], "t1");
        assert_eq!(item["doc_id"], "doc-1");
    }

    fn board_of(n: usize, answered: usize, memo: &str) -> String {
        let mut text = String::from("## C\n");
        for i in 1..=n {
            let memo = if i <= answered { memo } else { "" };
            text.push_str(&format!(
                "### Item {i} <!-- rb-id: R-{i:03} -->\n- [ ] 確認済み\nメモ: {memo}\n"
            ));
        }
        text
    }

    #[test]
    fn compact_mode_lists_three_answered_items_cut_to_200_characters() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        std::fs::write(
            ctx.handoff_dir.join("review_board.md"),
            board_of(6, 5, &"x".repeat(250)),
        )
        .unwrap();
        let rb = load(&ctx)["review_board"].clone();
        assert_eq!(rb["pending_count"], 1);
        assert_eq!(rb["answered_count"], 5);
        let items = rb["answered_items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["id"], "R-001");
        assert_eq!(items[0]["memo"].as_str().unwrap().chars().count(), 200);
        assert_eq!(items[0]["truncated"], true);

        let full: Value =
            serde_json::from_str(&handle(&ctx, &json!({ "task_tree": "full" })).unwrap()).unwrap();
        let items = full["review_board"]["answered_items"].as_array().unwrap();
        assert_eq!(items.len(), 5);
        assert_eq!(items[0]["memo"].as_str().unwrap().chars().count(), 250);
    }

    #[test]
    fn review_board_no_answered_items_when_no_pending() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        std::fs::write(
            ctx.handoff_dir.join("review_board.md"),
            board_of(5, 5, "done"),
        )
        .unwrap();
        let rb = load(&ctx)["review_board"].clone();
        assert_eq!(rb["pending_count"], 0);
        assert_eq!(rb["answered_count"], 5);
        let items = rb["answered_items"].as_array().unwrap();
        assert_eq!(items.len(), 0);
    }

    #[test]
    fn compact_review_board_of_a_50_item_board_stays_under_2kb() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        for memo in ["x".repeat(400), "あ".repeat(400)] {
            std::fs::write(
                ctx.handoff_dir.join("review_board.md"),
                board_of(50, 10, &memo),
            )
            .unwrap();
            let rb = load(&ctx)["review_board"].clone();
            assert_eq!(rb["pending_count"], 40);
            assert_eq!(rb["answered_count"], 10);
            let size = serde_json::to_string(&rb).unwrap().len();
            assert!(size < 2048, "review_board is {size} bytes");
        }
    }

    #[test]
    fn review_board_with_no_items_is_an_empty_object_not_null() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        crate::storage::review_board::init_board(&ctx.handoff_dir).unwrap();
        let rb = load(&ctx)["review_board"].clone();
        assert_eq!(
            rb,
            json!({ "pending_count": 0, "answered_count": 0, "provisional_pending_count": 0,
                    "answered_items": [] })
        );
    }

    #[test]
    fn unreadable_review_board_warns_and_keeps_the_context() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        // A directory in place of the file makes the read fail with a
        // non-NotFound error.
        std::fs::create_dir(ctx.handoff_dir.join("review_board.md")).unwrap();
        let out = load(&ctx);
        assert!(out["review_board"].is_null());
        assert!(out["warnings"].to_string().contains("review_board"));
    }

    fn add_milestone(ctx: &HandlerContext) {
        let out =
            crate::mcp::handlers::milestones::handle_add(ctx, &json!({ "name": "m1" })).unwrap();
        assert!(!out.contains("\"error\""), "{out}");
    }

    fn save_doc(ctx: &HandlerContext, slug: &str, doc_type: &str) {
        let out = crate::mcp::handlers::docs::handle_doc_save(
            ctx,
            &json!({ "slug": slug, "title": "T", "doc_type": doc_type,
                     "body": "# T\n\nBody.\n" }),
        )
        .unwrap();
        assert!(!out.contains("\"error\""), "{out}");
    }

    /// FR-PLA-005 / SPEC-PLA-005 AC1: milestones and no plan document.
    #[test]
    fn migration_hint_is_returned_for_milestones_without_a_plan_document() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        add_milestone(&ctx);
        let hint = &load(&ctx)["migration_hint"];
        assert!(
            hint["message"].as_str().is_some_and(|m| !m.is_empty()),
            "{hint}"
        );
        let action = hint["action"].as_str().unwrap_or_default();
        assert!(
            action.contains("handoff_doc_save") && action.contains("plan"),
            "{hint}"
        );
    }

    /// AC2: a plan document (any layer, any content) silences the hint.
    #[test]
    fn migration_hint_is_absent_when_a_plan_document_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        add_milestone(&ctx);
        save_doc(&ctx, "the-plan", "plan");
        assert!(load(&ctx).get("migration_hint").is_none());
    }

    /// AC3 + AC4: no milestone -> no hint, with or without a plan.
    #[test]
    fn migration_hint_is_absent_without_milestones() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        assert!(load(&ctx).get("migration_hint").is_none());
        save_doc(&ctx, "the-plan", "plan");
        assert!(load(&ctx).get("migration_hint").is_none());
    }

    /// AC5: other document types do not count as a plan.
    #[test]
    fn migration_hint_is_returned_when_only_non_plan_documents_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        add_milestone(&ctx);
        save_doc(&ctx, "a-spec", "spec");
        assert!(load(&ctx).get("migration_hint").is_some());
    }

    /// Unreadable documents must not cost the caller its context, and must not
    /// produce a false hint: the failure is reported as a warning instead.
    #[test]
    fn unreadable_docs_dir_warns_and_gives_no_migration_hint() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = init_project(&tmp);
        add_milestone(&ctx);
        let docs = ctx.handoff_dir.join("docs");
        let _ = std::fs::remove_dir_all(&docs);
        std::fs::write(&docs, "not a directory").unwrap();
        let out = load(&ctx);
        assert!(out.get("migration_hint").is_none());
        assert!(
            out["warnings"].to_string().contains("migration_hint"),
            "{out}"
        );
    }
}
