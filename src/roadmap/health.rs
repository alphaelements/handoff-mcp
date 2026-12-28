//! What is missing from the roadmap (SPEC-RMAP-006). Pure: it judges an
//! already built [`Roadmap`], so that `trace_lint`, `load_context`,
//! `save_context`, the document and task tools and `handoff_roadmap status`
//! report the same tasks.

use std::collections::{BTreeMap, HashSet};

use super::next::{IssueSettings, Placement};
use super::{OffRoadmap, Roadmap, RoadmapTask, TaskKind};
use crate::context::next_step::natural_order;

/// The only status a task waits for triage in: once it is started, blocked or
/// finished, something else says where it stands.
const WAITING_STATUS: &str = "todo";

fn has_active_plan(roadmap: &Roadmap) -> bool {
    roadmap.active_plans().next().is_some()
}

/// The first open item that holds `task`, in the order of the plans.
fn front_open_item(roadmap: &Roadmap, task: &RoadmapTask) -> Option<usize> {
    task.items.iter().copied().find(|&i| roadmap.items[i].open)
}

/// The unfinished tasks no open item holds, with the reason, in natural id
/// order. Empty without an active plan: there is nothing to be missing from.
pub fn off_roadmap_tasks(roadmap: &Roadmap) -> Vec<(&RoadmapTask, OffRoadmap)> {
    if !has_active_plan(roadmap) {
        return Vec::new();
    }
    let mut missing: Vec<(&RoadmapTask, OffRoadmap)> = roadmap
        .tasks
        .iter()
        .filter_map(|task| Some((task, roadmap.off_roadmap(task)?)))
        .collect();
    missing.sort_by(|(a, _), (b, _)| natural_order(&a.id, &b.id).then_with(|| a.id.cmp(&b.id)));
    missing
}

/// The bugs and improvements that wait for the user to sort them out: `todo`
/// ones labelled `triage` that the plan asks about, and those no open item
/// holds. `settings` is per index into [`Roadmap::plans`]; a plan that is not
/// named has the built-in ones. Zero without an active plan.
pub fn triage_count(roadmap: &Roadmap, settings: &BTreeMap<usize, IssueSettings>) -> usize {
    if !has_active_plan(roadmap) {
        return 0;
    }
    roadmap
        .tasks
        .iter()
        .filter(|task| task.counts() && task.triage && task.status == WAITING_STATUS)
        .filter(|task| matches!(task.kind, TaskKind::Bug | TaskKind::Improvement))
        .filter(|task| {
            front_open_item(roadmap, task).is_none_or(|item| {
                let plan = roadmap.items[item].plan;
                let settings = settings.get(&plan).copied().unwrap_or_default();
                settings.placement(task.kind) == Some(Placement::Ask)
            })
        })
        .count()
}

/// The unfinished tasks that an open item held in `before` and none holds in
/// `after`, in natural id order. A task that stops counting in `after` (done,
/// skipped, kept off on purpose, or a parent now) is not one of them.
pub fn detached(before: &Roadmap, after: &Roadmap) -> Vec<String> {
    let unfinished = |task: &RoadmapTask| task.counts() && !task.is_done();
    let still_fine: HashSet<&str> = after
        .tasks
        .iter()
        .filter(|task| !unfinished(task) || front_open_item(after, task).is_some())
        .map(|task| task.id.as_str())
        .collect();
    let mut ids: Vec<String> = before
        .tasks
        .iter()
        .filter(|task| unfinished(task) && front_open_item(before, task).is_some())
        .filter(|task| !still_fine.contains(task.id.as_str()))
        .map(|task| task.id.clone())
        .collect();
    ids.sort_by(|a, b| natural_order(a, b).then_with(|| a.cmp(b)));
    ids
}

#[cfg(test)]
mod tests {
    use super::super::fixture::*;
    use super::super::next::Placement;
    use super::*;
    use crate::storage::docs::DocMetadata;

    fn docs() -> Vec<DocMetadata> {
        vec![plan(
            "p",
            "Plan",
            &["PL-001 Old | milestone=old", "PL-002 Two", "PL-003 Three"],
        )]
    }

