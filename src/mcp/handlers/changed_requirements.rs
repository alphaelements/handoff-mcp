//! What a task that is being started should know: something it was written for
//! has changed since (SPEC-SUS-003).

use std::collections::BTreeSet;
use std::path::Path;

use super::get_task::task_view;
use crate::storage::tasks::{find_task_dir_by_id, read_task};
use crate::trace::Suspect;

/// How many clear targets a message spells out.
const TARGETS_MAX: usize = 5;

/// The `targets` argument that removes exactly the marks of `suspects`; `None`
/// when none of them can be removed that way.
pub(super) fn clear_targets(suspects: &[Suspect]) -> Option<String> {
    let targets: Vec<String> = suspects
        .iter()
        .filter_map(Suspect::clear_target)
        .map(|target| target.to_string())
        .collect();
    let shown = targets.len().min(TARGETS_MAX);
    let more = match targets.len() - shown {
        0 => String::new(),
        n => format!(" (and {n} more: handoff_trace_suspect(include_informational=true))"),
    };
    (shown > 0).then(|| format!("targets=[{}]{more}", targets[..shown].join(", ")))
}

/// The line for the reply that starts `task_id`, if something changed under
/// it. The marks stay: a task given back halfway may hold work done to the old
/// text, which nobody would hear of again.
pub(super) fn notice(handoff: &Path, task_id: &str) -> Option<String> {
    let dir = find_task_dir_by_id(&handoff.join("tasks"), task_id).ok()??;
    let (task, _) = read_task(&dir).ok()??;
    let suspects = task_view(handoff, task_id, &task.links()).ok()??.suspects;
    if suspects.is_empty() {
        return None;
    }
    let changed: BTreeSet<&str> = suspects
        .iter()
        .map(|s| s.upstream.as_deref().unwrap_or(&s.item))
        .collect();
    let changed: Vec<&str> = changed.into_iter().collect();
    let how = clear_targets(&suspects).map_or(String::new(), |targets| {
        format!(
            " Then remove the marks: handoff_trace_suspect(action=\"clear\", {targets}, \
             reason=\"...\")."
        )
    });
    Some(format!(
        "Info [REQUIREMENT_CHANGED]: {} changed after the work of task {task_id} was written. \
         Read the present text and correct the task if it differs.{how}",
        changed.join(", ")
    ))
}
