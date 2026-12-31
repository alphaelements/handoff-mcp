//! `handoff_trace_tasks(mode: "propose")` (SPEC-PLN-008): what somebody needs to
//! write good tasks for requirements. Nothing is created: which requirements
//! make one deliverable is for the reader to decide.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use serde_json::{json, Value};

use super::trace::LoadedTrace;
use super::trace_lint::{collect_item_bodies, layer_prefix_table};
use crate::storage::docs::model::SubItem;
use crate::storage::docs::DocMetadata;
use crate::storage::tasks::TaskData;
use crate::trace::TraceGraph;

/// How many items one answer describes.
const ITEM_MAX: usize = 20;
/// How many characters of a statement are given.
const STATEMENT_MAX: usize = 600;
/// How many similar tasks are named per item.
const SIMILAR_MAX: usize = 3;
/// Word overlap of two titles from which a task is called similar.
const SIMILAR_MIN: f64 = 0.3;

const GUIDE: &str = "Write the tasks yourself; nothing was created. Make one task per deliverable \
that can be reviewed on its own, and let it carry out every requirement it completes: neither one \
task per requirement nor one for everything. Read the code at impl_refs and scope_paths first, and \
use a task of similar_tasks instead of making it twice. Give every task: title (what is there when \
it is done), notes (purpose, approach, what to watch out for), done_criteria (what can be checked, \
tests included), scope_paths, schedule.estimate_hours, dependencies, requirement_ids, and \
plan_items. An automated test needs no task of its own: name it at the verifying item. Collect \
what has to be checked by hand in one task that is linked with requirement_roles \
{\"<id>\": \"executes\"}. For material with a mock, add one task that takes the golden screenshot \
and compares the screen with it (labels vrt and gui-verification). Create them with handoff_update_task.";

pub(super) struct Target<'a> {
    pub(super) id: &'a str,
    pub(super) role: &'static str,
}

/// `text` cut to `max` characters, with a mark when something is left out.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

fn similar_tasks(title: &str, loaded: &LoadedTrace) -> Vec<Value> {
    let status_of = |task: &TaskData| loaded.trace_input.task_status.get(&task.id);
    let mut found: Vec<(f64, &TaskData)> = loaded
        .tasks
        .iter()
        .filter(|task| status_of(task).is_none_or(|status| status != "skipped"))
        .map(|task| (lexsim::jaccard(title, &task.title), task))
        .filter(|(score, _)| *score >= SIMILAR_MIN)
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    found
        .into_iter()
        .take(SIMILAR_MAX)
        .map(|(_, task)| json!({ "id": task.id, "title": task.title, "status": status_of(task) }))
        .collect()
}

pub(super) fn propose(
    handoff: &Path,
    loaded: &LoadedTrace,
    graph: &TraceGraph,
    targets: &[Target<'_>],
    limit: usize,
) -> Result<Value> {
    let bodies = collect_item_bodies(handoff, &loaded.docs, &layer_prefix_table(handoff)?)?;
    let mut subs: HashMap<&str, (&DocMetadata, &SubItem)> = HashMap::new();
    for doc in &loaded.docs {
        let items = doc.verification.iter().flat_map(|v| &v.items);
        for sub in items.flat_map(|item| &item.sub_items) {
            if let Some(id) = sub.stable_id.as_deref() {
                subs.entry(id).or_insert((doc, sub));
            }
        }
    }
    let related = |ids: &[String]| -> Vec<Value> {
        ids.iter()
            .map(|id| {
                let sub = subs.get(id.as_str()).map(|(_, sub)| *sub);
                let mut entry = json!({ "id": id, "title": sub.map_or("", |s| &s.description) });
                if let Some(sub) = sub.filter(|s| !s.test_refs.is_empty()) {
                    entry["test_refs"] = json!(sub.test_refs);
                }
                entry
            })
            .collect()
    };

    let given = targets.len().min(limit).min(ITEM_MAX);
    let mut materials = Vec::new();
    for target in &targets[..given] {
        let Some((doc, sub)) = subs.get(target.id) else {
            continue;
        };
        let body = bodies.get(target.id);
        let acceptance: Vec<Value> = body
            .into_iter()
            .flat_map(|b| &b.acceptance)
            .map(|(label, text)| json!({ "label": label, "text": text }))
            .collect();
        let mut material = json!({
            "item": target.id,
            "role": target.role,
            "title": sub.description,
            "statement": cut(body.map_or("", |b| &b.statement), STATEMENT_MAX),
            "acceptance": acceptance,
            "specs": related(graph.refines_children(target.id)),
            "verifiers": related(graph.verified_by(target.id)),
            "impl_refs": sub.impl_refs,
            "scope_paths": doc.scope_paths,
            "similar_tasks": similar_tasks(&sub.description, loaded),
        });
        if let Some(mock) = &sub.mock {
            material["mock"] = json!(mock);
        }
        materials.push(material);
    }
    let mut out = json!({ "mode": "propose", "materials": materials, "guide": GUIDE });
    if given < targets.len() {
        let rest: Vec<&str> = targets[given..].iter().map(|t| t.id).collect();
        out["remaining_items"] = json!(rest);
    }
    Ok(out)
}
