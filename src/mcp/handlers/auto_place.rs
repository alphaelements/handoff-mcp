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
    apply_requirement_diffs, change_requirement_links, plan_link_change_from, LinkDiff, LinkPlan,
    TaskScan, TaskWriteFailed,
};
use super::milestones::frozen_assignment_warning;
use super::requested_links::requested_links;
use super::task_reader::{Tasks, ORIGIN_TASK_ID};
use super::HandlerContext;
use crate::roadmap::approval::SessionRoadmap;
use crate::roadmap::placement::{AutoPlace, NewTask, Notice, Placement, Placer, Report};
use crate::roadmap::{Roadmap, PLAN_DOC_TYPE};
use crate::storage::config::{read_config_lenient, Config, TaskGate};
use crate::storage::docs::{
    doc_body_path, lock_documents, DocMetadata, DocSet, DocsLock, UnreadableDoc,
};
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
    let (config, _) = read_config_lenient(&ctx.handoff_dir);
    if !report.placed && config.is_some_and(|c| c.roadmap.task_gate() == TaskGate::Off) {
        lines.pop();
        return lines;
    }
    // Before the notice that the task was left unplaced.
    let at = lines.len() - usize::from(!report.placed);
    lines.insert(at, line);
    lines
}

/// Whether the unreadable document may be a plan. Its frontmatter cannot be
/// parsed, so only the `doc_type` line is looked for; a file that cannot be
/// read at all may be anything.
pub(super) fn may_be_plan(handoff_dir: &Path, slug: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(doc_body_path(handoff_dir, slug)) else {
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
        .filter(|doc| may_be_plan(handoff_dir, &doc.slug))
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

/// Judges what plans refer to and no readable document holds as unfinished
/// ([`Roadmap::doubt_unread`]), and says so.
pub(super) fn doubt_unread_covers(
    roadmap: &mut Roadmap,
    docs: &[DocMetadata],
    unreadable: &[UnreadableDoc],
) -> Option<String> {
    if unreadable.is_empty() || !roadmap.doubt_unread(docs) {
        return None;
    }
    let slugs: Vec<&str> = unreadable.iter().map(|doc| doc.slug.as_str()).collect();
    Some(format!(
        "Warning: plans refer to requirements or a report that were not found, and document(s) \
         could not be read: {}. What is not found counts as missing. Repair the document(s) with \
         handoff_doc_repair_frontmatter first.",
        slugs.join(", ")
    ))
}

pub(super) fn auto_place_of(config: Option<&Config>) -> AutoPlace {
    AutoPlace::from_config(config.and_then(|c| c.roadmap.auto_place()))
}

pub(super) fn loaded<'a>(handoff_dir: &Path, docs: &'a mut Option<DocSet>) -> Result<&'a DocSet> {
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
    let mut writer = LinkWriter::new(handoff, docs);
    // The links the payload names come first: the roadmap is judged with them.
    let named: Vec<_> = tasks
        .iter()
        .map(|task| {
            let mut notes = Vec::new();
            let queued = writer.queue_named(task, &mut notes);
            (task.id, notes, queued)
        })
        .collect();
    let mut written = writer.write();
    let mut failed: HashSet<&str> = HashSet::new();
    // Told task by task, in the order given.
    for (task_id, notes, queued) in named {
        out.warnings.extend(notes);
        match queued.and_then(|()| written.tasks.remove(task_id).transpose()) {
            Ok(lines) => out
                .warnings
                .extend(lines.iter().flatten().map(|line| about_task(task_id, line))),
            Err(e) => {
                failed.insert(task_id);
                out.warnings.push(failed_line(task_id, &e));
            }
        }
    }
    out.warnings.extend(written.warnings);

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
    if let Some(problem) = config.as_ref().and_then(|c| c.roadmap.task_gate_problem()) {
        out.warnings
            .push(format!("Warning: {problem}; \"block\" was used."));
    }

    let mode = auto_place_of(config.as_ref());
    let session = session_scope(ctx, &roadmap, &mut out.warnings)?;
    let mut placer = Placer::new(&roadmap, tree, mode, session.items);
    // Each is judged on where the ones before it go; their links are then
    // written together.
    let mut judged = Vec::new();
    for task in tasks {
        // A task whose named link failed is not put somewhere else instead.
        if failed.contains(task.id) {
            continue;
        }
        let outcome = judge_one(&mut writer, &roadmap, &mut placer, task.id);
        judged.extend(outcome.map_err(|e| (task.id, e)).transpose());
    }
    let mut written = writer.write();
    for task in judged {
        let finished = task.and_then(|task| {
            let told = written.tasks.remove(task.task_id).transpose();
            let told = told.map_err(|e| (task.task_id, e))?.unwrap_or_default();
            finish_one(handoff, &roadmap, task, told)
        });
        match finished {
            Ok(task) => out.tasks.push(task),
            Err((task_id, e)) => out.warnings.push(failed_line(task_id, &e)),
        }
    }
    out.warnings.extend(written.warnings);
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
pub(super) struct SessionScope {
    /// The items of its plan scope, as indexes into the roadmap.
    pub(super) items: BTreeSet<usize>,
    /// The ids of the sessions when there are several and none can be used.
    ambiguous: Vec<String>,
}

/// The scope of the caller's own session in its worktree (SPEC-RMAP-003).
/// Empty without an agent id: a session of another agent is never used.
pub(super) fn session_scope(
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

/// A new task and where it is to go.
struct Judged<'a> {
    task_id: &'a str,
    task_dir: PathBuf,
    own_milestone: Option<String>,
    placement: Placement,
}

/// Decides where one new task goes and queues the link that puts it there.
fn judge_one<'a>(
    writer: &mut LinkWriter<'_>,
    roadmap: &Roadmap,
    placer: &mut Placer<'_>,
    task_id: &'a str,
) -> Result<Option<Judged<'a>>> {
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
    if let Some(item) = placement.link {
        if let Err(e) = writer.queue_placed(task_id, &data.task_links, &roadmap.items[item].id) {
            placer.not_linked(task_id);
            return Err(e);
        }
    }
    Ok(Some(Judged {
        task_id,
        task_dir,
        own_milestone: own_milestone.map(str::to_string),
        placement,
    }))
}

