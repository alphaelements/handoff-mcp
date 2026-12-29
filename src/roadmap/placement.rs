//! Which plan item a new task goes to (SPEC-RMAP-005).
//!
//! Pure: the caller builds the [`Roadmap`] once, from the task tree with the
//! new tasks already in it, and asks [`Placer`] about one new task after the
//! other, parents and origins first. Nothing is written here.

use std::collections::{BTreeSet, HashMap};

use serde::Serialize;

use super::{PlanItem, Roadmap, RoadmapTask, TaskKind};
use crate::storage::tasks::{TaskIndex, TaskLink};

/// How many candidates a task that was not placed is told.
const CANDIDATE_MAX: usize = 3;
/// Order of an item without one: after every item that has one.
const NO_ORDER: u32 = u32::MAX;
/// Link role of a task that does the work of an item. It is also what a link
/// without a role means.
const IMPLEMENTS: &str = "implements";

/// `[roadmap] auto_place`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutoPlace {
    #[default]
    Auto,
    /// Name the item, write nothing.
    Suggest,
    /// Only what the call names, and what is inherited.
    Off,
}

impl AutoPlace {
    /// An unknown value is ignored, as other hand-written settings are
    /// (`handoff_doctor` reports it).
    pub fn from_config(value: Option<&str>) -> Self {
        match value {
            Some("suggest") => Self::Suggest,
            Some("off") => Self::Off,
            _ => Self::Auto,
        }
    }
}

/// Why a task is on the items it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Explicit,
    Inherited,
    Origin,
    Session,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Inherited => "inherited",
            Self::Origin => "origin",
            Self::Session => "session",
        }
    }
}

/// Why an item is offered to the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateReason {
    /// The origin is on it, and it was not taken.
    Origin,
    /// Its milestone is frozen, which takes bugs and rework only.
    Frozen,
    /// The one item of the session scope.
    Session,
    SameRequirement,
    SameMilestone,
    /// The first unfinished item of an active plan that the task may join.
    NextInPlan,
}

impl CandidateReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Origin => "origin",
            Self::Frozen => "frozen",
            Self::Session => "session",
            Self::SameRequirement => "same_requirement",
            Self::SameMilestone => "same_milestone",
            Self::NextInPlan => "next_in_plan",
        }
    }
}

/// What the caller should hear about a placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// The task is on an item of a frozen milestone.
    Frozen(usize),
    /// The call named an item whose milestone takes no more work.
    Closed(usize),
    /// The task keeps a milestone other than the item's.
    MilestoneDiffers {
        item: usize,
        own: String,
        planned: String,
    },
}

/// A task that has just been created.
#[derive(Debug, Clone, Copy)]
pub struct NewTask<'a> {
    pub id: &'a str,
    pub origin: Option<&'a str>,
    /// Its own links, as written.
    pub links: &'a [TaskLink],
    pub milestone: Option<&'a str>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Placement {
    /// The items the task is on, as indexes into [`Roadmap::items`]; empty
    /// when it was not placed.
    pub items: Vec<usize>,
    pub reason: Option<Reason>,
    /// The item to write a link to.
    pub link: Option<usize>,
    /// The milestone to give the task.
    pub milestone: Option<String>,
    pub candidates: Vec<(usize, CandidateReason)>,
    pub notices: Vec<Notice>,
}

/// The row of `roadmap.items` behind each id.
fn item_indexes(roadmap: &Roadmap) -> HashMap<&str, usize> {
    roadmap
        .items
        .iter()
        .enumerate()
        .map(|(i, item)| (item.id.as_str(), i))
        .collect()
}

/// A task's requirement links: the plan items it names, and the rest.
fn split_links<'l>(
    items: &HashMap<&str, usize>,
    links: &'l [TaskLink],
) -> (Vec<usize>, Vec<&'l str>) {
    let (mut named, mut requirements) = (Vec::new(), Vec::new());
    let requirement_links = links.iter().filter(|l| l.link_type == "requirement");
    for id in requirement_links.filter_map(|l| l.label.as_deref()) {
        match items.get(id) {
            Some(&item) => named.push(item),
            None => requirements.push(id),
        }
    }
    named.sort_unstable();
    named.dedup();
    (named, requirements)
}

fn implements(link: &TaskLink) -> bool {
    link.link_type == "requirement" && link.role.as_deref().is_none_or(|r| r == IMPLEMENTS)
}

