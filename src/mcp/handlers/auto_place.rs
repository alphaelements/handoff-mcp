//! The I/O side of putting new tasks on the roadmap (SPEC-RMAP-005), for every
//! path that creates tasks. Reads the documents, the task tree and the caller's
//! session once per call, asks [`crate::roadmap::placement`] about each new
//! task, writes what it decided and words the response: a `roadmap_placement`
//! line for one task, a `roadmap` summary for a bulk path.
//!
//! The tasks are already written when this runs, so nothing here can fail the
//! call: what goes wrong is a warning.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::Value;

use super::creation_guidance::listed_ids;
use super::docs::{
    apply_requirement_diff_and_propagate, change_requirement_links, plan_link_change_from,
    LinkDiff, TaskScan, TaskWriteFailed,
};
use super::milestones::frozen_assignment_warning;
use super::requested_links::requested_links;
use super::task_reader::{Tasks, ORIGIN_TASK_ID};
use super::HandlerContext;
use crate::roadmap::approval::SessionRoadmap;
use crate::roadmap::placement::{AutoPlace, NewTask, Notice, Placement, Placer, Report};
use crate::roadmap::{Roadmap, PLAN_DOC_TYPE};
use crate::storage::config::{read_config_lenient, Config};
use crate::storage::docs::{doc_body_path, lock_documents, DocSet, UnreadableDoc};
use crate::storage::session_target::{caller_session, Caller, CallerSession};
use crate::storage::sessions::read_session_entries;
use crate::storage::tasks::{
    find_task_dir_by_id, read_modify_write_task_locked, read_task, TaskData, TaskLink,
};

/// Role of the link to a plan item.
const PLAN_LINK_ROLE: &str = "implements";
/// The argument of a task that names the plan items it is to be on.
const PLAN_ITEMS: &str = "plan_items";

const FAILED_CODE: &str = "ROADMAP_PLACEMENT_FAILED";
const UNPLACED_CODE: &str = "ROADMAP_UNPLACED";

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

/// The `task.origin_task_id` of a call when there is such a task. An error
/// names the origin when its task cannot be read.
fn known_origin<'a>(tasks_dir: &Path, task_val: &'a Value) -> Result<Option<&'a str>> {
    let Some(origin) = requested_origin(task_val).and_then(Value::as_str) else {
        return Ok(None);
    };
    // One message with the cause: a response shows only the outermost text.
    let found = find_task_dir_by_id(tasks_dir, origin)
        .map_err(|e| anyhow!("{ORIGIN_TASK_ID} '{origin}' cannot be looked up: {e:#}"))?;
    Ok(found.map(|_| origin))
}

/// Refuses an `origin_task_id` that is not a task id, or names a task that
/// cannot be read, for a path that checks its whole payload before writing.
pub(super) fn check_origin(tasks_dir: &Path, task_val: &Value) -> Result<()> {
    check_origin_argument(task_val)?;
    known_origin(tasks_dir, task_val)?;
    Ok(())
}

/// Stores the origin on a task about to be created, when it exists; else the
/// warning to answer with.
pub(super) fn stamp_origin(
    tasks_dir: &Path,
    task_val: &Value,
    extra: &mut HashMap<String, Value>,
) -> Result<Option<String>> {
    if let Some(origin) = known_origin(tasks_dir, task_val)? {
        extra.insert(ORIGIN_TASK_ID.to_string(), Value::from(origin));
        return Ok(None);
    }
    Ok(requested_origin(task_val)
        .and_then(Value::as_str)
        .map(|origin| {
            format!(
                "Warning [UNKNOWN_ORIGIN_TASK]: there is no task '{origin}', so the task was \
                 created without an origin."
            )
        }))
}

/// A task a call has just written.
pub(super) struct Created<'a> {
    pub id: &'a str,
    /// The task as the payload gave it, on a path that has not written the
    /// links of its `plan_items` yet (`handoff_import_context`).
    pub payload: Option<&'a Value>,
}

