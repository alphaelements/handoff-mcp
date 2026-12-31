//! `[roadmap] task_gate` (SPEC-PLN-007): while a plan has open work, a task an
//! agent makes has to be on it. Judged before anything is written, by the same
//! [`Placer`] that places a task afterwards, on a task tree that already holds
//! the task to be.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{bail, Result};
use serde_json::Value;

use super::auto_place::{
    auto_place_of, doubt_unread_covers, session_scope, unreadable_plans_warning,
};
use super::task_reader::{Tasks, ORIGIN_TASK_ID};
use super::trace_tasks::{copied_criterion, title_criterion};
use super::HandlerContext;
use crate::roadmap::placement::{AutoPlace, NewTask, Placer};
use crate::roadmap::{Roadmap, NO_ROADMAP_LABEL, PLAN_DOC_TYPE, TRIAGE_LABEL};
use crate::storage::config::{read_config_lenient, TaskGate};
use crate::storage::docs::{DocMetadata, DocSet};
use crate::storage::tasks::{
    find_task_dir_by_id, implied_parent_id, read_task, TaskData, TaskIndex, TaskLink,
};

/// Id of a task that gets its own when it is created. No task id has a space.
const NEW_TASK_ID: &str = "new task";

fn strings<'a>(task: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    let list = task.get(key).and_then(Value::as_array);
    list.into_iter().flatten().filter_map(Value::as_str)
}

fn is_blank(task: &Value, key: &str) -> bool {
    match task.get(key) {
        Some(Value::String(text)) => text.trim().is_empty(),
        Some(Value::Array(list)) => list.is_empty(),
        _ => true,
    }
}

/// The links the call will make: those of its ids that name an item.
fn links_to_be(docs: &[DocMetadata], task: &Value) -> Vec<TaskLink> {
    let roles = task.get("requirement_roles");
    let ids = strings(task, "plan_items").chain(strings(task, "requirement_ids"));
    ids.filter_map(|id| {
        let (doc, sub) = docs.iter().find_map(|doc| {
            let mut subs = doc
                .verification
                .iter()
                .flat_map(|v| &v.items)
                .flat_map(|item| &item.sub_items);
            Some((doc, subs.find(|sub| sub.stable_id.as_deref() == Some(id))?))
        })?;
        let role = roles.and_then(|roles| roles.get(id)?.as_str()).unwrap_or(
            if sub.category == "check" && doc.doc_type != PLAN_DOC_TYPE {
                "executes"
            } else {
                "implements"
            },
        );
        Some(TaskLink {
            target: doc.id.clone(),
            link_type: "requirement".to_string(),
            label: Some(id.to_string()),
            role: Some(role.to_string()),
            ..Default::default()
        })
    })
    .collect()
}

/// Puts `task` below `parent`, or at the top. `false` when there is no such
/// parent: creating the task will say so.
fn insert(tree: &mut Vec<TaskIndex>, parent: Option<&str>, task: TaskIndex) -> bool {
    fn find<'t>(tree: &'t mut [TaskIndex], id: &str) -> Option<&'t mut TaskIndex> {
        tree.iter_mut().find_map(|task| {
            if task.id == id {
                Some(task)
            } else {
                find(&mut task.children, id)
            }
        })
    }
    match parent {
        None => tree.push(task),
        Some(id) => match find(tree, id) {
            Some(parent) => parent.children.push(task),
            None => return false,
        },
    }
    true
}