/// The tasks of `tree` that do the work of one of `requirements`.
fn implementers<'t>(tree: &'t [TaskIndex], requirements: &[&str], out: &mut Vec<&'t str>) {
    for task in tree {
        let does = task.task_links.iter().any(|l| {
            implements(l)
                && l.label
                    .as_deref()
                    .is_some_and(|id| requirements.contains(&id))
        });
        if does {
            out.push(&task.id);
        }
        implementers(&task.children, requirements, out);
    }
}

fn parents_below<'t>(task: &'t TaskIndex, parents: &mut HashMap<&'t str, &'t str>) {
    for child in &task.children {
        parents.insert(&child.id, &task.id);
        parents_below(child, parents);
    }
}

/// Places the new tasks of one call.
pub struct Placer<'a> {
    roadmap: &'a Roadmap,
    tree: &'a [TaskIndex],
    mode: AutoPlace,
    /// The items of the scope of the caller's session.
    scope: BTreeSet<usize>,
    items: HashMap<&'a str, usize>,
    tasks: HashMap<&'a str, usize>,
    parents: HashMap<&'a str, &'a str>,
    /// The items of the tasks placed so far, for those that come after them.
    placed: HashMap<String, Vec<usize>>,
    /// Some plan has open work. Without one, only what the call, the parent or
    /// the origin ties to an item counts (FR-RMAP-002).
    active: bool,
}

/// What the origin and the session say about a task that names and inherits
/// no item.
#[derive(Default)]
struct Choice {
    taken: Option<(usize, Reason)>,
    offered: Vec<(usize, CandidateReason)>,
}

impl<'a> Placer<'a> {
    /// `tree` is the task tree `roadmap` was built from.
    pub fn new(
        roadmap: &'a Roadmap,
        tree: &'a [TaskIndex],
        mode: AutoPlace,
        scope: BTreeSet<usize>,
    ) -> Self {
        let mut parents = HashMap::new();
        for task in tree {
            parents_below(task, &mut parents);
        }
        Self {
            roadmap,
            tree,
            mode,
            scope,
            items: item_indexes(roadmap),
            tasks: roadmap
                .tasks
                .iter()
                .enumerate()
                .map(|(i, task)| (task.id.as_str(), i))
                .collect(),
            parents,
            placed: HashMap::new(),
            active: roadmap.active_plans().next().is_some(),
        }
    }

