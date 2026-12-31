//! The I/O side of the roadmap record of a session (SPEC-RMAP-012), and of
//! the session a task change is made from (SPEC-RMAP-003). Reads the plan
//! documents, the settings, the task tree and the sessions, and hands them to
//! [`crate::roadmap`], which judges.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::auto_place::{doubt_unread_covers, may_be_plan, unreadable_plans_warning};
use super::task_reader::CREATED_BY_SESSION;
use super::HandlerContext;
use crate::roadmap::approval::{
    deciding_plan, inherit, is_valid, record, union, valid_plans, Approval, PlanTerms, ScopeEntry,
    SessionRoadmap, Terms, TRACKS,
};
use crate::roadmap::guidance::{item_ids, joined, sections, Section, SectionKind};
use crate::roadmap::selector::ScopePart;
use crate::roadmap::settings::{resolve, Assignments, ConfigSettings, PlanSettings};
use crate::roadmap::{PlanState, Roadmap, PLAN_DOC_TYPE};
use crate::storage::config::{read_config_lenient, Config};
use crate::storage::docs::{
    list_doc_slugs, read_all_docs_with_unreadable, read_doc_body, DocMetadata, DocSet,
    UnreadableDoc,
};
use crate::storage::events::{append_event, EventRecord, EVENT_ROADMAP_APPROVED};
use crate::storage::git::current_branch;
use crate::storage::session_target::{caller_session, Caller, CallerSession};
use crate::storage::sessions::{
    read_session_entries, read_session_roadmaps, SessionData, SessionEntry,
};
use crate::storage::tasks::{build_task_index, TaskIndex};

/// The call that continues the recorded work.
const RESUME_HINT: &str = "handoff_roadmap(action: \"next\")";
/// What the roadmap adds to a `load_context` response, `roadmap_resume` and
/// `roadmap_health` together, stays below this (NFR-RMAP-001).
pub(super) const ROADMAP_MAX_BYTES: usize = 1024;
/// How much of the scope `roadmap_resume` lists, tried in this order until it
/// fits: (plans, items per plan, characters of a title, with slug).
const RESUME_DETAIL: [(usize, usize, usize, bool); 6] = [
    (usize::MAX, usize::MAX, usize::MAX, true),
    (10, 10, 60, true),
    (5, 5, 30, true),
    (3, 3, 15, true),
    (2, 2, 0, true),
    (1, 1, 0, false),
];
/// Missing plans and items named in one warning.
const NAMED_MAX: usize = 5;

/// The session the call comes from: the caller's one active session in its
/// worktree. `None` without an identity, with several, and when the sessions
/// cannot be read: what a task change records about it is left out then, and
/// the change itself does not depend on it.
pub(super) fn caller_session_id(ctx: &HandlerContext) -> Option<String> {
    ctx.agent_id.as_deref()?;
    let entries = read_session_entries(&ctx.handoff_dir.join("sessions")).ok()?;
    let worktree = ctx.project_dir.to_string_lossy();
    let caller = Caller {
        agent_id: ctx.agent_id.as_deref(),
        worktree: &worktree,
    };
    match caller_session(&entries, &caller) {
        CallerSession::One(id) => Some(id),
        CallerSession::None | CallerSession::Ambiguous(_) => None,
    }
}

/// Stores on a new task which session created it, when that is known.
pub(super) fn stamp_created_by(
    extra: &mut std::collections::HashMap<String, Value>,
    session_id: Option<&str>,
) {
    if let Some(id) = session_id {
        extra.insert(CREATED_BY_SESSION.to_string(), json!(id));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApprovalChange {
    Record,
    Clear,
}

/// The arguments of `save_context` that change the roadmap record.
#[derive(Debug, Default)]
pub(super) struct SaveArgs {
    scope: Option<Vec<ScopeEntry>>,
    approval: Option<ApprovalChange>,
    add: Vec<String>,
    track: Option<String>,
}

fn given<'a>(arguments: &'a Value, key: &str) -> Option<&'a Value> {
    arguments.get(key).filter(|v| !v.is_null())
}

