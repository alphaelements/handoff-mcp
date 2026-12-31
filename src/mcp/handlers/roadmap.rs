//! `handoff_roadmap`: the tool of the roadmap. Each value of `action` is one
//! entry of [`ACTIONS`].
//!
//! `configure` (SPEC-RMAP-010) changes the settings a plan document holds in
//! its frontmatter. The dispatch layer holds the document lock around it
//! (see `rewrites_documents`).
//!
//! `next` (SPEC-RMAP-008) answers what to do next. It only reads: nothing is
//! written and an expired lease is left as it is. The judgement is
//! [`crate::roadmap::next`]; this module gathers what it is given.
//!
//! `status` (SPEC-RMAP-009) is in [`super::roadmap_status`]; it starts from
//! the same reading of the project and of the caller as `next`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};

use super::lineage::{self, NewSessionLineage};
use super::roadmap_status::sessions_of;
use super::session_roadmap::{self, LazyProject, Project};
use super::task_reader::Tasks;
use super::HandlerContext;
use crate::roadmap::approval::{covered_tasks, unjudged_tasks, valid_plans, SessionRoadmap, Terms};
use crate::roadmap::guidance::{self, PlanSections, Section};
use crate::roadmap::next::{
    has_bugs_track, item_heads, ActiveSession, Inputs, IssueSettings, Next, State, DEFAULT_LIMIT,
    MAX_LIMIT,
};
use crate::roadmap::no_plan;
use crate::roadmap::selector::{NoMatch, Recorded, Resolution, ScopePart};
use crate::roadmap::settings::{
    apply, parse_assignments, resolve, Assignments, Change, ConfigSettings, PlanSettings, Resolved,
    Setting, ELITE_PROFILE,
};
use crate::roadmap::status::last_track;
use crate::roadmap::{Roadmap, PLAN_DOC_TYPE};
use crate::storage::config::{read_config_lenient, Config};
use crate::storage::detect_session_scope;
use crate::storage::docs::{
    find_doc_by_id_fresh, list_doc_slugs, read_all_docs_with_unreadable, read_doc,
    write_doc_roadmap, DocMetadata, UnreadableDoc,
};
use crate::storage::events::{append_event, EventRecord, EVENT_ROADMAP_CONFIGURED};
use crate::storage::review_board::board_path;
use crate::storage::review_board_items::parse_items;
use crate::storage::session_target::{caller_session, updated_at, Caller, CallerSession};
use crate::storage::sessions::{
    find_active_primary_session_id, is_closed_session, read_session_entries, SessionEntry,
};
use crate::storage::tasks::{TaskIndex, UNKNOWN_IDENTITY};

/// Code of the warning about a `confirmed` that had nothing to date.
const NOTHING_TO_CONFIRM_WARNING: &str = "ROADMAP_NOTHING_TO_CONFIRM";

type Action = fn(&HandlerContext, &Value) -> Result<String>;

const ACTIONS: &[(&str, Action)] = &[
    ("configure", configure),
    ("next", next),
    ("status", super::roadmap_status::status),
];

/// The `per_plan` value of the `approval` setting.
const PER_PLAN: &str = "per_plan";

pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let known = || {
        let names: Vec<&str> = ACTIONS.iter().map(|(name, _)| *name).collect();
        names.join(", ")
    };
    let Some(action) = arguments.get("action").and_then(Value::as_str) else {
        bail!("'action' is required: one of {}", known());
    };
    let (_, run) = ACTIONS
        .iter()
        .find(|(name, _)| *name == action)
        .ok_or_else(|| anyhow!("unknown action '{action}': expected one of {}", known()))?;
    run(ctx, arguments)
}

/// The settings of `config.toml`, and what is wrong with them. A file that
/// cannot be read counts as such, not as empty.
fn config_settings(handoff_dir: &Path) -> (ConfigSettings, Vec<String>) {
    match read_config_lenient(handoff_dir) {
        (Some(config), _) => (ConfigSettings::of(&config), config.roadmap_problems()),
        (None, Some(warning)) => (ConfigSettings::unreadable(), vec![warning]),
        (None, None) => (ConfigSettings::default(), Vec::new()),
    }
}