/// What follows the link of a judged task: its milestone and what to tell.
/// `told` are the warnings of writing the link.
fn finish_one<'a>(
    handoff_dir: &Path,
    roadmap: &Roadmap,
    judged: Judged<'a>,
    mut told: Vec<String>,
) -> Result<TaskOutcome, (&'a str, anyhow::Error)> {
    let Judged {
        task_id,
        task_dir,
        own_milestone,
        placement,
    } = judged;
    let mut milestone = own_milestone;
    if let Some(planned) = &placement.milestone {
        give_milestone(&task_dir, planned).map_err(|e| (task_id, e))?;
        milestone = Some(planned.clone());
        told.extend(frozen_note(handoff_dir, &placement, planned));
    }
    let notices = placement.notices.iter();
    let warnings = notices.map(|n| n.line(roadmap, task_id)).collect();
    Ok(TaskOutcome {
        task_id: task_id.to_string(),
        report: placement.report(roadmap, milestone.as_deref()),
        unnamed_warnings: told,
        warnings,
    })
}

fn milestone_of(data: &TaskData) -> Option<&str> {
    data.schedule.as_ref().and_then(|s| s.milestone.as_deref())
}

/// A link change that waits to be written.
struct Queued {
    task_id: String,
    ids: Vec<String>,
    plan: LinkPlan,
    roles: HashMap<String, String>,
}

/// What writing the queued links came to.
#[derive(Default)]
struct Written {
    /// Per task with a queued link: what to say about it, or why it has none.
    /// Looked up in the order of the tasks, never walked: the answer of a call
    /// must not depend on the order of the map.
    tasks: HashMap<String, Result<Vec<String>>>,
    /// What concerns no single task.
    warnings: Vec<String>,
}

/// Writes the plan links of the new tasks of one call, all from one set of
/// documents and in one write of them.
struct LinkWriter<'a> {
    handoff_dir: &'a Path,
    docs: &'a mut Option<DocSet>,
    scan: Option<TaskScan>,
    queued: Vec<Queued>,
    /// Held from the first link decided until the links are written.
    lock: Option<DocsLock>,
}

impl<'a> LinkWriter<'a> {
    fn new(handoff_dir: &'a Path, docs: &'a mut Option<DocSet>) -> Self {
        Self {
            handoff_dir,
            docs,
            scan: None,
            queued: Vec::new(),
            lock: None,
        }
    }

