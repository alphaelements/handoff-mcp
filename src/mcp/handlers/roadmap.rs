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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, FixedOffset, Utc};
use serde_json::{json, Map, Value};

use super::lineage::{self, NewSessionLineage};
use super::session_roadmap::{self, LazyProject, Project};
use super::HandlerContext;
use crate::roadmap::approval::{covered_tasks, is_valid, SessionRoadmap, Terms};
use crate::roadmap::guidance::{joined, Section, SectionKind};
use crate::roadmap::next::{
    ActiveSession, Inputs, IssueSettings, Next, State, DEFAULT_LIMIT, MAX_LIMIT, UNREADABLE_STATUS,
};
use crate::roadmap::selector::{NoMatch, Recorded, Resolution, ScopePart};
use crate::roadmap::settings::{
    apply, parse_assignments, resolve, Assignments, Change, ConfigSettings, PlanSettings, Resolved,
    Setting, ELITE_PROFILE,
};
use crate::roadmap::{Roadmap, PLAN_DOC_TYPE};
use crate::storage::config::read_config_lenient;
use crate::storage::detect_session_scope;
use crate::storage::docs::{
    find_doc_by_id_fresh, list_doc_slugs, read_all_docs_with_unreadable, read_doc,
    write_doc_roadmap, DocMetadata,
};
use crate::storage::events::{append_event, EventRecord, EVENT_ROADMAP_CONFIGURED};
use crate::storage::review_board::board_path;
use crate::storage::review_board_items::parse_items;
use crate::storage::session_target::{caller_session, updated_at, Caller, CallerSession};
use crate::storage::sessions::{
    find_active_primary_session_id, is_closed_session, read_session_entries, SessionEntry,
};
use crate::storage::tasks::{read_task, TaskData, TaskIndex, UNKNOWN_IDENTITY};

/// Code of the warning about a `confirmed` that had nothing to date.
const NOTHING_TO_CONFIRM_WARNING: &str = "ROADMAP_NOTHING_TO_CONFIRM";

type Action = fn(&HandlerContext, &Value) -> Result<String>;

const ACTIONS: &[(&str, Action)] = &[("configure", configure), ("next", next)];

/// Key of a task that names the task it was found while working on.
const ORIGIN_TASK_ID: &str = "origin_task_id";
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

fn flag(arguments: &Value, key: &str) -> Result<bool> {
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

fn optional_text<'a>(arguments: &'a Value, key: &str) -> Result<Option<&'a str>> {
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

/// The task tree as `next` reads it: whole, and with a placeholder for a task
/// whose file cannot be read instead of failing the call. Automatic placement
/// falls back to it when a task file is broken.
#[derive(Default)]
pub(super) struct Tasks {
    pub(super) tree: Vec<TaskIndex>,
    /// Ids of unreadable tasks, with why. Until the whole tree is read, the
    /// name of the directory stands in for the id.
    pub(super) unreadable: Vec<(String, String)>,
    /// When each task was last changed or finished.
    updated: HashMap<String, DateTime<FixedOffset>>,
    /// Tasks that were found while working on another.
    with_origin: HashSet<String>,
}

impl Tasks {
    pub(super) fn read(tasks_dir: &Path) -> Result<Self> {
        let mut tasks = Self::default();
        tasks.tree = tasks.read_level(tasks_dir)?;
        tasks.name_unreadable();
        Ok(tasks)
    }

    /// Give each unreadable task its id. Only the directory name is left of
    /// it, `{id}-{slug}`, and both parts may hold hyphens.
    fn name_unreadable(&mut self) {
        if self.unreadable.is_empty() {
            return;
        }
        let mut readable = HashSet::new();
        let mut referred = BTreeSet::new();
        referred_ids(&self.tree, &mut readable, &mut referred);
        let ids: HashMap<String, String> = self
            .unreadable
            .iter()
            .map(|(name, _)| (name.clone(), id_of_dir(name, &readable, &referred)))
            .collect();
        rename_unreadable(&mut self.tree, &ids);
        for (name, _) in &mut self.unreadable {
            if let Some(id) = ids.get(name) {
                name.clone_from(id);
            }
        }
    }