    fn task(&self, id: &str) -> Option<&'a RoadmapTask> {
        let roadmap: &'a Roadmap = self.roadmap;
        self.tasks.get(id).map(|&i| &roadmap.tasks[i])
    }

    /// The items `id` belongs to, as far as this call has put it there.
    fn membership(&self, id: &str) -> &[usize] {
        match self.placed.get(id) {
            Some(items) => items,
            None => self.task(id).map_or(&[], |t| &t.items),
        }
    }

    /// The link decided for `id` could not be written: the tasks placed after
    /// it must not take an item from it.
    pub fn not_linked(&mut self, id: &str) {
        self.placed.insert(id.to_string(), Vec::new());
    }

    /// `None` for a task that is neither placed nor reported.
    pub fn place(&mut self, task: &NewTask<'_>) -> Option<Placement> {
        let found = self.task(task.id)?;
        let (named, requirements) = split_links(&self.items, task.links);
        // Without a link of its own, a task is where its ancestors are.
        let above = if named.is_empty() {
            let parent = self.parents.get(task.id);
            match parent.and_then(|&p| self.placed.get(p)) {
                Some(items) => items.clone(),
                None => found.items.clone(),
            }
        } else {
            Vec::new()
        };
        let own = if named.is_empty() { &above } else { &named };
        self.placed.insert(task.id.to_string(), own.clone());
        if found.excluded || found.status == "skipped" {
            return None;
        }

        let mut out = Placement::default();
        let inherited: Vec<usize> = above.into_iter().filter(|&i| self.item(i).open).collect();
        if !named.is_empty() {
            let closed = named.iter().filter(|&&i| !self.item(i).open);
            out.notices.extend(closed.map(|&i| Notice::Closed(i)));
            out.items = named;
            out.reason = Some(Reason::Explicit);
        } else if !inherited.is_empty() {
            self.note_frozen(&inherited, &mut out);
            out.items = inherited;
            out.reason = Some(Reason::Inherited);
        } else if self.mode == AutoPlace::Off {
            return None;
        } else {
            self.decide(task, found.kind, &requirements, &mut out);
        }
        if out.reason.is_some() {
            self.give_milestone(task.milestone, &mut out);
        }
        if let Some(item) = out.link {
            self.placed.insert(task.id.to_string(), vec![item]);
        }
        Some(out)
    }

    fn item(&self, index: usize) -> &'a PlanItem {
        let roadmap: &'a Roadmap = self.roadmap;
        &roadmap.items[index]
    }

    fn note_frozen(&self, items: &[usize], out: &mut Placement) {
        let frozen = items.iter().filter(|&&i| self.item(i).frozen);
        out.notices.extend(frozen.map(|&i| Notice::Frozen(i)));
    }

    /// Takes the item the origin or the session gives, or else says which
    /// items the caller could take.
    fn decide(
        &self,
        task: &NewTask<'_>,
        kind: TaskKind,
        requirements: &[&str],
        out: &mut Placement,
    ) {
        let mut choice = self.by_origin_or_session(task.origin, kind);
        if let Some((item, reason)) = choice.taken {
            if self.mode == AutoPlace::Auto {
                self.note_frozen(&[item], out);
                out.items = vec![item];
                out.reason = Some(reason);
                out.link = Some(item);
                return;
            }
            let why = match reason {
                Reason::Session => CandidateReason::Session,
                _ => CandidateReason::Origin,
            };
            choice.offered.insert(0, (item, why));
        }
        out.candidates = self.candidates(choice.offered, task, kind, requirements);
    }

    /// An item that takes a task of this kind without being asked: frozen ones
    /// take bugs and rework only (R-041).
    fn takes(&self, item: usize, kind: TaskKind) -> bool {
        let item = self.item(item);
        item.open && (!item.frozen || matches!(kind, TaskKind::Bug | TaskKind::Rework))
    }

    fn by_origin_or_session(&self, origin: Option<&str>, kind: TaskKind) -> Choice {
        let mut choice = Choice::default();
        let origin = origin.map_or(&[][..], |id| self.membership(id));
        let (takers, frozen): (Vec<usize>, Vec<usize>) = origin
            .iter()
            .copied()
            .filter(|&i| self.item(i).open)
            .partition(|&i| self.takes(i, kind));
        if !takers.is_empty() {
            let left = self.narrowed(takers);
            match left.as_slice() {
                [only] => choice.taken = Some((*only, Reason::Origin)),
                // The origin names several plans: the caller chooses, and the
                // session does not decide in its place.
                _ => {
                    choice.offered = left
                        .into_iter()
                        .map(|i| (i, CandidateReason::Origin))
                        .collect()
                }
            }
            return choice;
        }
        choice.offered = frozen
            .into_iter()
            .map(|i| (i, CandidateReason::Frozen))
            .collect();
        let open: Vec<usize> = self
            .scope
            .iter()
            .copied()
            .filter(|&i| self.item(i).open)
            .collect();
        if let ([only], true) = (open.as_slice(), self.active) {
            if self.takes(*only, kind) {
                choice.taken = Some((*only, Reason::Session));
            } else {
                choice.offered.push((*only, CandidateReason::Frozen));
            }
        }
        choice
    }

    /// The items of the origin that are left after each rule that leaves any:
    /// in the session scope, unfinished, and the first of one plan.
    fn narrowed(&self, mut items: Vec<usize>) -> Vec<usize> {
        let in_scope = |i: usize| self.scope.contains(&i);
        let unfinished = |i: usize| !self.item(i).complete;
        let rules: [&dyn Fn(usize) -> bool; 2] = [&in_scope, &unfinished];
        for rule in rules {
            let kept: Vec<usize> = items.iter().copied().filter(|&i| rule(i)).collect();
            if !kept.is_empty() {
                items = kept;
            }
        }
        let one_plan = items
            .windows(2)
            .all(|w| self.item(w[0]).plan == self.item(w[1]).plan);
        if one_plan {
            items.sort_by_key(|&i| (self.item(i).order.unwrap_or(NO_ORDER), i));
            items.truncate(1);
        }
        items
    }

    /// Sorts by plan slug, `order` and position in the document.
    fn sort_by_place(&self, items: &mut [usize]) {
        items.sort_by_key(|&i| {
            let item = self.item(i);
            let slug = self.roadmap.plans[item.plan].slug.as_str();
            (slug, item.order.unwrap_or(NO_ORDER), i)
        });
    }

    fn candidates(
        &self,
        mut found: Vec<(usize, CandidateReason)>,
        task: &NewTask<'_>,
        kind: TaskKind,
        requirements: &[&str],
    ) -> Vec<(usize, CandidateReason)> {
        // What is left to do and the task may join (R-057).
        let joinable = |i: &usize| !self.item(*i).complete && self.takes(*i, kind);

        if self.active && !requirements.is_empty() {
            let mut same = Vec::new();
            implementers(self.tree, requirements, &mut same);
            let mut items: Vec<usize> = same
                .into_iter()
                .filter(|&id| id != task.id && self.task(id).is_some_and(|t| !t.excluded))
                .flat_map(|id| self.membership(id))
                .copied()
                .filter(|&i| self.takes(i, kind))
                .collect();
            self.sort_by_place(&mut items);
            found.extend(
                items
                    .into_iter()
                    .map(|i| (i, CandidateReason::SameRequirement)),
            );
        }
        if let Some(milestone) = task.milestone {
            let mut items: Vec<usize> = (0..self.roadmap.items.len())
                .filter(joinable)
                .filter(|&i| self.item(i).milestone.as_deref() == Some(milestone))
                .collect();
            self.sort_by_place(&mut items);
            found.extend(
                items
                    .into_iter()
                    .map(|i| (i, CandidateReason::SameMilestone)),
            );
        }
        for plan in self.roadmap.active_plans() {
            let first = self.roadmap.plans[plan]
                .items
                .clone()
                .filter(joinable)
                .min_by_key(|&i| (self.item(i).order.unwrap_or(NO_ORDER), i));
            found.extend(first.map(|i| (i, CandidateReason::NextInPlan)));
        }

        let mut seen = BTreeSet::new();
        found.retain(|(item, _)| seen.insert(*item));
        found.truncate(CANDIDATE_MAX);
        found
    }

    /// Gives the task the milestone of the first of its items that has one, or
    /// says that it keeps another (R-042).
    fn give_milestone(&self, own: Option<&str>, out: &mut Placement) {
        let mut items = out.items.clone();
        self.sort_by_place(&mut items);
        let first = items
            .into_iter()
            .find_map(|i| Some((i, self.item(i).milestone.clone()?)));
        let Some((item, planned)) = first else {
            return;
        };
        match own {
            None => out.milestone = Some(planned),
            Some(own) if own != planned => out.notices.push(Notice::MilestoneDiffers {
                item,
                own: own.to_string(),
                planned,
            }),
            Some(_) => {}
        }
    }
}

