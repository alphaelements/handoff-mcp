//! The I/O side of putting new tasks on the roadmap (SPEC-RMAP-005). Reads
//! the documents, the task tree and the caller's session once per call, asks
//! [`crate::roadmap::placement`] about each new task, writes what it decided
//! and words the response lines.
//!
//! The tasks are already written when this runs, so nothing here can fail the
//! call: what goes wrong is a warning.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::Value;

use super::docs::{apply_requirement_diff_and_propagate, plan_link_change, LinkDiff};
use super::milestones::frozen_assignment_warning;
use super::roadmap::Tasks;
use super::HandlerContext;
use crate::roadmap::approval::SessionRoadmap;
use crate::roadmap::placement::{AutoPlace, NewTask, Notice, Placement, Placer, Report};
use crate::roadmap::{Roadmap, PLAN_DOC_TYPE};
use crate::storage::config::{read_config_lenient, Config};
use crate::storage::docs::{doc_body_path, read_all_docs_with_unreadable, UnreadableDoc};
use crate::storage::session_target::{caller_session, Caller, CallerSession};
use crate::storage::sessions::read_session_entries;
use crate::storage::tasks::{
    build_task_index, find_task_dir_by_id, read_modify_write_task_locked, read_task, TaskData,
    TaskIndex,
};

/// Key of a task that names the task it was found while working on.
const ORIGIN_TASK_ID: &str = "origin_task_id";
/// Role of the link to a plan item.
const PLAN_LINK_ROLE: &str = "implements";

const FAILED_CODE: &str = "ROADMAP_PLACEMENT_FAILED";

/// The `task.origin_task_id` of a call. `null` is the same as leaving it out.
fn requested_origin(task_val: &Value) -> Option<&Value> {
    task_val.get(ORIGIN_TASK_ID).filter(|v| !v.is_null())
}

/// Rejects an `origin_task_id` that is not a task id.
pub(super) fn check_origin_argument(task_val: &Value) -> Result<()> {
    match requested_origin(task_val) {
        Some(value) if !value.is_string() => {
            bail!("'task.{ORIGIN_TASK_ID}' must be a task id (got {value})")
        }
        _ => Ok(()),
    }
}

/// The origin says how a task came to be, so only creating it takes one.
pub(super) fn reject_origin_on_update(task_val: &Value) -> Result<()> {
    if requested_origin(task_val).is_some() {
        bail!(
            "'task.{ORIGIN_TASK_ID}' is only taken when a task is created, and cannot be changed \
             afterwards. Nothing was changed."
        );
    }
    Ok(())
}

/// Stores the origin on a task about to be created, when it exists; else the
/// warning to answer with.
pub(super) fn stamp_origin(
    tasks_dir: &Path,
    task_val: &Value,
    extra: &mut HashMap<String, Value>,
) -> Result<Option<String>> {
    let Some(origin) = requested_origin(task_val).and_then(Value::as_str) else {
        return Ok(None);
    };
    if find_task_dir_by_id(tasks_dir, origin)?.is_none() {
        return Ok(Some(format!(
            "Warning [UNKNOWN_ORIGIN_TASK]: there is no task '{origin}', so the task was created \
             without an origin."
        )));
    }
    extra.insert(ORIGIN_TASK_ID.to_string(), Value::from(origin));
    Ok(None)
}

/// What happened to one new task.
#[derive(Debug)]
pub(super) struct TaskOutcome {
    pub task_id: String,
    /// `None` when there is nothing to tell about it.
    pub report: Option<Report>,
    /// Warnings about this task.
    pub warnings: Vec<String>,
}

/// What happened to the new tasks of one call.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    /// Warnings about the call as a whole.
    pub warnings: Vec<String>,
    pub tasks: Vec<TaskOutcome>,
}

/// Puts the tasks `ids`, just created, on the roadmap. Name parents and
/// origins before the tasks that follow them: the roadmap is read once, and a
/// later task sees where an earlier one was put.
pub(super) fn place_created(ctx: &HandlerContext, ids: &[&str]) -> Outcome {
    let mut out = Outcome::default();
    if let Err(e) = place_into(ctx, ids, &mut out) {
        out.warnings.push(format!(
            "Warning [{FAILED_CODE}]: the task was created, but not put on the roadmap: {e:#}"
        ));
    }
    out
}

/// The response lines of a single new task, each without a line break.
pub(super) fn lines_for_created_task(ctx: &HandlerContext, task_id: &str) -> Vec<String> {
    let outcome = place_created(ctx, &[task_id]);
    let mut lines = outcome.warnings;
    for task in outcome.tasks {
        lines.extend(task.warnings);
        let Some(report) = task.report else {
            continue;
        };
        match serde_json::to_string(&report) {
            Ok(json) => lines.push(format!("roadmap_placement: {json}")),
            Err(e) => lines.push(format!("Warning [{FAILED_CODE}]: {e}")),
        }
        if !report.placed {
            let id = task.task_id;
            lines.push(format!(
                "Info [ROADMAP_UNPLACED]: task {id} is not on the roadmap. Put it on a plan item \
                 with handoff_update_task(task: {{id: \"{id}\", plan_items: [...]}}), or label it \
                 \"no-roadmap\" if it belongs to no plan."
            ));
        }
    }
    lines
}