    fn read_level(&mut self, dir: &Path) -> Result<Vec<TaskIndex>> {
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let entries = std::fs::read_dir(dir)
            .with_context(|| format!("Failed to read task dir: {}", dir.display()))?;
        let mut dirs: Vec<PathBuf> = Vec::new();
        for entry in entries {
            let entry = entry?;
            let hidden = entry.file_name().to_string_lossy().starts_with('.');
            if !hidden && entry.file_type()?.is_dir() {
                dirs.push(entry.path());
            }
        }
        dirs.sort();
        let mut level = Vec::new();
        for dir in dirs {
            let task = match read_task(&dir) {
                Ok(Some((data, status))) => Ok((data, status)),
                // A directory without a task file is no task; one with a file
                // of a status nobody knows is a task that cannot be read.
                Ok(None) if !has_task_file(&dir)? => continue,
                Ok(None) => Err("its status is not one of the task statuses".to_string()),
                Err(e) => Err(format!("{e:#}")),
            };
            let children = self.read_level(&dir)?;
            level.push(match task {
                Ok((data, status)) => self.node(data, status, children),
                Err(why) => {
                    let name = dir_name(&dir);
                    self.unreadable.push((name.clone(), why));
                    TaskIndex {
                        id: name,
                        title: String::new(),
                        status: UNREADABLE_STATUS.to_string(),
                        schedule: None,
                        dependencies: Vec::new(),
                        order: None,
                        assignee: None,
                        priority: None,
                        lock: None,
                        task_links: Vec::new(),
                        labels: Vec::new(),
                        children,
                    }
                }
            });
        }
        Ok(level)
    }

    fn node(&mut self, data: TaskData, status: String, children: Vec<TaskIndex>) -> TaskIndex {
        let last = [&data.updated_at, &data.completed_at]
            .into_iter()
            .flatten()
            .filter_map(|date| DateTime::parse_from_rfc3339(date).ok())
            .max();
        if let Some(last) = last {
            self.updated.insert(data.id.clone(), last);
        }
        let origin = data.extra.get(ORIGIN_TASK_ID).and_then(Value::as_str);
        if origin.is_some_and(|id| !id.is_empty()) {
            self.with_origin.insert(data.id.clone());
        }
        TaskIndex {
            id: data.id,
            title: data.title,
            status,
            schedule: data.schedule,
            dependencies: data.dependencies,
            order: data.order,
            assignee: data.assignee,
            priority: data.priority,
            lock: data.lock,
            task_links: data.task_links,
            labels: data.labels,
            children,
        }
    }
}

fn dir_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The ids of the readable tasks, and the ids they refer to: what they depend
/// on and the parents of subtasks.
fn referred_ids<'a>(
    tree: &'a [TaskIndex],
    readable: &mut HashSet<&'a str>,
    referred: &mut BTreeSet<&'a str>,
) {
    for task in tree {
        if task.status != UNREADABLE_STATUS {
            readable.insert(&task.id);
            referred.extend(task.dependencies.iter().map(String::as_str));
            referred.extend(task.id.rsplit_once('.').map(|(parent, _)| parent));
        }
        referred_ids(&task.children, readable, referred);
    }
}

/// The id of the unreadable task in the directory `name`: the one referred id
/// that the name starts with; without any, the head of the name if it is a
/// numbered id; and the whole name when neither settles it.
fn id_of_dir(name: &str, readable: &HashSet<&str>, referred: &BTreeSet<&str>) -> String {
    let mut known = referred.iter().copied().filter(|id| {
        !readable.contains(id)
            && name
                .strip_prefix(id)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    });
    let id = match (known.next(), known.next()) {
        (Some(id), None) => Some(id),
        (None, _) => name
            .split_once('-')
            .map(|(head, _)| head)
            .filter(|head| is_numbered_id(head) && !readable.contains(head)),
        (Some(_), Some(_)) => None,
    };
    id.unwrap_or(name).to_string()
}