/// The plan document whose slug or id is `name`.
fn plan_document(handoff_dir: &Path, name: &str) -> Result<DocMetadata> {
    // Only a listed slug is turned into a path.
    let id = if list_doc_slugs(handoff_dir)?.iter().any(|s| s == name) {
        read_doc(handoff_dir, name)?.map(|doc| doc.id)
    } else {
        Some(name.to_string())
    };
    let doc = match id {
        Some(id) => find_doc_by_id_fresh(handoff_dir, &id)?,
        None => None,
    };
    let doc = doc.ok_or_else(|| anyhow!("document '{name}' was not found"))?;
    if doc.doc_type != PLAN_DOC_TYPE {
        bail!(
            "'{name}' is a {} document: roadmap settings belong to a plan document \
             (doc_type \"{PLAN_DOC_TYPE}\")",
            doc.doc_type
        );
    }
    Ok(doc)
}

pub(super) fn flag(arguments: &Value, key: &str) -> Result<bool> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(other) => bail!("'{key}' must be a boolean, got {other}"),
    }
}

fn parse_change(arguments: &Value) -> Result<Change> {
    let set = match arguments.get("settings") {
        None | Some(Value::Null) => Assignments::new(),
        Some(Value::Object(given)) => parse_assignments(given).map_err(|e| anyhow!(e))?,
        Some(other) => bail!("'settings' must be an object of {{name: value}}, got {other}"),
    };
    let reset = match arguments.get("reset") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(names)) => names
            .iter()
            .map(|name| {
                let name = name
                    .as_str()
                    .ok_or_else(|| anyhow!("'reset' must be a list of setting names"))?;
                Setting::from_name(name).map_err(|e| anyhow!(e))
            })
            .collect::<Result<Vec<_>>>()?,
        Some(other) => bail!("'reset' must be a list of setting names, got {other}"),
    };
    if let Some(both) = reset.iter().find(|s| set.contains_key(s)) {
        bail!("{} is in both 'settings' and 'reset'", both.name());
    }
    let change = Change {
        set,
        reset,
        confirmed: flag(arguments, "confirmed")?,
        questionnaire: flag(arguments, "questionnaire")?,
    };
    if change.questionnaire && !change.confirmed {
        bail!("'questionnaire' says the user answered, so it needs 'confirmed': true");
    }
    let elite = change
        .set
        .get(&Setting::Profile)
        .is_some_and(|p| p.as_deref() == Some(ELITE_PROFILE));
    if elite && !change.confirmed {
        bail!("profile elite needs 'confirmed': true: set it only when the user asked for elite");
    }
    Ok(change)
}

/// The session the event belongs to: the one named, else the caller's own.
fn event_session(ctx: &HandlerContext, arguments: &Value) -> Result<Option<String>> {
    if let Some(given) = arguments.get("session_id").and_then(Value::as_str) {
        return Ok(Some(given.to_string()));
    }
    let entries = read_session_entries(&ctx.handoff_dir.join("sessions"))?;
    let worktree = ctx.project_dir.to_string_lossy();
    let caller = Caller {
        agent_id: ctx.agent_id.as_deref(),
        worktree: &worktree,
    };
    Ok(match caller_session(&entries, &caller) {
        CallerSession::One(id) => Some(id),
        CallerSession::None | CallerSession::Ambiguous(_) => None,
    })
}