/// What happened to one new task.
#[derive(Debug)]
struct TaskOutcome {
    task_id: String,
    /// `None` when there is nothing to tell about it.
    report: Option<Report>,
    /// Warnings about this task that do not name it: what writing its link or
    /// milestone had to say.
    unnamed_warnings: Vec<String>,
    /// Warnings about this task, each naming it where that matters.
    warnings: Vec<String>,
}

/// What happened to the new tasks of one call.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    /// Warnings about the call as a whole.
    warnings: Vec<String>,
    tasks: Vec<TaskOutcome>,
}

/// The `roadmap` key of the response of a bulk path.
#[derive(Debug, Serialize)]
pub(super) struct BulkReport {
    placed: Vec<BulkPlaced>,
    unplaced: Vec<String>,
}

#[derive(Debug, Serialize)]
struct BulkPlaced {
    task_id: String,
    items: Vec<String>,
    reason: Option<&'static str>,
}

/// `line`, saying that it is about `task_id`: for a bulk path, whose response
/// is about many tasks. The `Warning [CODE]` or `Info [CODE]` head stays first.
fn about_task(task_id: &str, line: &str) -> String {
    match line.split_once(": ") {
        Some((head, rest)) if head.starts_with("Warning") || head.starts_with("Info") => {
            format!("{head}: task {task_id}: {rest}")
        }
        _ => format!("task {task_id}: {line}"),
    }
}

fn unplaced_line(task_id: &str) -> String {
    format!(
        "Info [{UNPLACED_CODE}]: task {task_id} is not on the roadmap. Put it on a plan item with \
         handoff_update_task(task: {{id: \"{task_id}\", {PLAN_ITEMS}: [...]}}), or label it \
         \"no-roadmap\" if it belongs to no plan."
    )
}

impl Outcome {
    /// For a call that created one task: its report, and the lines about it.
    pub(super) fn into_single(mut self) -> (Option<Report>, Vec<String>) {
        let task = self.tasks.pop();
        let mut lines = self.warnings;
        let Some(task) = task else {
            return (None, lines);
        };
        lines.extend(task.unnamed_warnings);
        lines.extend(task.warnings);
        if task.report.as_ref().is_some_and(|r| !r.placed) {
            lines.push(unplaced_line(&task.task_id));
        }
        (task.report, lines)
    }

    /// For a bulk path: one summary of all tasks, `None` when there is nothing
    /// to tell, and the warnings, with the unplaced tasks named in one line
    /// (FR-RMAP-003).
    pub(super) fn into_bulk(self) -> (Option<BulkReport>, Vec<String>) {
        let mut warnings = self.warnings;
        let mut summary = BulkReport {
            placed: Vec::new(),
            unplaced: Vec::new(),
        };
        for task in self.tasks {
            let told = task.unnamed_warnings.iter();
            warnings.extend(told.map(|line| about_task(&task.task_id, line)));
            warnings.extend(task.warnings);
            match task.report {
                Some(report) if report.placed => summary.placed.push(BulkPlaced {
                    task_id: task.task_id,
                    items: report.items,
                    reason: report.reason,
                }),
                Some(_) => summary.unplaced.push(task.task_id),
                None => {}
            }
        }
        if !summary.unplaced.is_empty() {
            let ids: Vec<&str> = summary.unplaced.iter().map(String::as_str).collect();
            warnings.push(format!(
                "Info [{UNPLACED_CODE}]: {} new task(s) are not on the roadmap: {}. Put each on \
                 a plan item with handoff_update_task(task: {{id, {PLAN_ITEMS}: [...]}}), or label \
                 it \"no-roadmap\" if it belongs to no plan.",
                ids.len(),
                listed_ids(&ids),
            ));
        }
        let told = !summary.placed.is_empty() || !summary.unplaced.is_empty();
        (told.then_some(summary), warnings)
    }
}

