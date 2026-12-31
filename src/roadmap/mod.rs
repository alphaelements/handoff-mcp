//! The roadmap: plan items, the tasks that belong to them, and what is left.
//!
//! Every tool that says something about the roadmap asks this module, so they
//! cannot disagree about whether a task is on it or an item is finished
//! (SPEC-RMAP-001, SPEC-RMAP-002). Pure: callers load the documents, the
//! milestones and the task tree.

pub mod approval;
pub mod guidance;
pub mod health;
pub mod next;
pub mod no_plan;
pub mod placement;
pub mod selector;
pub mod status;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::storage::config::{MilestoneConfig, MILESTONE_DEFAULT_STATUS, MILESTONE_FROZEN_STATUS};
use crate::storage::docs::DocMetadata;
pub(crate) use crate::storage::plan_links::PLAN_ID_PREFIX;
pub use crate::storage::plan_links::{is_plan_link, PLAN_DOC_TYPE};
pub use crate::storage::roadmap_settings as settings;
use crate::storage::tasks::{TaskIndex, TaskLink};

/// Label that keeps a task and the tasks below it off the roadmap.
pub const NO_ROADMAP_LABEL: &str = "no-roadmap";
/// Label of work the user has not yet decided on. It holds back only a bug or
/// an improvement ([`RoadmapTask::awaits_triage`]), but no task that carries it
/// is approved by name ([`RoadmapTask::has_triage_label`]).
pub const TRIAGE_LABEL: &str = "triage";
/// Milestone statuses whose items take no more work.
const CLOSED_MILESTONE_STATUSES: [&str; 3] = ["completed", "released", "cancelled"];
/// `dev_stage` values of an item that is finished without any task.
const FINISHED_STAGES: [&str; 3] = ["implemented", "tested", "verified"];
/// The one of these that finishing the tasks of an item sets as well.
const DERIVED_STAGE: &str = "implemented";
/// Category of a sub-item that is a checkbox line, not an item of its own.
const CHECK_CATEGORY: &str = "check";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanState {
    /// Unfinished items are open for work.
    Active,
    /// Items are unfinished, but only in milestones that take no more work.
    Closed,
    Complete,
}

impl PlanState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Closed => "closed",
            Self::Complete => "complete",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub doc_id: String,
    pub slug: String,
    pub title: String,
    /// Its items, as indexes into [`Roadmap::items`], in document order.
    pub items: Range<usize>,
    pub state: PlanState,
    /// Made from a brainstorm report: requirements and tasks are written item
    /// by item, so an item starts with neither.
    pub staged: bool,
}

#[derive(Debug, Clone)]
pub struct PlanItem {
    /// Index into [`Roadmap::plans`].
    pub plan: usize,
    pub id: String,
    pub title: String,
    pub order: Option<u32>,
    pub priority: Option<String>,
    /// Its own milestone, else the document's.
    pub milestone: Option<String>,
    /// The milestone takes work (it may be frozen).
    pub open: bool,
    pub frozen: bool,
    /// Counted tasks that belong to it, as indexes into [`Roadmap::tasks`].
    pub tasks: Vec<usize>,
    /// Whether any leaf task belongs to it, counted or not. Of an item of a
    /// [`Plan::staged`] plan that covers nothing yet, one for its own work: a
    /// bug that was put there does not show that anybody has begun with it.
    pub has_leaf: bool,
    /// Its only tasks are issues found elsewhere, and it is still to be
    /// detailed ([`Plan::staged`]).
    pub only_issues: bool,
    /// Of an open item: every requirement it covers is finished, on whatever
    /// item its tasks were.
    pub carried_out: bool,
    pub complete: bool,
    /// The requirements it is there to carry out, as written.
    pub covers: Vec<String>,
    /// Of an open item: the requirements it covers that nobody has made a task
    /// for yet, a group standing for its leaves.
    pub missing: Vec<String>,
    /// Of an open item: unfinished tasks for what it covers that are not on it.
    pub outside_tasks: Vec<OutsideTask>,
}

/// An unfinished task that carries out a requirement of a plan item without
/// belonging to that item.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OutsideTask {
    pub task_id: String,
    /// The plan items it is on; empty for a task off the roadmap.
    pub items: Vec<String>,
}

impl PlanItem {
    /// Unfinished, with work that no task of the item stands for.
    pub fn is_unlinked(&self) -> bool {
        self.lacks_tasks() || !self.outside_tasks.is_empty()
    }

    /// Unfinished, and tasks have still to be made for it.
    pub fn lacks_tasks(&self) -> bool {
        !self.complete && (!self.has_leaf || !self.missing.is_empty())
    }
}

/// What a task is on the roadmap for (SPEC-RMAP-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    /// Work of the plan itself.
    Mainline,
    /// Redoes work after another design was chosen.
    Rework,
    Bug,
    Improvement,
}

impl TaskKind {
    pub fn of(labels: &[String]) -> Self {
        let has = |name: &str| labels.iter().any(|l| l == name);
        if has("rework") {
            Self::Rework
        } else if has("mainline") {
            Self::Mainline
        } else if has("bug") {
            Self::Bug
        } else if has("found-during-loop") || has("review-followup") {
            Self::Improvement
        } else {
            Self::Mainline
        }
    }
}

#[derive(Debug, Clone)]
pub struct RoadmapTask {
    pub id: String,
    pub title: String,
    pub status: String,
    pub kind: TaskKind,
    /// The items it belongs to: its own links, else those of the nearest
    /// ancestor that has any. Indexes into [`Roadmap::items`].
    pub items: Vec<usize>,
    /// Kept off the roadmap on purpose, or a task that only runs a test (one
    /// that was put off with [`TRIAGE_LABEL`] is an issue, not a test run).
    pub excluded: bool,
    /// It, or a task above it, carries [`NO_ROADMAP_LABEL`].
    kept_off: bool,
    /// Ids of what it, or a task above it, carries out.
    implements: Vec<String>,
    pub leaf: bool,
    /// It carries [`TRIAGE_LABEL`], whatever its kind: an approval does not
    /// record it (SPEC-RMAP-012).
    pub has_triage_label: bool,
    /// A bug or an improvement labelled [`TRIAGE_LABEL`]: the user has to sort
    /// it out before it is run, however the plan places its kind. The plan's
    /// own work and rework never wait for that (SPEC-RMAP-002). It says
    /// nothing about the status: work already started is past this point.
    pub awaits_triage: bool,
    /// It, or the ancestor it would inherit from, links to a plan item that no
    /// longer exists.
    dangling: bool,
}