fn configure(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let change = parse_change(arguments)?;
    let name = arguments
        .get("doc_id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("'doc_id' is required: the id or slug of a plan document"))?;
    let doc = plan_document(&ctx.handoff_dir, name)?;

    let now = chrono::Utc::now().to_rfc3339();
    let applied = apply(doc.roadmap.as_ref(), &change, &now).map_err(|e| anyhow!(e))?;
    let mut warnings = Vec::new();
    if !applied.changes.is_empty() {
        write_doc_roadmap(&ctx.handoff_dir, &doc.slug, applied.after.clone(), &now)?;
        let detail = json!({
            "doc_id": doc.id,
            "slug": doc.slug,
            "confirmed": change.confirmed,
            "questionnaire": change.questionnaire,
            "changes": applied
                .changes
                .iter()
                .map(|(key, before, after)| {
                    (key.clone(), json!({ "before": before, "after": after }))
                })
                .collect::<Map<String, Value>>(),
        });
        // The settings are written; losing the audit line must not report the
        // change as failed, so it is only warned about.
        let recorded = event_session(ctx, arguments).and_then(|session_id| {
            append_event(
                &ctx.handoff_dir,
                EventRecord {
                    ts: now.clone(),
                    event: EVENT_ROADMAP_CONFIGURED.to_string(),
                    task_id: None,
                    agent_id: ctx.agent_id.clone(),
                    session_id,
                    detail: Some(detail.to_string()),
                },
            )
        });
        if let Err(e) = recorded {
            warnings.push(format!("the change was saved but not recorded: {e:#}"));
        }
    }

    // Only a named value and the answered questionnaire are dated.
    if change.confirmed && change.set.is_empty() && !change.questionnaire {
        warnings.push(format!(
            "Warning [{NOTHING_TO_CONFIRM_WARNING}]: there was no value to confirm: name the \
             values in `settings`, or pass `questionnaire` when the user answered the questions \
             about the whole plan"
        ));
    }

    let plan = PlanSettings::parse(applied.after.as_ref());
    let (config, config_warnings) = config_settings(&ctx.handoff_dir);
    let resolved = resolve(&doc.slug, &plan, &config, &Assignments::new());
    warnings.extend(config_warnings);
    warnings.extend(resolved.warnings.clone());

    let changed: Vec<&str> = applied.changes.iter().map(|(k, ..)| k.as_str()).collect();
    let stored = |value: Option<&Value>| value.cloned().unwrap_or_else(|| json!({}));
    Ok(serde_json::to_string_pretty(&json!({
        "doc_id": doc.id,
        "slug": doc.slug,
        "title": doc.title,
        "changed": changed,
        "before": stored(doc.roadmap.as_ref()),
        "after": stored(applied.after.as_ref()),
        "settings": resolved.to_json(&doc.id, plan.confirmed_at.as_deref()),
        "warnings": warnings,
    }))?)
}

/// The arguments of `next`.
struct NextArgs<'a> {
    selector: Option<&'a str>,
    session_id: Option<&'a str>,
    limit: usize,
    overrides: Assignments,
}

pub(super) fn optional_text<'a>(arguments: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.trim())),
        Some(Value::String(_)) => bail!("'{key}' is empty: leave it out instead"),
        Some(other) => bail!("'{key}' must be a string, got {other}"),
    }
}

impl<'a> NextArgs<'a> {
    fn parse(arguments: &'a Value) -> Result<Self> {
        let limit = match arguments.get("limit") {
            None | Some(Value::Null) => DEFAULT_LIMIT,
            Some(value) => value
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| (1..=MAX_LIMIT).contains(n))
                .ok_or_else(|| {
                    anyhow!("'limit' must be a whole number from 1 to {MAX_LIMIT}, got {value}")
                })?,
        };
        let overrides = match arguments.get("overrides") {
            None | Some(Value::Null) => Assignments::new(),
            Some(Value::Object(given)) => parse_assignments(given).map_err(|e| anyhow!(e))?,
            Some(other) => bail!("'overrides' must be an object of {{name: value}}, got {other}"),
        };
        Ok(Self {
            selector: optional_text(arguments, "selector")?,
            session_id: optional_text(arguments, "session_id")?,
            limit,
            overrides,
        })
    }
}

/// The session the call comes from (SPEC-RMAP-003): the one named, else the
/// caller's one active session in its worktree.
fn caller_of(
    ctx: &HandlerContext,
    entries: &[SessionEntry],
    given: Option<&str>,
    warnings: &mut Vec<String>,
) -> Result<Option<String>> {
    let ids = || {
        entries
            .iter()
            .filter(|e| e.status == "active")
            .filter_map(|e| e.data.id.as_deref())
    };
    if let Some(given) = given {
        if let Some(id) = ids().find(|id| *id == given) {
            return Ok(Some(id.to_string()));
        }
        // The other session tools take the first part of an id too.
        let matching: Vec<&str> = ids().filter(|id| id.starts_with(given)).collect();
        return match matching.as_slice() {
            [only] => Ok(Some(only.to_string())),
            [] => bail!("session_id '{given}' is not an active session"),
            several => bail!(
                "session_id '{given}' is the start of several active sessions: {}",
                several.join(", ")
            ),
        };
    }
    let worktree = ctx.project_dir.to_string_lossy();
    let caller = Caller {
        agent_id: ctx.agent_id.as_deref(),
        worktree: &worktree,
    };
    Ok(match caller_session(entries, &caller) {
        CallerSession::One(id) => Some(id),
        CallerSession::None => None,
        CallerSession::Ambiguous(ids) => {
            warnings.push(format!(
                "Info [ROADMAP_SESSION_AMBIGUOUS]: {} of your sessions are active in this \
                 worktree ({}), so none of them is taken as yours. Pass session_id to choose one.",
                ids.len(),
                ids.join(", ")
            ));
            None
        }
    })
}