impl Notice {
    /// The response line about the task `task_id`.
    pub fn line(&self, roadmap: &Roadmap, task_id: &str) -> String {
        let id = |item: &usize| roadmap.items[*item].id.as_str();
        match self {
            Self::Frozen(item) => format!(
                "Warning [ROADMAP_FROZEN_SCOPE]: task {task_id} is on {}, whose milestone is \
                 frozen: the scope of that release grows.",
                id(item)
            ),
            Self::Closed(item) => format!(
                "Warning [ROADMAP_CLOSED_ITEM]: {} takes no more work (its milestone is closed); \
                 task {task_id} was put on it as asked.",
                id(item)
            ),
            Self::MilestoneDiffers {
                item: at,
                own,
                planned,
            } => format!(
                "Warning [ROADMAP_MILESTONE_DIFFERS]: task {task_id} keeps its milestone '{own}', \
                 while {} is planned for '{planned}'.",
                id(at)
            ),
        }
    }
}

/// One entry of `candidates` in a response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CandidateReport {
    pub id: String,
    pub title: String,
    pub doc_id: String,
    pub reason: &'static str,
}

/// The `roadmap_placement` of a response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub placed: bool,
    pub items: Vec<String>,
    pub reason: Option<&'static str>,
    /// The milestone of a placed task.
    pub milestone: Option<String>,
    pub candidates: Vec<CandidateReport>,
}