/// Whether the unreadable document may be a plan. Its frontmatter cannot be
/// parsed, so only the `doc_type` line is looked for; a file that cannot be
/// read at all may be anything.
fn may_be_plan(handoff_dir: &Path, doc: &UnreadableDoc) -> bool {
    let Ok(text) = std::fs::read_to_string(doc_body_path(handoff_dir, &doc.slug)) else {
        return true;
    };
    text.lines().any(|line| {
        line.strip_prefix("doc_type:")
            .is_some_and(|value| value.trim().trim_matches(['"', '\'']) == PLAN_DOC_TYPE)
    })
}

/// The task tree and the ids of the tasks that cannot be read. One broken task
/// file must not stop every later task from being placed, so the tree is then
/// read again around it.
fn read_tree(tasks_dir: &Path) -> Result<(Vec<TaskIndex>, Vec<String>)> {
    if let Ok((tree, _)) = build_task_index(tasks_dir, u32::MAX) {
        return Ok((tree, Vec::new()));
    }
    let tasks = Tasks::read(tasks_dir)?;
    let broken = tasks.unreadable.into_iter().map(|(id, _)| id).collect();
    Ok((tasks.tree, broken))
}

fn auto_place_of(config: Option<&Config>) -> AutoPlace {
    AutoPlace::from_config(config.and_then(|c| c.roadmap.auto_place()))
}

fn place_into(ctx: &HandlerContext, ids: &[&str], out: &mut Outcome) -> Result<()> {
    let handoff = &ctx.handoff_dir;
    let (docs, unreadable) =
        read_all_docs_with_unreadable(handoff).context("Failed to read documents")?;
    let skipped: Vec<&str> = unreadable
        .iter()
        .filter(|doc| may_be_plan(handoff, doc))
        .map(|doc| doc.slug.as_str())
        .collect();
    if !skipped.is_empty() {
        out.warnings.push(format!(
            "Warning: the roadmap was judged without the plan document(s) that could not be read: \
             {}. Repair them with handoff_doc_repair_frontmatter.",
            skipped.join(", ")
        ));
    }

    let (config, config_warning) = read_config_lenient(handoff);
    let no_milestones = Default::default();
    let milestones = config.as_ref().map_or(&no_milestones, |c| &c.milestones);
    let tree = std::cell::OnceCell::<(Vec<TaskIndex>, Vec<String>)>::new();
    let roadmap = Roadmap::build(&docs, milestones, || {
        let read = read_tree(&handoff.join("tasks"))?;
        Ok::<_, anyhow::Error>(tree.get_or_init(|| read).0.as_slice())
    })?;
    if roadmap.is_empty() {
        return Ok(());
    }
    // Which milestones are closed, and whether to place at all, is unknown.
    if let Some(warning) = config_warning {
        bail!(warning);
    }
    let (tree, broken) = tree
        .get()
        .map_or((&[][..], &[][..]), |(tree, broken)| (tree, broken));
    if !broken.is_empty() {
        out.warnings.push(format!(
            "Warning: the roadmap was judged without the task(s) that could not be read: {}. \
             Repair their task files.",
            broken.join(", ")
        ));
    }
    if let Some(problem) = config.as_ref().and_then(|c| c.roadmap.auto_place_problem()) {
        out.warnings
            .push(format!("Warning: {problem}; \"auto\" was used."));
    }

    let mode = auto_place_of(config.as_ref());
    let session = session_scope(ctx, &roadmap, &mut out.warnings)?;
    let mut placer = Placer::new(&roadmap, tree, mode, session.items);
    for &id in ids {
        match place_one(handoff, &roadmap, &mut placer, id) {
            Ok(Some(task)) => out.tasks.push(task),
            Ok(None) => {}
            Err(e) => out.warnings.push(format!(
                "Warning [{FAILED_CODE}]: task {id} was created, but not put on the roadmap: {e:#}"
            )),
        }
    }
    let unplaced = out
        .tasks
        .iter()
        .any(|t| t.report.as_ref().is_some_and(|r| !r.placed));
    if unplaced && !session.ambiguous.is_empty() {
        out.warnings.push(format!(
            "Info [ROADMAP_SESSION_AMBIGUOUS]: several active sessions of yours are in this \
             worktree, so none was used: {}",
            session.ambiguous.join(", ")
        ));
    }
    Ok(())
}

/// What the caller's session says about where its new tasks go.
#[derive(Default)]
struct SessionScope {
    /// The items of its plan scope, as indexes into the roadmap.
    items: BTreeSet<usize>,
    /// The ids of the sessions when there are several and none can be used.
    ambiguous: Vec<String>,
}

