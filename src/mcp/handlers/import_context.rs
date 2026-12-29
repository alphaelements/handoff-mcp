use std::path::Path;

use anyhow::{Context, Result};
use chrono::Utc;
use serde_json::Value;

use super::auto_place::{self, check_origin, stamp_origin, Created};
use super::milestones::{requested_task_milestone, unknown_milestone_warnings};
use super::save_context::{
    append_session_event, prune_sessions_per_config, transition_group_member,
};
use super::session_roadmap::{self, caller_session_id, stamp_created_by, LazyProject};
use super::update_task::{append_review_board_sync, extract_schedule, ReviewTransition};
use super::{lineage, HandlerContext};
use crate::storage::config::read_config;
use crate::storage::docs::DocSet;
use crate::storage::git::capture_git_state;
use crate::storage::session_target::{own_active_group, Caller, OWNER_V};
use crate::storage::sessions::{
    find_active_primary_session_id, generate_session_id, read_session_entries, write_open_session,
    SessionData, SessionEntry,
};
use crate::storage::tasks::*;

/// The caller's own active session an import is written over or beside.
enum OwnActive {
    /// Closed by this import, which takes its place.
    Replaced(String),
    /// Left open (`skip_session_close`); the import is added beside it.
    Beside(String),
    None,
}

/// Write an imported session as `open` and record its `session.created`
/// event (carrying the caller's `agent_id`). The id is assigned here so the
/// event can name the session the writer creates. It takes over the roadmap
/// record of the caller's own active session, else of the session it continues;
/// returns the warnings about that and about the choice of that session.
fn write_imported_session(
    ctx: &HandlerContext,
    sessions_dir: &Path,
    mut data: SessionData,
    own_active: OwnActive,
    docs: Option<&DocSet>,
) -> Result<Vec<String>> {
    let session_id = data.id.get_or_insert_with(generate_session_id).clone();
    let (replaced, beside) = match own_active {
        OwnActive::Replaced(id) => (Some(id), None),
        OwnActive::Beside(id) => (None, Some(id)),
        OwnActive::None => (None, None),
    };
    // The import replaces the caller's own active session, so it continues
    // that one; with none to replace it decides like any other creation.
    let (continues, uncertain, mut warnings) = match replaced {
        Some(id) => {
            lineage::forget(&ctx.handoff_dir, &ctx.project_dir.to_string_lossy());
            (vec![id], false, Vec::new())
        }
        None => {
            let entries = read_session_entries(sessions_dir)?;
            let scope = crate::storage::detect_session_scope(&ctx.project_dir);
            // As a session `save_context` creates: with none of the caller's to
            // go on from, one of a linked worktree hangs off the primary's, whose
            // plan `load_context` shows there.
            if beside.is_none() && scope == "worktree" {
                data.parent_session_id =
                    find_active_primary_session_id(sessions_dir, ctx.agent_id.as_deref())?;
            }
            let found = lineage::continues_for_new(&lineage::NewSessionLineage {
                ctx,
                sessions_dir,
                entries: &entries,
                explicit: None,
                token: None,
                parent: data.parent_session_id.as_deref(),
                scope,
            })?;
            (found.continues, found.uncertain, found.warnings)
        }
    };
    // Beside an active session the work in hand is that session's, whatever
    // the import continues, so its plan scope is taken. The approval is not:
    // the user gave it to that session, which goes on.
    let (source, uncertain) = match &beside {
        Some(id) => (std::slice::from_ref(id), false),
        None => (continues.as_slice(), uncertain),
    };
    let mut roadmap = session_roadmap::inherited(
        sessions_dir,
        &read_session_entries(sessions_dir)?,
        source,
        uncertain,
        &mut LazyProject::over(&ctx.handoff_dir, docs),
        &mut warnings,
    );
    if beside.is_some() && roadmap.approval.take().is_some() {
        warnings.push(
            "Warning: the approval of the active session was not taken over; it stays with \
             that session."
                .to_string(),
        );
    }
    data.roadmap = roadmap.to_value();
    lineage::stamp_new(&mut data, continues, &ctx.project_dir);
    write_open_session(sessions_dir, &data)?;
    append_session_event(
        &ctx.handoff_dir,
        "session.created",
        Some(&session_id),
        ctx.agent_id.as_deref(),
    );
    Ok(warnings)
}