impl RoadmapTask {
    /// Whether the task is work the roadmap counts. A parent is not: its
    /// children are.
    pub fn counts(&self) -> bool {
        self.leaf && !self.excluded && self.status != "skipped"
    }

    pub fn is_done(&self) -> bool {
        self.status == "done"
    }

    /// Unfinished work that was put off: it carries [`TRIAGE_LABEL`] and was
    /// neither done nor dropped. [`NO_ROADMAP_LABEL`] does not take it out, so
    /// that nothing put off is left undone without anybody deciding so
    /// (FR-RMAP-011).
    pub fn is_put_off(&self) -> bool {
        self.leaf && self.has_triage_label && !self.is_done() && self.status != "skipped"
    }
}

/// Why an unfinished task is not on the roadmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffRoadmap {
    /// It links to no plan item.
    Unlinked,
    /// It belongs only to items whose milestone takes no more work.
    ClosedItem,
    /// The item it links to is gone.
    Dangling,
    /// It was put off and [`NO_ROADMAP_LABEL`] keeps it off. Only a put-off
    /// task has this reason: other work kept off is not missing.
    NoRoadmap,
}

impl OffRoadmap {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unlinked => "unlinked",
            Self::ClosedItem => "closed_item",
            Self::Dangling => "dangling",
            Self::NoRoadmap => "no_roadmap",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Roadmap {
    pub plans: Vec<Plan>,
    pub items: Vec<PlanItem>,
    /// Every task of the tree, parents before their children.
    pub tasks: Vec<RoadmapTask>,
    /// Ids that more than one item carries. They name none of them.
    pub duplicate_ids: Vec<String>,
    /// Something was judged without a document that could not be read
    /// ([`Self::doubt_unread`]).
    pub doubted: bool,
}

impl Roadmap {
    /// The plans of the project. `tasks` is asked for the task tree only when
    /// there is a plan item, so a project without plans pays nothing for it. It
    /// must be the whole tree: with finished tasks left out (`done_task_limit`),
    /// a finished item looks untouched and a parent looks like work.
    pub fn build<'t, E>(
        docs: &[DocMetadata],
        milestones: &HashMap<String, MilestoneConfig>,
        tasks: impl FnOnce() -> Result<&'t [TaskIndex], E>,
    ) -> Result<Self, E> {
        let mut roadmap = Self::default();
        roadmap.read_plans(docs, milestones);
        if roadmap.items.is_empty() {
            return Ok(roadmap);
        }
        let stages = roadmap.stages(docs);
        roadmap.read_tasks(docs, tasks()?);
        roadmap.read_begun();
        roadmap.read_covered(docs);
        roadmap.judge(&stages);
        Ok(roadmap)
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether `item` is still to be detailed: its requirements come before its
    /// tasks.
    pub fn lacks_requirements(&self, item: &PlanItem) -> bool {
        self.plans[item.plan].staged && item.covers.is_empty() && item.lacks_tasks()
    }

    fn read_plans(&mut self, docs: &[DocMetadata], milestones: &HashMap<String, MilestoneConfig>) {
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for sub in docs.iter().flat_map(sub_items) {
            if let Some(id) = sub.stable_id.as_deref() {
                *seen.entry(id).or_default() += 1;
            }
        }
        for doc in docs.iter().filter(|d| d.doc_type == PLAN_DOC_TYPE) {
            let first = self.items.len();
            for sub in sub_items(doc).filter(|s| s.category != CHECK_CATEGORY) {
                let Some(id) = sub.stable_id.as_deref() else {
                    continue;
                };
                if seen[id] > 1 {
                    if !self.duplicate_ids.iter().any(|d| d == id) {
                        self.duplicate_ids.push(id.to_string());
                    }
                    continue;
                }
                let milestone = sub.effective_milestone(doc);
                let status = milestone
                    .and_then(|name| milestones.get(name))
                    .map_or(MILESTONE_DEFAULT_STATUS, MilestoneConfig::effective_status);
                self.items.push(PlanItem {
                    plan: self.plans.len(),
                    id: id.to_string(),
                    title: sub.description.clone(),
                    order: sub.plan_order(),
                    priority: sub.priority.clone(),
                    milestone: milestone.map(str::to_string),
                    open: !CLOSED_MILESTONE_STATUSES.contains(&status),
                    frozen: status == MILESTONE_FROZEN_STATUS,
                    tasks: Vec::new(),
                    has_leaf: false,
                    only_issues: false,
                    carried_out: false,
                    complete: false,
                    covers: sub.covers.clone(),
                    missing: Vec::new(),
                    outside_tasks: Vec::new(),
                });
            }
            if self.items.len() > first {
                self.plans.push(Plan {
                    doc_id: doc.id.clone(),
                    slug: doc.slug.clone(),
                    title: doc.title.clone(),
                    items: first..self.items.len(),
                    state: PlanState::Complete,
                    staged: implements_a_brainstorm(docs, doc),
                });
            }
        }
    }

    /// What the `dev_stage` of each item says by itself.
    fn stages(&self, docs: &[DocMetadata]) -> Vec<Stage> {
        let mut finished: HashMap<&str, Stage> = HashMap::new();
        for sub in docs
            .iter()
            .filter(|d| d.doc_type == PLAN_DOC_TYPE)
            .flat_map(sub_items)
        {
            let stage = sub.dev_stage.as_deref().unwrap_or_default();
            if let (true, Some(id)) = (FINISHED_STAGES.contains(&stage), sub.stable_id.as_deref()) {
                let said = if stage == DERIVED_STAGE {
                    Stage::Finished
                } else {
                    Stage::Confirmed
                };
                finished.insert(id, said);
            }
        }
        self.items
            .iter()
            .map(|item| finished.get(item.id.as_str()).copied().unwrap_or_default())
            .collect()
    }

    fn read_tasks(&mut self, docs: &[DocMetadata], tree: &[TaskIndex]) {
        let by_id: HashMap<String, usize> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| (item.id.clone(), i))
            .collect();
        let root = Inherited::default();
        for task in tree {
            self.read_task(docs, &by_id, task, &root);
        }
    }