/// Refuses a task that would be on no plan item while a plan is active.
/// `parent_id` is the argument of the call. What cannot be judged is let
/// through: placing the task reports it.
pub(super) fn check(
    ctx: &HandlerContext,
    task: &Value,
    parent_id: Option<&str>,
    docs: &mut Option<DocSet>,
) -> Result<()> {
    if crate::mcp::router::is_cli_process() {
        return Ok(());
    }
    let (config, problem) = read_config_lenient(&ctx.handoff_dir);
    let Some(config) = config.filter(|_| problem.is_none()) else {
        return Ok(());
    };
    if config.roadmap.task_gate() != TaskGate::Block {
        return Ok(());
    }
    let Ok(doc_set) = super::auto_place::loaded(&ctx.handoff_dir, docs) else {
        return Ok(());
    };
    let docs = doc_set.docs();
    let unreadable = unreadable_plans_warning(&ctx.handoff_dir, doc_set.unreadable());
    if !docs.iter().any(|d| d.doc_type == PLAN_DOC_TYPE) {
        return Ok(());
    }
    let id = task
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or(NEW_TASK_ID);
    let labels: Vec<String> = strings(task, "labels").map(str::to_string).collect();
    let has = |label: &str| labels.iter().any(|l| l == label);
    let links = links_to_be(docs, task);
    let Ok(Tasks { mut tree, .. }) = Tasks::read(&ctx.handoff_dir.join("tasks")) else {
        return Ok(());
    };
    let status = task.get("status").and_then(Value::as_str);
    let to_be = TaskIndex {
        id: id.to_string(),
        title: String::new(),
        status: status.unwrap_or("todo").to_string(),
        schedule: None,
        dependencies: Vec::new(),
        order: None,
        assignee: None,
        priority: None,
        lock: None,
        task_links: links.clone(),
        labels: labels.clone(),
        children: Vec::new(),
    };
    let parent = parent_id.or_else(|| implied_parent_id(id));
    if !insert(&mut tree, parent, to_be) {
        return Ok(());
    }
    let mut roadmap = Roadmap::build(docs, &config.milestones, || {
        Ok::<_, anyhow::Error>(tree.as_slice())
    })?;
    let unread = doubt_unread_covers(&mut roadmap, docs, doc_set.unreadable());
    if roadmap.active_plans().next().is_none() {
        return Ok(());
    }
    if has(NO_ROADMAP_LABEL) {
        if is_blank(task, "notes") {
            bail!(
                "[ROADMAP_TASK_GATE] a task labelled \"{NO_ROADMAP_LABEL}\" belongs to no plan, \
                 so its `notes` have to say why. Nothing was created."
            );
        }
        return Ok(());
    }
    if has(TRIAGE_LABEL) {
        return Ok(());
    }
    let Ok(session) = session_scope(ctx, &roadmap, &mut Vec::new()) else {
        return Ok(());
    };
    // `off` places nothing and says nothing; what the call and the parent give
    // still counts, which is what `suggest` answers.
    let mode = match auto_place_of(Some(&config)) {
        AutoPlace::Off => AutoPlace::Suggest,
        mode => mode,
    };
    let placement = Placer::new(&roadmap, &tree, mode, session.items).place(&NewTask {
        id,
        origin: task.get(ORIGIN_TASK_ID).and_then(Value::as_str),
        links: &links,
        milestone: task
            .get("schedule")
            .and_then(|s| s.get("milestone"))
            .and_then(Value::as_str),
    });
    let Some(placement) = placement.filter(|p| p.reason.is_none()) else {
        return Ok(());
    };
    let candidates: Vec<String> = placement
        .candidates
        .iter()
        .map(|&(item, why)| {
            let item = &roadmap.items[item];
            format!("{} ({}; {})", item.id, item.title, why.as_str())
        })
        .collect();
    let candidates = if candidates.is_empty() {
        String::new()
    } else {
        format!(" Candidates: {}.", candidates.join(", "))
    };
    let unknown: Vec<&str> = strings(task, "plan_items")
        .filter(|id| !roadmap.items.iter().any(|item| item.id == *id))
        .collect();
    let mut unknown = if unknown.is_empty() {
        String::new()
    } else {
        format!(" No plan item: {}.", unknown.join(", "))
    };
    for warning in unreadable.into_iter().chain(unread) {
        unknown.push_str(&format!(" {warning}"));
    }
    bail!(
        "[ROADMAP_TASK_GATE] a plan is active and this task would be on none of its items. \
         Nothing was created.{unknown}{candidates} Name the item in task.plan_items: [\"<id>\"]. Found \
         something the current work does not need? Label it \"{TRIAGE_LABEL}\", and the user sorts \
         it out. Work that belongs to no plan takes the label \"{NO_ROADMAP_LABEL}\" and the \
         reason in `notes`."
    )
}

/// What a task made for a plan item still lacks for somebody else to do it.
pub(super) fn thin_line(task: &Value) -> Option<String> {
    let lacking: Vec<&str> = ["notes", "done_criteria"]
        .into_iter()
        .filter(|key| is_blank(task, key))
        .collect();
    (!lacking.is_empty()).then(|| {
        format!(
            "Info [TASK_THIN]: the task has no {}. Write its purpose, approach and what to watch \
             out for into notes, and what shows that it is done into done_criteria.",
            lacking.join(" and no ")
        )
    })
}

/// Whether nothing but the title says what the task is about: no notes, no
/// paths, and no criterion somebody wrote for it.
pub(super) fn needs_detail(handoff: &Path, docs: &[DocMetadata], task_id: &str) -> bool {
    let read = || -> Result<Option<TaskData>> {
        let dir = find_task_dir_by_id(&handoff.join("tasks"), task_id)?;
        Ok(dir
            .map(|dir| read_task(&dir))
            .transpose()?
            .flatten()
            .map(|(data, _)| data))
    };
    let Ok(Some(task)) = read() else {
        return false;
    };
    let has_notes = task.notes.as_deref().is_some_and(|n| !n.trim().is_empty());
    if has_notes || !task.scope_paths.is_empty() {
        return false;
    }
    let linked: HashSet<&str> = task
        .task_links
        .iter()
        .filter(|l| l.link_type == "requirement")
        .filter_map(|l| l.label.as_deref())
        .collect();
    let mut generated: HashSet<String> = docs
        .iter()
        .flat_map(|doc| &doc.verification)
        .flat_map(|v| &v.items)
        .flat_map(|item| &item.sub_items)
        .filter(|sub| {
            sub.stable_id
                .as_deref()
                .is_some_and(|id| linked.contains(id))
        })
        .flat_map(|sub| &sub.acceptance)
        .filter_map(|ac| Some(copied_criterion(&ac.label, ac.text.as_deref()?)))
        .collect();
    generated.insert(title_criterion(&task.title));
    task.done_criteria
        .iter()
        .all(|criterion| generated.contains(&criterion.item))
}