/// Puts the tasks just created on the roadmap. Name parents and origins before
/// the tasks that follow them: the roadmap is read once, and a later task sees
/// where an earlier one was put. `docs` holds the documents when the call has
/// read them already, and is given back.
pub(super) fn place_created(
    ctx: &HandlerContext,
    tasks: &[Created<'_>],
    docs: &mut Option<DocSet>,
) -> Outcome {
    let mut out = Outcome::default();
    if tasks.is_empty() {
        return out;
    }
    if let Err(e) = place_into(ctx, tasks, docs, &mut out) {
        let created = match tasks {
            [_] => "the task was",
            _ => "the tasks were",
        };
        out.warnings.push(format!(
            "Warning [{FAILED_CODE}]: {created} created, but not put on the roadmap: {e:#}"
        ));
    }
    out
}

/// The response lines of a single new task, each without a line break.
pub(super) fn lines_for_created_task(
    ctx: &HandlerContext,
    task_id: &str,
    docs: &mut Option<DocSet>,
) -> Vec<String> {
    let task = Created {
        id: task_id,
        payload: None,
    };
    let (report, mut lines) = place_created(ctx, &[task], docs).into_single();
    let Some(report) = report else {
        return lines;
    };
    let line = match serde_json::to_string(&report) {
        Ok(json) => format!("roadmap_placement: {json}"),
        Err(e) => format!("Warning [{FAILED_CODE}]: {e}"),
    };
    // Before the notice that the task was left unplaced.
    let at = lines.len() - usize::from(!report.placed);
    lines.insert(at, line);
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

/// The warning that the roadmap was judged without the unreadable documents
/// that may be plans, so that "nothing is missing" can be told apart from
/// "could not check". `None` when there is no such document.
pub(super) fn unreadable_plans_warning(
    handoff_dir: &Path,
    unreadable: &[UnreadableDoc],
) -> Option<String> {
    let skipped: Vec<&str> = unreadable
        .iter()
        .filter(|doc| may_be_plan(handoff_dir, doc))
        .map(|doc| doc.slug.as_str())
        .collect();
    (!skipped.is_empty()).then(|| {
        format!(
            "Warning: the roadmap was judged without the plan document(s) that could not be read: \
             {}. Repair them with handoff_doc_repair_frontmatter.",
            skipped.join(", ")
        )
    })
}

fn auto_place_of(config: Option<&Config>) -> AutoPlace {
    AutoPlace::from_config(config.and_then(|c| c.roadmap.auto_place()))
}

fn loaded<'a>(handoff_dir: &Path, docs: &'a mut Option<DocSet>) -> Result<&'a DocSet> {
    Ok(match docs {
        Some(doc_set) => doc_set,
        empty => empty.insert(DocSet::load(handoff_dir).context("Failed to read documents")?),
    })
}