    fn build(tree: &str) -> Roadmap {
        roadmap(&docs(), &[("old", "released")], tree)
    }

    fn off(roadmap: &Roadmap) -> Vec<(&str, &'static str)> {
        off_roadmap_tasks(roadmap)
            .into_iter()
            .map(|(task, why)| (task.id.as_str(), why.as_str()))
            .collect()
    }

    #[test]
    fn missing_tasks_are_listed_in_natural_order_with_their_reason() {
        let r = build(
            "
t10 todo
t2 todo FR-001
t3 todo PL-001
t4 todo PL-404
t5 todo PL-002
t6 done
t7 todo #no-roadmap
t8 todo FR-001:executes
t9 todo
  t9.1 todo PL-002",
        );
        assert_eq!(
            off(&r),
            [
                ("t2", "unlinked"),
                ("t3", "closed_item"),
                ("t4", "dangling"),
                ("t10", "unlinked"),
            ]
        );
    }

    #[test]
    fn nothing_is_missing_without_an_active_plan() {
        // No plan at all, only a closed item, and every item finished.
        for r in [
            roadmap(&[], &[], "t1 todo"),
            roadmap(
                &[plan("p", "P", &["PL-001 One | milestone=old"])],
                &[("old", "released")],
                "t1 todo\nt2 todo PL-001 #triage #review-followup",
            ),
            roadmap(
                &[plan("p", "P", &["PL-001 One"])],
                &[],
                "t1 todo\nt2 done PL-001\nt3 todo #triage #review-followup",
            ),
        ] {
            assert!(off_roadmap_tasks(&r).is_empty());
            assert_eq!(triage_count(&r, &BTreeMap::new()), 0);
        }
    }

    #[test]
    fn triage_counts_what_next_would_hold_back_and_unplaced_triage_tasks() {
        let r = build(
            "
t1 todo PL-002 #review-followup #triage
t2 todo PL-002 #bug #triage
t3 todo PL-002 #review-followup
t4 done PL-002 #review-followup #triage
t5 todo #review-followup #triage
t6 todo PL-002 #mainline #triage
t7 todo PL-002 #review-followup #triage #no-roadmap
t8 in_progress PL-002 #review-followup #triage",
        );
        // By default only improvements are asked about.
        assert_eq!(triage_count(&r, &BTreeMap::new()), 2);
        let ask_bugs = BTreeMap::from([(
            0,
            IssueSettings {
                bugs: Placement::Ask,
                improvements: Placement::Parallel,
            },
        )]);
        // t2 is now asked about, t1 no longer; t5 is on no plan.
        assert_eq!(triage_count(&r, &ask_bugs), 2);
        let ask_nothing = BTreeMap::from([(
            0,
            IssueSettings {
                bugs: Placement::Parallel,
                improvements: Placement::First,
            },
        )]);
        assert_eq!(triage_count(&r, &ask_nothing), 1);
    }

    #[test]
    fn a_task_is_detached_when_no_open_item_holds_it_any_more() {
        let before = build(
            "
t1 todo PL-002
t2 todo PL-002 PL-003
t3 todo PL-002
t4 done PL-002
t5 todo
t10 todo PL-003
t11 todo PL-002",
        );
        let after = build(
            "
t1 todo
t2 todo PL-003
t3 todo PL-001
t4 done
t5 todo
t10 todo PL-404
t11 done",
        );
        assert_eq!(detached(&before, &after), ["t1", "t3", "t10"]);
        assert!(detached(&after, &after).is_empty());
        // The last plan is gone: every task it held is detached.
        let none = roadmap(&[], &[], "t1 todo PL-002");
        assert_eq!(detached(&before, &none), ["t1", "t2", "t3", "t10", "t11"]);
    }

    #[test]
    fn a_task_that_no_longer_counts_is_not_detached() {
        let before = build("t1 todo PL-002\nt2 todo PL-002\nt3 todo PL-002");
        let after = build(
            "
t1 skipped
t2 todo #no-roadmap
t3 todo
  t3.1 todo PL-002",
        );
        assert!(detached(&before, &after).is_empty());
    }
}