impl SaveArgs {
    pub(super) fn parse(arguments: &Value) -> Result<Self> {
        // A misspelled `items` would widen the entry to the whole plan.
        for field in ["plan_scope", "plan_approval_add"] {
            super::arg_check::reject_undeclared("handoff_save_context", field, arguments)?;
        }
        let scope = given(arguments, "plan_scope")
            .map(|value| {
                Vec::<ScopeEntry>::deserialize(value).map_err(|e| {
                    anyhow!("'plan_scope' must be a list of {{doc_id, items: []}}: {e}")
                })
            })
            .transpose()?;
        let approval = match given(arguments, "plan_approval").map(Value::as_str) {
            None => None,
            Some(Some("record")) => Some(ApprovalChange::Record),
            Some(Some("clear")) => Some(ApprovalChange::Clear),
            Some(_) => bail!("'plan_approval' must be \"record\" or \"clear\""),
        };
        let add = given(arguments, "plan_approval_add")
            .map(|value| {
                Vec::<String>::deserialize(value)
                    .map_err(|e| anyhow!("'plan_approval_add' must be a list of task ids: {e}"))
            })
            .transpose()?
            .unwrap_or_default();
        let track = match given(arguments, "track").map(Value::as_str) {
            None => None,
            Some(Some(track)) if TRACKS.contains(&track) => Some(track.to_string()),
            Some(_) => bail!("'track' must be one of {}", TRACKS.join(", ")),
        };
        Ok(Self {
            scope,
            approval,
            add,
            track,
        })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.scope.is_none()
            && self.approval.is_none()
            && self.add.is_empty()
            && self.track.is_none()
    }

    /// Checks `plan_scope` against the plans and replaces slugs with document
    /// ids, so that a wrong name is refused before anything is written.
    pub(super) fn resolve_scope(&mut self, project: &mut LazyProject<'_>) -> Result<()> {
        if let Some(scope) = self.scope.as_mut().filter(|s| !s.is_empty()) {
            *scope = project.get()?.scope_entries(scope)?;
        }
        Ok(())
    }
}

/// What one call reads of the project.
pub(super) struct Project<'a> {
    handoff_dir: &'a Path,
    docs: Vec<DocMetadata>,
    settings: ConfigSettings,
    /// Why `config.toml` could not be read, when it exists and cannot be.
    config_warning: Option<String>,
    /// The whole tree; empty when there is no plan item.
    tree: Cow<'a, [TaskIndex]>,
    roadmap: Roadmap,
    /// Set by [`LazyProject`] when a document that may be a plan could not be
    /// read; `roadmap` is built without it.
    unreadable_plans: Option<String>,
}

/// A [`Project`] read at the first use, and only once.
pub(super) struct LazyProject<'a> {
    handoff_dir: &'a Path,
    /// The config, and the whole task tree if there is one, that the caller
    /// has read itself.
    known: Option<(&'a Config, Option<&'a [TaskIndex]>)>,
    /// The documents, when the caller has read them itself.
    docs: Option<&'a DocSet>,
    project: Option<Project<'a>>,
}

impl<'a> LazyProject<'a> {
    pub(super) fn new(handoff_dir: &'a Path) -> Self {
        Self {
            handoff_dir,
            known: None,
            docs: None,
            project: None,
        }
    }

    /// For a caller that may have read the documents, so that they are not
    /// read again.
    pub(super) fn over(handoff_dir: &'a Path, docs: Option<&'a DocSet>) -> Self {
        Self {
            docs,
            ..Self::new(handoff_dir)
        }
    }

    /// For a caller that has read the config and may have the whole task
    /// tree, so that neither is read again.
    pub(super) fn with(
        handoff_dir: &'a Path,
        config: &'a Config,
        tree: Option<&'a [TaskIndex]>,
    ) -> Self {
        Self {
            known: Some((config, tree)),
            ..Self::new(handoff_dir)
        }
    }

    /// One that has already been read.
    pub(super) fn of(project: Project<'a>) -> Self {
        Self {
            handoff_dir: project.handoff_dir,
            known: None,
            docs: None,
            project: Some(project),
        }
    }

    /// The project, when it was read.
    pub(super) fn into_project(self) -> Option<Project<'a>> {
        self.project
    }

    pub(super) fn get(&mut self) -> Result<&Project<'a>> {
        let project = match self.project.take() {
            Some(project) => project,
            None => {
                let (docs, unreadable) = match self.docs {
                    Some(set) => (set.docs().to_vec(), set.unreadable().to_vec()),
                    None => read_all_docs_with_unreadable(self.handoff_dir)
                        .context("Failed to read documents")?,
                };
                let mut project = match self.known {
                    Some((config, tree)) => {
                        Project::build(self.handoff_dir, docs, Some(config), None, tree)?
                    }
                    None => {
                        let (config, warning) = read_config_lenient(self.handoff_dir);
                        Project::build(self.handoff_dir, docs, config.as_ref(), warning, None)?
                    }
                };
                let plans = unreadable_plans_warning(self.handoff_dir, &unreadable);
                let covers = project.doubt_unread_covers(&unreadable);
                let said: Vec<String> = plans.into_iter().chain(covers).collect();
                project.unreadable_plans = (!said.is_empty()).then(|| said.join(" "));
                project
            }
        };
        Ok(self.project.insert(project))
    }
}