    fn read_task(
        &mut self,
        docs: &[DocMetadata],
        by_id: &HashMap<String, usize>,
        task: &TaskIndex,
        above: &Inherited,
    ) {
        let links: Vec<&TaskLink> = task
            .task_links
            .iter()
            .filter(|l| l.link_type == "requirement")
            .collect();
        let mut own: Vec<usize> = links
            .iter()
            .filter_map(|l| by_id.get(l.label.as_deref()?).copied())
            .collect();
        own.sort_unstable();
        own.dedup();
        // A link to a plan item that is gone counts as none, so it cannot make
        // the task a mere test run either.
        let gone = own.is_empty() && links.iter().any(|l| is_plan_link(docs, l));
        let only_runs_tests = own.is_empty()
            && !gone
            && !links.is_empty()
            && links.iter().all(|l| l.role.as_deref() == Some("executes"));
        let off = above.off || task.labels.iter().any(|l| l == NO_ROADMAP_LABEL);
        let here = if own.is_empty() {
            Inherited {
                items: above.items.clone(),
                off,
                dangling: above.items.is_empty() && (above.dangling || gone),
                implements: Vec::new(),
            }
        } else {
            Inherited {
                items: own,
                off,
                dangling: false,
                implements: Vec::new(),
            }
        };

        let mut implements = above.implements.clone();
        implements.extend(
            links
                .iter()
                .filter(|l| l.role.as_deref() != Some("executes"))
                .filter_map(|l| l.label.clone()),
        );
        let here = Inherited { implements, ..here };

        let index = self.tasks.len();
        let kind = TaskKind::of(&task.labels);
        let has_triage_label = task.labels.iter().any(|l| l == TRIAGE_LABEL);
        let awaits_triage =
            has_triage_label && matches!(kind, TaskKind::Bug | TaskKind::Improvement);
        self.tasks.push(RoadmapTask {
            id: task.id.clone(),
            title: task.title.clone(),
            status: task.status.clone(),
            kind,
            items: here.items.clone(),
            excluded: off || (only_runs_tests && !has_triage_label),
            kept_off: off,
            implements: here.implements.clone(),
            leaf: task.children.is_empty(),
            has_triage_label,
            awaits_triage,
            dangling: here.dangling,
        });
        if task.children.is_empty() {
            let counts = self.tasks[index].counts();
            for &item in &here.items {
                self.items[item].has_leaf = true;
                if counts {
                    self.items[item].tasks.push(index);
                }
            }
        }
        for child in &task.children {
            self.read_task(docs, by_id, child, &here);
        }
    }

    /// Items of staged plans that hold nothing but found issues.
    fn read_begun(&mut self) {
        let planned: HashSet<usize> = self
            .tasks
            .iter()
            .filter(|t| t.leaf && matches!(t.kind, TaskKind::Mainline | TaskKind::Rework))
            .flat_map(|t| t.items.iter().copied())
            .collect();
        for (i, item) in self.items.iter_mut().enumerate() {
            if self.plans[item.plan].staged && item.covers.is_empty() {
                let begun = planned.contains(&i);
                item.only_issues = item.has_leaf && !begun;
                item.has_leaf = begun;
            }
        }
    }

    /// For a project with documents that could not be read. What a plan refers
    /// to and none of `docs` is may be one of those: a requirement an open item
    /// covers counts as missing, and a plan made from a document counts as
    /// [`Plan::staged`]. Whether anything was judged by this.
    pub fn doubt_unread(&mut self, docs: &[DocMetadata]) -> bool {
        let known = requirement_ids(docs);
        let mut any = false;
        for plan in &mut self.plans {
            let doc = docs.iter().find(|d| d.id == plan.doc_id);
            let mut related = doc.iter().flat_map(|d| &d.related);
            let gone = |id: &str| !docs.iter().any(|d| d.id == id);
            if !plan.staged && related.any(|r| r.rel == "implements" && gone(&r.id)) {
                plan.staged = true;
                any = true;
            }
        }
        if any {
            self.read_begun();
            let stages = self.stages(docs);
            self.judge(&stages);
        }
        for item in self.items.iter_mut().filter(|item| item.open) {
            let unknown = item.covers.iter().filter(|id| !known.contains(id.as_str()));
            let unknown: Vec<String> = unknown.cloned().collect();
            if !unknown.is_empty() {
                item.missing.extend(unknown);
                item.complete = false;
                any = true;
            }
        }
        self.judge_plans();
        self.doubted = any;
        any
    }