    fn lock(&mut self) -> Result<()> {
        if self.lock.is_none() {
            self.lock = Some(lock_documents(self.handoff_dir)?);
        }
        Ok(())
    }

    /// Queues the items `task.payload` names in `plan_items`, as
    /// `handoff_update_task` links them. Only a bulk path gives a payload, so
    /// every warning names the task.
    fn queue_named(&mut self, task: &Created<'_>, warnings: &mut Vec<String>) -> Result<()> {
        let Some(payload) = task.payload.filter(|p| p.get(PLAN_ITEMS).is_some()) else {
            return Ok(());
        };
        self.lock()?;
        let Some(requested) = requested_links(self.handoff_dir, payload, &[], self.docs)? else {
            return Ok(());
        };
        let notes = requested.notes.lines().filter(|line| !line.is_empty());
        warnings.extend(notes.map(|line| about_task(task.id, line)));
        let queued = self.decide(task.id, &[], requested.ids())?;
        self.queued.push(queued);
        Ok(())
    }

    /// Queues the link of the new task to the item it was placed on; an error
    /// when the item cannot be linked.
    fn queue_placed(&mut self, task_id: &str, links: &[TaskLink], item: &str) -> Result<()> {
        self.lock()?;
        let queued = self.decide(task_id, links, vec![item.to_string()])?;
        if queued.plan.added.is_empty() {
            let why: Vec<String> = queued.plan.warnings_for(task_id).collect();
            bail!("{item} could not be linked: {}", why.join("; "));
        }
        self.queued.push(queued);
        Ok(())
    }

    fn decide(&mut self, task_id: &str, links: &[TaskLink], ids: Vec<String>) -> Result<Queued> {
        let roles: HashMap<String, String> = ids
            .iter()
            .map(|id| (id.clone(), PLAN_LINK_ROLE.to_string()))
            .collect();
        let mut plan = plan_link_change_from(
            self.handoff_dir,
            self.docs.take(),
            links,
            &ids,
            &[],
            &roles,
            &mut self.scan,
        )?;
        *self.docs = plan.doc_set.take();
        Ok(Queued {
            task_id: task_id.to_string(),
            ids,
            plan,
            roles,
        })
    }