impl<'a> Project<'a> {
    /// `tree` is the whole task tree, when the caller already has it.
    pub(super) fn build(
        handoff_dir: &'a Path,
        docs: Vec<DocMetadata>,
        config: Option<&Config>,
        config_warning: Option<String>,
        tree: Option<&'a [TaskIndex]>,
    ) -> Result<Self> {
        let settings = match config {
            Some(config) => ConfigSettings::of(config),
            None if config_warning.is_some() => ConfigSettings::unreadable(),
            None => ConfigSettings::default(),
        };
        let no_milestones = Default::default();
        let milestones = config.map_or(&no_milestones, |c| &c.milestones);
        let read = std::cell::OnceCell::new();
        let roadmap = Roadmap::build(&docs, milestones, || match tree {
            Some(tree) => Ok(tree),
            None => {
                let (tree, _) = build_task_index(&handoff_dir.join("tasks"), u32::MAX)?;
                Ok::<_, anyhow::Error>(read.get_or_init(|| tree).as_slice())
            }
        })?;
        let tree = match tree {
            Some(tree) => Cow::Borrowed(tree),
            None => Cow::Owned(read.into_inner().unwrap_or_default()),
        };
        Ok(Self {
            handoff_dir,
            docs,
            settings,
            config_warning,
            tree,
            roadmap,
            unreadable_plans: None,
        })
    }

    /// [`doubt_unread_covers`] for this project.
    pub(super) fn doubt_unread_covers(&mut self, unreadable: &[UnreadableDoc]) -> Option<String> {
        doubt_unread_covers(&mut self.roadmap, &self.docs, unreadable)
    }

    /// The entry of `plan_scope` as stored: document ids, checked items.
    fn scope_entries(&self, given: &[ScopeEntry]) -> Result<Vec<ScopeEntry>> {
        let mut out = Vec::with_capacity(given.len());
        for entry in given {
            let name = entry.doc_id.as_str();
            let Some(plan) = self
                .roadmap
                .plans
                .iter()
                .find(|p| p.doc_id == name || p.slug == name)
            else {
                match self.docs.iter().find(|d| d.id == name || d.slug == name) {
                    Some(doc) if doc.doc_type == PLAN_DOC_TYPE => {
                        bail!("plan_scope: plan document '{name}' has no plan item")
                    }
                    Some(doc) => bail!(
                        "plan_scope: '{name}' is a {} document, not a plan document",
                        doc.doc_type
                    ),
                    None => bail!("plan_scope: document '{name}' was not found"),
                }
            };
            let known: HashSet<&str> = plan
                .items
                .clone()
                .map(|i| self.roadmap.items[i].id.as_str())
                .collect();
            if let Some(unknown) = entry.items.iter().find(|i| !known.contains(i.as_str())) {
                bail!(
                    "plan_scope: '{unknown}' is not an item of plan '{}'",
                    plan.slug
                );
            }
            out.push(ScopeEntry {
                doc_id: plan.doc_id.clone(),
                items: entry.items.clone(),
            });
        }
        Ok(union(&out))
    }

    /// Counts an unreadable document that may be one: saying that there is no
    /// plan would be a guess.
    pub(super) fn has_plan_document(&self) -> bool {
        self.unreadable_plans.is_some() || self.docs.iter().any(|d| d.doc_type == PLAN_DOC_TYPE)
    }

    /// The warning that names the plan documents the roadmap was built
    /// without.
    pub(super) fn unreadable_plans(&self) -> Option<&str> {
        self.unreadable_plans.as_deref()
    }

    pub(super) fn roadmap(&self) -> &Roadmap {
        &self.roadmap
    }

    pub(super) fn tree(&self) -> &[TaskIndex] {
        &self.tree
    }

    pub(super) fn settings(&self) -> &ConfigSettings {
        &self.settings
    }