/// The plan scope and approval a session opened now would take over, for a
/// caller that has an identity and no session yet.
fn taken_over<'a>(
    ctx: &HandlerContext,
    sessions_dir: &Path,
    entries: &[SessionEntry],
    project: Project<'a>,
    warnings: &mut Vec<String>,
) -> Result<(SessionRoadmap, Project<'a>)> {
    let scope = detect_session_scope(&ctx.project_dir);
    let parent = if scope == "worktree" {
        find_active_primary_session_id(sessions_dir, ctx.agent_id.as_deref())?
    } else {
        None
    };
    let lineage = lineage::continues_preview(&NewSessionLineage {
        ctx,
        sessions_dir,
        entries,
        explicit: None,
        token: None,
        parent: parent.as_deref(),
        scope,
    })?;
    let mut lazy = LazyProject::of(project);
    let record = session_roadmap::inherited(
        sessions_dir,
        entries,
        &lineage.continues,
        lineage.uncertain,
        &mut lazy,
        warnings,
    );
    let project = lazy.into_project().context("the project was read")?;
    Ok((record, project))
}

/// The record of the session `id`; an unreadable one is warned about and
/// counts as empty.
pub(super) fn record_of(
    entries: &[SessionEntry],
    id: &str,
    warnings: &mut Vec<String>,
) -> SessionRoadmap {
    let stored = entries
        .iter()
        .find(|e| e.data.id.as_deref() == Some(id))
        .and_then(|e| e.data.roadmap.as_ref());
    SessionRoadmap::parse(stored).unwrap_or_else(|e| {
        warnings.push(format!(
            "Warning: the roadmap record of session {id} cannot be read and is ignored: {e}"
        ));
        SessionRoadmap::default()
    })
}

pub(super) fn no_match(roadmap: &Roadmap, selector: &str) -> anyhow::Error {
    let plans: Vec<String> = roadmap
        .active_plans()
        .map(|p| format!("{} ({})", roadmap.plans[p].slug, roadmap.plans[p].title))
        .collect();
    let plans = if plans.is_empty() {
        "no plan has open work".to_string()
    } else {
        format!("the active plans are: {}", plans.join("; "))
    };
    anyhow!(
        "nothing is named '{selector}': no plan, plan item or milestone, and no open item with \
         it in its title or as its priority; {plans}"
    )
}

/// The ids of the items of a part; empty for the whole plan.
fn item_ids<'a>(roadmap: &'a Roadmap, part: &ScopePart) -> Vec<&'a str> {
    part.items
        .iter()
        .flatten()
        .map(|&i| roadmap.items[i].id.as_str())
        .collect()
}

fn part_json(roadmap: &Roadmap, part: &ScopePart) -> Value {
    let plan = &roadmap.plans[part.plan];
    json!({
        "doc_id": plan.doc_id,
        "slug": plan.slug,
        "title": plan.title,
        "items": item_ids(roadmap, part),
    })
}

/// A candidate of an ambiguous name, with what helps to choose.
pub(super) fn candidate_json(roadmap: &Roadmap, tasks: &Tasks, part: &ScopePart) -> Value {
    let items: Vec<usize> = roadmap.part_items(part).into_iter().collect();
    let last = items
        .iter()
        .flat_map(|&i| &roadmap.items[i].tasks)
        .filter_map(|&t| tasks.updated.get(&roadmap.tasks[t].id))
        .max();
    let mut out = part_json(roadmap, part);
    out["remaining"] = json!(roadmap.unfinished_tasks(&items).len());
    out["last_progress_at"] = json!(last.map(DateTime::to_rfc3339));
    out
}