/// The scope of the caller's own session in its worktree (SPEC-RMAP-003).
/// Empty without an agent id: a session of another agent is never used.
fn session_scope(
    ctx: &HandlerContext,
    roadmap: &Roadmap,
    warnings: &mut Vec<String>,
) -> Result<SessionScope> {
    let mut scope = SessionScope::default();
    if ctx.agent_id.is_none() {
        return Ok(scope);
    }
    let entries = read_session_entries(&ctx.handoff_dir.join("sessions"))
        .context("Failed to read sessions")?;
    let worktree = ctx.project_dir.to_string_lossy();
    let caller = Caller {
        agent_id: ctx.agent_id.as_deref(),
        worktree: &worktree,
    };
    let id = match caller_session(&entries, &caller) {
        CallerSession::One(id) => id,
        CallerSession::None => return Ok(scope),
        CallerSession::Ambiguous(ids) => {
            scope.ambiguous = ids;
            return Ok(scope);
        }
    };
    let stored = entries
        .iter()
        .find(|e| e.data.id.as_deref() == Some(id.as_str()))
        .and_then(|e| e.data.roadmap.as_ref());
    match SessionRoadmap::parse(stored) {
        Ok(record) => {
            scope.items = roadmap
                .recorded_scope(&record.refs())
                .iter()
                .flat_map(|part| roadmap.part_items(part))
                .collect();
        }
        Err(e) => warnings.push(format!(
            "Warning: the roadmap record of session {id} cannot be read and is ignored: {e}"
        )),
    }
    Ok(scope)
}

fn place_one(
    handoff_dir: &Path,
    roadmap: &Roadmap,
    placer: &mut Placer<'_>,
    task_id: &str,
) -> Result<Option<TaskOutcome>> {
    let task_dir = find_task_dir_by_id(&handoff_dir.join("tasks"), task_id)?
        .with_context(|| format!("task {task_id} is gone"))?;
    let (data, _) = read_task(&task_dir)?.with_context(|| format!("task {task_id} is gone"))?;
    let own_milestone = milestone_of(&data);
    let Some(placement) = placer.place(&NewTask {
        id: task_id,
        origin: data.extra.get(ORIGIN_TASK_ID).and_then(Value::as_str),
        links: &data.task_links,
        milestone: own_milestone,
    }) else {
        return Ok(None);
    };

    let mut warnings = Vec::new();
    if let Some(item) = placement.link {
        let item = &roadmap.items[item].id;
        warnings = link_plan_item(handoff_dir, &data, item)?;
    }
    let mut milestone = own_milestone.map(str::to_string);
    if let Some(planned) = &placement.milestone {
        give_milestone(&task_dir, planned)?;
        milestone = Some(planned.clone());
        warnings.extend(frozen_note(handoff_dir, &placement, planned));
    }
    warnings.extend(placement.notices.iter().map(|n| n.line(roadmap, task_id)));
    Ok(Some(TaskOutcome {
        task_id: task_id.to_string(),
        report: placement.report(roadmap, milestone.as_deref()),
        warnings,
    }))
}

fn milestone_of(data: &TaskData) -> Option<&str> {
    data.schedule.as_ref().and_then(|s| s.milestone.as_deref())
}

/// Links the task to `item` as `plan_items` does, so that the item's
/// `dev_stage` is derived again. Returns the warnings of the link write.
fn link_plan_item(handoff_dir: &Path, task: &TaskData, item: &str) -> Result<Vec<String>> {
    let _lock = crate::storage::docs::lock_documents(handoff_dir)?;
    let added = [item.to_string()];
    let roles = HashMap::from([(item.to_string(), PLAN_LINK_ROLE.to_string())]);
    let mut scan = None;
    let plan = plan_link_change(
        handoff_dir,
        &task.task_links,
        &added,
        &[],
        &roles,
        &mut scan,
    )?;
    let diff = LinkDiff {
        plan,
        roles: &roles,
        role_changes: &[],
        also_recompute: &[],
    };
    let applied =
        apply_requirement_diff_and_propagate(handoff_dir, &task.id, None, diff, &mut scan)?;
    // The write reports what it leaves out as warnings only.
    let written = match find_task_dir_by_id(&handoff_dir.join("tasks"), &task.id)? {
        Some(dir) => read_task(&dir)?,
        None => None,
    };
    let linked = written.is_some_and(|(data, _)| {
        data.task_links
            .iter()
            .any(|l| l.label.as_deref() == Some(item))
    });
    if !linked {
        bail!(
            "{item} could not be linked: {}",
            applied.warnings.join("; ")
        );
    }
    Ok(applied.warnings)
}

fn give_milestone(task_dir: &Path, milestone: &str) -> Result<()> {
    read_modify_write_task_locked(task_dir, |data, status| {
        let schedule = data.schedule.get_or_insert_with(Default::default);
        schedule
            .milestone
            .get_or_insert_with(|| milestone.to_string());
        Ok(status.to_string())
    })
}

/// The advisory every assignment to a frozen milestone gets, unless the
/// placement already says that the release grows.
fn frozen_note(handoff_dir: &Path, placement: &Placement, milestone: &str) -> Option<String> {
    let said = placement
        .notices
        .iter()
        .any(|n| matches!(n, Notice::Frozen(_)));
    (!said)
        .then(|| frozen_assignment_warning(handoff_dir, None, Some(milestone)))
        .flatten()
}
