//! FR-V0512-003: the single derivation of a requirement's `dev_stage` from
//! the tasks linked to it. Every consumer (propagation on each write path,
//! drift detection, repair) goes through here so they cannot disagree.
//!
//! Only non-`skipped` tasks whose link to *that* requirement has role
//! `implements` (or no role, the pre-role link format) count. All of them
//! `done`/`review` gives `implemented`, all `todo`/`blocked` gives
//! `not_started`, anything else gives `in_progress`. With no counting task
//! the recorded value stands.

use std::collections::{BTreeSet, HashMap};

use crate::storage::docs::{DocMetadata, SubItem};
use crate::storage::tasks::TaskLink;

/// What the derivation needs to know about one task.
#[derive(Debug, Clone)]
pub(crate) struct LinkedTask {
    pub(crate) status: String,
    pub(crate) task_links: Vec<TaskLink>,
}

/// Which documents define each requirement stable_id. It decides how a
/// `TaskLink` is matched, identically for propagation, lint and repair: a
/// stable_id defined once is matched by id whatever the link targets (a moved
/// item keeps working); one defined in several documents is matched only in the
/// document the link targets, and a link targeting none of them is left alone.
#[derive(Debug, Default)]
pub(crate) struct RequirementOwners(HashMap<String, BTreeSet<String>>);

impl RequirementOwners {
    pub(crate) fn from_docs(docs: &[DocMetadata]) -> Self {
        let mut owners: HashMap<String, BTreeSet<String>> = HashMap::new();
        for doc in docs {
            let subs = doc
                .verification
                .iter()
                .flat_map(|v| &v.items)
                .flat_map(|i| &i.sub_items);
            for stable_id in subs.filter_map(|s| s.stable_id.as_ref()) {
                owners
                    .entry(stable_id.clone())
                    .or_default()
                    .insert(doc.id.clone());
            }
        }
        Self(owners)
    }

    /// The document a link must target to count for `stable_id`'s item in
    /// `doc_id`; `None` when any target counts.
    pub(crate) fn scope<'a>(&self, stable_id: &str, doc_id: &'a str) -> Option<&'a str> {
        self.duplicates(stable_id).map(|_| doc_id)
    }

    /// The documents defining `stable_id`, when there are several.
    pub(crate) fn duplicates(&self, stable_id: &str) -> Option<&BTreeSet<String>> {
        self.0.get(stable_id).filter(|docs| docs.len() > 1)
    }

    pub(crate) fn is_defined(&self, stable_id: &str) -> bool {
        self.0.contains_key(stable_id)
    }

    /// Whether a link to `stable_id` targeting `target` counts for no item.
    pub(crate) fn is_orphan_target(&self, stable_id: &str, target: &str) -> bool {
        self.duplicates(stable_id)
            .is_some_and(|docs| !docs.contains(target))
    }
}

/// Whether `link` is a requirement link to `stable_id` within `scope`
/// ([`RequirementOwners::scope`]).
pub(crate) fn link_counts(link: &TaskLink, stable_id: &str, scope: Option<&str>) -> bool {
    link.link_type == "requirement"
        && link.label.as_deref() == Some(stable_id)
        && scope.is_none_or(|doc_id| link.target == doc_id)
}

/// The `dev_stage` that `tasks` imply for `stable_id`, or `None` when none of
/// them counts.
pub(crate) fn derive_dev_stage<'a>(
    stable_id: &str,
    scope: Option<&str>,
    tasks: impl IntoIterator<Item = &'a LinkedTask>,
) -> Option<&'static str> {
    let mut stages = tasks
        .into_iter()
        .filter(|task| implements(task, stable_id, scope))
        .filter_map(|task| stage_of_status(&task.status));
    let first = stages.next()?;
    Some(stages.fold(
        first,
        |acc, stage| {
            if acc == stage {
                acc
            } else {
                IN_PROGRESS
            }
        },
    ))
}

/// Whether the tasks decide `sub`'s `dev_stage` at all: not for a verification
/// (`check`) item, nor for one manually set to `tested` / `verified`.
pub(crate) fn follows_tasks(sub: &SubItem) -> bool {
    sub.category != "check" && !matches!(recorded_dev_stage(sub), "tested" | "verified")
}

/// The value `sub`'s `dev_stage` has to be changed to, or `None` to leave it
/// alone: a verification (`check`) item and a manually set `tested` /
/// `verified` are never changed, nor is an item without a counting task or
/// one already at the derived value.
pub(crate) fn dev_stage_change<'a>(
    sub: &SubItem,
    scope: Option<&str>,
    tasks: impl IntoIterator<Item = &'a LinkedTask>,
) -> Option<&'static str> {
    if !follows_tasks(sub) {
        return None;
    }
    let current = recorded_dev_stage(sub);
    derive_dev_stage(sub.stable_id.as_deref()?, scope, tasks).filter(|derived| *derived != current)
}

/// The stage `sub` records; an unset value means `not_started`.
pub(crate) fn recorded_dev_stage(sub: &SubItem) -> &str {
    sub.dev_stage.as_deref().unwrap_or(NOT_STARTED)
}