/// Close the caller's own active sessions (and ownerless ones) before an
/// imported session replaces them. Another agent's active session is never
/// closed by an import, and neither is one that changed hands since it was
/// read (reported in `notes`). Returns the id of the most recently updated
/// session it closed, which the import continues.
fn close_own_active_sessions(
    ctx: &HandlerContext,
    sessions_dir: &Path,
    notes: &mut Vec<String>,
) -> Result<Option<String>> {
    let worktree = ctx.project_dir.to_string_lossy().to_string();
    let caller = Caller {
        agent_id: ctx.agent_id.as_deref(),
        worktree: &worktree,
    };
    let entries = read_session_entries(sessions_dir)?;
    let mut closed = Vec::new();
    for entry in own_active_group(&entries, &caller) {
        if !transition_group_member(ctx, sessions_dir, entry, &caller, "closed", notes)? {
            continue;
        }
        append_session_event(
            &ctx.handoff_dir,
            "session.closed",
            entry.data.id.as_deref(),
            ctx.agent_id.as_deref(),
        );
        if let Some(id) = entry.data.id.as_deref() {
            notes.extend(super::save_context::end_session_claims(
                &ctx.handoff_dir,
                id,
            ));
            closed.push(entry);
        }
    }
    Ok(latest_id(closed))
}

/// The id of the most recently updated of `entries`.
fn latest_id<'a>(entries: impl IntoIterator<Item = &'a SessionEntry>) -> Option<String> {
    entries
        .into_iter()
        .filter_map(|e| Some((e.data.ended_at.as_deref(), e.data.id.as_deref()?)))
        .max()
        .map(|(_, id)| id.to_string())
}

/// Close the caller's own active sessions, or with `keep` find the one that
/// stays beside the import.
fn settle_own_active(
    ctx: &HandlerContext,
    sessions_dir: &Path,
    keep: bool,
    notes: &mut Vec<String>,
) -> Result<OwnActive> {
    if !keep {
        let closed = close_own_active_sessions(ctx, sessions_dir, notes)?;
        return Ok(closed.map_or(OwnActive::None, OwnActive::Replaced));
    }
    let worktree = ctx.project_dir.to_string_lossy();
    let caller = Caller {
        agent_id: ctx.agent_id.as_deref(),
        worktree: &worktree,
    };
    let entries = read_session_entries(sessions_dir)?;
    let kept = latest_id(own_active_group(&entries, &caller));
    Ok(kept.map_or(OwnActive::None, OwnActive::Beside))
}

/// Ownership of a session written by this call: the caller's identity (none
/// for the CLI), worktree and scope.
fn imported_owner(
    ctx: &HandlerContext,
) -> (Option<String>, Option<u32>, Option<String>, Option<String>) {
    (
        ctx.agent_id.clone(),
        ctx.agent_id.as_ref().map(|_| OWNER_V),
        Some(ctx.project_dir.to_string_lossy().to_string()),
        Some(crate::storage::detect_session_scope(&ctx.project_dir).to_string()),
    )
}

pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let project_dir = &ctx.project_dir;
    let handoff = &ctx.handoff_dir;
    let tasks_dir = handoff.join("tasks");
    let sessions_dir = handoff.join("sessions");
    let config_path = handoff.join("config.toml");

    let source = arguments
        .get("source")
        .ok_or_else(|| anyhow::anyhow!("'source' parameter is required"))?;
    let source_description = source
        .get("description")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'source.description' is required"))?;
    let source_format = source
        .get("format")
        .and_then(|v| v.as_str())
        .unwrap_or("other");

    // Checked before any task is written: a call rejected for its session must
    // leave nothing behind.
    let session = arguments
        .get("session")
        .map(|session| {
            session
                .get("summary")
                .and_then(|v| v.as_str())
                .map(|summary| (session, summary))
                .ok_or_else(|| {
                    anyhow::anyhow!("'session.summary' is required when session is provided")
                })
        })
        .transpose()?;

    let require_estimate_hours = read_config(&config_path)
        .map(|c| c.settings.require_estimate_hours)
        .unwrap_or(true);

    let mut tasks_created: u32 = 0;
    let mut top_level_count: u32 = 0;
    let mut nested_count: u32 = 0;
    let mut created_top_level_ids: Vec<String> = Vec::new();
    // Every task written, parents before their children, as the payload gave it.
    let mut imported: Vec<(String, &Value)> = Vec::new();
    let mut origin_warnings: Vec<String> = Vec::new();
    // The tasks written straight into `review`, for the Review Board.
    let mut board_changes: Vec<(String, ReviewTransition)> = Vec::new();

    super::arg_check::reject_undeclared("handoff_import_context", "tasks", arguments)?;
    if let Some(tasks) = arguments.get("tasks").and_then(|v| v.as_array()) {
        // Validate the whole payload before creating anything. Import writes many
        // tasks in one call, so a rejection discovered mid-tree would otherwise
        // leave a half-written forest behind and burn task IDs —
        // `next_top_level_id` counts directories, not task files.
        //
        // Nothing is created yet, so `next_top_level_id` keeps returning the same
        // value; project the IDs the writing pass below will assign, purely so the
        // rejection names the task the caller sent.
        let _creation = lock_task_creation(&tasks_dir)?;
        let first_id = next_top_level_id(&tasks_dir)?;
        let first_n: u32 = first_id
            .strip_prefix('t')
            .and_then(|n| n.parse().ok())
            .with_context(|| format!("Unexpected task id form: {first_id}"))?;
        let mut pending_deps: Vec<(String, Vec<String>)> = Vec::new();
        for (i, task_val) in tasks.iter().enumerate() {
            let projected_id = format!("t{}", first_n + i as u32);
            validate_task_recursive(
                &tasks_dir,
                &projected_id,
                task_val,
                require_estimate_hours,
                &mut pending_deps,
            )?;
        }

        // Check the dependency graph once, with every task in this payload already
        // in it. Task-at-a-time checking would both reject a valid dependency on a
        // sibling still unwritten and miss a cycle confined to the payload.
        validate_dependencies_batch(&tasks_dir, &pending_deps)?;

        let created_by_session = caller_session_id(ctx);
        for task_val in tasks {
            let title = task_title(task_val)?;

            let task_id = next_top_level_id(&tasks_dir)?;
            let mut written = Written {
                tasks: &mut imported,
                warnings: &mut origin_warnings,
                board_changes: &mut board_changes,
                created_by_session: created_by_session.as_deref(),
            };
            let count =
                create_task_recursive(&tasks_dir, &task_id, None, title, task_val, &mut written)?;
            tasks_created += count;
            top_level_count += 1;
            nested_count += count - 1;
            created_top_level_ids.push(task_id);
        }
    }

    // Before the session is settled: the scope of the caller's session, which
    // the import may close, says where the new tasks go.
    let mut docs = None;
    let created: Vec<Created> = imported
        .iter()
        .map(|(id, task_val)| Created {
            id,
            payload: Some(task_val),
        })
        .collect();
    let (roadmap, roadmap_warnings) =
        auto_place::place_created(ctx, &created, &mut docs).into_bulk();

    // After the placement, so that an item lists the links it wrote.
    let mut board_warnings = String::new();
    for (task_id, change) in board_changes {
        append_review_board_sync(
            &ctx.project_dir,
            handoff,
            &tasks_dir,
            &task_id,
            Some(change),
            docs.as_ref(),
            &mut board_warnings,
        );
    }

    let skip_session_close = arguments
        .get("skip_session_close")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut session_saved = false;
    let mut prune_lines: Vec<String> = Vec::new();
    let mut close_notes: Vec<String> = Vec::new();
    if let Some((session, summary)) = session {
        let own_active =
            settle_own_active(ctx, &sessions_dir, skip_session_close, &mut close_notes)?;
        let git_state = capture_git_state(project_dir)?;
        let now = Utc::now().to_rfc3339();

        let mut handoff_notes = extract_array(session, "handoff_notes");

        if let Some(raw_notes) = arguments.get("raw_notes").and_then(|v| v.as_str()) {
            if !raw_notes.is_empty() {
                handoff_notes.push(serde_json::json!({
                    "note": raw_notes,
                    "category": "context"
                }));
            }
        }

        let mut environment = session
            .get("environment")
            .cloned()
            .unwrap_or(serde_json::json!({}));
        if let Some(env_obj) = environment.as_object_mut() {
            env_obj.insert(
                "import_source".to_string(),
                serde_json::json!({
                    "description": source_description,
                    "format": source_format
                }),
            );
        }

        let owner = imported_owner(ctx);
        let data = SessionData {
            version: 2,
            id: None,
            ended_at: Some(now),
            summary: summary.to_string(),
            branch: Some(git_state.branch),
            commit: Some(git_state.commit),
            dirty_files: git_state.dirty_files,
            decisions: extract_array(session, "decisions"),
            blockers: extract_string_array(session, "blockers"),
            checklist: extract_array(session, "checklist"),
            handoff_notes,
            references: extract_array(session, "references"),
            context_pointers: extract_array(session, "context_pointers"),
            environment: Some(environment),
            timeline: None,
            label: None,
            parent_session_id: None,
            related_task_ids: Vec::new(),
            agent_id: owner.0,
            owner_v: owner.1,
            worktree: owner.2,
            scope: owner.3,
            ..Default::default()
        };

        close_notes.extend(write_imported_session(
            ctx,
            &sessions_dir,
            data,
            own_active,
            docs.as_ref(),
        )?);

        prune_lines.extend(prune_sessions_per_config(handoff, ctx.agent_id.as_deref())?);

        session_saved = true;
    } else if let Some(raw_notes) = arguments.get("raw_notes").and_then(|v| v.as_str()) {
        if !raw_notes.is_empty() {
            let own_active =
                settle_own_active(ctx, &sessions_dir, skip_session_close, &mut close_notes)?;
            let git_state = capture_git_state(project_dir)?;
            let now = Utc::now().to_rfc3339();

            let owner = imported_owner(ctx);
            let data = SessionData {
                version: 2,
                id: None,
                ended_at: Some(now),
                summary: format!("[import] {source_description}"),
                branch: Some(git_state.branch),
                commit: Some(git_state.commit),
                dirty_files: git_state.dirty_files,
                decisions: Vec::new(),
                blockers: Vec::new(),
                checklist: Vec::new(),
                handoff_notes: vec![serde_json::json!({
                    "note": raw_notes,
                    "category": "context"
                })],
                references: Vec::new(),
                context_pointers: Vec::new(),
                environment: Some(serde_json::json!({
                    "import_source": {
                        "description": source_description,
                        "format": source_format
                    }
                })),
                timeline: None,
                label: None,
                parent_session_id: None,
                related_task_ids: Vec::new(),
                agent_id: owner.0,
                owner_v: owner.1,
                worktree: owner.2,
                scope: owner.3,
                ..Default::default()
            };

            close_notes.extend(write_imported_session(
                ctx,
                &sessions_dir,
                data,
                own_active,
                docs.as_ref(),
            )?);

            prune_lines.extend(prune_sessions_per_config(handoff, ctx.agent_id.as_deref())?);

            session_saved = true;
        }
    }

    let mut msg = format!("Import complete:\n  Source: {source_description}");

    if tasks_created > 0 {
        msg.push_str(&format!(
            "\n  Tasks created: {tasks_created} ({top_level_count} top-level, {nested_count} nested)"
        ));
    } else {
        msg.push_str("\n  Tasks created: 0");
    }

    if session_saved {
        msg.push_str("\n  Session saved: yes");
    }
    let board_lines = board_warnings.lines().filter(|line| !line.is_empty());
    for line in board_lines {
        msg.push_str("\n  ");
        msg.push_str(line);
    }
    for line in prune_lines.iter().chain(&close_notes) {
        msg.push_str("\n  ");
        msg.push_str(line);
    }

    if arguments
        .get("raw_notes")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.is_empty())
    {
        msg.push_str("\n  Raw notes: saved as handoff_note (context)");
    }

    // Advisory, as in `handoff_update_task`: each milestone name the imported
    // tasks were given that config.toml does not define, once per name.
    let mut milestones = Vec::new();
    for task_val in arguments
        .get("tasks")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        collect_requested_milestones(task_val, &mut milestones);
    }
    for warning in unknown_milestone_warnings(handoff, milestones) {
        msg.push_str("\n  ");
        msg.push_str(&warning);
    }

    // Requirement-link guidance (REQ-TRC-003): an import cannot link its
    // tasks, so it names the ones that ended up as orphans, in one line for
    // the whole import. The tasks are already written, so a failure to work
    // the list out is reported instead of failing the import.
    let guidance =
        super::creation_guidance::summary_for_import(handoff, &created_top_level_ids, &mut docs);
    match guidance {
        Ok(Some(line)) => {
            msg.push_str("\n  ");
            msg.push_str(&line);
        }
        Ok(None) => {}
        Err(e) => msg.push_str(&format!(
            "\n  Warning: requirement-link guidance check failed: {e:#}"
        )),
    }

    // The placement and the session both read the plans, and both say when
    // one of them cannot be read: told once.
    let new_warnings = roadmap_warnings
        .iter()
        .filter(|warning| !close_notes.contains(warning));
    for warning in origin_warnings.iter().chain(new_warnings) {
        msg.push_str("\n  ");
        msg.push_str(warning);
    }
    if let Some(roadmap) = roadmap {
        msg.push_str("\n  roadmap: ");
        msg.push_str(&serde_json::to_string(&roadmap)?);
    }

    Ok(msg)
}