    /// Whether the plan `doc_id` may only be unreadable: it was not read, and
    /// neither was a file that may be a plan.
    fn may_be_unread(&self, doc_id: &str) -> bool {
        if self.docs.iter().any(|d| d.id == doc_id) {
            return false;
        }
        let read: HashSet<&str> = self.docs.iter().map(|d| d.slug.as_str()).collect();
        // A directory that cannot be listed leaves it just as unknown.
        list_doc_slugs(self.handoff_dir).map_or(true, |slugs| {
            slugs
                .iter()
                .filter(|slug| !read.contains(slug.as_str()))
                .any(|slug| may_be_plan(self.handoff_dir, slug))
        })
    }

    /// Every document the roadmap was built from.
    pub(super) fn docs(&self) -> &[DocMetadata] {
        &self.docs
    }

    /// The document of the plan at `plan` in [`Roadmap::plans`].
    pub(super) fn doc(&self, plan: usize) -> Option<&DocMetadata> {
        let id = &self.roadmap.plans[plan].doc_id;
        self.docs.iter().find(|d| &d.id == id)
    }

    /// The sections of guidance in the body of a plan document.
    pub(super) fn guidance(&self, doc: &DocMetadata) -> Result<Vec<Section>> {
        let body =
            read_doc_body(self.handoff_dir, &doc.slug)?.context("its body file is missing")?;
        Ok(sections(&body, &item_ids(doc)))
    }

    /// What the settings and `guidance` of one plan say about approvals.
    pub(super) fn plan_terms(&self, doc: &DocMetadata, guidance: &[Section]) -> PlanTerms {
        let resolved = resolve(
            &doc.slug,
            &PlanSettings::parse(doc.roadmap.as_ref()),
            &self.settings,
            &Assignments::new(),
        );
        PlanTerms::of(
            &resolved,
            &joined(guidance, SectionKind::Rules),
            &joined(guidance, SectionKind::Stop),
        )
    }

    /// The settings and guidance of the plans of `parts`. A plan whose text
    /// cannot be read gets no terms, so no approval holds for it.
    fn terms(&self, parts: &[ScopePart], warnings: &mut Vec<String>) -> Terms {
        let mut terms = Terms::new();
        for doc in parts.iter().filter_map(|p| self.doc(p.plan)) {
            match self.guidance(doc) {
                Ok(guidance) => {
                    terms.insert(doc.id.clone(), self.plan_terms(doc, &guidance));
                }
                Err(e) => warnings.push(unreadable_plan(&doc.slug, &e)),
            }
        }
        terms
    }

    /// A note naming the plans of `parts` under which an approval does not
    /// count. Each plan is judged on its own, so the others keep theirs.
    fn not_per_plan(&self, parts: &[ScopePart], terms: &Terms) -> Option<String> {
        let plans: Vec<&str> = parts
            .iter()
            .map(|part| &self.roadmap.plans[part.plan])
            .filter(|plan| terms.get(&plan.doc_id).is_some_and(|t| !t.per_plan))
            .map(|plan| plan.slug.as_str())
            .collect();
        (!plans.is_empty()).then(|| {
            format!(
                "Note: batches of these plans are still asked about every time, because they are \
                 without approval=per_plan: {}",
                plans.join(", ")
            )
        })
    }

    /// Whether the approval of `record` holds for its whole scope.
    fn approval_holds(
        &self,
        record: &SessionRoadmap,
        parts: &[ScopePart],
        warnings: &mut Vec<String>,
    ) -> bool {
        record.approval.as_ref().is_some_and(|approval| {
            let terms = self.terms(parts, warnings);
            is_valid(approval, &self.roadmap, parts, parts, &terms)
        })
    }

    /// Whether open work is left in the scope of `record`.
    fn has_open_work(&self, record: &SessionRoadmap) -> bool {
        let parts = self.roadmap.recorded_scope(&record.refs());
        self.roadmap.scope_state(&parts) == PlanState::Active
    }

    /// The warning about unreadable plan documents when a plan in the scope of
    /// `record` may be one of them: whether work is left there is unknown.
    fn unread_scope(&self, record: &SessionRoadmap) -> Option<&str> {
        let read = |entry: &ScopeEntry| self.docs.iter().any(|d| d.id == entry.doc_id);
        self.unreadable_plans()
            .filter(|_| !record.scope.iter().all(read))
    }

    fn scope_line(&self, scope: &[ScopeEntry]) -> String {
        let named: Vec<String> = scope
            .iter()
            .map(|entry| {
                let slug = self
                    .roadmap
                    .plans
                    .iter()
                    .find(|p| p.doc_id == entry.doc_id)
                    .map_or(entry.doc_id.as_str(), |p| p.slug.as_str());
                if entry.items.is_empty() {
                    format!("{slug} (all items)")
                } else {
                    format!("{slug} ({})", entry.items.join(", "))
                }
            })
            .collect();
        format!("Plan scope: {}", named.join("; "))
    }
}