/// Ids of the closed sessions that leases of the tree name.
fn ended_sessions(sessions_dir: &Path, tree: &[TaskIndex]) -> HashSet<String> {
    fn named<'a>(tree: &'a [TaskIndex], out: &mut BTreeSet<&'a str>) {
        for task in tree {
            if let Some(lock) = &task.lock {
                out.insert(&lock.session_id);
            }
            named(&task.children, out);
        }
    }
    let mut ids = BTreeSet::new();
    named(tree, &mut ids);
    ids.into_iter()
        .filter(|id| *id != UNKNOWN_IDENTITY && is_closed_session(sessions_dir, id))
        .map(str::to_string)
        .collect()
}

fn active_sessions(entries: &[SessionEntry]) -> Vec<ActiveSession> {
    entries
        .iter()
        .filter(|e| e.status == "active")
        .map(|e| ActiveSession {
            id: e.data.id.clone().unwrap_or_default(),
            updated_at: updated_at(&e.data)
                .and_then(|date| DateTime::parse_from_rfc3339(&date).ok())
                .map(|date| date.with_timezone(&Utc)),
            related_task_ids: e.data.related_task_ids.clone(),
        })
        .collect()
}

/// The ids of the unresolved review board items of each task.
fn review_items(handoff_dir: &Path, warnings: &mut Vec<String>) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let path = board_path(handoff_dir);
    if !path.exists() {
        return out;
    }
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            for item in parse_items(&text) {
                if let (Some(task), Some(id)) = (item.task_id, item.id) {
                    out.entry(task).or_default().push(id);
                }
            }
        }
        Err(e) => warnings.push(format!(
            "Warning: the review board cannot be read, so blocked tasks name no review item: {e}"
        )),
    }
    out
}

/// What `next` knows about the plans it answers for.
struct Plans {
    /// Per plan index, with the overrides of this call.
    resolved: BTreeMap<usize, Resolved>,
    guidance: BTreeMap<usize, Vec<Section>>,
    terms: Terms,
}

impl Plans {
    /// `approval` of the plan is `per_plan` for this call.
    fn asks_once(&self, plan: usize) -> bool {
        self.resolved
            .get(&plan)
            .is_some_and(|r| r.get(Setting::Approval).value.as_deref() == Some(PER_PLAN))
    }

    fn read(
        project: &Project<'_>,
        parts: impl Iterator<Item = usize>,
        current: &[ScopePart],
        overrides: &Assignments,
        warnings: &mut Vec<String>,
    ) -> Self {
        let mut plans = Self {
            resolved: BTreeMap::new(),
            guidance: BTreeMap::new(),
            terms: Terms::new(),
        };
        for plan in parts.collect::<BTreeSet<_>>() {
            let Some(doc) = project.doc(plan) else {
                continue;
            };
            let resolved = resolve(
                &doc.slug,
                &PlanSettings::parse(doc.roadmap.as_ref()),
                project.settings(),
                overrides,
            );
            if current.iter().any(|p| p.plan == plan) {
                warnings.extend(resolved.warnings.iter().cloned());
            }
            plans.resolved.insert(plan, resolved);
            match project.guidance(doc) {
                Ok(guidance) => {
                    let terms = project.plan_terms(doc, &guidance);
                    plans.terms.insert(doc.id.clone(), terms);
                    plans.guidance.insert(plan, guidance);
                }
                Err(e) => warnings.push(session_roadmap::unreadable_plan(&doc.slug, &e)),
            }
        }
        plans
    }
}