/// The milestone names the payload gives `task_val` and the tasks below it.
fn collect_requested_milestones<'a>(task_val: &'a Value, out: &mut Vec<&'a str>) {
    out.extend(requested_task_milestone(task_val));
    for child in task_children(task_val).into_iter().flatten() {
        collect_requested_milestones(child, out);
    }
}

// The validating pass and the writing pass must read the payload identically, or
// a task could pass validation and then be written as something else. These three
// accessors are the single source of truth for the fields the estimate rule keys
// on; both passes go through them rather than reaching into `task_val` directly.

fn task_title(task_val: &Value) -> Result<&str> {
    task_val
        .get("title")
        .and_then(|v| v.as_str())
        .filter(|title| !title.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("Each task requires a 'title' that is not blank"))
}

fn task_status(task_val: &Value) -> &str {
    task_val
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("todo")
}

fn task_children(task_val: &Value) -> Option<&Vec<Value>> {
    task_val.get("children").and_then(|v| v.as_array())
}

/// Check one task subtree against the rules `create_task_recursive` would
/// otherwise only discover after writing earlier siblings to disk.
///
/// `has_children` is read from the payload, not the filesystem: at this point the
/// child directories do not exist, so a filesystem probe would call every parent
/// a leaf and demand an estimate it is exempt from.
fn validate_task_recursive(
    tasks_dir: &Path,
    task_id: &str,
    task_val: &Value,
    require_estimate_hours: bool,
    pending_deps: &mut Vec<(String, Vec<String>)>,
) -> Result<()> {
    let title = task_title(task_val)?;

    let status = task_status(task_val);
    if !is_valid_status(status) {
        anyhow::bail!("Invalid status: {status}");
    }

    validate_priority(task_val.get("priority").and_then(|v| v.as_str()))?;
    check_origin(tasks_dir, task_val)?;

    let children = task_children(task_val);
    // An empty `children` array creates no child tasks, so such a task is a leaf
    // and owes an estimate — matching what the writing pass will produce.
    let has_children = children.is_some_and(|c| !c.is_empty());

    // import only ever creates, so `is_create` is true and the resend example
    // carries `title` — the caller has no stored task to preserve it.
    validate_estimate_required(
        require_estimate_hours,
        task_id,
        title,
        status,
        has_children,
        true,
        extract_schedule(task_val).as_ref(),
    )?;

    // Record this task's edges under the ID the writing pass will give it, so the
    // batch cycle check below sees the graph as it will exist after the import.
    pending_deps.push((
        task_id.to_string(),
        extract_string_array_from(task_val, "dependencies"),
    ));

    if let Some(children) = children {
        for (i, child_val) in children.iter().enumerate() {
            let child_id = format!("{task_id}.{}", i + 1);
            validate_task_recursive(
                tasks_dir,
                &child_id,
                child_val,
                require_estimate_hours,
                pending_deps,
            )?;
        }
    }

    Ok(())
}