/// The warning about a plan document whose body cannot be read.
pub(super) fn unreadable_plan(slug: &str, error: &anyhow::Error) -> String {
    format!("Warning: could not read plan '{slug}', so no approval of it holds: {error:#}")
}

/// A record after the arguments of one save.
#[derive(Debug)]
pub(super) struct Applied {
    pub record: SessionRoadmap,
    /// Lines for the response.
    pub notes: Vec<String>,
    /// Details of `roadmap.approved` events, to be written after the session.
    pub events: Vec<Value>,
}

fn approval_detail(action: &str, scope: &[ScopeEntry], approval: &Approval) -> Value {
    let mut detail = json!(approval);
    detail["action"] = json!(action);
    detail["scope"] = json!(scope);
    detail
}

fn dropped_detail(action: &str, scope: &[ScopeEntry], approval: &Approval) -> Value {
    json!({ "action": action, "scope": scope, "approved_at": approval.approved_at })
}

/// The record of a session once `args` are applied to `base`.
pub(super) fn apply(
    base: SessionRoadmap,
    args: &SaveArgs,
    project_dir: &Path,
    project: &mut LazyProject<'_>,
    now: &str,
) -> Result<Applied> {
    // Kept from the first approval, also when this call widens the scope.
    let base_branch = base.approval.as_ref().and_then(|a| a.base_branch.clone());
    let mut out = Applied {
        record: base,
        notes: Vec::new(),
        events: Vec::new(),
    };
    let record_now = &mut out.record;

    if let Some(scope) = &args.scope {
        if let Some(cleared) = record_now.set_scope(scope.clone()) {
            let why = if record_now.scope.is_empty() {
                "the plan scope was removed"
            } else {
                "the new plan scope is wider than the approved one"
            };
            out.notes.push(format!("The approval was cleared: {why}."));
            out.events
                .push(dropped_detail("scope_changed", &record_now.scope, &cleared));
        }
        out.notes.push(if record_now.scope.is_empty() {
            "Plan scope cleared".to_string()
        } else {
            project.get()?.scope_line(&record_now.scope)
        });
    }

    match args.approval {
        None => {}
        Some(ApprovalChange::Clear) => {
            if let Some(cleared) = record_now.approval.take() {
                out.notes.push("Approval cleared".to_string());
                out.events
                    .push(dropped_detail("clear", &record_now.scope, &cleared));
            }
        }
        Some(ApprovalChange::Record) => {
            let found = if record_now.scope.is_empty() {
                None
            } else {
                let project = project.get()?;
                let parts = project.roadmap.recorded_scope(&record_now.refs());
                (!parts.is_empty()).then_some((project, parts))
            };
            match found {
                None => out.notes.push(
                    "Warning [NO_PLAN_SCOPE]: there is no plan scope to approve, so no approval \
                     was recorded. Pass plan_scope with plan_approval."
                        .to_string(),
                ),
                Some((project, parts)) => match &project.config_warning {
                    // The terms in force are unknown, so no approval would hold.
                    Some(warning) => out.notes.push(format!(
                        "Warning: no approval was recorded, because it could not hold while the \
                         configuration cannot be read. {warning}"
                    )),
                    None => {
                        let terms = project.terms(&parts, &mut out.notes);
                        let approval = record(
                            &project.roadmap,
                            &parts,
                            &terms,
                            now,
                            base_branch.or_else(|| current_branch(project_dir)),
                        );
                        out.notes.push(format!(
                            "Approval recorded: {} task(s), {} item(s) without tasks",
                            approval.task_ids.len(),
                            approval.item_ids.len()
                        ));
                        out.notes.extend(project.not_per_plan(&parts, &terms));
                        out.events
                            .push(approval_detail("record", &record_now.scope, &approval));
                        record_now.approval = Some(approval);
                    }
                },
            }
        }
    }

    if !args.add.is_empty() {
        add_to_approval(&mut out, &args.add, project)?;
    }
    if let Some(track) = &args.track {
        out.record.track = Some(track.clone());
    }
    Ok(out)
}