/// What `ready` means when no task can be started: those of the item that is up
/// have to be made.
fn tasks_to_make(roadmap: &Roadmap, judged: &Next) -> Option<String> {
    let has_work = |t: &crate::roadmap::next::Track| !t.resume.is_empty() || !t.batch.is_empty();
    if judged.state != State::Ready || has_work(&judged.main) || judged.bugs.iter().any(has_work) {
        return None;
    }
    let mut up = judged.unlinked_items.iter();
    let up = up.find(|item| item.before_batch)?;
    let item = roadmap.items.iter().find(|item| item.id == up.id)?;
    let (id, title) = (&up.id, &up.title);
    if roadmap.doubted {
        return Some(
            "No task can be started. Repair the document(s) that could not be read first (see \
             warnings), then call next again."
                .to_string(),
        );
    }
    if item.frozen {
        return Some(format!(
            "No task can be started. {id} ({title}) is next, but its milestone is frozen: ask the \
             user before making tasks for it."
        ));
    }
    if roadmap.lacks_requirements(item) {
        return Some(format!(
            "No task can be started yet. {id} ({title}) has no requirements: write them first with \
             `/requirement-loop plan: {} item: {id}`. When the user wants to go on without, make its \
             tasks from its text with plan_items: [\"{id}\"]. When nothing is left to do for it, \
             close it: handoff_doc_verify(action=\"set_dev_stage\", doc_id=\"{}\", \
             sub_item_id=\"{id}\", dev_stage=\"verified\").",
            roadmap.plans[item.plan].slug, up.doc_id
        ));
    }
    let mut how = Vec::new();
    if !up.missing.is_empty() {
        how.push(format!(
            "handoff_trace_tasks(mode=\"propose\", plan_item=\"{id}\") gathers what they need"
        ));
    }
    if up.outside_tasks.iter().any(|t| t.items.is_empty()) {
        how.push("put the outside_tasks that are on no item on it with plan_items".to_string());
    }
    if up.outside_tasks.iter().any(|t| !t.items.is_empty()) {
        how.push(
            "ask the user which item is to do the outside_tasks that are on another one: put them \
             on this item, or move their requirements to `covers` of the other"
                .to_string(),
        );
    }
    if how.is_empty() {
        how.push(format!(
            "read it with handoff_doc_get(doc_id=\"{}\") and create them with plan_items: \
             [\"{id}\"]",
            up.doc_id
        ));
    }
    Some(format!(
        "No task can be started yet. Make the tasks of {id} ({title}) first: {}. Then call next \
         again.",
        how.join("; ")
    ))
}

/// `approval` of a response: whether the approval of each plan of `parts`
/// holds (`valid` names those that do, `valid` of the response says all), and
/// whether it covers what each track offers.
fn approval_json(
    roadmap: &Roadmap,
    parts: &[ScopePart],
    valid: &BTreeSet<usize>,
    judged: &Next,
) -> Value {
    let mut seen = BTreeSet::new();
    let plans: Vec<Value> = parts
        .iter()
        .filter(|part| seen.insert(part.plan))
        .map(|part| {
            json!({
                "doc_id": roadmap.plans[part.plan].doc_id,
                "valid": valid.contains(&part.plan),
            })
        })
        .collect();
    json!({
        "valid": !parts.is_empty() && parts.iter().all(|part| valid.contains(&part.plan)),
        "plans": plans,
        "batch_covered": judged.batch_covered(),
        "unapproved_task_ids": judged.unapproved_head(),
    })
}

/// The `guidance` of the plans of `parts`, in their order.
fn guidance_of(project: &Project<'_>, plans: &Plans, parts: &[ScopePart]) -> Vec<Value> {
    let mut given = BTreeSet::new();
    let sections: Vec<PlanSections<'_>> = parts
        .iter()
        .filter(|part| given.insert(part.plan))
        .filter_map(|part| {
            Some(PlanSections {
                doc: project.doc(part.plan)?,
                sections: plans.guidance.get(&part.plan)?,
            })
        })
        .collect();
    guidance::answer(&sections)
}

pub(super) fn has_plan_item(doc: &DocMetadata) -> bool {
    doc.doc_type == PLAN_DOC_TYPE
        && doc
            .verification
            .iter()
            .flat_map(|v| &v.items)
            .flat_map(|item| &item.sub_items)
            .any(|sub| sub.stable_id.is_some())
}

/// What every read of the roadmap starts from: the documents, the settings and
/// the task tree.
pub(super) struct Loaded {
    pub docs: Vec<DocMetadata>,
    pub unreadable: Vec<UnreadableDoc>,
    pub config: Option<Config>,
    pub config_warning: Option<String>,
    pub tasks: Tasks,
}

impl Loaded {
    /// Reads them once, and warns about what cannot be read.
    pub(super) fn read(handoff: &Path, warnings: &mut Vec<String>) -> Result<Self> {
        let (docs, unreadable_docs) =
            read_all_docs_with_unreadable(handoff).context("Failed to read documents")?;
        warnings.extend(unreadable_docs.iter().map(|doc| {
            format!(
                "Warning: document '{}' cannot be read, so it is left out: {}",
                doc.slug, doc.error
            )
        }));
        let (config, config_warning) = read_config_lenient(handoff);
        warnings.extend(config_warning.clone());
        if let Some(config) = &config {
            warnings.extend(config.roadmap_problems());
        }
        // Without a plan item there is nothing a task could belong to.
        let tasks = if docs.iter().any(has_plan_item) {
            Tasks::read(&handoff.join("tasks"))?
        } else {
            Tasks::default()
        };
        warnings.extend(tasks.unreadable.iter().map(|(id, why)| {
            format!(
                "Warning: task {id} cannot be read, so the plan cannot count as complete: {why}"
            )
        }));
        Ok(Self {
            docs,
            unreadable: unreadable_docs,
            config,
            config_warning,
            tasks,
        })
    }
}

