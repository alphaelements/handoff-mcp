//! The I/O side of the detection of tasks missing from the roadmap
//! (SPEC-RMAP-006): reads what [`crate::roadmap::health`] judges and words
//! what the tools answer.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use super::docs::CallDocs;
use super::session_roadmap::{LazyProject, Project};
use super::task_reader::{Tasks, CREATED_BY_SESSION};
use crate::roadmap::health::{detached, off_roadmap_tasks, triage_count};
use crate::roadmap::{OffRoadmap, Roadmap};
use crate::storage::config::{read_config_lenient, MilestoneConfig};
use crate::storage::docs::{DocMetadata, DocSet};
use crate::storage::tasks::{build_task_index, find_task_dir_by_id, read_task, TaskIndex};

/// Ids `roadmap_health` of `load_context` names; the count covers the rest.
const HEALTH_TASK_IDS_MAX: usize = 5;
/// Response key of the document tools.
const DETACHED_KEY: &str = "roadmap_detached";
const DETACHED_CODE: &str = "ROADMAP_DETACHED";
const UNPLACED_IN_SESSION_CODE: &str = "ROADMAP_UNPLACED_IN_SESSION";
const PUT_OFF_CODE: &str = "ROADMAP_PUT_OFF_OFF_PLAN";

/// The milestones that decide which items are open. An error when the config
/// cannot be read: which items are closed is then unknown. The error does not
/// repeat why: the calls that read the config report that themselves.
fn read_milestones(handoff: &Path) -> Result<HashMap<String, MilestoneConfig>> {
    let (config, warning) = read_config_lenient(handoff);
    if warning.is_some() {
        bail!("which milestones are closed is unknown, because config.toml cannot be read");
    }
    Ok(config.map(|c| c.milestones).unwrap_or_default())
}

/// Whether `docs` hold a plan item at all. Told without the config and the
/// tasks, so that a project without plans is never bothered about either.
fn has_plan_items(docs: &[DocMetadata]) -> Result<bool> {
    let roadmap = Roadmap::build(docs, &HashMap::new(), || Ok::<_, anyhow::Error>(&[][..]))?;
    Ok(!roadmap.is_empty())
}

/// The roadmap of `docs`, already read by the caller. The task tree is read
/// only when there is a plan item.
pub(super) fn read_roadmap(handoff: &Path, docs: &[DocMetadata]) -> Result<Roadmap> {
    let milestones = read_milestones(handoff)?;
    let tree = OnceCell::<Vec<TaskIndex>>::new();
    Roadmap::build(docs, &milestones, || {
        let (read, _) = build_task_index(&handoff.join("tasks"), u32::MAX)?;
        Ok(tree.get_or_init(|| read).as_slice())
    })
}

/// The requirements among `docs` that wait for their plan item to be started
/// ([`Roadmap::awaiting_start`]). Empty when the roadmap cannot be read, so that
/// nothing is left out unseen.
pub(super) fn awaiting_start(handoff: &Path, docs: &[DocMetadata]) -> HashSet<String> {
    let covers_something = docs
        .iter()
        .flat_map(|d| d.verification.iter())
        .flat_map(|v| &v.items)
        .flat_map(|item| &item.sub_items)
        .any(|sub| !sub.covers.is_empty());
    if !covers_something {
        return HashSet::new();
    }
    read_roadmap(handoff, docs)
        .map(|roadmap| {
            let ids = roadmap.awaiting_start().into_iter();
            ids.map(str::to_string).collect()
        })
        .unwrap_or_default()
}

/// `roadmap_health` of `load_context`: `None` when nothing is missing and
/// nothing waits to be sorted out.
pub(super) fn health(project: &Project<'_>) -> Option<Value> {
    let roadmap = project.roadmap();
    let missing = off_roadmap_tasks(roadmap);
    let triage = triage_count(roadmap);
    if missing.is_empty() && triage == 0 {
        return None;
    }
    let ids: Vec<&str> = missing
        .iter()
        .take(HEALTH_TASK_IDS_MAX)
        .map(|(task, _)| task.id.as_str())
        .collect();
    Some(json!({
        "off_roadmap_count": missing.len(),
        "task_ids": ids,
        "triage_count": triage,
    }))
}