/// `plan_approval_add`: tasks the user said to do, added to a valid approval.
fn add_to_approval(out: &mut Applied, ids: &[String], project: &mut LazyProject<'_>) -> Result<()> {
    let no_approval = || {
        "Warning [NO_VALID_APPROVAL]: there is no valid approval of the plan scope, so \
         plan_approval_add was ignored."
            .to_string()
    };
    if out.record.approval.is_none() {
        out.notes.push(no_approval());
        return Ok(());
    }
    let project = project.get()?;
    if let Some(warning) = &project.config_warning {
        out.notes.push(format!("{} {warning}", no_approval()));
        return Ok(());
    }
    let parts = project.roadmap.recorded_scope(&out.record.refs());
    let Some(approval) = out.record.approval.as_mut() else {
        return Ok(());
    };
    let terms = project.terms(&parts, &mut out.notes);
    let valid = valid_plans(approval, &project.roadmap, &parts, &parts, &terms);
    if valid.is_empty() {
        out.notes.push(no_approval());
        return Ok(());
    }
    let plan_of = deciding_plan(&project.roadmap, &parts, &parts);
    let mut added = Vec::new();
    let mut outside: Vec<&str> = Vec::new();
    let mut unapproved: Vec<&str> = Vec::new();
    for id in ids {
        let task = project.roadmap.tasks.iter().position(|t| &t.id == id);
        match task.and_then(&plan_of) {
            None => outside.push(id),
            Some(plan) if !valid.contains(&plan) => unapproved.push(id),
            Some(_) if !approval.task_ids.contains(id) => {
                approval.task_ids.push(id.clone());
                added.push(id.clone());
            }
            Some(_) => {}
        }
    }
    for (why, ignored) in [
        ("not a task of the plan scope", outside),
        ("the approval of their plan does not hold", unapproved),
    ] {
        if !ignored.is_empty() {
            out.notes.push(format!(
                "Warning [APPROVAL_TASK_IGNORED]: {why}, so not added: {}",
                ignored.join(", ")
            ));
        }
    }
    if !added.is_empty() {
        out.notes
            .push(format!("Added to the approval: {}", added.join(", ")));
        let mut detail = approval_detail("add", &out.record.scope, approval);
        detail["added"] = json!(added);
        out.events.push(detail);
    }
    Ok(())
}

/// The record a new session starts from: that of the sessions it continues,
/// unless no open work is left in their scope.
///
/// `uncertain` says the server only guessed which session is continued; an
/// approval is the user's word, so it is not taken over on a guess.
pub(super) fn inherited(
    sessions_dir: &Path,
    entries: &[SessionEntry],
    continues: &[String],
    uncertain: bool,
    project: &mut LazyProject<'_>,
    warnings: &mut Vec<String>,
) -> SessionRoadmap {
    let records: Vec<SessionRoadmap> = read_session_roadmaps(sessions_dir, entries, continues)
        .iter()
        .filter_map(|stored| match SessionRoadmap::parse(Some(stored)) {
            Ok(record) => Some(record),
            Err(e) => {
                warnings.push(format!(
                    "Warning: the roadmap record of the previous session cannot be read and was \
                     not taken over: {e}"
                ));
                None
            }
        })
        .collect();
    let mut record = inherit(&records);
    if record.scope.is_empty() {
        return record;
    }
    match project.get() {
        // Whether work is left cannot be told: keep the scope, which every
        // later use judges again. The same goes for the error below.
        Ok(project) => match project.unread_scope(&record) {
            Some(warning) => warnings.push(warning.to_string()),
            None if !project.has_open_work(&record) => return SessionRoadmap::default(),
            None => {}
        },
        Err(e) => warnings.push(format!(
            "Warning: could not check the plan scope taken over from the previous session: {e:#}"
        )),
    }
    if uncertain && record.approval.take().is_some() {
        warnings.push(
            "Warning: the approval of the previous session was not taken over, because which \
             session this one continues is uncertain."
                .to_string(),
        );
    }
    record
}

/// Writes the `roadmap.approved` events of a saved session. The session is
/// written, so a failure is only reported.
pub(super) fn record_approval_events(
    ctx: &HandlerContext,
    session_id: &str,
    events: &[Value],
    now: &str,
) -> Vec<String> {
    events
        .iter()
        .filter_map(|detail| {
            append_event(
                &ctx.handoff_dir,
                EventRecord {
                    ts: now.to_string(),
                    event: EVENT_ROADMAP_APPROVED.to_string(),
                    task_id: None,
                    agent_id: ctx.agent_id.clone(),
                    session_id: Some(session_id.to_string()),
                    detail: Some(detail.to_string()),
                },
            )
            .err()
            .map(|e| format!("Warning: the approval change was saved but not recorded: {e:#}"))
        })
        .collect()
}

