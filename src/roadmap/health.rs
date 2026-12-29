//! What is missing from the roadmap (SPEC-RMAP-006). Pure: it judges an
//! already built [`Roadmap`], so that `trace_lint`, `load_context`,
//! `save_context`, the document and task tools and `handoff_roadmap status`
//! report the same tasks.

use std::collections::HashSet;

use super::{OffRoadmap, Roadmap, RoadmapTask};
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
/// order. Without an active plan only the put-off ones
/// ([`RoadmapTask::is_put_off`]) are listed: other work has nothing to be
/// missing from, but what was put off must not fall silent when the last plan
/// is finished or closed (FR-RMAP-011).
pub fn off_roadmap_tasks(roadmap: &Roadmap) -> Vec<(&RoadmapTask, OffRoadmap)> {
    let active = has_active_plan(roadmap);
    let mut missing: Vec<(&RoadmapTask, OffRoadmap)> = roadmap
        .tasks
        .iter()
        .filter(|task| active || task.is_put_off())
        .filter_map(|task| Some((task, roadmap.off_roadmap(task)?)))
        .collect();
    missing.sort_by(|(a, _), (b, _)| natural_order(&a.id, &b.id).then_with(|| a.id.cmp(&b.id)));
    missing
}

/// The bugs and improvements that wait for the user to sort them out
/// ([`RoadmapTask::awaits_triage`]) and are still `todo`, on a plan, off it or
/// kept off it.
pub fn triage_count(roadmap: &Roadmap) -> usize {
    roadmap
        .tasks
        .iter()
        .filter(|task| task.is_put_off() && task.awaits_triage && task.status == WAITING_STATUS)
        .count()
}

/// The put-off bugs and improvements that no run over the open items reaches,
/// in natural id order. `next` lists them whatever its scope is (FR-RMAP-011).
pub fn stranded_issues(roadmap: &Roadmap) -> Vec<(&RoadmapTask, OffRoadmap)> {
    let mut stranded = off_roadmap_tasks(roadmap);
    stranded.retain(|(task, _)| task.awaits_triage);
    stranded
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
    fn nothing_but_put_off_work_is_missing_without_an_active_plan() {
        // No plan at all, only a closed item, and every item finished.
        for r in [
            roadmap(&[], &[], "t1 todo"),
            roadmap(
                &[plan("p", "P", &["PL-001 One | milestone=old"])],
                &[("old", "released")],
                "t1 todo\nt2 todo PL-001 #review-followup",
            ),
            roadmap(
                &[plan("p", "P", &["PL-001 One"])],
                &[],
                "t1 todo\nt2 done PL-001\nt3 todo #review-followup",
            ),
        ] {
            assert!(off_roadmap_tasks(&r).is_empty());
            assert_eq!(triage_count(&r), 0);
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
t8 in_progress PL-002 #review-followup #triage
t9 todo PL-002 #rework #bug #triage
t10 todo PL-002 #triage",
        );
        // t1, t2 and t5: whatever their plan says about their kind. And t7:
        // `no-roadmap` does not take a put-off issue out of the count.
        assert_eq!(triage_count(&r), 4);
    }

    /// FR-RMAP-011: a put-off issue that is on no open plan item is told of,
    /// and so is one that `no-roadmap` keeps off, wherever it is linked.
    #[test]
    fn a_put_off_task_no_run_would_reach_is_missing() {
        let r = build(
            "
t1 todo #bug #triage
t2 todo PL-001 #bug #triage
t3 todo PL-002 #bug #triage #no-roadmap
t4 todo #triage #no-roadmap
t5 todo PL-002 #bug #triage
t6 done #bug #triage #no-roadmap
t7 skipped #bug #triage
t8 todo PL-002 #no-roadmap
t9 todo #bug #no-roadmap
  t9.1 todo PL-002 #bug #triage
t10 todo FR-001:executes #bug #triage",
        );
        assert_eq!(
            off(&r),
            [
                ("t1", "unlinked"),
                ("t2", "closed_item"),
                ("t3", "no_roadmap"),
                ("t4", "no_roadmap"),
                ("t9.1", "no_roadmap"),
                ("t10", "unlinked"),
            ]
        );
    }

    /// The last plan finishing or closing must not silence the put-off issues
    /// that are left; other tasks are told of only while a plan is active.
    #[test]
    fn a_put_off_task_is_missing_without_an_active_plan_too() {
        let r = roadmap(
            &[plan("p", "P", &["PL-001 One | milestone=old"])],
            &[("old", "released")],
            "t1 todo\nt2 todo PL-001 #bug #triage\nt3 todo #triage\nt4 todo PL-001",
        );
        assert_eq!(off(&r), [("t2", "closed_item"), ("t3", "unlinked")]);
        assert_eq!(triage_count(&r), 1);
    }

    #[test]
    fn stranded_issues_are_the_put_off_bugs_and_improvements_no_run_reaches() {
        let r = build(
            "
t1 todo #bug #triage
t2 todo PL-001 #review-followup #triage
t3 blocked PL-002 #bug #triage #no-roadmap
t4 todo #triage
t5 todo #bug
t6 todo PL-002 #bug #triage",
        );
        let ids: Vec<&str> = stranded_issues(&r)
            .into_iter()
            .map(|(task, _)| task.id.as_str())
            .collect();
        assert_eq!(ids, ["t1", "t2", "t3"]);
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