    /// Compares what the open items cover with the tasks there are.
    fn read_covered(&mut self, docs: &[DocMetadata]) {
        if self.items.iter().all(|i| !i.open || i.covers.is_empty()) {
            return;
        }
        let requirements = Requirements::read(docs);
        let mut tasks_for: HashMap<&str, Vec<usize>> = HashMap::new();
        for (index, task) in self.tasks.iter().enumerate() {
            if task.leaf && task.status != "skipped" {
                for id in &task.implements {
                    tasks_for.entry(id).or_default().push(index);
                }
            }
        }
        let judged: Vec<(Vec<String>, Vec<OutsideTask>, bool)> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let mut missing = Vec::new();
                let mut outside: Vec<usize> = Vec::new();
                let mut carried_out = false;
                if item.open {
                    for id in requirements.leaves(&item.covers) {
                        match tasks_for.get(id) {
                            Some(tasks) => outside.extend(tasks.iter().filter(|&&t| {
                                let task = &self.tasks[t];
                                !task.is_done() && !task.items.contains(&i)
                            })),
                            None if requirements.is_finished(id) => {}
                            None => missing.push(id.to_string()),
                        }
                        carried_out = true;
                    }
                }
                carried_out &= missing.is_empty() && outside.is_empty();
                outside.sort_unstable();
                outside.dedup();
                let outside = outside
                    .into_iter()
                    .map(|t| OutsideTask {
                        task_id: self.tasks[t].id.clone(),
                        items: self.tasks[t]
                            .items
                            .iter()
                            .map(|&i| self.items[i].id.clone())
                            .collect(),
                    })
                    .collect();
                (missing, outside, carried_out)
            })
            .collect();
        for (item, (missing, outside, carried_out)) in self.items.iter_mut().zip(judged) {
            item.carried_out = carried_out;
            item.missing = missing;
            item.outside_tasks = outside;
        }
    }

    /// The requirements that wait for their plan item to be started: nobody has
    /// made a task for them, on purpose.
    pub fn awaiting_start(&self) -> HashSet<&str> {
        self.items
            .iter()
            .flat_map(|item| &item.missing)
            .map(String::as_str)
            .collect()
    }

    fn judge(&mut self, stages: &[Stage]) {
        for (item, stage) in self.items.iter_mut().zip(stages) {
            // The stage of an item with only issues may come from finishing them,
            // and then says nothing about its own work.
            let by_stage = match stage {
                Stage::Open => false,
                Stage::Finished => !item.only_issues,
                Stage::Confirmed => true,
            };
            let begun = item.has_leaf || by_stage || item.carried_out;
            let tasks_done = begun && item.tasks.iter().all(|&t| self.tasks[t].is_done());
            item.complete = tasks_done && item.missing.is_empty() && item.outside_tasks.is_empty();
        }
        self.judge_plans();
    }

    fn judge_plans(&mut self) {
        for p in 0..self.plans.len() {
            self.plans[p].state = self.state_of(self.plans[p].items.clone());
        }
    }

    /// Why a task is missing from the roadmap; `None` when it is on it, is
    /// finished, or does not count. A put-off task that is kept off with
    /// [`NO_ROADMAP_LABEL`] is missing, wherever it is linked.
    pub fn off_roadmap(&self, task: &RoadmapTask) -> Option<OffRoadmap> {
        if task.kept_off && task.is_put_off() {
            Some(OffRoadmap::NoRoadmap)
        } else if !task.counts() || task.is_done() || task.items.iter().any(|&i| self.items[i].open)
        {
            None
        } else if !task.items.is_empty() {
            Some(OffRoadmap::ClosedItem)
        } else if task.dangling {
            Some(OffRoadmap::Dangling)
        } else {
            Some(OffRoadmap::Unlinked)
        }
    }

    /// The state of a set of items: of a plan, or of whatever a selector named.
    pub fn state_of(&self, items: impl IntoIterator<Item = usize>) -> PlanState {
        let mut state = PlanState::Complete;
        for item in items.into_iter().map(|i| &self.items[i]) {
            if !item.complete && item.open {
                return PlanState::Active;
            }
            if !item.complete {
                state = PlanState::Closed;
            }
        }
        state
    }

    pub fn active_plans(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.plans.len()).filter(|&p| self.plans[p].state == PlanState::Active)
    }

    /// The unfinished tasks that belong to any open item of `items`, each once.
    pub fn unfinished_tasks(&self, items: &[usize]) -> Vec<usize> {
        let mut tasks: Vec<usize> = items
            .iter()
            .filter(|&&i| self.items[i].open)
            .flat_map(|&i| &self.items[i].tasks)
            .copied()
            .filter(|&t| !self.tasks[t].is_done())
            .collect();
        tasks.sort_unstable();
        tasks.dedup();
        tasks
    }
}

/// Whether an item is finished by its `dev_stage`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Open,
    /// By a stage that its tasks may have set.
    Finished,
    /// By a stage that only somebody who looked at it sets.
    Confirmed,
}

/// What a task passes on to the tasks below it.
#[derive(Default)]
struct Inherited {
    items: Vec<usize>,
    off: bool,
    dangling: bool,
    implements: Vec<String>,
}

/// The ids a plan item can cover.
pub fn requirement_ids(docs: &[DocMetadata]) -> HashSet<&str> {
    Requirements::read(docs).finished.into_keys().collect()
}

/// The requirements of the project, for what plan items cover.
#[derive(Default)]
struct Requirements<'a> {
    finished: HashMap<&'a str, bool>,
    children: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Requirements<'a> {
    fn read(docs: &'a [DocMetadata]) -> Self {
        let mut out = Self::default();
        let subs = docs
            .iter()
            .filter(|d| d.doc_type != PLAN_DOC_TYPE)
            .flat_map(sub_items)
            .filter(|s| s.category != CHECK_CATEGORY && s.implicit_of.is_none());
        for sub in subs {
            let Some(id) = sub.stable_id.as_deref() else {
                continue;
            };
            let stage = sub.dev_stage.as_deref().unwrap_or_default();
            out.finished.insert(id, FINISHED_STAGES.contains(&stage));
            for parent in &sub.tree_parents {
                out.children.entry(parent).or_default().push(id);
            }
        }
        out
    }

    fn is_finished(&self, id: &str) -> bool {
        self.finished.get(id).copied().unwrap_or(false)
    }

    /// The known requirements among `ids`, a group as its leaves, each once.
    /// An id that names no requirement was warned about when it was saved.
    fn leaves(&self, ids: &'a [String]) -> Vec<&'a str> {
        let mut out: Vec<&str> = Vec::new();
        let mut given = HashSet::new();
        for root in ids.iter().map(String::as_str) {
            if !self.finished.contains_key(root) {
                continue;
            }
            let mut leaves = Vec::new();
            let mut seen = HashSet::new();
            let mut stack = vec![root];
            while let Some(id) = stack.pop() {
                if !self.finished.contains_key(id) || !seen.insert(id) {
                    continue;
                }
                match self.children.get(id) {
                    Some(children) => stack.extend(children.iter().rev()),
                    None => leaves.push(id),
                }
            }
            // Parents in a circle have no leaf: then the id itself is meant.
            if leaves.is_empty() {
                leaves.push(root);
            }
            out.extend(leaves.into_iter().filter(|id| given.insert(*id)));
        }
        out
    }
}

/// Tag of the report a brainstorm ends in.
pub const BRAINSTORM_REPORT_TAG: &str = "brainstorm-report";