impl Placement {
    /// `milestone` is the one the task has once placed. `None` when there is
    /// nothing to tell: not placed and no item to offer.
    pub fn report(&self, roadmap: &Roadmap, milestone: Option<&str>) -> Option<Report> {
        let placed = self.reason.is_some();
        if !placed && self.candidates.is_empty() {
            return None;
        }
        let candidates = self
            .candidates
            .iter()
            .map(|&(i, reason)| {
                let item = &roadmap.items[i];
                CandidateReport {
                    id: item.id.clone(),
                    title: item.title.clone(),
                    doc_id: roadmap.plans[item.plan].doc_id.clone(),
                    reason: reason.as_str(),
                }
            })
            .collect();
        Some(Report {
            placed,
            items: self
                .items
                .iter()
                .map(|&i| roadmap.items[i].id.clone())
                .collect(),
            reason: self.reason.map(Reason::as_str),
            milestone: milestone.filter(|_| placed).map(str::to_string),
            candidates,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roadmap::fixture::{plan, roadmap, tasks};
    use crate::storage::docs::DocMetadata;

    const MILESTONES: &[(&str, &str)] =
        &[("old", "released"), ("now", "active"), ("ice", "frozen")];

    /// Plan `a` (`A1`, `A2`, a released `AX`, a frozen `AF`) and plan `b`.
    fn docs() -> Vec<DocMetadata> {
        vec![
            plan(
                "a",
                "A",
                &[
                    "PL-A1 One | milestone=now",
                    "PL-A2 Two",
                    "PL-AX Gone | milestone=old",
                    "PL-AF Cold | milestone=ice",
                ],
            ),
            plan("b", "B", &["PL-B1 Bee"]),
        ]
    }

    /// The task `new` of `tree`, placed: `tree` holds it as it was written.
    struct Case<'c> {
        docs: Vec<DocMetadata>,
        tree: &'c str,
        mode: AutoPlace,
        /// Item ids of the session scope.
        scope: &'c [&'c str],
        origin: Option<&'c str>,
        milestone: Option<&'c str>,
    }

    impl<'c> Case<'c> {
        fn new(tree: &'c str) -> Self {
            Self {
                docs: docs(),
                tree,
                mode: AutoPlace::Auto,
                scope: &[],
                origin: None,
                milestone: None,
            }
        }

        fn origin(mut self, id: &'c str) -> Self {
            self.origin = Some(id);
            self
        }

        fn scope(mut self, ids: &'c [&'c str]) -> Self {
            self.scope = ids;
            self
        }

        fn mode(mut self, mode: AutoPlace) -> Self {
            self.mode = mode;
            self
        }

        fn milestone(mut self, name: &'c str) -> Self {
            self.milestone = Some(name);
            self
        }

        fn run(&self) -> Option<Outcome> {
            let road = roadmap(&self.docs, MILESTONES, self.tree);
            let tree = tasks(self.tree);
            let index = |id: &str| road.items.iter().position(|i| i.id == id).unwrap();
            let scope = self.scope.iter().map(|id| index(id)).collect();
            let mut placer = Placer::new(&road, &tree, self.mode, scope);
            let links = links_of(&tree, "new").expect("a task `new`");
            let placement = placer.place(&NewTask {
                id: "new",
                origin: self.origin,
                links: &links,
                milestone: self.milestone,
            })?;
            let id = |i: usize| road.items[i].id.clone();
            Some(Outcome {
                items: placement.items.iter().map(|&i| id(i)).collect(),
                reason: placement.reason.map(Reason::as_str),
                link: placement.link.map(id),
                milestone: placement.milestone.clone(),
                candidates: placement
                    .candidates
                    .iter()
                    .map(|&(i, why)| format!("{} {}", road.items[i].id, why.as_str()))
                    .collect(),
                notices: placement
                    .notices
                    .iter()
                    .map(|n| match n {
                        Notice::Frozen(i) => format!("frozen {}", road.items[*i].id),
                        Notice::Closed(i) => format!("closed {}", road.items[*i].id),
                        Notice::MilestoneDiffers { own, planned, .. } => {
                            format!("differs {own} {planned}")
                        }
                    })
                    .collect(),
            })
        }

        #[track_caller]
        fn get(&self) -> Outcome {
            self.run().expect("a placement")
        }
    }

    fn links_of(tree: &[TaskIndex], id: &str) -> Option<Vec<TaskLink>> {
        tree.iter().find_map(|t| {
            if t.id == id {
                Some(t.task_links.clone())
            } else {
                links_of(&t.children, id)
            }
        })
    }