    /// Writes what is queued, so that each item's `dev_stage` is derived again.
    /// When a task file cannot take its links, the documents give them up too.
    fn write(&mut self) -> Written {
        let queued = std::mem::take(&mut self.queued);
        let lock = self.lock.take();
        let mut out = Written::default();
        if queued.is_empty() {
            return out;
        }
        let mut named = Vec::with_capacity(queued.len());
        let mut plans = Vec::with_capacity(queued.len());
        let mut roles = Vec::with_capacity(queued.len());
        for q in queued {
            named.push((q.task_id, q.ids));
            plans.push(q.plan);
            roles.push(q.roles);
        }
        let diffs: Vec<(&str, LinkDiff<'_>)> = named
            .iter()
            .zip(plans)
            .zip(&roles)
            .map(|(((task_id, _), plan), roles)| {
                let diff = LinkDiff {
                    plan,
                    roles,
                    role_changes: &[],
                    also_recompute: &[],
                };
                (task_id.as_str(), diff)
            })
            .collect();
        let written =
            apply_requirement_diffs(self.handoff_dir, self.docs.take(), &diffs, &mut self.scan);
        drop(diffs);
        let outcomes: Vec<Result<Vec<String>>> = match written {
            Ok(written) => {
                *self.docs = Some(written.doc_set);
                out.warnings = written.warnings;
                let tasks = written.tasks.into_iter();
                tasks.map(|t| t.map_err(anyhow::Error::from)).collect()
            }
            Err(e) => {
                let cause = format!("{e:#}");
                named.iter().map(|_| Err(anyhow!(cause.clone()))).collect()
            }
        };
        for ((task_id, ids), outcome) in named.into_iter().zip(outcomes) {
            let told = outcome.or_else(|e| self.settle_failed(&task_id, &ids, e));
            out.tasks.insert(task_id, told);
        }
        drop(lock);
        out
    }

    /// What a task whose link write failed is left with.
    fn settle_failed(
        &mut self,
        task_id: &str,
        ids: &[String],
        error: anyhow::Error,
    ) -> Result<Vec<String>> {
        // They hold the links as they were to be.
        self.scan = None;
        *self.docs = None;
        settle_failed_link(self.handoff_dir, task_id, ids, error)
    }
}

/// What a new task whose link write failed is left with: `Ok` with what to say
/// when its file has the link after all, else the documents give it up too and
/// the error says why the task has no link.
pub(super) fn settle_failed_link(
    handoff_dir: &Path,
    task_id: &str,
    ids: &[String],
    error: anyhow::Error,
) -> Result<Vec<String>> {
    // The documents are written first: with the link in the task file, both
    // sides have it and only what follows failed.
    if has_link(handoff_dir, task_id, ids)? {
        return Ok(vec![format!("Warning: {error:#}")]);
    }
    Err(withdraw(handoff_dir, task_id, ids, error))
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

    /// The reads of the whole corpus `call` makes.
    fn corpus_reads(ctx: &HandlerContext, call: impl FnOnce()) -> usize {
        let before = doc_set_io_counts::of(&ctx.handoff_dir).corpus_reads;
        call();
        doc_set_io_counts::of(&ctx.handoff_dir).corpus_reads - before
    }

    /// A requirement, a plan whose third item is closed, a task on the first
    /// item with a child, and a task on the second.
    fn linked_project() -> (TempDir, HandlerContext) {
        let (tmp, ctx) = project();
        std::fs::write(
            ctx.handoff_dir.join("config.toml"),
            "[project]\nname = \"p\"\n[milestones.old]\nstatus = \"released\"\n",
        )
        .expect("config");
        save_doc(&ctx, "spec", "spec", "# S\n\n### REQ-001 R\n\nText.\n");
        let plan = "# Plan\n\n## PL-1 One\n\nBody.\n\n## PL-2 Two\n\nBody.\n\n\
                    ## PL-3 Shipped\n\n- milestone: old\n\nBody.\n";
        save_doc(&ctx, "plan", "plan", plan);
        create(
            &ctx,
            json!({ "id": "t1", "title": "a", "plan_items": ["PL-1"] }),
        );
        create(&ctx, json!({ "id": "t1.1", "title": "child" }));
        create(
            &ctx,
            json!({ "id": "t2", "title": "b", "plan_items": ["PL-2"] }),
        );
        (tmp, ctx)
    }

    #[test]
    fn changing_the_links_of_a_task_reads_the_documents_once() {
        let (_tmp, ctx) = linked_project();
        for (change, detached) in [
            (json!({ "id": "t1", "plan_items": ["PL-2"] }), false),
            (json!({ "id": "t1", "requirement_ids": ["REQ-001"] }), false),
            (json!({ "id": "t2", "plan_items": ["PL-9"] }), false),
            (json!({ "id": "t1", "requirement_ids": ["PL-3"] }), true),
            (json!({ "id": "t2", "plan_items": ["PL-3"] }), true),
        ] {
            let mut answer = String::new();
            let reads = corpus_reads(&ctx, || {
                answer = update_task::handle(&ctx, &json!({ "task": change })).expect("update");
            });
            assert_eq!(reads, 1, "{change}: {answer}");
            assert_eq!(
                answer.contains("ROADMAP_DETACHED"),
                detached,
                "{change}: {answer}"
            );
        }
        assert_eq!(listed(&ctx, "PL-3"), ["t1", "t2"]);
    }

    #[test]
    fn an_import_that_takes_the_plan_scope_over_reads_the_documents_once() {
        let (_tmp, mut ctx) = linked_project();
        ctx.agent_id = Some("agent".to_string());
        std::fs::create_dir_all(ctx.handoff_dir.join("sessions")).expect("sessions dir");
        crate::mcp::handlers::save_context::handle(
            &ctx,
            &json!({ "summary": "s", "session_status": "active",
                     "plan_scope": [{ "doc_id": "plan" }] }),
        )
        .expect("save session");

        let mut answer = String::new();
        let reads = corpus_reads(&ctx, || {
            answer = import_context::handle(
                &ctx,
                &json!({ "source": { "description": "d" },
                         "tasks": [{ "title": "c" }, { "title": "d", "plan_items": ["PL-2"] }],
                         "session": { "summary": "imported" } }),
            )
            .expect("import");
        });

        assert_eq!(reads, 1, "{answer}");
        assert!(answer.contains("Session saved: yes"), "{answer}");
    }

    /// Each write takes tasks off the plan, which the one read must tell.
    #[test]
    fn writing_a_document_reads_the_documents_once() {
        use crate::mcp::handlers::docs;
        type Write = fn(&HandlerContext, &str) -> Result<String>;
        let writes: [(&str, Write); 3] = [
            ("save", |ctx, doc_id| {
                let body = "# Plan\n\n## PL-1 One\n\nBody.\n";
                docs::handle_doc_save(ctx, &json!({ "doc_id": doc_id, "body": body }))
            }),
            ("update_section", |ctx, doc_id| {
                docs::handle_doc_update_section(
                    ctx,
                    &json!({ "doc_id": doc_id, "seq": 2, "new_content": "## Gone\n\nBody.\n\n" }),
                )
            }),
            ("delete", |ctx, doc_id| {
                docs::handle_doc_delete(ctx, &json!({ "doc_id": doc_id }))
            }),
        ];
        for (name, write) in writes {
            let (_tmp, ctx) = linked_project();
            let doc_id = read_all_docs(&ctx.handoff_dir)
                .expect("docs")
                .into_iter()
                .find(|d| d.slug == "plan")
                .expect("plan")
                .id;
            let mut answer = String::new();
            let reads = corpus_reads(&ctx, || {
                answer = write(&ctx, &doc_id).expect(name);
            });
            assert!(answer.contains("roadmap_detached"), "{name}: {answer}");
            assert_eq!(reads, 1, "{name}: {answer}");
        }
    }

    fn flushes(ctx: &HandlerContext, call: impl FnOnce()) -> usize {
        let before = doc_set_io_counts::of(&ctx.handoff_dir).writing_flushes;
        call();
        doc_set_io_counts::of(&ctx.handoff_dir).writing_flushes - before
    }

    fn import(ctx: &HandlerContext, extra: Value) -> Result<String> {
        let mut arguments = json!({ "source": { "description": "d" } });
        for (key, value) in extra.as_object().expect("object") {
            arguments[key] = value.clone();
        }
        import_context::handle(ctx, &arguments)
    }

    fn task_count(ctx: &HandlerContext) -> usize {
        std::fs::read_dir(ctx.handoff_dir.join("tasks"))
            .expect("tasks")
            .filter(|e| e.as_ref().is_ok_and(|e| e.path().is_dir()))
            .count()
    }

    /// One write for the links the payload names, one for those the placement
    /// finds, however many tasks there are.
    #[test]
    fn an_import_writes_its_links_together() {
        let (_tmp, ctx) = project();
        add_plan(&ctx);
        create(
            &ctx,
            json!({ "id": "t1", "title": "a", "plan_items": ["PL-1"] }),
        );
        let tasks = json!([
            { "title": "a", "plan_items": ["PL-1"] },
            { "title": "b", "plan_items": ["PL-2"] },
            { "title": "c", "plan_items": ["PL-2"] },
            { "title": "d", "origin_task_id": "t1" },
            { "title": "e", "origin_task_id": "t1" },
        ]);

        let mut answer = String::new();
        let count = flushes(&ctx, || {
            answer = import(&ctx, json!({ "tasks": tasks })).expect("import");
        });

        assert_eq!(count, 2, "{answer}");
        assert_eq!(listed(&ctx, "PL-1"), ["t1", "t2", "t5", "t6"]);
        assert_eq!(listed(&ctx, "PL-2"), ["t3", "t4"]);
        for (id, item) in [("t2", "PL-1"), ("t4", "PL-2"), ("t6", "PL-1")] {
            assert_eq!(links(&ctx, id), [item]);
        }
        for id in ["t2", "t3", "t4", "t5", "t6"] {
            assert!(
                answer.contains(&format!("\"task_id\":\"{id}\"")),
                "{answer}"
            );
        }
    }

    /// The links of a bulk call are written together, and its answer still
    /// says what concerns each task, task by task in the order given.
    #[test]
    fn an_import_reports_its_link_warnings_task_by_task() {
        let (_tmp, ctx) = project();
        add_plan(&ctx);
        save_doc(&ctx, "reqs", "spec", "# Reqs\n\n### REQ-001 A\n\nBody.\n");
        // Enough tasks that an unordered walk cannot come out right by chance.
        let numbers = 1..=8;
        let tasks: Vec<Value> = numbers
            .clone()
            .map(|n| json!({ "title": format!("n{n}"), "plan_items": ["PL-999", "REQ-001", "PL-1"] }))
            .collect();

        let response = import(&ctx, json!({ "tasks": tasks })).expect("import");

        let told: Vec<(&str, &str)> = response
            .lines()
            .filter_map(|line| {
                let kind = ["NOT_A_PLAN_ITEM", "Could not resolve"]
                    .into_iter()
                    .find(|kind| line.contains(kind))?;
                let task = line.split("task ").nth(1)?.split(':').next()?;
                Some((task, kind))
            })
            .collect();
        let ids: Vec<String> = numbers.map(|n| format!("t{n}")).collect();
        let expected: Vec<(&str, &str)> = ids
            .iter()
            .flat_map(|id| {
                [
                    (id.as_str(), "NOT_A_PLAN_ITEM"),
                    (id.as_str(), "Could not resolve"),
                ]
            })
            .collect();
        assert_eq!(told, expected, "{response}");
    }

    /// The other links of the batch are written; the one that cannot be is
    /// taken back from the documents.
    #[cfg(unix)]
    #[test]
    fn one_task_file_that_cannot_be_written_does_not_cost_the_others_their_links() {
        use std::os::unix::fs::PermissionsExt;

        let (_tmp, ctx) = project();
        create(&ctx, json!({ "id": "t1", "title": "origin" }));
        for id in ["t2", "t3"] {
            create(
                &ctx,
                json!({ "id": id, "title": "found", "origin_task_id": "t1" }),
            );
        }
        add_plan(&ctx);
        update_task::handle(
            &ctx,
            &json!({ "task": { "id": "t1", "plan_items": ["PL-1"] } }),
        )
        .expect("link");
        let dir = find_task_dir_by_id(&ctx.handoff_dir.join("tasks"), "t2")
            .expect("lookup")
            .expect("task");
        let mode = |bits| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(bits));
        mode(0o555).expect("read-only");

        let tasks = ["t2", "t3"].map(|id| Created { id, payload: None });
        let outcome = place_created(&ctx, &tasks, &mut None);
        mode(0o755).expect("writable");

        let (report, warnings) = outcome.into_bulk();
        let warnings = warnings.join("\n");
        assert!(
            warnings.contains("ROADMAP_PLACEMENT_FAILED]: task t2 was created"),
            "{warnings}"
        );
        assert!(links(&ctx, "t2").is_empty());
        assert_eq!(links(&ctx, "t3"), ["PL-1"]);
        assert_eq!(listed(&ctx, "PL-1"), ["t1", "t3"], "{warnings}");
        let placed = serde_json::to_string(&report).expect("json");
        assert!(placed.contains("t3") && !placed.contains("t2"), "{placed}");
    }