/// The caller and the scope recorded for it (SPEC-RMAP-007).
pub(super) struct CallerScope {
    /// The id of its session, when it has one.
    pub caller: Option<String>,
    pub recorded: Recorded,
    /// The record of its session, else what a session opened now would take
    /// over.
    pub source: SessionRoadmap,
}

/// Who calls, and what it recorded. Warns about recorded plans and items that
/// are gone.
pub(super) fn caller_scope<'a>(
    ctx: &HandlerContext,
    session_id: Option<&str>,
    entries: &[SessionEntry],
    project: Project<'a>,
    warnings: &mut Vec<String>,
) -> Result<(CallerScope, Project<'a>)> {
    let caller = caller_of(ctx, entries, session_id, warnings)?;
    let own = caller.as_deref().map(|id| record_of(entries, id, warnings));
    // A caller without an identity and without a session has no past.
    let (inherited, project) = if own.is_none() && ctx.agent_id.is_some() {
        let sessions_dir = ctx.handoff_dir.join("sessions");
        taken_over(ctx, &sessions_dir, entries, project, warnings)?
    } else {
        (SessionRoadmap::default(), project)
    };
    let recorded = Recorded {
        session: own.as_ref().map(SessionRoadmap::refs).unwrap_or_default(),
        previous_session: inherited.refs(),
    };
    let source = own.unwrap_or(inherited);
    warnings.extend(session_roadmap::gone(&project, &source.scope));
    let scope = CallerScope {
        caller,
        recorded,
        source,
    };
    Ok((scope, project))
}