/// What the writing pass records about the tasks it writes.
struct Written<'w, 'p> {
    tasks: &'w mut Vec<(String, &'p Value)>,
    warnings: &'w mut Vec<String>,
    board_changes: &'w mut Vec<(String, ReviewTransition)>,
    created_by_session: Option<&'w str>,
}

fn create_task_recursive<'p>(
    tasks_dir: &std::path::Path,
    task_id: &str,
    parent_dir: Option<&std::path::Path>,
    title: &str,
    task_val: &'p Value,
    written: &mut Written<'_, 'p>,
) -> Result<u32> {
    let slug = title_to_slug(title);
    let dir_name = format!("{task_id}-{slug}");
    let base_dir = parent_dir.unwrap_or(tasks_dir);
    let task_dir = base_dir.join(&dir_name);

    create_task_dir_all(&task_dir, task_id)?;

    let now = Utc::now().to_rfc3339();
    let status = task_status(task_val);

    // `validate_task_recursive` has already passed on this payload, so these two
    // cannot fail here. They stay as defense-in-depth: this function writes to
    // disk, and a future caller that forgets the pre-pass must not slip an
    // invalid status or priority through unchecked.
    if !is_valid_status(status) {
        anyhow::bail!("Invalid status: {status}");
    }

    let priority = task_val.get("priority").and_then(|v| v.as_str());
    validate_priority(priority)?;

    let completed_at = if is_terminal_status(status) {
        Some(now.clone())
    } else {
        None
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
        updated_at: Some(now),
        completed_at,
        labels: extract_string_array_from(task_val, "labels"),
        links: extract_string_array_from(task_val, "links"),
        task_links: Vec::new(),
        done_criteria: extract_done_criteria(task_val),
        schedule: extract_schedule(task_val),
        dependencies: extract_string_array_from(task_val, "dependencies"),
        order: task_val
            .get("order")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32),
        assignee: task_val
            .get("assignee")
            .and_then(|v| v.as_str())
            .map(String::from),
        lock: None,
        scope_paths: extract_string_array_from(task_val, "scope_paths"),
        extra: std::collections::HashMap::new(),
    };
    stamp_created_by(&mut data.extra, written.created_by_session);
    let origin_warning = stamp_origin(tasks_dir, task_val, &mut data.extra)?;

    write_task(&task_dir, status, &data)?;
    written.tasks.push((task_id.to_string(), task_val));
    written.warnings.extend(origin_warning);
    if let Some(change) = ReviewTransition::of_created(status, &data) {
        written.board_changes.push((task_id.to_string(), change));
    }

    let mut count: u32 = 1;

    if let Some(children) = task_children(task_val) {
        for (i, child_val) in children.iter().enumerate() {
            let child_title = task_title(child_val)?;

            let child_id = format!("{task_id}.{}", i + 1);
            count += create_task_recursive(
                &task_dir,
                &child_id,
                Some(&task_dir),
                child_title,
                child_val,
                written,
            )?;
        }
    }

    Ok(count)
}

fn extract_array(val: &Value, key: &str) -> Vec<Value> {
    val.get(key)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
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

fn extract_string_array_from(val: &Value, key: &str) -> Vec<String> {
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