    #[test]
    fn an_import_without_a_session_summary_writes_no_task() {
        let (_tmp, ctx) = project();

        let refused = import(&ctx, json!({ "tasks": [{ "title": "a" }], "session": {} }));

        let error = refused.expect_err("refused").to_string();
        assert!(error.contains("session.summary"), "{error}");
        assert_eq!(task_count(&ctx), 0);
    }

    /// The placement and the session both find that the plan cannot be read.
    #[test]
    fn an_import_tells_an_unreadable_plan_once() {
        let (_tmp, mut ctx) = project();
        ctx.agent_id = Some("agent".to_string());
        std::fs::create_dir_all(ctx.handoff_dir.join("sessions")).expect("sessions dir");
        add_plan(&ctx);
        crate::mcp::handlers::save_context::handle(
            &ctx,
            &json!({ "summary": "s", "session_status": "active",
                     "plan_scope": [{ "doc_id": "plan" }] }),
        )
        .expect("save session");
        let path = crate::storage::docs::doc_body_path(&ctx.handoff_dir, "plan");
        let text = std::fs::read_to_string(&path).expect("read");
        std::fs::write(&path, text.replacen("title:", "title: [", 1)).expect("write");

        let answer = import(
            &ctx,
            json!({ "tasks": [{ "title": "a" }], "session": { "summary": "imported" } }),
        )
        .expect("import");

        let told = answer.matches("could not be read: plan").count();
        assert_eq!(told, 1, "{answer}");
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
                &json!({ "mode": "apply", "allow_bulk": true, "estimate_hours": 1.0, "parent_id": "t1",
                         "plan_item": "PL-1", "items": ["REQ-001", "REQ-002", "REQ-003"] }),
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