fn place_into(
    ctx: &HandlerContext,
    tasks: &[Created<'_>],
    docs: &mut Option<DocSet>,
    out: &mut Outcome,
) -> Result<()> {
    let handoff = &ctx.handoff_dir;
    let mut writer = LinkWriter {
        handoff_dir: handoff,
        docs,
        scan: None,
    };
    // The links the payload names come first: the roadmap is judged with them.
    let mut failed: HashSet<&str> = HashSet::new();
    for task in tasks {
        if let Err(e) = writer.link_named(task, &mut out.warnings) {
            failed.insert(task.id);
            out.warnings.push(failed_line(task.id, &e));
        }
    }

    let doc_set = loaded(handoff, writer.docs)?;
    out.warnings
        .extend(unreadable_plans_warning(handoff, doc_set.unreadable()));

    let (config, config_warning) = read_config_lenient(handoff);
    let no_milestones = Default::default();
    let milestones = config.as_ref().map_or(&no_milestones, |c| &c.milestones);
    let tree = std::cell::OnceCell::<Tasks>::new();
    let roadmap = Roadmap::build(doc_set.docs(), milestones, || {
        // Read around task files that are broken: one must not stop every
        // later task from being placed.
        let read = Tasks::read(&handoff.join("tasks"))?;
        Ok::<_, anyhow::Error>(tree.get_or_init(|| read).tree.as_slice())
    })?;
    if roadmap.is_empty() {
        return Ok(());
    }
    // Which milestones are closed, and whether to place at all, is unknown.
    if let Some(warning) = config_warning {
        bail!(warning);
    }
    let read = tree.get();
    let tree = read.map_or(&[][..], |read| read.tree.as_slice());
    let broken: Vec<&str> = read
        .into_iter()
        .flat_map(|read| &read.unreadable)
        .map(|(id, _)| id.as_str())
        .collect();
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
    for task in tasks {
        // A task whose named link failed is not put somewhere else instead.
        if failed.contains(task.id) {
            continue;
        }
        match place_one(&mut writer, &roadmap, &mut placer, task.id) {
            Ok(Some(task)) => out.tasks.push(task),
            Ok(None) => {}
            Err(e) => out.warnings.push(failed_line(task.id, &e)),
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

fn failed_line(task_id: &str, error: &anyhow::Error) -> String {
    format!(
        "Warning [{FAILED_CODE}]: task {task_id} was created, but not put on the roadmap: \
         {error:#}"
    )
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

fn read_new_task(handoff_dir: &Path, task_id: &str) -> Result<(PathBuf, TaskData)> {
    let task_dir = find_task_dir_by_id(&handoff_dir.join("tasks"), task_id)?
        .with_context(|| format!("task {task_id} is gone"))?;
    let (data, _) = read_task(&task_dir)?.with_context(|| format!("task {task_id} is gone"))?;
    Ok((task_dir, data))
}

fn place_one(
    writer: &mut LinkWriter<'_>,
    roadmap: &Roadmap,
    placer: &mut Placer<'_>,
    task_id: &str,
) -> Result<Option<TaskOutcome>> {
    let (task_dir, data) = read_new_task(writer.handoff_dir, task_id)?;
    let own_milestone = milestone_of(&data);
    let Some(placement) = placer.place(&NewTask {
        id: task_id,
        origin: data.extra.get(ORIGIN_TASK_ID).and_then(Value::as_str),
        links: &data.task_links,
        milestone: own_milestone,
    }) else {
        return Ok(None);
    };

    let mut unnamed_warnings = Vec::new();
    if let Some(item) = placement.link {
        let item = &roadmap.items[item].id;
        match writer.link_placed(task_id, &data.task_links, item) {
            Ok(told) => unnamed_warnings = told,
            Err(e) => {
                placer.not_linked(task_id);
                return Err(e);
            }
        }
    }
    let mut warnings = Vec::new();
    let mut milestone = own_milestone.map(str::to_string);
    if let Some(planned) = &placement.milestone {
        give_milestone(&task_dir, planned)?;
        milestone = Some(planned.clone());
        unnamed_warnings.extend(frozen_note(writer.handoff_dir, &placement, planned));
    }
    warnings.extend(placement.notices.iter().map(|n| n.line(roadmap, task_id)));
    Ok(Some(TaskOutcome {
        task_id: task_id.to_string(),
        report: placement.report(roadmap, milestone.as_deref()),
        unnamed_warnings,
        warnings,
    }))
}

fn milestone_of(data: &TaskData) -> Option<&str> {
    data.schedule.as_ref().and_then(|s| s.milestone.as_deref())
}

/// Writes the plan links of the new tasks of one call, all from one set of
/// documents.
struct LinkWriter<'a> {
    handoff_dir: &'a Path,
    docs: &'a mut Option<DocSet>,
    scan: Option<TaskScan>,
}

impl LinkWriter<'_> {
    /// Links the items `task.payload` names in `plan_items`, as
    /// `handoff_update_task` does. Only a bulk path gives a payload, so every
    /// warning names the task.
    fn link_named(&mut self, task: &Created<'_>, warnings: &mut Vec<String>) -> Result<()> {
        let Some(payload) = task.payload.filter(|p| p.get(PLAN_ITEMS).is_some()) else {
            return Ok(());
        };
        let _lock = lock_documents(self.handoff_dir)?;
        let Some(requested) = requested_links(self.handoff_dir, payload, &[], self.docs)? else {
            return Ok(());
        };
        let notes = requested.notes.lines().filter(|line| !line.is_empty());
        warnings.extend(notes.map(|line| about_task(task.id, line)));
        let told = self.link(task.id, &[], &requested.ids())?;
        warnings.extend(told.iter().map(|line| about_task(task.id, line)));
        Ok(())
    }

    /// Links the new task to the item it was placed on.
    fn link_placed(
        &mut self,
        task_id: &str,
        links: &[TaskLink],
        item: &str,
    ) -> Result<Vec<String>> {
        let told = self.link(task_id, links, &[item.to_string()])?;
        // The write reports what it leaves out as warnings only.
        if !has_link(self.handoff_dir, task_id, &[item.to_string()])? {
            bail!("{item} could not be linked: {}", told.join("; "));
        }
        Ok(told)
    }

    /// Links a new task to `ids` as `plan_items` does, so that each item's
    /// `dev_stage` is derived again. Returns the warnings of the write. When
    /// the task file cannot take the links, the documents give them up too.
    fn link(&mut self, task_id: &str, links: &[TaskLink], ids: &[String]) -> Result<Vec<String>> {
        let handoff = self.handoff_dir;
        let _lock = lock_documents(handoff)?;
        let roles: HashMap<String, String> = ids
            .iter()
            .map(|id| (id.clone(), PLAN_LINK_ROLE.to_string()))
            .collect();
        let docs = self.docs.take();
        let written = plan_link_change_from(handoff, docs, links, ids, &[], &roles, &mut self.scan)
            .and_then(|plan| {
                let diff = LinkDiff {
                    plan,
                    roles: &roles,
                    role_changes: &[],
                    also_recompute: &[],
                };
                apply_requirement_diff_and_propagate(handoff, task_id, None, diff, &mut self.scan)
            });
        match written {
            Ok(applied) => {
                *self.docs = applied.doc_set;
                Ok(applied.warnings)
            }
            Err(e) => {
                // It holds the links as they were to be.
                self.scan = None;
                // The documents are written first: with the link in the task
                // file, both sides have it and only what follows failed.
                if has_link(handoff, task_id, ids)? {
                    return Ok(vec![format!("Warning: {e:#}")]);
                }
                Err(withdraw(handoff, task_id, ids, e))
            }
        }
    }
}

fn has_link(handoff_dir: &Path, task_id: &str, ids: &[String]) -> Result<bool> {
    let (_, data) = read_new_task(handoff_dir, task_id)?;
    Ok(data
        .task_links
        .iter()
        .any(|l| l.label.as_ref().is_some_and(|label| ids.contains(label))))
}

/// Takes a new task, whose file does not link to `ids`, out of those items: no
/// later call would repair a link only the documents have. Returns the error to
/// report.
fn withdraw(
    handoff_dir: &Path,
    task_id: &str,
    ids: &[String],
    error: anyhow::Error,
) -> anyhow::Error {
    let cause = error
        .downcast_ref::<TaskWriteFailed>()
        .map_or_else(|| format!("{error:#}"), |failed| failed.cause.clone());
    // This fails again while the task file cannot be written, after it has
    // written the documents, so what counts is what they list afterwards.
    let removal =
        change_requirement_links(handoff_dir, task_id, &[], ids, &HashMap::new(), &mut None);
    let still_listed = removal.is_err()
        && DocSet::load(handoff_dir).map_or(true, |docs| {
            docs.docs()
                .iter()
                .flat_map(|d| d.verification.iter().flat_map(|v| &v.items))
                .flat_map(|i| &i.sub_items)
                .any(|s| {
                    s.stable_id.as_ref().is_some_and(|id| ids.contains(id))
                        && s.task_ids.iter().any(|t| t == task_id)
                })
        });
    let hint = if still_listed {
        " The plan document still lists the task: run handoff_doc_repair_task_ids."
    } else {
        ""
    };
    anyhow!(
        "its link to {} could not be written: {cause}.{hint}",
        ids.join(", ")
    )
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

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::mcp::handlers::{import_context, review_resolve, trace_tasks, update_task};
    use crate::storage::docs::{doc_set_io_counts, read_all_docs};

    /// A project with no document yet.
    fn project() -> (TempDir, HandlerContext) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let handoff_dir = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff_dir.join("tasks")).expect("tasks dir");
        let ctx = HandlerContext {
            agent_id: None,
            project_dir: tmp.path().to_path_buf(),
            handoff_dir,
        };
        (tmp, ctx)
    }

    fn save_doc(ctx: &HandlerContext, slug: &str, doc_type: &str, body: &str) {
        crate::mcp::handlers::docs::handle_doc_save(
            ctx,
            &json!({ "slug": slug, "title": slug, "doc_type": doc_type,
                     "layer": "requirement", "body": body }),
        )
        .expect("save doc");
    }

    fn add_plan(ctx: &HandlerContext) {
        let body = "# Plan\n\n## PL-1 One\n\nBody.\n\n## PL-2 Two\n\nBody.\n";
        save_doc(ctx, "plan", "plan", body);
    }

    fn create(ctx: &HandlerContext, task: Value) {
        update_task::handle(ctx, &json!({ "task": task })).expect("create");
    }

    /// The documents `call` loads.
    fn loads(ctx: &HandlerContext, call: impl FnOnce()) -> usize {
        let before = doc_set_io_counts::of(&ctx.handoff_dir).loads;
        call();
        doc_set_io_counts::of(&ctx.handoff_dir).loads - before
    }

    /// The tasks each plan item lists.
    fn listed(ctx: &HandlerContext, item: &str) -> Vec<String> {
        read_all_docs(&ctx.handoff_dir)
            .expect("docs")
            .iter()
            .flat_map(|d| d.verification.iter().flat_map(|v| &v.items))
            .flat_map(|i| &i.sub_items)
            .find(|s| s.stable_id.as_deref() == Some(item))
            .expect("item")
            .task_ids
            .clone()
    }

    fn links(ctx: &HandlerContext, id: &str) -> Vec<String> {
        let dir = find_task_dir_by_id(&ctx.handoff_dir.join("tasks"), id)
            .expect("lookup")
            .expect("task");
        let (data, _) = read_task(&dir).expect("read").expect("task file");
        data.task_links
            .iter()
            .filter_map(|l| l.label.clone())
            .collect()
    }

    /// A bulk response is about many tasks; a single one is about its task.
    #[test]
    fn a_warning_without_a_task_id_gets_one_in_a_bulk_response() {
        let outcome = || Outcome {
            warnings: Vec::new(),
            tasks: vec![TaskOutcome {
                task_id: "t2".to_string(),
                report: None,
                unnamed_warnings: vec![
                    "Warning: no write".to_string(),
                    "Warning [LINKS_KEPT]: kept".to_string(),
                    "Could not resolve: PL-9".to_string(),
                ],
                warnings: vec!["Warning [X]: task t2 is named already".to_string()],
            }],
        };

        assert_eq!(
            outcome().into_bulk().1,
            [
                "Warning: task t2: no write",
                "Warning [LINKS_KEPT]: task t2: kept",
                "task t2: Could not resolve: PL-9",
                "Warning [X]: task t2 is named already",
            ]
        );
        assert_eq!(
            outcome().into_single().1,
            [
                "Warning: no write",
                "Warning [LINKS_KEPT]: kept",
                "Could not resolve: PL-9",
                "Warning [X]: task t2 is named already",
            ]
        );
    }

    /// SPEC-RMAP-018: the documents are read once per call.
    #[test]
    fn creating_one_task_loads_the_documents_once() {
        let (_tmp, ctx) = project();
        save_doc(&ctx, "spec", "spec", "# S\n\n### REQ-001 R\n\nText.\n");
        add_plan(&ctx);
        create(
            &ctx,
            json!({ "id": "t1", "title": "a", "plan_items": ["PL-1"] }),
        );

        for task in [
            json!({ "title": "named", "plan_items": ["PL-2"] }),
            json!({ "title": "found", "origin_task_id": "t1" }),
            json!({ "title": "nowhere" }),
            json!({ "title": "requirement", "requirement_ids": ["REQ-001"] }),
        ] {
            assert_eq!(loads(&ctx, || create(&ctx, task.clone())), 1, "{task}");
        }
        assert_eq!(listed(&ctx, "PL-1"), ["t1", "t3"]);
    }

    #[test]
    fn an_import_loads_the_documents_once_however_many_tasks_it_links() {
        let (_tmp, ctx) = project();
        save_doc(&ctx, "spec", "spec", "# S\n\n### REQ-001 R\n\nText.\n");
        add_plan(&ctx);
        create(
            &ctx,
            json!({ "id": "t1", "title": "a", "plan_items": ["PL-1"] }),
        );
        let tasks = json!([
            { "title": "a", "plan_items": ["PL-1"] },
            { "title": "b", "plan_items": ["PL-2"] },
            { "title": "c", "origin_task_id": "t1" },
            { "title": "d" },
        ]);

        let count = loads(&ctx, || {
            import_context::handle(
                &ctx,
                &json!({ "source": { "description": "d" }, "tasks": tasks }),
            )
            .expect("import");
        });

        assert_eq!(count, 1);
        assert_eq!(listed(&ctx, "PL-1"), ["t1", "t2", "t4"]);
        assert_eq!(listed(&ctx, "PL-2"), ["t3"]);
    }

    /// One load for the read-only scan of the trace graph, which must not
    /// migrate or write anything, and one for every link the call writes.
    #[test]
    fn generating_tasks_loads_the_documents_once() {
        let (_tmp, ctx) = project();
        save_doc(
            &ctx,
            "spec",
            "spec",
            "# S\n\n### REQ-001 A\n\nText.\n\n### REQ-002 B\n\nText.\n\n### REQ-003 C\n\nText.\n",
        );
        add_plan(&ctx);
        create(
            &ctx,
            json!({ "id": "t1", "title": "a", "plan_items": ["PL-1"] }),
        );

        let count = loads(&ctx, || {
            trace_tasks::handle_trace_tasks(
                &ctx,
                &json!({ "mode": "apply", "estimate_hours": 1.0, "parent_id": "t1" }),
            )
            .expect("trace tasks");
        });

        assert_eq!(count, 1);
    }

    #[test]
    fn escalating_loads_the_documents_once() {
        let (_tmp, ctx) = project();
        add_plan(&ctx);
        create(
            &ctx,
            json!({ "id": "t1", "title": "a", "plan_items": ["PL-1"] }),
        );
        std::fs::write(
            ctx.handoff_dir.join("review_board.md"),
            "## X\n\n### A <!-- rb-id: R-001 -->\n- task_id: t1\n- date: 2026-11-17\n\n\
             Body.\n\n- [ ] 確認済み\n\nメモ:\n",
        )
        .expect("board");

        let count = loads(&ctx, || {
            review_resolve::handle(
                &ctx,
                &json!({ "id": "R-001", "decision": "Go", "escalate": true }),
            )
            .expect("escalate");
        });

        assert_eq!(count, 1);
        assert_eq!(listed(&ctx, "PL-1"), ["t1", "t2"]);
    }

    /// The task file cannot be written after the plan document was: the item
    /// must not keep a task that does not link to it.
    #[cfg(unix)]
    #[test]
    fn a_link_the_task_file_cannot_take_is_withdrawn_from_the_item() {
        use std::os::unix::fs::PermissionsExt;

        let (_tmp, ctx) = project();
        // Both written before there is a plan: neither is on an item.
        create(&ctx, json!({ "id": "t1", "title": "origin" }));
        create(
            &ctx,
            json!({ "id": "t2", "title": "found", "origin_task_id": "t1" }),
        );
        add_plan(&ctx);
        crate::mcp::handlers::update_task::handle(
            &ctx,
            &json!({ "task": { "id": "t1", "plan_items": ["PL-1"] } }),
        )
        .expect("link");
        let dir = find_task_dir_by_id(&ctx.handoff_dir.join("tasks"), "t2")
            .expect("lookup")
            .expect("task");
        let mode = |bits| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(bits));
        mode(0o555).expect("read-only");

        let task = Created {
            id: "t2",
            payload: None,
        };
        let outcome = place_created(&ctx, &[task], &mut None);
        mode(0o755).expect("writable");

        let warnings = outcome.warnings.join("\n");
        assert!(
            warnings.contains("ROADMAP_PLACEMENT_FAILED") && warnings.contains("t2"),
            "{warnings}"
        );
        assert!(links(&ctx, "t2").is_empty());
        assert_eq!(listed(&ctx, "PL-1"), ["t1"], "{warnings}");
    }
}