fn implements_a_brainstorm(docs: &[DocMetadata], plan: &DocMetadata) -> bool {
    let is_report = |id: &str| {
        let doc = docs.iter().find(|d| d.id == id);
        doc.is_some_and(|d| d.tags.iter().any(|t| t == BRAINSTORM_REPORT_TAG))
    };
    let mut related = plan.related.iter();
    related.any(|r| r.rel == "implements" && is_report(&r.id))
}

fn sub_items(doc: &DocMetadata) -> impl Iterator<Item = &crate::storage::docs::SubItem> {
    doc.verification
        .iter()
        .flat_map(|v| &v.items)
        .flat_map(|item| &item.sub_items)
}

#[cfg(test)]
pub(crate) mod fixture {
    //! Small projects written as text, for the tests of this module.

    use super::*;
    use crate::storage::docs::{SubItem, Verification};
    use crate::storage::tasks::{Schedule, TaskLock};

    /// `PL-001 title | order=1 | priority=P0 | milestone=v1 | stage=tested`
    pub fn plan(slug: &str, title: &str, items: &[&str]) -> DocMetadata {
        doc(PLAN_DOC_TYPE, slug, title, items)
    }

    pub fn doc(doc_type: &str, slug: &str, title: &str, items: &[&str]) -> DocMetadata {
        let mut doc = DocMetadata::new(
            format!("d-{slug}"),
            slug.to_string(),
            title.to_string(),
            doc_type.to_string(),
            "2026-01-01T00:00:00Z".to_string(),
        );
        let mut covers: HashMap<usize, Vec<String>> = HashMap::new();
        let sub_items: Vec<SubItem> = items
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let mut parts = line.split(" | ");
                let (id, description) = parts.next().unwrap().split_once(' ').unwrap();
                let mut sub = SubItem {
                    index,
                    stable_id: Some(id.to_string()),
                    description: description.to_string(),
                    category: "feature".to_string(),
                    ..Default::default()
                };
                for part in parts {
                    let (key, value) = part.split_once('=').unwrap();
                    let value = value.to_string();
                    match key {
                        "order" => sub.tree_order = Some(value.parse().unwrap()),
                        "priority" => sub.priority = Some(value),
                        "milestone" => sub.milestone = Some(value),
                        "stage" => sub.dev_stage = Some(value),
                        "category" => sub.category = value,
                        "covers" => {
                            covers.insert(index, value.split(',').map(str::to_string).collect());
                        }
                        "parent" => sub.tree_parents = vec![value],
                        _ => panic!("{line}"),
                    }
                }
                sub
            })
            .collect();
        let section = serde_json::json!({
            "heading": title, "status": "pending", "sub_items": sub_items,
        });
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![serde_json::from_value(section).unwrap()],
        });
        // Not stored, so it did not survive the round trip.
        let stored = doc.verification.iter_mut().flat_map(|v| &mut v.items);
        for sub in stored.flat_map(|item| &mut item.sub_items) {
            sub.covers = covers.remove(&sub.index).unwrap_or_default();
        }
        doc
    }

    /// One task per line, two spaces of indentation per level:
    /// `t1 todo PL-001 FR-001:executes #label after=t2,t3 order=1 pri=high
    /// est=4 lease=s-1 expired=s-1`
    pub fn tasks(text: &str) -> Vec<TaskIndex> {
        fn below(lines: &mut std::iter::Peekable<std::str::Lines>, depth: usize) -> Vec<TaskIndex> {
            let mut out = Vec::new();
            while let Some(line) = lines.peek() {
                let indent = (line.len() - line.trim_start().len()) / 2;
                if indent < depth {
                    break;
                }
                let line = lines.next().unwrap();
                let mut words = line.split_whitespace();
                let (id, status) = (words.next().unwrap(), words.next().unwrap());
                let (mut links, mut labels) = (Vec::new(), Vec::new());
                let (mut dependencies, mut order, mut priority) = (Vec::new(), None, None);
                let (mut lock, mut schedule) = (None, None);
                for word in words {
                    if let Some(label) = word.strip_prefix('#') {
                        labels.push(label.to_string());
                        continue;
                    }
                    if let Some((key, value)) = word.split_once('=') {
                        match key {
                            "after" => {
                                dependencies = value.split(',').map(str::to_string).collect()
                            }
                            "order" => order = Some(value.parse().unwrap()),
                            "pri" => priority = Some(value.to_string()),
                            "est" => {
                                schedule = Some(Schedule {
                                    estimate_hours: Some(value.parse().unwrap()),
                                    ..Default::default()
                                })
                            }
                            "lease" => lock = Some(lease(value, "2999-01-01T00:00:00Z")),
                            "expired" => lock = Some(lease(value, "2000-01-01T00:00:00Z")),
                            _ => panic!("{line}"),
                        }
                        continue;
                    }
                    let (id, role) = word.split_once(':').unwrap_or((word, "implements"));
                    links.push(TaskLink {
                        target: "gone".to_string(),
                        link_type: "requirement".to_string(),
                        label: Some(id.to_string()),
                        role: Some(role.to_string()),
                        ..Default::default()
                    });
                }
                out.push(TaskIndex {
                    id: id.to_string(),
                    title: id.to_string(),
                    status: status.to_string(),
                    schedule,
                    dependencies,
                    order,
                    assignee: None,
                    priority,
                    lock,
                    task_links: links,
                    labels,
                    children: below(lines, depth + 1),
                });
            }
            out
        }
        below(&mut text.trim_matches('\n').lines().peekable(), 0)
    }

    fn lease(session: &str, expires: &str) -> TaskLock {
        TaskLock {
            agent_id: format!("agent-of-{session}"),
            session_id: session.to_string(),
            claimed_at: "2000-01-01T00:00:00Z".to_string(),
            lease_expires_at: expires.to_string(),
            lease_ttl_seconds: 1,
        }
    }

    pub fn roadmap(docs: &[DocMetadata], milestones: &[(&str, &str)], tree: &str) -> Roadmap {
        let milestones = milestones
            .iter()
            .map(|(name, status)| {
                let config = MilestoneConfig {
                    status: Some(status.to_string()),
                    ..Default::default()
                };
                (name.to_string(), config)
            })
            .collect();
        let tree = tasks(tree);
        Roadmap::build(docs, &milestones, || Ok::<_, ()>(&tree[..])).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::*;
    use super::*;

    fn item<'a>(roadmap: &'a Roadmap, id: &str) -> &'a PlanItem {
        roadmap.items.iter().find(|i| i.id == id).unwrap()
    }

    fn task<'a>(roadmap: &'a Roadmap, id: &str) -> &'a RoadmapTask {
        roadmap.tasks.iter().find(|t| t.id == id).unwrap()
    }

    fn items_of(roadmap: &Roadmap, id: &str) -> Vec<String> {
        let ids = &task(roadmap, id).items;
        ids.iter().map(|&i| roadmap.items[i].id.clone()).collect()
    }

    fn off(roadmap: &Roadmap, id: &str) -> Option<&'static str> {
        roadmap
            .off_roadmap(task(roadmap, id))
            .map(OffRoadmap::as_str)
    }

    fn two_items() -> Vec<DocMetadata> {
        vec![plan("p", "Plan", &["PL-001 One", "PL-002 Two"])]
    }

    #[test]
    fn a_task_belongs_to_its_own_items_or_to_those_of_the_nearest_ancestor() {
        let r = roadmap(
            &two_items(),
            &[],
            "
t1 todo PL-001
  t1.1 todo PL-002
    t1.1.1 todo
  t1.2 todo FR-001
  t1.3 todo PL-404
t2 todo PL-002 PL-001 PL-002
t3 todo",
        );
        assert_eq!(items_of(&r, "t1.1"), ["PL-002"]);
        assert_eq!(items_of(&r, "t1.1.1"), ["PL-002"]);
        assert_eq!(items_of(&r, "t1.2"), ["PL-001"]);
        // A link to an item that is gone counts as none.
        assert_eq!(items_of(&r, "t1.3"), ["PL-001"]);
        assert_eq!(items_of(&r, "t2"), ["PL-001", "PL-002"]);
        assert!(items_of(&r, "t3").is_empty());
    }

    #[test]
    fn labels_and_test_runs_keep_tasks_off_the_roadmap() {
        let r = roadmap(
            &two_items(),
            &[],
            "
t1 todo #no-roadmap
  t1.1 todo
t2 todo FR-001:executes
t3 todo FR-001:executes FR-002
t4 todo PL-001:executes FR-001:executes
t5 todo PL-404:executes
t6 todo PL-002
  t6.1 todo PL-404:executes
t7 todo PL-404 FR-001:executes",
        );
        for (id, excluded) in [
            ("t1.1", true),
            ("t2", true),
            ("t3", false),
            // A test run that is itself an item of the plan is work.
            ("t4", false),
            ("t5", false),
            ("t6.1", false),
        ] {
            assert_eq!(task(&r, id).excluded, excluded, "{id}");
        }
        assert!(!item(&r, "PL-001").complete);
        assert_eq!(off(&r, "t1.1"), None);
        assert_eq!(off(&r, "t3"), Some("unlinked"));
        assert_eq!(off(&r, "t5"), Some("dangling"));
        assert_eq!(off(&r, "t7"), Some("dangling"));
        assert!(!item(&r, "PL-002").complete);
    }

    #[test]
    fn an_item_is_finished_when_its_counted_tasks_are() {
        for (tree, complete) in [
            ("t1 done PL-001", true),
            ("t1 done PL-001\nt2 review PL-001", false),
            ("t1 done PL-001\nt2 skipped PL-001", true),
            ("t1 skipped PL-001", true),
            ("t1 todo PL-001 #no-roadmap", true),
            // The parent's own status says nothing.
            ("t1 done PL-001\n  t1.1 todo", false),
            ("t1 todo PL-001\n  t1.1 done", true),
            ("t1 todo PL-001\n  t1.1 skipped", true),
            // No leaf task belongs to it, so its stage (not started) decides.
            ("t1 todo PL-001\n  t1.1 done PL-002", false),
            ("", false),
        ] {
            let r = roadmap(&two_items(), &[], tree);
            assert_eq!(item(&r, "PL-001").complete, complete, "{tree}");
        }
        for (stage, complete) in [
            ("not_started", false),
            ("in_progress", false),
            ("implemented", true),
            ("tested", true),
            ("verified", true),
        ] {
            let line = format!("PL-001 One | stage={stage}");
            let r = roadmap(&[plan("p", "Plan", &[&line])], &[], "");
            assert_eq!(item(&r, "PL-001").complete, complete, "{stage}");
            // A task reopens an item whose stage says it is finished.
            let r = roadmap(&[plan("p", "Plan", &[&line])], &[], "t1 todo PL-001");
            assert!(!item(&r, "PL-001").complete, "{stage}");
        }
    }

    #[test]
    fn only_items_nobody_made_tasks_for_are_unlinked() {
        for (tree, unlinked) in [
            ("", true),
            ("t1 todo PL-001\n  t1.1 todo PL-002", true),
            ("t1 todo PL-001", false),
            ("t1 skipped PL-001", false),
            ("t1 todo PL-001 #no-roadmap", false),
        ] {
            let r = roadmap(&two_items(), &[], tree);
            assert_eq!(item(&r, "PL-001").is_unlinked(), unlinked, "{tree}");
        }
    }

    #[test]
    fn the_milestone_decides_whether_an_item_is_open() {
        let mut doc = plan("p", "Plan", &["PL-001 One", "PL-002 Two | milestone=own"]);
        for (status, open, frozen) in [
            ("planning", true, false),
            ("active", true, false),
            ("frozen", true, true),
            ("completed", false, false),
            ("released", false, false),
            ("cancelled", false, false),
        ] {
            doc.milestone = Some("v1".to_string());
            let r = roadmap(
                std::slice::from_ref(&doc),
                &[("v1", status), ("own", "active")],
                "t1 todo PL-001",
            );
            let one = item(&r, "PL-001");
            assert_eq!((one.open, one.frozen), (open, frozen), "{status}");
            assert!(item(&r, "PL-002").open, "{status}");
            assert_eq!(off(&r, "t1"), (!open).then_some("closed_item"), "{status}");
        }
        // A name the config does not define, and none at all.
        doc.milestone = Some("unknown".to_string());
        assert!(item(&roadmap(&[doc], &[], ""), "PL-001").open);
        assert!(item(&roadmap(&two_items(), &[], ""), "PL-001").open);
    }

    #[test]
    fn a_plan_is_active_closed_or_complete() {
        let docs = [plan(
            "p",
            "Plan",
            &["PL-001 One | milestone=old", "PL-002 Two | milestone=new"],
        )];
        for (tree, state) in [
            ("t1 todo PL-001\nt2 todo PL-002", PlanState::Active),
            ("t1 todo PL-001\nt2 done PL-002", PlanState::Closed),
            ("t1 done PL-001\nt2 done PL-002", PlanState::Complete),
        ] {
            let r = roadmap(&docs, &[("old", "released"), ("new", "active")], tree);
            assert_eq!(r.plans[0].state, state, "{tree}");
        }
    }

    #[test]
    fn a_task_can_be_off_the_roadmap_for_three_reasons() {
        let docs = [plan(
            "p",
            "Plan",
            &["PL-001 One | milestone=old", "PL-002 Two"],
        )];
        let r = roadmap(
            &docs,
            &[("old", "released")],
            "
t1 todo PL-001
t2 todo PL-001 PL-002
t3 todo PL-404
  t3.1 todo
t4 todo FR-001
t5 done
t6 review
t7 skipped",
        );
        for (id, reason) in [
            ("t1", Some("closed_item")),
            ("t2", None),
            ("t3", None),
            ("t3.1", Some("dangling")),
            ("t4", Some("unlinked")),
            ("t5", None),
            ("t6", Some("unlinked")),
            ("t7", None),
        ] {
            assert_eq!(off(&r, id), reason, "{id}");
        }
    }

    #[test]
    fn ids_used_twice_and_checkbox_lines_are_no_items() {
        let docs = [
            plan(
                "a",
                "A",
                &["PL-001 One", "PL-002 Two", "PL-003 x | category=check"],
            ),
            plan("b", "B", &["PL-002 Again"]),
            doc("spec", "s", "S", &["FR-001 Req"]),
        ];
        let r = roadmap(&docs, &[], "t1 todo PL-002");
        assert_eq!(r.items.len(), 1);
        assert_eq!(r.plans.len(), 1, "a plan without items is no plan");
        assert_eq!(r.duplicate_ids, ["PL-002"]);
        assert_eq!(off(&r, "t1"), Some("dangling"));
    }

    #[test]
    fn the_task_tree_is_not_read_without_a_plan_item() {
        let docs = [doc("spec", "s", "S", &["FR-001 Req"]), plan("p", "P", &[])];
        let r = Roadmap::build(&docs, &HashMap::new(), || Err::<&[TaskIndex], _>("read"));
        assert!(r.unwrap().is_empty());
    }

    #[test]
    fn the_first_matching_label_gives_the_kind() {
        for (labels, kind) in [
            (&[][..], TaskKind::Mainline),
            (&["bug"], TaskKind::Bug),
            (&["bug", "mainline"], TaskKind::Mainline),
            (&["mainline", "rework"], TaskKind::Rework),
            (&["found-during-loop", "bug"], TaskKind::Bug),
            (&["found-during-loop"], TaskKind::Improvement),
            (&["review-followup"], TaskKind::Improvement),
            (&["debug", "Bug"], TaskKind::Mainline),
        ] {
            let labels: Vec<String> = labels.iter().map(|l| l.to_string()).collect();
            assert_eq!(TaskKind::of(&labels), kind, "{labels:?}");
        }
    }

    #[test]
    fn a_task_of_two_items_is_unfinished_work_once() {
        let r = roadmap(&two_items(), &[], "t1 todo PL-001 PL-002\nt2 done PL-001");
        assert_eq!(r.unfinished_tasks(&[0, 1]).len(), 1);
    }

    #[test]
    fn the_work_of_a_closed_item_is_not_left_to_do() {
        let docs = [plan("p", "Plan", &["PL-001 One | milestone=old"])];
        let r = roadmap(&docs, &[("old", "released")], "t1 todo PL-001");
        assert!(r.unfinished_tasks(&[0]).is_empty());
    }

    /// A plan item need not start with `PL-` while its document is there.
    #[test]
    fn a_link_into_a_plan_document_is_a_plan_link_whatever_the_id() {
        let docs = [
            plan("p", "Plan", &["RBP-001 One"]),
            doc("spec", "s", "Spec", &["PL-9 Odd"]),
        ];
        for (target, label, expected) in [
            ("d-p", "RBP-404", true),
            ("d-s", "PL-9", false),
            ("gone", "PL-1", true),
            ("gone", "RBP-001", false),
        ] {
            let link = TaskLink {
                target: target.to_string(),
                label: Some(label.to_string()),
                ..Default::default()
            };
            assert_eq!(is_plan_link(&docs, &link), expected, "{target} {label}");
        }
    }

    /// A plan item that covers requirements, some of them with tasks.
    fn covering(tree: &str) -> Roadmap {
        let docs = [
            fixture::plan("a", "A", &["PL-1 One | covers=FR-1,FR-9", "PL-2 Two"]),
            fixture::doc(
                "spec",
                "reqs",
                "R",
                &[
                    "FR-1 Group",
                    "FR-2 Leaf | parent=FR-1",
                    "FR-3 Leaf | parent=FR-1",
                    "FR-4 Built | parent=FR-1 | stage=implemented",
                    "FR-5 Other",
                    "AT-1 Check | category=check",
                ],
            ),
        ];
        fixture::roadmap(&docs, &[], tree)
    }

    #[test]
    fn an_item_lacks_the_leaves_it_covers_that_nobody_does() {
        for (tree, missing) in [
            ("", &["FR-2", "FR-3"][..]),
            ("t1 todo PL-1 FR-2", &["FR-3"]),
            // Running a test, and work that was dropped, are not doing it.
            (
                "t1 todo PL-1 FR-2:executes\nt2 skipped PL-1 FR-3",
                &["FR-2", "FR-3"],
            ),
            ("t1 done PL-1 FR-2 FR-3", &[]),
        ] {
            let got = covering(tree);
            assert_eq!(got.items[0].missing, missing, "{tree}");
            assert_eq!(got.items[0].complete, missing.is_empty(), "{tree}");
            assert!(got.items[1].missing.is_empty());
            let mut awaiting: Vec<&str> = got.awaiting_start().into_iter().collect();
            awaiting.sort_unstable();
            assert_eq!(awaiting, missing, "{tree}");
        }
    }

    #[test]
    fn work_for_an_item_that_is_elsewhere_keeps_it_open() {
        for (tree, outside) in [
            ("t1 done PL-1 FR-2\nt2 todo FR-3", &[("t2", &[][..])][..]),
            ("t1 done PL-1 FR-2\nt2 todo PL-2 FR-3", &[("t2", &["PL-2"])]),
            // Kept off the roadmap, it is still not done.
            (
                "t1 done PL-1 FR-2\nt2 todo FR-3 #no-roadmap",
                &[("t2", &[])],
            ),
            ("t1 done PL-1 FR-2\nt2 done PL-2 FR-3", &[]),
            ("t1 done PL-1 FR-2\nt2 todo PL-1 FR-3", &[]),
        ] {
            let got = covering(tree);
            let item = &got.items[0];
            let found: Vec<(&str, Vec<&str>)> = item
                .outside_tasks
                .iter()
                .map(|o| {
                    (
                        o.task_id.as_str(),
                        o.items.iter().map(String::as_str).collect(),
                    )
                })
                .collect();
            let expected: Vec<(&str, Vec<&str>)> = outside
                .iter()
                .map(|(t, items)| (*t, items.to_vec()))
                .collect();
            assert_eq!(found, expected, "{tree}");
            assert_eq!(item.is_unlinked(), !outside.is_empty(), "{tree}");
        }
    }

    #[test]
    fn requirements_whose_parents_form_a_circle_are_still_missing() {
        let docs = [
            fixture::plan("a", "A", &["PL-1 One | covers=FR-1"]),
            fixture::doc(
                "spec",
                "r",
                "R",
                &["FR-1 F | parent=FR-2", "FR-2 G | parent=FR-1"],
            ),
        ];
        assert_eq!(fixture::roadmap(&docs, &[], "").items[0].missing, ["FR-1"]);

        // Beside one that has a leaf.
        let docs = [
            fixture::plan("a", "A", &["PL-1 One | covers=FR-1,FR-3"]),
            fixture::doc(
                "spec",
                "r",
                "R",
                &["FR-1 F | parent=FR-2", "FR-2 G | parent=FR-1", "FR-3 H"],
            ),
        ];
        assert_eq!(
            fixture::roadmap(&docs, &[], "").items[0].missing,
            ["FR-1", "FR-3"]
        );
    }

    /// An item of a brainstorm's plan has neither requirements nor tasks when a
    /// bug is put there; that bug is not its work.
    #[test]
    fn a_found_issue_does_not_finish_an_item_nobody_began() {
        let mut report = fixture::doc("note", "bs", "Report", &[]);
        report.tags = vec![BRAINSTORM_REPORT_TAG.to_string()];
        let mut plan = fixture::plan("a", "A", &["PL-1 One", "PL-2 Two | stage=tested"]);
        let one = |docs: &[DocMetadata], tasks: &str| {
            let item = &fixture::roadmap(docs, &[], tasks).items[0];
            (item.complete, item.lacks_tasks())
        };
        let bug = "t1 done PL-1 #bug #found-during-loop";
        // Any other plan is judged by the tasks it has.
        assert_eq!(one(&[plan.clone(), report.clone()], bug), (true, false));

        plan.related = vec![crate::storage::docs::DocRelation {
            id: report.id.clone(),
            rel: "implements".to_string(),
        }];
        let docs = [plan, report];
        assert_eq!(one(&docs, bug), (false, true));
        let both = format!("{bug}\nt2 done PL-1");
        assert_eq!(one(&docs, &both), (true, false));
        // Somebody confirmed the second one: only the bug is left to do.
        let two = |tasks: &str| fixture::roadmap(&docs, &[], tasks).items[1].complete;
        assert!(!two("t1 todo PL-2 #bug"));
        assert!(two("t1 done PL-2 #bug"));

        // The report cannot be read.
        let mut r = fixture::roadmap(&docs[..1], &[], bug);
        assert!(r.items[0].complete);
        assert!(r.doubt_unread(&docs[..1]));
        assert!(!r.items[0].complete);
    }

    #[test]
    fn an_item_is_finished_when_others_carried_out_what_it_covers() {
        let docs = [
            fixture::plan("a", "A", &["PL-1 One | covers=FR-1", "PL-2 Two"]),
            fixture::doc("spec", "r", "R", &["FR-1 F"]),
        ];
        let one = |tasks: &str| fixture::roadmap(&docs, &[], tasks).items[0].complete;
        assert!(!one("t1 todo PL-2 FR-1"));
        assert!(one("t1 done PL-2 FR-1"));
        assert!(!one("t1 done PL-2 FR-1\nt2 todo PL-1"));
    }

    #[test]
    fn a_covered_requirement_in_an_unreadable_document_is_missing() {
        let docs = [
            fixture::plan("a", "A", &["PL-1 One | covers=FR-1,FR-2"]),
            fixture::doc("spec", "r", "R", &["FR-1 F"]),
        ];
        let mut r = fixture::roadmap(&docs, &[], "t1 done PL-1 FR-1");
        assert_eq!(r.plans[0].state, PlanState::Complete);
        assert!(r.doubt_unread(&docs));
        assert_eq!(r.plans[0].state, PlanState::Active);
        assert_eq!(r.items[0].missing, ["FR-2"]);
    }

    #[test]
    fn requirement_ids_leaves_out_plans_and_checks() {
        let docs = [
            fixture::plan("a", "A", &["PL-1 One"]),
            fixture::doc("spec", "r", "R", &["FR-1 F", "AT-1 T | category=check"]),
        ];
        assert_eq!(requirement_ids(&docs), HashSet::from(["FR-1"]));
    }
}