fn next(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let args = NextArgs::parse(arguments)?;
    let handoff = ctx.handoff_dir.as_path();
    let mut warnings = Vec::new();

    let Loaded {
        docs,
        unreadable,
        config,
        config_warning,
        tasks,
    } = Loaded::read(handoff, &mut warnings)?;
    let mut project = Project::build(
        handoff,
        docs,
        config.as_ref(),
        config_warning,
        Some(&tasks.tree),
    )?;
    warnings.extend(project.doubt_unread_covers(&unreadable));

    let sessions_dir = handoff.join("sessions");
    let entries = read_session_entries(&sessions_dir)?;
    let (who, project) = caller_scope(ctx, args.session_id, &entries, project, &mut warnings)?;
    let CallerScope {
        caller,
        recorded,
        source,
    } = who;
    let roadmap = project.roadmap();

    let resolution = roadmap
        .resolve(args.selector, &recorded)
        .map_err(|NoMatch| no_match(roadmap, args.selector.unwrap_or_default()))?;
    let (parts, resolved_by) = match resolution {
        Resolution::Scope { parts, by } => (parts, by),
        Resolution::Ambiguous(candidates) => {
            let candidates: Vec<Value> = candidates
                .iter()
                .map(|part| candidate_json(roadmap, &tasks, part))
                .collect();
            return Ok(serde_json::to_string_pretty(&json!({
                "ambiguous": true,
                "candidates": candidates,
                "warnings": warnings,
            }))?);
        }
        Resolution::NoPlan => {
            let mut response = Next::empty(State::NoPlan).to_json();
            response.insert("scope".to_string(), json!([]));
            response.insert("settings".to_string(), json!([]));
            response.insert("guidance".to_string(), json!([]));
            response.insert(
                "approval".to_string(),
                approval_json(roadmap, &[], &BTreeSet::new(), &Next::empty(State::NoPlan)),
            );
            response.insert("warnings".to_string(), json!(warnings));
            let taken = list_doc_slugs(handoff)?;
            let step = no_plan::next_step(roadmap, project.docs(), &taken);
            response.insert("next_step".to_string(), json!(step));
            return Ok(serde_json::to_string_pretty(&response)?);
        }
    };

    let saved = roadmap.recorded_scope(&source.refs());
    let plans = Plans::read(
        &project,
        parts.iter().chain(&saved).map(|p| p.plan),
        &parts,
        &args.overrides,
        &mut warnings,
    );
    // The plans of a run over `run` whose approval holds, each on its own. An
    // override that asks every time also sets a recorded approval aside.
    let valid_in = |run: &[ScopePart]| {
        let mut valid = source.approval.as_ref().map_or_else(BTreeSet::new, |a| {
            valid_plans(a, roadmap, &saved, run, &plans.terms)
        });
        valid.retain(|&plan| plans.asks_once(plan));
        valid
    };
    // What the approval covers in such a run; `None` when no plan of it has one.
    let covered_in = |run: &[ScopePart]| {
        let approval = source.approval.as_ref()?;
        (!valid_in(run).is_empty()).then(|| {
            covered_tasks(
                approval,
                roadmap,
                project.tree(),
                &saved,
                run,
                &plans.terms,
                |id| tasks.with_origin.contains(id),
            )
        })
    };
    let valid = valid_in(&parts);
    let covered = covered_in(&parts);
    let unjudged = match &source.approval {
        Some(a) if covered.is_some() => unjudged_tasks(a, roadmap, &saved, &parts, &plans.terms),
        _ => BTreeSet::new(),
    };
    let issue_settings: BTreeMap<usize, IssueSettings> = plans
        .resolved
        .iter()
        .map(|(&plan, resolved)| (plan, IssueSettings::of(resolved)))
        .collect();
    let unreadable: Vec<String> = tasks.unreadable.iter().map(|(id, _)| id.clone()).collect();
    // Only a choice between two tracks needs to know which was taken last.
    let history = if has_bugs_track(&parts, &issue_settings) {
        let mut skipped = Vec::new();
        let history = sessions_of(&sessions_dir, &entries, roadmap, &parts, &mut skipped)?;
        skipped.retain(|warning| !warnings.contains(warning));
        warnings.extend(skipped);
        history
    } else {
        Vec::new()
    };
    let inputs = Inputs {
        roadmap,
        tree: project.tree(),
        scope: &parts,
        settings: &issue_settings,
        covered: covered.as_ref(),
        unjudged: &unjudged,
        sessions: &active_sessions(&entries),
        caller: caller.as_deref(),
        ended_sessions: &ended_sessions(&sessions_dir, project.tree()),
        review_items: &review_items(handoff, &mut warnings),
        unreadable: &unreadable,
        now: Utc::now(),
        limit: args.limit,
        last_track: last_track(roadmap, &parts, &history),
    };
    let mut judged = crate::roadmap::next::next(&inputs);
    for entry in judged.entries_mut() {
        entry.needs_detail = super::task_gate::needs_detail(handoff, project.docs(), &entry.id);
    }

    let settings: Vec<Value> = parts
        .iter()
        .filter_map(|part| {
            let doc = project.doc(part.plan)?;
            let confirmed_at = PlanSettings::parse(doc.roadmap.as_ref()).confirmed_at;
            let resolved = plans.resolved.get(&part.plan)?;
            Some(resolved.to_json(&doc.id, confirmed_at.as_deref()))
        })
        .collect();
    let guidance = guidance_of(&project, &plans, &parts);
    let mut approval_json = approval_json(roadmap, &parts, &valid, &judged);
    if let Some(recorded) = &source.approval {
        approval_json["approved_at"] = json!(recorded.approved_at);
    }

    let mut response = judged.to_json();
    if let Some(step) = tasks_to_make(roadmap, &judged) {
        response.insert("next_step".to_string(), json!(step));
    }
    item_heads(&inputs, covered_in).insert_into(&mut response);
    let scope: Vec<Value> = parts.iter().map(|p| part_json(roadmap, p)).collect();
    response.insert("scope".to_string(), Value::Array(scope));
    response.insert("resolved_by".to_string(), json!(resolved_by.as_str()));
    response.insert("settings".to_string(), Value::Array(settings));
    response.insert("guidance".to_string(), Value::Array(guidance));
    response.insert("approval".to_string(), approval_json);
    response.insert("warnings".to_string(), json!(warnings));
    Ok(serde_json::to_string_pretty(&response)?)
}