/// The warnings of a save that closed the sessions `closed`: the plan
/// documents that could not be read, the tasks created in those sessions that
/// are missing from the roadmap, and every other put-off task that is. Each
/// task is named once.
pub(super) fn unplaced_in_sessions(
    handoff: &Path,
    project: &mut LazyProject<'_>,
    closed: &[String],
) -> Result<Vec<String>> {
    if closed.is_empty() {
        return Ok(Vec::new());
    }
    let project = project.get()?;
    let mut warnings: Vec<String> = project
        .unreadable_plans()
        .map(str::to_string)
        .into_iter()
        .collect();
    let tasks_dir = handoff.join("tasks");
    let mut ids = Vec::new();
    let mut put_off = Vec::new();
    for (task, why) in off_roadmap_tasks(project.roadmap()) {
        // The advice for a new task would be wrong for one `no-roadmap` holds.
        if why == OffRoadmap::NoRoadmap {
            put_off.push(task.id.clone());
            continue;
        }
        let Some(dir) = find_task_dir_by_id(&tasks_dir, &task.id)? else {
            continue;
        };
        let created_in = read_task(&dir)?.and_then(|(data, _)| {
            data.extra
                .get(CREATED_BY_SESSION)
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        if created_in.is_some_and(|session| closed.contains(&session)) {
            ids.push(task.id.clone());
        } else if task.is_put_off() {
            put_off.push(task.id.clone());
        }
    }
    if !ids.is_empty() {
        warnings.push(format!(
            "Warning [{UNPLACED_IN_SESSION_CODE}]: {} (created in the closed session and on no \
             open plan item; set task.plan_items, or label \"no-roadmap\" what belongs to no plan)",
            ids.join(", ")
        ));
    }
    if !put_off.is_empty() {
        warnings.push(format!(
            "Warning [{PUT_OFF_CODE}]: {} (put off with the label \"triage\" and on no open plan \
             item, so no run over a plan reaches it; set task.plan_items and remove \
             \"no-roadmap\", or set the task to skipped when the user decides not to do it)",
            put_off.join(", ")
        ));
    }
    Ok(warnings)
}

/// Whether changing the items of `before` into those of `after` can take a
/// task off the plan: an open item is open no more, or a closed one appeared
/// that a link may now resolve to.
fn may_detach(before: &Roadmap, after: &Roadmap) -> bool {
    let ids = |roadmap: &Roadmap, open: bool| -> HashSet<String> {
        roadmap
            .items
            .iter()
            .filter(|item| item.open == open)
            .map(|item| item.id.clone())
            .collect()
    };
    !ids(before, true).is_subset(&ids(after, true))
        || !ids(after, false).is_subset(&ids(before, false))
}

fn has_item_ids(doc: &DocMetadata) -> bool {
    doc.verification.iter().any(|v| {
        v.items
            .iter()
            .any(|i| i.sub_items.iter().any(|s| s.stable_id.is_some()))
    })
}

/// The tasks that no open item holds any more since one document changed from
/// `old` to `new` (`None` = it did not, or does not, exist). Call it after the
/// change is written and before any task link is touched because of it.
fn detached_by_doc_change(
    handoff: &Path,
    old: Option<&DocMetadata>,
    new: Option<&DocMetadata>,
    corpus: &mut CallDocs<'_>,
) -> Result<Vec<String>> {
    // Without a single id on either side, no plan item can have changed.
    let Some(changed) = [old, new]
        .into_iter()
        .flatten()
        .find(|doc| has_item_ids(doc))
    else {
        return Ok(Vec::new());
    };
    let set = corpus.set().context("Failed to read documents")?;
    let mut docs = set.docs().to_vec();
    docs.retain(|doc| doc.id != changed.id);
    let mut docs_before = docs.clone();
    docs_before.extend(old.cloned());
    docs.extend(new.cloned());

    // Without a plan item before the change, no task can have left one.
    if !has_plan_items(&docs_before)? {
        return Ok(Vec::new());
    }
    let milestones = read_milestones(handoff)?;
    let items = |docs: &[DocMetadata]| {
        Roadmap::build(docs, &milestones, || Ok::<_, anyhow::Error>(&[][..]))
    };
    if !may_detach(&items(&docs_before)?, &items(&docs)?) {
        return Ok(Vec::new());
    }
    let tree = Tasks::read(&handoff.join("tasks"))?.tree;
    let judge = |docs: &[DocMetadata]| {
        Roadmap::build(docs, &milestones, || Ok::<_, anyhow::Error>(&tree[..]))
    };
    Ok(detached(&judge(&docs_before)?, &judge(&docs)?))
}

/// Adds `roadmap_detached` to the answer of a document tool. The change is
/// already written, so a failure to tell is a warning line to return.
pub(super) fn report_detached(
    handoff: &Path,
    old: Option<&DocMetadata>,
    new: Option<&DocMetadata>,
    corpus: &mut CallDocs<'_>,
) -> (Option<(&'static str, Value)>, Option<String>) {
    match detached_by_doc_change(handoff, old, new, corpus) {
        Ok(ids) => ((!ids.is_empty()).then(|| (DETACHED_KEY, json!(ids))), None),
        Err(e) => (
            None,
            Some(format!(
                "Warning: could not check which tasks left the roadmap: {e:#}"
            )),
        ),
    }
}

/// The roadmap as it was before a task update that moves a task or changes its
/// links.
pub(super) struct DetachWatch {
    docs: Vec<DocMetadata>,
    before: Roadmap,
}

impl DetachWatch {
    /// `None` when no open item holds any unfinished task, so none can leave.
    /// The documents are read into `loaded`, which the change goes on with.
    pub(super) fn start(handoff: &Path, loaded: &mut Option<DocSet>) -> Result<Option<Self>> {
        let doc_set = match loaded {
            Some(doc_set) => doc_set,
            empty => empty.insert(DocSet::load(handoff).context("Failed to read documents")?),
        };
        if !has_plan_items(doc_set.docs())? {
            return Ok(None);
        }
        let docs = doc_set.docs().to_vec();
        let before = Self::judge(handoff, &docs)?;
        // Against an empty roadmap, everything an open item holds is detached.
        let holds_any = !detached(&before, &Roadmap::default()).is_empty();
        Ok(holds_any.then_some(Self { docs, before }))
    }

    fn judge(handoff: &Path, docs: &[DocMetadata]) -> Result<Roadmap> {
        let milestones = read_milestones(handoff)?;
        let tree = OnceCell::<Vec<TaskIndex>>::new();
        Roadmap::build(docs, &milestones, || {
            let read = Tasks::read(&handoff.join("tasks"))?.tree;
            Ok(tree.get_or_init(|| read).as_slice())
        })
    }

    /// The `ROADMAP_DETACHED` line of the update that has just been written.
    pub(super) fn warning(&self, handoff: &Path) -> Result<Option<String>> {
        let ids = detached(&self.before, &Self::judge(handoff, &self.docs)?);
        Ok((!ids.is_empty()).then(|| {
            format!(
                "Warning [{DETACHED_CODE}]: no open plan item holds {} any more. Put it back with \
                 handoff_update_task(task: {{id, plan_items: [...]}}), or label it \"no-roadmap\" \
                 if it belongs to no plan.",
                ids.join(", ")
            )
        }))
    }
}