/// `roadmap_resume` of `load_context`, and what is wrong with the record.
#[derive(Debug, Default)]
pub(super) struct Resume {
    pub value: Option<Value>,
    pub warnings: Vec<String>,
}

/// What `load_context` needs to build [`Resume`].
pub(super) struct ResumeRequest<'r, 'a> {
    /// Read only when the session has a plan scope.
    pub project: &'r mut LazyProject<'a>,
    /// The session whose scope the caller goes on with.
    pub session: &'r SessionData,
    /// The session before it, for the track when it has none yet.
    pub previous: Option<&'r SessionData>,
    /// The server only guessed `session`, so its approval is not taken over
    /// (see [`inherited`]).
    pub guessed: bool,
    /// What `roadmap_resume` may add to the response.
    pub max_bytes: usize,
}

pub(super) fn resume(request: ResumeRequest<'_, '_>) -> Resume {
    let mut out = Resume::default();
    let session = request.session;
    let record = match SessionRoadmap::parse(session.roadmap.as_ref()) {
        Ok(record) if record.scope.is_empty() => return out,
        Ok(record) => record,
        Err(e) => {
            out.warnings.push(format!(
                "Warning: the roadmap record of session {} cannot be read and is ignored: {e}",
                session.id.as_deref().unwrap_or_default()
            ));
            return out;
        }
    };
    let project = match request.project.get() {
        Ok(project) => project,
        Err(e) => {
            out.warnings.push(format!(
                "Warning: roadmap_resume could not be determined: {e:#}"
            ));
            return out;
        }
    };
    let roadmap = &project.roadmap;
    let parts = roadmap.recorded_scope(&record.refs());
    out.warnings.extend(gone(project, &record.scope));
    if roadmap.scope_state(&parts) != PlanState::Active {
        return out;
    }

    let items: Vec<usize> = parts.iter().flat_map(|p| roadmap.part_items(p)).collect();
    let remaining = roadmap.unfinished_tasks(&items).len();
    let approval_valid =
        !request.guessed && project.approval_holds(&record, &parts, &mut out.warnings);
    let track = record.track.or_else(|| {
        let previous = request.previous?;
        SessionRoadmap::parse(previous.roadmap.as_ref()).ok()?.track
    });
    let mut tail = Map::new();
    tail.insert("remaining".to_string(), json!(remaining));
    if let Some(track) = track {
        tail.insert("track".to_string(), json!(track));
    }
    tail.insert("approval_valid".to_string(), json!(approval_valid));
    tail.insert("hint".to_string(), json!(RESUME_HINT));
    out.value = Some(fitted(roadmap, &parts, &tail, request.max_bytes));
    out
}

