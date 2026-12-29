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
pub mod settings;
pub mod status;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::storage::config::{MilestoneConfig, MILESTONE_DEFAULT_STATUS, MILESTONE_FROZEN_STATUS};
use crate::storage::docs::DocMetadata;
use crate::storage::tasks::{TaskIndex, TaskLink};

/// `doc_type` of an implementation-plan document.
pub const PLAN_DOC_TYPE: &str = "plan";
/// Prefix of a plan item's id, used only for a link whose document is gone.
const PLAN_ID_PREFIX: &str = "PL-";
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
    /// Whether any leaf task belongs to it, counted or not.
    pub has_leaf: bool,
    pub complete: bool,
}

impl PlanItem {
    /// Unfinished, and nobody has made tasks for it yet.
    pub fn is_unlinked(&self) -> bool {
        !self.complete && !self.has_leaf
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
}

/// Whether a requirement-type link points at a plan item. The item itself may
/// be gone from the document; when the document is gone too, only the id is
/// left to tell.
pub fn is_plan_link(docs: &[DocMetadata], link: &TaskLink) -> bool {
    match docs.iter().find(|d| d.id == link.target) {
        Some(doc) => doc.doc_type == PLAN_DOC_TYPE,
        None => link
            .label
            .as_deref()
            .is_some_and(|id| id.starts_with(PLAN_ID_PREFIX)),
    }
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
        roadmap.judge(&stages);
        Ok(roadmap)
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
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
                    complete: false,
                });
            }
            if self.items.len() > first {
                self.plans.push(Plan {
                    doc_id: doc.id.clone(),
                    slug: doc.slug.clone(),
                    title: doc.title.clone(),
                    items: first..self.items.len(),
                    state: PlanState::Complete,
                });
            }
        }
    }

    /// Whether each item is finished by its `dev_stage` alone.
    fn stages(&self, docs: &[DocMetadata]) -> Vec<bool> {
        let mut finished: HashSet<&str> = HashSet::new();
        for sub in docs
            .iter()
            .filter(|d| d.doc_type == PLAN_DOC_TYPE)
            .flat_map(sub_items)
        {
            let stage = sub.dev_stage.as_deref().unwrap_or_default();
            if FINISHED_STAGES.contains(&stage) {
                finished.extend(sub.stable_id.as_deref());
            }
        }
        self.items
            .iter()
            .map(|item| finished.contains(item.id.as_str()))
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
            }
        } else {
            Inherited {
                items: own,
                off,
                dangling: false,
            }
        };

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

    fn judge(&mut self, finished_by_stage: &[bool]) {
        for (item, by_stage) in self.items.iter_mut().zip(finished_by_stage) {
            item.complete = if item.has_leaf {
                item.tasks.iter().all(|&t| self.tasks[t].is_done())
            } else {
                *by_stage
            };
        }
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

/// What a task passes on to the tasks below it.
#[derive(Default)]
struct Inherited {
    items: Vec<usize>,
    off: bool,
    dangling: bool,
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
}