    #[derive(Debug, Default, PartialEq)]
    struct Outcome {
        items: Vec<String>,
        reason: Option<&'static str>,
        link: Option<String>,
        milestone: Option<String>,
        candidates: Vec<String>,
        notices: Vec<String>,
    }

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| i.to_string()).collect()
    }

    #[track_caller]
    fn assert_placed(outcome: &Outcome, reason: &str, items: &[&str]) {
        assert_eq!(outcome.reason, Some(reason), "{outcome:?}");
        assert_eq!(outcome.items, list(items), "{outcome:?}");
        assert!(outcome.candidates.is_empty(), "{outcome:?}");
    }

    #[track_caller]
    fn assert_unplaced(outcome: &Outcome, candidates: &[&str]) {
        assert_eq!(outcome.reason, None, "{outcome:?}");
        assert!(outcome.items.is_empty(), "{outcome:?}");
        assert_eq!(outcome.link, None, "{outcome:?}");
        assert_eq!(outcome.candidates, list(candidates), "{outcome:?}");
    }

    #[test]
    fn a_named_item_comes_first_and_is_taken_even_when_closed() {
        let got = Case::new("t1 todo PL-A2\nnew todo PL-A1")
            .origin("t1")
            .get();
        assert_placed(&got, "explicit", &["PL-A1"]);
        // The call wrote the link.
        assert_eq!(got.link, None);
        assert_eq!(got.milestone.as_deref(), Some("now"));
        assert!(got.notices.is_empty(), "{got:?}");

        let got = Case::new("new todo PL-AX").mode(AutoPlace::Off).get();
        assert_placed(&got, "explicit", &["PL-AX"]);
        assert_eq!(got.notices, ["closed PL-AX"]);
        // An explicit frozen item needs no word of its own.
        assert!(Case::new("new todo PL-AF").get().notices.is_empty());
    }

    #[test]
    fn the_open_items_of_an_ancestor_are_inherited_without_a_link() {
        for mode in [AutoPlace::Auto, AutoPlace::Suggest, AutoPlace::Off] {
            let got = Case::new("p todo PL-A1 PL-AX\n  c todo\n    new todo")
                .mode(mode)
                .get();
            assert_placed(&got, "inherited", &["PL-A1"]);
            assert_eq!(got.link, None, "{mode:?}");
            assert_eq!(got.milestone.as_deref(), Some("now"), "{mode:?}");
        }
        let got = Case::new("p todo PL-AF\n  new todo").get();
        assert_placed(&got, "inherited", &["PL-AF"]);
        assert_eq!(got.notices, ["frozen PL-AF"]);
    }

    #[test]
    fn closed_items_of_an_ancestor_are_not_inherited() {
        let got = Case::new("t1 todo PL-B1\np todo PL-AX\n  new todo")
            .origin("t1")
            .get();
        assert_placed(&got, "origin", &["PL-B1"]);
        assert_eq!(got.link.as_deref(), Some("PL-B1"));
    }

    #[test]
    fn the_origin_comes_before_the_session() {
        let got = Case::new("t1 todo PL-A2\nnew todo")
            .origin("t1")
            .scope(&["PL-B1"])
            .get();
        assert_placed(&got, "origin", &["PL-A2"]);
        assert_eq!(got.link.as_deref(), Some("PL-A2"));
        // An origin that inherits its item counts.
        let got = Case::new("p todo PL-A2\n  t1 todo\nnew todo")
            .origin("t1")
            .get();
        assert_placed(&got, "origin", &["PL-A2"]);
    }

    #[test]
    fn several_items_of_the_origin_are_narrowed() {
        for (tree, scope, expected) in [
            // The one in the scope.
            ("t1 todo PL-A1 PL-B1\nnew todo", &["PL-B1"][..], "PL-B1"),
            // The unfinished one.
            ("t1 done PL-A1 PL-A2\nt2 todo PL-A2\nnew todo", &[], "PL-A2"),
            // Of one plan, the first.
            ("t1 todo PL-A2 PL-A1\nnew todo", &[], "PL-A1"),
            // A filter that would leave nothing is not used.
            ("t1 todo PL-A1 PL-A2\nnew todo", &["PL-B1"], "PL-A1"),
            ("t1 done PL-A1 PL-A2\nnew todo", &[], "PL-A1"),
        ] {
            let got = Case::new(tree).origin("t1").scope(scope).get();
            assert_placed(&got, "origin", &[expected]);
        }
        let mut ordered = Case::new("t1 todo PL-1 PL-2\nnew todo").origin("t1");
        ordered.docs = vec![plan(
            "o",
            "O",
            &["PL-1 One | order=2", "PL-2 Two | order=1"],
        )];
        assert_placed(&ordered.get(), "origin", &["PL-2"]);
    }

    /// Two plans are left: nothing is written, and the session does not decide.
    #[test]
    fn items_of_two_plans_are_left_to_the_caller() {
        let got = Case::new("t1 todo PL-A1 PL-B1\nnew todo")
            .origin("t1")
            .scope(&["PL-A2"])
            .get();
        assert_unplaced(&got, &["PL-A1 origin", "PL-B1 origin"]);
    }

    #[test]
    fn a_closed_or_frozen_item_of_the_origin_is_not_taken() {
        let got = Case::new("t1 todo PL-AX\nnew todo #bug").origin("t1").get();
        assert_unplaced(&got, &["PL-A1 next_in_plan", "PL-B1 next_in_plan"]);

        for labels in ["#bug", "#rework"] {
            let tree = format!("t1 todo PL-AF\nnew todo {labels}");
            let got = Case::new(&tree).origin("t1").get();
            assert_placed(&got, "origin", &["PL-AF"]);
            assert_eq!(got.notices, ["frozen PL-AF"], "{labels}");
        }
        for labels in ["", "#review-followup", "#bug #mainline"] {
            let tree = format!("t1 todo PL-AF\nnew todo {labels}");
            let got = Case::new(&tree).origin("t1").get();
            assert_unplaced(
                &got,
                &["PL-AF frozen", "PL-A1 next_in_plan", "PL-B1 next_in_plan"],
            );
        }
    }

    #[test]
    fn the_session_scope_decides_only_when_it_has_one_open_item() {
        let got = Case::new("new todo").scope(&["PL-A2"]).get();
        assert_placed(&got, "session", &["PL-A2"]);
        assert_eq!(got.link.as_deref(), Some("PL-A2"));
        // A closed item of the scope does not count.
        let got = Case::new("new todo").scope(&["PL-A2", "PL-AX"]).get();
        assert_placed(&got, "session", &["PL-A2"]);

        for scope in [&[][..], &["PL-A1", "PL-A2"], &["PL-AX"]] {
            let got = Case::new("new todo").scope(scope).get();
            assert_unplaced(&got, &["PL-A1 next_in_plan", "PL-B1 next_in_plan"]);
        }
        let got = Case::new("new todo").scope(&["PL-AF"]).get();
        assert_eq!(got.candidates[0], "PL-AF frozen", "{got:?}");
        assert_placed(
            &Case::new("new todo #bug").scope(&["PL-AF"]).get(),
            "session",
            &["PL-AF"],
        );
    }

    #[test]
    fn suggest_names_the_decided_item_first_and_off_looks_at_neither() {
        let got = Case::new("t1 todo PL-B1\nnew todo")
            .origin("t1")
            .mode(AutoPlace::Suggest)
            .milestone("now")
            .get();
        // The first item of each plan is already among them.
        assert_unplaced(&got, &["PL-B1 origin", "PL-A1 same_milestone"]);
        assert_eq!(got.milestone, None);

        let got = Case::new("new todo")
            .scope(&["PL-A2"])
            .mode(AutoPlace::Suggest)
            .get();
        assert_eq!(got.candidates[0], "PL-A2 session", "{got:?}");

        assert_eq!(
            Case::new("t1 todo PL-B1\nnew todo")
                .origin("t1")
                .scope(&["PL-A2"])
                .mode(AutoPlace::Off)
                .run(),
            None
        );
    }

    #[test]
    fn candidates_are_collected_in_order_without_repeats_and_closed_items() {
        let tree = "t1 todo FR-1 PL-A2\nt2 todo FR-1 PL-AX\nt3 todo FR-1:executes PL-B1\n\
                    new todo FR-1";
        // `PL-A2` is also the next of no plan, `PL-A1` both of the milestone
        // and the first of plan `a`.
        let got = Case::new(tree).milestone("now").get();
        assert_unplaced(
            &got,
            &[
                "PL-A2 same_requirement",
                "PL-A1 same_milestone",
                "PL-B1 next_in_plan",
            ],
        );
    }

    /// SPEC-RMAP-005 candidates (2): only an item that takes this kind of task.
    #[test]
    fn a_frozen_item_of_the_same_requirement_is_offered_for_bugs_and_rework_only() {
        let tree = "t1 todo FR-1 PL-AF\nt2 todo FR-1 PL-A2\n";
        for labels in ["", "#review-followup", "#bug #mainline"] {
            let got = Case::new(&format!("{tree}new todo FR-1 {labels}")).get();
            assert_unplaced(
                &got,
                &[
                    "PL-A2 same_requirement",
                    "PL-A1 next_in_plan",
                    "PL-B1 next_in_plan",
                ],
            );
        }
        for labels in ["#bug", "#rework"] {
            let got = Case::new(&format!("{tree}new todo FR-1 {labels}")).get();
            assert_unplaced(
                &got,
                &[
                    "PL-A2 same_requirement",
                    "PL-AF same_requirement",
                    "PL-A1 next_in_plan",
                ],
            );
        }
    }

    /// SPEC-RMAP-005 candidates (3) and (4) too offer only what the task may
    /// join (R-057).
    #[test]
    fn a_frozen_item_of_the_milestone_is_offered_for_bugs_and_rework_only() {
        for labels in ["", "#bug #mainline"] {
            let got = Case::new(&format!("new todo {labels}"))
                .milestone("ice")
                .get();
            assert_unplaced(&got, &["PL-A1 next_in_plan", "PL-B1 next_in_plan"]);
        }
        let got = Case::new("new todo #bug").milestone("ice").get();
        assert_unplaced(
            &got,
            &[
                "PL-AF same_milestone",
                "PL-A1 next_in_plan",
                "PL-B1 next_in_plan",
            ],
        );
    }

    #[test]
    fn the_next_item_of_a_plan_is_the_first_one_the_task_may_join() {
        let cold_first = || {
            vec![plan(
                "c",
                "C",
                &["PL-C1 Cold | milestone=ice", "PL-C2 Warm"],
            )]
        };
        let mut improvement = Case::new("new todo");
        improvement.docs = cold_first();
        assert_unplaced(&improvement.get(), &["PL-C2 next_in_plan"]);

        let mut bug = Case::new("new todo #bug");
        bug.docs = cold_first();
        assert_unplaced(&bug.get(), &["PL-C1 next_in_plan"]);
    }

    #[test]
    fn a_task_the_link_write_failed_for_passes_no_item_on() {
        let tree_text = "p todo\n  c todo\nfound todo";
        let road = roadmap(&docs(), MILESTONES, tree_text);
        let tree = tasks(tree_text);
        let item = road.items.iter().position(|i| i.id == "PL-A2").unwrap();
        let mut placer = Placer::new(&road, &tree, AutoPlace::Auto, [item].into());
        let new = |id, origin| NewTask {
            id,
            origin,
            links: &[],
            milestone: None,
        };
        assert_eq!(placer.place(&new("p", None)).unwrap().link, Some(item));
        placer.not_linked("p");
        // The child is placed on its own, not as if its parent were there.
        let child = placer.place(&new("c", None)).unwrap();
        assert_eq!(child.reason, Some(Reason::Session));
    }

    #[test]
    fn tasks_off_the_roadmap_and_skipped_ones_are_left_alone() {
        for tree in [
            "new todo #no-roadmap",
            "p todo #no-roadmap\n  new todo",
            "new todo FR-1:executes",
            "new skipped",
        ] {
            assert_eq!(Case::new(tree).scope(&["PL-A2"]).run(), None, "{tree}");
        }
        // Not only a test run.
        assert!(Case::new("new todo FR-1:executes FR-2").run().is_some());
    }

    #[test]
    fn the_milestone_of_the_first_item_with_one_is_given() {
        let got = Case::new("new todo PL-B1 PL-A2 PL-A1").get();
        assert_eq!(got.milestone.as_deref(), Some("now"), "{got:?}");

        let got = Case::new("new todo PL-A1").milestone("v9").get();
        assert_eq!(got.milestone, None);
        assert_eq!(got.notices, ["differs v9 now"]);

        let got = Case::new("new todo PL-A1").milestone("now").get();
        assert!(got.milestone.is_none() && got.notices.is_empty(), "{got:?}");
        assert_eq!(Case::new("new todo PL-A2").get().milestone, None);
    }

    /// Without an active plan only what the call, the parent or the origin
    /// ties to an item counts.
    #[test]
    fn a_finished_plan_takes_nothing_from_the_session() {
        let done = "t1 done FR-1 PL-B1\nnew todo FR-1";
        let mut case = Case::new(done).scope(&["PL-B1"]);
        case.docs = vec![plan("b", "B", &["PL-B1 Bee"])];
        assert_unplaced(&case.get(), &[]);
        assert_placed(&case.origin("t1").get(), "origin", &["PL-B1"]);
    }

    /// One roadmap serves every task of a call: what was placed is inherited
    /// by its children and passed on to the tasks found while doing it.
    #[test]
    fn a_later_task_sees_where_an_earlier_one_was_put() {
        let tree_text = "p todo\n  c todo\nfound todo";
        let road = roadmap(&docs(), MILESTONES, tree_text);
        let tree = tasks(tree_text);
        let item = road.items.iter().position(|i| i.id == "PL-A2").unwrap();
        let mut placer = Placer::new(&road, &tree, AutoPlace::Auto, [item].into());
        let new = |id, origin| NewTask {
            id,
            origin,
            links: &[],
            milestone: None,
        };
        let parent = placer.place(&new("p", None)).unwrap();
        assert_eq!(parent.reason, Some(Reason::Session));
        let child = placer.place(&new("c", None)).unwrap();
        assert_eq!(
            (child.reason, child.items),
            (Some(Reason::Inherited), vec![item])
        );
        let found = placer.place(&new("found", Some("c"))).unwrap();
        assert_eq!(
            (found.reason, found.link),
            (Some(Reason::Origin), Some(item))
        );
    }
}