/// Whether `id` has the numbered form, `t3` or `t3.1`, which holds no hyphen.
fn is_numbered_id(id: &str) -> bool {
    id.strip_prefix('t').is_some_and(|numbers| {
        numbers
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn rename_unreadable(tree: &mut [TaskIndex], ids: &HashMap<String, String>) {
    for task in tree {
        if task.status == UNREADABLE_STATUS {
            if let Some(id) = ids.get(&task.id) {
                task.id.clone_from(id);
            }
        }
        rename_unreadable(&mut task.children, ids);
    }
}

fn has_task_file(dir: &Path) -> Result<bool> {
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("_task.") && name.ends_with(".json") {
            return Ok(true);
        }
    }
    Ok(false)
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
fn record_of(entries: &[SessionEntry], id: &str, warnings: &mut Vec<String>) -> SessionRoadmap {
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

fn no_match(roadmap: &Roadmap, selector: &str) -> anyhow::Error {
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
fn candidate_json(roadmap: &Roadmap, tasks: &Tasks, part: &ScopePart) -> Value {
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

fn has_plan_item(doc: &DocMetadata) -> bool {
    doc.doc_type == PLAN_DOC_TYPE
        && doc
            .verification
            .iter()
            .flat_map(|v| &v.items)
            .flat_map(|item| &item.sub_items)
            .any(|sub| sub.stable_id.is_some())
}

fn next(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let args = NextArgs::parse(arguments)?;
    let handoff = ctx.handoff_dir.as_path();
    let mut warnings = Vec::new();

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
        format!("Warning: task {id} cannot be read, so the plan cannot count as complete: {why}")
    }));
    let project = Project::build(
        handoff,
        docs,
        config.as_ref(),
        config_warning,
        Some(&tasks.tree),
    )?;

    let sessions_dir = handoff.join("sessions");
    let entries = read_session_entries(&sessions_dir)?;
    let caller = caller_of(ctx, &entries, args.session_id, &mut warnings)?;
    let own = caller
        .as_deref()
        .map(|id| record_of(&entries, id, &mut warnings));
    // A caller without an identity and without a session has no past.
    let (inherited, project) = if own.is_none() && ctx.agent_id.is_some() {
        taken_over(ctx, &sessions_dir, &entries, project, &mut warnings)?
    } else {
        (SessionRoadmap::default(), project)
    };
    let recorded = Recorded {
        session: own.as_ref().map(SessionRoadmap::refs).unwrap_or_default(),
        previous_session: inherited.refs(),
    };
    let source = own.unwrap_or(inherited);
    let roadmap = project.roadmap();
    warnings.extend(session_roadmap::gone(roadmap, &source.scope));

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
                json!({ "valid": false, "unapproved_task_ids": [] }),
            );
            response.insert("warnings".to_string(), json!(warnings));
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
    // An override that asks every time also sets a recorded approval aside.
    let per_plan = parts.iter().all(|part| {
        plans
            .resolved
            .get(&part.plan)
            .is_some_and(|r| r.get(Setting::Approval).value.as_deref() == Some(PER_PLAN))
    });
    let approval = source
        .approval
        .as_ref()
        .filter(|a| per_plan && is_valid(a, roadmap, &saved, &parts, &plans.terms));
    let covered = approval.map(|approval| {
        covered_tasks(
            approval,
            roadmap,
            project.tree(),
            &saved,
            &parts,
            &plans.terms,
            |id| tasks.with_origin.contains(id),
        )
    });
    let issue_settings: BTreeMap<usize, IssueSettings> = plans
        .resolved
        .iter()
        .map(|(&plan, resolved)| (plan, IssueSettings::of(resolved)))
        .collect();
    let unreadable: Vec<String> = tasks.unreadable.iter().map(|(id, _)| id.clone()).collect();
    let judged = crate::roadmap::next::next(&Inputs {
        roadmap,
        tree: project.tree(),
        scope: &parts,
        settings: &issue_settings,
        covered: covered.as_ref(),
        sessions: &active_sessions(&entries),
        caller: caller.as_deref(),
        ended_sessions: &ended_sessions(&sessions_dir, project.tree()),
        review_items: &review_items(handoff, &mut warnings),
        unreadable: &unreadable,
        now: Utc::now(),
        limit: args.limit,
    });
    if judged.bugs_in_main > 0 {
        warnings.push(format!(
            "Info [ROADMAP_BUGS_TRACK_PENDING]: {} unfinished task(s) that found_bugs / \
             found_improvements = parallel or ask put on the bugs track are listed in main for \
             now: after the other work of main, or first when that work depends on them.",
            judged.bugs_in_main
        ));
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
    let guidance: Vec<Value> = parts
        .iter()
        .filter_map(|part| {
            let sections = plans.guidance.get(&part.plan)?;
            Some(json!({
                "doc_id": roadmap.plans[part.plan].doc_id,
                "rules": joined(sections, SectionKind::Rules),
                "stop": joined(sections, SectionKind::Stop),
            }))
        })
        .collect();
    let mut approval_json = json!({
        "valid": approval.is_some(),
        "unapproved_task_ids": judged.unapproved_head(),
    });
    if let Some(recorded) = &source.approval {
        approval_json["approved_at"] = json!(recorded.approved_at);
    }

    let mut response = judged.to_json();
    let scope: Vec<Value> = parts.iter().map(|p| part_json(roadmap, p)).collect();
    response.insert("scope".to_string(), Value::Array(scope));
    response.insert("resolved_by".to_string(), json!(resolved_by.as_str()));
    response.insert("settings".to_string(), Value::Array(settings));
    response.insert("guidance".to_string(), Value::Array(guidance));
    response.insert("approval".to_string(), approval_json);
    response.insert("warnings".to_string(), json!(warnings));
    Ok(serde_json::to_string_pretty(&response)?)
}