const NOT_STARTED: &str = "not_started";
const IN_PROGRESS: &str = "in_progress";
pub(crate) const IMPLEMENTED: &str = "implemented";

fn implements(task: &LinkedTask, stable_id: &str, scope: Option<&str>) -> bool {
    task.task_links.iter().any(|link| {
        link_counts(link, stable_id, scope)
            && matches!(link.role.as_deref(), None | Some("implements"))
    })
}

/// `None` for `skipped` (and any status this binary does not know): such a
/// task says nothing about the requirement's progress.
fn stage_of_status(status: &str) -> Option<&'static str> {
    match status {
        "todo" | "blocked" => Some(NOT_STARTED),
        "in_progress" => Some(IN_PROGRESS),
        "review" | "done" => Some(IMPLEMENTED),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQ: &str = "REQ-1";

    fn task(status: &str, role: Option<&str>) -> LinkedTask {
        task_linking(status, REQ, role)
    }

    fn task_linking(status: &str, stable_id: &str, role: Option<&str>) -> LinkedTask {
        LinkedTask {
            status: status.to_string(),
            task_links: vec![TaskLink {
                target: "doc-1".to_string(),
                link_type: "requirement".to_string(),
                label: Some(stable_id.to_string()),
                role: role.map(str::to_string),
                ..Default::default()
            }],
        }
    }

    fn sub(dev_stage: Option<&str>) -> SubItem {
        SubItem {
            stable_id: Some(REQ.to_string()),
            dev_stage: dev_stage.map(str::to_string),
            ..Default::default()
        }
    }

    fn derive(tasks: &[LinkedTask]) -> Option<&'static str> {
        derive_dev_stage(REQ, None, tasks)
    }

    #[test]
    fn ac1_executes_task_does_not_count() {
        let tasks = [
            task("done", Some("implements")),
            task("todo", Some("executes")),
        ];
        assert_eq!(derive(&tasks), Some("implemented"));
    }

    #[test]
    fn ac2_done_executes_task_does_not_complete_an_in_progress_requirement() {
        let tasks = [
            task("in_progress", Some("implements")),
            task("done", Some("executes")),
        ];
        assert_eq!(derive(&tasks), Some("in_progress"));
    }

    #[test]
    fn ac3_a_link_without_role_counts_as_implements() {
        assert_eq!(derive(&[task("done", None)]), Some("implemented"));
    }

    #[test]
    fn ac4_done_and_todo_is_in_progress() {
        let tasks = [task("done", None), task("todo", None)];
        assert_eq!(derive(&tasks), Some("in_progress"));
    }

    #[test]
    fn ac5_only_unstarted_tasks_move_an_implemented_requirement_back() {
        let tasks = [task("todo", None), task("blocked", None)];
        assert_eq!(derive(&tasks), Some("not_started"));
        assert_eq!(
            dev_stage_change(&sub(Some("implemented")), None, &tasks),
            Some("not_started")
        );
    }

    #[test]
    fn ac6_done_and_review_are_implemented() {
        let tasks = [task("done", None), task("review", None)];
        assert_eq!(derive(&tasks), Some("implemented"));
    }

    #[test]
    fn a_single_in_progress_task_is_in_progress() {
        assert_eq!(derive(&[task("in_progress", None)]), Some("in_progress"));
    }

    #[test]
    fn skipped_tasks_do_not_count() {
        let tasks = [task("done", None), task("skipped", None)];
        assert_eq!(derive(&tasks), Some("implemented"));
        assert_eq!(derive(&[task("skipped", None)]), None);
    }

    #[test]
    fn the_role_is_read_from_the_link_to_that_requirement() {
        // "executes" for REQ-1 while implementing another requirement.
        let mut both = task("done", Some("executes"));
        both.task_links
            .extend(task_linking("done", "REQ-2", Some("implements")).task_links);
        assert_eq!(derive_dev_stage("REQ-1", None, [&both]), None);
        assert_eq!(
            derive_dev_stage("REQ-2", None, [&both]),
            Some("implemented")
        );
    }

    #[test]
    fn a_task_without_a_link_to_the_requirement_does_not_count() {
        assert_eq!(derive(&[task_linking("done", "REQ-2", None)]), None);
    }

    #[test]
    fn no_counting_task_leaves_the_value_alone() {
        assert_eq!(derive(&[]), None);
        assert_eq!(dev_stage_change(&sub(Some("implemented")), None, []), None);
    }

    #[test]
    fn manual_stages_are_never_changed() {
        let tasks = [task("todo", None)];
        assert_eq!(dev_stage_change(&sub(Some("tested")), None, &tasks), None);
        assert_eq!(dev_stage_change(&sub(Some("verified")), None, &tasks), None);
    }

    #[test]
    fn verification_items_are_never_changed() {
        let mut check = sub(Some("not_started"));
        check.category = "check".to_string();
        assert_eq!(dev_stage_change(&check, None, &[task("done", None)]), None);
    }

    #[test]
    fn an_unset_value_equals_not_started() {
        assert_eq!(
            dev_stage_change(&sub(None), None, &[task("todo", None)]),
            None
        );
        assert_eq!(
            dev_stage_change(&sub(None), None, &[task("done", None)]),
            Some("implemented")
        );
    }
}
