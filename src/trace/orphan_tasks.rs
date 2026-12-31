//! Loads what the shared orphan-task predicate (`crate::trace::orphan`)
//! judges: the project's task tree and whether the project uses requirement
//! traceability at all. Read-only.

use std::path::Path;

use anyhow::Result;

use super::orphan::{
    has_requirement_link, is_orphan, orphan_tasks, traceability_in_use, OrphanTask, TaskFacts,
};
use crate::storage::docs::{read_all_docs_with_unreadable, DocMetadata, DocSet, UnreadableDoc};
use crate::storage::tasks::{build_task_children_index, build_task_index, TaskLink};

/// Every task of the project as [`TaskFacts`] trees, top-level tasks first.
pub fn load_task_facts(handoff_dir: &Path, docs: &[DocMetadata]) -> Result<Vec<TaskFacts>> {
    let (tree, _summary) = build_task_index(&handoff_dir.join("tasks"), u32::MAX)?;
    Ok(tree
        .iter()
        .map(|task| TaskFacts::from_index(docs, task))
        .collect())
}

/// The project's orphan tasks, given its already-loaded documents (the scope
/// guard reads them: no layer document, no orphan).
pub fn load_orphan_tasks_with_docs(
    handoff_dir: &Path,
    docs: &[DocMetadata],
) -> Result<Vec<OrphanTask>> {
    if !traceability_in_use(docs) {
        return Ok(Vec::new());
    }
    Ok(orphan_tasks(&load_task_facts(handoff_dir, docs)?, true))
}

/// The project's orphan tasks, in natural task-id order. An error when the
/// scope guard cannot be decided (see [`read_docs_for_scope_guard`]).
pub fn load_orphan_tasks(handoff_dir: &Path) -> Result<Vec<OrphanTask>> {
    load_orphan_tasks_with_docs(handoff_dir, &read_docs_for_scope_guard(handoff_dir)?)
}

/// The project's documents, for a caller that is about to decide the scope
/// guard ([`traceability_in_use`]) from them.
///
/// A document whose frontmatter cannot be parsed is left out of the list, so
/// a project whose layer documents are all unreadable would look exactly
/// like one that has none. That is not something to guess past: when no
/// readable document declares a layer but some document could not be read,
/// this is an error naming those documents, and the caller reports that its
/// check could not be made (the orphan guard fails closed under `block`).
/// One readable layer document settles the question, whatever else is
/// unreadable.
pub fn read_docs_for_scope_guard(handoff_dir: &Path) -> Result<Vec<DocMetadata>> {
    let (docs, unreadable) = read_all_docs_with_unreadable(handoff_dir)?;
    check_scope_guard(&docs, &unreadable)?;
    Ok(docs)
}

/// The check [`read_docs_for_scope_guard`] makes, for a caller that has read
/// the documents itself.
pub(crate) fn check_scope_guard(docs: &[DocMetadata], unreadable: &[UnreadableDoc]) -> Result<()> {
    if !traceability_in_use(docs) && !unreadable.is_empty() {
        let slugs: Vec<&str> = unreadable.iter().map(|u| u.slug.as_str()).collect();
        anyhow::bail!(
            "cannot tell whether this project uses requirement traceability: {} document(s) \
             could not be read ({}). Repair them with handoff_doc_repair_frontmatter",
            unreadable.len(),
            slugs.join(", ")
        );
    }
    Ok(())
}

/// The shared predicate for one task, with what it needs read from disk.
///
/// `own` is the task as it is to be judged (its status and labels), without
/// children; `links` are its task links once any pending call is written.
/// `task_dir` is its directory, `None` for a task that does not exist yet
/// (which has no children). `loaded` are the documents when the caller has
/// read them; without them they are read here.
///
/// Asked cheapest first. A task cleared by its label or status needs no I/O.
/// Whether a link is a requirement link or one to a plan item takes the
/// documents, and only a task with no requirement link pays for the scope
/// guard and for reading its subtree.
///
/// An error when the documents cannot be read, the scope guard cannot be
/// decided (see [`read_docs_for_scope_guard`]) or the subtree cannot be read.
pub fn task_is_orphan(
    handoff_dir: &Path,
    mut own: TaskFacts,
    links: &[TaskLink],
    task_dir: Option<&Path>,
    loaded: Option<&DocSet>,
) -> Result<bool> {
    own.children = Vec::new();
    own.has_requirement_link = false;
    if !is_orphan(&own, true) {
        return Ok(false);
    }

    let read;
    let (docs, unreadable) = match loaded {
        Some(doc_set) => (doc_set.docs(), doc_set.unreadable()),
        None => {
            read = read_all_docs_with_unreadable(handoff_dir)?;
            (read.0.as_slice(), read.1.as_slice())
        }
    };
    own.has_requirement_link = has_requirement_link(docs, links);
    if !is_orphan(&own, true) {
        return Ok(false);
    }
    check_scope_guard(docs, unreadable)?;
    if !traceability_in_use(docs) {
        // Nothing is an orphan in such a project; skip reading the subtree.
        return Ok(false);
    }
    if let Some(dir) = task_dir {
        own.children = load_child_task_facts(dir, docs)?;
    }
    Ok(is_orphan(&own, true))
}

/// The tasks nested under the task in `task_dir`, as [`TaskFacts`] trees:
/// what judging that one task needs besides its own facts.
pub fn load_child_task_facts(task_dir: &Path, docs: &[DocMetadata]) -> Result<Vec<TaskFacts>> {
    Ok(build_task_children_index(task_dir)?
        .iter()
        .map(|task| TaskFacts::from_index(docs, task))
        .collect())
}