/// A warning about the plans and items of `scope` that no longer exist. A plan
/// that may only be unreadable is not one of them: the calls report that
/// themselves.
pub(super) fn gone(project: &Project<'_>, scope: &[ScopeEntry]) -> Option<String> {
    let roadmap = &project.roadmap;
    let mut missing = Vec::new();
    for entry in scope {
        let Some(plan) = roadmap.plans.iter().find(|p| p.doc_id == entry.doc_id) else {
            if !project.may_be_unread(&entry.doc_id) {
                missing.push(format!("plan {}", entry.doc_id));
            }
            continue;
        };
        missing.extend(
            entry
                .items
                .iter()
                .filter(|&id| !plan.items.clone().any(|i| &roadmap.items[i].id == id))
                .cloned(),
        );
    }
    if missing.is_empty() {
        return None;
    }
    let total = missing.len();
    missing.truncate(NAMED_MAX);
    let rest = match total - missing.len() {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    Some(format!(
        "Warning [PLAN_SCOPE_GONE]: no longer in the plans, so left out of the plan scope: {}{rest}",
        missing.join(", ")
    ))
}

fn cut(text: &str, chars: usize) -> String {
    match text.char_indices().nth(chars) {
        Some((at, _)) => format!("{}\u{2026}", &text[..at]),
        None => text.to_string(),
    }
}

/// `roadmap_resume` with as much of the scope as fits `max_bytes`. What is
/// left out is counted in `scope_total` and `items_total`.
fn fitted(
    roadmap: &Roadmap,
    parts: &[ScopePart],
    tail: &Map<String, Value>,
    max_bytes: usize,
) -> Value {
    let build = |(plans, items_max, title, with_slug): (usize, usize, usize, bool)| {
        let scope: Vec<Value> = parts
            .iter()
            .take(plans)
            .map(|part| {
                let plan = &roadmap.plans[part.plan];
                let mut entry = json!({ "doc_id": plan.doc_id });
                if with_slug {
                    entry["slug"] = json!(plan.slug);
                }
                if title > 0 {
                    entry["title"] = json!(cut(&plan.title, title));
                }
                let ids: Vec<&str> = part
                    .items
                    .iter()
                    .flatten()
                    .map(|&i| roadmap.items[i].id.as_str())
                    .collect();
                entry["items"] = json!(ids.iter().take(items_max).collect::<Vec<_>>());
                if ids.len() > items_max {
                    entry["items_total"] = json!(ids.len());
                }
                entry
            })
            .collect();
        let mut value = tail.clone();
        if parts.len() > scope.len() {
            value.insert("scope_total".to_string(), json!(parts.len()));
        }
        value.insert("scope".to_string(), Value::Array(scope));
        Value::Object(value)
    };
    let fits = |value: &Value| {
        // Measured as it stands in the response, indentation included.
        format!("{:#}", json!({ "roadmap_resume": value })).len() <= max_bytes
    };
    let [first @ .., last] = RESUME_DETAIL;
    first
        .into_iter()
        .map(build)
        .find(fits)
        .unwrap_or_else(|| build(last))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::mcp::handlers::{docs, load_context, roadmap, save_context};

    /// A project with a plan `plan` and an active session whose scope it is.
    fn scoped_project() -> (TempDir, HandlerContext) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let handoff_dir = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff_dir.join("tasks")).expect("tasks dir");
        std::fs::create_dir_all(handoff_dir.join("sessions")).expect("sessions dir");
        std::fs::write(handoff_dir.join("config.toml"), "[project]\nname = \"p\"\n")
            .expect("config");
        let ctx = HandlerContext {
            agent_id: Some("agent".to_string()),
            project_dir: tmp.path().to_path_buf(),
            handoff_dir,
        };
        save_doc(&ctx, "plan", "plan", "# Plan\n\n## PL-1 One\n\nBody.\n");
        save_context::handle(
            &ctx,
            &json!({ "summary": "s", "session_status": "active",
                     "plan_scope": [{ "doc_id": "plan", "items": ["PL-1"] }] }),
        )
        .expect("save session");
        (tmp, ctx)
    }

    fn save_doc(ctx: &HandlerContext, slug: &str, doc_type: &str, body: &str) {
        docs::handle_doc_save(
            ctx,
            &json!({ "slug": slug, "title": slug, "doc_type": doc_type,
                     "layer": "requirement", "body": body }),
        )
        .expect("save doc");
    }

    fn break_frontmatter(ctx: &HandlerContext, slug: &str) {
        let path = crate::storage::docs::doc_body_path(&ctx.handoff_dir, slug);
        let text = std::fs::read_to_string(&path).expect("read");
        std::fs::write(&path, text.replacen("title:", "title: [", 1)).expect("write");
    }

    /// What `load_context` and `roadmap next` answer.
    fn answers(ctx: &HandlerContext) -> [String; 2] {
        [
            load_context::handle(ctx, &json!({})).expect("load"),
            roadmap::handle(ctx, &json!({ "action": "next" })).expect("next"),
        ]
    }

    /// An unreadable plan is still in the plans: saying otherwise would read as
    /// if its items had been removed.
    #[test]
    fn an_unreadable_plan_is_not_reported_as_gone() {
        let (_tmp, ctx) = scoped_project();
        break_frontmatter(&ctx, "plan");

        for answer in answers(&ctx) {
            assert!(!answer.contains("PLAN_SCOPE_GONE"), "{answer}");
            assert!(answer.contains("could not be read") || answer.contains("cannot be read"));
        }
    }

    #[test]
    fn a_deleted_plan_is_reported_as_gone_beside_an_unreadable_other_document() {
        let (_tmp, ctx) = scoped_project();
        save_doc(&ctx, "spec", "spec", "# S\n\n### REQ-001 R\n\nText.\n");
        break_frontmatter(&ctx, "spec");
        std::fs::remove_file(crate::storage::docs::doc_body_path(
            &ctx.handoff_dir,
            "plan",
        ))
        .expect("delete the plan");

        for answer in answers(&ctx) {
            assert!(answer.contains("PLAN_SCOPE_GONE"), "{answer}");
        }
    }
}
