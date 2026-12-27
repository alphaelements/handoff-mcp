//! Which requirement-type links a task is to have after a call
//! (SPEC-RMAP-004).
//!
//! A task links to plan items (`SubItem`s of `doc_type: plan` documents) and
//! to requirements through the same `task_links`. `plan_items` replaces the
//! first kind, `requirement_ids` the second, so that setting a task's
//! requirements does not take it off the roadmap. A `requirement_ids` that
//! names a plan item replaces both kinds, as it did before `plan_items`.

use std::collections::HashSet;

use anyhow::Result;
use serde_json::Value;

use super::plan_links::PLAN_DOC_TYPE;
use super::update_task::extract_string_array;
use crate::storage::docs::{DocMetadata, DocSet};
use crate::storage::tasks::TaskLink;

/// Prefix of a plan item's id, used only for a link whose document is gone.
const PLAN_ID_PREFIX: &str = "PL-";

/// Whether the call sets the links of a task at all.
pub(super) fn changes_links(task_val: &Value) -> bool {
    task_val.get("requirement_ids").is_some() || task_val.get("plan_items").is_some()
}

/// One kind of link of a task: the ids it links to now and is to link to.
#[derive(Debug, Default, PartialEq, Eq)]
struct Side {
    old: Vec<String>,
    wanted: Vec<String>,
}

/// The links a task is to have, and what the caller should know about them.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct RequestedLinks {
    plan: Side,
    rest: Side,
    /// Response lines, each starting with a line break.
    pub notes: String,
}

impl RequestedLinks {
    /// Every requirement-type stable id the task is to link to.
    pub fn ids(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.plan
            .wanted
            .iter()
            .chain(&self.rest.wanted)
            .filter(|id| seen.insert(id.as_str()))
            .cloned()
            .collect()
    }

    /// Keeps the old links of a kind for which none of the ids given can be
    /// linked: a mistyped id must not cost the task the links it has. `added`
    /// are the ids that get a new link. Those that do not stay in [`Self::ids`],
    /// so the link code reports them. Returns whether anything changed.
    pub fn keep_what_is_not_replaced(&mut self, added: &[&str]) -> bool {
        let mut kept = Vec::new();
        // Of either kind: an item may have moved to a plan since it was linked.
        let linked: Vec<String> = [&self.plan.old[..], &self.rest.old[..]].concat();
        for side in [&mut self.plan, &mut self.rest] {
            let replaced = side
                .wanted
                .iter()
                .any(|id| linked.contains(id) || added.contains(&id.as_str()));
            if replaced || side.wanted.is_empty() || side.old.is_empty() {
                continue;
            }
            kept.push(side.old.join(", "));
            let unlinked = std::mem::replace(&mut side.wanted, side.old.clone());
            side.wanted.extend(unlinked);
        }
        for ids in &kept {
            self.note_kept(ids);
        }
        !kept.is_empty()
    }

    fn note_kept(&mut self, ids: &str) {
        self.note(&format!(
            "Warning [LINKS_KEPT]: none of the ids given can be linked, so the task keeps {ids}."
        ));
    }

    fn note(&mut self, line: &str) {
        self.notes.push('\n');
        self.notes.push_str(line);
    }
}

/// `None` when the call does not set links. Call it under the document lock.
pub(super) fn requested_links(
    handoff_dir: &std::path::Path,
    task_val: &Value,
    existing: &[TaskLink],
) -> Result<Option<RequestedLinks>> {
    if !changes_links(task_val) {
        return Ok(None);
    }
    let given = |key: &str| {
        task_val
            .get(key)
            .map(|_| extract_string_array(task_val, key))
    };
    let doc_set = DocSet::load(handoff_dir)?;
    Ok(Some(decide(
        doc_set.docs(),
        existing,
        given("requirement_ids"),
        given("plan_items"),
    )))
}

/// Whether a plan document defines `id`, and whether another document does, as
/// far as the documents that could be read tell.
fn defined_in(docs: &[DocMetadata], id: &str) -> (bool, bool) {
    let (mut in_plan, mut elsewhere) = (false, false);
    for doc in docs {
        let defines = doc.verification.iter().flat_map(|v| &v.items).any(|item| {
            item.sub_items
                .iter()
                .any(|sub| sub.stable_id.as_deref() == Some(id))
        });
        if defines {
            if doc.doc_type == PLAN_DOC_TYPE {
                in_plan = true;
            } else {
                elsewhere = true;
            }
        }
    }
    (in_plan, elsewhere)
}

/// Whether a requirement-type link points at a plan item. The item itself may
/// be gone from the document; when the document is gone too, only the id is
/// left to tell.
fn is_plan_link(docs: &[DocMetadata], link: &TaskLink) -> bool {
    match docs.iter().find(|d| d.id == link.target) {
        Some(doc) => doc.doc_type == PLAN_DOC_TYPE,
        None => link
            .label
            .as_deref()
            .is_some_and(|id| id.starts_with(PLAN_ID_PREFIX)),
    }
}

fn decide(
    docs: &[DocMetadata],
    existing: &[TaskLink],
    requirement_ids: Option<Vec<String>>,
    plan_items: Option<Vec<String>>,
) -> RequestedLinks {
    let (mut old_plan, mut old_rest) = (Vec::new(), Vec::new());
    for link in existing.iter().filter(|l| l.link_type == "requirement") {
        if let Some(id) = &link.label {
            if is_plan_link(docs, link) {
                old_plan.push(id.clone());
            } else {
                old_rest.push(id.clone());
            }
        }
    }
    let mut out = RequestedLinks::default();

    let mut named_plan = Vec::new();
    let mut rest = None;
    if let Some(ids) = requirement_ids {
        let (plan, other): (Vec<_>, Vec<_>) = ids.into_iter().partition(|id| {
            let (in_plan, elsewhere) = defined_in(docs, id);
            // A link the task already has says what the id meant.
            (in_plan && !elsewhere) || (in_plan == elsewhere && old_plan.contains(id))
        });
        named_plan = plan;
        rest = Some(other);
    }

    let plan = match plan_items {
        Some(items) => {
            let ignored: Vec<&str> = named_plan
                .iter()
                .filter(|id| !items.contains(id))
                .map(String::as_str)
                .collect();
            if !ignored.is_empty() {
                out.note(&format!(
                    "Warning [PLAN_ITEMS_WIN]: {} in requirement_ids ignored, because plan_items \
                     says which plan items the task belongs to.",
                    ignored.join(", ")
                ));
            }
            let (items, wrong): (Vec<_>, Vec<_>) = items
                .into_iter()
                .partition(|id| defined_in(docs, id) != (false, true));
            if !wrong.is_empty() {
                out.note(&format!(
                    "Warning [NOT_A_PLAN_ITEM]: {} not linked: plan_items takes the ids of items \
                     in a document with doc_type \"plan\"; use requirement_ids for the others.",
                    wrong.join(", ")
                ));
            }
            if items.is_empty() && !wrong.is_empty() {
                if !old_plan.is_empty() {
                    out.note_kept(&old_plan.join(", "));
                }
                old_plan.clone()
            } else {
                items
            }
        }
        None if named_plan.is_empty() => {
            if !old_plan.is_empty() {
                out.note(&format!(
                    "Info [PLAN_LINKS_KEPT]: {} (use plan_items to change them)",
                    old_plan.join(", ")
                ));
            }
            old_plan.clone()
        }
        None => named_plan,
    };
    out.plan = Side {
        old: old_plan,
        wanted: plan,
    };
    out.rest = Side {
        wanted: rest.unwrap_or_else(|| old_rest.clone()),
        old: old_rest,
    };
    out
}
