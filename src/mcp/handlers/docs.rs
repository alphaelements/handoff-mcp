//! MCP handlers for document management (save / get / list) — P1-6a (t96.1),
//! frontmatter migration (t123.1-t123.3, single-file slug-based storage,
//! wiki/130-document-management.md §3.1).
//!
//! Builds on the storage layer in `crate::storage::docs` (on-demand section
//! computation + slug-named `_doc.<slug>.md` frontmatter+body I/O) and the
//! task<->doc bidirectional link sync in
//! `crate::storage::tasks::sync_doc_task_links`. See
//! `wiki/130-document-management.md` §5.1-§5.3 for the spec.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use serde_json::{json, Value};

use super::tree_guard::{
    heading_writes_dotted_id, node_from_parsed, nodes_from_stored_doc, orphaned_children,
    previous_from_stored, TreeValidationFailed,
};
use super::{resolve_project_path, roadmap_health, HandlerContext, StructuredWarning, Warning};
use crate::context::injection::{rank_by_bm25_and_scope, RankConfig};
use crate::roadmap::guidance::unknown_section_warnings;
use crate::roadmap::PLAN_DOC_TYPE;
use crate::storage::check_dir_writable;
use crate::storage::config::{
    push_config_warning, read_config, read_config_lenient, read_trace_config_lenient,
};
use crate::storage::derived_write::record_derived_write_for_test;
use crate::storage::docs::code_hash;
use crate::storage::docs::doc_type::infer_doc_type;
use crate::storage::docs::docset::DOC_SET_MAX_RETRIES;
use crate::storage::docs::filter::DocFilter;
use crate::storage::docs::layer::{LayerRegistry, LayerSide};
use crate::storage::docs::layer_parse::{
    default_prefix_table, id_prefix_of, parse_layer_body, ParsedItem,
};
use crate::storage::docs::layer_sync::{
    compute_layer_sync_stamp, resolve_doc_implicit_acceptance, sync_layer_items_with_options,
    PendingBaseline,
};
use crate::storage::docs::model::{
    TreeKindDecl, UNSET_DEV_STAGE, VALID_DEV_STAGES, VALID_PRIORITIES,
};
use crate::storage::docs::reassemble::extract_section;
use crate::storage::docs::split::{
    compose_doc_hash, compute_sections, compute_sections_after_splice, split,
};
use crate::storage::docs::{
    delete_doc, delete_doc_body, docs_dir, ensure_docs_dir, find_doc_by_id, find_indexed_doc,
    lock_documents, parse_again, read_all_docs, read_all_docs_with_unreadable, read_doc,
    read_doc_body, read_doc_hashed, read_doc_with_body_hashed, remember_doc_ids, validate_slug,
    write_doc, write_doc_body, write_doc_with_body, CodeRef, DocMetadata, DocRelation, DocSet,
    DocSetConflict, SubItem, UnreadableDoc, Verification, VerificationItem,
};
use crate::storage::tasks::{
    check_task_writable, find_task_dir_by_id, lock_task, read_modify_write_task, read_task,
    scan_task_links, sync_doc_task_links, TaskData, TaskFlock, TaskLink,
};
use crate::trace::adapter::collect_plan_item_ids;
use crate::trace::dev_stage::{
    dev_stage_change, follows_tasks, link_counts, recorded_dev_stage, LinkedTask, RequirementOwners,
};
use crate::trace::lint::DevStageDrift;
use crate::trace::tree_validate::{validate_tree_edits, TreeEdit, TreeNodePrevious, TreeWritePath};

/// What [`validate_layer_tree`] needs to know about a layer document's
/// previously stored state: the raw-body hash and layer its last sync saw,
/// and each item's previous layer + declared parents (the baseline for "newly
/// declared parent").
pub(crate) struct StoredTreeState {
    raw_hash: Option<String>,
    layer: Option<String>,
    items: HashMap<String, TreeNodePrevious>,
}

impl StoredTreeState {
    pub(crate) fn from_doc(doc: &DocMetadata) -> Self {
        Self {
            raw_hash: doc.source.body_raw_hash.clone(),
            layer: doc.layer.clone(),
            items: previous_from_stored(doc),
        }
    }
}

/// The documents as one call that writes them sees them: the corpus is read at
/// its first use only, and each document the call writes or deletes is read
/// into it alone afterwards (SPEC-RMAP-018).
pub(super) struct CallDocs<'a> {
    handoff: &'a Path,
    set: Option<DocSet>,
}

impl<'a> CallDocs<'a> {
    pub(super) fn new(handoff: &'a Path) -> Self {
        Self { handoff, set: None }
    }

    pub(super) fn set(&mut self) -> Result<&DocSet> {
        let set = match self.set.take() {
            Some(set) => set,
            None => {
                let set = DocSet::load(self.handoff)?;
                remember_doc_ids(self.handoff, set.docs());
                set
            }
        };
        Ok(self.set.insert(set))
    }

    /// The document `slug` was written or deleted.
    fn changed(&mut self, slug: &str) {
        // A set that cannot be brought up to date is read again when needed.
        if self
            .set
            .as_mut()
            .is_some_and(|set| set.reread(slug).is_err())
        {
            self.set = None;
        }
    }

    /// The document with the stable id `doc_id`, from the corpus only when the
    /// id index does not know it.
    fn find(&mut self, doc_id: &str) -> Result<Option<DocMetadata>> {
        if let Some(doc) = find_indexed_doc(self.handoff, doc_id)? {
            return Ok(Some(doc));
        }
        Ok(self.set()?.docs().iter().find(|d| d.id == doc_id).cloned())
    }

    /// [`CallDocs::find`] for a read-modify-write of single members (see
    /// `find_doc_by_id_fresh`).
    fn find_fresh(&mut self, doc_id: &str) -> Result<Option<DocMetadata>> {
        match self.find(doc_id)? {
            Some(doc) => parse_again(self.handoff, &doc),
            None => Ok(None),
        }
    }
}

/// SPEC-TREE-002 for a layer document write (`doc_save` /
/// `doc_update_section`): validates the `parent` declarations of the body
/// about to be saved and rejects the save — before anything is written —
/// when a newly declared parent is dangling, on another layer, a self
/// reference, or closes a cycle. A dotted heading id (`### REQ-1.2.3`) only
/// adds a warning. `stored` is the document's previous state (`None` for a
/// new document).
///
/// Cost control: a body whose bytes and layer match the last sync is skipped
/// entirely, and the corpus is read only when some item newly declares a
/// parent (the only case that needs other documents' items).
fn validate_layer_tree(
    handoff: &Path,
    doc_id: &str,
    layer: Option<&str>,
    body: &str,
    stored: Option<&StoredTreeState>,
    warnings: &mut Vec<String>,
    corpus: &mut CallDocs<'_>,
) -> Result<()> {
    let Some(layer_id) = layer else {
        return Ok(());
    };
    if let Some(prev) = stored {
        if prev.layer.as_deref() == Some(layer_id)
            && prev.raw_hash.as_deref() == Some(lexsim::fnv1a_hex(body.as_bytes()).as_str())
        {
            return Ok(());
        }
    }
    let (trace_config, config_warning) = read_trace_config_lenient(handoff);
    push_config_warning(warnings, config_warning);
    let registry = LayerRegistry::build(&trace_config.layer);
    let prefix_table = default_prefix_table(&registry, &trace_config.id_prefixes);
    let parsed = parse_layer_body(body, Some(layer_id), &prefix_table);

    let edits: Vec<TreeEdit> = parsed
        .items
        .iter()
        .map(|item| TreeEdit {
            node: node_from_parsed(item, doc_id),
            previous: stored.and_then(|s| s.items.get(&item.id).cloned()),
            dotted_heading: heading_writes_dotted_id(body, item),
        })
        .collect();
    let declares_new_parent = edits.iter().any(|edit| {
        edit.node.parents.iter().any(|parent| {
            edit.previous.as_ref().is_none_or(|prev| {
                prev.layer != edit.node.layer || !prev.parents.iter().any(|p| p == parent)
            })
        })
    });
    let before = if declares_new_parent {
        corpus
            .set()?
            .docs()
            .iter()
            .filter(|d| d.id != doc_id)
            .flat_map(nodes_from_stored_doc)
            .collect()
    } else {
        Vec::new()
    };

    let verdict = validate_tree_edits(&before, &edits, TreeWritePath::DocSave);
    warnings.extend(
        verdict
            .warnings
            .iter()
            .map(|w| format!("[{}] {}: {}", w.code.as_str(), w.item, w.message)),
    );
    if verdict.errors.is_empty() {
        Ok(())
    } else {
        Err(anyhow::Error::new(TreeValidationFailed::new(
            verdict.errors,
        )))
    }
}

/// Runs [`sync_layer_items_with_options`] against `doc` when it is a layer
/// document (`doc.layer.is_some()`) and its body has actually changed since the last
/// sync — wiki/220-vmodel-integration-design.md §2.4's timing rule ("実行
/// タイミング: doc_save (...) と doc_update_section の最後") plus its
/// performance note (wiki/240-performance-design.md §5-3): a metadata-only
/// `doc_save` whose body is byte-identical to what was last synced (the
/// common case for `set_dev_stage`-style callers that never touch the body)
/// must not pay `parse_layer_body`'s cost again. `source.body_raw_hash`
/// (cheap FNV-1a of the raw bytes, **not** `lexsim::content_hash`) is the
/// comparison key; a document with no recorded `body_raw_hash` yet (never
/// synced, or saved by a pre-t360.6 binary) is always treated as changed —
/// "1回同期して保存" per the spec — never silently skipped.
///
/// No-op for non-layer documents (`sync_layer_items_with_options` itself
/// no-ops on `doc.layer.is_none()`, so this wrapper only exists to add the
/// raw-hash short-circuit and read `[trace.id_prefixes]`/profile config on
/// the caller's behalf).
///
/// Rework round 2 (BLOCKER fix, wiki/260-vmodel-m2-design.md §2.1/§2.5 手順
/// 3): resolves `implicit_acceptance` via
/// [`resolve_doc_implicit_acceptance`] (the document's own `trace_profile`
/// override, else the project default profile) and calls
/// `sync_layer_items_with_options` with it — the plain, always-`false`
/// `sync_layer_items` is no longer used by any production entry point.
///
/// `structural_change` (rework round 2, MAJOR fix): `sync_layer_items_with_options`'s
/// output also depends on `doc.layer` (decides each item's `category`, §2.3)
/// and on `doc.sections` (decided by `split_level` — which section a body
/// item lands under). A metadata-only `doc_save` that changes only `layer`
/// or `split_level`, with the body's raw bytes untouched, would otherwise
/// pass the `body_raw_hash` short-circuit below and silently keep a stale
/// matrix. The same holds for `doc.trace_profile` (M2-02: it decides
/// `implicit_acceptance` via [`resolve_doc_implicit_acceptance`]). The
/// caller passes `true` here whenever any of those three document-level
/// inputs actually changed on this call, bypassing the short-circuit
/// regardless of what `body_raw_hash` says. (A change to the *project*
/// default `[trace] profile` in `config.toml` is not detected here — run
/// `handoff_doc_verify(action="sync")` to re-materialize after it.)
///
/// Returns whether a sync actually ran (`false` when this is a no-op for a
/// non-layer document, or the short-circuit above applied) — callers use
/// this to gate the (comparatively expensive) post-sync corpus-wide
/// collision check and `_requirements_summary.json` refresh below on an
/// actual resync having happened, not on every `doc_save`/`doc_update_section`
/// call.
pub(crate) fn sync_layer_items_if_needed(
    handoff: &Path,
    doc: &mut DocMetadata,
    body: &str,
    now: &str,
    structural_change: bool,
    warnings: &mut Vec<String>,
) -> bool {
    let mut requirement_diag = RequirementSyncDiag::default();
    let synced = sync_layer_items_if_needed_reporting(
        doc,
        body,
        now,
        structural_change,
        &mut CallDocs::new(handoff),
        warnings,
        &mut requirement_diag,
    )
    .is_some();
    warnings.extend(plain_requirement_messages(&requirement_diag.warnings));
    synced
}

/// Result of [`sync_layer_items_local`] — the local (single-document) half
/// of what `sync_layer_items_if_needed_reporting` used to do in one
/// inseparable step, split out (t360.20.28) so a *batch* caller
/// (`resync_direct_edited_layer_docs`, `src/mcp/handlers/trace.rs`) can defer
/// `pending`'s cross-document `link_baselines` resolution to its own second
/// pass, once every layer document in that batch has already run through
/// this local step at least once in memory — see
/// `resync_direct_edited_layer_docs`'s doc comment for why resolving eagerly,
/// one document at a time, against a corpus re-read fresh from disk mid-batch
/// leaves a sibling document that has never been through `doc_save` even once
/// (`verification: None` on disk) looking like it owns nothing, permanently
/// unbaselining any link that points at it (t360.20.28).
pub(crate) struct LocalLayerSync {
    pub def_changed: Vec<String>,
    /// stable_ids this sync created (`LayerSyncOutcome::added`).
    pub created: Vec<String>,
    /// stable_ids whose `review`/`approved` approval this sync reset to
    /// `draft` because their `def_hash` moved.
    pub approval_reset: Vec<String>,
    pub pending: Vec<PendingBaseline>,
    pub registry: LayerRegistry,
    pub config_id_prefixes: HashMap<String, Vec<String>>,
    /// t391.3: `NEW_REQUIREMENT_DETECTED` / `REQUIREMENT_REMOVED` diagnostics
    /// for this sync. `doc_save`/`doc_update_section` return them in the
    /// response `warnings`; batch resync callers fold them into plain-string
    /// warnings via [`plain_requirement_messages`].
    pub requirement_warnings: Vec<StructuredWarning>,
    /// REQ-PLA-007: stable_ids that vanished from this document in this sync
    /// (`LayerSyncOutcome::removed`) — `doc_save` feeds them to
    /// [`unlink_removed_requirements`] once the document is written.
    pub removed_requirements: Vec<String>,
    /// FR-ZSW-001: `DIAG-D002` when this sync left the document with no
    /// body-origin item at all (see [`zero_item_warning`]). Only
    /// `doc_save`/`doc_update_section` surface it (via
    /// [`RequirementSyncDiag::warnings`]); batch resync callers ignore it, as
    /// they report a corpus, not one document the caller just authored.
    pub zero_item_warning: Option<StructuredWarning>,
}

/// What one or more layer syncs changed, as `suspect_introduced` reports it
/// (wiki/260 §4.11).
#[derive(Debug, Default, Clone)]
pub(crate) struct SyncChanges {
    /// Every stable_id whose `def_hash` moved, the created ones included
    /// (`LayerSyncOutcome::def_changed`).
    pub def_changed: Vec<String>,
    /// The subset of [`Self::def_changed`] that did not exist before the sync
    /// (a first save lists every item here). They have no downstream
    /// dependants yet, so reporting them as "changed" misleads.
    pub created: Vec<String>,
    /// Items whose approval the change reset to `draft`.
    pub approval_reset: Vec<String>,
}

impl SyncChanges {
    pub(crate) fn is_empty(&self) -> bool {
        self.def_changed.is_empty()
    }

    pub(crate) fn extend(&mut self, other: SyncChanges) {
        self.def_changed.extend(other.def_changed);
        self.created.extend(other.created);
        self.approval_reset.extend(other.approval_reset);
    }
}

impl LocalLayerSync {
    pub(crate) fn changes(&self) -> SyncChanges {
        SyncChanges {
            def_changed: self.def_changed.clone(),
            created: self.created.clone(),
            approval_reset: self.approval_reset.clone(),
        }
    }
}

/// Requirement-change findings accumulated by
/// [`sync_layer_items_if_needed_reporting`] for one sync.
#[derive(Debug, Default)]
pub(crate) struct RequirementSyncDiag {
    /// [`LocalLayerSync::requirement_warnings`].
    pub warnings: Vec<StructuredWarning>,
    /// [`LocalLayerSync::removed_requirements`].
    pub removed: Vec<String>,
}

/// Plain-string form of [`LocalLayerSync::requirement_warnings`], for batch
/// callers whose `warnings` are `Vec<String>`.
pub(crate) fn plain_requirement_messages(warnings: &[StructuredWarning]) -> Vec<String> {
    warnings.iter().map(|w| w.message.clone()).collect()
}

/// [`plain_requirement_messages`] for read-only views (`trace tree`,
/// `trace report`, ...): a view that persists nothing has no business
/// nudging the reader to create a task, so the `NEW_REQUIREMENT_DETECTED`
/// hint is dropped. `REQUIREMENT_REMOVED` stays — it reports a dangling link.
pub(crate) fn plain_requirement_messages_read_only(warnings: &[StructuredWarning]) -> Vec<String> {
    warnings
        .iter()
        .filter(|w| w.code != CODE_NEW_REQUIREMENT)
        .map(|w| w.message.clone())
        .collect()
}

/// Warning code for a stable_id that newly appeared in a layer document.
const CODE_NEW_REQUIREMENT: &str = "NEW_REQUIREMENT_DETECTED";
/// Level of the layers requirements are written in.
const REQUIREMENT_LEVEL: u8 = 1;
/// Warning code for a stable_id that vanished from a layer document.
const CODE_REQUIREMENT_REMOVED: &str = "REQUIREMENT_REMOVED";

/// Leading sentence of a `REQUIREMENT_REMOVED` message, shared by
/// [`requirement_change_warnings`] and [`RequirementUnlinkReport`] (which
/// recognises the warning of an id it unlinked by this prefix).
fn requirement_removed_prefix(stable_id: &str) -> String {
    format!("Requirement {stable_id} removed from document.")
}

/// Task-side outcome of [`unlink_removed_requirements`] (REQ-PLA-007).
#[derive(Debug, Default)]
pub(crate) struct RequirementUnlinkReport {
    /// removed stable_id -> ids of the tasks whose link to it was removed.
    unlinked: std::collections::BTreeMap<String, Vec<String>>,
    /// removed stable_id -> ids of the tasks whose link to it stays because it
    /// may point into a document that could not be read.
    kept: std::collections::BTreeMap<String, Vec<String>>,
    /// The slugs of the documents that could not be read.
    unreadable: String,
    /// `(task_id, title)` of tasks left with no requirement link at all.
    orphaned_tasks: Vec<(String, String)>,
    /// Links that were left in place, and why.
    warnings: Vec<String>,
}

impl RequirementUnlinkReport {
    /// `[{task_id, title}]` for the `orphaned_tasks` response field.
    fn orphaned_tasks_json(&self) -> Value {
        Value::Array(
            self.orphaned_tasks
                .iter()
                .map(|(task_id, title)| json!({ "task_id": task_id, "title": title }))
                .collect(),
        )
    }

    /// Rewrites the `REQUIREMENT_REMOVED` warning of every id whose task links
    /// were just removed or had to be kept: the sync-time text ("links are
    /// never deleted automatically", "use handoff_update_task") is only true
    /// for the other ids.
    fn annotate_removed_warnings(&self, warnings: &mut [StructuredWarning]) {
        let ids: BTreeSet<&String> = self.unlinked.keys().chain(self.kept.keys()).collect();
        for stable_id in ids {
            let prefix = requirement_removed_prefix(stable_id);
            let mut message = prefix.clone();
            let mut hints = Vec::new();
            if let Some(tasks) = self.unlinked.get(stable_id) {
                message.push_str(&format!(
                    " Unlinked tasks: [{}]. Task status was not changed.",
                    tasks.join(", ")
                ));
                hints.push(
                    "Task-side requirement links to the removed requirement were removed \
                     automatically; tasks left without any requirement link are listed in \
                     orphaned_tasks. Close or relink them as appropriate."
                        .to_string(),
                );
            }
            if let Some(tasks) = self.kept.get(stable_id) {
                message.push_str(&format!(
                    " Links kept for tasks [{}]: they may belong to a document that is missing \
                     or unreadable ({}).",
                    tasks.join(", "),
                    self.unreadable
                ));
                hints.push(format!(
                    "Make the document(s) {} readable first: handoff_update_task does not \
                     unlink these while they cannot be read. If the requirement turns out not \
                     to be defined there either, remove the links with \
                     handoff_update_task(task={{id, requirement_ids: [...]}}).",
                    self.unreadable
                ));
            }
            for w in warnings
                .iter_mut()
                .filter(|w| w.code == CODE_REQUIREMENT_REMOVED && w.message.starts_with(&prefix))
            {
                w.message = message.clone();
                w.fix_hint = Some(hints.join(" "));
            }
        }
    }
}

/// REQ-PLA-007: for every stable_id in `removed` that no document owns anymore
/// (checked against the corpus *after* the saving document was written, so a
/// requirement merely moved to another document keeps its links), removes the
/// `requirement` `task_links` entry from every task that referenced it, and
/// reports the tasks left with no requirement link at all as orphaned.
///
/// Only the task's `task_links` (and `updated_at`) change — never its status:
/// closing an orphaned task is the user's call.
fn unlink_removed_requirements(
    handoff: &Path,
    removed: &[String],
    corpus: &mut CallDocs<'_>,
) -> Result<RequirementUnlinkReport> {
    let mut report = RequirementUnlinkReport::default();
    if removed.is_empty() {
        return Ok(report);
    }

    let set = corpus.set()?;
    let (_, gone, _) = resolve_stable_ids_in(set.docs(), removed);
    if gone.is_empty() {
        return Ok(report);
    }
    let read = ReadDocs::of(set);
    report.unreadable = read.unreadable();

    // The document is already saved: whatever cannot be read or written is
    // reported and the other tasks are still unlinked.
    let tasks_dir = handoff.join("tasks");
    let scan = TaskScan::load(&tasks_dir)?;
    for reason in &scan.unreadable {
        report.warnings.push(format!(
            "could not read a task ({reason}): if it links a removed requirement ({}), that \
             link is still there; remove it once the task can be read \
             (handoff_trace_lint's task_link_dangling rule reports it)",
            gone.join(", ")
        ));
    }

    let mut gone_by_task: std::collections::BTreeMap<&str, Vec<&str>> =
        std::collections::BTreeMap::new();
    for stable_id in &gone {
        for (task_id, task) in scan.tasks.get(stable_id).into_iter().flatten() {
            if read.links_into_unread(&task.task_links, stable_id) {
                report.warnings.push(format!(
                    "{stable_id} was not unlinked from task {task_id}: its link may belong to a \
                     document that is missing or unreadable ({})",
                    read.unreadable()
                ));
                report
                    .kept
                    .entry(stable_id.to_string())
                    .or_default()
                    .push(task_id.to_string());
                continue;
            }
            gone_by_task
                .entry(task_id.as_str())
                .or_default()
                .push(stable_id.as_str());
        }
    }

    for (task_id, labels) in &gone_by_task {
        match unlink_task_from(handoff, task_id, labels) {
            Ok(None) => continue,
            Ok(Some(task)) => {
                if !task.task_links.iter().any(|l| l.link_type == "requirement") {
                    report.orphaned_tasks.push((task.id, task.title));
                }
            }
            Err(e) => {
                report.warnings.push(format!(
                    "could not unlink {} from task {task_id}: {e:#}",
                    labels.join(", ")
                ));
                continue;
            }
        }
        for label in labels {
            report
                .unlinked
                .entry(label.to_string())
                .or_default()
                .push(task_id.to_string());
        }
    }
    Ok(report)
}

/// Removes the requirement links to `labels` from `task_id` and returns the
/// task as written; `None` when it no longer exists.
fn unlink_task_from(handoff: &Path, task_id: &str, labels: &[&str]) -> Result<Option<TaskData>> {
    let changes = TaskLinkChanges {
        remove_labels: labels.to_vec(),
        ..Default::default()
    };
    if !apply_requirement_reverse_links(handoff, task_id, None, &changes)? {
        return Ok(None);
    }
    let Some(task_dir) = find_task_dir_by_id(&handoff.join("tasks"), task_id)? else {
        return Ok(None);
    };
    Ok(read_task(&task_dir)?.map(|(data, _status)| data))
}

/// t391.3 (DS-P4-004/005): builds the structured diagnostics for one layer
/// sync's `added`/`removed` stable_ids.
///
/// - one `NEW_REQUIREMENT_DETECTED` (info) with every added id that no task
///   links yet: a task per requirement is not what is asked for. An id that
///   already has task links is a requirement that *reappeared* (moved from another document, or an undone removal) — nothing to
///   "consider creating" for it.
/// - `REQUIREMENT_REMOVED` (warning) for every removed id, naming every task
///   whose `task_links` still reference it (the union of the dropped
///   `SubItem.task_ids` and the task-side scan). Task links are never
///   deleted here (see the rework-round-2 note in [`sync_layer_items_local`]).
fn requirement_change_warnings(
    doc_id: &str,
    added: &[String],
    removed: &[String],
    removed_task_ids: &HashMap<String, Vec<String>>,
    by_stable_id: &HashMap<String, std::collections::BTreeSet<String>>,
) -> Vec<StructuredWarning> {
    let mut out = Vec::new();
    let unlinked: Vec<String> = added
        .iter()
        .filter(|id| by_stable_id.get(*id).is_none_or(|tasks| tasks.is_empty()))
        .cloned()
        .collect();
    if !unlinked.is_empty() {
        // The documents are being written here, so that they cannot be read to
        // tell whether there is a plan.
        let hint = "With a plan: name them in `- covers:` of the item that is to carry them out; \
                    its tasks are made when it is started. Without one: \
                    handoff_trace_tasks(mode: \"propose\", items: [...]) gathers what the tasks \
                    need; one task may carry out several requirements.";
        out.push(StructuredWarning {
            severity: "info".to_string(),
            code: CODE_NEW_REQUIREMENT.to_string(),
            message: format!("{} new requirement(s) have no task yet.", unlinked.len()),
            fix_hint: Some(hint.to_string()),
            affected_doc_ids: vec![doc_id.to_string()],
            affected_items: unlinked,
        });
    }
    for stable_id in removed {
        let mut tasks: std::collections::BTreeSet<String> =
            by_stable_id.get(stable_id).cloned().unwrap_or_default();
        if let Some(prior) = removed_task_ids.get(stable_id) {
            tasks.extend(prior.iter().cloned());
        }
        let task_list = tasks.into_iter().collect::<Vec<_>>().join(", ");
        out.push(StructuredWarning {
            severity: "warning".to_string(),
            code: CODE_REQUIREMENT_REMOVED.to_string(),
            message: format!(
                "{} Affected tasks: [{task_list}]. \
                 Use handoff_update_task(task={{id, requirement_ids: [...]}}) to clean up links \
                 (plan_items for an item of a plan).",
                requirement_removed_prefix(stable_id)
            ),
            fix_hint: Some(
                "Task links are never deleted automatically (the requirement may only have moved \
                 to another document); it shows as a dangling gap in trace_report until you \
                 remove it via handoff_update_task (requirement_ids, or plan_items for an item of \
                 a plan)."
                    .to_string(),
            ),
            affected_doc_ids: vec![doc_id.to_string()],
            affected_items: Vec::new(),
        });
    }
    out
}

/// Those of `ids` that are requirements: not the steps of a plan, and nothing
/// that details or verifies a requirement. Work is planned from these.
fn requirements_among(
    doc: &DocMetadata,
    registry: &LayerRegistry,
    ids: Vec<String>,
) -> Vec<String> {
    if doc.doc_type == crate::roadmap::PLAN_DOC_TYPE {
        return Vec::new();
    }
    let layers: HashMap<&str, &str> = doc
        .verification
        .iter()
        .flat_map(|v| &v.items)
        .flat_map(|item| &item.sub_items)
        .filter_map(|s| {
            let layer = s.layer.as_deref().or(doc.layer.as_deref())?;
            Some((s.stable_id.as_deref()?, layer))
        })
        .collect();
    ids.into_iter()
        .filter(|id| {
            layers
                .get(id.as_str())
                .and_then(|layer| registry.get(layer))
                .is_some_and(|l| l.side == LayerSide::Left && l.level == REQUIREMENT_LEVEL)
        })
        .collect()
}

/// The subset of `added` (stable_ids that newly appeared in `doc`) that
/// `NEW_REQUIREMENT_DETECTED` should announce: leaf definitions an author
/// wrote, i.e. not
/// - an implicit acceptance-verification item (`REQ-001#AC1`, generated from
///   its parent's acceptance criteria — `implicit_of`), nor
/// - a composite node (declared `kind: group`, or named as `parent` by
///   another item of this document), whose coverage rolls up from its leaves
///   (SPEC-TREE-014) — "create a task for it" is advice for the leaves.
///
/// A parent whose children live in another document is only recognised as a
/// composite once it is declared `kind: group` (or a child is in this
/// document); the sync has no cross-document view to look further.
fn leaf_definition_ids(doc: &DocMetadata, added: &[String]) -> Vec<String> {
    let Some(v) = &doc.verification else {
        return Vec::new();
    };
    let subs: HashMap<&str, &SubItem> = v
        .items
        .iter()
        .flat_map(|i| &i.sub_items)
        .filter_map(|s| Some((s.stable_id.as_deref()?, s)))
        .collect();
    let tree_parents: HashSet<&str> = subs
        .values()
        .flat_map(|s| s.tree_parents.iter().map(String::as_str))
        .collect();
    added
        .iter()
        .filter(|id| {
            subs.get(id.as_str()).is_some_and(|s| {
                s.implicit_of.is_none()
                    && s.tree_kind_decl != Some(TreeKindDecl::Group)
                    && !tree_parents.contains(id.as_str())
            })
        })
        .cloned()
        .collect()
}

/// The local (single-document) half of a layer sync: everything
/// `sync_layer_items_if_needed_reporting` does up to and including
/// `sync_layer_items_with_options` itself, plus every purely-local
/// consequence of that outcome (`added`'s task_ids restore, the
/// `removed_task_ids` informational warnings, the within-document duplicate-id
/// check) — but *not* `pending_baselines`'s cross-document resolution, which
/// this function returns to the caller instead of resolving itself (see
/// [`LocalLayerSync`]'s doc comment for why). `None` exactly when the
/// short-circuit applies (a non-layer document, or the body/config are
/// unchanged since the last sync) — matching
/// `sync_layer_items_if_needed`/`_reporting`'s own `None` contract.
pub(crate) fn sync_layer_items_local(
    handoff: &Path,
    doc: &mut DocMetadata,
    body: &str,
    now: &str,
    structural_change: bool,
    warnings: &mut Vec<String>,
) -> Option<LocalLayerSync> {
    doc.layer.as_ref()?;
    // M2-04 (wiki/260-vmodel-m2-design.md E7): config/registry — and the
    // `layer_sync_stamp` derived from them — must be computed *before* the
    // short-circuit below, since a sync-affecting config change (E7's
    // subset: the layer registry, `[trace.id_prefixes]`, the default profile
    // name, any profile's `implicit_acceptance`) must force a resync even
    // when the body's raw bytes are unchanged. `read_config`+
    // `LayerRegistry::build` are both small/O(project config size), not
    // O(corpus) — cheap enough to pay unconditionally here, unlike
    // `parse_layer_body`'s O(document size) cost the short-circuit below
    // still exists to avoid on the common metadata-only-save path (see
    // `doc_save_layer_metadata`'s perf_budget entry).
    // M3 (wiki/270-vmodel-m3-design.md §2.2, FR-307): also carries
    // `config.assignees` (the `[assignees.<key>]` roster) for the `assignee`
    // validation pass below — a missing `config.toml` is "no roster
    // configured" (every assignee key then warns), same "no config file is
    // simply nothing configured yet" policy `trace_lint.rs`'s
    // `load_trace_lint_config` doc comment describes; an unparsable one falls
    // back the same way but is reported once via `read_config_lenient`.
    let (read_config_result, config_warning) = read_config_lenient(handoff);
    push_config_warning(warnings, config_warning);
    let trace_config = read_config_result
        .as_ref()
        .map(|c| c.trace.clone())
        .unwrap_or_default();
    // REQ-MS-ITEM-001: the `[milestones.<name>]` names, for the `milestone`
    // validation pass below (same "no config = nothing registered" policy as
    // the assignee roster).
    let (assignee_roster, milestone_names): (_, HashSet<String>) = read_config_result
        .map(|c| (c.assignees, c.milestones.into_keys().collect()))
        .unwrap_or_default();
    let registry = LayerRegistry::build(&trace_config.layer);
    let stamp = compute_layer_sync_stamp(&registry, &trace_config);

    let raw_hash = lexsim::fnv1a_hex(body.as_bytes());
    let already_synced = !structural_change
        && doc.verification.is_some()
        && doc.source.body_raw_hash.as_deref() == Some(raw_hash.as_str())
        && doc.source.layer_sync_stamp.as_deref() == Some(stamp.as_str());
    if already_synced {
        return None;
    }
    warnings.extend(registry.warnings.clone());
    let (implicit_acceptance, profile_warnings) =
        resolve_doc_implicit_acceptance(doc, &trace_config, &registry);
    warnings.extend(profile_warnings);
    let outcome = sync_layer_items_with_options(
        doc,
        body,
        &registry,
        &trace_config.id_prefixes,
        now,
        implicit_acceptance,
    );
    // M2-06: captured before `outcome.warnings` is moved out below —
    // `def_changed` (§2.5 step 5/§4.11) is this function's own return value.
    let def_changed = outcome.def_changed.clone();
    let synced = outcome.synced;
    warnings.extend(outcome.warnings);
    doc.source.body_raw_hash = Some(raw_hash);
    doc.source.layer_sync_stamp = Some(stamp);

    // Only a sync that actually ran can have produced "zero items": an
    // unregistered layer leaves `doc.verification` untouched (`synced: false`).
    let zero_item_warning = if synced {
        zero_item_warning(doc, &registry, &trace_config.id_prefixes)
    } else {
        None
    };

    // M3 (wiki/270-vmodel-m3-design.md §3.2, M3-03, FR-406): automatic
    // approval rollback — every item in `def_changed` (its `def_hash` just
    // moved, §2.5 step 5) whose `approval` is not already `"draft"` is reset
    // to `"draft"`. `approved_hash` is deliberately left untouched (§2.3:
    // "前回の承認時のハッシュ" — a historical marker, not a liveness flag
    // paired with `approval`). A brand-new item (`def_changed` also includes
    // first-sync creations) has `approval: None` and is skipped — there is
    // nothing to roll back for an item that was never approved in the first
    // place.
    let mut approval_reset: Vec<String> = Vec::new();
    if !def_changed.is_empty() {
        if let Some(v) = doc.verification.as_mut() {
            let changed: HashSet<&str> = def_changed.iter().map(String::as_str).collect();
            for item in v.items.iter_mut() {
                for sub in item.sub_items.iter_mut() {
                    let Some(id) = sub.stable_id.as_deref() else {
                        continue;
                    };
                    if !changed.contains(id) {
                        continue;
                    }
                    if matches!(sub.approval.as_deref(), Some("review") | Some("approved")) {
                        sub.approval = Some("draft".to_string());
                        approval_reset.push(id.to_string());
                    }
                }
            }
        }
    }

    // M3 (wiki/270-vmodel-m3-design.md §2.2, FR-307): every `- assignee:
    // <key>` this sync just (re)parsed must reference a `[assignees.<key>]`
    // roster entry in `config.toml` — an unregistered key is still stored as
    // authored (never rejected, `layer_sync.rs` has no roster to validate
    // against anyway), but warns here, where the roster is available.
    if let Some(v) = &doc.verification {
        for item in &v.items {
            for sub in &item.sub_items {
                let Some(key) = sub.assignee.as_deref() else {
                    continue;
                };
                if !assignee_roster.contains_key(key) {
                    let id = sub.stable_id.as_deref().unwrap_or("?");
                    warnings.push(format!(
                        "item {id}: assignee {key:?} has no [assignees.{key}] roster entry in \
                         config.toml"
                    ));
                }
            }
        }
    }

    // SPEC-PLN-003: only a plan item covers requirements.
    if doc.doc_type != crate::roadmap::PLAN_DOC_TYPE {
        let subs = doc
            .verification
            .iter_mut()
            .flat_map(|v| &mut v.items)
            .flat_map(|item| &mut item.sub_items);
        for sub in subs.filter(|sub| !sub.covers.is_empty()) {
            sub.covers.clear();
            warnings.push(format!(
                "item {}: `- covers:` has no effect, because this document is not a plan \
                 (doc_type plan)",
                sub.stable_id.as_deref().unwrap_or("?")
            ));
        }
    }

    // REQ-MS-ITEM-001 (AC4): every `- milestone: <name>` this sync just
    // (re)parsed must name a `[milestones.<name>]` definition in
    // `config.toml`; an unknown name is stored as authored but warns.
    if let Some(v) = &doc.verification {
        for item in &v.items {
            for sub in &item.sub_items {
                let Some(name) = sub.milestone.as_deref() else {
                    continue;
                };
                if !milestone_names.contains(name) {
                    let id = sub.stable_id.as_deref().unwrap_or("?");
                    warnings.push(unregistered_milestone_warning(&format!("item {id}"), name));
                }
            }
        }
    }

    // t360.41 (M-S12 reviewer follow-up, wiki/220 §2.5): a requirement moved
    // to another document (or an undone removal) reappears with a freshly
    // empty `SubItem.task_ids` — layer sync has no memory of the task-side
    // links a *previous* incarnation of this stable_id held, and the review's
    // own repro moves a requirement into a *brand-new* document (saved
    // before the old copy is removed), so this cannot be narrowed to "only a
    // resync of a document that already had a matrix" without missing that
    // exact case. Left alone, `SubItem.task_ids` stays empty (and
    // `_requirements_summary.json` keeps reporting it that way) until the
    // next task mutation happens to touch one of its links, or a full
    // `rebuild_item_task_ids_full` self-repair runs. Restoring it here,
    // scoped to only `outcome.added`'s stable_ids (typically zero or one),
    // closes that gap immediately — at the cost of one task-corpus scan
    // whenever a layer sync introduces at least one stable_id this document
    // didn't already have (including first-time creation of a layer
    // document with any items at all). Measured against `perf_budget`'s
    // PR-4 (single-item update latency) — see this task's dev report.
    // t391.3: `removed` ids need the same task-corpus scan (to name every task
    // still linking them in `REQUIREMENT_REMOVED`), so one scan serves both.
    let mut by_stable_id: HashMap<String, std::collections::BTreeSet<String>> = HashMap::new();
    let mut task_scan = None;
    if !outcome.added.is_empty() || !outcome.removed.is_empty() {
        match TaskScan::load_complete(&handoff.join("tasks")) {
            Ok(scan) => {
                for (stable_id, linked) in &scan.tasks {
                    by_stable_id.insert(stable_id.clone(), linked.keys().cloned().collect());
                }
                task_scan = Some(scan);
            }
            Err(e) => warnings.push(format!(
                "failed to scan task links for added/removed requirement(s) {:?}/{:?}: {e:#}",
                outcome.added, outcome.removed
            )),
        }
    }
    if let Some(scan) = task_scan.as_ref().filter(|_| !outcome.added.is_empty()) {
        // An added id may also be defined by a document that cannot be read;
        // the tasks linking that copy stay with it.
        let read = read_docs_if_linked_elsewhere(handoff, scan, &outcome.added, &doc.id, warnings);
        if let Some(v) = doc.verification.as_mut() {
            let wanted: HashSet<&str> = outcome.added.iter().map(String::as_str).collect();
            for item in v.items.iter_mut() {
                for sub in item.sub_items.iter_mut() {
                    let Some(id) = sub.stable_id.as_deref() else {
                        continue;
                    };
                    if !wanted.contains(id) {
                        continue;
                    }
                    let elsewhere = read.as_ref().is_some_and(|read| {
                        scan.tasks.get(id).into_iter().flatten().any(|(_, task)| {
                            task.task_links.iter().any(|l| {
                                l.target != doc.id
                                    && link_counts(l, id, None)
                                    && read.may_be_unread(&l.target)
                            })
                        })
                    });
                    if elsewhere {
                        warnings.push(format!(
                            "task_ids of {id} were not restored: a task links it in a document \
                             that is missing or unreadable"
                        ));
                        continue;
                    }
                    if let Some(task_ids) = by_stable_id.get(id) {
                        sub.task_ids = task_ids.iter().cloned().collect();
                    }
                }
            }
        }
    }

    // wiki/220 §2.4 step 6 / §2.5, rework round 2 (MAJOR fix from the M1
    // adversarial review, replacing t360.7's original auto-unlink here):
    // layer sync must never write to task files. The task side
    // (`TaskData.task_links`) is the authority (D3, §2.5) and is keyed by
    // `label` (stable_id) with `doc_id` only a hint — a requirement that
    // moves to a different document, or is removed and undone in the same
    // edit session, re-resolves by label alone the moment it reappears
    // anywhere in the corpus. The pre-fix code below used to call
    // `remove_stale_reverse_links` for every task in
    // `outcome.removed_task_ids`, permanently deleting the task-side link
    // the instant a body item vanished from *this* sync — which silently
    // lost data on a plain "move requirement to another document" edit
    // (reproduced on the real binary: moving REQ-005 from doc A to doc B
    // dropped t1's link to it) or a delete-then-undo of the same heading.
    //
    // Now: only the `SubItem` itself is dropped (`outcome.removed`, already
    // folded into `warnings` above as `removed: [ids]`). A task that still
    // references a removed id via `task_links` becomes a genuinely dangling
    // reverse link — surfaced as a gap by `trace_report`/`trace_slice` and
    // removable through `update_task(requirement_ids)` per §2.5 — instead of
    // being silently deleted here. `outcome.removed_task_ids` (which removed
    // ids still had linked tasks) now only drives the purely informational
    // warning below; it must never again drive a task-file write.
    // REQ-PLA-007 (t-pla.4): the unlink itself is deliberately not done here —
    // this function only sees the in-memory document, before it is written.
    // `handle_doc_save` calls [`unlink_removed_requirements`] after the write,
    // when "no document owns the id anymore" (the moved-requirement guard
    // above) can be decided against the real corpus.
    // t391.3 (DS-P4-004/005): the same facts, as machine-readable
    // `NEW_REQUIREMENT_DETECTED` / `REQUIREMENT_REMOVED` diagnostics.
    // A failed task-link scan leaves `by_stable_id` empty, which would read as
    // "no task links any added id" and announce reappeared requirements as new.
    // Unknown is not "unlinked": announce nothing (the scan failure itself was
    // already pushed to `warnings`). `REQUIREMENT_REMOVED` still goes out — it
    // is built from `removed_task_ids`, which does not depend on the scan.
    let task_scan_failed = task_scan.is_none();
    let announced = if task_scan_failed {
        Vec::new()
    } else {
        requirements_among(doc, &registry, leaf_definition_ids(doc, &outcome.added))
    };
    let requirement_warnings = requirement_change_warnings(
        &doc.id,
        &announced,
        &outcome.removed,
        &outcome.removed_task_ids,
        &by_stable_id,
    );

    if let Some(v) = &doc.verification {
        warnings.extend(duplicate_stable_id_warnings_within_doc(v));
    }

    Some(LocalLayerSync {
        def_changed,
        created: outcome.added.clone(),
        approval_reset,
        pending: outcome.pending_baselines,
        registry,
        config_id_prefixes: trace_config.id_prefixes,
        requirement_warnings,
        removed_requirements: outcome.removed,
        zero_item_warning,
    })
}

/// Structured warning code for a layer document whose sync produced no
/// body-origin item (FR-ZSW-001).
const CODE_ZERO_ITEMS: &str = "DIAG-D002";

/// FR-ZSW-001: `DIAG-D002` when a layer sync left `doc` with zero body-origin
/// `SubItem`s — typically headings using an ID prefix the layer does not allow
/// (`RB4-P-001` parses as prefix `RB`), which `layer_parse` otherwise drops
/// silently. Lists the layer's effective prefixes (defaults plus
/// `[trace.id_prefixes]`) so the author can fix the heading or register the
/// prefix.
fn zero_item_warning(
    doc: &DocMetadata,
    registry: &LayerRegistry,
    config_id_prefixes: &HashMap<String, Vec<String>>,
) -> Option<StructuredWarning> {
    let layer = doc.layer.as_deref()?;
    let has_body_item = doc.verification.as_ref().is_some_and(|v| {
        v.items
            .iter()
            .flat_map(|i| &i.sub_items)
            .any(|s| s.origin.as_deref() == Some("body"))
    });
    if has_body_item {
        return None;
    }
    let prefixes = registry.id_prefixes_for(layer, config_id_prefixes);
    Some(StructuredWarning {
        severity: "warning".to_string(),
        code: CODE_ZERO_ITEMS.to_string(),
        message: format!(
            "Layer '{layer}' document has 0 ID-prefixed items. Headings must use the format \
             `### <PREFIX>-<NUMBER> <title>`."
        ),
        fix_hint: Some(format!(
            "Registered prefixes for layer '{layer}': [{}]. Register custom prefixes via \
             [trace.id_prefixes.{layer}] in config.toml.",
            prefixes.join(", ")
        )),
        affected_doc_ids: vec![doc.id.clone()],
        affected_items: Vec::new(),
    })
}

/// Structured warning code for a `plan` document that has neither a layer nor
/// any `SubItem` (FR-RM-003).
const CODE_PLAN_NOT_IN_ROADMAP: &str = "DIAG-D003";

/// FR-RM-003: `DIAG-D003` when a `plan` document is saved with no `layer` and
/// no `SubItem`, so the Roadmap tab has nothing to show for it. Distinct from
/// `DIAG-D001` (no layer, V-model traceability) and `DIAG-D002` (layer set but
/// no body item). Never emitted for other `doc_type`s.
fn plan_roadmap_warning(doc: &DocMetadata) -> Option<StructuredWarning> {
    if doc.doc_type != "plan" || doc.layer.is_some() {
        return None;
    }
    let has_sub_items = doc
        .verification
        .as_ref()
        .is_some_and(|v| v.items.iter().any(|i| !i.sub_items.is_empty()));
    if has_sub_items {
        return None;
    }
    Some(StructuredWarning {
        severity: "warning".to_string(),
        code: CODE_PLAN_NOT_IN_ROADMAP.to_string(),
        message: "Plan document has no layer and no SubItems. It will not appear in the \
                  Roadmap tab of handoff-vscode."
            .to_string(),
        fix_hint: Some(
            "To display this plan in the Roadmap tab, set a layer (e.g. layer=\"requirement\") \
             and use ID-prefixed headings (e.g. ### FR-001 Feature name). Alternatively, the \
             Roadmap falls back to milestone-based progress when no SubItems exist."
                .to_string(),
        ),
        affected_doc_ids: vec![doc.id.clone()],
        affected_items: Vec::new(),
    })
}

/// Structured warning code for plan `SubItem`s that lack an `order` or a
/// `milestone` (FR-PLA-003).
const CODE_PLAN_ITEM_ATTRS: &str = "DIAG-D004";

/// FR-PLA-003: `DIAG-D004` for a `plan` document whose `SubItem`s (those with
/// a `stable_id`) have no `order`, or no effective `milestone` (the item's own
/// or the document-level one). One warning per missing attribute, listing the
/// `stable_id`s in `affected_items`. Informational only — the save is never
/// blocked — and never emitted for other `doc_type`s. A project that defines no
/// milestone (`has_milestones`) is not asked for one.
fn plan_item_attribute_warnings(doc: &DocMetadata, has_milestones: bool) -> Vec<StructuredWarning> {
    if doc.doc_type != "plan" {
        return Vec::new();
    }
    let Some(verification) = &doc.verification else {
        return Vec::new();
    };
    let mut missing_order: Vec<String> = Vec::new();
    let mut missing_milestone: Vec<String> = Vec::new();
    for sub in verification.items.iter().flat_map(|i| &i.sub_items) {
        let Some(stable_id) = &sub.stable_id else {
            continue;
        };
        if sub.plan_order().is_none() {
            missing_order.push(stable_id.clone());
        }
        if sub.effective_milestone(doc).is_none() {
            missing_milestone.push(stable_id.clone());
        }
    }
    let mut out = Vec::new();
    if !missing_order.is_empty() {
        out.push(plan_attr_warning(
            doc,
            "order",
            "- order: 1",
            "the execution order used by the Roadmap and handoff_auto_schedule",
            missing_order,
        ));
    }
    if has_milestones && !missing_milestone.is_empty() {
        out.push(plan_attr_warning(
            doc,
            "milestone",
            "- milestone: <name>",
            "the milestone the Roadmap files it under (or pass the document-level `milestone` to doc_save)",
            missing_milestone,
        ));
    }
    out
}

/// Whether config.toml defines a milestone; true when that cannot be told.
fn defines_milestones(handoff: &Path) -> bool {
    let (config, problem) = crate::storage::config::read_config_lenient(handoff);
    problem.is_some() || config.is_none_or(|c| !c.milestones.is_empty())
}

fn plan_attr_warning(
    doc: &DocMetadata,
    attr: &str,
    example_line: &str,
    purpose: &str,
    affected_items: Vec<String>,
) -> StructuredWarning {
    StructuredWarning {
        severity: "warning".to_string(),
        code: CODE_PLAN_ITEM_ATTRS.to_string(),
        message: format!(
            "{} plan item(s) have no `{attr}` attribute: {}.",
            affected_items.len(),
            affected_items.join(", ")
        ),
        fix_hint: Some(format!(
            "Add `{example_line}` under each listed heading — {purpose}."
        )),
        affected_doc_ids: vec![doc.id.clone()],
        affected_items,
    }
}

/// M2-06 (wiki/260-vmodel-m2-design.md §4.11): like [`sync_layer_items_if_needed`]
/// above, but also returns the sync's own `LayerSyncOutcome::def_changed` ids
/// (`None` exactly when the plain function above would have returned `false`
/// — a non-layer document or the short-circuit applied; `Some(ids)` — `ids`
/// possibly empty when nothing's `def_hash` actually moved — whenever a real
/// sync ran). `handle_doc_save`/`handle_doc_update_section` use this to build
/// the `suspect_introduced` response summary without a second sync pass.
///
/// t360.20.28: now a thin wrapper over [`sync_layer_items_local`] plus an
/// *immediate* cross-document resolution pass against a fresh
/// `read_all_docs` — unchanged from this function's pre-split behavior. This
/// is still correct (and left alone) for every caller that reaches this
/// function: `handle_doc_save`/`handle_doc_update_section` sync exactly one
/// document per call, always assuming (per normal usage) that whatever it
/// refines/verifies is already synced from a prior call — the same
/// assumption `handle_trace_record`'s own bounded per-document loop
/// (`src/mcp/handlers/trace.rs`) makes. Only a *batch* caller that syncs
/// several never-before-synced layer documents together in one call
/// (`resync_direct_edited_layer_docs`) needs to defer resolution instead —
/// that caller uses [`sync_layer_items_local`] directly and never reaches
/// this wrapper.
fn sync_layer_items_if_needed_reporting(
    doc: &mut DocMetadata,
    body: &str,
    now: &str,
    structural_change: bool,
    corpus: &mut CallDocs<'_>,
    warnings: &mut Vec<String>,
    requirement_diag: &mut RequirementSyncDiag,
) -> Option<SyncChanges> {
    let handoff = corpus.handoff;
    let mut local = sync_layer_items_local(handoff, doc, body, now, structural_change, warnings)?;
    requirement_diag
        .warnings
        .append(&mut local.requirement_warnings);
    requirement_diag
        .warnings
        .extend(local.zero_item_warning.take());
    requirement_diag
        .removed
        .append(&mut local.removed_requirements);
    if !local.pending.is_empty() {
        match corpus.set() {
            Ok(corpus) => {
                if let Err(e) = resolve_pending_cross_doc_baselines(
                    handoff,
                    doc,
                    &local.pending,
                    &local.registry,
                    &local.config_id_prefixes,
                    corpus.docs(),
                ) {
                    warnings.push(format!(
                        "failed to resolve {} cross-document link baseline(s): {e:#}",
                        local.pending.len()
                    ));
                }
            }
            Err(e) => warnings.push(format!(
                "failed to resolve {} cross-document link baseline(s): {e:#}",
                local.pending.len()
            )),
        }
    }
    Some(local.changes())
}

/// §2.5 step 4 (M2-04): resolves every `pending` cross-document upstream
/// reference against `docs` and writes each resolved hash straight onto
/// `doc`'s own `SubItem::link_baselines` (`doc` is this call's own in-memory,
/// already-synced document — never re-read from disk here). An entry whose
/// upstream cannot be found anywhere, or is found but the owning document has
/// no parsed item for it (should not happen in practice — `pending` only
/// ever contains a base id `sync_layer_items_with_options` itself could not
/// resolve *locally*), is left unresolved: no `link_baselines` entry is
/// written for it (unbaselined, §4.1/§7 — never silently backfilled).
///
/// R-05 (wiki/260 §2.5's closing rule): always re-parses the owning
/// document's *current* on-disk body from scratch via `parse_layer_body`,
/// rather than trusting that document's possibly-stale stored
/// `SubItem.def_hash`/`acceptance` (`acceptance` doesn't even carry the AC's
/// hash — D1, §2.3) — a fresh parse is always today's truth regardless of
/// whether that other document's own `source.body_raw_hash`/
/// `layer_sync_stamp` happen to be current, closing "未同期の文書は同期し
/// てからハッシュを取る" without needing to persist that other document's
/// own resync.
///
/// `docs` (t360.20.28): the candidate corpus to search for each upstream's
/// owning document — **not** read from disk by this function itself anymore.
/// [`sync_layer_items_if_needed_reporting`] (the single-document callers)
/// passes the corpus of its call ([`CallDocs`]). `resync_direct_edited_layer_docs`
/// (`src/mcp/handlers/trace.rs`) instead passes a snapshot of its own
/// in-memory `DocSet` taken *after* every layer document in the same batch
/// has already run through [`sync_layer_items_local`] once — the only way a
/// sibling document that has never been through `doc_save` before this call
/// can be found as an owner at all (its on-disk frontmatter alone would show
/// no `origin=body` SubItems yet).
pub(crate) fn resolve_pending_cross_doc_baselines(
    handoff: &Path,
    doc: &mut DocMetadata,
    pending: &[PendingBaseline],
    registry: &LayerRegistry,
    config_id_prefixes: &HashMap<String, Vec<String>>,
    docs: &[DocMetadata],
) -> Result<()> {
    resolve_pending_cross_doc_baselines_with_bodies(
        handoff,
        doc,
        pending,
        registry,
        config_id_prefixes,
        docs,
        &HashMap::new(),
    )
}

/// Like [`resolve_pending_cross_doc_baselines`], but a candidate document
/// whose id is a key in `body_overrides` is resolved against that in-memory
/// body instead of `read_doc_body`-ing it off disk (t360.20.14/M2-14 rework
/// round 2, MAJOR fix). The two existing single-document callers
/// (`sync_layer_items_if_needed_reporting`, `resync_direct_edited_layer_docs`)
/// never change a document's body themselves before calling this — their
/// candidates' on-disk bodies are always already current — so
/// [`resolve_pending_cross_doc_baselines`] keeps calling this with an empty
/// override map, preserving their exact pre-existing behavior.
/// `handoff_trace_update`'s own multi-document `upsert_item` batch
/// (`trace_update.rs`'s `apply_upsert_ops`) is the one caller whose upstream
/// documents' *new* bodies are not yet written to disk at cross-document
/// resolution time (deferred to a single end-of-call
/// `write_doc_with_body` per document, §4.8's "文書の書き込みは1リクエスト1
/// 文書1回") — without this override, a same-call downstream link's baseline
/// would resolve against the *stale* on-disk upstream body instead of the
/// new one just computed in memory.
pub(crate) fn resolve_pending_cross_doc_baselines_with_bodies(
    handoff: &Path,
    doc: &mut DocMetadata,
    pending: &[PendingBaseline],
    registry: &LayerRegistry,
    config_id_prefixes: &HashMap<String, Vec<String>>,
    docs: &[DocMetadata],
    body_overrides: &HashMap<String, String>,
) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let own_doc_id = doc.id.clone();
    let prefix_table = default_prefix_table(registry, config_id_prefixes);
    let mut parse_cache: HashMap<String, Vec<ParsedItem>> = HashMap::new();

    let mut resolved: HashMap<&str, Option<String>> = HashMap::new();
    for p in pending {
        if resolved.contains_key(p.upstream_ref.as_str()) {
            continue;
        }
        let (base_id, ac_label) = split_upstream_ref(&p.upstream_ref);
        let hash = resolve_upstream_ref_across_corpus(
            handoff,
            docs,
            &own_doc_id,
            &prefix_table,
            base_id,
            ac_label,
            &mut parse_cache,
            body_overrides,
        )?;
        resolved.insert(p.upstream_ref.as_str(), hash);
    }

    let Some(v) = doc.verification.as_mut() else {
        return Ok(());
    };
    for item in v.items.iter_mut() {
        for sub in item.sub_items.iter_mut() {
            let Some(id) = sub.stable_id.as_deref() else {
                continue;
            };
            for p in pending.iter().filter(|p| p.item == id) {
                if let Some(Some(hash)) = resolved.get(p.upstream_ref.as_str()) {
                    sub.link_baselines
                        .insert(p.upstream_ref.clone(), hash.clone());
                }
            }
        }
    }
    Ok(())
}

/// Splits an authored upstream reference (`"REQ-003"` or `"REQ-003#AC2"`,
/// §2.2) into its base id and, for a sub-reference, the AC label.
fn split_upstream_ref(r: &str) -> (&str, Option<&str>) {
    match r.split_once('#') {
        Some((base, label)) => (base, Some(label)),
        None => (r, None),
    }
}

/// Resolves `base_id`'s (optionally `ac_label`'s) current hash by scanning
/// `docs` (already loaded, no `read_all_docs` call of its own) for the
/// document that owns `base_id`, other than `own_doc_id` — always re-parsing
/// each candidate document's current on-disk body (never trusting a stored,
/// possibly-stale `def_hash`/`acceptance`, R-05, see
/// [`resolve_pending_cross_doc_baselines`]'s doc comment). Caches one
/// document's parse across multiple lookups in the same call (`parse_cache`,
/// keyed by doc id). Picks the first owning document found when the same
/// stable_id is (invalidly) defined in more than one document — that
/// ambiguity is already reported elsewhere (`duplicate_id`/cross-document
/// collision warnings); this function's only job is "best effort baseline, or
/// leave unbaselined", not re-diagnosing it. Returns `Ok(None)` when no other
/// document owns `base_id` at all (dangling reference), or the AC label
/// doesn't exist on the found item.
///
/// t360.20.29 (M2-S6 reviewer finding, wiki/260-vmodel-m2-design.md §2.5):
/// ownership is decided purely from each candidate's *freshly parsed* body
/// (`parse_cache`), never from `other.verification`'s stored `SubItem` list
/// (the pre-fix check this replaced). A layer document whose body was edited
/// directly on disk (adding a brand-new upstream item) but has not yet been
/// round-tripped through `doc_save`/any sync still has a stale stored
/// `verification` that simply has no `SubItem` for the new id at all — the
/// pre-fix ownership pre-check would skip straight past that document without
/// ever parsing it, so a downstream reference to the new item was left
/// unbaselined forever even once the owning document's body plainly contained
/// it. Every layer-bearing candidate is now parsed (cached, so at most once
/// per document across every `pending` ref this call resolves) and its
/// freshly-parsed item list is itself the ownership test, matching what the
/// hash-resolution step just below already did unconditionally.
#[allow(clippy::too_many_arguments)] // established codebase convention (see other call sites of this attribute); these are independent lookup-scoping values, not something a struct would meaningfully group without adding indirection for its own sake.
fn resolve_upstream_ref_across_corpus(
    handoff: &Path,
    docs: &[DocMetadata],
    own_doc_id: &str,
    prefix_table: &HashMap<String, Vec<String>>,
    base_id: &str,
    ac_label: Option<&str>,
    parse_cache: &mut HashMap<String, Vec<ParsedItem>>,
    body_overrides: &HashMap<String, String>,
) -> Result<Option<String>> {
    for other in docs {
        if other.id == own_doc_id {
            continue;
        }
        let Some(layer) = other.layer.clone() else {
            continue;
        };
        if !parse_cache.contains_key(&other.id) {
            // `body_overrides` (t360.20.14/M2-14 rework round 2): a body this
            // same caller already computed in memory but has not yet written
            // to disk — checked first so a same-call upstream change is seen
            // instead of the stale on-disk body. See
            // `resolve_pending_cross_doc_baselines_with_bodies`'s doc comment.
            let body = match body_overrides.get(&other.id) {
                Some(b) => Some(b.clone()),
                None => read_doc_body(handoff, &other.slug)?,
            };
            let Some(body) = body else {
                continue;
            };
            let parsed = parse_layer_body(&body, Some(&layer), prefix_table);
            parse_cache.insert(other.id.clone(), parsed.items);
        }
        let Some(items) = parse_cache.get(&other.id) else {
            continue;
        };
        let Some(item) = items.iter().find(|it| it.id == base_id) else {
            // Not defined in this candidate's current body at all — try the
            // next candidate (unlike a found-but-AC-missing match below,
            // which stops the search: see this function's "first owning
            // document found" tie-break).
            continue;
        };
        return Ok(match ac_label {
            Some(label) => item
                .acceptance
                .iter()
                .find(|a| a.label == label)
                .map(|a| a.ac_hash.clone()),
            None => Some(item.def_hash.clone()),
        });
    }
    Ok(None)
}

/// wiki/220 §4.2 (FR-105), extended to a single document (rework round 2,
/// MAJOR fix): after a layer sync rebuilds `doc.verification`, the same
/// `stable_id` can end up on more than one `SubItem` *within this one
/// document* — most commonly a pre-existing `origin=None` (legacy,
/// `req_import`/`add_item`-authored) SubItem and a freshly parsed
/// `origin=body` SubItem that happen to share an id (a document that had
/// `req_import` run on it before `layer` was ever set, whose body later
/// grows a heading that reuses the same id). `collect_all_stable_ids`'s
/// per-document dedup (`collect_stable_ids` returns a `HashSet`) cannot see
/// this — it only reports collisions *across* documents — so this is a
/// separate, single-document check.
fn duplicate_stable_ids_within_doc(v: &Verification) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut dupes: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for item in &v.items {
        for sub in &item.sub_items {
            if let Some(id) = sub.stable_id.as_deref() {
                if !seen.insert(id) {
                    dupes.insert(id.to_string());
                }
            }
        }
    }
    dupes.into_iter().collect()
}

fn duplicate_stable_id_warnings_within_doc(v: &Verification) -> Vec<String> {
    duplicate_stable_ids_within_doc(v)
        .into_iter()
        .map(|id| {
            format!(
                "stable_id {id:?} is assigned to more than one SubItem within this document \
                 (e.g. a legacy item and a body item reusing the same id) — resolve_stable_ids \
                 will treat it as ambiguous until the duplicate is resolved by editing the body \
                 or the legacy item"
            )
        })
        .collect()
}

/// wiki/220 §4.2 (FR-105) applied to the M1 layer sync timing rule (§2.4):
/// called from `handle_doc_save`/`handle_doc_update_section` after a layer
/// sync actually ran (and the document was written to disk) to (1) warn
/// about any `stable_id` this document's body now shares with a *different*
/// document, and (2) refresh `_requirements_summary.json` from the same
/// freshly-loaded `DocSet` — step 7 of §2.4 ("summary regeneration"), which
/// is this task's own responsibility (only `rebuild_item_task_ids` moved to
/// t360.7). Loads the corpus exactly once (P-M3): the same `DocSet` backs
/// both the collision scan and the summary write.
///
/// M2-06 (wiki/260-vmodel-m2-design.md §4.11): also builds the
/// `suspect_introduced` response summary from `changed_ids` (the sync's own
/// `LayerSyncOutcome::def_changed`, §2.5 step 5) off this same already-loaded
/// `DocSet` — a 3rd reuse of the one corpus load, not a dedicated pass.
/// Returns `None` when `changed_ids` is empty (`doc_verify(sync)`'s own call
/// site passes it through but ignores the result — §4.11's table names only
/// `doc_save`/`doc_update_section` as this summary's callers).
/// Renders `unreadable` (FR-804/E11, wiki/260-vmodel-m2-design.md §4.12) as
/// plain warning strings — the shared format every `DocSet::load`/
/// `read_all_docs_with_unreadable` consumer *other* than `handoff_doc_list`
/// (which has its own dedicated `{slug, error, line}` JSON field) folds into
/// its own `warnings[]` array, so a read path that drops into a corpus scan
/// never leaves an unparseable `_doc.*.md` vanishing without a trace
/// (t360.20.22).
pub(crate) fn unreadable_doc_warnings(unreadable: &[UnreadableDoc]) -> Vec<String> {
    unreadable
        .iter()
        .map(|u| match u.line {
            Some(line) => format!(
                "unreadable document {:?}: {} (line {line})",
                u.slug, u.error
            ),
            None => format!("unreadable document {:?}: {}", u.slug, u.error),
        })
        .collect()
}

/// `PLAN_COVERS_UNKNOWN`: what the items of the plan `own_doc_id` cover that is
/// no requirement, and so is never found missing.
pub(super) fn unknown_covers_warning(docs: &[DocMetadata], own_doc_id: &str) -> Option<String> {
    let subs = |doc: &'_ DocMetadata| -> Vec<SubItem> {
        doc.verification
            .iter()
            .flat_map(|v| &v.items)
            .flat_map(|item| &item.sub_items)
            .cloned()
            .collect()
    };
    let plan = docs.iter().find(|d| d.id == own_doc_id)?;
    let covered: BTreeSet<String> = subs(plan).into_iter().flat_map(|sub| sub.covers).collect();
    if covered.is_empty() {
        return None;
    }
    let requirements = crate::roadmap::requirement_ids(docs);
    let unknown: Vec<&str> = covered
        .iter()
        .map(String::as_str)
        .filter(|id| !requirements.contains(id))
        .collect();
    (!unknown.is_empty()).then(|| {
        format!(
            "Warning [PLAN_COVERS_UNKNOWN]: `covers` names what is no requirement: {}. Name the \
             ids of requirements, not of plan items, acceptance criteria or tests.",
            unknown.join(", ")
        )
    })
}

fn refresh_after_layer_sync(
    handoff: &Path,
    own_doc_id: &str,
    changes: &SyncChanges,
    warnings: &mut Vec<String>,
    corpus: &mut CallDocs<'_>,
) -> Result<Option<Value>> {
    let doc_set = corpus.set()?;
    // t360.20.22 (M2-S2 tester/reviewer/dev B finding, FR-804/E11): this
    // corpus read is the same corpus read `handoff_doc_list`'s own
    // `read_all_docs_with_unreadable` already reports `unreadable` from —
    // without this, a sibling document whose frontmatter fails to parse
    // simply vanished from every `doc_save`/`doc_update_section`/
    // `doc_verify(sync)` response with no trace at all, even though the
    // `DocSet` this call already loaded knew about it the whole time
    // (`DocSet::unreadable`, populated as the set reads each file regardless of
    // whether a caller reads it).
    warnings.extend(unreadable_doc_warnings(doc_set.unreadable()));
    let mut collisions: Vec<(String, Vec<String>)> = collect_all_stable_ids(doc_set.docs())
        .into_iter()
        .filter(|(_, owners)| owners.len() > 1 && owners.iter().any(|o| o == own_doc_id))
        .collect();
    collisions.sort_by(|a, b| a.0.cmp(&b.0));
    for (id, owners) in collisions {
        let others: Vec<&str> = owners
            .iter()
            .map(String::as_str)
            .filter(|o| *o != own_doc_id)
            .collect();
        warnings.push(format!(
            "stable_id {id:?} already exists in other document(s): {} — resolve_stable_ids will \
             treat it as ambiguous until resolved",
            others.join(", ")
        ));
    }
    warnings.extend(unknown_covers_warning(doc_set.docs(), own_doc_id));
    let suspect_introduced = suspect_introduced_summary(handoff, doc_set.docs(), changes)?;
    write_requirements_summary(handoff, doc_set.docs())?;
    Ok(suspect_introduced)
}

/// M2-06 (wiki/260-vmodel-m2-design.md §4.11): `doc_save`/`doc_update_section`'s
/// `suspect_introduced: {changed, links, tasks, reverify}` response summary
/// — `None` when `changed_ids` is empty (the common case: this sync's items
/// didn't define anything whose `def_hash` actually moved).
///
/// `links`/`tasks` are read straight off `docs` (already loaded by
/// `refresh_after_layer_sync`, not a second corpus read) — a downstream
/// item's own stored `SubItem.link_baselines`/`refines`/`verifies` for
/// `links`, its own stored `task_ids` for `tasks` — **never a task-file
/// read** (the table row's explicit "タスクファイルは読まない"), keeping
/// this on `doc_save`'s PR-3/PR-4 budget (§6). A `links` entry only fires
/// for a reference that already has a baseline that no longer matches the
/// changed item's new hash — an unbaselined reference, or one this function
/// can't currently resolve a current hash for, is never reported here
/// (§3.1/§3.2: unbaselined is a distinct, non-suspect classification, never
/// silently guessed).
///
/// `reverify` additionally does a plain, write-free read of
/// `runs/_latest.json` (deliberately *not* `runs::sync`, which can write that
/// cache — see the comment at the read site below) for exactly this call's
/// small `changed_ids`/`links` id set — restricted to (1) a changed id itself with a recorded `pass`
/// whose recorded `def_hash` no longer matches its own new hash (the
/// `result`-suspect case, §3.2), and (2) a `verifies`-typed `links` child
/// with a recorded `pass` (the link-suspect-implies-reverify case). This is
/// deliberately **not** the exhaustive `body_hash`-fallback comparison
/// `trace_suspect(action="list")`/`trace_report` perform for a pre-M2-02 run
/// with no `def_hash` recorded — that full derivation already exists on its
/// own PR-7 (<1s) budget; this cheap save-time summary simply omits a case
/// it can't resolve rather than guessing, and those tools remain the
/// authoritative source for a complete suspect/reverify listing.
/// M2-14 (wiki/260-vmodel-m2-design.md §4.8): visibility widened from
/// private to `pub(crate)` so `handoff_trace_update`'s `upsert_item` op
/// (`src/mcp/handlers/trace_update.rs`) can compute the same
/// `suspect_introduced` summary `doc_save`/`doc_update_section` already do,
/// after its own batched multi-document layer sync — the function itself is
/// unchanged (called, not modified, per this task's scope note).
pub(crate) fn suspect_introduced_summary(
    handoff: &Path,
    docs: &[DocMetadata],
    changes: &SyncChanges,
) -> Result<Option<Value>> {
    if changes.is_empty() {
        return Ok(None);
    }
    let changed_ids = &changes.def_changed;
    let changed_set: HashSet<&str> = changed_ids.iter().map(String::as_str).collect();

    // Current hash for each changed id, read back from the just-written
    // corpus (the document(s) this sync touched already landed on disk before
    // this function's caller loaded `docs`) — plus, for a changed item with
    // acceptance criteria, `ac_hash` under its `X#ACn` reference, which is
    // what an AC-level link's baseline was recorded from. Resolving that
    // through the parent (not the implicit `X#ACn` item) keeps AC-level links
    // reported under a profile with no implicit acceptance items.
    let mut current_hash: HashMap<String, &str> = HashMap::new();
    // The changed items whose criteria are known: a reference to another one is
    // to a criterion that was removed.
    let mut labels: HashMap<&str, HashSet<&str>> = HashMap::new();
    for d in docs {
        let Some(v) = &d.verification else { continue };
        for item in &v.items {
            for sub in &item.sub_items {
                let Some(id) = sub.stable_id.as_deref() else {
                    continue;
                };
                if !changed_set.contains(id) {
                    continue;
                }
                if let Some(hash) = sub.def_hash.as_deref() {
                    current_hash.insert(id.to_string(), hash);
                }
                labels
                    .entry(id)
                    .or_default()
                    .extend(sub.acceptance.iter().map(|ac| ac.label.as_str()));
                for ac in &sub.acceptance {
                    if let Some(hash) = ac.ac_hash.as_deref() {
                        current_hash
                            .entry(format!("{id}#{}", ac.label))
                            .or_insert(hash);
                    }
                }
            }
        }
    }

    let criterion_removed = |raw_ref: &str| {
        raw_ref
            .split_once('#')
            .and_then(|(base, label)| Some(!labels.get(base)?.contains(label)))
            .unwrap_or(false)
    };

    let mut links: Vec<(String, String, &'static str)> = Vec::new();
    let mut tasks: Vec<(String, String)> = Vec::new();
    for d in docs {
        let Some(v) = &d.verification else { continue };
        for item in &v.items {
            for sub in &item.sub_items {
                let Some(child_id) = sub.stable_id.as_deref() else {
                    continue;
                };
                let refs = sub
                    .refines
                    .iter()
                    .map(|r| (r, "refines"))
                    .chain(sub.verifies.iter().map(|r| (r, "verifies")));
                for (raw_ref, link_type) in refs {
                    let Some(baseline) = sub.link_baselines.get(raw_ref) else {
                        continue;
                    };
                    let current = match current_hash.get(raw_ref.as_str()) {
                        Some(current) => *current,
                        None if criterion_removed(raw_ref) => "",
                        None => continue,
                    };
                    if baseline != current {
                        links.push((child_id.to_string(), raw_ref.clone(), link_type));
                    }
                }
                if changed_set.contains(child_id) {
                    for t in &sub.task_ids {
                        tasks.push((t.clone(), child_id.to_string()));
                    }
                }
            }
        }
    }
    links.sort();
    tasks.sort();

    // R-05-adjacent (PR-3/PR-4, §4.11): a plain, un-reconciled read of
    // `runs/_latest.json` — never `runs::sync` (which would write the cache
    // on its very first materialization for a project with zero runs
    // recorded yet, adding a derived-file write `doc_save`/`doc_update_section`
    // never had before this task, see this task's dev report's "discovered
    // issues"/fix note). A run recorded but not yet folded into
    // `_latest.json` (should not happen in practice — `record_run` always
    // refreshes it synchronously) is simply invisible to this cheap summary;
    // `trace_suspect(action="list")`/`trace_report` remain authoritative.
    let latest = std::fs::read_to_string(handoff.join("runs").join("_latest.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<crate::storage::runs::LatestCache>(&s).ok())
        .unwrap_or_default();
    let mut reverify: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut stale_results = 0;
    for id in changed_ids {
        if let Some(latest_item) = latest.items.get(id) {
            if latest_item.result == "pass" {
                let stale = match latest_item.def_hash.as_deref() {
                    Some(recorded) => Some(recorded) != current_hash.get(id.as_str()).copied(),
                    None => false,
                };
                if stale {
                    stale_results += 1;
                    reverify.insert(id.clone());
                }
            }
        }
    }
    for (child, _upstream, link_type) in &links {
        if *link_type != "verifies" {
            continue;
        }
        if let Some(latest_item) = latest.items.get(child) {
            if latest_item.result == "pass" {
                reverify.insert(child.clone());
            }
        }
    }

    // `changed` is what existed before and moved; a first save would
    // otherwise list every item it created there, which says nothing about
    // downstream impact. Created and approval-reset items are reported on
    // their own.
    let created: std::collections::BTreeSet<&str> =
        changes.created.iter().map(String::as_str).collect();
    let changed: Vec<&String> = changed_ids
        .iter()
        .filter(|id| !created.contains(id.as_str()))
        .collect();
    let approval_reset: std::collections::BTreeSet<&String> =
        changes.approval_reset.iter().collect();

    let affected = !(links.is_empty() && tasks.is_empty() && reverify.is_empty());
    let marks =
        affected.then(|| change_marks(handoff, docs, &links, &tasks, stale_results, &reverify));

    let mut summary = json!({
        "changed": changed,
        "created": created,
        "approval_reset": approval_reset,
        "links": links
            .into_iter()
            .map(|(child, upstream, link_type)| json!({
                "child": child,
                "upstream": upstream,
                "type": link_type,
            }))
            .collect::<Vec<_>>(),
        "tasks": tasks
            .into_iter()
            .map(|(task, item)| json!({"task": task, "item": item}))
            .collect::<Vec<_>>(),
        "reverify": reverify.into_iter().collect::<Vec<_>>(),
    });
    if let Some(marks) = marks {
        summary["actionable"] = json!(marks.actionable);
        summary["informational"] = json!(marks.informational);
        if !marks.done_tasks.is_empty() {
            summary["done_tasks"] = marks
                .done_tasks
                .iter()
                .map(|(task, item)| json!({"task": task, "item": item}))
                .collect();
            summary["note"] = json!(DONE_TASKS_NOTE);
        }
    }
    Ok(Some(summary))
}

const DONE_TASKS_NOTE: &str =
    "done_tasks: finished work whose requirement changed. Decide whether \
     it needs a new task; it is not reported again.";

/// What the marks a change left mean now.
#[derive(Default)]
struct ChangeMarks {
    /// How many of them affect work in progress or a recorded pass.
    actionable: usize,
    /// How many do not.
    informational: usize,
    /// Finished tasks that implement something the change is about.
    done_tasks: std::collections::BTreeSet<(String, String)>,
}

impl ChangeMarks {
    fn add(&mut self, actionable: bool) {
        if actionable {
            self.actionable += 1;
        } else {
            self.informational += 1;
        }
    }
}

/// Sorts the marks a change left as `handoff_trace_suspect` does
/// (SPEC-SUS-001). `stale_results` counts the passes of the changed items
/// themselves, `passed` holds the verifications with a pass.
fn change_marks(
    handoff: &Path,
    docs: &[DocMetadata],
    links: &[(String, String, &'static str)],
    tasks: &[(String, String)],
    stale_results: usize,
    passed: &std::collections::BTreeSet<String>,
) -> ChangeMarks {
    let tasks_dir = handoff.join("tasks");
    let mut read: HashMap<String, Option<(TaskData, String)>> = HashMap::new();
    // The status of a task and its link to `item`; `None` when either is gone.
    let mut linked = |task: &str, item: &str| -> Option<(String, TaskLink)> {
        let (data, status) = read
            .entry(task.to_string())
            .or_insert_with(|| {
                let dir = find_task_dir_by_id(&tasks_dir, task).ok()??;
                read_task(&dir).ok()?
            })
            .as_ref()?;
        let link = data
            .links()
            .into_iter()
            .find(|l| l.link_type == "requirement" && l.label.as_deref() == Some(item))?;
        Some((status.clone(), link))
    };
    let in_progress = |status: &str| !matches!(status, "todo" | "done" | "skipped");
    let implements = |link: &TaskLink| link.role.as_deref() != Some("executes");
    let plan_items = collect_plan_item_ids(docs);
    let tasks_of: HashMap<&str, &Vec<String>> = docs
        .iter()
        .flat_map(|d| d.verification.iter())
        .flat_map(|v| &v.items)
        .flat_map(|i| &i.sub_items)
        .filter_map(|s| Some((s.stable_id.as_deref()?, &s.task_ids)))
        .collect();

    let mut marks = ChangeMarks {
        actionable: stale_results,
        ..Default::default()
    };
    for (task, item) in tasks {
        let Some((status, link)) = linked(task, item) else {
            continue;
        };
        if link.baseline_hash.is_some() {
            marks.add(in_progress(&status) && !plan_items.contains(item));
        }
        if status == "done" && implements(&link) && !plan_items.contains(item) {
            marks.done_tasks.insert((task.clone(), item.clone()));
        }
    }
    for (child, _, link_type) in links {
        if *link_type == "verifies" {
            marks.add(passed.contains(child));
            continue;
        }
        let mut worked_on = false;
        for task in tasks_of.get(child.as_str()).into_iter().copied().flatten() {
            let Some((status, link)) = linked(task, child) else {
                continue;
            };
            if implements(&link) {
                worked_on |= in_progress(&status);
                if status == "done" {
                    marks.done_tasks.insert((task.clone(), child.clone()));
                }
            }
        }
        marks.add(worked_on);
    }
    marks
}

/// The exact refusal message every write-guarded `doc_verify` action on a
/// layer document returns (wiki/220-vmodel-integration-design.md §2.3): body-
/// owned `SubItem` fields (`description`, `layer`, `refines`, `verifies`,
/// `method`, `priority`, `test_refs`) are defined by the Markdown body, not
/// writable through `doc_verify` — editing the body and re-saving is the
/// only path.
pub(crate) const LAYER_BODY_EDIT_GUARD_MSG: &str =
    "This is a layer document; body-owned fields (description/layer/refines/verifies/method/priority/test_refs) are defined by the Markdown body — 本文を編集してください (edit the body and save it, rather than calling this action)";

/// `doc_type`s that can carry a V-model `layer`; `doc_save` emits `DIAG-D001`
/// when one of these has none (t390.2). `adr`/`guide`/`note` are excluded.
/// `plan` joins `spec`/`design` (REQ-PLA-002).
const LAYERABLE_DOC_TYPES: &[&str] = &["spec", "design", "plan"];

/// Bonus added to a document's BM25 score when one of its `scope_paths` is a
/// prefix of one of the query's `file_paths`. Mirrors `memory.rs`'s
/// `SCOPE_PATH_BONUS` — kept as a separate constant since the two features
/// tune independently even though the value happens to match today.
const SCOPE_PATH_BONUS: f64 = 2.0;

/// Default relevance floor for `doc_list(query=...)`. Kept at 0.0 (no floor)
/// since `doc_list` is an explicit search the caller controls via `query`
/// presence/absence, unlike `memory_query`'s hook-driven auto-injection which
/// needs a floor to avoid noise.
const DOC_QUERY_MIN_SCORE: f64 = 0.0;

fn new_doc_id() -> String {
    format!("doc-{}", chrono::Utc::now().format("%Y%m%d-%H%M%S-%6f"))
}

/// Resolve a document by either its file-naming `slug` or its stable `id`
/// (spec instructs `doc_get`/`doc_delete`/etc. to accept either). Tries the
/// direct slug-keyed file lookup first (cheap, no scan), falling back to a
/// full `id` scan so callers that only recorded a document's `id` (e.g. from
/// a `related`/`parent_id` reference) can still resolve it.
fn resolve_doc(handoff: &Path, slug_or_id: &str) -> Result<Option<DocMetadata>> {
    // Hashed: most call sites of `resolve_doc` operate on exactly one
    // document (doc_get, doc_reassemble, ...) and genuinely need a
    // trustworthy hash, so eagerly computing it costs nothing extra compared
    // to before t370.8 introduced laziness at the corpus-scan level (P-M1,
    // wiki/240-performance-design.md §4). `handoff_doc_verify` is the
    // exception for actions that never look at a hash at all — see
    // [`resolve_doc_for_verify`] (t370.12, PR-4): at JA scale (~1.25MB
    // documents) this function's unconditional `read_doc_hashed` is
    // expensive enough that paying it for e.g. `set_dev_stage`/`link_task`
    // would blow their PR-4 budget for no reason.
    if let Some(doc) = read_doc_hashed(handoff, slug_or_id)? {
        return Ok(Some(doc));
    }
    match find_doc_by_id(handoff, slug_or_id)? {
        Some(doc) => read_doc_hashed(handoff, &doc.slug),
        None => Ok(None),
    }
}

/// Like [`resolve_doc`], but only pays the `lexsim::content_hash` cost when
/// `need_hash` is true — `handoff_doc_verify`'s dispatch (t370.12, PR-4)
/// passes `false` for every action except `check`/`check_all` (the only two
/// that read a section's `content_hash` to record `content_hash_at_verify`).
/// A `false` caller gets `doc.content_hash: None` and every section's
/// `content_hash: None` (P-M1, t370.8) — safe here because those actions
/// never read either field, and the eventual `write_doc` at the end of
/// `handle_doc_verify` still persists a correct hash (t370.12's write-time
/// reuse of this process's already-proven value, or a fresh compute as a
/// fallback — see `storage::docs::write_doc_with_body`).
fn resolve_doc_for_verify(
    handoff: &Path,
    slug_or_id: &str,
    need_hash: bool,
) -> Result<Option<DocMetadata>> {
    if need_hash {
        return resolve_doc(handoff, slug_or_id);
    }
    if let Some(doc) = read_doc(handoff, slug_or_id)? {
        return Ok(Some(doc));
    }
    match find_doc_by_id(handoff, slug_or_id)? {
        Some(doc) => read_doc(handoff, &doc.slug),
        None => Ok(None),
    }
}

/// Whether `handle_doc_verify`'s `action` needs a trustworthy `content_hash`
/// resolved for it (`true`) — i.e. must go through [`resolve_doc_for_verify`]
/// with `need_hash: true` — or can safely take the lazy, no-hash path
/// (`false`).
///
/// This is deliberately a deny-list (default `true`, with an explicit,
/// audited list of actions proven to never read a hash) rather than an
/// allow-list (default `false`, listing only the actions that *do* need
/// one) — t370.12 rework, MINOR, integration feedback round 1: an allow-list
/// here is fail-open-by-omission, since any action added to
/// `handle_doc_verify`'s match block in the future that *does* need a hash
/// would silently default to the lazy path unless a developer remembered to
/// add it to the allow-list too. A deny-list instead fails closed: an
/// unrecognized action (including one not yet written) defaults to `true`
/// (safe, if slightly more expensive) rather than `false` (unsafe).
///
/// Only `"check"`/`"check_all"` read a section's `content_hash` (to record
/// `content_hash_at_verify`, see [`resolve_doc_for_verify`]'s doc comment).
/// Every other currently-known action only mutates `SubItem`/
/// `VerificationItem` metadata fields (`"generate"`, `"skip"`, `"uncheck"`,
/// `"sync"`, `"set_refs"`, `"set_dev_stage"`, `"set_priority"`, `"add_item"`,
/// `"backfill_stable_ids"`) or reads no document state at all
/// (`"suggest_refs"`).
fn action_needs_content_hash(action: &str) -> bool {
    !matches!(
        action,
        "generate"
            | "skip"
            | "uncheck"
            | "sync"
            | "set_refs"
            | "set_dev_stage"
            | "set_priority"
            | "add_item"
            | "backfill_stable_ids"
            | "suggest_refs"
    )
}

/// Like [`resolve_doc`] (accepts either the file-naming `slug` or the stable
/// `id`), but also returns the document's body from the exact same read as
/// its metadata — see [`read_doc_with_body`]'s doc comment for why callers
/// that byte-slice the body using `DocMetadata.sections` (e.g.
/// `handle_doc_update_section`) need that guarantee instead of resolving the
/// document and reading its body as two independent calls.
fn resolve_doc_with_body(
    handoff: &Path,
    slug_or_id: &str,
    corpus: &mut CallDocs<'_>,
) -> Result<Option<(DocMetadata, String)>> {
    // Hashed — see `resolve_doc`'s doc comment: single-document lookup, so
    // no perf regression from always computing the hash here.
    if let Some(pair) = read_doc_with_body_hashed(handoff, slug_or_id)? {
        return Ok(Some(pair));
    }
    let Some(doc) = corpus.find(slug_or_id)? else {
        return Ok(None);
    };
    read_doc_with_body_hashed(handoff, &doc.slug)
}

/// t-vskill.11: warning for a document that gains a layer while still holding
/// legacy SubItems (`origin=None`: `doc_req_import` / `doc_verify add_item`).
/// Layer sync generates new SubItems from the body headings but never removes
/// these, so every requirement would be counted twice. `None` when the
/// document has no legacy SubItems.
fn legacy_subitems_migration_warning(doc: &DocMetadata) -> Option<String> {
    let count: usize = doc
        .verification
        .as_ref()?
        .items
        .iter()
        .flat_map(|item| &item.sub_items)
        .filter(|sub| sub.origin.is_none())
        .count();
    (count > 0).then(|| {
        format!(
            "This document has {count} SubItem(s) created by req_import / doc_verify add_item. \
             Setting a layer generates new SubItems from the body, but the old ones remain, so \
             requirements will be duplicated. Recommended: write a new layer document, re-link \
             tasks with update_task(requirement_ids), then retire this document with \
             handoff_doc_delete (see the handoff-trace skill, references/migration.md)."
        )
    })
}

/// The stripped body of a document that is known to exist (its metadata was
/// just resolved). `read_doc_body` reporting `Ok(None)` then means the body
/// file vanished underneath us; masking that as an empty body would make
/// `doc_save` silently overwrite the document with nothing, so it is an error.
fn read_existing_doc_body(handoff: &Path, slug: &str) -> Result<String> {
    read_doc_body(handoff, slug)?
        .ok_or_else(|| anyhow::anyhow!("doc body file missing for document '{slug}'"))
}

/// Warning text for a milestone name (`subject` is e.g. `item REQ-001` or
/// `document doc-…`) that has no `[milestones.<name>]` entry in `config.toml`.
fn unregistered_milestone_warning(subject: &str, name: &str) -> String {
    format!("{subject}: milestone {name:?} has no [milestones.{name}] definition in config.toml")
}

/// Whether the task exists and is not known to link the document `doc_id`. A
/// task that cannot be read counts, so that the write check reports it.
fn lacks_document_link(tasks_dir: &Path, task_id: &str, doc_id: &str) -> bool {
    match read_linked_task(tasks_dir, task_id) {
        Ok(Some(task)) => !task
            .task_links
            .iter()
            .any(|l| l.link_type == "doc" && l.target == doc_id),
        Ok(None) => false,
        Err(_) => true,
    }
}

/// Fails unless every existing task in `link_ids` and `unlink_ids` can be read
/// and rewritten and the documents directory can be written to. An id naming no
/// task is left to the write, which reports it.
pub(super) fn check_task_link_writes(
    handoff: &Path,
    link_ids: &[String],
    unlink_ids: &[String],
) -> Result<()> {
    let tasks_dir = handoff.join("tasks");
    for task_id in link_ids.iter().chain(unlink_ids) {
        check_task_writable(&tasks_dir, task_id)
            .with_context(|| format!("cannot update the links of task {task_id}"))?;
    }
    check_dir_writable(&docs_dir(handoff)).context("cannot write the document")
}

/// The `doc_save` arguments that replace a stored list. A value of another
/// shape must be an error: read as an empty list it would clear the list (and,
/// for `task_ids`, unlink every task).
fn check_replacing_lists(arguments: &Value) -> Result<()> {
    for key in ["task_ids", "tags", "scope_paths"] {
        let Some(value) = arguments.get(key) else {
            continue;
        };
        let is_string_list = value.as_array().is_some_and(|items| {
            items.iter().all(|item| {
                item.as_str()
                    .is_some_and(|s| key != "task_ids" || !s.is_empty())
            })
        });
        if !is_string_list {
            anyhow::bail!(
                "'{key}' must be an array of strings (got {value}); omit it to keep the \
                 stored value, pass [] to clear it"
            );
        }
    }
    Ok(())
}

/// `add_task_ids` / `remove_task_ids` of `doc_save`: a change to single members
/// of the stored `task_ids`, unlike `task_ids`, which replaces the whole set and
/// so can drop a link another process has just added.
struct TaskIdDelta {
    add: Vec<String>,
    remove: Vec<String>,
}

impl TaskIdDelta {
    /// `None` when the call carries neither argument. Every error is raised
    /// before the call reads or writes anything.
    fn from_arguments(arguments: &Value) -> Result<Option<Self>> {
        if arguments.get("add_task_ids").is_none() && arguments.get("remove_task_ids").is_none() {
            return Ok(None);
        }
        if arguments.get("task_ids").is_some() {
            anyhow::bail!(
                "'task_ids' cannot be combined with 'add_task_ids' / 'remove_task_ids': \
                 'task_ids' replaces the whole set"
            );
        }
        let ids = |key: &str| -> Result<Vec<String>> {
            let Some(value) = arguments.get(key) else {
                return Ok(Vec::new());
            };
            value
                .as_array()
                .and_then(|items| {
                    items
                        .iter()
                        .map(|item| item.as_str().filter(|id| !id.is_empty()).map(String::from))
                        .collect()
                })
                .ok_or_else(|| anyhow::anyhow!("'{key}' must be an array of task id strings"))
        };
        let delta = Self {
            add: ids("add_task_ids")?,
            remove: ids("remove_task_ids")?,
        };
        let both: Vec<&str> = delta
            .add
            .iter()
            .filter(|id| delta.remove.contains(id))
            .map(String::as_str)
            .collect();
        if !both.is_empty() {
            anyhow::bail!(
                "task id(s) given in both 'add_task_ids' and 'remove_task_ids': {}",
                both.join(", ")
            );
        }
        Ok(Some(delta))
    }

    /// `current` without the removed ids, then each added id it lacks.
    fn apply(&self, current: &[String]) -> Vec<String> {
        let mut result: Vec<String> = current
            .iter()
            .filter(|id| !self.remove.contains(id))
            .cloned()
            .collect();
        for id in &self.add {
            if !result.contains(id) {
                result.push(id.clone());
            }
        }
        result
    }
}

/// Whether the call asks for nothing but a `task_ids` delta on one document.
fn is_task_id_delta_only(arguments: &Value) -> bool {
    arguments.as_object().is_some_and(|map| {
        map.keys().all(|key| {
            matches!(
                key.as_str(),
                "doc_id" | "add_task_ids" | "remove_task_ids" | "project_dir"
            )
        })
    })
}

/// `handoff_doc_save` — create or update a document from a full Markdown
/// body: split into in-memory sections, persist the body + metadata as a
/// slug-named pair, and sync the task<->doc bidirectional link.
pub fn handle_doc_save(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;
    check_replacing_lists(arguments)?;
    ensure_docs_dir(handoff)?;

    let body_arg = arguments.get("body").and_then(|v| v.as_str());
    let append_body_arg = arguments.get("append_body").and_then(|v| v.as_str());
    if body_arg.is_some() && append_body_arg.is_some() {
        anyhow::bail!("'body' and 'append_body' are mutually exclusive");
    }

    let doc_id = arguments.get("doc_id").and_then(|v| v.as_str());
    if append_body_arg.is_some() && doc_id.is_none() {
        anyhow::bail!(
            "'append_body' requires 'doc_id' (appending to a new document is not meaningful)"
        );
    }
    let task_id_delta = TaskIdDelta::from_arguments(arguments)?;
    let mut corpus = CallDocs::new(handoff);
    // `doc_id` may name the document by its slug, like in `handoff_doc_get`.
    let named_by_slug = match doc_id {
        Some(name) if validate_slug(name).is_ok() => read_doc(handoff, name)?.map(|doc| doc.id),
        _ => None,
    };
    let doc_id = named_by_slug.as_deref().or(doc_id);
    let existing = match doc_id {
        Some(id) => {
            // A delta is applied to the set as it is now, under the lock the
            // dispatcher holds, never to an earlier cached copy.
            let found = if task_id_delta.is_some() {
                corpus.find_fresh(id)?
            } else {
                corpus.find(id)?
            };
            Some(found.ok_or_else(|| anyhow::anyhow!("Document not found: {id}"))?)
        }
        None => None,
    };

    // Metadata-only update path (wiki/210-req-traceability-refinement.md
    // §M1): when both `body` and `append_body` are omitted, this is only
    // valid as an update to an existing document (`doc_id` resolved above) —
    // new documents always require a body. The existing body is re-read
    // below (not skipped) so `split()`/`compute_sections()` still run and
    // keep `sections`/`content_hash` consistent with what's on disk, even
    // though nothing textual changed.
    if body_arg.is_none() && append_body_arg.is_none() && existing.is_none() {
        anyhow::bail!("either 'body' or 'append_body' is required");
    }

    // `append_body`: join the appended text onto the existing document's
    // stripped body (read_doc_body — NOT read_full_body, whose BOM
    // restoration would otherwise get re-detected and double-persisted by
    // `split()` below). No separator is inserted when the existing body is
    // empty (spec §3.1 edge case).
    //
    // Metadata-only update (both args None): re-read the existing body
    // verbatim so `split()`/`compute_sections()` below stay consistent with
    // disk, without writing anything back to the body file (`is_metadata_only`
    // gates that skip further down).
    let is_metadata_only = body_arg.is_none() && append_body_arg.is_none();
    let joined_body: String;
    let body: &str = if let Some(append_body) = append_body_arg {
        let existing_doc = existing
            .as_ref()
            .expect("append_body requires doc_id, checked above, so existing is Some");
        let existing_body = read_existing_doc_body(handoff, &existing_doc.slug)?;
        let separator = arguments
            .get("separator")
            .and_then(|v| v.as_str())
            .unwrap_or("\n\n");
        joined_body = if existing_body.is_empty() {
            append_body.to_string()
        } else {
            format!("{existing_body}{separator}{append_body}")
        };
        &joined_body
    } else if is_metadata_only {
        let existing_doc = existing
            .as_ref()
            .expect("metadata-only path requires an existing document, checked above");
        joined_body = read_existing_doc_body(handoff, &existing_doc.slug)?;
        &joined_body
    } else {
        body_arg.expect("body_arg is Some in this branch, checked above")
    };

    // slug: required for new documents, taken from the existing document on
    // update (the `slug` argument is ignored on update — renaming a
    // document's file-naming slug is out of scope for `doc_save`).
    let slug = match &existing {
        Some(d) => d.slug.clone(),
        None => {
            let slug = arguments
                .get("slug")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("'slug' is required for new documents"))?
                .to_string();
            validate_slug(&slug)?;
            if read_doc(handoff, &slug)?.is_some() {
                anyhow::bail!("slug '{slug}' is already in use by another document");
            }
            slug
        }
    };

    let title = arguments
        .get("title")
        .and_then(|v| v.as_str())
        .or(existing.as_ref().map(|d| d.title.as_str()))
        .ok_or_else(|| anyhow::anyhow!("'title' is required for new documents"))?
        .to_string();

    // wiki/220-vmodel-integration-design.md §2.4 "付随修正": on an update,
    // omitting `split_level` must keep the existing document's value, not
    // silently reset to the default — otherwise every metadata-only or
    // body-only update that doesn't repeat `split_level` could re-split the
    // body into different sections than the caller last set (and, now that
    // layer sync (t360.6) is wired in, spuriously move layer items between
    // sections).
    let split_level = arguments
        .get("split_level")
        .and_then(|v| v.as_u64())
        .map(|n| n as u8)
        .unwrap_or_else(|| {
            existing
                .as_ref()
                .map(|d| d.split_level)
                .unwrap_or(crate::storage::docs::split::DEFAULT_SPLIT_LEVEL)
        });

    let split_doc = split(body, split_level)?;

    // A missing `config.toml` is "nothing configured" (auto_layer off). A
    // config that exists but cannot be read/parsed also falls back to defaults
    // (the save itself is not at risk), but is surfaced as a warning below so
    // the silently-disabled `auto_layer` is diagnosable.
    let (trace_config, config_warning) = read_trace_config_lenient(handoff);

    let now = chrono::Utc::now().to_rfc3339();
    let id = doc_id.map(str::to_string).unwrap_or_else(new_doc_id);

    // Rework round 2 (MAJOR fix): captured before `existing` is moved into
    // `doc` below — `sync_layer_items_if_needed`'s raw-body-hash short-circuit
    // only detects body byte changes, but its output also depends on
    // `doc.layer`/`split_level` (see that function's doc comment). Comparing
    // against these lets the call below force a re-sync when either changed,
    // even on a metadata-only save that never touches the body.
    let previous_layer = existing.as_ref().and_then(|d| d.layer.clone());
    let previous_split_level = existing.as_ref().map(|d| d.split_level);
    // M2-02 (session review round 2): layer sync also depends on
    // `doc.trace_profile` — it decides `implicit_acceptance` via
    // `resolve_doc_implicit_acceptance` — so a metadata-only change to it
    // must force a re-sync too.
    let previous_trace_profile = existing.as_ref().and_then(|d| d.trace_profile.clone());

    let stored_tree = existing.as_ref().map(StoredTreeState::from_doc);

    // What the roadmap is compared against once the change is written.
    let previous_doc = existing.clone();

    let mut doc = match existing {
        Some(mut d) => {
            d.title = title.clone();
            d
        }
        None => {
            // REQ-PLA-001: a new document without an explicit `doc_type` gets
            // one inferred from slug/title/tags (`note` when nothing matches).
            // An explicit `doc_type` argument overrides this just below.
            let inferred_doc_type = infer_doc_type(
                &slug,
                &title,
                &arguments
                    .get("tags")
                    .map(string_array_value)
                    .unwrap_or_default(),
            );
            let mut d = DocMetadata::new(
                id.clone(),
                slug.clone(),
                title.clone(),
                inferred_doc_type.to_string(),
                now.clone(),
            );
            d.source.origin = "authored".to_string();
            d
        }
    };

    if let Some(doc_type) = arguments.get("doc_type").and_then(|v| v.as_str()) {
        doc.doc_type = doc_type.to_string();
    }
    if let Some(tags) = arguments.get("tags") {
        doc.tags = string_array_value(tags);
    }
    if let Some(scope_paths) = arguments.get("scope_paths") {
        doc.scope_paths = string_array_value(scope_paths);
    }
    let previous_parent_id = doc.parent_id.clone();
    if let Some(parent_id) = arguments.get("parent_id") {
        doc.parent_id = parent_id.as_str().map(str::to_string);
    }
    let mut warnings: Vec<String> = Vec::new();
    push_config_warning(&mut warnings, config_warning);
    if let Some(related) = arguments.get("related").and_then(|v| v.as_array()) {
        let mut malformed_count = 0usize;
        doc.related = related
            .iter()
            .filter_map(|r| {
                let rid = r.get("id").and_then(|v| v.as_str());
                let rel = r.get("rel").and_then(|v| v.as_str());
                match (rid, rel) {
                    (Some(rid), Some(rel)) => Some(DocRelation {
                        id: rid.to_string(),
                        rel: rel.to_string(),
                    }),
                    _ => {
                        malformed_count += 1;
                        None
                    }
                }
            })
            .collect();
        if malformed_count > 0 {
            warnings.push(format!(
                "Ignored {malformed_count} malformed 'related' entr{} (each entry requires string 'id' and 'rel')",
                if malformed_count == 1 { "y" } else { "ies" }
            ));
        }
    }
    if let Some(auto_inject) = arguments.get("auto_inject").and_then(|v| v.as_str()) {
        doc.auto_inject = auto_inject.to_string();
    }
    // wiki/220 §2.1: `doc_save`'s `layer` argument is the only AI-facing way
    // to set `DocMetadata.layer` — an empty string clears it (explicit
    // "unset", distinct from omitting the argument, which leaves whatever
    // was already there untouched).
    let layer_arg = arguments.get("layer").and_then(|v| v.as_str());
    if let Some(layer) = layer_arg {
        doc.layer = if layer.is_empty() {
            // t390.7: clearing a layer is not deleting — say where deletion lives.
            warnings.push(
                "Layer cleared. This does not delete the document; to delete it \
                 entirely, use handoff_doc_delete."
                    .to_string(),
            );
            None
        } else {
            Some(layer.to_string())
        };
    }
    // t391.1 (REQ-VGAP-007): `[trace] auto_layer = true` infers the layer from
    // `doc_type` — only when the caller passed no `layer` argument at all
    // (an explicit value, including `""`, always wins). FR-V0473-012: only at
    // creation — an existing document's layer (or deliberate absence of one)
    // is never changed by `append_body`, a metadata update or a body rewrite.
    if doc_id.is_none() && doc.layer.is_none() && layer_arg.is_none() {
        if let Some(inferred) = trace_config.infer_layer(&doc.doc_type) {
            doc.layer = Some(inferred.to_string());
            warnings.push(format!(
                "Layer auto-inferred as '{inferred}' from doc_type '{}' (auto_layer=true in \
                 config.toml). Pass layer=\"\" to clear.",
                doc.doc_type
            ));
        }
    }
    // t390.2 (REQ-VGAP-002): only `spec`/`design` documents take part in
    // V-model traceability; `adr`/`guide`/`note` never take a layer.
    // `[settings] layer_missing_notice = false` opts out of this advisory.
    let layer_missing_warning = (doc.layer.is_none()
        && LAYERABLE_DOC_TYPES.contains(&doc.doc_type.as_str())
        && crate::storage::config::layer_missing_notice_enabled(handoff))
    .then(|| StructuredWarning {
        severity: "warning".to_string(),
        code: "DIAG-D001".to_string(),
        message: format!(
            "Document '{}' (doc_type={}) has no `layer`, so it is not part of V-model traceability.",
            doc.id, doc.doc_type
        ),
        fix_hint: Some(
            "Set layer via doc_save(layer=\"requirement\") or doc_save(layer=\"detailed_spec\") \
             to include this document in V-model traceability."
                .to_string(),
        ),
        affected_doc_ids: vec![doc.id.clone()],
        affected_items: Vec::new(),
    });
    // wiki/260 §2.1 (M2-01): per-document profile override. Same
    // empty-string-clears convention as `layer` above.
    if let Some(trace_profile) = arguments.get("trace_profile").and_then(|v| v.as_str()) {
        doc.trace_profile = if trace_profile.is_empty() {
            None
        } else {
            Some(trace_profile.to_string())
        };
    }

    // REQ-MS-DOC-001: document-level milestone (fallback for items with no
    // `- milestone:` line). Same empty-string-clears convention as `layer`;
    // omitting the argument leaves the existing value. An unregistered name
    // is stored as given but warns. Items' effective milestone is computed at
    // read time, so no layer re-sync is needed when this changes.
    if let Some(milestone) = arguments.get("milestone").and_then(|v| v.as_str()) {
        let milestone = milestone.trim();
        if milestone.is_empty() {
            doc.milestone = None;
        } else {
            let (config, config_warning) = read_config_lenient(handoff);
            push_config_warning(&mut warnings, config_warning);
            if !config.is_some_and(|c| c.milestones.contains_key(milestone)) {
                warnings.push(unregistered_milestone_warning(
                    &format!("document {}", doc.id),
                    milestone,
                ));
            }
            doc.milestone = Some(milestone.to_string());
        }
    }

    // A metadata-only update leaves the body file alone, and the stored body
    // text no longer carries its byte-order mark, so neither value can be
    // re-derived from it.
    if !is_metadata_only {
        doc.has_bom = split_doc.has_bom;
        doc.line_ending = split_doc.line_ending.to_string();
    }
    doc.split_level = split_level;
    doc.updated_at = now.clone();

    // v5: the full body (after BOM/frontmatter stripping) is written verbatim
    // to `_doc.<slug>.md`; sections are an in-memory byte-offset index into
    // it, computed fresh on every save (no stale-fragment cleanup needed —
    // there is nothing left on disk to clean up per section). On a
    // metadata-only update (§M1) `body_after_strip` is just the unchanged
    // existing body re-read above — `split()`/`compute_sections()` still run
    // so `sections`/`content_hash` stay consistent, but `write_doc_body` is
    // skipped (nothing textual changed, so there's nothing to persist) and
    // the heading-format warning is suppressed (it would otherwise reproduce
    // on every metadata-only update of a body that predates this check).
    // Which task links this call adds and removes, decided and checked before
    // anything is written, so that a task or a document that cannot be written
    // fails the call instead of leaving a link on one side only.
    let new_task_ids = match &task_id_delta {
        Some(delta) => delta.apply(&doc.task_ids),
        None => arguments
            .get("task_ids")
            .map(string_array_value)
            .unwrap_or_else(|| doc.task_ids.clone()),
    };
    let task_ids_requested = arguments.get("task_ids").is_some() || task_id_delta.is_some();
    let (mut link_ids, unlink_ids): (Vec<String>, Vec<String>) = if !task_ids_requested {
        (Vec::new(), Vec::new())
    } else if doc_id.is_some() {
        (
            new_task_ids
                .iter()
                .filter(|t| !doc.task_ids.contains(t))
                .cloned()
                .collect(),
            doc.task_ids
                .iter()
                .filter(|t| !new_task_ids.contains(t))
                .cloned()
                .collect(),
        )
    } else {
        (new_task_ids.clone(), Vec::new())
    };
    // Adding a listed id again writes the task's side of the link if missing.
    if let (Some(delta), true) = (&task_id_delta, doc_id.is_some()) {
        let tasks_dir = handoff.join("tasks");
        for task_id in &delta.add {
            if doc.task_ids.contains(task_id)
                && !link_ids.contains(task_id)
                && lacks_document_link(&tasks_dir, task_id, &doc.id)
            {
                link_ids.push(task_id.clone());
            }
        }
    }
    if !link_ids.is_empty() || !unlink_ids.is_empty() {
        check_task_link_writes(handoff, &link_ids, &unlink_ids)
            .map_err(|e| anyhow::anyhow!("{e:#} (nothing was changed)"))?;
    }

    let body_after_strip: String = split_doc.fragments.iter().map(|f| f.body).collect();
    if !is_metadata_only && !body_after_strip.starts_with("# ") {
        warnings.push(
            "body does not start with a level-1 heading — consider adding one for readability"
                .to_string(),
        );
    }
    if !is_metadata_only {
        // SPEC-TREE-002: reject a bad `parent` declaration before any byte of
        // the body is written.
        validate_layer_tree(
            handoff,
            &doc.id,
            doc.layer.as_deref(),
            &body_after_strip,
            stored_tree.as_ref(),
            &mut warnings,
            &mut corpus,
        )?;
        write_doc_body(handoff, &slug, &body_after_strip)?;
    }
    // t370.15 (PR-4, wiki/240-performance-design.md §6): `true` here, unlike
    // the pre-t370.15 `false` (doc_save never reads back per-section
    // content_hash in its own response) — the whole-document `content_hash`
    // below is now *composed* from these section hashes
    // (`compose_doc_hash`) rather than a second, independent
    // `lexsim::content_hash(whole_body)` pass, so the per-section hashes must
    // actually be computed. Same total tokenize cost as before this change
    // (one O(body) pass either way), just relocated from a standalone
    // whole-body call to the per-section pass this line already needed for
    // `doc.sections`.
    doc.sections = compute_sections(&split_doc, true);

    let content_hash = compose_doc_hash(&doc.sections);
    doc.content_hash = Some(content_hash.clone());
    doc.source.canonical_hash = Some(content_hash);

    let structural_change = doc.layer != previous_layer
        || Some(doc.split_level) != previous_split_level
        || doc.trace_profile != previous_trace_profile;
    // t-vskill.11: the layer sync below adds body items next to any legacy
    // (`origin=None`) SubItems; only the transition into a layer can create
    // that duplication, so only it warns.
    if previous_layer.is_none() && doc.layer.is_some() {
        if let Some(w) = legacy_subitems_migration_warning(&doc) {
            warnings.push(w);
        }
    }
    let mut requirement_diag = RequirementSyncDiag::default();
    let def_changed = sync_layer_items_if_needed_reporting(
        &mut doc,
        &body_after_strip,
        &now,
        structural_change,
        &mut corpus,
        &mut warnings,
        &mut requirement_diag,
    );
    let layer_synced = def_changed.is_some();

    let stored_task_ids = doc.task_ids.clone();
    let task_ids_before: BTreeSet<String> = doc.task_ids.iter().cloned().collect();

    if task_ids_requested {
        let tasks_dir = handoff.join("tasks");
        let report = sync_doc_task_links(&tasks_dir, &id, &title, &link_ids, &unlink_ids)?;
        if !report.unresolved.is_empty() {
            warnings.push(format!(
                "Could not resolve task id(s) for linking: {}",
                report.unresolved.join(", ")
            ));
        }
        warnings.extend(report.failure_warnings());
        // M2-15 (wiki/260 §4.8/FR-601): `doc.task_ids` is derived from the
        // task side the write above just produced, not echoed back from
        // the caller's argument verbatim — a `link_ids` entry that
        // `sync_doc_task_links` could not resolve to a task directory got
        // no `TaskLink{doc}` entry on the task side, so leaving it in
        // `doc.task_ids` anyway would be a document ever reporting a link
        // that doesn't exist on the other end (previously, this id was
        // stuck in `doc.task_ids` forever — a standing drift only a later
        // `doc_save` that happened to omit it again could ever clear). An
        // unresolved *unlink* request needs no such filtering: it is
        // already absent from `new_task_ids` by construction (the caller
        // asked to remove it), so `report.unresolved` entries that came
        // from `unlink_ids` are simply the "couldn't find the task to
        // detach it from" case, with nothing left to filter here.
        let not_linked: HashSet<&String> = report
            .unresolved
            .iter()
            .chain(report.failed.iter().map(|(t, _)| t))
            .filter(|t| link_ids.contains(t))
            .collect();
        let mut task_ids: Vec<String> = new_task_ids
            .into_iter()
            .filter(|t| !not_linked.contains(t))
            .collect();
        // A task that kept its link stays listed.
        task_ids.extend(
            report
                .failed
                .iter()
                .map(|(t, _)| t)
                .filter(|t| unlink_ids.contains(t))
                .cloned(),
        );
        doc.task_ids = task_ids;
    }

    // A delta that changes nothing (adding a present id, removing an absent
    // one) leaves the document file as it is.
    let unchanged_delta = task_id_delta.is_some()
        && is_task_id_delta_only(arguments)
        && !layer_synced
        && doc.task_ids == stored_task_ids;
    if !unchanged_delta {
        write_doc(handoff, &doc)?;
        corpus.changed(&doc.slug);
    }

    // Keep the family tree's `children` list in sync with `parent_id`: if the
    // parent changed (including unset -> set on first save), push this doc's
    // id into the new parent's `children` and drop it from the old parent's,
    // mirroring the same "sync the other side" pattern as
    // sync_doc_task_links. A parent id that doesn't resolve is a non-fatal
    // warning, not a rollback — same policy as unresolved task_ids above.
    // `parent_id` references a document's stable `id`, not its `slug`, so
    // resolution goes through `find_doc_by_id`.
    //
    // t360.42 S3 (M1 adversarial review, wiki/220 §4.3 "派生ファイルは最後"):
    // this parent-doc sync must run *before* `refresh_after_layer_sync`
    // below (which writes the derived `_requirements_summary.json`) — it
    // used to run after, so the derived file was no longer the last write
    // of this call whenever both a layer sync and a parent-id change
    // happened in the same `doc_save`.
    if doc.parent_id != previous_parent_id {
        if let Some(old_parent_id) = &previous_parent_id {
            if let Some(mut old_parent) = corpus.find(old_parent_id)? {
                let before = old_parent.children.len();
                old_parent.children.retain(|c| c != &id);
                if old_parent.children.len() != before {
                    write_doc(handoff, &old_parent)?;
                    corpus.changed(&old_parent.slug);
                }
            }
        }
        if let Some(new_parent_id) = &doc.parent_id {
            match corpus.find(new_parent_id)? {
                Some(mut new_parent) => {
                    if !new_parent.children.iter().any(|c| c == &id) {
                        new_parent.children.push(id.clone());
                        write_doc(handoff, &new_parent)?;
                        corpus.changed(&new_parent.slug);
                    }
                }
                None => warnings.push(format!("Parent document not found: {new_parent_id}")),
            }
        }
    }

    // REQ-PLA-007: the document (without the removed items) is on disk now, so
    // a removed stable_id that no document owns anymore can be unlinked from
    // its tasks. Runs before `refresh_after_layer_sync` so the derived
    // `_requirements_summary.json` stays the last write of this call.
    // SPEC-RMAP-006: judged before the unlinking below, which would hide that
    // the task held a plan item until now.
    let (roadmap_detached, detach_warning) =
        roadmap_health::report_detached(handoff, previous_doc.as_ref(), Some(&doc), &mut corpus);
    warnings.extend(detach_warning);
    let unlink_report =
        unlink_removed_requirements(handoff, &requirement_diag.removed, &mut corpus)?;
    unlink_report.annotate_removed_warnings(&mut requirement_diag.warnings);
    warnings.extend(unlink_report.warnings.iter().cloned());
    let orphaned = orphaned_children_after_removal(&requirement_diag.removed, &mut corpus)?;

    let mut suspect_introduced: Option<Value> = None;
    if layer_synced {
        suspect_introduced = refresh_after_layer_sync(
            handoff,
            &doc.id,
            &def_changed.unwrap_or_default(),
            &mut warnings,
            &mut corpus,
        )?;
    }

    warnings.extend(unknown_section_warnings(&doc, &body_after_strip));

    // Plain-string warnings stay strings; the structured `DIAG-D001` joins
    // them in the same array (`Warning` is untagged, see handlers/mod.rs).
    let mut response_warnings: Vec<Warning> = warnings.into_iter().map(Warning::from).collect();
    response_warnings.extend(layer_missing_warning.map(Warning::from));
    response_warnings.extend(plan_roadmap_warning(&doc).map(Warning::from));
    response_warnings.extend(
        plan_item_attribute_warnings(&doc, defines_milestones(handoff))
            .into_iter()
            .map(Warning::from),
    );
    response_warnings.extend(requirement_diag.warnings.into_iter().map(Warning::from));

    // REQ-PLA-005: `task_ids` is the plan's schedule input, so a changed set
    // (judged on the post-resolution `doc.task_ids`, which drops ids that
    // could not be linked) means `handoff_auto_schedule` is worth re-running.
    // `[settings] schedule_stale_notice = false` opts out of the advisory.
    let schedule_stale = doc.task_ids.iter().cloned().collect::<BTreeSet<_>>() != task_ids_before
        && crate::storage::config::schedule_stale_notice_enabled(handoff);

    let mut out = json!({
        "doc_id": id,
        "slug": doc.slug,
        "title": doc.title,
        "doc_type": doc.doc_type,
        "section_count": doc.sections.len(),
        "content_hash": doc.content_hash,
        "warnings": response_warnings,
        "scaffold_suggestions": scaffold_suggestions(&doc),
        "schedule_stale": schedule_stale,
    });
    if task_id_delta.is_some() {
        out["task_ids"] = json!(doc.task_ids);
    }
    if let Some(si) = suspect_introduced {
        out["suspect_introduced"] = si;
    }
    if !unlink_report.orphaned_tasks.is_empty() {
        out["orphaned_tasks"] = unlink_report.orphaned_tasks_json();
    }
    if !orphaned.is_empty() {
        out["orphaned_children"] = json!(orphaned);
    }
    if let Some((key, ids)) = roadmap_detached {
        out[key] = ids;
    }
    Ok(to_json(&out))
}

/// SPEC-TREE-013: after a write that removed `removed` stable_ids from a
/// layer document, the decomposition children left without any parent. Reads
/// the corpus only when something was actually removed.
fn orphaned_children_after_removal(
    removed: &[String],
    corpus: &mut CallDocs<'_>,
) -> Result<Vec<String>> {
    if removed.is_empty() {
        return Ok(Vec::new());
    }
    Ok(orphaned_children(corpus.set()?.docs(), removed))
}

/// REQ-PLA-004: `[{stable_id, title}]` for every requirement item of a `plan`
/// document that no task links to yet — a suggestion only (the caller decides
/// whether to create tasks, e.g. via `handoff_trace_scaffold`); nothing is
/// written. Empty for any other `doc_type`, or a plan with no layer matrix.
fn scaffold_suggestions(doc: &DocMetadata) -> Vec<Value> {
    if doc.doc_type != "plan" {
        return Vec::new();
    }
    let Some(verification) = &doc.verification else {
        return Vec::new();
    };
    verification
        .items
        .iter()
        .flat_map(|item| &item.sub_items)
        .filter(|sub| sub.task_ids.is_empty())
        .filter_map(|sub| {
            sub.stable_id
                .as_deref()
                .map(|stable_id| json!({ "stable_id": stable_id, "title": sub.description }))
        })
        .collect()
}

/// Validates that a section's `(byte_offset, byte_length)` actually falls
/// inside `body` on UTF-8 char boundaries before `handle_doc_update_section`
/// byte-slices it, returning the `(start, end)` range on success.
///
/// `resolve_doc_with_body` already guarantees `section` and `body` come from
/// the same read (review round 2 MAJOR fix), so this should never actually
/// trip in production — it is defense in depth against `&body[..start]` /
/// `&body[end..]` panicking on a non-char boundary (likely with JA text) or
/// silently splicing at the wrong offsets if that invariant is ever broken
/// by a future code path.
fn validate_section_splice_range(
    body: &str,
    byte_offset: usize,
    byte_length: usize,
    doc_id: &str,
    seq: usize,
) -> Result<(usize, usize)> {
    let start = byte_offset;
    let end = byte_offset + byte_length;
    if start > end
        || end > body.len()
        || !body.is_char_boundary(start)
        || !body.is_char_boundary(end)
    {
        anyhow::bail!(
            "Section byte range out of sync with document body for doc_id={doc_id} seq={seq} \
             (start={start}, end={end}, body_len={}); retry the update",
            body.len()
        );
    }
    Ok((start, end))
}

/// `new_content` as it can stand in place of `body[start..end]`. Without a line
/// break at its end the next section's heading would join its last line and
/// stop being a heading, which also shifts the number of every later section.
/// Callers lose that break without noticing (a shell's `$(...)` strips it), so
/// the line breaks the old section ended with are put back, or a blank line
/// where it was empty (the preamble of a body that starts with a heading).
fn with_section_break<'a>(
    body: &str,
    start: usize,
    end: usize,
    new_content: &'a str,
) -> std::borrow::Cow<'a, str> {
    if end == body.len() || new_content.is_empty() || new_content.ends_with('\n') {
        return new_content.into();
    }
    let old = &body[start..end];
    let breaks = match &old[old.trim_end_matches(['\r', '\n']).len()..] {
        "" if body.contains("\r\n") => "\r\n\r\n",
        "" => "\n\n",
        breaks => breaks,
    };
    format!("{new_content}{breaks}").into()
}

/// `handoff_doc_update_section` — replace a single section's body by `seq`
/// without requiring the caller to re-send the whole document (partial
/// update API, t123.4). Computes sections on-demand from the current body
/// (mirrors `read_doc`'s recompute — sections are never trusted from
/// frontmatter), byte-slices out the target section's range, splices in
/// `new_content`, and writes the result back. `expected_hash` is an optional
/// optimistic lock against the section's current `content_hash`.
pub fn handle_doc_update_section(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let doc_id = arguments
        .get("doc_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'doc_id' is required"))?;
    let seq = arguments
        .get("seq")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| anyhow::anyhow!("'seq' is required"))? as usize;
    let new_content = arguments
        .get("new_content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'new_content' is required"))?;
    let expected_hash = arguments.get("expected_hash").and_then(|v| v.as_str());

    // `doc.sections` and `body` below come from `resolve_doc_with_body`'s
    // single consistent read (review round 2 MAJOR fix), not from two
    // independent reads — see that function's doc comment. This is what
    // still lets this handler skip a redundant `split()` + `compute_sections()`
    // pass over `body` (manager follow-up to t370.3, wiki/240 §4 C7: that
    // recompute was the dominant cost left in `doc_update_section` after
    // t370.2's read-path cache) without risking a metadata/body desync.
    let mut corpus = CallDocs::new(handoff);
    let (mut doc, body) = resolve_doc_with_body(handoff, doc_id, &mut corpus)?
        .ok_or_else(|| anyhow::anyhow!("Document not found: {doc_id}"))?;
    // What the roadmap is compared against once the change is written.
    let previous_doc = doc.clone();

    let section = doc
        .sections
        .iter()
        .find(|s| s.seq == seq)
        .ok_or_else(|| anyhow::anyhow!("Section not found: doc_id={doc_id} seq={seq}"))?;

    if let Some(expected) = expected_hash {
        if section.content_hash.as_deref() != Some(expected) {
            anyhow::bail!(
                "expected_hash mismatch for doc_id={doc_id} seq={seq}: expected {expected}, \
                 current content_hash is {} — retry with the current hash if this overwrite is \
                 still intended",
                section.content_hash.as_deref().unwrap_or("(not computed)")
            );
        }
    }

    // Splice `new_content` into the section's byte range. `extract_section`
    // is not used here (it would re-validate the just-computed hash, which
    // is redundant since `section` was computed from this exact `body`) —
    // the byte range is sliced directly instead. Defense in depth on top of
    // `resolve_doc_with_body`'s same-read guarantee: validate the range
    // actually falls inside `body` on UTF-8 char boundaries before slicing,
    // so a `sections`/`body` mismatch from an unrelated code path in the
    // future fails cleanly here instead of panicking on a JA multi-byte
    // boundary or silently corrupting the document.
    let (start, end) = validate_section_splice_range(
        &body,
        section.byte_offset,
        section.byte_length,
        doc_id,
        seq,
    )?;
    let new_content = &with_section_break(&body, start, end, new_content);
    let mut new_body = String::with_capacity(body.len() - (end - start) + new_content.len());
    new_body.push_str(&body[..start]);
    new_body.push_str(new_content);
    new_body.push_str(&body[end..]);

    // SPEC-TREE-002: reject a bad `parent` declaration before the new body is
    // split, hashed or written.
    let mut warnings: Vec<String> = Vec::new();
    validate_layer_tree(
        handoff,
        &doc.id,
        doc.layer.as_deref(),
        &new_body,
        Some(&StoredTreeState::from_doc(&doc)),
        &mut warnings,
        &mut corpus,
    )?;

    let new_split_doc = split(&new_body, doc.split_level)?;
    // t370.15 (PR-4, wiki/240-performance-design.md §6): every other section's
    // body is copied verbatim from `body` by the splice above, so only `seq`
    // itself needs a fresh `lexsim::content_hash` pass — every unaffected
    // section reuses its pre-edit hash from `doc.sections` (the read above
    // was hashed, so those are real values) instead of the whole document
    // being retokenized end to end. Falls back to a full rehash on its own
    // if `new_content` shifted the section count (see
    // `compute_sections_after_splice`'s doc comment) — still correct, just
    // not on the fast path for that unusual edit.
    let new_sections =
        compute_sections_after_splice(&new_split_doc, &doc.sections, seq, new_content);
    doc.sections = new_sections.clone();

    let now = chrono::Utc::now().to_rfc3339();
    doc.updated_at = now.clone();

    // Composed from the section hashes just computed above (cheap FNV-1a
    // fold, not a second `lexsim::content_hash(whole_body)` pass) — see
    // `split::compose_doc_hash`'s doc comment.
    let content_hash = compose_doc_hash(&new_sections);
    doc.content_hash = Some(content_hash.clone());
    doc.source.canonical_hash = Some(content_hash);

    // wiki/220 §2.4 timing rule: `doc_update_section`'s body change is
    // re-synced at the end of the call, same as `doc_save`. `structural_change:
    // false` — `doc_update_section` never touches `doc.layer`/`split_level`
    // itself (only `doc_save` accepts those arguments), so the raw-body-hash
    // short-circuit alone is always the right check here.
    let mut requirement_diag = RequirementSyncDiag::default();
    let def_changed = sync_layer_items_if_needed_reporting(
        &mut doc,
        &new_body,
        &now,
        false,
        &mut corpus,
        &mut warnings,
        &mut requirement_diag,
    );
    let layer_synced = def_changed.is_some();

    // Single atomic write of frontmatter+body together, using `new_body`
    // already in memory (P-M3, wiki/240 §4 C7): the previous
    // `write_doc_body` + `write_doc` pair wrote the same file twice and had
    // `write_doc` read the just-written body back off disk first.
    write_doc_with_body(handoff, &doc, &new_body)?;
    corpus.changed(&doc.slug);
    let (roadmap_detached, detach_warning) =
        roadmap_health::report_detached(handoff, Some(&previous_doc), Some(&doc), &mut corpus);
    warnings.extend(detach_warning);
    let orphaned = orphaned_children_after_removal(&requirement_diag.removed, &mut corpus)?;

    let mut suspect_introduced: Option<Value> = None;
    if layer_synced {
        suspect_introduced = refresh_after_layer_sync(
            handoff,
            &doc.id,
            &def_changed.unwrap_or_default(),
            &mut warnings,
            &mut corpus,
        )?;
    }

    crate::context::doc_corpus_cache()
        .lock()
        .expect("cache")
        .increment_generation();

    let updated_section = new_sections.iter().find(|s| s.seq == seq);
    let verification_stale = doc.verification.as_ref().is_some_and(|v| {
        v.items
            .iter()
            .any(|i| i.fragment_seq == Some(seq) && item_is_stale(&doc, i))
    });

    let mut out = json!({
        "doc_id": doc.id,
        "seq": seq,
        "heading": updated_section.map(|s| s.heading.clone()),
        "content_hash": updated_section.map(|s| s.content_hash.clone()),
        "updated_at": doc.updated_at,
        "section_count": doc.sections.len(),
    });
    if verification_stale {
        warnings.push(format!(
            "Verification item at fragment_seq={seq} is now stale (content changed since it was verified)"
        ));
    }
    warnings.extend(unknown_section_warnings(&doc, &new_body));
    // Plain strings stay strings; the structured requirement diagnostics join
    // them in the same array (`Warning` is untagged, see handlers/mod.rs).
    let response_warnings: Vec<Warning> = warnings
        .into_iter()
        .map(Warning::from)
        // t478: the same plan-item validation as `doc_save` (FR-PLA-003); the
        // edit is already written, so it only informs.
        .chain(
            plan_item_attribute_warnings(&doc, defines_milestones(handoff))
                .into_iter()
                .map(Warning::from),
        )
        .chain(requirement_diag.warnings.into_iter().map(Warning::from))
        .collect();
    if !response_warnings.is_empty() {
        out["warnings"] = json!(response_warnings);
    }
    if let Some(si) = suspect_introduced {
        out["suspect_introduced"] = si;
    }
    if !orphaned.is_empty() {
        out["orphaned_children"] = json!(orphaned);
    }
    if let Some((key, ids)) = roadmap_detached {
        out[key] = ids;
    }

    Ok(to_json(&out))
}

/// Reads a document's authored content body: the part of `_doc.<slug>.md`
/// *after* handoff's own YAML frontmatter block, with the original UTF-8 BOM
/// (if any) restored in front of it. Returns `Ok(None)` when the `.md` file
/// is missing.
///
/// Frontmatter migration (t123.1): the `.md` file's frontmatter now *is* the
/// document's metadata (handoff-owned), not a user-authored block being
/// losslessly stashed — so unlike the pre-migration 2-file format, a leading
/// YAML block the caller originally passed into `doc_save`'s `body` argument
/// is absorbed into (and superseded by) handoff's own frontmatter, not
/// preserved verbatim. Only the BOM is still restored losslessly.
fn read_full_body(handoff: &Path, doc: &DocMetadata) -> Result<Option<String>> {
    let Some(body) = read_doc_body(handoff, &doc.slug)? else {
        return Ok(None);
    };
    Ok(Some(if doc.has_bom {
        format!("\u{FEFF}{body}")
    } else {
        body
    }))
}

/// `handoff_doc_get` — read a document (by `doc_id` or `slug`) as `full`
/// (the original Markdown body + metadata), `meta` (metadata only), or
/// `section` (one section's body, byte-sliced from `_doc.<slug>.md`).
pub fn handle_doc_get(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let doc_id = arguments
        .get("doc_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'doc_id' is required"))?;

    let format = arguments
        .get("format")
        .and_then(|v| v.as_str())
        .unwrap_or("full");

    match format {
        "meta" => {
            let doc = resolve_doc(handoff, doc_id)?
                .ok_or_else(|| anyhow::anyhow!("Document not found: {doc_id}"))?;
            Ok(to_json(&doc_metadata_json(&doc)))
        }
        "section" | "fragment" => {
            let seq = arguments
                .get("seq")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| anyhow::anyhow!("'seq' is required when format='section'"))?
                as usize;
            let doc = resolve_doc(handoff, doc_id)?
                .ok_or_else(|| anyhow::anyhow!("Document not found: {doc_id}"))?;
            let section =
                doc.sections.iter().find(|s| s.seq == seq).ok_or_else(|| {
                    anyhow::anyhow!("Section not found: doc_id={doc_id} seq={seq}")
                })?;
            let body = read_doc_body(handoff, &doc.slug)?.ok_or_else(|| {
                anyhow::anyhow!("Document body file missing for slug '{}'", doc.slug)
            })?;
            let section_body = extract_section(&body, section)?;
            Ok(to_json(&json!({
                "doc_id": doc.id,
                "seq": section.seq,
                "heading": section.heading,
                "level": section.level,
                "content_hash": section.content_hash,
                "body": section_body,
            })))
        }
        _ => {
            let doc = resolve_doc(handoff, doc_id)?
                .ok_or_else(|| anyhow::anyhow!("Document not found: {doc_id}"))?;
            let body = read_full_body(handoff, &doc)?.unwrap_or_default();
            let mut out = doc_metadata_json(&doc);
            out["body"] = json!(body);
            Ok(to_json(&out))
        }
    }
}

/// Every key `doc_metadata_json` emits — the allowed values of
/// `handoff_doc_list`'s `fields` projection. A unit test pins this list to
/// the real key set so the two cannot drift apart.
const DOC_LIST_FIELDS: &[&str] = &[
    "id",
    "slug",
    "title",
    "doc_type",
    "tags",
    "scope_paths",
    "parent_id",
    "children",
    "related",
    "auto_inject",
    "task_ids",
    "layer",
    "trace_profile",
    "milestone",
    "has_bom",
    "line_ending",
    "sections",
    "section_count",
    "created_at",
    "updated_at",
    "content_hash",
];

/// Reads an optional exact-match string argument: absent or `null` -> `None`;
/// a non-string value is an error (silently ignoring it would widen the
/// result to every document).
fn optional_exact_string<'a>(arguments: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(other) => anyhow::bail!("'{key}' must be a string (got {other})"),
    }
}

/// `handoff_doc_list` — list/search documents with optional `doc_type` /
/// `tags` (AND) / `task_id` / `layer` filters, exact `doc_id` / `slug` match, BM25
/// `query` ranking, a `limit` on the ranked result, a `fields` projection of
/// the metadata, and optional reassembled `body` inclusion.
///
/// Order of work (DS-V0473-004): validate `fields`/`limit` (before any
/// document is read) -> read -> `doc_type`/`tags`/`task_id` filter -> exact
/// `doc_id`/`slug` -> `query` ranking -> `limit` -> project + `body`.
pub fn handle_doc_list(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let fields = super::list_args::parse_fields(arguments, DOC_LIST_FIELDS)?;
    let limit = super::list_args::parse_limit(arguments)?;
    let exact_doc_id = optional_exact_string(arguments, "doc_id")?;
    let exact_slug = optional_exact_string(arguments, "slug")?;
    let layer = optional_exact_string(arguments, "layer")?;

    let filter = DocFilter {
        doc_type: arguments
            .get("doc_type")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        tags: arguments
            .get("tags")
            .map(string_array_value)
            .unwrap_or_default(),
        task_id: arguments
            .get("task_id")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        ..DocFilter::default()
    };
    let include_body = arguments
        .get("include_body")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let query = arguments
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (mut docs, unreadable) = read_all_docs_with_unreadable(handoff)?;
    // `doc_id` is the document id, but callers routinely pass a slug (the
    // other doc tools take either). When no document has that id and one has
    // that slug, read it as the slug and say so, rather than answer "nothing".
    let mut doc_id_notes: Vec<String> = Vec::new();
    let doc_id_is_slug = exact_doc_id
        .filter(|id| !docs.iter().any(|d| d.id == *id) && docs.iter().any(|d| d.slug == *id));
    if let Some(id) = doc_id_is_slug {
        doc_id_notes.push(format!(
            "doc_id '{id}' is a slug, not a document id; it was matched as a slug. \
             Pass it as 'slug' to be exact."
        ));
    } else if let Some(id) = exact_doc_id {
        if !docs.iter().any(|d| d.id == id) {
            doc_id_notes.push(format!(
                "no document has doc_id '{id}' (nor a slug of that name). doc_id is the \
                 document id returned by doc_save/doc_list; pass 'slug' to look a document \
                 up by its slug."
            ));
        }
    }
    filter.retain(&mut docs);
    // Exact, case-sensitive, untrimmed; an empty string matches nothing.
    docs.retain(|d| {
        exact_doc_id.is_none_or(|id| {
            if doc_id_is_slug.is_some() {
                d.slug == id
            } else {
                d.id == id
            }
        }) && exact_slug.is_none_or(|s| d.slug == s)
            && layer.is_none_or(|l| d.layer.as_deref() == Some(l))
    });

    let mut ordered_indices: Vec<usize> = if let Some(q) = query {
        rank_docs_by_query(handoff, &docs, q)?
    } else {
        (0..docs.len()).collect()
    };
    if let Some(limit) = limit {
        ordered_indices.truncate(limit);
    }

    let mut out_docs = Vec::with_capacity(ordered_indices.len());
    for idx in ordered_indices {
        let d = &docs[idx];
        let mut entry = doc_metadata_json(d);
        if let Some(fields) = &fields {
            entry = super::list_args::project_object(entry, |k| fields.iter().any(|f| f == k));
        }
        if include_body {
            let body = read_full_body(handoff, d)?.unwrap_or_default();
            entry["body"] = json!(body);
        }
        out_docs.push(entry);
    }

    // t377.1 (A-6): aggregate `unreadable` into the same human-readable
    // warning strings `doc_save`/`trace_report` already surface via
    // `unreadable_doc_warnings`, so a caller sees the count/detail without
    // having to interpret the raw per-doc objects itself.
    let mut doc_list_warnings = unreadable_doc_warnings(&unreadable);
    doc_list_warnings.extend(doc_id_notes);

    let unreadable_json: Vec<Value> = unreadable
        .into_iter()
        .map(|u| json!({ "slug": u.slug, "error": u.error, "line": u.line }))
        .collect();

    Ok(to_json(&json!({
        "documents": out_docs,
        "unreadable": unreadable_json,
        "warnings": doc_list_warnings,
    })))
}

/// Ranks `docs` against `query` via BM25 over each document's index text
/// (title + tags + body), returning original-order indices sorted by
/// descending relevance. Corpus is built fresh every call (no cache — the
/// cache is reserved for `doc_query`, t96.3, per the task's own note).
fn rank_docs_by_query(handoff: &Path, docs: &[DocMetadata], query: &str) -> Result<Vec<usize>> {
    let mut index_texts = Vec::with_capacity(docs.len());
    for d in docs {
        let body = read_doc_body(handoff, &d.slug)?.unwrap_or_default();
        let mut text = d.title.clone();
        text.push(' ');
        text.push_str(&d.tags.join(" "));
        text.push(' ');
        text.push_str(&body);
        index_texts.push(text);
    }

    let corpus = lexsim::Corpus::build_weighted(&index_texts);
    let query_tokens = lexsim::tokenize_weighted(query);
    let scope_paths: Vec<Vec<String>> = docs.iter().map(|d| d.scope_paths.clone()).collect();
    let config = RankConfig {
        min_score: DOC_QUERY_MIN_SCORE,
        relative_threshold: 0.0,
        scope_path_bonus: SCOPE_PATH_BONUS,
        limit: docs.len(),
    };
    let ranked = rank_by_bm25_and_scope(&corpus, &query_tokens, &scope_paths, &[], &config);
    Ok(ranked.into_iter().map(|item| item.index).collect())
}

/// `handoff_doc_delete` — delete a document (by `doc_id` or `slug`) and its
/// body file, unlink it from any linked tasks, remove it from its parent's
/// `children`, and orphan (clear `parent_id` on) any of its own children.
/// See `wiki/130-document-management.md` §5.4.
pub fn handle_doc_delete(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let doc_id = arguments
        .get("doc_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'doc_id' is required"))?;

    let mut corpus = CallDocs::new(handoff);
    // By slug, else by id, as `resolve_doc` does.
    let found = match read_doc_hashed(handoff, doc_id)? {
        Some(doc) => Some(doc),
        None => match corpus.find(doc_id)? {
            Some(doc) => read_doc_hashed(handoff, &doc.slug)?,
            None => None,
        },
    };
    let doc = found.ok_or_else(|| anyhow::anyhow!("Document not found: {doc_id}"))?;

    let mut warnings: Vec<String> = Vec::new();

    delete_doc_body(handoff, &doc.slug)?;
    delete_doc(handoff, &doc.slug)?;
    corpus.changed(&doc.slug);

    if !doc.task_ids.is_empty() {
        let tasks_dir = handoff.join("tasks");
        let report = sync_doc_task_links(&tasks_dir, &doc.id, &doc.title, &[], &doc.task_ids)?;
        if !report.unresolved.is_empty() {
            warnings.push(format!(
                "Could not resolve task id(s) for unlinking: {}",
                report.unresolved.join(", ")
            ));
        }
        warnings.extend(report.failure_warnings());
    }

    if let Some(parent_id) = &doc.parent_id {
        if let Some(mut parent) = corpus.find(parent_id)? {
            let before = parent.children.len();
            parent.children.retain(|c| c != &doc.id);
            if parent.children.len() != before {
                write_doc(handoff, &parent)?;
                corpus.changed(&parent.slug);
            }
        } else {
            warnings.push(format!("Parent document not found: {parent_id}"));
        }
    }

    for child_id in &doc.children {
        if let Some(mut child) = corpus.find(child_id)? {
            child.parent_id = None;
            write_doc(handoff, &child)?;
            corpus.changed(&child.slug);
        } else {
            warnings.push(format!("Child document not found: {child_id}"));
        }
    }

    crate::context::doc_corpus_cache()
        .lock()
        .expect("cache")
        .increment_generation();

    // FR-905 (wiki/220 §4.3): if the deleted document held any requirement
    // SubItems, `_requirements_summary.json` must be refreshed so it stops
    // reflecting a now-deleted document — including deleting the file
    // entirely if this was the last document with any requirements
    // (`write_requirements_summary` handles that). Guarded on the deleted
    // doc actually having had SubItems so a routine delete of a
    // requirement-less document doesn't pay for a corpus read.
    let had_requirements = doc
        .verification
        .as_ref()
        .is_some_and(|v| v.items.iter().any(|i| !i.sub_items.is_empty()));
    if had_requirements {
        write_requirements_summary(handoff, corpus.set()?.docs())?;
    }

    let (roadmap_detached, detach_warning) =
        roadmap_health::report_detached(handoff, Some(&doc), None, &mut corpus);
    warnings.extend(detach_warning);
    let mut out = json!({
        "deleted": true,
        "doc_id": doc.id,
        "section_count": doc.sections.len(),
        "warnings": warnings,
    });
    if let Some((key, ids)) = roadmap_detached {
        out[key] = ids;
    }
    Ok(to_json(&out))
}

/// `handoff_doc_reassemble` — read a document's (by `doc_id` or `slug`)
/// original Markdown body directly from `_doc.<slug>.md` (v5: the `.md` file
/// already *is* the original document, restoring BOM/frontmatter is the only
/// reassembly step left), and detect drift (the body's current content hash
/// no longer matches the recorded `content_hash` — e.g. edited directly
/// outside `doc_save`). See `wiki/130-document-management.md` §5.5.
pub fn handle_doc_reassemble(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let doc_id = arguments
        .get("doc_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'doc_id' is required"))?;

    let doc = resolve_doc(handoff, doc_id)?
        .ok_or_else(|| anyhow::anyhow!("Document not found: {doc_id}"))?;

    let body = read_full_body(handoff, &doc)?.unwrap_or_default();

    // `doc.content_hash` is recomputed fresh from the body on every read
    // (t123.2), so comparing it to itself would never detect drift.
    // `doc.source.canonical_hash` is the hash persisted at the *last
    // `doc_save`* (untouched by the on-read recompute — see
    // `storage::docs::read_doc`), so that's the correct "was this edited
    // out-of-band since the last save" baseline.
    //
    // t370.15 (PR-4, wiki/240-performance-design.md §6): `doc.content_hash`
    // above is always composed from section hashes now (see
    // `storage::docs::recompute_sections_and_hash`), but `canonical_hash` may
    // still hold a value a pre-t370.15 binary computed via the old direct
    // `lexsim::content_hash(whole_body)` pass — a *different* value than the
    // new scheme produces even for byte-identical content.
    // `source.content_hash_scheme` (`None` for a document no t370.15-or-later
    // binary has written yet) tells the two apart: only compare the composed
    // `content_hash` against `canonical_hash` once both sides are known to
    // use the same scheme. For a legacy document, fall back to computing the
    // *old*-scheme hash of the current body for this one comparison instead
    // — self-healing, since the next write (`doc_save`/`doc_update_section`)
    // persists the new scheme's marker (`storage::docs::write_doc_with_body`)
    // and this fallback is never needed again for that document.
    let drifted = if doc.source.content_hash_scheme.is_some() {
        doc.source.canonical_hash.as_deref() != doc.content_hash.as_deref()
    } else {
        doc.source.canonical_hash.as_deref() != Some(lexsim::content_hash(&body).as_str())
    };

    let output_path = arguments.get("output_path").and_then(|v| v.as_str());
    let mut out = json!({
        "doc_id": doc.id,
        "body": body,
        "drifted": drifted,
    });
    if let Some(path) = output_path {
        let path = resolve_project_path(&ctx.project_dir, path);
        std::fs::write(&path, &body).with_context(|| {
            format!("Failed to write reassembled document to {}", path.display())
        })?;
        out["output_path"] = json!(path);
    }

    Ok(to_json(&out))
}

/// `handoff_doc_tree` — traverse a document's family tree starting from
/// `doc_id`: its immediate parent (if any) plus `depth` levels of children,
/// optionally including its `related` (semantic) links. See
/// `wiki/130-document-management.md` §5.6.
pub fn handle_doc_tree(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let doc_id = arguments
        .get("doc_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'doc_id' is required"))?;

    let depth = arguments
        .get("depth")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_TREE_DEPTH);

    let include_related = arguments
        .get("include_related")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let doc = resolve_doc(handoff, doc_id)?
        .ok_or_else(|| anyhow::anyhow!("Document not found: {doc_id}"))?;

    let mut tree = doc_tree_node_json(handoff, &doc, include_related)?;

    let parent = match &doc.parent_id {
        Some(parent_id) => find_doc_by_id(handoff, parent_id)?.map(|p| doc_tree_summary_json(&p)),
        None => None,
    };
    tree["parent"] = parent.unwrap_or(Value::Null);

    tree["children"] = json!(doc_tree_children(
        handoff,
        &doc.children,
        depth,
        include_related
    )?);

    Ok(to_json(&tree))
}

/// Default depth for `handoff_doc_tree` when `depth` is omitted (spec §5.6).
const DEFAULT_TREE_DEPTH: u64 = 2;

/// Recursively builds the `children` array for [`handle_doc_tree`], descending
/// up to `depth` levels. Missing child documents (broken link) are skipped
/// rather than erroring the whole traversal.
fn doc_tree_children(
    handoff: &Path,
    child_ids: &[String],
    depth: u64,
    include_related: bool,
) -> Result<Vec<Value>> {
    if depth == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(child_ids.len());
    for child_id in child_ids {
        let Some(child) = find_doc_by_id(handoff, child_id)? else {
            continue;
        };
        let mut node = doc_tree_node_json(handoff, &child, include_related)?;
        node["children"] = json!(doc_tree_children(
            handoff,
            &child.children,
            depth - 1,
            include_related
        )?);
        out.push(node);
    }
    Ok(out)
}

/// Compact `{id, title, doc_type}` summary used for `parent` and family-tree
/// list entries (`related`) in `doc_tree`'s output.
fn doc_tree_summary_json(doc: &DocMetadata) -> Value {
    json!({
        "id": doc.id,
        "title": doc.title,
        "doc_type": doc.doc_type,
    })
}

/// One node in the `doc_tree` output: id/title/doc_type plus (optionally)
/// `related` summaries (each resolved to `{id, rel, title}`). `children` is
/// populated by the caller afterward.
fn doc_tree_node_json(handoff: &Path, doc: &DocMetadata, include_related: bool) -> Result<Value> {
    let mut related: Vec<Value> = Vec::new();
    if include_related {
        for r in &doc.related {
            // related entries may point cross-tree/cross-project ids that
            // don't resolve locally; that lookup is deferred to a future
            // resolver (spec §10.3) — for now a related id that can't be
            // read from this project's docs/ is a no-op skip, matching the
            // same lenient policy as read_all_docs.
            let Some(target) = find_doc_by_id(handoff, &r.id)? else {
                continue;
            };
            related.push(json!({ "id": r.id, "rel": r.rel, "title": target.title }));
        }
    }
    Ok(json!({
        "id": doc.id,
        "title": doc.title,
        "doc_type": doc.doc_type,
        "children": [],
        "related": related,
    }))
}

/// Recomputes `Verification.status` from its items (wiki/140-verification-matrix.md
/// §3.3): all pending -> "pending"; all verified/skipped -> "verified";
/// otherwise -> "in_review". v2 (§7.4): an item with `sub_items` is judged by
/// its sub_items' aggregate effective status, not its own `status` field —
/// see `item_effective_status`.
pub(crate) fn recompute_verification_status(items: &[VerificationItem]) -> String {
    let statuses: Vec<String> = items.iter().map(item_effective_status).collect();
    if statuses.iter().all(|s| s == "pending") {
        "pending".to_string()
    } else if statuses.iter().all(|s| s == "verified" || s == "skipped") {
        "verified".to_string()
    } else {
        "in_review".to_string()
    }
}

/// v2 (§7.4): the effective status of a `VerificationItem` for the purposes
/// of the parent `Verification.status` rollup. An item with no `sub_items`
/// uses its own `status` unchanged (v1 behavior). An item with `sub_items`
/// is judged by their aggregate: all verified/skipped -> "verified", all
/// pending -> "pending", otherwise -> "in_review" (a partial mix, distinct
/// from "pending").
fn item_effective_status(item: &VerificationItem) -> String {
    if item.sub_items.is_empty() {
        return item.status.clone();
    }
    if item
        .sub_items
        .iter()
        .all(|s| s.status == "verified" || s.status == "skipped")
    {
        "verified".to_string()
    } else if item.sub_items.iter().all(|s| s.status == "pending") {
        "pending".to_string()
    } else {
        "in_review".to_string()
    }
}

/// Parses a JSON array of `{path, lines?, label?}` objects into `CodeRef`s.
/// Entries missing the required `path` are skipped. `content_hash` is always
/// derived from the file below `project_root` (wiki/430 §3.1), never taken
/// from the input.
fn code_refs_from_value(project_root: &Path, v: &Value) -> Vec<CodeRef> {
    let mut refs: Vec<CodeRef> = v
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|r| {
                    let path = r.get("path").and_then(|v| v.as_str())?.to_string();
                    Some(CodeRef {
                        path,
                        lines: r.get("lines").and_then(|v| v.as_str()).map(str::to_string),
                        label: r.get("label").and_then(|v| v.as_str()).map(str::to_string),
                        content_hash: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    code_hash::stamp_content_hashes(project_root, &mut refs);
    refs
}

/// Source file extensions `suggest_refs` scans for impl/test definitions
/// (t124.6). Kept as a small fixed list rather than "every file" so a scan
/// stays fast and doesn't surface binary/asset noise; extend here if a
/// project needs another language.
const SUGGEST_REFS_EXTENSIONS: &[&str] = &["rs", "ts", "tsx", "py", "go", "js", "jsx"];

/// Maximum number of impl_ref/test_ref candidates returned per verification
/// item by `suggest_refs` (spec: "Return at most ~20 suggestions per item to
/// avoid overwhelming output"), applied independently to each of the two
/// lists.
const SUGGEST_REFS_MAX_PER_ITEM: usize = 20;

/// A single scanned definition (function/struct/impl/mod, or a test
/// function) found while walking `scope_paths` — the raw material
/// `suggest_refs` matches against verification item headings.
struct ScannedDefinition {
    /// Path to the source file, relative to the project root (matches the
    /// `path` shape already used by `CodeRef`/`set_refs`).
    rel_path: String,
    /// The identifier name found after the defining keyword (e.g. the `foo`
    /// in `fn foo(...)`), used for the heading fuzzy-match.
    name: String,
    /// 1-based line number the definition starts on, used to build the
    /// `lines` hint on the suggested `CodeRef`.
    line: usize,
}

/// Walks `doc.scope_paths` under `project_dir` and, for every verification
/// item, returns impl/test ref candidates whose definition name fuzzy-
/// matches the item's heading (t124.6). Read-only — never touches the
/// document or the filesystem beyond reading source files.
fn suggest_refs(project_dir: &Path, doc: &DocMetadata, v: &Verification) -> Vec<Value> {
    let files = scan_scope_files(project_dir, &doc.scope_paths);
    let (impl_defs, test_defs) = scan_definitions(project_dir, &files);

    v.items
        .iter()
        .map(|item| {
            let heading = item.label.clone().unwrap_or_else(|| item.heading.clone());
            let keywords = heading_keywords(&heading);

            let suggested_impl_refs = match_definitions(&impl_defs, &keywords);
            let suggested_test_refs = match_definitions(&test_defs, &keywords);

            json!({
                "fragment_seq": item.fragment_seq,
                "heading": item.heading,
                "suggested_impl_refs": suggested_impl_refs,
                "suggested_test_refs": suggested_test_refs,
            })
        })
        .collect()
}

/// Recursively collects every file under `project_dir` whose relative path
/// starts with one of `scope_paths` (prefix match, spec: "Look for files
/// matching scope_paths patterns") and whose extension is in
/// [`SUGGEST_REFS_EXTENSIONS`]. `scope_paths` entries are relative to
/// `project_dir` (e.g. `src/mcp/handlers/`), matching how `scope_paths` is
/// documented and used elsewhere (BM25 scope bonus, shared-scope graph
/// edges).
fn scan_scope_files(project_dir: &Path, scope_paths: &[String]) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for scope in scope_paths {
        let root = project_dir.join(scope);
        walk_dir(&root, &mut out);
    }
    out
}

fn walk_dir(path: &Path, out: &mut Vec<std::path::PathBuf>) {
    if path.is_file() {
        if has_suggest_refs_extension(path) {
            out.push(path.to_path_buf());
        }
        return;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            walk_dir(&p, out);
        } else if has_suggest_refs_extension(&p) {
            out.push(p);
        }
    }
}

fn has_suggest_refs_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| SUGGEST_REFS_EXTENSIONS.contains(&ext))
}

/// Splits `files` into impl definitions (fn/struct/impl/mod) and test
/// definitions (files under a `tests/` dir, named `*_test.*`/`test_*`, or
/// containing `#[test]`/`#[cfg(test)]`-marked functions), per-file, by
/// scanning each line with the heuristics from the task spec.
fn scan_definitions(
    project_dir: &Path,
    files: &[std::path::PathBuf],
) -> (Vec<ScannedDefinition>, Vec<ScannedDefinition>) {
    let mut impl_defs = Vec::new();
    let mut test_defs = Vec::new();

    for file in files {
        let Ok(content) = std::fs::read_to_string(file) else {
            continue;
        };
        let rel_path = file
            .strip_prefix(project_dir)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/");
        let is_test_file = is_test_path(&rel_path);

        let mut next_is_test_fn = false;
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim_start();
            let line_no = idx + 1;

            if trimmed.starts_with("#[test]") || trimmed.starts_with("#[cfg(test)]") {
                next_is_test_fn = true;
                continue;
            }

            if let Some(name) = extract_test_fn_name(trimmed) {
                if is_test_file || next_is_test_fn {
                    test_defs.push(ScannedDefinition {
                        rel_path: rel_path.clone(),
                        name,
                        line: line_no,
                    });
                }
                next_is_test_fn = false;
                continue;
            }
            next_is_test_fn = false;

            if let Some(name) = extract_impl_def_name(trimmed) {
                let bucket = if is_test_file {
                    &mut test_defs
                } else {
                    &mut impl_defs
                };
                bucket.push(ScannedDefinition {
                    rel_path: rel_path.clone(),
                    name,
                    line: line_no,
                });
            }
        }
    }

    (impl_defs, test_defs)
}

fn is_test_path(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    lower.split('/').any(|seg| seg == "tests" || seg == "test")
        || lower.contains("_test.")
        || lower.contains("/test_")
        || lower.starts_with("test_")
}

/// Recognizes `fn test_*` / `def test_*` test-function definitions
/// (spec: "`fn test_`") regardless of visibility/async modifiers.
fn extract_test_fn_name(trimmed: &str) -> Option<String> {
    for prefix in ["pub async fn ", "pub fn ", "async fn ", "fn ", "def "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if rest.trim_start().starts_with("test_") {
                return extract_identifier(rest);
            }
        }
    }
    None
}

/// Recognizes impl-style definitions the spec calls out: `fn `, `pub fn `,
/// `struct `, `impl `, `mod `.
fn extract_impl_def_name(trimmed: &str) -> Option<String> {
    for prefix in [
        "pub async fn ",
        "pub fn ",
        "async fn ",
        "fn ",
        "pub struct ",
        "struct ",
        "pub mod ",
        "mod ",
        "impl ",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return extract_identifier(rest);
        }
    }
    None
}

/// Pulls the leading identifier (`[A-Za-z0-9_]+`) off the start of `rest`,
/// e.g. `"foo(bar: &str) {"` -> `"foo"`, `"Foo<T> for Bar"` -> `"Foo"`.
fn extract_identifier(rest: &str) -> Option<String> {
    let ident: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if ident.is_empty() {
        None
    } else {
        Some(ident)
    }
}

/// Splits a heading into lowercase keyword tokens for the fuzzy match
/// (spec: "case-insensitive substring match"), dropping short/common words
/// that would otherwise match almost every identifier.
fn heading_keywords(heading: &str) -> Vec<String> {
    const STOPWORDS: &[&str] = &["the", "a", "an", "of", "to", "and", "or", "for", "in", "on"];
    heading
        .split(|c: char| !c.is_alphanumeric())
        .map(|w| w.to_ascii_lowercase())
        .filter(|w| w.len() > 2 && !STOPWORDS.contains(&w.as_str()))
        .collect()
}

/// Matches `defs` whose `name` (case-insensitive) contains any of
/// `keywords` as a substring, deduplicates by `(path, name)`, and caps the
/// result at [`SUGGEST_REFS_MAX_PER_ITEM`].
fn match_definitions(defs: &[ScannedDefinition], keywords: &[String]) -> Vec<Value> {
    if keywords.is_empty() {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for def in defs {
        let name_lower = def.name.to_ascii_lowercase();
        let matches = keywords.iter().any(|kw| name_lower.contains(kw.as_str()));
        if !matches {
            continue;
        }
        let key = (def.rel_path.clone(), def.name.clone());
        if !seen.insert(key) {
            continue;
        }
        out.push(json!({
            "path": def.rel_path,
            "lines": def.line.to_string(),
            "label": def.name,
        }));
        if out.len() >= SUGGEST_REFS_MAX_PER_ITEM {
            break;
        }
    }
    out
}

/// Summary counts used by both `doc_verify`'s mutation response and
/// `doc_verify_status`'s `progress` block.
struct VerificationCounts {
    checked: usize,
    skipped: usize,
    pending: usize,
    total: usize,
    stale: usize,
}

/// v2 (§7.4): counts every leaf verification unit — a top-level item that
/// has no `sub_items` counts itself directly (v1 behavior, includes freeform
/// items), while an item that *does* have `sub_items` counts each sub_item
/// instead of itself (so `total` is "top-level item count (leaf-only) + all
/// sub_items count", matching the spec's "トップレベル + 全 sub_items の合計").
fn count_verification(doc: &DocMetadata, v: &Verification) -> VerificationCounts {
    let mut checked = 0;
    let mut skipped = 0;
    let mut pending = 0;
    let mut stale = 0;

    for item in &v.items {
        if item.sub_items.is_empty() {
            match item.status.as_str() {
                "verified" => checked += 1,
                "skipped" => skipped += 1,
                _ => pending += 1,
            }
        } else {
            for sub in &item.sub_items {
                match sub.status.as_str() {
                    "verified" => checked += 1,
                    "skipped" => skipped += 1,
                    _ => pending += 1,
                }
            }
        }
        if item_is_stale(doc, item) {
            stale += 1;
        }
    }

    VerificationCounts {
        checked,
        skipped,
        pending,
        total: checked + skipped + pending,
        stale,
    }
}

/// An item is stale when it was verified at a content_hash that no longer
/// matches its section's current content_hash (spec §3.5) — items never
/// verified (`content_hash_at_verify: None`) are never stale, items whose
/// section has been removed (sync should have dropped them, but be
/// defensive) are treated as stale so drift is never silently hidden, and
/// freeform items (v2, `fragment_seq: None`) are never stale since they are
/// not tied to any section's content_hash.
///
/// t360.42 S4 (M1 adversarial review, BLOCKER-adjacent fix): a *found*
/// section whose `content_hash` is `None` is indeterminate, not stale.
/// `handle_doc_verify`'s lazy actions (`skip`/`set_refs`/`set_dev_stage`/...,
/// see [`action_needs_content_hash`]) load the document via
/// `resolve_doc_for_verify(need_hash: false)`, which returns every section's
/// `content_hash` as `None` (P-M1/t370.8) regardless of whether some other
/// item on the same document was `check`ed earlier and does carry a real
/// `content_hash_at_verify`. Treating `None` as "definitely different" made
/// every already-checked item on the document count as stale in that lazy
/// mutation response, even though the very next `doc_verify_status` call
/// (which always resolves a real hash) reports it correctly as not stale —
/// a transient false positive from the response's own laziness, not real
/// drift. Only a *removed* section (no match by `fragment_seq` at all) still
/// defaults to stale.
fn item_is_stale(doc: &DocMetadata, item: &VerificationItem) -> bool {
    let Some(hash_at_verify) = &item.content_hash_at_verify else {
        return false;
    };
    let Some(fragment_seq) = item.fragment_seq else {
        return false;
    };
    match doc.sections.iter().find(|s| s.seq == fragment_seq) {
        Some(section) => match &section.content_hash {
            Some(hash) => hash.as_str() != hash_at_verify.as_str(),
            None => false,
        },
        None => true,
    }
}

/// Cross-document requirement progress, keyed by `SubItem.priority`
/// (requirements-traceability P0 §4.1 output shape, reused verbatim as the
/// `_requirements_summary.json` cache written by [`write_requirements_summary`]).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub(crate) struct PrioritySummary {
    pub(crate) total: usize,
    pub(crate) implemented: usize,
    pub(crate) tested: usize,
    pub(crate) verified: usize,
}

/// Cross-document requirement progress, keyed by the `C{n}` prefix of
/// `SubItem.stable_id` (P0 §4.1).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub(crate) struct CategorySummary {
    pub(crate) total: usize,
    pub(crate) implemented: usize,
    pub(crate) coverage_pct: f64,
}

/// Percent of requirements at each `dev_stage` milestone
/// (`implemented` ⊇ `tested` ⊇ `verified`), across every SubItem counted
/// into a [`RequirementsSummary`] (P0 §4.1 `coverage` block).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub(crate) struct CoverageSummary {
    pub(crate) impl_pct: f64,
    pub(crate) test_pct: f64,
    pub(crate) verified_pct: f64,
}

/// Per-task requirement progress (requirements-traceability integration
/// reform §3.2): how many SubItems linked to a given task id are at each
/// `dev_stage`, keyed by that `dev_stage` value (e.g. `"not_started"`,
/// `"implemented"`). A SubItem with no `dev_stage` set counts under
/// [`UNSET_DEV_STAGE`], matching [`aggregate_requirements`]'s own fallback.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub(crate) struct TaskCoverageSummary {
    pub(crate) total: usize,
    #[serde(flatten)]
    pub(crate) by_dev_stage: std::collections::HashMap<String, usize>,
}

/// One flattened requirement in the `items` array of
/// [`RequirementsSummary`], carrying enough data for the VSCode extension
/// to render per-item tables/explorers without re-reading every
/// `_doc.*.md` frontmatter individually.
///
/// Deliberately has **no** `state` field (wiki/220-vmodel-integration-design.md
/// §2.7 / S4): M1 t360.10 briefly added one, populated only by a
/// `_with_states` variant with no production caller — every real reader of
/// `_requirements_summary.json` (this summary's own file) that wants
/// verification `state` reads it from `_trace_report.json`'s `items[]`
/// instead (t360.13, wiki/220 §3.4), which is built from a real
/// `crate::trace::TraceGraph` (runs + task links), not from `docs` alone.
/// Keeping a permanently-absent `state` key here would be a contract field
/// with no real value behind it — removed rather than left as dead wiring.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct SummaryRequirementItem {
    pub(crate) stable_id: String,
    pub(crate) title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) priority: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) dev_stage: Option<String>,
    pub(crate) verification_status: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) impl_refs: Vec<crate::storage::docs::model::CodeRef>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) test_refs: Vec<crate::storage::docs::model::CodeRef>,
    pub(crate) doc_id: String,
    pub(crate) doc_slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) fragment_seq: Option<usize>,
    pub(crate) sub_item_index: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) task_ids: Vec<String>,
    /// `SubItem.category` (wiki/220-vmodel-integration-design.md §2.3, M1
    /// t360.6): `"check"` for a right-side layer item (excluded from every
    /// requirement-count aggregate above — `total`/`by_status`/
    /// `by_priority`/`by_category`/`coverage`/`task_coverage` — since it is
    /// a verification item, not a requirement), `"requirement"` (the
    /// pre-M1 default) or another free-extensible value otherwise.
    pub(crate) category: String,
    /// Effective layer (`sub.layer.or(doc.layer)`, §2.3) this item lives on.
    /// `None` for a non-layer item/document.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) layer: Option<String>,
    /// Verification method (`SubItem.method`: `manual`/`auto`/...), omitted
    /// when unset (SPEC-VT-001).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) method: Option<String>,
    /// ISO 29119 test environment (`SubItem.environment`), omitted when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) environment: Option<String>,
}

/// Cross-document requirement (`SubItem`) aggregate — the same shape
/// `handoff_doc_req_status` (P1 §4.1, `docs_query::handle_doc_req_status`)
/// returns, and what [`write_requirements_summary`] persists to
/// `.handoff/docs/_requirements_summary.json` for the VSCode extension
/// (P0 §2.7, §3.4). `task_coverage` (integration-reform §3.2) is keyed by
/// task id, one entry per task referenced by at least one SubItem's
/// `task_ids`. `items` carries every individual requirement so the VSCode
/// extension can render per-item views without re-reading doc frontmatter.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub(crate) struct RequirementsSummary {
    pub(crate) total: usize,
    pub(crate) by_status: std::collections::HashMap<String, usize>,
    pub(crate) by_priority: std::collections::HashMap<String, PrioritySummary>,
    pub(crate) by_category: std::collections::HashMap<String, CategorySummary>,
    pub(crate) coverage: CoverageSummary,
    pub(crate) task_coverage: std::collections::HashMap<String, TaskCoverageSummary>,
    pub(crate) items: Vec<SummaryRequirementItem>,
}

/// `priority` fallback for a `SubItem` that has no priority assigned yet
/// (P0 §3.4 "重要": `priority` が `None` の場合は `"unset"` としてカウント).
pub(crate) const UNSET_PRIORITY: &str = "unset";

/// Extracts the `C{n}` category prefix from a `stable_id` (e.g.
/// `"C01-2.1.1.1"` -> `"C01"`), per P0 §3.4 ("category は stable_id の接頭辞
/// (C01, C07 等) から抽出"). A `stable_id` with no `-` (or no id at all) has
/// no category and is excluded from `by_category` — there is nothing
/// meaningful to bucket it under.
pub(crate) fn category_prefix_from_stable_id(stable_id: &str) -> Option<&str> {
    stable_id.split('-').next().filter(|s| !s.is_empty())
}

/// Walks every `DocMetadata.verification.items[].sub_items[]` across `docs`
/// and aggregates requirement-level progress (P0 §3.4 / §4.1). Only
/// `SubItem`s count as "requirements" here — top-level `VerificationItem`s
/// without `sub_items` track section-review state, not individual
/// requirements, so they are not part of this aggregate. A `SubItem` with
/// no `stable_id` (`None` or an empty string, t377.3) is skipped entirely —
/// excluded from `items` as well as `total`/every count below — matching
/// `handle_doc_req_list`'s equivalent skip (`docs_query.rs`).
pub(crate) fn aggregate_requirements(docs: &[DocMetadata]) -> RequirementsSummary {
    let mut summary = RequirementsSummary::default();
    let mut impl_count = 0usize;
    let mut test_count = 0usize;
    let mut verified_count = 0usize;

    for doc in docs {
        let Some(v) = &doc.verification else {
            continue;
        };
        for item in &v.items {
            for sub in &item.sub_items {
                // t377.3: a SubItem with no `stable_id` at all (`None`) or
                // an empty string (`Some("")` — 35 of aelm's SubItems have
                // this shape) has nothing stable to key it on. Skip it
                // entirely — from `items` as well as every count below —
                // matching `handle_doc_req_list`'s existing `stable_id:
                // None` skip (`docs_query.rs`); counting it would inflate
                // `total`/`by_priority` and pollute
                // `_requirements_summary.json`, which the VSCode extension's
                // Remaining Work view reads directly.
                if sub.stable_id.as_deref().unwrap_or("").is_empty() {
                    continue;
                }

                let status = sub.dev_stage.as_deref().unwrap_or(UNSET_DEV_STAGE);

                // wiki/220 §2.3/M1 t360.6: a `category == "check"` SubItem
                // is a verification item (right-side layer body item), not
                // a requirement — it is listed in `items` (with its
                // `layer`/`category`) but excluded from every count above.
                // An item of a plan document is planned work, not a
                // requirement: listed the same way, counted nowhere.
                let is_check = sub.category == "check";
                if !is_check && doc.doc_type != PLAN_DOC_TYPE {
                    summary.total += 1;
                    *summary.by_status.entry(status.to_string()).or_insert(0) += 1;

                    let priority = sub.priority.as_deref().unwrap_or(UNSET_PRIORITY);
                    let p = summary.by_priority.entry(priority.to_string()).or_default();
                    p.total += 1;

                    let is_impl = matches!(status, "implemented" | "tested" | "verified");
                    let is_tested = matches!(status, "tested" | "verified");
                    let is_verified = status == "verified";
                    if is_impl {
                        impl_count += 1;
                        p.implemented += 1;
                    }
                    if is_tested {
                        test_count += 1;
                        p.tested += 1;
                    }
                    if is_verified {
                        verified_count += 1;
                        p.verified += 1;
                    }

                    if let Some(category) = sub
                        .stable_id
                        .as_deref()
                        .and_then(category_prefix_from_stable_id)
                    {
                        let c = summary.by_category.entry(category.to_string()).or_default();
                        c.total += 1;
                        if is_impl {
                            c.implemented += 1;
                        }
                    }

                    for task_id in &sub.task_ids {
                        let t = summary.task_coverage.entry(task_id.clone()).or_default();
                        t.total += 1;
                        *t.by_dev_stage.entry(status.to_string()).or_insert(0) += 1;
                    }
                }

                summary.items.push(SummaryRequirementItem {
                    stable_id: sub.stable_id.clone().unwrap_or_default(),
                    title: sub.description.clone(),
                    priority: sub.priority.clone(),
                    dev_stage: sub.dev_stage.clone(),
                    verification_status: sub.status.clone(),
                    impl_refs: sub.impl_refs.clone(),
                    test_refs: sub.test_refs.clone(),
                    doc_id: doc.id.clone(),
                    doc_slug: doc.slug.clone(),
                    fragment_seq: item.fragment_seq,
                    sub_item_index: sub.index,
                    task_ids: sub.task_ids.clone(),
                    category: sub.category.clone(),
                    layer: sub.layer.clone().or_else(|| doc.layer.clone()),
                    method: sub.method.clone(),
                    environment: sub.environment.clone(),
                });
            }
        }
    }

    for c in summary.by_category.values_mut() {
        c.coverage_pct = if c.total == 0 {
            0.0
        } else {
            (c.implemented as f64 / c.total as f64) * 100.0
        };
    }

    let total = summary.total;
    summary.coverage = CoverageSummary {
        impl_pct: percent(impl_count, total),
        test_pct: percent(test_count, total),
        verified_pct: percent(verified_count, total),
    };

    summary
}

fn percent(count: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        (count as f64 / total as f64) * 100.0
    }
}

/// Bench-only entry point (t370.7, wiki/240-performance-design.md §7):
/// `aggregate_requirements` and its return type `RequirementsSummary` are
/// both `pub(crate)` (internal aggregation, not part of this crate's public
/// API) — `benches/docs_read.rs` is compiled as its own crate and can only
/// see `pub` items, so this thin wrapper is the minimal `pub` surface that
/// lets it measure `aggregate_requirements`'s cost, returning primitive
/// counts (mirrors `bench_build_task_index`'s `(index.len(), summary.total)`
/// pattern in that same bench file) rather than promoting the whole
/// `RequirementsSummary` nested type tree (`PrioritySummary`,
/// `CategorySummary`, `CoverageSummary`, `TaskCoverageSummary`,
/// `SummaryRequirementItem`) to `pub` just for a benchmark. `#[doc(hidden)]`
/// marks it as excluded from the crate's public API despite the `pub`
/// visibility Rust requires for cross-crate bench access.
#[doc(hidden)]
pub fn aggregate_requirements_bench_metrics(docs: &[DocMetadata]) -> (usize, usize) {
    let summary = aggregate_requirements(docs);
    (summary.total, summary.items.len())
}

/// Input fingerprint recorded alongside every derived file this task's write
/// discipline applies to (`_requirements_summary.json` here; `t360.13`'s
/// `_trace_report.json` reuses [`compute_derived_inputs`] verbatim) — wiki/220
/// §4.3 r3, wiki/240-performance-design.md §4 P-M4.
///
/// Once a derived file is only rewritten when its *content* changes (P-M4),
/// the file's own mtime stops being a valid freshness signal — it can lag
/// arbitrarily far behind the last time an *input* changed. `inputs` is the
/// replacement: a cheap-to-recompute (`stat` only, no file content read)
/// summary of every input this file's content depends on. A reader (MCP
/// itself, or the VSCode extension) recomputes the same fingerprint from the
/// current filesystem state and compares — equal means "still fresh",
/// different means "stale, recompute".
///
/// - `docs_*`: every `_doc.*.md` in `docs/` (the same filter
///   [`crate::storage::docs::read_all_docs`] uses — this excludes
///   `_requirements_summary.json` itself and any other derived file, since
///   none of them match the `_doc.*.md` pattern).
/// - `tasks_*`: every `_task.<status>.json` anywhere under `tasks/`
///   (recursive — child tasks live in nested directories). The reverse
///   `task_ids` link a `SubItem` carries has the task side as its source of
///   truth (D3), so a task-only edit (e.g. `dev_stage` propagation) must
///   also be able to invalidate this fingerprint.
/// - `runs_*`: every file under `runs/` (month subdirectories included)
///   except `_latest.json`. `runs/` is created by M1 (t360.8) and does not
///   exist yet, so a missing directory reports `runs_count: 0`,
///   `runs_max_id: None` rather than erroring — there is nothing to be
///   stale relative to yet.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct DerivedInputs {
    pub(crate) docs_max_mtime_ns: u64,
    pub(crate) docs_count: usize,
    pub(crate) tasks_max_mtime_ns: u64,
    pub(crate) tasks_count: usize,
    pub(crate) runs_count: usize,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub(crate) runs_max_id: Option<String>,
    /// M2 (wiki/260-vmodel-m2-design.md §5.2/E8, M2-07): FNV-1a 64bit hex of
    /// `.handoff/config.toml`'s raw bytes — `None` when the file doesn't
    /// exist (nothing to fingerprint, rather than a fabricated "empty
    /// config" hash that would collide with a project that deletes its
    /// config entirely). Deliberately coarse (whole-file bytes, not a
    /// `[trace]`-only parse): `[trace]` settings (layers/profiles/lint) can
    /// change a derivation's result without touching any document or task,
    /// which neither `docs_*` nor `tasks_*` above would ever detect — a TS
    /// reimplementation computes the same value with the existing `fnv1aHex`
    /// helper over the same raw bytes rather than re-normalizing TOML
    /// (§5.2: normalizing would drift from this byte-for-byte definition).
    /// `#[serde(default)]` so a pre-M2-07 persisted fingerprint (the
    /// `_task_ids_rebuild.json` file, or an old `_trace_report.json`/
    /// `_requirements_summary.json` copy kept around for comparison)
    /// deserializes with `None` here instead of failing — and per §5.2,
    /// such a fingerprint is never compared on this field in the first
    /// place (`_task_ids_rebuild.json`'s own comparison only ever reads
    /// `tasks_max_mtime_ns`/`tasks_count`, see
    /// `rebuild_item_task_ids_full`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub(crate) config_fnv: Option<String>,
}

fn mtime_ns(meta: &std::fs::Metadata) -> Result<u64> {
    let modified = meta
        .modified()
        .context("file mtime unsupported on this platform")?;
    Ok(modified
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64)
}

fn stat_docs_input(handoff_dir: &Path) -> Result<(u64, usize)> {
    let dir = docs_dir(handoff_dir);
    if !dir.exists() {
        return Ok((0, 0));
    }
    let mut max_ns = 0u64;
    let mut count = 0usize;
    for entry in std::fs::read_dir(&dir)
        .with_context(|| format!("Failed to read docs dir: {}", dir.display()))?
    {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("_doc.") || !name.ends_with(".md") {
            continue;
        }
        max_ns = max_ns.max(mtime_ns(&entry.metadata()?)?);
        count += 1;
    }
    Ok((max_ns, count))
}

/// Below this many top-level `tasks/<id>` subtrees, spawning worker
/// threads costs more than it saves (S scale has ~20-25 top-level dirs;
/// thread-spawn overhead would dominate at that size) — the plain
/// sequential walk stays faster below this floor and is used instead.
const STAT_TASKS_PARALLEL_MIN_TOP_LEVEL_DIRS: usize = 16;

fn stat_tasks_input(tasks_dir: &Path) -> Result<(u64, usize)> {
    if !tasks_dir.exists() {
        return Ok((0, 0));
    }

    // `tasks/<id>` subtrees are independent, so the per-file `stat`
    // syscalls `stat_tasks_input_recursive` issues underneath each one —
    // the dominant cost of this function at L scale (measured ~21ms for
    // 3,000 tasks, ~6,000 total `readdir`/`stat` syscalls) — parallelize
    // cleanly across them (t370.11, wiki/240-performance-design.md §4 P-M4
    // follow-up: this was identified as the second contributor to the
    // `update_task_status_with_links` regression, alongside
    // `write_requirements_summary`'s full-file re-read). A single top-level
    // `read_dir` first splits `tasks_dir` into its immediate subdirectories
    // (each subtree handed to a worker) and any `_task.*.json` files that
    // sit directly in `tasks_dir` itself (a childless task at the root —
    // stat'd on the calling thread, since there is no subtree to hand off).
    let mut top_level_dirs = Vec::new();
    let mut max_ns = 0u64;
    let mut count = 0usize;
    for entry in std::fs::read_dir(tasks_dir)
        .with_context(|| format!("Failed to read dir: {}", tasks_dir.display()))?
    {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().to_string();
        if file_type.is_dir() {
            if !name.starts_with('.') {
                top_level_dirs.push(entry.path());
            }
        } else if file_type.is_file() && name.starts_with("_task.") && name.ends_with(".json") {
            stat_task_file(&entry, &mut max_ns, &mut count)?;
        }
    }

    let workers = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1)
        .min(top_level_dirs.len());
    if top_level_dirs.len() < STAT_TASKS_PARALLEL_MIN_TOP_LEVEL_DIRS || workers <= 1 {
        for dir in &top_level_dirs {
            stat_tasks_input_recursive(dir, &mut max_ns, &mut count)?;
        }
        return Ok((max_ns, count));
    }

    let chunk_size = top_level_dirs.len().div_ceil(workers).max(1);
    let chunk_results: Vec<Result<(u64, usize)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = top_level_dirs
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    let mut chunk_max_ns = 0u64;
                    let mut chunk_count = 0usize;
                    for dir in chunk {
                        stat_tasks_input_recursive(dir, &mut chunk_max_ns, &mut chunk_count)?;
                    }
                    Ok((chunk_max_ns, chunk_count))
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join().unwrap_or_else(|_| {
                    Err(anyhow::anyhow!("tasks input stat worker thread panicked"))
                })
            })
            .collect()
    });
    for chunk_result in chunk_results {
        let (chunk_max_ns, chunk_count) = chunk_result?;
        max_ns = max_ns.max(chunk_max_ns);
        count += chunk_count;
    }
    Ok((max_ns, count))
}

fn stat_tasks_input_recursive(dir: &Path, max_ns: &mut u64, count: &mut usize) -> Result<()> {
    let entries = match std::fs::read_dir(dir) {
        // Moved or removed since its parent was listed, or not readable: its
        // files are then left out, and counting them again once they can be
        // read changes the fingerprint.
        Err(e) if is_skipped_by_fingerprint(&e) => return Ok(()),
        entries => entries.with_context(|| format!("Failed to read dir: {}", dir.display()))?,
    };
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().to_string();
        if file_type.is_dir() {
            if name.starts_with('.') {
                continue;
            }
            stat_tasks_input_recursive(&entry.path(), max_ns, count)?;
        } else if file_type.is_file() && name.starts_with("_task.") && name.ends_with(".json") {
            stat_task_file(&entry, max_ns, count)?;
        }
    }
    Ok(())
}

/// The task-tree read errors the fingerprint passes over: one unreadable task
/// must not stop every write that records it.
fn is_skipped_by_fingerprint(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
    )
}

/// Adds one `_task.<status>.json` to the fingerprint. A status change may have
/// renamed it since it was listed; skipping it at worst makes the fingerprint
/// look stale to the next reader, which recomputes.
fn stat_task_file(entry: &std::fs::DirEntry, max_ns: &mut u64, count: &mut usize) -> Result<()> {
    let metadata = match entry.metadata() {
        Err(e) if is_skipped_by_fingerprint(&e) => return Ok(()),
        metadata => metadata?,
    };
    *max_ns = (*max_ns).max(mtime_ns(&metadata)?);
    *count += 1;
    Ok(())
}

fn stat_runs_input(runs_dir: &Path) -> Result<(usize, Option<String>)> {
    if !runs_dir.exists() {
        return Ok((0, None));
    }
    let mut count = 0usize;
    let mut max_name: Option<String> = None;
    stat_runs_input_recursive(runs_dir, &mut count, &mut max_name)?;
    Ok((count, max_name))
}

/// N6 (t360.43 M1 review): excludes dot-prefixed names in addition to
/// `_latest.json` — `crate::storage::atomic_write`/`runs::write_run_record`
/// both stage a write under a `.`-prefixed temp name
/// (`.{file_name}.tmp.{pid}.{seq}`) in the *same* directory before the final
/// rename/hard-link, so a `readdir` landing mid-write can otherwise observe
/// that transient file: `runs_count` would double-count the in-flight run
/// for the duration of the race, and (only when it is the very first run
/// ever recorded, so there is nothing else to compare against) `runs_max_id`
/// could briefly report the temp name itself. `runs::list_run_files_recursive`
/// (the sibling walk `runs::sync`/`trace_history` use) already excludes
/// these implicitly via its stricter `name.strip_suffix(".json")` filter
/// (the temp name's suffix is `.{pid}.{seq}`, never `.json`) — this filter
/// is made explicit here to match, and documented in
/// `tests/fixtures/summary/README.md`/`tests/fixtures/trace/README.md` so a
/// VSCode-side reimplementation applies the same rule.
fn stat_runs_input_recursive(
    dir: &Path,
    count: &mut usize,
    max_name: &mut Option<String>,
) -> Result<()> {
    for entry in
        std::fs::read_dir(dir).with_context(|| format!("Failed to read dir: {}", dir.display()))?
    {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().to_string();
        if file_type.is_dir() {
            if name.starts_with('.') {
                continue;
            }
            stat_runs_input_recursive(&entry.path(), count, max_name)?;
        } else if file_type.is_file() && name != "_latest.json" && !name.starts_with('.') {
            *count += 1;
            if max_name.as_deref().is_none_or(|m| name.as_str() > m) {
                *max_name = Some(name);
            }
        }
    }
    Ok(())
}

/// `config_fnv`'s one file read (wiki/260 §5.2/E8, M2-07) — the project's
/// `config.toml` is a small, hand-authored file (unlike `docs_*`/`tasks_*`,
/// which deliberately stay `stat`-only to protect PR-1's ≤ 50 ms `update_task`
/// budget at JA scale), so reading its full contents here to hash is cheap
/// regardless of corpus size. `None` when the file doesn't exist.
fn stat_config_fnv(handoff_dir: &Path) -> Result<Option<String>> {
    match std::fs::read(handoff_dir.join("config.toml")) {
        Ok(bytes) => Ok(Some(lexsim::fnv1a_hex(&bytes))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("Failed to read config.toml for config_fnv"),
    }
}

/// Computes [`DerivedInputs`] from the current `.handoff/` filesystem state
/// — `stat` only for `docs_*`/`tasks_*`/`runs_*`, no file contents read
/// (PR-1's ≤ 50 ms `update_task` budget must not regress); `config_fnv` reads
/// one small file (see [`stat_config_fnv`]). Shared by every derived-file
/// writer that needs this fingerprint (`write_requirements_summary` here,
/// `t360.13`'s `_trace_report.json` writer, M2-07's `config_fnv` addition).
pub(crate) fn compute_derived_inputs(handoff_dir: &Path) -> Result<DerivedInputs> {
    let (docs_max_mtime_ns, docs_count) = stat_docs_input(handoff_dir)?;
    let (tasks_max_mtime_ns, tasks_count) = stat_tasks_input(&handoff_dir.join("tasks"))?;
    let (runs_count, runs_max_id) = stat_runs_input(&handoff_dir.join("runs"))?;
    let config_fnv = stat_config_fnv(handoff_dir)?;
    Ok(DerivedInputs {
        docs_max_mtime_ns,
        docs_count,
        tasks_max_mtime_ns,
        tasks_count,
        runs_count,
        runs_max_id,
        config_fnv,
    })
}

/// On-disk shape of `_requirements_summary.json`: the pre-existing
/// [`RequirementsSummary`] fields flattened at the top level (unchanged, so
/// old readers/fixtures keep working), plus the new `inputs` fingerprint
/// (wiki/220 §4.3 r3) and (t378.5, M5) `warnings` — the same DIAG-R001
/// (layer-unset/no-matrix) diagnostic `handle_doc_req_list`/
/// `handle_doc_req_status` already surface in their own responses, so a
/// lightweight reader of this persisted file (handoff-vscode, or M4's
/// `load_context` health summary) sees it without calling a tool itself.
///
/// This struct only derives `Serialize` (it is write-side only; nothing in
/// this codebase deserializes `_requirements_summary.json` back into it), so
/// `#[serde(default)]` is not and could not be in play here — backward
/// compatibility with a pre-M5 persisted file (no `warnings` key at all) is
/// instead handled entirely by `write_requirements_summary_with_inputs`'s
/// own change-detection path, which compares parsed `serde_json::Value`s
/// rather than deserializing into this struct. `skip_serializing_if` on
/// `warnings` keeps a healthy project's file byte-identical to its pre-M5
/// shape instead of growing a permanent `"warnings":[]` no reader needs.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
struct PersistedRequirementsSummary {
    #[serde(flatten)]
    summary: RequirementsSummary,
    inputs: DerivedInputs,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<Warning>,
}

/// Filesystem stamp used to validate [`SUMMARY_WRITE_CACHE`]'s cached value
/// without re-reading `_requirements_summary.json`'s ~0.7-1MB body (t370.11:
/// mirrors `storage::docs::mod.rs`'s `DocCacheStamp` — same `(len,
/// mtime_ns)` shape, same "stat matches => trust the cached parse" logic,
/// applied here to the *write*-side change check instead of a read path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SummaryCacheStamp {
    len: u64,
    mtime_ns: u64,
}

fn summary_cache_stamp(path: &Path) -> Option<SummaryCacheStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(SummaryCacheStamp {
        len: meta.len(),
        mtime_ns: mtime_ns(&meta).ok()?,
    })
}

/// In-process cache of the `_requirements_summary.json` content this
/// process itself last wrote or observed, keyed by the file's absolute path
/// (t370.11, wiki/240-performance-design.md §4 P-M4 follow-up).
///
/// Before this cache existed, `write_requirements_summary`'s "skip the
/// write when nothing changed" check (added by t370.4) had to `fs::read`
/// the existing ~0.7-1MB file on *every* call to know what was already on
/// disk — turning a change-detection optimization into the dominant I/O and
/// latency cost of `update_task_status_with_links` at L scale (rchar 115KB
/// -> 829KB, p50 17ms -> 50ms). Since the common case is the *same server
/// process* repeatedly calling this function for the same project (many
/// requests in one session), the content it last wrote/observed is already
/// sitting in memory — re-reading it from disk to compare is redundant
/// whenever the file's `(len, mtime_ns)` still matches what this process
/// left behind. Only a stat mismatch (first call for this path in this
/// process, or genuine external modification) falls back to a full read.
///
/// t370.11 round 2 (rework, reviewer MAJOR on the 17ms -> 50ms -> 27ms
/// residual gap): the value cached here is the *native*
/// [`PersistedRequirementsSummary`] struct, not a `serde_json::Value`. Round
/// 1 still paid for `serde_json::to_value(&persisted)` (building a full
/// `Value` tree — its own heap-allocation-heavy walk of every string/number/
/// map in the ~0.7-1MB aggregate) on *every single call*, plus a second full
/// `to_string` pass when a write was needed, and compared via `Value::eq`
/// (also a full tree walk). Caching the native struct means the hot,
/// same-process, stat-matches path now does a single derived `PartialEq`
/// comparison directly over Rust values — no JSON tree construction, no
/// (de)serialization, no hashing — and pays the cost of `to_string` only
/// once, and only when a write is actually about to happen.
static SUMMARY_WRITE_CACHE: OnceLock<
    Mutex<HashMap<PathBuf, (SummaryCacheStamp, PersistedRequirementsSummary)>>,
> = OnceLock::new();

fn summary_write_cache(
) -> &'static Mutex<HashMap<PathBuf, (SummaryCacheStamp, PersistedRequirementsSummary)>> {
    SUMMARY_WRITE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Test-only counter of how many times [`write_requirements_summary`] fell
/// back to a full `fs::read` of the existing file (cache miss or stat
/// mismatch) — lets tests assert the cache actually avoids the read on
/// repeat calls, rather than only asserting the externally-visible
/// skip-write behavior (which would pass even if the read still happened).
#[cfg(test)]
static SUMMARY_READ_FALLBACK_COUNTS: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();

#[cfg(test)]
fn record_summary_read_fallback(path: &Path) {
    *SUMMARY_READ_FALLBACK_COUNTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("summary read fallback counts poisoned")
        .entry(path.to_path_buf())
        .or_insert(0) += 1;
}

#[cfg(test)]
pub(crate) fn summary_read_fallback_count(path: &Path) -> usize {
    SUMMARY_READ_FALLBACK_COUNTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("summary read fallback counts poisoned")
        .get(path)
        .copied()
        .unwrap_or(0)
}

/// Test-only counter of how many times [`write_requirements_summary`] built
/// a `serde_json::Value` tree from a [`PersistedRequirementsSummary`] to
/// compare against an externally-read file (t370.11 round 2) — proves the
/// hot, same-process, stat-matches path never does this (it compares the
/// cached native struct directly via `PartialEq`), distinct from
/// [`SUMMARY_READ_FALLBACK_COUNTS`] which only proves the disk `fs::read`
/// itself is skipped.
#[cfg(test)]
static SUMMARY_COMPARE_SERIALIZE_COUNTS: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();

#[cfg(test)]
fn record_summary_compare_serialize(path: &Path) {
    *SUMMARY_COMPARE_SERIALIZE_COUNTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("summary compare serialize counts poisoned")
        .entry(path.to_path_buf())
        .or_insert(0) += 1;
}

#[cfg(test)]
pub(crate) fn summary_compare_serialize_count(path: &Path) -> usize {
    SUMMARY_COMPARE_SERIALIZE_COUNTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("summary compare serialize counts poisoned")
        .get(path)
        .copied()
        .unwrap_or(0)
}

/// Whether the thread's last summary write ran under the documents lock, so a
/// test can tell a writer that lets go of it first.
#[cfg(test)]
pub(crate) mod summary_lock_probe {
    use std::cell::Cell;
    use std::path::Path;

    thread_local! {
        static LOCKED: Cell<Option<bool>> = const { Cell::new(None) };
    }

    pub(super) fn record(handoff_dir: &Path) {
        let held = crate::storage::docs::lock::held_by_this_thread(handoff_dir);
        LOCKED.with(|locked| locked.set(Some(held)));
    }

    pub(crate) fn take() -> Option<bool> {
        LOCKED.with(Cell::take)
    }
}

/// Writes `.handoff/docs/_requirements_summary.json` for the VSCode
/// extension (P0 §2.7 — the extension never calls MCP tools, it only reads
/// `.handoff/` files directly). Called after every `handoff_doc_verify`
/// mutation that can affect requirement progress (P0 §3.4), and after every
/// read-only `handoff_doc_req_status` call (P0 §4.1 side effect) — the
/// P-M4 write-discipline check below (wiki/240 §4) is what keeps the latter
/// from rewriting the file on every single read.
///
/// When `docs` has no `SubItem`s to aggregate (no docs at all, or every doc
/// has no verification matrix / no sub_items), no file is written — an
/// empty summary file would be indistinguishable from "not yet computed"
/// to a FileWatcher-based reader, so we simply leave it absent (P0 §3.4). If
/// a summary file from an earlier call (when requirements still existed)
/// is present, it is deleted (FR-905, wiki/220 §4.3: "MCP は SubItem が 0
/// 件になったとき summary ファイルを削除する（古い summary の残留防止）") —
/// otherwise a FileWatcher-based reader (the VSCode extension) would keep
/// showing long-gone requirements after e.g. the owning document is
/// deleted or its matrix is synced down to nothing.
///
/// P-M4 (wiki/240 §4): the file is unformatted (compact) JSON, and is only
/// actually rewritten when its content — aggregate *or* [`DerivedInputs`]
/// fingerprint — differs from what is already on disk. The fingerprint is
/// computed **after** the caller has finished writing whatever documents/
/// tasks this request touched (every call site here already reads `docs`
/// fresh right before calling this), so it reflects the post-write state,
/// not a stale pre-write one.
///
/// t370.11: the change check itself must not re-read the existing file's
/// full body on every call (see [`SUMMARY_WRITE_CACHE`]'s doc comment) — it
/// only falls back to `fs::read` when this process has no cached stamp for
/// `path`, or the file's current `(len, mtime_ns)` no longer matches what
/// this process last wrote/observed (first call, or externally modified).
/// Round 2 (rework): the fast path also never builds a `serde_json::Value`
/// or serializes anything at all — it compares the cached native
/// [`PersistedRequirementsSummary`] against the freshly computed one via
/// `PartialEq`. A `serde_json` pass only happens in the rare slow path
/// (below), for comparison against externally-written bytes, and exactly
/// once more (`to_string`) when a write actually happens.
pub(crate) fn write_requirements_summary(handoff_dir: &Path, docs: &[DocMetadata]) -> Result<()> {
    let inputs = compute_derived_inputs(handoff_dir)?;
    write_requirements_summary_with_inputs(handoff_dir, docs, inputs)
}

/// Like [`write_requirements_summary`], but takes a caller-supplied `inputs`
/// fingerprint instead of computing one fresh from the current filesystem
/// state right here (S1 fix, t360.43 M1 review). A fingerprint computed
/// *this late* — after `docs` was already read by the caller — can end up
/// describing filesystem state *newer* than `docs` itself if some other
/// process writes a document in between; a reader later recomputing the
/// same fingerprint from disk would then see it match even though the
/// persisted aggregate never actually saw that other write (false "fresh").
/// A caller that already captured its own pre-read fingerprint — e.g.
/// `crate::mcp::handlers::trace::resync_direct_edited_layer_docs`, which
/// snapshots `inputs` *before* its own `DocSet::load` — passes it straight
/// through here instead, so a race like that instead makes the persisted
/// fingerprint compare as *stale* to a later reader (safe: at worst an
/// avoidable recompute, never a silently-stale "fresh").
pub(crate) fn write_requirements_summary_with_inputs(
    handoff_dir: &Path,
    docs: &[DocMetadata],
    inputs: DerivedInputs,
) -> Result<()> {
    #[cfg(test)]
    summary_lock_probe::record(handoff_dir);
    let summary = aggregate_requirements(docs);
    let path = docs_dir(handoff_dir).join("_requirements_summary.json");
    // t360.42 N1 (M1 adversarial review, wiki/220 §4.3): the delete
    // condition is "zero SubItems at all" (`summary.items.is_empty()`), not
    // `summary.total == 0` — `total` excludes `category == "check"` SubItems
    // (t360.6), so a document with only check-category items (no
    // requirement items yet) has `total == 0` while `items` is non-empty,
    // and used to have its summary file wrongly deleted underneath it.
    if summary.items.is_empty() {
        // No `exists()` pre-check: another server sharing this `.handoff/`
        // may delete it concurrently, so an already-absent file is the
        // desired end state, not an error.
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).context("failed to remove stale _requirements_summary.json"),
        }
        summary_write_cache()
            .lock()
            .expect("summary write cache poisoned")
            .remove(&path);
        return Ok(());
    }
    // t378.5 (M5): the same DIAG-R001 (layer-unset/no-matrix) diagnostic
    // `handle_doc_req_list`/`handle_doc_req_status` already surface in their
    // own responses, persisted here so a lightweight reader of this file
    // doesn't have to call a tool to learn about it. `total_docs` is `docs`'
    // own length (every document this call was handed), matching
    // `handle_doc_req_list`'s own `Some(docs.len())` call site.
    let warnings: Vec<Warning> = super::docs_query::layer_unset_no_matrix_warning(
        super::docs_query::layer_unset_no_matrix_doc_ids(docs),
        Some(docs.len()),
    )
    .into_iter()
    .collect();
    let persisted = PersistedRequirementsSummary {
        summary,
        inputs,
        warnings,
    };

    // Fast path: this process's own cached stamp+value for `path`, iff the
    // file's current stat still matches it (P-M4, t370.11 — see
    // `SUMMARY_WRITE_CACHE`'s doc comment for why this is safe: a same-
    // process write always updates the cache below, so a stat match means
    // "no one else touched this file since", and the cached struct is
    // exactly what a full read+reparse would have produced). This compares
    // native Rust values — no JSON tree, no (de)serialization.
    let current_stamp = summary_cache_stamp(&path);
    let cached_unchanged = current_stamp.and_then(|stamp| {
        summary_write_cache()
            .lock()
            .expect("summary write cache poisoned")
            .get(&path)
            .filter(|(cached_stamp, _)| *cached_stamp == stamp)
            .map(|(_, cached_persisted)| *cached_persisted == persisted)
    });

    // P-M4: skip the write entirely when nothing actually changed.
    let unchanged = match cached_unchanged {
        Some(unchanged) => unchanged,
        None => {
            // Cache miss or externally-modified file: fall back to a full
            // read, same as before t370.11 — but this now only happens once
            // per external modification instead of on every call. Compared
            // as parsed `Value`s (not raw bytes) so pre-existing HashMap-
            // keyed fields whose serialized key order is not guaranteed
            // (and an externally written file's own key order, which this
            // process has no control over) do not cause a spurious
            // "changed" verdict.
            #[cfg(test)]
            record_summary_read_fallback(&path);
            match std::fs::read(&path)
                .ok()
                .and_then(|existing_bytes| serde_json::from_slice::<Value>(&existing_bytes).ok())
            {
                Some(existing_value) => {
                    #[cfg(test)]
                    record_summary_compare_serialize(&path);
                    let new_value = serde_json::to_value(&persisted)
                        .context("failed to serialize requirements summary for comparison")?;
                    let matches = existing_value == new_value;
                    if matches {
                        // Seed the cache with what was just observed so the
                        // next unchanged call takes the fast path instead of
                        // re-reading the file every time until some
                        // unrelated write happens (cold start after a
                        // server restart, or an external writer that
                        // produced identical content). `current_stamp` was
                        // taken *before* the read, so a concurrent rewrite
                        // between stat and read only makes the next call's
                        // stamp mismatch — never a stale cache hit.
                        if let Some(stamp) = current_stamp {
                            summary_write_cache()
                                .lock()
                                .expect("summary write cache poisoned")
                                .insert(path, (stamp, persisted));
                        }
                        return Ok(());
                    }
                    false
                }
                None => false,
            }
        }
    };
    if unchanged {
        return Ok(());
    }

    ensure_docs_dir(handoff_dir)?;
    let body =
        serde_json::to_string(&persisted).context("failed to serialize requirements summary")?;
    crate::storage::atomic_write(&path, body.as_bytes())
        .context("failed to write _requirements_summary.json")?;
    record_derived_write_for_test(&path, body.len());
    // Derived cache (rebuilt from the documents) — keep it out of `.handoff/`'s git.
    crate::storage::gitignore::ensure_gitignore_entry(
        handoff_dir,
        crate::storage::gitignore::DOCS_REQUIREMENTS_SUMMARY,
    )?;

    // Record what we just wrote so the next call in this process can skip
    // both the read and any (de)serialization.
    if let Some(new_stamp) = summary_cache_stamp(&path) {
        summary_write_cache()
            .lock()
            .expect("summary write cache poisoned")
            .insert(path, (new_stamp, persisted));
    }
    Ok(())
}

/// One `SubItem` resolved by `stable_id` (t330.1), identifying exactly where
/// it lives so a caller can mutate it without re-scanning every doc.
/// `fragment_seq` is `Option<usize>` (FR-806 §4.1): freeform `SubItem`s
/// (v2, `VerificationItem.fragment_seq: None`) are addressable by
/// `stable_id` too — they just have no section to index by, so callers use
/// [`resolved_sub_item_mut`] rather than assuming `Some(seq)`.
#[derive(Debug)]
pub(crate) struct ResolvedSubItem {
    pub(crate) doc_id: String,
    /// The owning document's file-naming slug (P-M2, wiki/240 §4): resolved
    /// once here from the same document scan that finds the `SubItem`
    /// itself, so callers that need to re-locate the document (e.g. a
    /// `DocSet` entry vanishing mid-call) can go straight to it via a
    /// direct slug-keyed `read_doc` instead of a `find_doc_by_id` full-corpus
    /// scan fallback.
    pub(crate) doc_slug: String,
    pub(crate) fragment_seq: Option<usize>,
    pub(crate) sub_item_index: usize,
    pub(crate) stable_id: String,
    /// M2-13 rework (review round 2 MAJOR, wiki/260 §3.4): the resolved
    /// `SubItem`'s `category` and `def_hash` at resolution time, captured
    /// from the same scan that finds the `SubItem` — lets a read-only
    /// caller (`update_task`'s `block`-mode done-guard pre-check,
    /// `handle_create`/`handle_upsert_create`'s own pre-check) project what
    /// a `to_add` stable_id's `TaskLink` would look like (role inferred from
    /// `category`, `baseline_hash` from `def_hash`) without a second
    /// corpus scan or any `DocSet` mutation.
    pub(crate) category: String,
    pub(crate) def_hash: Option<String>,
}

/// Scans `docs` (already loaded — no `read_all_docs` call of its own, see
/// [`resolve_stable_ids`] for the read-from-disk wrapper) for `SubItem`s
/// whose `stable_id` is in `stable_ids`, and resolves each to its
/// `(doc_id, doc_slug, fragment_seq, sub_item_index)` location. `stable_id`s
/// that match no `SubItem` anywhere are returned as `unresolved` (t330.1
/// spec: non-fatal — the caller reports them as warnings rather than failing
/// the whole call).
///
/// FR-806 (§4.1): items with `fragment_seq: None` (freeform, v2) are scanned
/// too, not skipped — before that fix, a `stable_id` that only lived on a
/// freeform `SubItem` (e.g. one `handoff_doc_req_import` created before this
/// task, or created via `handoff_doc_verify(action="add_item")` with no
/// `fragment_seq`) could never be resolved at all.
///
/// M0-b (wiki/220-vmodel-integration-design.md §4.2, FR-105): `stable_id`s
/// are only guaranteed unique *within* a document (`derive_stable_id`'s
/// `existing_ids` collision check is per-document) — nothing prevented two
/// different documents from independently minting or hand-authoring the
/// same id. When a requested `stable_id` matches a `SubItem` in more than
/// one document, which one the caller meant is genuinely ambiguous, so it is
/// reported in the third return value (`ambiguous`) and **not** linked to
/// either — silently picking "whichever document came first in the corpus
/// scan" would make `handoff_update_task(task.requirement_ids)` link to a
/// different document depending on file iteration order, which is exactly
/// the kind of non-deterministic behavior this task exists to prevent.
fn resolve_stable_ids_in(
    docs: &[DocMetadata],
    stable_ids: &[String],
) -> (Vec<ResolvedSubItem>, Vec<String>, Vec<String>) {
    resolve_stable_ids_from(docs.iter(), stable_ids)
}

/// t360.20.34 (M2-S10 reviewer proposal 2, wiki/260 §4.8): like
/// [`resolve_stable_ids_in`], but when `own_doc_id` is `Some`, narrows the
/// scan to just that one document first — a caller that already knows
/// exactly which document's `SubItem` it means (`handoff_doc_verify(action=
/// "link_task")`, which is always given a `doc_id` directly) can still link
/// when the requested `stable_id` string happens to also exist in some
/// *other* document, instead of [`resolve_stable_ids_in`]'s whole-corpus
/// ambiguity guard — which exists for callers like
/// `handoff_update_task(task.requirement_ids)` that have no document of
/// their own to disambiguate with, and must keep refusing a genuinely
/// cross-document collision. `own_doc_id: None` is exactly
/// [`resolve_stable_ids_in`]'s own whole-corpus behavior; two `SubItem`s
/// sharing a `stable_id` *within* the narrowed single document (a
/// hand-edited body, `derive_stable_id`'s per-document uniqueness check
/// bypassed) is still reported as ambiguous, same as before.
fn resolve_stable_ids_scoped(
    docs: &[DocMetadata],
    own_doc_id: Option<&str>,
    stable_ids: &[String],
) -> (Vec<ResolvedSubItem>, Vec<String>, Vec<String>) {
    match own_doc_id {
        None => resolve_stable_ids_from(docs.iter(), stable_ids),
        Some(doc_id) => resolve_stable_ids_from(docs.iter().filter(|d| d.id == doc_id), stable_ids),
    }
}

/// Shared matching core behind [`resolve_stable_ids_in`]/
/// [`resolve_stable_ids_scoped`] — takes an iterator rather than a slice so
/// the scoped variant can filter down to one document without allocating a
/// new `Vec<DocMetadata>` (a document's `verification.items` can be large;
/// cloning it just to narrow a lookup would be wasteful).
pub(crate) fn resolve_stable_ids_from<'a>(
    docs: impl Iterator<Item = &'a DocMetadata>,
    stable_ids: &[String],
) -> (Vec<ResolvedSubItem>, Vec<String>, Vec<String>) {
    let wanted: std::collections::HashSet<&str> = stable_ids.iter().map(String::as_str).collect();
    let mut matches: std::collections::HashMap<&str, Vec<ResolvedSubItem>> =
        std::collections::HashMap::new();

    for doc in docs {
        let Some(v) = &doc.verification else {
            continue;
        };
        for item in &v.items {
            for sub in &item.sub_items {
                let Some(stable_id) = sub.stable_id.as_deref() else {
                    continue;
                };
                let Some(&wanted_key) = wanted.get(stable_id) else {
                    continue;
                };
                matches
                    .entry(wanted_key)
                    .or_default()
                    .push(ResolvedSubItem {
                        doc_id: doc.id.clone(),
                        doc_slug: doc.slug.clone(),
                        fragment_seq: item.fragment_seq,
                        sub_item_index: sub.index,
                        stable_id: stable_id.to_string(),
                        category: sub.category.clone(),
                        def_hash: sub.def_hash.clone(),
                    });
            }
        }
    }

    let mut resolved = Vec::new();
    let mut unresolved = Vec::new();
    let mut ambiguous = Vec::new();
    // Dedupe requested ids (mirrors the pre-M0-b `HashSet`-based `remaining`
    // behavior): a `stable_id` repeated in the input is only ever reported
    // once, in whichever bucket it belongs to.
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for id in stable_ids {
        if !seen.insert(id.as_str()) {
            continue;
        }
        match matches.remove(id.as_str()) {
            None => unresolved.push(id.clone()),
            Some(mut hits) if hits.len() == 1 => resolved.push(hits.pop().unwrap()),
            Some(_) => ambiguous.push(id.clone()),
        }
    }
    (resolved, unresolved, ambiguous)
}

/// Requirements-traceability M0-b (wiki/220-vmodel-integration-design.md
/// §4.2, FR-105): every `stable_id` currently assigned to a `SubItem`
/// anywhere in `docs`, mapped to the ids of every document that assigns it.
/// A `stable_id` mapping to more than one document is a cross-document
/// collision — this function only *reports* it (via the `Vec`'s length);
/// callers decide what to do (`req_import`/`add_item` warn but still create,
/// `resolve_stable_ids_in` treats it as ambiguous and links to neither).
///
/// Takes an already-loaded document slice — a `DocSet`'s `docs()`, or a
/// `read_all_docs` pass a caller already needed for another reason — rather
/// than reading `.handoff` itself, so it never adds a corpus scan of its
/// own on top of whatever the caller already did (wiki/220 §4.2's "全走査を
/// 追加しない"). The later M1 layer-sync pass (t360.6) reuses this same
/// function against its own single `DocSet` load.
pub(crate) fn collect_all_stable_ids(
    docs: &[DocMetadata],
) -> std::collections::HashMap<String, Vec<String>> {
    let mut out: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    for doc in docs {
        let Some(v) = &doc.verification else {
            continue;
        };
        for stable_id in collect_stable_ids(v) {
            out.entry(stable_id).or_default().push(doc.id.clone());
        }
    }
    out
}

/// M0-b (wiki/220 §4.2, FR-105): reads the whole corpus once and reports
/// (never refuses) when `stable_id` is already assigned to a `SubItem` in a
/// document other than `own_doc_id`. Shared by `handoff_doc_verify`'s
/// `add_item` action and `handoff_doc_req_import` — the two places that mint
/// or reuse a `stable_id` for a single document without already holding a
/// whole-corpus `DocSet` (contrast `apply_requirement_links`/
/// `recompute_requirement_dev_stages`, which already load one and pass
/// `doc_set.docs()` into `collect_all_stable_ids` directly with no
/// additional read).
pub(crate) fn cross_document_collision_warning(
    handoff: &Path,
    own_doc_id: &str,
    stable_id: &str,
) -> Result<Option<String>> {
    let all_docs = read_all_docs(handoff)?;
    let all_ids = collect_all_stable_ids(&all_docs);
    let Some(owners) = all_ids.get(stable_id) else {
        return Ok(None);
    };
    let other_owners: Vec<&str> = owners
        .iter()
        .map(String::as_str)
        .filter(|id| *id != own_doc_id)
        .collect();
    if other_owners.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "stable_id {stable_id:?} already exists in other document(s): {} — created anyway, but \
         it will be reported as ambiguous by resolve_stable_ids and not linkable until resolved",
        other_owners.join(", ")
    )))
}

/// Reads every document in `handoff` (one `read_all_docs` pass) and resolves
/// `stable_ids` against it — see [`resolve_stable_ids_in`]. Every production
/// call site holds a loaded [`DocSet`] for the request already (P-M3:
/// `link_requirements_to_task` / `unlink_requirements_from_task` /
/// `recompute_dev_stages_in_doc_set` all call [`resolve_stable_ids_in`]
/// directly so the corpus isn't read twice) — this wrapper survives only as
/// a test convenience for cases that don't need a `DocSet`.
#[cfg(test)]
pub(crate) fn resolve_stable_ids(
    handoff: &Path,
    stable_ids: &[String],
) -> Result<(Vec<ResolvedSubItem>, Vec<String>, Vec<String>)> {
    let docs = read_all_docs(handoff)?;
    Ok(resolve_stable_ids_in(&docs, stable_ids))
}

/// §2.5 role inference shared by every reverse-link writer that has a
/// resolved SubItem's `category` in hand but no explicit `requirement_roles`
/// override to consult: `category == "check"` (right-side layer body item)
/// -> `"executes"`; anything else, including no layer/category at all ->
/// `"implements"`. Mirrors [`compute_add_roles`]'s inference half exactly.
fn infer_role_from_category(category: &str) -> &'static str {
    if category == "check" {
        "executes"
    } else {
        "implements"
    }
}

// M2-15 (wiki/260 §4.8/FR-601): `link_task`'s own direct-write reverse-link
// helpers — `add_reverse_task_links` (append) and `remove_stale_reverse_links`
// (remove, t323/M4) — were removed here. `link_task` now delegates entirely
// to `apply_requirement_links` (the same task-side-primary path
// `handoff_update_task(task.requirement_ids)` already uses), which has its
// own equivalent append/remove logic via the function below
// (`apply_requirement_reverse_links`/`mutate_requirement_link_diff`).

/// What one requirement-link call changes on a task's own `task_links`. The
/// same value is applied in memory (for the dev_stage derivation, which runs
/// before the task file is written) and to the task file itself.
///
/// t360.7 (wiki/220 §2.5): `label` (the stable_id) is the join key for a
/// requirement `task_links` entry — `target` (the owning document id) is only
/// a hint, refreshed opportunistically on add but never part of the match.
#[derive(Default)]
struct TaskLinkChanges<'a> {
    /// `(doc_id, stable_id, role, def_hash)`, the role already resolved by
    /// the caller (explicit `requirement_roles` override or inferred from the
    /// SubItem's effective-layer side). `def_hash` (M2-04, wiki/260
    /// §2.3/§3.2) is stamped onto `TaskLink::baseline_hash` only when a new
    /// entry is created, never when an existing one is re-touched (§2.5:
    /// "role 変更では保持").
    add: Vec<(&'a str, &'a str, &'a str, Option<&'a str>)>,
    /// Matched purely by label, so a stable_id whose owning `SubItem` no
    /// longer resolves (deleted item) can still be unlinked — see
    /// [`apply_requirement_links`]'s `unresolved_remove` handling.
    remove_labels: Vec<&'a str>,
    /// `(stable_id, role)` for links whose membership is unchanged.
    role_changes: &'a [(String, String)],
}

impl TaskLinkChanges<'_> {
    fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove_labels.is_empty() && self.role_changes.is_empty()
    }

    fn apply(&self, task_links: &mut Vec<TaskLink>) {
        for (stable_id, role) in self.role_changes {
            for link in task_links.iter_mut() {
                if link.link_type == "requirement"
                    && link.label.as_deref() == Some(stable_id.as_str())
                {
                    link.role = Some(role.clone());
                }
            }
        }
        for (doc_id, stable_id, role, def_hash) in &self.add {
            let same_id = |l: &TaskLink| {
                l.link_type == "requirement" && l.label.as_deref() == Some(*stable_id)
            };
            // The link to this very document, when the task has several copies.
            let existing = task_links
                .iter()
                .position(|l| same_id(l) && l.target == *doc_id)
                .or_else(|| task_links.iter().position(same_id));
            match existing.map(|i| &mut task_links[i]) {
                Some(existing) => {
                    existing.target = (*doc_id).to_string();
                    existing.role = Some((*role).to_string());
                }
                None => task_links.push(TaskLink {
                    target: (*doc_id).to_string(),
                    link_type: "requirement".to_string(),
                    label: Some((*stable_id).to_string()),
                    role: Some((*role).to_string()),
                    baseline_hash: def_hash.map(str::to_string),
                }),
            }
        }
        if !self.remove_labels.is_empty() {
            task_links.retain(|l| {
                !(l.link_type == "requirement"
                    && l.label
                        .as_deref()
                        .is_some_and(|lbl| self.remove_labels.contains(&lbl)))
            });
        }
    }
}

/// One read-modify-write of `task_id`'s own task file that applies all of
/// `changes` (t370.3 / wiki/240 §4 P-M3: once per call, not once per
/// stable_id). Returns `false` (with nothing applied) when `task_id` doesn't
/// resolve to a task directory; empty `changes` are a no-op success (the task
/// is not even looked up).
///
/// The write is made under the task's `flock`: `held` is that lock when the
/// caller has it already (`handoff_update_task`), else it is taken here.
fn apply_requirement_reverse_links(
    handoff: &Path,
    task_id: &str,
    held: Option<&TaskFlock>,
    changes: &TaskLinkChanges,
) -> Result<bool> {
    if changes.is_empty() {
        return Ok(true);
    }
    let tasks_dir = handoff.join("tasks");
    let Some(task_dir) = find_task_dir_by_id(&tasks_dir, task_id)? else {
        return Ok(false);
    };
    let taken;
    let flock = match held {
        Some(flock) => flock,
        None => {
            taken = lock_task(&task_dir)?;
            &taken
        }
    };
    debug_assert_eq!(flock.task_dir(), task_dir);
    read_modify_write_task(flock, |data, status| {
        changes.apply(&mut data.task_links);
        data.updated_at = Some(chrono::Utc::now().to_rfc3339());
        Ok(status.to_string())
    })?;
    Ok(true)
}

/// `handoff_update_task(task.requirement_roles={...})` for a stable_id whose
/// `requirement_ids` membership is unchanged (t360.7, wiki/220 §2.5): updates
/// only the `role` field of the matching `task_links` entry — no `DocSet`
/// load, no `SubItem.task_ids` mutation, since `role` lives only on the task
/// side. A no-op when `role_changes` is empty or `task_id` doesn't resolve to
/// a task directory.
pub(crate) fn apply_requirement_role_changes(
    handoff: &Path,
    task_id: &str,
    held: Option<&TaskFlock>,
    role_changes: &[(String, String)],
) -> Result<()> {
    let changes = TaskLinkChanges {
        role_changes,
        ..Default::default()
    };
    apply_requirement_reverse_links(handoff, task_id, held, &changes)?;
    Ok(())
}

/// Resolves each of `stable_ids`' current SubItem `category` from `docs` —
/// a stable_id with no matching SubItem (deleted, or genuinely unresolvable)
/// is simply absent from the returned map; callers treat that as "unknown
/// category" (falls back to `implements` via [`infer_role_from_category`]).
/// Deliberately independent of [`resolve_stable_ids_in`] (whose
/// `ResolvedSubItem` doesn't carry `category`) rather than widening that
/// shared type for this one caller.
fn categories_for_stable_ids(
    docs: &[DocMetadata],
    stable_ids: &[String],
) -> HashMap<String, String> {
    let wanted: std::collections::HashSet<&str> = stable_ids.iter().map(String::as_str).collect();
    let mut out = HashMap::new();
    for doc in docs {
        let Some(v) = &doc.verification else {
            continue;
        };
        for item in &v.items {
            for sub in &item.sub_items {
                let Some(id) = sub.stable_id.as_deref() else {
                    continue;
                };
                if wanted.contains(id) {
                    out.entry(id.to_string())
                        .or_insert_with(|| sub.category.clone());
                }
            }
        }
    }
    out
}

/// t360.42 S7 (M1 adversarial review, wiki/220 §2.5 compat clause: "旧バイ
/// ナリは role を落とすが、次回 update_task で推定により補われる"): backfills
/// `role: None` on a task's existing requirement links whose membership is
/// unchanged by the calling `update_task` — a link written by a pre-M1
/// binary, or by `link_task` before its own S7 fix, never had a role
/// recorded at all. `explicit_roles` (this call's own `task.requirement_roles`)
/// wins per stable_id when present; every other backfilled stable_id infers
/// its role from its SubItem's current `category`
/// ([`infer_role_from_category`]). One read-only doc scan plus (via
/// [`apply_requirement_role_changes`]) one task read-modify-write; a no-op
/// when `stable_ids` is empty — the steady-state case once every task's
/// links have been backfilled once.
pub(crate) fn backfill_missing_requirement_link_roles(
    handoff: &Path,
    task_id: &str,
    held: Option<&TaskFlock>,
    stable_ids: &[String],
    explicit_roles: &HashMap<String, String>,
) -> Result<()> {
    if stable_ids.is_empty() {
        return Ok(());
    }
    let docs = read_all_docs(handoff)?;
    let categories = categories_for_stable_ids(&docs, stable_ids);
    let role_changes: Vec<(String, String)> = stable_ids
        .iter()
        .map(|stable_id| {
            let role = explicit_roles.get(stable_id).cloned().unwrap_or_else(|| {
                infer_role_from_category(
                    categories.get(stable_id).map(String::as_str).unwrap_or(""),
                )
                .to_string()
            });
            (stable_id.clone(), role)
        })
        .collect();
    apply_requirement_role_changes(handoff, task_id, held, &role_changes)
}

/// t360.7 (wiki/220 §2.5 step 7): recomputes one requirement `SubItem`'s
/// `task_ids` membership with respect to a single task — the differential
/// apply every live link-change path runs (`update_task(requirement_ids)`
/// via [`apply_requirement_links`]) rather than rescanning every task's
/// links. The all-tasks-scanning full rebuild is a distinct, separately
/// gated operation reserved for `trace_report` self-repair and the explicit
/// repair tool (`rebuild_item_task_ids_full`). Idempotent: adding an
/// already-present `task_id`, or removing an absent one, is a no-op.
///
/// t360.42 S5 (M1 adversarial review): inserts at the sorted position
/// (`binary_search` + `insert`) rather than `push`ing onto the end —
/// `rebuild_item_task_ids_full`'s drift check compares against a sorted
/// (`BTreeSet`-derived) expected value, so an insertion order that diverges
/// from sorted order would make an otherwise membership-identical
/// `task_ids` look like drift and get needlessly rewritten. Assumes
/// `sub.task_ids` is already sorted, which every path that produces it
/// (this function and the full rebuild) maintains as an invariant.
fn rebuild_item_task_ids(sub: &mut SubItem, task_id: &str, add: bool) {
    if add {
        if let Err(pos) = sub.task_ids.binary_search_by(|t| t.as_str().cmp(task_id)) {
            sub.task_ids.insert(pos, task_id.to_string());
        }
    } else {
        sub.task_ids.retain(|t| t != task_id);
    }
}

/// `handoff_update_task(task.requirement_ids=[...])`: adds `task_id` to the
/// `SubItem.task_ids` of each `stable_id` in `to_add`, removes it from each
/// `stable_id` in `to_remove`, and mirrors both sides onto the task's own
/// `task_links` in one read-modify-write. [`link_requirements_to_task`] and
/// [`unlink_requirements_from_task`] below are thin one-sided wrappers kept
/// for their existing call sites and unit tests.
///
/// P-M3 (wiki/240 §4, review round 2 MAJOR fix): a single `handoff_update_task`
/// call whose `requirement_ids` both adds and removes stable_ids used to go
/// through the add-only and remove-only helpers as two *separate* calls —
/// each loading its own [`DocSet`] (a full `read_all_docs` pass), each doing
/// its own `task_id` read-modify-write via [`apply_requirement_reverse_links`],
/// and each recomputing/writing `_requirements_summary.json` on its own.
/// Every [`DocSet::flush`] also evicts the documents it just wrote from the
/// P-M1 read cache, so the *second* call's `DocSet::load` would re-parse and
/// re-hash any document the first call had just touched — exactly the
/// JA-scale re-hashing cost this task exists to remove. This function runs
/// the resolve/mutate/flush/reverse-link/summary sequence once for both
/// directions: one `DocSet::load`, one `flush` (only the documents actually
/// touched by either side), one `apply_requirement_reverse_links`
/// read-modify-write of `task_id`'s own file (every addition and removal
/// applied together), and one summary write from that same in-memory
/// `DocSet`.
/// Outcome of one [`apply_requirement_links`] mutation attempt against a
/// single (possibly retried) [`DocSet`] snapshot — see
/// [`load_mutate_flush_with_retry`]. Kept as a plain struct rather than
/// accumulating into the outer function's variables directly, because a
/// retried attempt must *replace* the previous attempt's resolution result,
/// not append to it (the previous attempt's `DocSet` snapshot is discarded
/// wholesale on conflict).
struct LinkMutationOutcome {
    warnings: Vec<String>,
    resolved_add: Vec<ResolvedSubItem>,
    resolved_remove: Vec<ResolvedSubItem>,
    /// `to_remove` stable_ids that resolved to no `SubItem` anywhere in the
    /// corpus (t360.7: typically because the item was deleted from its
    /// owning document/layer body). Still unlinked on the task side by
    /// label — see [`apply_requirement_links`]'s call to
    /// [`apply_requirement_reverse_links`] — even though there is no
    /// `SubItem.task_ids` left to remove `task_id` from.
    unresolved_remove: Vec<String>,
    /// Each resolved add's `SubItem.category` at the moment of linking,
    /// keyed by stable_id — the input to role inference when the caller
    /// (`update_task`) did not supply an explicit `requirement_roles` entry
    /// for that stable_id (§2.5: "role 省略時は実効層の side から推定
    /// （right → executes、それ以外 → implements）"; `category == "check"`
    /// is exactly `layer_sync`'s right-side marker, wiki/220 §2.3).
    add_categories: HashMap<String, String>,
    /// M2 (wiki/260-vmodel-m2-design.md §2.3/§3.2/§4.11, M2-04): each
    /// resolved add's `SubItem.def_hash` *at the moment of linking* — the
    /// `TaskLink.baseline_hash` [`apply_requirement_reverse_links`] stamps
    /// onto the newly-created reverse link. `None` for a resolved add whose
    /// item has no `def_hash` yet (never synced by an M2-02-or-later
    /// binary) — left unbaselined, same policy as every other missing
    /// baseline (§7, never silently backfilled with a placeholder).
    add_def_hashes: HashMap<String, Option<String>>,
}

/// Builds the " Possible cause: ..." suffix appended to a "Could not resolve
/// requirement stable_id(s)" warning when at least one unresolved stable_id
/// starts with a prefix ([`id_prefix_of`], at least 2 leading uppercase
/// letters) that no layer allows (t392) — e.g. `RQ-VGAP-001` when only
/// `REQ`/`FR`/`NFR`/... are registered, or `RB2-001` when only `RB` is. Returns
/// an empty string when every prefix is allowed (the failure is then a
/// genuinely missing item, not a prefix typo) so the caller can append it
/// unconditionally.
fn unresolved_prefix_hint(
    unresolved: &[String],
    registry: &LayerRegistry,
    config_id_prefixes: &HashMap<String, Vec<String>>,
) -> String {
    let per_layer: Vec<(&str, Vec<String>)> = registry
        .all()
        .iter()
        .map(|l| {
            (
                l.id.as_str(),
                registry.id_prefixes_for(&l.id, config_id_prefixes),
            )
        })
        .filter(|(_, prefixes)| !prefixes.is_empty())
        .collect();

    let mut unknown: Vec<String> = Vec::new();
    for id in unresolved {
        let prefix = id_prefix_of(id);
        if prefix.bytes().take_while(u8::is_ascii_uppercase).count() < 2 {
            continue;
        }
        let allowed = per_layer
            .iter()
            .any(|(_, prefixes)| prefixes.iter().any(|p| p == prefix));
        if !allowed && !unknown.iter().any(|u| u == prefix) {
            unknown.push(prefix.to_string());
        }
    }
    if unknown.is_empty() {
        return String::new();
    }

    let quoted = unknown
        .iter()
        .map(|p| format!("'{p}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let (noun, verb) = if unknown.len() == 1 {
        ("prefix", "is")
    } else {
        ("prefixes", "are")
    };
    let allowed_list = per_layer
        .iter()
        .map(|(layer, prefixes)| format!("{layer}=[{}]", prefixes.join(",")))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        ". Possible cause: the {noun} {quoted} {verb} not in the allowed list for any layer. \
         Allowed prefixes: {allowed_list}. Add custom prefixes via [trace.id_prefixes] in \
         config.toml."
    )
}

/// [`unresolved_prefix_hint`] against the project's on-disk `config.toml`
/// (an absent/unparsable config is "nothing configured": built-in prefixes
/// only, same policy as `sync_layer_items_if_needed`).
fn unresolved_prefix_hint_from_config(handoff: &Path, unresolved: &[String]) -> String {
    let trace_config = read_config(&handoff.join("config.toml"))
        .map(|c| c.trace)
        .unwrap_or_default();
    let registry = LayerRegistry::build(&trace_config.layer);
    unresolved_prefix_hint(unresolved, &registry, &trace_config.id_prefixes)
}

/// The `DocSet`-mutation core of a `requirement_ids` add/remove diff, run by
/// [`apply_requirement_diff_and_propagate`] against the same `DocSet`
/// snapshot the following dev_stage recompute mutates (t370.10). Resolves
/// `to_add`/`to_remove` stable_ids against `doc_set`, mutates each resolved
/// `SubItem.task_ids` (marking the owning document dirty), and returns the
/// resolution outcome — it does **not** touch the task's own `task_links`
/// (see [`link_changes_for_outcome`]) or write the summary (the caller
/// decides that once, after whatever else it also did to `doc_set`).
///
/// `own_doc_id` (t360.20.34, M2-S10 reviewer proposal 2): `Some` narrows
/// `to_add`/`to_remove` stable_id resolution to that one document via
/// [`resolve_stable_ids_scoped`] — [`apply_requirement_links_for_doc`]'s own
/// entry point, used by `handoff_doc_verify(action="link_task")`, which
/// always knows the one document its `stable_id` belongs to. `None` (every
/// other caller, via [`apply_requirement_links`]) is the original
/// whole-corpus resolution.
fn mutate_requirement_link_diff(
    handoff: &Path,
    doc_set: &mut DocSet,
    own_doc_id: Option<&str>,
    task_id: &str,
    to_add: &[String],
    to_remove: &[String],
) -> Result<LinkMutationOutcome> {
    let mut warnings = Vec::new();

    let (mut resolved_add, mut unresolved_add, mut ambiguous_add) =
        resolve_stable_ids_scoped(doc_set.docs(), own_doc_id, to_add);

    // R-05 (wiki/260-vmodel-m2-design.md §2.5's closing rule, M2-04):
    // `update_task`'s `baseline_hash` recording is one of the write paths
    // §2.5 names explicitly ("未同期の文書は同期してからハッシュを取る") —
    // a document holding a stable_id this call is about to link must reflect
    // *today's* `def_hash` (config-stamp change, E7, or a direct body edit)
    // before that hash is captured below, never a possibly-stale stored
    // value. Bounded to exactly the documents `resolved_add` actually
    // touches (PR-3's own "±1 link" scope), never a corpus-wide pass. A
    // resync only shifts `fragment_seq`/`sub_item_index` when the document's
    // *body* itself changed since its last sync (the common "only the
    // project's sync-affecting config changed" case never does) — re-resolve
    // rather than trust the pre-resync positions in that case.
    let add_doc_ids: std::collections::BTreeSet<String> =
        resolved_add.iter().map(|r| r.doc_id.clone()).collect();
    let mut resynced_any = false;
    for doc_id in &add_doc_ids {
        if ensure_doc_synced_in_set(handoff, doc_set, doc_id, &mut warnings)? {
            resynced_any = true;
        }
    }
    if resynced_any {
        let (ra, ua, aa) = resolve_stable_ids_scoped(doc_set.docs(), own_doc_id, to_add);
        resolved_add = ra;
        unresolved_add = ua;
        ambiguous_add = aa;
    }

    if !unresolved_add.is_empty() {
        warnings.push(format!(
            "Could not resolve requirement stable_id(s): {}{}",
            unresolved_add.join(", "),
            unresolved_prefix_hint_from_config(handoff, &unresolved_add)
        ));
    }
    if !ambiguous_add.is_empty() {
        warnings.push(ambiguous_not_linked(&ambiguous_add.join(", ")));
    }
    let (resolved_remove, unresolved_remove, ambiguous_remove) =
        resolve_stable_ids_scoped(doc_set.docs(), own_doc_id, to_remove);
    if !unresolved_remove.is_empty() {
        warnings.push(format!(
            "Could not resolve requirement stable_id(s) for unlinking: {}{}",
            unresolved_remove.join(", "),
            unresolved_prefix_hint_from_config(handoff, &unresolved_remove)
        ));
    }
    if !ambiguous_remove.is_empty() {
        warnings.push(format!(
            "Requirement stable_id(s) are ambiguous (found in more than one document) and were \
             not unlinked: {}",
            ambiguous_remove.join(", ")
        ));
    }

    // Group by doc_id so each document is mutated (and marked dirty)
    // exactly once per call, even when it holds SubItems on both the add
    // and the remove side.
    let mut by_doc: std::collections::BTreeMap<
        String,
        (Vec<&ResolvedSubItem>, Vec<&ResolvedSubItem>),
    > = std::collections::BTreeMap::new();
    for r in &resolved_add {
        by_doc.entry(r.doc_id.clone()).or_default().0.push(r);
    }
    for r in &resolved_remove {
        by_doc.entry(r.doc_id.clone()).or_default().1.push(r);
    }

    let mut add_categories: HashMap<String, String> = HashMap::new();
    let mut add_def_hashes: HashMap<String, Option<String>> = HashMap::new();
    for (doc_id, (adds, removes)) in &by_doc {
        let doc = doc_set.get_mut(doc_id).ok_or_else(|| {
            let slug = adds
                .first()
                .or_else(|| removes.first())
                .map(|r| r.doc_slug.as_str())
                .unwrap_or("?");
            anyhow::anyhow!("Document not found: {doc_id} (slug={slug})")
        })?;
        let v = verification_mut(doc, doc_id)?;
        for r in adds {
            let sub = resolved_sub_item_mut(v, r, doc_id)?;
            add_categories.insert(r.stable_id.clone(), sub.category.clone());
            add_def_hashes.insert(r.stable_id.clone(), sub.def_hash.clone());
            rebuild_item_task_ids(sub, task_id, true);
        }
        for r in removes {
            let sub = resolved_sub_item_mut(v, r, doc_id)?;
            rebuild_item_task_ids(sub, task_id, false);
        }
        v.updated_at = chrono::Utc::now().to_rfc3339();
        v.status = recompute_verification_status(&v.items);
        doc_set.mark_dirty(doc_id);
    }

    Ok(LinkMutationOutcome {
        warnings,
        resolved_add,
        resolved_remove,
        unresolved_remove,
        add_categories,
        add_def_hashes,
    })
}

/// R-05 (wiki/260-vmodel-m2-design.md §2.5's closing rule, M2-04): ensures
/// `doc_id`'s layer sync reflects its current on-disk body/sync-affecting
/// config before a caller captures its items' `def_hash` for a new baseline
/// — exactly [`sync_layer_items_if_needed`]'s own short-circuit check, run
/// against a live [`DocSet`] entry instead of a freshly [`resolve_doc`]-read
/// one. Returns whether a resync actually ran (so the caller knows whether a
/// previously-resolved `fragment_seq`/`sub_item_index` may have shifted and
/// must be re-resolved) — `false` for a non-layer document, one missing from
/// `doc_set`, or one whose sync was already current. Marks `doc_id` dirty in
/// `doc_set` when it does resync (the caller's `flush()` persists it).
fn ensure_doc_synced_in_set(
    handoff: &Path,
    doc_set: &mut DocSet,
    doc_id: &str,
    warnings: &mut Vec<String>,
) -> Result<bool> {
    let Some(doc) = doc_set.get_mut(doc_id) else {
        return Ok(false);
    };
    if doc.layer.is_none() {
        return Ok(false);
    }
    let Some(body) = read_doc_body(handoff, &doc.slug)? else {
        return Ok(false);
    };
    let now = chrono::Utc::now().to_rfc3339();
    let synced = sync_layer_items_if_needed(handoff, doc, &body, &now, false, warnings);
    if synced {
        doc_set.mark_dirty(doc_id);
    }
    Ok(synced)
}

/// §2.5: role, explicit `requirement_roles` override first, else inferred
/// from the resolved SubItem's effective-layer side (`category == "check"`
/// -> right side -> `"executes"`; anything else, including no layer at all,
/// -> `"implements"`). One entry per `resolved_add`, same order.
fn compute_add_roles(
    resolved_add: &[ResolvedSubItem],
    add_categories: &HashMap<String, String>,
    roles: &HashMap<String, String>,
) -> Vec<String> {
    resolved_add
        .iter()
        .map(|r| {
            roles.get(&r.stable_id).cloned().unwrap_or_else(|| {
                match add_categories.get(&r.stable_id).map(String::as_str) {
                    Some("check") => "executes".to_string(),
                    _ => "implements".to_string(),
                }
            })
        })
        .collect()
}

/// The task-side counterpart of a resolved [`LinkMutationOutcome`].
/// `to_add_roles` is [`compute_add_roles`]'s result for the same outcome.
fn link_changes_for_outcome<'a>(
    outcome: &'a LinkMutationOutcome,
    to_add_roles: &'a [String],
    role_changes: &'a [(String, String)],
) -> TaskLinkChanges<'a> {
    let add = outcome
        .resolved_add
        .iter()
        .zip(to_add_roles.iter())
        .map(|(r, role)| {
            let def_hash = outcome
                .add_def_hashes
                .get(&r.stable_id)
                .and_then(|h| h.as_deref());
            (
                r.doc_id.as_str(),
                r.stable_id.as_str(),
                role.as_str(),
                def_hash,
            )
        })
        .collect();
    // t360.7: unresolved removes (item deleted) are unlinked on the task
    // side too, by label, even though there is no SubItem left to touch.
    let remove_labels = outcome
        .resolved_remove
        .iter()
        .map(|r| r.stable_id.as_str())
        .chain(outcome.unresolved_remove.iter().map(String::as_str))
        .collect();
    TaskLinkChanges {
        add,
        remove_labels,
        role_changes,
    }
}

/// What one call changes about a task's requirement links.
pub(crate) struct LinkDiff<'a> {
    /// The links to add and remove.
    pub(crate) plan: LinkPlan,
    /// Explicit role per added stable_id.
    pub(crate) roles: &'a HashMap<String, String>,
    /// New roles for links the task keeps, besides the plan's own.
    pub(crate) role_changes: &'a [(String, String)],
    /// Other requirements the caller's change affects.
    pub(crate) also_recompute: &'a [String],
}

impl LinkDiff<'_> {
    /// Nothing to write and nothing to derive again.
    fn changes_nothing(&self) -> bool {
        self.plan.to_add.is_empty()
            && self.plan.to_remove.is_empty()
            && self.role_changes.is_empty()
            && self.plan.role_changes.is_empty()
            && self.also_recompute.is_empty()
    }
}

/// [`change_requirement_links`], for its warnings.
#[cfg(test)]
pub(crate) fn apply_requirement_links(
    handoff: &Path,
    task_id: &str,
    to_add: &[String],
    to_remove: &[String],
    roles: &HashMap<String, String>,
    scan: &mut Option<TaskScan>,
) -> Result<Vec<String>> {
    Ok(change_requirement_links(handoff, task_id, to_add, to_remove, roles, scan)?.warnings)
}

/// What [`change_requirement_links`] would do, decided and not written.
pub(crate) fn preview_link_change(
    handoff: &Path,
    task_id: &str,
    to_add: &[String],
    to_remove: &[String],
    roles: &HashMap<String, String>,
    scan: &mut Option<TaskScan>,
) -> Result<LinkPlan> {
    let links = read_linked_task(&handoff.join("tasks"), task_id)?
        .map(|task| task.task_links)
        .unwrap_or_default();
    plan_link_change(handoff, &links, to_add, to_remove, roles, scan)
}

/// `handoff_trace_update`'s `link`/`unlink` ops on one task, already on disk:
/// [`plan_link_change`], then [`apply_requirement_diff_and_propagate`] with
/// nothing extra to recompute.
pub(crate) fn change_requirement_links(
    handoff: &Path,
    task_id: &str,
    to_add: &[String],
    to_remove: &[String],
    roles: &HashMap<String, String>,
    scan: &mut Option<TaskScan>,
) -> Result<AppliedLinkDiff> {
    // The plan must still hold when it is written.
    let _lock = lock_documents(handoff)?;
    let plan = preview_link_change(handoff, task_id, to_add, to_remove, roles, scan)?;
    let diff = LinkDiff {
        plan,
        roles,
        role_changes: &[],
        also_recompute: &[],
    };
    apply_requirement_diff_and_propagate(handoff, task_id, None, diff, scan)
}

/// M2-13 rework (review round 2 MAJOR, wiki/260 §3.4): read-only preview of
/// the `TaskLink`s a `to_add` list would become once actually linked via
/// [`apply_requirement_links`] — [`plan_link_change`] keeps them in
/// [`LinkPlan::added`] so that the guards which run before the write judge the
/// links it is going to make.
///
/// Resolves `to_add` against `docs` via [`resolve_stable_ids_in`] (no
/// `DocSet` mutation, no resync — same read-only posture as every other E6
/// trace-readonly path); a stable_id that doesn't resolve (unknown or
/// ambiguous) is silently omitted, mirroring `apply_requirement_links`'s own
/// behavior of warning about it and never creating a link for it. Each
/// resolved id's role is the explicit `roles` override when present, else
/// inferred from the `SubItem`'s category exactly like
/// [`infer_role_from_category`]/`compute_add_roles`; `baseline_hash` is the
/// `SubItem`'s current `def_hash` — exactly what
/// [`apply_requirement_reverse_links`] would stamp onto the real link at add
/// time, so a brand-new link is correctly "not yet suspect" in the preview
/// too (see `crate::trace::suspect`'s `task_suspects_and_unbaselined`: a
/// baseline equal to the current hash never produces a suspect).
fn preview_added_requirement_links(
    docs: &[DocMetadata],
    to_add: &[String],
    roles: &HashMap<String, String>,
) -> Vec<TaskLink> {
    if to_add.is_empty() {
        return Vec::new();
    }
    let (resolved, _unresolved, _ambiguous) = resolve_stable_ids_in(docs, to_add);
    resolved
        .into_iter()
        .map(|r| {
            let role = roles
                .get(&r.stable_id)
                .cloned()
                .unwrap_or_else(|| infer_role_from_category(&r.category).to_string());
            TaskLink {
                target: r.doc_id,
                link_type: "requirement".to_string(),
                label: Some(r.stable_id),
                role: Some(role),
                baseline_hash: r.def_hash,
            }
        })
        .collect()
}

/// One-sided wrapper over [`apply_requirement_links`]: appends (deduped)
/// `task_id` to the `SubItem.task_ids` of each `stable_id` in `stable_ids`
/// and mirrors the reverse `task_links` entry on the task side. Unlike
/// `handoff_doc_verify(action="link_task")`, which *replaces*
/// `SubItem.task_ids` wholesale, this APPENDS: `requirement_ids` is meant to
/// incrementally attach a task to more requirements over time without
/// clobbering links other tasks already hold on the same SubItem (design
/// decision recorded on t330.1). Returns warnings for any stable_id that
/// resolved to no SubItem; those are non-fatal.
///
/// t360.42 B2 (M1 adversarial review): production code
/// (`update_task.rs`'s `append_requirement_link_warnings`) now calls
/// [`apply_requirement_links`] directly with the create call's own
/// `requirement_roles` (this wrapper always passes an empty role map, which
/// silently dropped an explicit role override given at task-creation time)
/// — this wrapper survives as a `#[cfg(test)]` convenience for tests that
/// only need role-less linking, mirroring [`unlink_requirements_from_task`]
/// below.
#[cfg(test)]
pub(crate) fn link_requirements_to_task(
    handoff: &Path,
    task_id: &str,
    stable_ids: &[String],
) -> Result<Vec<String>> {
    apply_requirement_links(
        handoff,
        task_id,
        stable_ids,
        &[],
        &HashMap::new(),
        &mut None,
    )
}

/// One-sided wrapper over [`apply_requirement_links`] — the inverse of
/// [`link_requirements_to_task`]: removes `task_id` from the
/// `SubItem.task_ids` of each `stable_id` in `removed_stable_ids`, and
/// removes the corresponding `task_links` entry on the task side.
///
/// Production code (`update_task.rs`'s `apply_requirement_ids_diff`) calls
/// [`apply_requirement_links`] directly with both `to_add`/`to_remove` in one
/// pass (review round 2 MAJOR fix) rather than this add-only/remove-only
/// pair — this wrapper survives as a `#[cfg(test)]` convenience for tests
/// that only exercise the remove side, mirroring `resolve_stable_ids` above.
#[cfg(test)]
pub(crate) fn unlink_requirements_from_task(
    handoff: &Path,
    task_id: &str,
    removed_stable_ids: &[String],
) -> Result<Vec<String>> {
    apply_requirement_links(
        handoff,
        task_id,
        &[],
        removed_stable_ids,
        &HashMap::new(),
        &mut None,
    )
}

/// Outcome of one dev_stage recompute pass.
#[derive(Default)]
pub(crate) struct DevStagePropagation {
    /// The `DocSet` the pass loaded (or was handed) and flushed; `None` when
    /// there was nothing to recompute and none was handed in. The done guard
    /// reuses it instead of loading a second one.
    pub(crate) doc_set: Option<DocSet>,
    /// Every value the pass changed.
    pub(crate) changes: Vec<DevStageDrift>,
    /// One line per requirement that could not be derived.
    pub(crate) warnings: Vec<String>,
    /// The task scan the pass derived from; `None` when there was nothing to
    /// recompute.
    pub(crate) scan: Option<TaskScan>,
}

/// The warning of a recompute that failed after the task write had committed
/// (lock timeout, unwritable document).
pub(crate) fn propagation_failed_warning(error: &anyhow::Error) -> String {
    format!(
        "Warning: dev_stage propagation failed: {error:#} (the task change is saved; \
         handoff_doc_repair_task_ids recomputes dev_stage)"
    )
}

/// The requirement links whose `dev_stage` a status change of the task holding
/// `task_links` can move: every requirement link but the `"executes"` ones (a
/// verification task finishing must never move the requirement it *tests*).
pub(crate) fn status_dependent_requirement_links(task_links: &[TaskLink]) -> Vec<TaskLink> {
    task_links
        .iter()
        .filter(|l| l.link_type == "requirement")
        .filter(|l| l.role.as_deref() != Some("executes"))
        .cloned()
        .collect()
}

/// Recomputes `dev_stage` (FR-V0512-003, [`crate::trace::dev_stage`]) after
/// the status of the task holding `task_links` changed. Call it once the task
/// write has committed.
pub(crate) fn propagate_dev_stage_for_task(
    handoff: &Path,
    task_links: &[TaskLink],
) -> Result<DevStagePropagation> {
    recompute_requirement_dev_stages(
        handoff,
        None,
        &status_dependent_requirement_links(task_links),
    )
}

/// Recomputes the `dev_stage` of the requirements `links` name from the
/// committed task files in a single `DocSet` load/flush, writing the summary
/// only when a value changed, all under the document lock. `preloaded` (a
/// `DocSet` the caller already holds, e.g. the done guard's) is used when its
/// files are unchanged on disk; a document written while the pass ran makes it
/// start over, also when there was nothing to write. Nothing is loaded when
/// `links` is empty.
pub(crate) fn recompute_requirement_dev_stages(
    handoff: &Path,
    preloaded: Option<DocSet>,
    links: &[TaskLink],
) -> Result<DevStagePropagation> {
    if links.is_empty() {
        return Ok(DevStagePropagation {
            doc_set: preloaded,
            ..Default::default()
        });
    }

    let _lock = lock_documents(handoff)?;
    let tasks_dir = handoff.join("tasks");
    let stable_ids: Vec<String> = links.iter().filter_map(|l| l.label.clone()).collect();
    let mut preloaded = preloaded;
    // Task files only change hands through the document lock's holder
    // afterwards, so one scan serves every attempt.
    let mut scan = None;
    let mut attempt = 0u32;
    loop {
        let mut doc_set = match preloaded.take() {
            // A stale one is caught by the check below, like any other.
            Some(doc_set) => doc_set,
            None => DocSet::load(handoff)?,
        };
        let mut warnings = Vec::new();
        let changes = recompute_dev_stages_in_doc_set(
            &mut doc_set,
            scanned_once(&mut scan, &tasks_dir)?,
            &stable_ids,
            links,
            Copies::OnlyLinked,
            &mut warnings,
        );
        // A writer that does not take the lock (an editor, a hand edit): the
        // derived values may be stale even if none of them differed.
        let may_retry = attempt < DOC_SET_MAX_RETRIES;
        attempt += 1;
        if !doc_set.is_current()? {
            if may_retry {
                continue;
            }
            anyhow::bail!(
                "documents kept changing on disk while dev_stage was being recomputed; \
                 handoff_doc_repair_task_ids brings it up to date"
            );
        }
        match doc_set.flush() {
            Ok(()) => {
                if !changes.is_empty() {
                    write_requirements_summary(handoff, doc_set.docs())?;
                }
                return Ok(DevStagePropagation {
                    doc_set: Some(doc_set),
                    changes,
                    warnings,
                    scan,
                });
            }
            Err(e) if may_retry && e.downcast_ref::<DocSetConflict>().is_some() => {}
            Err(e) => return Err(e),
        }
    }
}

/// Which copies of a stable_id defined in several documents a recompute covers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Copies {
    All,
    /// Only those in a document that one of the given links targets.
    OnlyLinked,
}

/// The `DocSet`-mutation core of a dev_stage recompute, shared by
/// [`recompute_requirement_dev_stages`] and
/// [`apply_requirement_diff_and_propagate`]. Membership and the derived value
/// come from the task side through [`sub_item_dev_stage_drift`], exactly as
/// lint and repair compute them. When some task cannot be read,
/// `SubItem.task_ids` tells which requirements may depend on it
/// ([`TaskScan::hidden_reason`]): those keep their value (a partial task set
/// could derive the wrong one) and are reported in `warnings`, which also
/// names what could not be read. Returns what changed.
fn recompute_dev_stages_in_doc_set(
    doc_set: &mut DocSet,
    scan: &TaskScan,
    stable_ids: &[String],
    links: &[TaskLink],
    copies: Copies,
    warnings: &mut Vec<String>,
) -> Vec<DevStageDrift> {
    let wanted: HashSet<&str> = stable_ids.iter().map(String::as_str).collect();
    let owners = RequirementOwners::from_docs(doc_set.docs());

    let mut unmatched: BTreeMap<&str, String> = BTreeMap::new();
    for link in links {
        let Some(stable_id) = link.label.as_deref() else {
            continue;
        };
        if !wanted.contains(stable_id) || !owners.is_orphan_target(stable_id, &link.target) {
            continue;
        }
        let docs: Vec<&str> = owners
            .duplicates(stable_id)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        unmatched.insert(
            stable_id,
            format!(
                "dev_stage of {stable_id} was not recomputed: it is defined in several \
                 documents ({}) and the task's link targets {:?}, none of them",
                docs.join(", "),
                link.target
            ),
        );
    }
    warnings.extend(unmatched.into_values());
    warnings.extend(scan.unreadable_warnings());

    let mut changes = Vec::new();
    let read = ReadDocs::of(doc_set);
    let doc_ids: Vec<String> = doc_set.docs().iter().map(|d| d.id.clone()).collect();

    for doc_id in &doc_ids {
        let Some(doc) = doc_set.get_mut(doc_id) else {
            continue;
        };
        let slug = doc.slug.clone();
        let Some(v) = doc.verification.as_mut() else {
            continue;
        };

        let mut doc_changed = false;
        for sub in v.items.iter_mut().flat_map(|i| i.sub_items.iter_mut()) {
            let Some(stable_id) = sub.stable_id.as_deref().filter(|id| wanted.contains(id)) else {
                continue;
            };
            let scope = owners.scope(stable_id, doc_id);
            if copies == Copies::OnlyLinked
                && !links.iter().any(|l| link_counts(l, stable_id, scope))
            {
                continue;
            }
            if let Some(reason) = read.unjudged_reason(scan, scope, stable_id, &slug) {
                warnings.push(format!(
                    "dev_stage of {stable_id} was not recomputed: {reason}"
                ));
                continue;
            }
            if let Some(reason) = hidden_from_derivation(scan, sub) {
                warnings.push(format!(
                    "dev_stage of {stable_id} was not recomputed: {reason}"
                ));
                continue;
            }
            if let Some(drift) = sub_item_dev_stage_drift(doc_id, &slug, sub, &scan.tasks, &owners)
            {
                sub.dev_stage = Some(drift.to.clone());
                changes.push(drift);
                doc_changed = true;
            }
        }

        if doc_changed {
            v.updated_at = chrono::Utc::now().to_rfc3339();
            v.status = recompute_verification_status(&v.items);
            doc_set.mark_dirty(doc_id);
        }
    }

    changes
}

/// Status and typed links of one task; `Ok(None)` when it does not exist.
fn read_linked_task(tasks_dir: &Path, task_id: &str) -> Result<Option<LinkedTask>> {
    let Some(task_dir) = find_task_dir_by_id(tasks_dir, task_id)? else {
        return Ok(None);
    };
    Ok(crate::storage::tasks::task_status_and_links(&task_dir)?
        .map(|(status, task_links)| LinkedTask { status, task_links }))
}

/// The one path that writes a task's requirement links
/// (`handoff_update_task(task.requirement_ids)` on create and update, and
/// `handoff_trace_update`'s `link`/`unlink` ops): one `DocSet` load, the
/// link diff ([`mutate_requirement_link_diff`]) applied to the documents, the
/// dev_stage recompute on that same snapshot, one `flush`, then one write of
/// the task's `task_links` and at most one summary write (t370.10, "1
/// request, 1 file, at most once").
///
/// The documents are written before the task file on purpose: callers compute
/// their diff from `task_links`, so after a failed document write the same
/// call yields the same diff again and repairs both sides.
///
/// `roles` maps a stable_id in `to_add` to an explicit `"implements"` |
/// `"executes"` role (t360.7, wiki/220 §2.5); without an entry the role is
/// inferred from the SubItem's effective-layer side (right -> `"executes"`,
/// otherwise `"implements"`). A removed link carries no role. `role_changes`
/// are new roles for links the task keeps.
///
/// Every requirement whose link or role this call touches is recomputed
/// (FR-V0512-001). `also_recompute` names the others the caller's change
/// affects: when the call also changes the task's status, the links it keeps.
///
/// Whole-corpus stable_id resolution (`own_doc_id: None` in
/// [`mutate_requirement_link_diff`]).
pub(crate) fn apply_requirement_diff_and_propagate(
    handoff: &Path,
    task_id: &str,
    held: Option<&TaskFlock>,
    mut diff: LinkDiff<'_>,
    scan: &mut Option<TaskScan>,
) -> Result<AppliedLinkDiff> {
    let planned_doc_set = diff.plan.doc_set.take();
    if diff.changes_nothing() {
        return Ok(AppliedLinkDiff {
            warnings: diff
                .plan
                .warnings
                .iter()
                .map(|w| w.for_task(task_id))
                .collect(),
            kept: diff.plan.kept,
            not_added: diff.plan.not_added,
            doc_set: planned_doc_set,
        });
    }
    let diffs = [(task_id, diff)];
    let mut written = write_link_diffs(handoff, held, planned_doc_set, &diffs, scan)?;
    let [(_, diff)] = diffs;
    let mut warnings = match written.tasks.pop() {
        Some(task) => task?,
        None => Vec::new(),
    };
    warnings.append(&mut written.warnings);
    Ok(AppliedLinkDiff {
        warnings,
        kept: diff.plan.kept,
        not_added: diff.plan.not_added,
        doc_set: Some(written.doc_set),
    })
}

/// Writes the link changes of several tasks as one: the documents are flushed
/// once and the summary written once, however many tasks there are
/// (SPEC-RMAP-018). Planned by [`plan_link_change_from`] with `loaded`, under
/// the document lock that the caller still holds.
pub(crate) fn apply_requirement_diffs(
    handoff: &Path,
    loaded: Option<DocSet>,
    diffs: &[(&str, LinkDiff<'_>)],
    scan: &mut Option<TaskScan>,
) -> Result<WrittenLinks> {
    write_link_diffs(handoff, None, loaded, diffs, scan)
}

/// What [`apply_requirement_diffs`] wrote.
pub(crate) struct WrittenLinks {
    /// The documents as they are after the write.
    pub(crate) doc_set: DocSet,
    /// Per task, in the order given: its warnings, or why its file could not
    /// take the links the documents have.
    pub(crate) tasks: Vec<Result<Vec<String>, TaskWriteFailed>>,
    /// Warnings of the recompute, which is one for all tasks.
    pub(crate) warnings: Vec<String>,
}

fn write_link_diffs(
    handoff: &Path,
    held: Option<&TaskFlock>,
    loaded: Option<DocSet>,
    diffs: &[(&str, LinkDiff<'_>)],
    scan: &mut Option<TaskScan>,
) -> Result<WrittenLinks> {
    // Held across the task writes below too: between the document flush and
    // those writes, another process would derive from a task set without this
    // change.
    let _lock = lock_documents(handoff)?;
    let tasks_dir = handoff.join("tasks");
    let role_changes: Vec<Vec<(String, String)>> = diffs
        .iter()
        .map(|(_, diff)| {
            diff.role_changes
                .iter()
                .chain(&diff.plan.role_changes)
                .cloned()
                .collect()
        })
        .collect();

    // P-M7 (wiki/240 §4, NFR-007): retries the whole
    // load-resolve-mutate-flush cycle against a freshly reloaded `DocSet` if
    // `flush()` detects another process wrote one of these documents in
    // between (wiki/240 §3 C9).
    let (doc_set, (mutated, recompute_warnings, dev_stage_changed)) =
        crate::storage::docs::mutate_flush_with_retry(handoff, loaded, |doc_set| {
            let mut mutated = Vec::with_capacity(diffs.len());
            let mut affected: Vec<String> = Vec::new();
            let mut all_links = Vec::new();
            for ((task_id, diff), role_changes) in diffs.iter().zip(&role_changes) {
                let task_id = *task_id;
                let outcome = mutate_requirement_link_diff(
                    handoff,
                    doc_set,
                    None,
                    task_id,
                    &diff.plan.to_add,
                    &diff.plan.to_remove,
                )?;
                let to_add_roles =
                    compute_add_roles(&outcome.resolved_add, &outcome.add_categories, diff.roles);
                let mut warnings = outcome.warnings.clone();
                let read = ReadDocs::of(doc_set);
                warnings.extend(diff.plan.warnings.iter().map(|w| w.for_task(task_id)));

                // The task file is not written yet, so the derivation is given
                // this task's links as they are going to be.
                let scan = scanned_once(scan, &tasks_dir)?;
                if let Some(mut task) = read_linked_task(&tasks_dir, task_id)? {
                    warnings.extend(unchecked_link_warnings(
                        &read,
                        &task.task_links,
                        &outcome.resolved_add,
                    ));
                    link_changes_for_outcome(&outcome, &to_add_roles, role_changes)
                        .apply(&mut task.task_links);
                    all_links.extend(task.task_links.iter().cloned());
                    scan.set_task(task_id, task);
                }

                affected.extend(
                    outcome
                        .resolved_add
                        .iter()
                        .chain(outcome.resolved_remove.iter())
                        .map(|r| r.stable_id.clone())
                        .chain(role_changes.iter().map(|(id, _)| id.clone()))
                        .chain(diff.also_recompute.iter().cloned()),
                );
                mutated.push((outcome, to_add_roles, warnings));
            }
            // `all_links` no longer has the removed ones, whose requirements
            // are affected too.
            let mut recompute_warnings = Vec::new();
            let dev_stage_changed = !recompute_dev_stages_in_doc_set(
                doc_set,
                scanned_once(scan, &tasks_dir)?,
                &affected,
                &all_links,
                Copies::All,
                &mut recompute_warnings,
            )
            .is_empty();

            Ok((mutated, recompute_warnings, dev_stage_changed))
        })?;

    let mut tasks = Vec::with_capacity(diffs.len());
    let mut linked_or_unlinked = false;
    for (((task_id, _), role_changes), (outcome, to_add_roles, mut warnings)) in
        diffs.iter().zip(&role_changes).zip(mutated)
    {
        let changes = link_changes_for_outcome(&outcome, &to_add_roles, role_changes);
        linked_or_unlinked |=
            !outcome.resolved_add.is_empty() || !outcome.resolved_remove.is_empty();
        tasks.push(
            match apply_requirement_reverse_links(handoff, task_id, held, &changes) {
                Ok(written) => {
                    if !written {
                        // The task was resolved by the caller, so this should
                        // never happen — surfaced rather than silently dropped
                        // in case of a race with a concurrent task deletion.
                        warnings.push(format!(
                            "Could not resolve task id {task_id} while updating reverse \
                             requirement links"
                        ));
                    }
                    Ok(warnings)
                }
                Err(e) => Err(TaskWriteFailed {
                    task_id: task_id.to_string(),
                    cause: format!("{e:#}"),
                }),
            },
        );
    }

    if linked_or_unlinked || dev_stage_changed {
        write_requirements_summary(handoff, doc_set.docs())?;
    }

    Ok(WrittenLinks {
        doc_set,
        tasks,
        warnings: recompute_warnings,
    })
}

/// The documents took a link change that the task file could not.
#[derive(Debug)]
pub(crate) struct TaskWriteFailed {
    pub(crate) task_id: String,
    pub(crate) cause: String,
}

impl std::fmt::Display for TaskWriteFailed {
    // One message with the whole cause: the tool response shows only the
    // outermost error text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the documents were updated, but task {} could not be written: {}. Once it can be, \
             retry the same call to finish the change (handoff_doc_repair_task_ids instead brings \
             the documents back in line with the task files)",
            self.task_id, self.cause
        )
    }
}

impl std::error::Error for TaskWriteFailed {}

/// What [`apply_requirement_diff_and_propagate`] did beyond the requested
/// change.
#[derive(Default)]
pub(crate) struct AppliedLinkDiff {
    pub(crate) warnings: Vec<String>,
    /// stable_ids of `to_remove` whose link was left in place because it may
    /// point into a document that could not be read.
    pub(crate) kept: Vec<String>,
    /// stable_ids of `to_add` that were not linked, for that reason or because
    /// several documents define them.
    pub(crate) not_added: Vec<String>,
    /// The documents as they are after the write, for a caller that goes on
    /// with them; `None` when the call had none to read.
    pub(crate) doc_set: Option<DocSet>,
}

/// Why `stable_id` must not be linked to the only copy that was read, if so: a
/// link says a document that was not read defines it too. A task that already
/// links that copy had made the choice before, so nothing is refused to it.
fn link_refusal(
    read: &ReadDocs,
    docs: &[DocMetadata],
    task_links: &[TaskLink],
    scan: &TaskScan,
    stable_id: &str,
) -> Option<&'static str> {
    let (resolved, _, _) = resolve_stable_ids_in(docs, &[stable_id.to_string()]);
    if resolved.iter().any(|r| {
        task_links
            .iter()
            .any(|l| l.target == r.doc_id && link_counts(l, stable_id, None))
    }) {
        return None;
    }
    if read.links_into_unread(task_links, stable_id) {
        return Some(
            "the task already links it in a document that is missing or unreadable, and that \
             link was kept",
        );
    }
    scan.tasks
        .get(stable_id)
        .into_iter()
        .flat_map(|tasks| tasks.values())
        .any(|task| read.links_into_unread(&task.task_links, stable_id))
        .then_some(
            "another task links it in a document that is missing or unreadable, so which \
             document's item is meant cannot be told",
        )
}

fn ambiguous_not_linked(ids: &str) -> String {
    format!(
        "Requirement stable_id(s) are ambiguous (found in more than one document) and were not \
         linked: {ids}"
    )
}

/// Why part of a requested link change is left out.
enum PlanWarning {
    /// Ids several documents define, whose links stay.
    AmbiguousRemoval(String),
    Kept {
        stable_id: String,
        unreadable: String,
    },
    AmbiguousAddition(String),
    NotAdded {
        stable_id: String,
        reason: &'static str,
        unreadable: String,
    },
}

impl PlanWarning {
    fn for_task(&self, task_id: &str) -> String {
        match self {
            Self::AmbiguousRemoval(ids) => format!(
                "Requirement stable_id(s) are ambiguous (found in more than one document) and \
                 were not unlinked: {ids}"
            ),
            Self::AmbiguousAddition(ids) => ambiguous_not_linked(ids),
            Self::Kept {
                stable_id,
                unreadable,
            } => format!(
                "{stable_id} was not unlinked from task {task_id}: its link may belong to a \
                 document that is missing or unreadable ({unreadable}). The rest of the change \
                 was applied; retry once that document can be read"
            ),
            Self::NotAdded {
                stable_id,
                reason,
                unreadable,
            } => format!(
                "{stable_id} was not linked to task {task_id}: {reason} ({unreadable}). Retry \
                 once that document can be read"
            ),
        }
    }
}

/// A requirement link change as it is going to be written: what was asked for,
/// less what is refused. Decided once per call, under the document lock, by
/// [`plan_link_change`]; the done guard, the orphan guard and the write all
/// read this one result.
#[derive(Default)]
pub(crate) struct LinkPlan {
    /// The ids to link. One that resolves to no single item is left in, for
    /// the write to report.
    pub(crate) to_add: Vec<String>,
    /// The ids to unlink.
    pub(crate) to_remove: Vec<String>,
    /// Roles asked for links that stay as they are: a `link` naming a role for
    /// a link into an unreadable document, or to one of several copies, changes
    /// the role, not the target.
    role_changes: Vec<(String, String)>,
    /// The links `to_add` is going to create.
    pub(crate) added: Vec<TaskLink>,
    warnings: Vec<PlanWarning>,
    /// Ids whose link stays although its removal was asked for.
    pub(crate) kept: Vec<String>,
    /// Ids not linked although asked for, for an unreadable document or because
    /// several documents define them.
    pub(crate) not_added: Vec<String>,
    /// The documents the plan was decided from, reused by the write.
    pub(crate) doc_set: Option<DocSet>,
}

impl LinkPlan {
    /// One line per part of the request that is left out.
    pub(crate) fn warnings_for(&self, task_id: &str) -> impl Iterator<Item = String> + '_ {
        let task_id = task_id.to_string();
        self.warnings.iter().map(move |w| w.for_task(&task_id))
    }
}

/// Splits a requested link change of a task holding `task_links` into what is
/// written and what is refused. Call it under the document lock and hold the
/// lock until the write.
pub(crate) fn plan_link_change(
    handoff: &Path,
    task_links: &[TaskLink],
    to_add: &[String],
    to_remove: &[String],
    roles: &HashMap<String, String>,
    scan: &mut Option<TaskScan>,
) -> Result<LinkPlan> {
    plan_link_change_from(handoff, None, task_links, to_add, to_remove, roles, scan)
}

/// [`plan_link_change`] decided from `loaded`, the documents the call has
/// already read, when it has them.
pub(crate) fn plan_link_change_from(
    handoff: &Path,
    loaded: Option<DocSet>,
    task_links: &[TaskLink],
    to_add: &[String],
    to_remove: &[String],
    roles: &HashMap<String, String>,
    scan: &mut Option<TaskScan>,
) -> Result<LinkPlan> {
    let mut plan = LinkPlan::default();
    if to_add.is_empty() && to_remove.is_empty() {
        plan.doc_set = loaded;
        return Ok(plan);
    }
    let doc_set = match loaded {
        Some(doc_set) => doc_set,
        None => DocSet::load(handoff)?,
    };
    let read = ReadDocs::of(&doc_set);

    let (_, _, ambiguous) = resolve_stable_ids_in(doc_set.docs(), to_remove);
    let mut ambiguous_kept = Vec::new();
    for stable_id in to_remove {
        if read.links_into_unread(task_links, stable_id) {
            plan.warnings.push(PlanWarning::Kept {
                stable_id: stable_id.clone(),
                unreadable: read.unreadable(),
            });
            plan.kept.push(stable_id.clone());
        } else if ambiguous.contains(stable_id) {
            ambiguous_kept.push(stable_id.clone());
        } else {
            plan.to_remove.push(stable_id.clone());
        }
    }
    if !ambiguous_kept.is_empty() {
        plan.warnings
            .push(PlanWarning::AmbiguousRemoval(ambiguous_kept.join(", ")));
        plan.kept.extend(ambiguous_kept);
    }

    // Asked before the ambiguity: an id linked into an unread document can
    // still change its role.
    let mut candidates = Vec::new();
    if to_add.is_empty() || read.unreadable.is_empty() {
        candidates = to_add.to_vec();
    } else {
        let scan = scanned_once(scan, &handoff.join("tasks"))?;
        for stable_id in to_add {
            let Some(reason) = link_refusal(&read, doc_set.docs(), task_links, scan, stable_id)
            else {
                candidates.push(stable_id.clone());
                continue;
            };
            match roles.get(stable_id) {
                Some(role) if read.links_into_unread(task_links, stable_id) => {
                    plan.role_changes.push((stable_id.clone(), role.clone()));
                }
                _ => {
                    plan.warnings.push(PlanWarning::NotAdded {
                        stable_id: stable_id.clone(),
                        reason,
                        unreadable: read.unreadable(),
                    });
                    plan.not_added.push(stable_id.clone());
                }
            }
        }
    }

    let (_, _, mut ambiguous) = resolve_stable_ids_in(doc_set.docs(), &candidates);
    // A task that already links one of the copies has made the choice: the link
    // stays, and a role asked for is set on it.
    ambiguous.retain(|id| {
        let linked = task_links
            .iter()
            .any(|l| link_counts(l, id, None) && doc_set.docs().iter().any(|d| d.id == l.target));
        if linked {
            candidates.retain(|c| c != id);
            let role = roles.get(id).map(|role| (id.clone(), role.clone()));
            plan.role_changes.extend(role);
        }
        !linked
    });
    if !ambiguous.is_empty() {
        plan.warnings
            .push(PlanWarning::AmbiguousAddition(ambiguous.join(", ")));
        candidates.retain(|id| !ambiguous.contains(id));
        plan.not_added.extend(ambiguous);
    }
    plan.to_add = candidates;

    plan.added = preview_added_requirement_links(doc_set.docs(), &plan.to_add, roles);
    plan.doc_set = Some(doc_set);
    Ok(plan)
}

/// One warning per link just made to the only copy that was read, while a
/// document that could not be read might define the id too. A task that
/// already linked that copy had made the choice before.
fn unchecked_link_warnings(
    read: &ReadDocs,
    links_before: &[TaskLink],
    added: &[ResolvedSubItem],
) -> Vec<String> {
    if read.unreadable.is_empty() {
        return Vec::new();
    }
    added
        .iter()
        .filter(|r| {
            !links_before
                .iter()
                .any(|l| l.target == r.doc_id && link_counts(l, &r.stable_id, None))
        })
        .map(|r| {
            format!(
                "{} was linked to its item in {:?}, but whether a document that is missing or \
                 unreadable ({}) defines it too could not be checked",
                r.stable_id,
                r.doc_slug,
                read.unreadable()
            )
        })
        .collect()
}

/// Outcome of one [`rebuild_item_task_ids_full`] call.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct FullRebuildOutcome {
    /// `false` when the §4.3 fingerprint gate skipped the rebuild entirely
    /// (no task has changed since the fingerprint recorded in the dedicated
    /// last-full-rebuild fingerprint file, [`read_task_ids_rebuild_fingerprint`])
    /// — `sub_items_changed`/`docs_changed`/`doc_task_ids_appended` are `0` in
    /// that case. Always `true` for the explicit repair, which has no gate.
    pub(crate) ran: bool,
    pub(crate) sub_items_changed: usize,
    pub(crate) docs_changed: usize,
    /// M2-15 (wiki/260 §4.8/FR-601): number of documents whose own
    /// `DocMetadata.task_ids` gained at least one id this rescan, derived
    /// from the task side's `TaskLink{doc}` entries. **Append-only**: an id
    /// already in `task_ids` with no matching `TaskLink{doc}` is never
    /// removed here (`trace_lint`'s `task_ids_drift` rule reports it
    /// instead) — this field only counts documents that gained ids.
    pub(crate) doc_task_ids_appended: usize,
    /// One per requirement left as it is because a document that could not be
    /// read may hold the copy its tasks link.
    pub(crate) unjudged: Vec<String>,
}

/// Every task that declares a requirement link, per linked stable_id and then
/// task id, with what the dev_stage derivation needs to know about it.
pub(crate) type RequirementTasks = HashMap<String, BTreeMap<String, Rc<LinkedTask>>>;

/// The task side of requirement membership: `TaskData.task_links` is the
/// source of truth (D3, wiki/220 §2.5), so propagation, lint and repair all
/// derive from this one scan.
///
/// A scan can be incomplete: a task file may be corrupt or unreadable, and a
/// directory that cannot be listed hides subtasks whose ids say nothing about
/// where they are (`move_to` keeps an id). The only record of what a hidden
/// task links is then the `task_ids` stored on the requirement, so an id listed
/// there and not read may be hidden. The limit: a hidden task that a
/// requirement does not list (a link written into a task file by hand, or a
/// requirement first synced from its document while the task was hidden) cannot
/// be known about.
#[derive(Default)]
pub(crate) struct TaskScan {
    pub(crate) tasks: RequirementTasks,
    /// Per document id, the tasks declaring a `TaskLink{doc}` to it (M2-15,
    /// wiki/260 §4.8/FR-601): the source of truth of `DocMetadata.task_ids`.
    pub(crate) doc_links: HashMap<String, BTreeSet<String>>,
    /// Id of every task that was read, linked or not.
    read_ids: HashSet<String>,
    /// Why each task file or directory that could not be read was not; names
    /// its path.
    unreadable: Vec<String>,
}

impl TaskScan {
    pub(crate) fn load(tasks_dir: &Path) -> Result<Self> {
        let mut scan = Self::default();
        for (_, task) in scan_task_links(tasks_dir)? {
            match task {
                Ok((id, status, task_links)) => {
                    scan.add_task(&id, LinkedTask { status, task_links });
                }
                Err(e) => scan.unreadable.push(format!("{e:#}")),
            }
        }
        Ok(scan)
    }

    /// [`TaskScan::load`] for the callers that must see every task: an
    /// unreadable one fails the call.
    pub(crate) fn load_complete(tasks_dir: &Path) -> Result<Self> {
        let scan = Self::load(tasks_dir)?;
        if let Some(reason) = scan.unreadable.first() {
            anyhow::bail!("{reason}");
        }
        Ok(scan)
    }

    pub(crate) fn is_complete(&self) -> bool {
        self.unreadable.is_empty()
    }

    /// Records `task_id` with exactly the links `task` has.
    fn set_task(&mut self, task_id: &str, task: LinkedTask) {
        for tasks in self.tasks.values_mut() {
            tasks.remove(task_id);
        }
        for tasks in self.doc_links.values_mut() {
            tasks.remove(task_id);
        }
        self.add_task(task_id, task);
    }

    /// Records a task not in the scan yet.
    fn add_task(&mut self, task_id: &str, task: LinkedTask) {
        self.read_ids.insert(task_id.to_string());
        let task = Rc::new(task);
        for link in &task.task_links {
            if link.link_type == "requirement" {
                if let Some(label) = &link.label {
                    self.tasks
                        .entry(label.clone())
                        .or_default()
                        .insert(task_id.to_string(), Rc::clone(&task));
                }
            } else if link.link_type == "doc" {
                self.doc_links
                    .entry(link.target.clone())
                    .or_default()
                    .insert(task_id.to_string());
            }
        }
    }

    /// Whether `task_id`, recorded somewhere else, may name a task that exists
    /// but could not be read.
    pub(crate) fn may_be_hidden(&self, task_id: &str) -> bool {
        !self.is_complete() && !self.read_ids.contains(task_id)
    }

    /// Why a requirement recorded with `task_ids` may depend on a task that
    /// could not be read, if it may.
    pub(crate) fn hidden_reason(&self, task_ids: &[String]) -> Option<String> {
        let hidden: Vec<&str> = task_ids
            .iter()
            .map(String::as_str)
            .filter(|id| self.may_be_hidden(id))
            .collect();
        (!hidden.is_empty()).then(|| {
            format!(
                "its task_ids list {}, not found among the readable tasks while some task \
                 could not be read",
                hidden.join(", ")
            )
        })
    }

    /// One line per task file or directory that could not be read.
    pub(crate) fn unreadable_warnings(&self) -> impl Iterator<Item = String> + '_ {
        self.unreadable.iter().map(|reason| {
            format!(
                "could not read a task ({reason}): the requirements it links are unknown, so \
                 only a requirement listing it in task_ids is known to depend on it"
            )
        })
    }
}

/// Which documents of the corpus were read. One that could not be read may
/// define a requirement too, which then only looks unique, and a task link to a
/// document that was not read may belong to that copy. Propagation, repair (and
/// its preview), the report's self-repair and lint all ask here before they
/// change or judge a requirement.
pub(crate) struct ReadDocs {
    ids: HashSet<String>,
    /// Slugs of the documents that could not be read.
    unreadable: Vec<String>,
}

impl ReadDocs {
    pub(crate) fn new(docs: &[DocMetadata], unreadable: &[UnreadableDoc]) -> Self {
        Self {
            ids: docs.iter().map(|d| d.id.clone()).collect(),
            unreadable: unreadable.iter().map(|u| u.slug.clone()).collect(),
        }
    }

    pub(crate) fn of(doc_set: &DocSet) -> Self {
        Self::new(doc_set.docs(), doc_set.unreadable())
    }

    /// The slugs of the documents that were not read.
    pub(crate) fn unreadable(&self) -> String {
        self.unreadable.join(", ")
    }

    /// Whether a link targeting `target` may point into a document that was not
    /// read.
    pub(crate) fn may_be_unread(&self, target: &str) -> bool {
        !self.unreadable.is_empty() && !self.ids.contains(target)
    }

    /// Whether `links` hold one for `stable_id` that may point into a document
    /// that was not read.
    pub(crate) fn links_into_unread(&self, links: &[TaskLink], stable_id: &str) -> bool {
        links
            .iter()
            .any(|l| link_counts(l, stable_id, None) && self.may_be_unread(&l.target))
    }

    /// Why nothing about `stable_id`'s item in `slug` can be derived, if so.
    /// `scope` is [`RequirementOwners::scope`]: an id that several of the read
    /// documents define is already matched by link target alone.
    pub(crate) fn unjudged_reason(
        &self,
        scan: &TaskScan,
        scope: Option<&str>,
        stable_id: &str,
        slug: &str,
    ) -> Option<String> {
        let elsewhere = scope.is_none()
            && scan
                .tasks
                .get(stable_id)
                .into_iter()
                .flat_map(|tasks| tasks.values())
                .any(|task| self.links_into_unread(&task.task_links, stable_id));
        elsewhere.then(|| {
            format!(
                "a task links it in a document that is missing or unreadable, so the item in \
                 {slug:?} may be another one"
            )
        })
    }
}

/// [`ReadDocs`] for a layer sync that is about to give the items `added` to the
/// document `own_doc_id` their tasks. The corpus is read only when one of them
/// is linked to another document.
fn read_docs_if_linked_elsewhere(
    handoff: &Path,
    scan: &TaskScan,
    added: &[String],
    own_doc_id: &str,
    warnings: &mut Vec<String>,
) -> Option<ReadDocs> {
    let elsewhere = added.iter().any(|id| {
        scan.tasks.get(id).into_iter().flatten().any(|(_, task)| {
            task.task_links
                .iter()
                .any(|l| l.target != own_doc_id && link_counts(l, id, None))
        })
    });
    if !elsewhere {
        return None;
    }
    match read_all_docs_with_unreadable(handoff) {
        Ok((docs, unreadable)) => Some(ReadDocs::new(&docs, &unreadable)),
        Err(e) => {
            warnings.push(format!(
                "could not check which documents are readable ({e:#}): a task link into an \
                 unreadable document may have been counted for this one"
            ));
            None
        }
    }
}

/// Why `sub`'s `dev_stage` cannot be derived from `scan`, when the tasks decide
/// it and one of them may be missing from the scan.
pub(crate) fn hidden_from_derivation(scan: &TaskScan, sub: &SubItem) -> Option<String> {
    follows_tasks(sub)
        .then(|| scan.hidden_reason(&sub.task_ids))
        .flatten()
}

/// `scan`, loading it on first use so one operation reads the tasks once.
fn scanned_once<'a>(scan: &'a mut Option<TaskScan>, tasks_dir: &Path) -> Result<&'a mut TaskScan> {
    Ok(match scan {
        Some(scan) => scan,
        empty => empty.insert(TaskScan::load(tasks_dir)?),
    })
}

/// The `dev_stage` correction `sub` (in document `doc`) needs, or `None`. Lint
/// and repair both ask here, so what is reported is what gets rewritten.
pub(crate) fn sub_item_dev_stage_drift(
    doc_id: &str,
    doc_slug: &str,
    sub: &SubItem,
    tasks: &RequirementTasks,
    owners: &RequirementOwners,
) -> Option<DevStageDrift> {
    let stable_id = sub.stable_id.as_deref()?;
    let linked = tasks.get(stable_id)?;
    let scope = owners.scope(stable_id, doc_id);
    let to = dev_stage_change(sub, scope, linked.values().map(Rc::as_ref))?;
    Some(DevStageDrift {
        doc_id: doc_id.to_string(),
        stable_id: stable_id.to_string(),
        doc_slug: doc_slug.to_string(),
        from: recorded_dev_stage(sub).to_string(),
        to: to.to_string(),
    })
}

/// The `task_ids` the task side gives `sub` in document `doc_id`, sorted
/// ([`RequirementOwners`]). A task whose link targets none of a duplicated
/// id's documents is kept where it already is and added nowhere. An id that may
/// name an unreadable task is kept too: its absence from the scan says nothing.
pub(crate) fn expected_task_ids(
    doc_id: &str,
    sub: &SubItem,
    scan: &TaskScan,
    owners: &RequirementOwners,
) -> Vec<String> {
    let Some(stable_id) = sub.stable_id.as_deref() else {
        return Vec::new();
    };
    let scope = owners.scope(stable_id, doc_id);
    let mut expected: BTreeSet<String> = sub
        .task_ids
        .iter()
        .filter(|id| scan.may_be_hidden(id))
        .cloned()
        .collect();
    let linked = scan
        .tasks
        .get(stable_id)
        .into_iter()
        .flatten()
        .filter(|(task_id, task)| {
            scope.is_none()
                || task
                    .task_links
                    .iter()
                    .any(|l| link_counts(l, stable_id, scope))
                || (sub.task_ids.contains(task_id)
                    && task
                        .task_links
                        .iter()
                        .filter(|l| link_counts(l, stable_id, None))
                        .all(|l| owners.is_orphan_target(stable_id, &l.target)))
        })
        .map(|(task_id, _)| task_id.clone());
    expected.extend(linked);
    expected.into_iter().collect()
}

/// Derived-file path recording the `tasks_*` fingerprint as of the last
/// [`rebuild_item_task_ids_full`] run. Deliberately a *separate* file from
/// `_requirements_summary.json` (t360.42 B1, M1 adversarial review, BLOCKER):
/// the summary is rewritten by every differential apply (`update_task`,
/// `doc_verify link_task`, layer sync) and even by read-oriented calls like
/// `handoff_doc_req_status` (which refreshes it as a side effect), each time
/// stamping it with the *current* `tasks_*` fingerprint — so comparing the
/// full rebuild's gate against the summary's fingerprint meant any of those
/// unrelated writes could silently "consume" the drift signal a full rebuild
/// still needed to see (e.g. a hand-edited task file's mtime bump, observed
/// by `handoff_doc_req_status`'s summary write, before `trace_report`'s
/// self-repair ever got a chance to compare against it). This file is
/// touched by nothing except a full rebuild itself, so its fingerprint only
/// ever reflects "as of the last time every task was actually rescanned".
fn task_ids_rebuild_fingerprint_path(handoff: &Path) -> std::path::PathBuf {
    docs_dir(handoff).join("_task_ids_rebuild.json")
}

/// Reads back the fingerprint recorded by the last [`rebuild_item_task_ids_full`]
/// run, if any (tolerant of a missing file or corrupt JSON — both treated as
/// "no known fingerprint", which makes the next call run rather than
/// silently skip on ambiguous state).
fn read_task_ids_rebuild_fingerprint(handoff: &Path) -> Result<Option<DerivedInputs>> {
    let path = task_ids_rebuild_fingerprint_path(handoff);
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("Failed to read {}", path.display())),
    };
    Ok(serde_json::from_str::<DerivedInputs>(&content).ok())
}

/// Persists `inputs` as the fingerprint of the full rebuild that just ran —
/// this is a derived cache (like `runs/_latest.json`), so it gets its own
/// `.handoff/.gitignore` entry, same discipline as `runs/_latest.json`.
fn write_task_ids_rebuild_fingerprint(handoff: &Path, inputs: &DerivedInputs) -> Result<()> {
    // Rework round 2 integration feedback (BLOCKER): unlike every other
    // doc-write path (`write_doc_with_body`, `write_trace_report`, ...),
    // this used to write straight into `docs_dir(handoff)` without ensuring
    // it exists first. On a project that only ever uses tasks and has never
    // called `handoff_doc_save`, `.handoff/docs/` doesn't exist yet, so this
    // write hard-failed — breaking both `handoff_trace_report`'s self-repair
    // and the explicit `handoff_doc_repair_task_ids` tool for that common
    // case.
    ensure_docs_dir(handoff)?;
    let path = task_ids_rebuild_fingerprint_path(handoff);
    let json = serde_json::to_string(inputs)
        .context("Failed to serialize task_ids rebuild fingerprint")?;
    crate::storage::atomic_write(&path, json.as_bytes())
        .with_context(|| format!("Failed to write {}", path.display()))?;
    crate::storage::gitignore::ensure_gitignore_entry(
        handoff,
        crate::storage::gitignore::DOCS_TASK_IDS_REBUILD,
    )
}

/// t360.7 (wiki/220 §2.5 "全再構築", §4.3 r3): the full, all-tasks-scanning
/// rebuild of every requirement `SubItem.task_ids` from `TaskData.task_links`
/// (the source of truth, D3) — as opposed to the differential apply every
/// live link-change path uses (`apply_requirement_links`'s
/// `rebuild_item_task_ids` helper), which only ever touches the handful of
/// stable_ids one call actually changed. This full rescan is also what
/// re-populates `SubItem.task_ids` for a requirement that reappears in a
/// layer body after having been removed (a moved-between-documents or
/// undone edit, rework round 2 MAJOR fix, wiki/220 §2.5): layer sync itself
/// never deletes a task's `task_links` entry for a removed id and always
/// starts a reappearing id's `SubItem` with empty `task_ids` (it has no
/// memory of the id once it was dropped), so this rescan is what
/// reconnects the two from the surviving task-side links.
///
/// This is `trace_report`'s self-repair (t360.10) — never a live link-change
/// path, and `task_ids` only: the explicit `handoff_doc_repair_task_ids` tool
/// ([`repair_task_ids_and_dev_stage`]) runs the same rebuild without the gate
/// below and also derives `dev_stage`.
///
/// It is gated on the §4.3 `tasks_*` input fingerprint
/// (`tasks_max_mtime_ns`/`tasks_count` from [`compute_derived_inputs`])
/// against the fingerprint recorded by the last full rebuild
/// ([`read_task_ids_rebuild_fingerprint`] — a dedicated derived file, t360.42
/// B1, deliberately *not* `_requirements_summary.json`; see that function's
/// doc comment for why). An unchanged fingerprint means no task has changed
/// since the corpus was last fully rescanned, making another full rescan
/// redundant: `ran: false` and a no-op in that case.
///
/// Once run this rescans every task once, corrects every `SubItem.task_ids`
/// that has drifted from that scan's result, rewrites the summary (only when
/// something actually changed — `write_requirements_summary` already no-ops
/// on unchanged content), and records the fresh fingerprint to the dedicated
/// rebuild-fingerprint file.
pub(crate) fn rebuild_item_task_ids_full(handoff: &Path) -> Result<FullRebuildOutcome> {
    let current_inputs = compute_derived_inputs(handoff)?;
    if let Some(persisted) = read_task_ids_rebuild_fingerprint(handoff)? {
        if persisted.tasks_max_mtime_ns == current_inputs.tasks_max_mtime_ns
            && persisted.tasks_count == current_inputs.tasks_count
        {
            return Ok(FullRebuildOutcome {
                ran: false,
                sub_items_changed: 0,
                docs_changed: 0,
                doc_task_ids_appended: 0,
                unjudged: Vec::new(),
            });
        }
    }

    // The task files are read under the lock the documents are written under.
    let _lock = lock_documents(handoff)?;
    let scan = TaskScan::load_complete(&handoff.join("tasks"))?;

    let (doc_set, changes) =
        crate::storage::docs::load_mutate_flush_with_retry(handoff, |doc_set| {
            Ok(rebuild_in_doc_set(doc_set, &scan, DevStage::Keep))
        })?;

    let complete = scan.is_complete() && changes.outcome.unjudged.is_empty();
    write_full_rebuild_derived(handoff, &doc_set, complete, &current_inputs)?;

    Ok(changes.outcome)
}

/// Whether a full rebuild also brings `dev_stage` in line with the tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DevStage {
    Keep,
    Derive,
}

struct FullRebuildChanges {
    outcome: FullRebuildOutcome,
    /// Sorted by stable_id; empty under [`DevStage::Keep`].
    dev_stage: Vec<DevStageDrift>,
    /// One per document or task that could not be read, and one per requirement
    /// left as it is because of one.
    warnings: Vec<String>,
}

/// The in-memory half of a full rebuild: corrects `doc_set` and marks the
/// changed documents dirty. `task_ids` is corrected first and `dev_stage`
/// derived from the same task set. A preview runs exactly this and never
/// flushes.
fn rebuild_in_doc_set(
    doc_set: &mut DocSet,
    scan: &TaskScan,
    dev_stage: DevStage,
) -> FullRebuildChanges {
    let doc_ids: Vec<String> = doc_set.docs().iter().map(|d| d.id.clone()).collect();
    let mut sub_items_changed = 0usize;
    let mut docs_changed = 0usize;
    let mut doc_task_ids_appended = 0usize;
    let mut dev_stage_changes: Vec<DevStageDrift> = Vec::new();
    let mut warnings = unreadable_doc_warnings(doc_set.unreadable());
    warnings.extend(scan.unreadable_warnings());
    let owners = RequirementOwners::from_docs(doc_set.docs());
    let read = ReadDocs::of(doc_set);
    let mut unjudged = Vec::new();
    let what = match dev_stage {
        DevStage::Keep => "task_ids",
        DevStage::Derive => "task_ids and dev_stage",
    };
    for doc_id in doc_ids {
        let Some(doc) = doc_set.get_mut(&doc_id) else {
            continue;
        };

        let mut doc_changed = false;

        // M2-15: document-level `task_ids` self-repair — append-only
        // (§4.8: "文書単位の自己修復は追加だけ"). Runs for every
        // document (not gated on having a verification matrix,
        // unlike the per-SubItem pass below), since any document can
        // carry `doc_save(task_ids=...)` links. An id present in
        // `doc.task_ids` with no matching `TaskLink{doc}` is left in
        // place — never removed here — only reported by
        // `trace_lint`'s `task_ids_drift` rule (the read-only E6
        // counterpart, `trace_readonly::load_trace_input_fully_read_only`,
        // computes the identical union in memory for that purpose).
        if let Some(derived) = scan.doc_links.get(&doc.id) {
            let mut current_sorted = doc.task_ids.clone();
            current_sorted.sort();
            current_sorted.dedup();
            let mut union_sorted = current_sorted.clone();
            for id in derived {
                if let Err(pos) = union_sorted.binary_search(id) {
                    union_sorted.insert(pos, id.clone());
                }
            }
            if union_sorted != current_sorted {
                doc.task_ids = union_sorted;
                doc_task_ids_appended += 1;
                doc_changed = true;
            }
        }

        if let Some(v) = doc.verification.as_mut() {
            let mut items_changed = false;
            for item in v.items.iter_mut() {
                for sub in item.sub_items.iter_mut() {
                    let Some(stable_id) = sub.stable_id.as_deref() else {
                        continue;
                    };
                    let scope = owners.scope(stable_id, &doc_id);
                    if let Some(reason) = read.unjudged_reason(scan, scope, stable_id, &doc.slug) {
                        unjudged.push(format!(
                            "{what} of {stable_id} were not recomputed: {reason}"
                        ));
                        continue;
                    }
                    let expected = expected_task_ids(&doc_id, sub, scan, &owners);
                    // t360.42 S5 (M1 adversarial review): compare as a
                    // *set*, not an order-sensitive `Vec` `!=`. `expected`
                    // is always sorted (built from a `BTreeSet`), but
                    // `sub.task_ids` may have been appended to in
                    // insertion order by the differential apply path
                    // (`rebuild_item_task_ids`) — a membership-identical
                    // but differently-ordered `task_ids` must not be
                    // treated as drift (which would falsely mark the
                    // document dirty and rewrite it on every self-repair
                    // call). Once corrected, `sub.task_ids` is left in
                    // `expected`'s sorted, deduped form, which the
                    // differential path's sorted-insertion (see
                    // `rebuild_item_task_ids`) is written to preserve.
                    let mut current_sorted = sub.task_ids.clone();
                    current_sorted.sort();
                    current_sorted.dedup();
                    if current_sorted != expected {
                        sub.task_ids = expected;
                        sub_items_changed += 1;
                        items_changed = true;
                    }
                    if dev_stage == DevStage::Keep {
                        continue;
                    }
                    if let Some(reason) = hidden_from_derivation(scan, sub) {
                        let stable_id = sub.stable_id.as_deref().unwrap_or_default();
                        warnings.push(format!(
                            "dev_stage of {stable_id} was not recomputed: {reason}"
                        ));
                    } else if let Some(drift) =
                        sub_item_dev_stage_drift(&doc_id, &doc.slug, sub, &scan.tasks, &owners)
                    {
                        sub.dev_stage = Some(drift.to.clone());
                        dev_stage_changes.push(drift);
                        items_changed = true;
                    }
                }
            }
            if items_changed {
                v.updated_at = chrono::Utc::now().to_rfc3339();
                v.status = recompute_verification_status(&v.items);
                doc_changed = true;
            }
        }

        if doc_changed {
            doc_set.mark_dirty(&doc_id);
            docs_changed += 1;
        }
    }
    dev_stage_changes.sort_by(|a, b| (&a.stable_id, &a.doc_slug).cmp(&(&b.stable_id, &b.doc_slug)));
    warnings.extend(unjudged.iter().cloned());
    FullRebuildChanges {
        outcome: FullRebuildOutcome {
            ran: true,
            sub_items_changed,
            docs_changed,
            doc_task_ids_appended,
            unjudged,
        },
        dev_stage: dev_stage_changes,
        warnings,
    }
}

/// The derived files a full rebuild refreshes after its documents are written.
fn write_full_rebuild_derived(
    handoff: &Path,
    doc_set: &DocSet,
    complete: bool,
    inputs: &DerivedInputs,
) -> Result<()> {
    // `write_requirements_summary` already no-ops when nothing changed (P-M4).
    write_requirements_summary(handoff, doc_set.docs())?;

    // Recorded to the dedicated rebuild fingerprint file (t360.42 B1) whether
    // or not any drift was found: a full rescan just ran, and it touched no
    // task file, so `inputs`' `tasks_*` fields still describe it. Not recorded after
    // an incomplete rebuild: making a task or document readable again need not
    // change the fingerprint, and the next self-repair must not skip it.
    if !complete {
        return Ok(());
    }
    write_task_ids_rebuild_fingerprint(handoff, inputs)
}

/// The explicit repair behind `handoff_doc_repair_task_ids`: an ungated full
/// rebuild of `task_ids` that then derives `dev_stage`, which also covers the
/// requirements a layer sync or a failed document write left stale.
/// `dry_run` reports the same changes and writes nothing at all.
fn repair_task_ids_and_dev_stage(handoff: &Path, dry_run: bool) -> Result<FullRebuildChanges> {
    // A preview writes nothing, so it takes no lock either.
    let _lock = (!dry_run).then(|| lock_documents(handoff)).transpose()?;
    let current_inputs = compute_derived_inputs(handoff)?;
    let scan = TaskScan::load(&handoff.join("tasks"))?;

    if dry_run {
        let mut doc_set = DocSet::load_without_migration(handoff)?;
        return Ok(rebuild_in_doc_set(&mut doc_set, &scan, DevStage::Derive));
    }

    let (doc_set, changes) =
        crate::storage::docs::load_mutate_flush_with_retry(handoff, |doc_set| {
            Ok(rebuild_in_doc_set(doc_set, &scan, DevStage::Derive))
        })?;
    let complete = scan.is_complete() && changes.outcome.unjudged.is_empty();
    write_full_rebuild_derived(handoff, &doc_set, complete, &current_inputs)?;
    Ok(changes)
}

/// The repair limited to given tasks (FR-V0512-007): derives the `dev_stage` of
/// the requirements they link and touches nothing else, `task_ids` included.
fn repair_dev_stage_of_tasks(
    handoff: &Path,
    task_ids: &[String],
    dry_run: bool,
) -> Result<DevStagePropagation> {
    // A preview writes nothing, so it takes no lock either.
    let _lock = (!dry_run).then(|| lock_documents(handoff)).transpose()?;
    let tasks_dir = handoff.join("tasks");
    let mut links = Vec::new();
    for task_id in task_ids {
        let task = read_linked_task(&tasks_dir, task_id)?
            .ok_or_else(|| anyhow::anyhow!("Task not found: {task_id} (nothing was changed)"))?;
        links.extend(
            task.task_links
                .into_iter()
                .filter(|l| l.link_type == "requirement"),
        );
    }
    if !dry_run {
        let mut repair = recompute_requirement_dev_stages(handoff, None, &links)?;
        if let Some(doc_set) = &repair.doc_set {
            repair.warnings.extend(unseen_requirements(doc_set, &links));
        }
        return Ok(repair);
    }

    let mut doc_set = DocSet::load_without_migration(handoff)?;
    let stable_ids: Vec<String> = links.iter().filter_map(|l| l.label.clone()).collect();
    let mut warnings = Vec::new();
    let changes = recompute_dev_stages_in_doc_set(
        &mut doc_set,
        &TaskScan::load(&tasks_dir)?,
        &stable_ids,
        &links,
        Copies::OnlyLinked,
        &mut warnings,
    );
    warnings.extend(unseen_requirements(&doc_set, &links));
    Ok(DevStagePropagation {
        changes,
        warnings,
        ..Default::default()
    })
}

/// Why a repair of `links` may be incomplete: the documents that could not be
/// read, and the linked requirements that no readable one defines.
fn unseen_requirements(doc_set: &DocSet, links: &[TaskLink]) -> Vec<String> {
    let owners = RequirementOwners::from_docs(doc_set.docs());
    let undefined: BTreeSet<&str> = links
        .iter()
        .filter_map(|l| l.label.as_deref())
        .filter(|id| !owners.is_defined(id))
        .collect();
    let mut warnings = unreadable_doc_warnings(doc_set.unreadable());
    warnings.extend(undefined.into_iter().map(|id| {
        format!("dev_stage of {id} was not recomputed: no readable document defines it")
    }));
    warnings
}

/// The `task_id` argument of the repair: one ID or an array of them, `None`
/// when absent. Anything else is an error, because falling back to `None`
/// would turn a mistake into a repair of the whole project.
fn repair_task_id_argument(arguments: &Value) -> Result<Option<Vec<String>>> {
    let Some(value) = arguments.get("task_id") else {
        return Ok(None);
    };
    let ids = match value {
        Value::Array(ids) => ids.iter().collect(),
        single => vec![single],
    };
    let ids: Option<Vec<String>> = ids
        .into_iter()
        .map(|id| id.as_str().map(str::trim).filter(|id| !id.is_empty()))
        .map(|id| id.map(str::to_string))
        .collect();
    match ids {
        Some(ids) if !ids.is_empty() => Ok(Some(ids)),
        _ => anyhow::bail!(
            "task_id: must be a task ID or a non-empty array of task IDs, got {value}; omit it \
             to repair the whole project"
        ),
    }
}

/// `handoff_doc_verify` — generate/check/skip/sync/set_refs a document's
/// verification matrix (wiki/140-verification-matrix.md §4.1).
pub fn handle_doc_verify(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let project_dir = &ctx.project_dir;
    let handoff = &ctx.handoff_dir;

    let doc_id = arguments
        .get("doc_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'doc_id' is required"))?;
    let action = arguments
        .get("action")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'action' is required"))?;

    // t370.12 (PR-4, wiki/240-performance-design.md §4/§6): only `check`/
    // `check_all` read a section's `content_hash` (to record
    // `content_hash_at_verify`) — every other action (`set_dev_stage`,
    // `set_priority`, `link_task`, `skip`, `set_refs`, `add_item`, `sync`,
    // `generate`, `backfill_stable_ids`, `suggest_refs`) only mutates
    // `SubItem`/`VerificationItem` metadata fields (or, for `suggest_refs`,
    // reads none at all) and never looks at a hash. Resolving lazily for
    // those lets `write_doc` below reuse this process's already-proven
    // `content_hash` (t370.12's write-time reuse) instead of `resolve_doc`'s
    // unconditional `read_doc_hashed` paying the full `lexsim::content_hash`
    // pass over the whole body on every call — the dominant JA-scale cost
    // this task removes from `doc_verify_set_dev_stage`/`doc_verify_link_task`.
    let need_hash = action_needs_content_hash(action);
    let mut doc = resolve_doc_for_verify(handoff, doc_id, need_hash)?
        .ok_or_else(|| anyhow::anyhow!("Document not found: {doc_id}"))?;

    // wiki/220-vmodel-integration-design.md §2.3 write guard: on a layer
    // document, body-owned `SubItem` fields are defined by the Markdown
    // body and cannot be written through `doc_verify` — only the body
    // (re-saved through `doc_save`, which re-syncs) can change them.
    // `impl_refs`-only `set_refs` calls are allowed (impl_refs is a runtime
    // field); a `set_refs` call that also carries `test_refs` is refused.
    // `set_dev_stage` / `link_task` / `check` / `check_all` / `skip` /
    // `suggest_refs` are unaffected (§2.3: explicitly permitted).
    const LAYER_DOC_GUARDED_ACTIONS: &[&str] = &["add_item", "set_priority", "backfill_stable_ids"];
    if doc.layer.is_some() {
        let refuses = LAYER_DOC_GUARDED_ACTIONS.contains(&action)
            || (action == "set_refs" && arguments.get("test_refs").is_some());
        if refuses {
            anyhow::bail!(LAYER_BODY_EDIT_GUARD_MSG);
        }
    }

    // `suggest_refs` is read-only (it never mutates the verification matrix,
    // only proposes candidates for the caller to feed into `set_refs`), and
    // its response shape (a `suggestions` list) differs from every other
    // action's mutation-count summary — handled separately, before the
    // shared mutate-then-write flow below.
    if action == "suggest_refs" {
        let v = doc.verification.as_ref().ok_or_else(|| {
            anyhow::anyhow!(
                "No verification matrix exists for document {doc_id}; use action='generate' first"
            )
        })?;
        let suggestions = suggest_refs(project_dir, &doc, v);
        return Ok(to_json(&json!({
            "doc_id": doc.id,
            "suggestions": suggestions,
        })));
    }

    let now = chrono::Utc::now().to_rfc3339();
    let mut warnings: Vec<String> = Vec::new();
    // t-vfix.1 (approval gate): on a layer document `approval` is a human
    // decision (`trace_update set approval=...`) — `SubItem.status` is only
    // ever read by the E12 back-compat mapping (`verified` -> `approved`) for
    // items whose `approval` was never written. `check`/`check_all` therefore
    // must not touch `SubItem.status` (nor `verified_at`/`reviewer`/`notes`)
    // on a layer document, or one call would approve every item with no
    // human in the loop. They still run and report (section-level
    // `VerificationItem` status, which the trace model ignores), and warn so
    // the caller knows nothing was approved.
    let layer_doc = doc.layer.is_some();
    if layer_doc && matches!(action, "check" | "check_all" | "uncheck") {
        warnings.push(
            "doc_verify check/check_all/uncheck does not feed layer aggregation on a layer \
             document — SubItem status/approval were left unchanged; set an item's approval \
             with handoff_trace_update(set approval=...)"
                .to_string(),
        );
    }
    // Set by an action that found nothing to change, so nothing is written.
    let mut unchanged = false;
    // t373: set by the layer "sync" arm once it has already written `doc`
    // and run `refresh_after_layer_sync` itself (which needs `doc` on disk
    // first so the fresh `DocSet::load` it does internally sees this sync's
    // own just-parsed stable_ids — same ordering `doc_save`/
    // `doc_update_section` use for `layer_synced`). Skips the generic
    // write_doc/write_requirements_summary below for this one action so
    // `DocSet`/the corpus is only loaded once per call, not twice.
    let mut layer_sync_already_refreshed = false;

    match action {
        "generate" => {
            if doc.verification.is_some() {
                anyhow::bail!(
                    "Verification matrix already exists for document {doc_id}; use action='sync' to re-sync it instead"
                );
            }
            let skip_seqs: Vec<usize> = arguments
                .get("skip_seqs")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_u64())
                        .map(|n| n as usize)
                        .collect()
                })
                .unwrap_or_default();

            let items: Vec<VerificationItem> = doc
                .sections
                .iter()
                .map(|s| VerificationItem {
                    fragment_seq: Some(s.seq),
                    heading: s.heading.clone(),
                    status: if skip_seqs.contains(&s.seq) {
                        "skipped".to_string()
                    } else {
                        "pending".to_string()
                    },
                    impl_refs: Vec::new(),
                    test_refs: Vec::new(),
                    reviewer: None,
                    verified_at: None,
                    notes: String::new(),
                    content_hash_at_verify: None,
                    category: "section".to_string(),
                    sub_items: Vec::new(),
                    label: None,
                })
                .collect();

            doc.verification = Some(Verification {
                status: recompute_verification_status(&items),
                created_at: now.clone(),
                updated_at: now,
                items,
            });
        }
        "check" => {
            let reviewer = arguments
                .get("reviewer")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let notes = arguments
                .get("notes")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let (sub_item_id, sub_item_index) = sub_item_address(arguments)?;

            // FR-806 (§4.1): `fragment_seq` is optional when `sub_item_id`
            // is given — freeform SubItems (`fragment_seq: None`) have no
            // section to batch over, so there is nothing to pass an array
            // of fragment_seqs for. When `fragment_seq` IS given (with or
            // without `sub_item_id`), behavior is unchanged from before this
            // task: batch over the given fragment_seq(s).
            for fragment_seq in addressed_fragment_seqs(arguments, sub_item_id.as_deref())? {
                let section_hash = fragment_seq.and_then(|seq| {
                    doc.sections
                        .iter()
                        .find(|s| s.seq == seq)
                        .and_then(|s| s.content_hash.clone())
                });

                let v = verification_mut(&mut doc, doc_id)?;
                let item =
                    locate_item_for_sub_item_action(v, fragment_seq, sub_item_id.as_deref(), doc_id)?;

                if sub_item_id.is_some() || sub_item_index.is_some() {
                    let (sub, warning) = find_sub_item_mut_by_id(
                        item,
                        sub_item_id.as_deref(),
                        sub_item_index,
                        fragment_seq,
                        doc_id,
                    )?;
                    if let Some(w) = warning {
                        warnings.push(w);
                    }
                    if !layer_doc {
                        sub.status = "verified".to_string();
                        sub.verified_at = Some(now.clone());
                        if reviewer.is_some() {
                            sub.reviewer = reviewer.clone();
                        }
                        if let Some(notes) = &notes {
                            sub.notes = notes.clone();
                        }
                    }
                } else {
                    item.status = "verified".to_string();
                    item.verified_at = Some(now.clone());
                    if reviewer.is_some() {
                        item.reviewer = reviewer.clone();
                    }
                    if let Some(notes) = &notes {
                        item.notes = notes.clone();
                    }
                    item.content_hash_at_verify = section_hash;
                }
                v.updated_at = now.clone();
                v.status = recompute_verification_status(&v.items);
            }
        }
        "uncheck" => {
            let (sub_item_id, sub_item_index) = sub_item_address(arguments)?;
            let sub_item_id = sub_item_id.as_deref();
            let mut changed = false;

            let label = freeform_label(arguments)?;
            let fragment_seqs = match label {
                Some(_) => Vec::new(),
                None => addressed_fragment_seqs(arguments, sub_item_id)?,
            };
            let v = verification_mut(&mut doc, doc_id)?;
            if let Some(label) = label {
                let mut matched = 0usize;
                for item in v
                    .items
                    .iter_mut()
                    .filter(|i| i.fragment_seq.is_none() && i.label.as_deref() == Some(label))
                {
                    matched += 1;
                    changed |= uncheck_item(item);
                }
                if matched == 0 {
                    anyhow::bail!("No freeform item with label {label:?} in document {doc_id}");
                }
                if matched > 1 {
                    warnings.push(format!(
                        "{matched} freeform items have the label {label:?}; all of them were \
                         addressed"
                    ));
                }
            }
            for fragment_seq in fragment_seqs {
                let item = locate_item_for_sub_item_action(v, fragment_seq, sub_item_id, doc_id)?;
                if sub_item_id.is_some() || sub_item_index.is_some() {
                    let (sub, warning) = find_sub_item_mut_by_id(
                        item,
                        sub_item_id,
                        sub_item_index,
                        fragment_seq,
                        doc_id,
                    )?;
                    if let Some(w) = warning {
                        warnings.push(w);
                    }
                    // Same rule as `check`: a layer document's SubItem status
                    // is not a verification record, so it is left alone. The
                    // exception is `skipped`, which `skip` writes there too.
                    if layer_doc && sub.status == "skipped" {
                        sub.status = "pending".to_string();
                        changed = true;
                    } else if !layer_doc && sub.status != "pending" {
                        sub.status = "pending".to_string();
                        sub.verified_at = None;
                        sub.reviewer = None;
                        changed = true;
                    }
                } else {
                    changed |= uncheck_item(item);
                }
            }
            if changed {
                v.updated_at = now.clone();
                v.status = recompute_verification_status(&v.items);
            }
            unchanged = !changed;
        }
        "check_all" => {
            if let Some(key) = ["fragment_seq", "sub_item_id", "sub_item_index"]
                .into_iter()
                .find(|key| arguments.get(key).is_some_and(|v| !v.is_null()))
            {
                anyhow::bail!(
                    "'check_all' verifies the whole document and takes no '{key}'; use \
                     action='check' for one section or item"
                );
            }
            let reviewer = arguments
                .get("reviewer")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let notes = arguments
                .get("notes")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let sections = doc.sections.clone();

            let v = verification_mut(&mut doc, doc_id)?;
            for item in v.items.iter_mut() {
                let section_hash = item.fragment_seq.and_then(|seq| {
                    sections
                        .iter()
                        .find(|s| s.seq == seq)
                        .and_then(|s| s.content_hash.clone())
                });
                item.status = "verified".to_string();
                item.verified_at = Some(now.clone());
                if reviewer.is_some() {
                    item.reviewer = reviewer.clone();
                }
                if let Some(notes) = &notes {
                    item.notes = notes.clone();
                }
                item.content_hash_at_verify = section_hash;

                // v2: check_all also verifies every sub_item (spec §7.2) —
                // except on a layer document, where a sub_item's `status`
                // would be read back as `approval` (t-vfix.1, see above).
                if layer_doc {
                    continue;
                }
                for sub in item.sub_items.iter_mut() {
                    sub.status = "verified".to_string();
                    sub.verified_at = Some(now.clone());
                    if reviewer.is_some() {
                        sub.reviewer = reviewer.clone();
                    }
                }
            }
            v.updated_at = now.clone();
            v.status = recompute_verification_status(&v.items);
        }
        "skip" => {
            // FR-806 (§4.1): fragment_seq is optional when sub_item_id is
            // given (see locate_item_for_sub_item_action).
            let fragment_seq = optional_fragment_seq(arguments)?;
            let (sub_item_id, sub_item_index) = sub_item_address(arguments)?;

            let v = verification_mut(&mut doc, doc_id)?;
            let item =
                locate_item_for_sub_item_action(v, fragment_seq, sub_item_id.as_deref(), doc_id)?;
            if sub_item_id.is_some() || sub_item_index.is_some() {
                let (sub, warning) = find_sub_item_mut_by_id(
                    item,
                    sub_item_id.as_deref(),
                    sub_item_index,
                    fragment_seq,
                    doc_id,
                )?;
                if let Some(w) = warning {
                    warnings.push(w);
                }
                sub.status = "skipped".to_string();
            } else {
                item.status = "skipped".to_string();
            }
            v.updated_at = now.clone();
            v.status = recompute_verification_status(&v.items);
        }
        "add_item" => {
            let doc_slug = doc.slug.clone();
            let v = verification_mut(&mut doc, doc_id)?;
            match optional_fragment_seq(arguments)? {
                None => {
                    // Freeform top-level item (spec §7.2): fragment_seq
                    // omitted/null, label required.
                    let label = arguments
                        .get("label")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "'label' is required for add_item when 'fragment_seq' is omitted"
                            )
                        })?
                        .to_string();
                    let category = arguments
                        .get("category")
                        .and_then(|v| v.as_str())
                        .unwrap_or("visual")
                        .to_string();
                    v.items.push(VerificationItem {
                        fragment_seq: None,
                        heading: label.clone(),
                        status: "pending".to_string(),
                        impl_refs: Vec::new(),
                        test_refs: Vec::new(),
                        reviewer: None,
                        verified_at: None,
                        notes: String::new(),
                        content_hash_at_verify: None,
                        category,
                        sub_items: Vec::new(),
                        label: Some(label),
                    });
                }
                Some(seq) => {
                    // Sub-item on an existing section item (spec §7.2):
                    // fragment_seq given, description required.
                    let fragment_seq = seq;
                    let description = arguments
                        .get("description")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "'description' is required for add_item when 'fragment_seq' is given"
                            )
                        })?
                        .to_string();
                    let category = arguments
                        .get("category")
                        .and_then(|v| v.as_str())
                        .unwrap_or("requirement")
                        .to_string();

                    // Requirements-traceability P0 §2.3 (t300.3): a brand
                    // new SubItem never has a stable_id yet, so mint one —
                    // unless its description fuzzy-matches an existing
                    // SubItem elsewhere in the matrix, in which case it
                    // re-links to that SubItem's (immutable) stable_id
                    // instead of minting a fresh one (§2.3 "再マッチング").
                    let existing_ids = collect_stable_ids(v);
                    let reused_id = find_fuzzy_match_stable_id(v, &description);
                    let (stable_id, warning) = match reused_id {
                        Some(id) => (id, None),
                        None => {
                            let heading = v
                                .items
                                .iter()
                                .find(|i| i.fragment_seq == Some(fragment_seq))
                                .map(|i| i.heading.clone())
                                .unwrap_or_default();
                            let (id, warning) =
                                derive_stable_id(&doc_slug, &heading, &description, &existing_ids);
                            (id, warning)
                        }
                    };
                    if let Some(w) = warning {
                        warnings.push(w);
                    }

                    // M0-b (wiki/220-vmodel-integration-design.md §4.2,
                    // FR-105): `existing_ids`/`derive_stable_id` above only
                    // guard against a collision *within this document* — a
                    // hand-authored or independently-imported `stable_id` in
                    // a different document is invisible to that check. Warn
                    // (never refuse) when the id this call is about to
                    // assign already exists elsewhere, so the ambiguity is
                    // visible before `resolve_stable_ids_in` later refuses
                    // to link either copy.
                    if let Some(w) = cross_document_collision_warning(handoff, doc_id, &stable_id)?
                    {
                        warnings.push(w);
                    }

                    let item = find_item_mut(v, fragment_seq, doc_id)?;
                    let index = item.sub_items.len();
                    item.sub_items.push(SubItem {
                        index,
                        description,
                        category,
                        stable_id: Some(stable_id),
                        ..Default::default()
                    });
                }
            }
            v.updated_at = now.clone();
            v.status = recompute_verification_status(&v.items);
        }
        "sync" if doc.layer.is_some() => {
            // wiki/220 §2.4: on a layer document, `doc_verify(sync)`
            // delegates entirely to the layer sync instead of the plain
            // per-section rebuild below (which knows nothing about body
            // items/stable_ids).
            //
            // t-vfix.1: it goes through the same [`sync_layer_items_local`]
            // every other entry point (`doc_save`, `doc_update_section`, the
            // trace read/write paths) uses, so the automatic approval
            // rollback (a changed `def_hash` resets review/approved to
            // draft), the `[assignees]` roster check, `body_raw_hash` /
            // `layer_sync_stamp` bookkeeping and requirement add/remove
            // diagnostics cannot drift from `doc_save`. `structural_change =
            // true` bypasses the `body_raw_hash` short-circuit: an explicit
            // sync always re-materializes (it is the documented way to pick up
            // a project-level `[trace]` config change).
            let body = read_doc_body(handoff, &doc.slug)?.unwrap_or_default();
            let mut def_changed = SyncChanges::default();
            if let Some(local) =
                sync_layer_items_local(handoff, &mut doc, &body, &now, true, &mut warnings)
            {
                warnings.extend(plain_requirement_messages(&local.requirement_warnings));
                // §2.5 step 4 / R-05 (M2-04): cross-document baseline
                // resolution, same as `sync_layer_items_if_needed_reporting`.
                if !local.pending.is_empty() {
                    match read_all_docs(handoff) {
                        Ok(corpus) => {
                            if let Err(e) = resolve_pending_cross_doc_baselines(
                                handoff,
                                &mut doc,
                                &local.pending,
                                &local.registry,
                                &local.config_id_prefixes,
                                &corpus,
                            ) {
                                warnings.push(format!(
                                    "failed to resolve {} cross-document link baseline(s): {e:#}",
                                    local.pending.len()
                                ));
                            }
                        }
                        Err(e) => warnings.push(format!(
                            "failed to resolve {} cross-document link baseline(s): {e:#}",
                            local.pending.len()
                        )),
                    }
                }
                def_changed = local.changes();
            }

            // t373 (wiki/220 §4.2, FR-105): write `doc` first so the
            // `DocSet::load` inside `refresh_after_layer_sync` sees this
            // sync's own freshly-parsed stable_ids, then let it also refresh
            // `_requirements_summary.json` from that same load (DocSet loaded
            // once), instead of paying a second corpus load via the generic
            // `SUMMARY_REFRESH_ACTIONS` path below.
            write_doc(handoff, &doc)?;
            // M2-06 (§4.11): `doc_verify(sync)` is not one of the table row's
            // named callers of `suspect_introduced` (only `doc_save`/
            // `doc_update_section` are) — the summary itself is discarded
            // rather than added to this action's response.
            let _ = refresh_after_layer_sync(
                handoff,
                &doc.id,
                &def_changed,
                &mut warnings,
                &mut CallDocs::new(handoff),
            )?;
            layer_sync_already_refreshed = true;
        }
        "sync" => {
            let sections = doc.sections.clone();
            let v = verification_mut(&mut doc, doc_id)?;
            let current_seqs: std::collections::HashSet<usize> =
                sections.iter().map(|s| s.seq).collect();
            // Freeform items (fragment_seq=None, v2) are never section-tied,
            // so `sync` always keeps them — only section-tied items whose
            // seq no longer exists are dropped.
            v.items.retain(|i| match i.fragment_seq {
                Some(seq) => current_seqs.contains(&seq),
                None => true,
            });
            let existing_seqs: std::collections::HashSet<usize> =
                v.items.iter().filter_map(|i| i.fragment_seq).collect();
            for s in &sections {
                if !existing_seqs.contains(&s.seq) {
                    v.items.push(VerificationItem {
                        fragment_seq: Some(s.seq),
                        heading: s.heading.clone(),
                        status: "pending".to_string(),
                        impl_refs: Vec::new(),
                        test_refs: Vec::new(),
                        reviewer: None,
                        verified_at: None,
                        notes: String::new(),
                        content_hash_at_verify: None,
                        category: "section".to_string(),
                        sub_items: Vec::new(),
                        label: None,
                    });
                }
            }
            // Sort section-tied items by seq; freeform items (None) sort
            // last, in their prior relative order (stable sort).
            v.items.sort_by_key(|i| (i.fragment_seq.is_none(), i.fragment_seq));
            v.updated_at = now.clone();
            v.status = recompute_verification_status(&v.items);
        }
        "set_refs" => {
            // FR-806 (§4.1): fragment_seq is optional when sub_item_id is
            // given (see locate_item_for_sub_item_action).
            let fragment_seq = optional_fragment_seq(arguments)?;
            let ref_root = code_hash::project_root(handoff);
            let impl_refs = arguments
                .get("impl_refs")
                .map(|v| code_refs_from_value(ref_root, v));
            let test_refs = arguments
                .get("test_refs")
                .map(|v| code_refs_from_value(ref_root, v));
            let (sub_item_id, sub_item_index) = sub_item_address(arguments)?;

            let v = verification_mut(&mut doc, doc_id)?;
            let item =
                locate_item_for_sub_item_action(v, fragment_seq, sub_item_id.as_deref(), doc_id)?;
            if sub_item_id.is_some() || sub_item_index.is_some() {
                let (sub, warning) = find_sub_item_mut_by_id(
                    item,
                    sub_item_id.as_deref(),
                    sub_item_index,
                    fragment_seq,
                    doc_id,
                )?;
                if let Some(w) = warning {
                    warnings.push(w);
                }
                if let Some(impl_refs) = impl_refs {
                    sub.impl_refs = impl_refs;
                }
                if let Some(test_refs) = test_refs {
                    sub.test_refs = test_refs;
                }
            } else {
                if let Some(impl_refs) = impl_refs {
                    item.impl_refs = impl_refs;
                }
                if let Some(test_refs) = test_refs {
                    item.test_refs = test_refs;
                }
            }
            v.updated_at = now.clone();
            v.status = recompute_verification_status(&v.items);
        }
        "set_dev_stage" => {
            // FR-806 (§4.1): fragment_seq is optional when sub_item_id is
            // given (see locate_item_for_sub_item_action).
            let fragment_seq = optional_fragment_seq(arguments)?;
            let dev_stage = arguments
                .get("dev_stage")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("'dev_stage' is required for set_dev_stage"))?;
            if !VALID_DEV_STAGES.contains(&dev_stage) {
                anyhow::bail!(
                    "Invalid dev_stage '{dev_stage}'; expected one of {VALID_DEV_STAGES:?}"
                );
            }
            let (sub_item_id, sub_item_index) = sub_item_address(arguments)?;
            if sub_item_id.is_none() && sub_item_index.is_none() {
                anyhow::bail!(
                    "set_dev_stage requires 'sub_item_id' or 'sub_item_index'; dev_stage is a SubItem-only field"
                );
            }

            let v = verification_mut(&mut doc, doc_id)?;
            let item =
                locate_item_for_sub_item_action(v, fragment_seq, sub_item_id.as_deref(), doc_id)?;
            let (sub, warning) = find_sub_item_mut_by_id(
                item,
                sub_item_id.as_deref(),
                sub_item_index,
                fragment_seq,
                doc_id,
            )?;
            if let Some(w) = warning {
                warnings.push(w);
            }
            sub.dev_stage = Some(dev_stage.to_string());
            v.updated_at = now.clone();
            v.status = recompute_verification_status(&v.items);
        }
        "set_priority" => {
            // FR-806 (§4.1): fragment_seq is optional when sub_item_id is
            // given (see locate_item_for_sub_item_action).
            let fragment_seq = optional_fragment_seq(arguments)?;
            let priority = arguments.get("priority").ok_or_else(|| {
                anyhow::anyhow!("'priority' is required for set_priority (null clears it)")
            })?;
            let priority = priority_update(priority).map_err(|rejected| {
                anyhow::anyhow!(
                    "Invalid priority {rejected}; expected one of {VALID_PRIORITIES:?} or null"
                )
            })?;
            let (sub_item_id, sub_item_index) = sub_item_address(arguments)?;
            if sub_item_id.is_none() && sub_item_index.is_none() {
                anyhow::bail!(
                    "set_priority requires 'sub_item_id' or 'sub_item_index'; priority is a SubItem-only field"
                );
            }

            let v = verification_mut(&mut doc, doc_id)?;
            let item =
                locate_item_for_sub_item_action(v, fragment_seq, sub_item_id.as_deref(), doc_id)?;
            let (sub, warning) = find_sub_item_mut_by_id(
                item,
                sub_item_id.as_deref(),
                sub_item_index,
                fragment_seq,
                doc_id,
            )?;
            if let Some(w) = warning {
                warnings.push(w);
            }
            sub.priority = priority;
            v.updated_at = now.clone();
            v.status = recompute_verification_status(&v.items);
        }
        "backfill_stable_ids" => {
            let doc_slug = doc.slug.clone();
            let v = verification_mut(&mut doc, doc_id)?;
            let mut existing_ids = collect_stable_ids(v);
            let mut backfilled = 0u64;

            for item in v.items.iter_mut() {
                let heading = item.heading.clone();
                for sub in item.sub_items.iter_mut() {
                    if sub.stable_id.is_some() {
                        continue;
                    }
                    let (id, warning) =
                        derive_stable_id(&doc_slug, &heading, &sub.description, &existing_ids);
                    if let Some(w) = warning {
                        warnings.push(w);
                    }
                    existing_ids.insert(id.clone());
                    sub.stable_id = Some(id);
                    backfilled += 1;
                }
            }
            v.updated_at = now.clone();
            v.status = recompute_verification_status(&v.items);

            write_doc(handoff, &doc)?;
            let all_docs = read_all_docs(handoff)?;
            write_requirements_summary(handoff, &all_docs)?;

            let v = doc
                .verification
                .as_ref()
                .expect("verification was just set/mutated above");
            let counts = count_verification(&doc, v);
            return Ok(to_json(&json!({
                "doc_id": doc.id,
                "backfilled": backfilled,
                "verification_status": v.status,
                "checked": counts.checked,
                "skipped": counts.skipped,
                "pending": counts.pending,
                "total": counts.total,
                "stale": counts.stale,
                "warnings": warnings,
            })));
        }
        other => anyhow::bail!(
            "Unknown action '{other}'; expected one of generate, check, check_all, skip, uncheck, sync, set_refs, set_dev_stage, set_priority, add_item, backfill_stable_ids, suggest_refs"
        ),
    }

    // t373: the layer "sync" arm above already wrote `doc` and refreshed the
    // summary itself (via `refresh_after_layer_sync`, off a single `DocSet`
    // load) so it can also run the cross-document collision check — skip
    // both here to avoid writing `doc` twice and loading the corpus twice
    // for that one action.
    if !layer_sync_already_refreshed && !unchanged {
        write_doc(handoff, &doc)?;
    }

    // Requirements-traceability integration-reform §3.2: refresh the
    // VSCode-extension-facing `_requirements_summary.json` cache after any
    // action that can change requirement (SubItem) progress or composition.
    // `add_item` is included here — a new SubItem changes `total`'s
    // composition and the extension's Requirements Explorer should reflect
    // it immediately. This does not double the cost for `req_import`'s bulk
    // path: that handler calls `add_item`'s underlying mutation directly
    // (not through this action dispatch) and refreshes the summary itself
    // exactly once after the whole batch. `backfill_stable_ids` (§3.3) is
    // not listed here — it early-returns above with its own write +
    // summary refresh, since its response shape (a `backfilled` count)
    // differs from every other action's mutation-count summary. `link_task`
    // (M2-15, wiki/260 §4.8) was removed at the M3 release (wiki/270
    // §4.8) — see `handoff_update_task(task.requirement_ids)` instead.
    const SUMMARY_REFRESH_ACTIONS: [&str; 10] = [
        "generate",
        "check",
        "check_all",
        "skip",
        "uncheck",
        "sync",
        "set_refs",
        "set_dev_stage",
        "set_priority",
        "add_item",
    ];
    if SUMMARY_REFRESH_ACTIONS.contains(&action) && !layer_sync_already_refreshed && !unchanged {
        let all_docs = read_all_docs(handoff)?;
        write_requirements_summary(handoff, &all_docs)?;
    }

    let v = doc
        .verification
        .as_ref()
        .expect("verification was just set/mutated above");
    let counts = count_verification(&doc, v);

    Ok(to_json(&json!({
        "doc_id": doc.id,
        "verification_status": v.status,
        "checked": counts.checked,
        "skipped": counts.skipped,
        "pending": counts.pending,
        "total": counts.total,
        "stale": counts.stale,
        "warnings": warnings,
    })))
}

/// Returns a section or freeform item to `pending`; `false` when it already is.
/// Its SubItems are addressed separately and are left as they are.
fn uncheck_item(item: &mut VerificationItem) -> bool {
    if item.status == "pending" {
        return false;
    }
    item.status = "pending".to_string();
    item.verified_at = None;
    item.reviewer = None;
    item.content_hash_at_verify = None;
    true
}

/// `uncheck`'s `label`, which addresses a freeform item (no section number).
/// It excludes the other addressing arguments rather than being ignored.
fn freeform_label(arguments: &Value) -> Result<Option<&str>> {
    let Some(value) = arguments.get("label") else {
        return Ok(None);
    };
    let label = value
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("'label' must be a string (got {value})"))?;
    if ["fragment_seq", "sub_item_id", "sub_item_index"]
        .iter()
        .any(|key| arguments.get(key).is_some())
    {
        anyhow::bail!(
            "'label' addresses a freeform item and cannot be combined with 'fragment_seq', \
             'sub_item_id' or 'sub_item_index'"
        );
    }
    Ok(Some(label))
}

/// The SubItem a call names, by stable_id and by position. A value of another
/// type is an error: read as absent it would widen the action from one item
/// to its whole section.
fn sub_item_address(arguments: &Value) -> Result<(Option<String>, Option<usize>)> {
    let id = match arguments.get("sub_item_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(id.clone()),
        Some(other) => anyhow::bail!("'sub_item_id' must be a string (got {other})"),
    };
    Ok((id, optional_index(arguments, "sub_item_index")?))
}

/// The one section a call names, if it names any.
fn optional_fragment_seq(arguments: &Value) -> Result<Option<usize>> {
    optional_index(arguments, "fragment_seq")
}

fn optional_index(arguments: &Value, key: &str) -> Result<Option<usize>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| {
                anyhow::anyhow!("'{key}' must be one non-negative integer (got {value})")
            }),
    }
}

/// The sections a `check`/`uncheck` call addresses: one `None` when only
/// `sub_item_id` is given (FR-806: the SubItem is found by stable_id),
/// otherwise the required `fragment_seq` (a single seq or a batch).
fn addressed_fragment_seqs(
    arguments: &Value,
    sub_item_id: Option<&str>,
) -> Result<Vec<Option<usize>>> {
    if arguments.get("fragment_seq").is_none_or(Value::is_null) && sub_item_id.is_some() {
        return Ok(vec![None]);
    }
    Ok(required_fragment_seqs(arguments)?
        .into_iter()
        .map(Some)
        .collect())
}

/// A `priority` argument: `null` clears a SubItem's priority, P0-P3 sets it.
/// The error carries the rejected value. An absent key is the caller's concern.
pub(crate) fn priority_update(value: &Value) -> std::result::Result<Option<String>, &Value> {
    match value {
        Value::Null => Ok(None),
        Value::String(p) if VALID_PRIORITIES.contains(&p.as_str()) => Ok(Some(p.clone())),
        other => Err(other),
    }
}

fn required_fragment_seq(arguments: &Value) -> Result<usize> {
    arguments
        .get("fragment_seq")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .ok_or_else(|| anyhow::anyhow!("'fragment_seq' is required for this action"))
}

/// Like `required_fragment_seq`, but accepts `fragment_seq` as either a
/// single number (backward compat) or an array of numbers (batch `check`).
fn required_fragment_seqs(arguments: &Value) -> Result<Vec<usize>> {
    match arguments.get("fragment_seq") {
        Some(Value::Array(arr)) => {
            let seqs = arr
                .iter()
                .map(|v| v.as_u64().map(|n| n as usize))
                .collect::<Option<Vec<usize>>>()
                .ok_or_else(|| {
                    anyhow::anyhow!("'fragment_seq' must contain only non-negative integers")
                })?;
            if seqs.is_empty() {
                anyhow::bail!("'fragment_seq' array must contain at least one section seq");
            }
            Ok(seqs)
        }
        _ => required_fragment_seq(arguments).map(|seq| vec![seq]),
    }
}

fn verification_mut<'a>(doc: &'a mut DocMetadata, doc_id: &str) -> Result<&'a mut Verification> {
    doc.verification.as_mut().ok_or_else(|| {
        anyhow::anyhow!(
            "No verification matrix exists for document {doc_id}; use action='generate' first"
        )
    })
}

/// Locates the `SubItem` a [`ResolvedSubItem`] points to (FR-806 §4.1).
/// Section-tied SubItems (`fragment_seq: Some`) are found directly via
/// their known `(fragment_seq, sub_item_index)` position — same O(1) lookup
/// as before this task. Freeform SubItems (`fragment_seq: None`) have no
/// section to index by, so they are instead resolved by scanning every
/// item's `sub_items` for a matching `stable_id` — this is what lets
/// `link_requirements_to_task` / `unlink_requirements_from_task` /
/// `propagate_dev_stage_for_task` operate on freeform SubItems at all (they
/// used to assume every resolved SubItem had `Some(fragment_seq)`).
fn resolved_sub_item_mut<'a>(
    v: &'a mut Verification,
    r: &ResolvedSubItem,
    doc_id: &str,
) -> Result<&'a mut SubItem> {
    match r.fragment_seq {
        Some(seq) => {
            let item = find_item_mut(v, seq, doc_id)?;
            find_sub_item_mut(item, r.sub_item_index, seq, doc_id)
        }
        None => v
            .items
            .iter_mut()
            .flat_map(|i| i.sub_items.iter_mut())
            .find(|s| s.stable_id.as_deref() == Some(r.stable_id.as_str()))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "No freeform sub_item with stable_id={:?} in document {doc_id}",
                    r.stable_id
                )
            }),
    }
}

/// Locates the `VerificationItem` that owns a `handoff_doc_verify` action's
/// target sub_item (FR-806 §4.1): when `fragment_seq` is given, resolution
/// is unchanged from before this task (section-addressed, via
/// `find_item_mut`). When `fragment_seq` is omitted, it is only valid
/// together with `sub_item_id` — every item (including freeform ones,
/// `fragment_seq: None`) is scanned for a `SubItem` carrying that
/// `stable_id`, since there is no section to anchor a positional lookup
/// otherwise (`sub_item_index` alone can't identify *which* item's
/// `sub_items` array to index into without a `fragment_seq`).
fn locate_item_for_sub_item_action<'a>(
    v: &'a mut Verification,
    fragment_seq: Option<usize>,
    sub_item_id: Option<&str>,
    doc_id: &str,
) -> Result<&'a mut VerificationItem> {
    if let Some(seq) = fragment_seq {
        return find_item_mut(v, seq, doc_id);
    }
    let id = sub_item_id.ok_or_else(|| {
        anyhow::anyhow!(
            "'fragment_seq' is required unless 'sub_item_id' is given (to address a freeform sub_item)"
        )
    })?;
    v.items
        .iter_mut()
        .find(|i| {
            i.sub_items
                .iter()
                .any(|s| s.stable_id.as_deref() == Some(id))
        })
        .ok_or_else(|| anyhow::anyhow!("No sub_item with stable_id={id:?} in document {doc_id}"))
}

fn find_item_mut<'a>(
    v: &'a mut Verification,
    fragment_seq: usize,
    doc_id: &str,
) -> Result<&'a mut VerificationItem> {
    v.items
        .iter_mut()
        .find(|i| i.fragment_seq == Some(fragment_seq))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "No verification item at fragment_seq={fragment_seq} for document {doc_id}"
            )
        })
}

/// Requirements-traceability P0 (`.handoff/docs/_doc.req-traceability-mcp-plan.md`
/// §2.3, t300.3): derives a `SubItem::stable_id` the first time one is
/// assigned. Returns `(stable_id, warning)` — `warning` is `Some` only when
/// the derived id collided with `existing_ids` and a numeric suffix (`-2`,
/// `-3`, ...) had to be appended to disambiguate it.
///
/// Derivation (never re-run once a `stable_id` exists — callers are
/// responsible for that immutability check; this function always mints):
/// 1. Category prefix from `doc_slug`: `req-c(\d+)...` -> `C{n}` (zero-padded
///    as found, e.g. `req-c01-...` -> `C01`). No match -> the whole slug,
///    uppercased with `-`/`_` normalized to `-`.
/// 2. Requirement-id prefix in `description` (wiki/210-req-traceability-refinement.md
///    §M2): a leading known prefix (`FR`, `NFR`, `REQ`, `CR`, `TR`, `SR`,
///    `UC`, `TC`) + `-\d+` (e.g. `FR-001: USB CDC...` -> `FR-001`). When
///    present, the id is `{category}-{req_id}` (e.g. `C01-FR-001`) —
///    tried *before* the heading/description-number derivation below, since
///    a requirement-id prefix is a stronger signal than a bare leading
///    numeral. Only the known prefix list is recognized; a generic
///    `[A-Z]{1,5}-\d+` pattern is deliberately not used, since it would
///    false-positive on text like `A-1 pin header`.
/// 3. Heading number from `heading`: leading `#`s + optional whitespace,
///    then a leading `\d[\d.]*` run (e.g. `## 2.1 基板外形` -> `2.1`).
/// 4. Description number: a leading `\d[\d.]*` run in `description` (e.g.
///    `2.1.1 外形形状定義` -> `2.1.1`). When present, the id is
///    `{category}-{desc_num}` (the description's own number already
///    subsumes the heading number in practice — e.g. `2.1.1` under heading
///    `2.1`). When absent, the id is `{category}-{heading_num}-{desc_slug}`
///    where `desc_slug` is the description lowercased with every non
///    ASCII-alphanumeric run collapsed to a single `-` (leading/trailing
///    hyphens trimmed), truncated to `slugify`'s default max length.
/// 5. Collision: while the candidate is in `existing_ids`, append `-2`,
///    `-3`, ... and return a warning describing the collision.
pub(crate) fn derive_stable_id(
    doc_slug: &str,
    heading: &str,
    description: &str,
    existing_ids: &std::collections::HashSet<String>,
) -> (String, Option<String>) {
    let category = extract_category_prefix(doc_slug);

    let base = if let Some(req_id) = extract_requirement_id(description.trim()) {
        format!("{category}-{req_id}")
    } else {
        let heading_num = extract_leading_number(heading.trim_start_matches('#').trim());
        let desc_num = extract_leading_number(description.trim());
        match desc_num {
            Some(n) => format!("{category}-{n}"),
            None => {
                let slug = slugify(description, DEFAULT_SLUGIFY_MAX_LEN);
                match heading_num {
                    Some(h) if !slug.is_empty() => format!("{category}-{h}-{slug}"),
                    Some(h) => format!("{category}-{h}"),
                    None if !slug.is_empty() => format!("{category}-{slug}"),
                    None => category.clone(),
                }
            }
        }
    };

    if !existing_ids.contains(&base) {
        return (base, None);
    }

    let mut suffix = 2;
    loop {
        let candidate = format!("{base}-{suffix}");
        if !existing_ids.contains(&candidate) {
            let warning =
                format!("stable_id {base:?} already exists; assigned {candidate:?} instead");
            return (candidate, Some(warning));
        }
        suffix += 1;
    }
}

/// Extracts the `C{n}` category prefix from a `req-c{n}-...`-shaped slug
/// (e.g. `req-c01-board-setup` -> `C01`, preserving the digits as written).
/// Falls back to the whole slug, uppercased with `_`/`-` normalized to `-`,
/// when the `req-c<digits>` pattern isn't found.
fn extract_category_prefix(doc_slug: &str) -> String {
    let lower = doc_slug.to_lowercase();
    if let Some(rest) = lower.strip_prefix("req-c") {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return format!("C{digits}");
        }
    }
    doc_slug
        .to_uppercase()
        .chars()
        .map(|c| if c == '_' { '-' } else { c })
        .collect()
}

/// Known requirement-id prefixes recognized by `extract_requirement_id`
/// (wiki/210-req-traceability-refinement.md §M2). Intentionally a fixed
/// allow-list rather than a generic `[A-Z]{1,5}-\d+` pattern — a generic
/// pattern would false-positive on ordinary text like `A-1 pin header`.
const KNOWN_REQUIREMENT_ID_PREFIXES: &[&str] = &["FR", "NFR", "REQ", "CR", "TR", "SR", "UC", "TC"];

/// Extracts a leading `{PREFIX}-{digits}` requirement id from `text` (e.g.
/// `"FR-001: USB CDC..."` -> `Some("FR-001")`), where `PREFIX` is one of
/// `KNOWN_REQUIREMENT_ID_PREFIXES`, matched case-insensitively but returned
/// in the list's canonical (upper) case. Only the longest matching known
/// prefix immediately followed by `-` and one or more ASCII digits at the
/// very start of `text` counts — no match anywhere else in the text is
/// considered, so `"see FR-001"` does not match (avoids over-eager minting
/// from incidental references inside a longer description).
pub(crate) fn extract_requirement_id(text: &str) -> Option<String> {
    // Try longest prefixes first so e.g. `NFR-005` isn't mistakenly matched
    // as `FR` against `NFR-005` slicing from the wrong offset (in practice
    // prefixes are disjoint by spelling, but sorting by length keeps the
    // intent explicit and future-proofs additions like `FR`/`NFRX`).
    let mut prefixes: Vec<&str> = KNOWN_REQUIREMENT_ID_PREFIXES.to_vec();
    prefixes.sort_by_key(|p| std::cmp::Reverse(p.len()));

    let upper = text.to_uppercase();
    for prefix in prefixes {
        let Some(rest) = upper.strip_prefix(prefix) else {
            continue;
        };
        let Some(digits_part) = rest.strip_prefix('-') else {
            continue;
        };
        let digit_len = digits_part
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if digit_len == 0 {
            continue;
        }
        // `text` may be non-ASCII (e.g. Japanese) after the numeric run, but
        // the matched prefix+digits span is always pure ASCII, so byte
        // slicing on `text` at this offset is safe.
        let match_len = prefix.len() + 1 + digit_len;
        return Some(text[..match_len].to_uppercase());
    }
    None
}

/// Extracts a leading `\d[\d.]*` numeric run (e.g. `"2.1.1 外形"` -> `Some("2.1.1")`,
/// `"外形"` -> `None`). Trailing `.` on the run is trimmed (e.g. a heading
/// written as `"2.1."` yields `"2.1"`).
fn extract_leading_number(text: &str) -> Option<String> {
    let mut end = 0;
    for (i, c) in text.char_indices() {
        if c.is_ascii_digit() || c == '.' {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let num = text[..end].trim_end_matches('.');
    if num.is_empty() || !num.chars().next().unwrap().is_ascii_digit() {
        None
    } else {
        Some(num.to_string())
    }
}

/// Default `max_len` passed to `slugify` by `derive_stable_id` (wiki/210
/// §M2) — keeps minted `stable_id`s readable instead of embedding an entire
/// long description.
const DEFAULT_SLUGIFY_MAX_LEN: usize = 40;

/// Slugifies free text for use as a `stable_id` fallback suffix: lowercased,
/// every run of non-ASCII-alphanumeric characters collapsed to a single `-`,
/// leading/trailing hyphens trimmed, then truncated to at most `max_len`
/// characters at a word (hyphen) boundary — i.e. the last complete
/// hyphen-separated word that still fits is kept, rather than cutting
/// mid-word (wiki/210-req-traceability-refinement.md §M2). Non-ASCII text
/// (e.g. Japanese) has no ASCII-alphanumeric characters at all, so it
/// collapses to an empty string — callers fall back further (heading number
/// alone, or bare category).
fn slugify(text: &str, max_len: usize) -> String {
    let mut out = String::new();
    let mut last_was_hyphen = true; // suppress leading hyphen
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            last_was_hyphen = false;
        } else if !last_was_hyphen {
            out.push('-');
            last_was_hyphen = true;
        }
    }
    let out = out.trim_end_matches('-').to_string();

    if out.len() <= max_len {
        return out;
    }
    // Truncate to max_len bytes (slug is pure ASCII, so byte length ==
    // char length here), then trim back to the last complete word: drop any
    // trailing partial word after the last '-' within the truncated slice,
    // falling back to a hard byte truncation only if there's no '-' at all
    // within the limit (a single word longer than max_len).
    let truncated = &out[..max_len];
    match truncated.rfind('-') {
        Some(idx) => truncated[..idx].to_string(),
        None => truncated.to_string(),
    }
}

/// Normalizes description text for fuzzy comparison: trims whitespace,
/// drops trailing Japanese/ASCII punctuation (`。`, `.`, `、`, `,`), and
/// lowercases ASCII.
fn normalize_for_match(text: &str) -> String {
    text.trim()
        .trim_end_matches(['。', '.', '、', ',', '！', '!', '？', '?'])
        .to_lowercase()
}

/// Requirements-traceability P0 §2.3 (t300.3): a deliberately simple
/// "fuzzy" match — used by `sync`/`add_item` to decide whether a new
/// SubItem's description should re-link to an existing SubItem's
/// `stable_id` rather than mint a new one. Per the plan (§2.3 note:
/// "lexsim は避ける"), this is plain normalization + substring containment,
/// not edit-distance — sufficient for the common cases (identical text
/// modulo trailing punctuation, or one description being a superset of the
/// other, e.g. a heading-numbered description added in front of existing
/// free text).
pub(crate) fn descriptions_fuzzy_match(a: &str, b: &str) -> bool {
    let na = normalize_for_match(a);
    let nb = normalize_for_match(b);
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    na == nb || na.contains(&nb) || nb.contains(&na)
}

/// Collects every already-assigned `stable_id` across all `sub_items` in the
/// verification matrix (used as the collision set for `derive_stable_id`).
pub(crate) fn collect_stable_ids(v: &Verification) -> std::collections::HashSet<String> {
    v.items
        .iter()
        .flat_map(|i| i.sub_items.iter())
        .filter_map(|s| s.stable_id.clone())
        .collect()
}

/// Requirements-traceability P0 §2.3 (t300.3) "再マッチング": scans every
/// `sub_items` entry in the matrix for one whose description
/// `descriptions_fuzzy_match`es `description`, and returns its `stable_id`
/// so a newly observed SubItem with (near-)identical text re-links to the
/// existing requirement instead of minting a duplicate id. Returns `None`
/// when there is no match, or the match has no `stable_id` yet.
fn find_fuzzy_match_stable_id(v: &Verification, description: &str) -> Option<String> {
    v.items
        .iter()
        .flat_map(|i| i.sub_items.iter())
        .find(|s| descriptions_fuzzy_match(&s.description, description))
        .and_then(|s| s.stable_id.clone())
}

/// v2: finds a `SubItem` by `index` within `item.sub_items` (used by
/// `check`/`skip` when `sub_item_index` is given).
fn find_sub_item_mut<'a>(
    item: &'a mut VerificationItem,
    sub_index: usize,
    fragment_seq: usize,
    doc_id: &str,
) -> Result<&'a mut SubItem> {
    item.sub_items.get_mut(sub_index).ok_or_else(|| {
        anyhow::anyhow!(
            "No sub_item at index={sub_index} for fragment_seq={fragment_seq} on document {doc_id}"
        )
    })
}

/// Requirements-traceability P0 (`.handoff/docs/_doc.req-traceability-mcp-plan.md`
/// §2.5): finds a `SubItem` addressed primarily by its stable `sub_item_id`
/// (`SubItem::stable_id`), falling back to positional `sub_item_index` when
/// no id is given. When both are given and disagree, `sub_item_id` wins and
/// a warning describing the mismatch is returned alongside the match.
///
/// Wired into `check`/`skip` (this task). `set_refs`/`set_dev_stage`/
/// `set_priority` addressing is a follow-up task (t300.2).
///
/// `fragment_seq` is `Option<usize>` (FR-806 §4.1): `None` when the caller
/// addressed the item without one (only valid together with `sub_item_id` —
/// see `locate_item_for_sub_item_action`), used only to phrase error/warning
/// messages.
fn find_sub_item_mut_by_id<'a>(
    item: &'a mut VerificationItem,
    sub_item_id: Option<&str>,
    sub_item_index: Option<usize>,
    fragment_seq: Option<usize>,
    doc_id: &str,
) -> Result<(&'a mut SubItem, Option<String>)> {
    let fragment_desc = match fragment_seq {
        Some(seq) => format!("fragment_seq={seq}"),
        None => "no fragment_seq (freeform item)".to_string(),
    };
    match sub_item_id {
        Some(id) => {
            let by_index_matches = sub_item_index.is_some_and(|idx| {
                item.sub_items.get(idx).and_then(|s| s.stable_id.as_deref()) != Some(id)
            });
            let warning = by_index_matches.then(|| {
                format!(
                    "sub_item_id={id:?} and sub_item_index={:?} were both given and disagree; \
                     sub_item_id takes precedence for {fragment_desc} on document {doc_id}",
                    sub_item_index.unwrap()
                )
            });
            let sub = item
                .sub_items
                .iter_mut()
                .find(|s| s.stable_id.as_deref() == Some(id))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "No sub_item with stable_id={id:?} for {fragment_desc} on document {doc_id}"
                    )
                })?;
            Ok((sub, warning))
        }
        None => {
            let sub_index = sub_item_index.ok_or_else(|| {
                anyhow::anyhow!(
                    "Either 'sub_item_id' or 'sub_item_index' is required to address a sub_item"
                )
            })?;
            let fragment_seq = fragment_seq.ok_or_else(|| {
                anyhow::anyhow!(
                    "'fragment_seq' is required when addressing a sub_item by 'sub_item_index'"
                )
            })?;
            let sub = find_sub_item_mut(item, sub_index, fragment_seq, doc_id)?;
            Ok((sub, None))
        }
    }
}

/// `handoff_doc_repair_task_ids` — the explicit-repair entry point
/// ([`repair_task_ids_and_dev_stage`], t360.7, wiki/220 §2.5 / §4.3 r3). Every
/// live link-change path (`handoff_update_task(task.requirement_ids)`,
/// `handoff_doc_verify(action="link_task")`) and layer sync already keep
/// `SubItem.task_ids` in sync differentially as they run; this tool exists
/// for the case that state has drifted anyway (manual edits, a bug, a corpus
/// imported from elsewhere). Unlike `trace_report`'s self-repair it always
/// runs a full rescan, with no fingerprint gate (t360.42 B1): a caller
/// reaching for it wants a guaranteed rescan. `dry_run` (default `false`)
/// previews the changes without writing.
pub fn handle_doc_repair_task_ids(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    // Anything but a boolean is an error: falling back to `false` would turn a
    // mistyped preview into a real run.
    let dry_run = match arguments.get("dry_run") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(other) => anyhow::bail!("dry_run: must be a boolean, got {other}"),
    };
    if let Some(task_ids) = repair_task_id_argument(arguments)? {
        let mut repair = repair_dev_stage_of_tasks(&ctx.handoff_dir, &task_ids, dry_run)?;
        repair
            .changes
            .sort_by(|a, b| (&a.stable_id, &a.doc_slug).cmp(&(&b.stable_id, &b.doc_slug)));
        let docs: HashSet<&str> = repair.changes.iter().map(|c| c.doc_id.as_str()).collect();
        return Ok(to_json(&json!({
            "ran": true,
            "dry_run": dry_run,
            "sub_items_changed": 0,
            "docs_changed": docs.len(),
            "doc_task_ids_appended": 0,
            "dev_stage_changes": repair.changes,
            "warnings": repair.warnings,
        })));
    }
    let FullRebuildChanges {
        outcome,
        dev_stage,
        warnings,
    } = repair_task_ids_and_dev_stage(&ctx.handoff_dir, dry_run)?;
    Ok(to_json(&json!({
        "ran": outcome.ran,
        "dry_run": dry_run,
        "sub_items_changed": outcome.sub_items_changed,
        "docs_changed": outcome.docs_changed,
        "doc_task_ids_appended": outcome.doc_task_ids_appended,
        "dev_stage_changes": dev_stage,
        "warnings": warnings,
    })))
}

/// `handoff_doc_verify_status` — verification matrix summary + optional
/// per-item detail with stale detection (wiki/140-verification-matrix.md
/// §4.2).
pub fn handle_doc_verify_status(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let doc_id = arguments
        .get("doc_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'doc_id' is required"))?;
    let include_items = arguments
        .get("include_items")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let format = arguments
        .get("format")
        .and_then(|v| v.as_str())
        .unwrap_or("json");

    let doc = resolve_doc(handoff, doc_id)?
        .ok_or_else(|| anyhow::anyhow!("Document not found: {doc_id}"))?;

    let v = doc.verification.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "No verification matrix exists for document {doc_id}; use handoff_doc_verify(action='generate') first"
        )
    })?;

    let counts = count_verification(&doc, v);
    let percentage = if counts.total == 0 {
        0.0
    } else {
        (counts.checked + counts.skipped) as f64 / counts.total as f64 * 100.0
    };

    if format == "checklist" {
        return Ok(render_verification_checklist(&doc, v, &counts, percentage));
    }

    let mut out = json!({
        "doc_id": doc.id,
        "title": doc.title,
        "verification_status": v.status,
        "progress": {
            "checked": counts.checked,
            "skipped": counts.skipped,
            "pending": counts.pending,
            "total": counts.total,
            "stale": counts.stale,
            "percentage": percentage,
        },
    });

    if include_items {
        let items: Vec<Value> = v
            .items
            .iter()
            .map(|i| {
                let sub_items: Vec<Value> = i
                    .sub_items
                    .iter()
                    .map(|s| {
                        json!({
                            "index": s.index,
                            "description": s.description,
                            "status": s.status,
                            "reviewer": s.reviewer,
                            "verified_at": s.verified_at,
                            "notes": s.notes,
                            "category": s.category,
                            "stable_id": s.stable_id,
                            "priority": s.priority,
                            "dev_stage": s.dev_stage,
                            "impl_refs": s.impl_refs,
                            "test_refs": s.test_refs,
                            "task_ids": s.task_ids,
                            "depends_on": s.depends_on,
                        })
                    })
                    .collect();
                json!({
                    "fragment_seq": i.fragment_seq,
                    "heading": i.heading,
                    "status": i.status,
                    "stale": item_is_stale(&doc, i),
                    "impl_refs": i.impl_refs,
                    "test_refs": i.test_refs,
                    "reviewer": i.reviewer,
                    "verified_at": i.verified_at,
                    "notes": i.notes,
                    "category": i.category,
                    "sub_items": sub_items,
                    "label": i.label,
                })
            })
            .collect();
        out["items"] = json!(items);
    }

    Ok(to_json(&out))
}

/// Status icon + label used by the `format="checklist"` Markdown rendering
/// (spec §7.3): `✓ verified`, `⊘ skipped`, `○ pending`.
fn status_icon(status: &str) -> String {
    match status {
        "verified" => "✓ verified".to_string(),
        "skipped" => "⊘ skipped".to_string(),
        other => format!("○ {other}"),
    }
}

/// Renders a document's verification matrix as a Markdown checklist (v2,
/// wiki/140-verification-matrix.md §7.3): one `##` block per top-level item
/// (`§{seq} {heading}` for section-tied items, `— {label}` for freeform
/// items), with impl/test refs and a `- [x]`/`- [ ]` checkbox line per
/// sub_item.
fn render_verification_checklist(
    doc: &DocMetadata,
    v: &Verification,
    counts: &VerificationCounts,
    percentage: f64,
) -> String {
    use std::fmt::Write;

    let mut out = String::new();
    let _ = writeln!(out, "# Verification: {}", doc.title);
    let _ = writeln!(
        out,
        "Status: {} ({}/{}, {:.0}%)",
        v.status,
        counts.checked + counts.skipped,
        counts.total,
        percentage
    );
    out.push('\n');

    for item in &v.items {
        let icon = status_icon(&item.status);
        let stale_warning = if item_is_stale(doc, item) {
            " ⚠ stale"
        } else {
            ""
        };

        match item.fragment_seq {
            Some(seq) => {
                let _ = writeln!(out, "## §{seq} {} {icon}{stale_warning}", item.heading);
                if !item.impl_refs.is_empty() {
                    let refs: Vec<String> = item.impl_refs.iter().map(code_ref_display).collect();
                    let _ = writeln!(out, "- impl: {}", refs.join(", "));
                }
                if !item.test_refs.is_empty() {
                    let refs: Vec<String> = item.test_refs.iter().map(code_ref_display).collect();
                    let _ = writeln!(out, "- test: {}", refs.join(", "));
                }
            }
            None => {
                let label = item.label.as_deref().unwrap_or(&item.heading);
                let _ = writeln!(
                    out,
                    "## — {label} {icon}{stale_warning} [{}]",
                    item.category
                );
            }
        }

        for sub in &item.sub_items {
            let checkbox = if sub.status == "verified" { "x" } else { " " };
            match (&sub.reviewer, &sub.verified_at) {
                (Some(reviewer), Some(verified_at)) => {
                    let date = verified_at.split('T').next().unwrap_or(verified_at);
                    let _ = writeln!(
                        out,
                        "- [{checkbox}] {} (@{reviewer}, {date}) [{}]",
                        sub.description, sub.category
                    );
                }
                _ => {
                    let _ = writeln!(out, "- [{checkbox}] {} [{}]", sub.description, sub.category);
                }
            }
        }
        out.push('\n');
    }

    out
}

/// Renders a `CodeRef` for the checklist format: `path` optionally suffixed
/// with `:lines` and/or ` (label)`.
fn code_ref_display(r: &CodeRef) -> String {
    let mut s = r.path.clone();
    if let Some(lines) = &r.lines {
        s.push(':');
        s.push_str(lines);
    }
    if let Some(label) = &r.label {
        s.push_str(" (");
        s.push_str(label);
        s.push(')');
    }
    s
}

/// `handoff_doc_graph` — build a graph of every document in the project:
/// `nodes[]` (one per document, with optional verification progress),
/// `edges[]` (explicit parent_child/related links, plus implicit
/// shared_task/shared_scope links when `include_implicit=true`), and
/// `layers` (doc ids grouped by `doc_type`).
pub fn handle_doc_graph(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let include_implicit = arguments
        .get("include_implicit")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let include_verification = arguments
        .get("include_verification")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let docs = read_all_docs(handoff)?;

    let nodes: Vec<Value> = docs
        .iter()
        .map(|d| doc_graph_node_json(d, include_verification))
        .collect();

    let mut edges = doc_graph_explicit_edges(&docs);
    if include_implicit {
        edges.extend(doc_graph_implicit_edges(&docs));
    }

    let mut layers: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for d in &docs {
        layers
            .entry(d.doc_type.clone())
            .or_default()
            .push(d.id.clone());
    }

    Ok(to_json(&json!({
        "nodes": nodes,
        "edges": edges,
        "layers": layers,
    })))
}

/// Builds one `handoff_doc_graph` node: id/slug/title/doc_type/tags/task_ids
/// /section_count/updated_at, plus `verification_progress` when requested
/// (and the document has a verification matrix).
fn doc_graph_node_json(doc: &DocMetadata, include_verification: bool) -> Value {
    let mut node = json!({
        "id": doc.id,
        "slug": doc.slug,
        "title": doc.title,
        "doc_type": doc.doc_type,
        "tags": doc.tags,
        "task_ids": doc.task_ids,
        "section_count": doc.sections.len(),
        "updated_at": doc.updated_at,
    });
    if include_verification {
        if let Some(v) = &doc.verification {
            let total = v.items.len();
            let verified = v.items.iter().filter(|i| i.status == "verified").count();
            node["verification_progress"] = json!({ "total": total, "verified": verified });
        }
    }
    node
}

/// Explicit edges: `parent_id` (`type="parent_child"`, `direction="down"`,
/// from=parent to=child) and `related[]` (`type=<rel>`,
/// `direction="forward"`, from=this doc to=related target). Related entries
/// pointing at an id not present in `docs` are still emitted — the graph
/// consumer is expected to render dangling links, not silently drop them.
fn doc_graph_explicit_edges(docs: &[DocMetadata]) -> Vec<Value> {
    let mut edges = Vec::new();
    for d in docs {
        if let Some(parent_id) = &d.parent_id {
            edges.push(json!({
                "from": parent_id,
                "to": d.id,
                "type": "parent_child",
                "direction": "down",
            }));
        }
        for r in &d.related {
            edges.push(json!({
                "from": d.id,
                "to": r.id,
                "type": r.rel,
                "direction": "forward",
            }));
        }
    }
    edges
}

/// Implicit edges: `shared_task` (two documents sharing at least one
/// `task_ids` entry — `task_ids` on the edge lists every id shared, not just
/// the first) and `shared_scope` (two documents sharing at least one
/// `scope_paths` entry). Both are unordered/undirected pairs, emitted once
/// per pair (i<j) to avoid duplicating the same relationship in both
/// directions.
fn doc_graph_implicit_edges(docs: &[DocMetadata]) -> Vec<Value> {
    let mut edges = Vec::new();
    for i in 0..docs.len() {
        for j in (i + 1)..docs.len() {
            let a = &docs[i];
            let b = &docs[j];

            let shared_tasks: Vec<String> = a
                .task_ids
                .iter()
                .filter(|t| b.task_ids.contains(t))
                .cloned()
                .collect();
            if !shared_tasks.is_empty() {
                edges.push(json!({
                    "from": a.id,
                    "to": b.id,
                    "type": "shared_task",
                    "task_ids": shared_tasks,
                }));
            }

            let shares_scope = a.scope_paths.iter().any(|p| b.scope_paths.contains(p));
            if shares_scope {
                edges.push(json!({
                    "from": a.id,
                    "to": b.id,
                    "type": "shared_scope",
                }));
            }
        }
    }
    edges
}

/// One entry in a `handoff_doc_trace` `chain[]`/`branches[].docs[]`:
/// `{id, title, doc_type, rel}`. `rel` describes how this doc relates to the
/// previous entry in the chain ("parent", "child", or the `related[].rel`
/// value for a related-doc detour); `None` for the trace's starting doc.
fn doc_trace_item_json(doc: &DocMetadata, rel: Option<&str>) -> Value {
    json!({
        "id": doc.id,
        "title": doc.title,
        "doc_type": doc.doc_type,
        "rel": rel,
    })
}

/// Walks the child->parent chain starting at `doc` (exclusive — `doc` itself
/// is not included), ordered from the immediate parent up to the root.
/// `visited` prevents infinite loops on a cyclic `parent_id` graph; a doc
/// already visited (including `doc` itself) stops the walk rather than
/// erroring.
fn doc_trace_walk_up(
    handoff: &Path,
    doc: &DocMetadata,
    visited: &mut std::collections::HashSet<String>,
) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut current = doc.clone();
    while let Some(parent_id) = current.parent_id.clone() {
        if visited.contains(&parent_id) {
            break;
        }
        let Some(parent) = find_doc_by_id(handoff, &parent_id)? else {
            break;
        };
        visited.insert(parent.id.clone());
        out.push(doc_trace_item_json(&parent, Some("parent")));
        current = parent;
    }
    out.reverse();
    Ok(out)
}

/// Recursively walks parent->children (DFS) starting at `doc` (exclusive).
/// Returns the primary descendant chain (first child at each level) plus any
/// `branches` recorded for multi-child forks. `visited` prevents infinite
/// loops on a cyclic `children` graph.
fn doc_trace_walk_down(
    handoff: &Path,
    doc: &DocMetadata,
    visited: &mut std::collections::HashSet<String>,
    branches: &mut Vec<Value>,
) -> Result<Vec<Value>> {
    let mut children = Vec::new();
    for child_id in &doc.children {
        if visited.contains(child_id) {
            continue;
        }
        if let Some(child) = find_doc_by_id(handoff, child_id)? {
            children.push(child);
        }
    }

    if children.is_empty() {
        return Ok(Vec::new());
    }

    // Fork detection: more than one live (non-visited, resolvable) child at
    // this level. Every child's own sub-chain is recorded under `branches`;
    // the first child's sub-chain also becomes the primary continuation of
    // the returned chain, so a single-child level still reads as a plain
    // linear chain.
    let is_fork = children.len() > 1;
    let mut primary_chain = Vec::new();

    for (idx, child) in children.iter().enumerate() {
        if visited.contains(&child.id) {
            continue;
        }
        visited.insert(child.id.clone());
        let mut sub_chain = vec![doc_trace_item_json(child, Some("child"))];
        sub_chain.extend(doc_trace_walk_down(handoff, child, visited, branches)?);

        if is_fork {
            branches.push(json!({
                "fork_from": doc.id,
                "docs": sub_chain,
            }));
        }
        if idx == 0 {
            primary_chain = sub_chain;
        }
    }

    Ok(primary_chain)
}

/// Appends `related` (implements/references/etc.) detours for every document
/// already present in `chain` (by id), skipping any related id already
/// visited. Related docs are appended once, immediately, as a flat list — a
/// "detour" from the main chain rather than a further recursive expansion.
fn doc_trace_related_detours(
    handoff: &Path,
    chain_doc_ids: &[String],
    visited: &mut std::collections::HashSet<String>,
) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for doc_id in chain_doc_ids {
        let Some(doc) = find_doc_by_id(handoff, doc_id)? else {
            continue;
        };
        for r in &doc.related {
            if visited.contains(&r.id) {
                continue;
            }
            let Some(target) = find_doc_by_id(handoff, &r.id)? else {
                continue;
            };
            visited.insert(target.id.clone());
            out.push(doc_trace_item_json(&target, Some(&r.rel)));
        }
    }
    Ok(out)
}

/// `handoff_doc_trace` — trace a document's family-tree lineage: `up` (walk
/// child->parent), `down` (walk parent->children, DFS), or `both` (merge the
/// up chain + the target + the down chain). `related` docs encountered along
/// the primary chain are appended as detour entries. Multi-child forks in the
/// `down` direction are additionally reported in `branches[]`.
pub fn handle_doc_trace(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let doc_id = arguments
        .get("doc_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'doc_id' is required"))?;
    let direction = arguments
        .get("direction")
        .and_then(|v| v.as_str())
        .unwrap_or("both");

    let doc = resolve_doc(handoff, doc_id)?
        .ok_or_else(|| anyhow::anyhow!("Document not found: {doc_id}"))?;

    let mut visited: std::collections::HashSet<String> = std::collections::HashSet::new();
    visited.insert(doc.id.clone());

    let mut branches: Vec<Value> = Vec::new();
    let mut chain: Vec<Value> = Vec::new();

    if direction == "up" || direction == "both" {
        chain.extend(doc_trace_walk_up(handoff, &doc, &mut visited)?);
    }
    chain.push(doc_trace_item_json(&doc, None));
    if direction == "down" || direction == "both" {
        chain.extend(doc_trace_walk_down(
            handoff,
            &doc,
            &mut visited,
            &mut branches,
        )?);
    }

    let chain_doc_ids: Vec<String> = chain
        .iter()
        .filter_map(|v| v["id"].as_str().map(str::to_string))
        .collect();
    chain.extend(doc_trace_related_detours(
        handoff,
        &chain_doc_ids,
        &mut visited,
    )?);

    Ok(to_json(&json!({
        "chain": chain,
        "branches": branches,
    })))
}

fn doc_metadata_json(doc: &DocMetadata) -> Value {
    json!({
        "id": doc.id,
        "slug": doc.slug,
        "title": doc.title,
        "doc_type": doc.doc_type,
        "tags": doc.tags,
        "scope_paths": doc.scope_paths,
        "parent_id": doc.parent_id,
        "children": doc.children,
        "related": doc.related,
        "auto_inject": doc.auto_inject,
        "task_ids": doc.task_ids,
        "layer": doc.layer,
        "trace_profile": doc.trace_profile,
        "milestone": doc.milestone,
        "has_bom": doc.has_bom,
        "line_ending": doc.line_ending,
        "sections": doc.sections,
        "section_count": doc.sections.len(),
        "created_at": doc.created_at,
        "updated_at": doc.updated_at,
        "content_hash": doc.content_hash,
    })
}

/// Read a `&[String]` from a JSON string-array value (missing/non-array →
/// empty).
fn string_array_value(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn to_json(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

/// Review round 2 MAJOR fix: `validate_section_splice_range` must reject an
/// inconsistent `(body, byte_offset, byte_length)` combination with a clean
/// `Err` rather than let `handle_doc_update_section` panic on
/// `&body[..start]` / `&body[end..]` (non-char-boundary slice, likely with
/// JA text) or silently splice at the wrong offsets.
#[cfg(test)]
mod validate_section_splice_range_tests {
    use super::*;

    #[test]
    fn valid_range_on_ascii_body_succeeds() {
        let preamble = "Intro.\n\n";
        let section_body = "## Heading\nBody.\n";
        let body = format!("{preamble}{section_body}");
        let (start, end) =
            validate_section_splice_range(&body, preamble.len(), section_body.len(), "doc-1", 1)
                .unwrap();
        assert_eq!(&body[start..end], section_body);
    }

    #[test]
    fn valid_range_on_ja_body_succeeds() {
        // "前書き。\n\n" is 4 chars + 2 newlines = 4*3 + 2 = 14 bytes (each JA
        // char is 3 bytes in UTF-8); the `## 見出し` section starts right
        // after it.
        let preamble = "前書き。\n\n";
        let section_body = "## 見出し\n本文。\n";
        let body = format!("{preamble}{section_body}");
        let (start, end) =
            validate_section_splice_range(&body, preamble.len(), section_body.len(), "doc-1", 1)
                .unwrap();
        assert_eq!(&body[start..end], section_body);
    }

    #[test]
    fn end_beyond_body_len_is_a_clean_error_not_a_panic() {
        let body = "Short body.\n";
        let result = validate_section_splice_range(body, 0, body.len() + 100, "doc-1", 1);
        assert!(result.is_err(), "expected Err, got {result:?}");
    }

    #[test]
    fn non_char_boundary_start_is_a_clean_error_not_a_panic() {
        // "日" is a 3-byte UTF-8 char at offset 0 — offset 1 lands mid-char.
        let body = "日本語のテスト\n";
        let result = validate_section_splice_range(body, 1, 3, "doc-1", 1);
        assert!(
            result.is_err(),
            "non-char-boundary start must error, not panic: {result:?}"
        );
    }

    #[test]
    fn non_char_boundary_end_is_a_clean_error_not_a_panic() {
        let body = "日本語のテスト\n";
        // start=0 is a valid boundary, but byte_length=2 lands the end mid-char.
        let result = validate_section_splice_range(body, 0, 2, "doc-1", 1);
        assert!(
            result.is_err(),
            "non-char-boundary end must error, not panic: {result:?}"
        );
    }

    #[test]
    fn zero_length_range_at_end_of_body_is_valid() {
        // byte_offset == body.len(), byte_length == 0: an empty trailing
        // range. `start > end` can never actually occur from non-negative
        // (byte_offset, byte_length) since end = byte_offset + byte_length
        // is always >= start — the `end > body.len()` and char-boundary
        // checks above are what catch real metadata/body desync.
        let body = "Some body text.\n";
        let result = validate_section_splice_range(body, body.len(), 0, "doc-1", 1);
        assert!(result.is_ok(), "start == end == body.len() must be valid");
    }
}

#[cfg(test)]
mod graph_tests {
    use super::*;

    fn doc(id: &str, slug: &str, doc_type: &str) -> DocMetadata {
        DocMetadata::new(
            id.to_string(),
            slug.to_string(),
            format!("Title {id}"),
            doc_type.to_string(),
            "2026-07-12T00:00:00Z".to_string(),
        )
    }

    #[test]
    fn explicit_edges_include_parent_child_and_related() {
        let mut parent = doc("doc-1", "parent", "spec");
        let mut child = doc("doc-2", "child", "design");
        child.parent_id = Some("doc-1".to_string());
        parent.children = vec!["doc-2".to_string()];
        child.related.push(DocRelation {
            id: "doc-3".to_string(),
            rel: "implements".to_string(),
        });
        let other = doc("doc-3", "other", "note");

        let docs = vec![parent, child, other];
        let edges = doc_graph_explicit_edges(&docs);

        assert!(edges.iter().any(|e| e["type"] == "parent_child"
            && e["from"] == "doc-1"
            && e["to"] == "doc-2"
            && e["direction"] == "down"));
        assert!(edges.iter().any(|e| e["type"] == "implements"
            && e["from"] == "doc-2"
            && e["to"] == "doc-3"
            && e["direction"] == "forward"));
    }

    #[test]
    fn implicit_edges_detect_shared_task_ids() {
        let mut a = doc("doc-1", "a", "spec");
        let mut b = doc("doc-2", "b", "spec");
        a.task_ids = vec!["t-1".to_string(), "t-2".to_string()];
        b.task_ids = vec!["t-2".to_string(), "t-3".to_string()];
        let docs = vec![a, b];

        let edges = doc_graph_implicit_edges(&docs);
        let shared_task_edge = edges
            .iter()
            .find(|e| e["type"] == "shared_task")
            .expect("shared_task edge must be generated");
        assert_eq!(shared_task_edge["from"], "doc-1");
        assert_eq!(shared_task_edge["to"], "doc-2");
        assert_eq!(shared_task_edge["task_ids"], json!(["t-2"]));
    }

    #[test]
    fn implicit_edges_detect_shared_scope_paths() {
        let mut a = doc("doc-1", "a", "spec");
        let mut b = doc("doc-2", "b", "spec");
        a.scope_paths = vec!["src/mcp/".to_string()];
        b.scope_paths = vec!["src/mcp/".to_string(), "src/storage/".to_string()];
        let docs = vec![a, b];

        let edges = doc_graph_implicit_edges(&docs);
        assert!(edges
            .iter()
            .any(|e| e["type"] == "shared_scope" && e["from"] == "doc-1" && e["to"] == "doc-2"));
    }

    #[test]
    fn implicit_edges_absent_when_nothing_shared() {
        let a = doc("doc-1", "a", "spec");
        let b = doc("doc-2", "b", "spec");
        let docs = vec![a, b];

        let edges = doc_graph_implicit_edges(&docs);
        assert!(edges.is_empty());
    }

    #[test]
    fn graph_node_json_includes_verification_progress_when_requested() {
        let mut d = doc("doc-1", "a", "spec");
        d.verification = Some(Verification {
            status: "in_review".to_string(),
            created_at: "2026-07-12T00:00:00Z".to_string(),
            updated_at: "2026-07-12T00:00:00Z".to_string(),
            items: vec![
                VerificationItem {
                    fragment_seq: Some(0),
                    heading: String::new(),
                    status: "verified".to_string(),
                    impl_refs: Vec::new(),
                    test_refs: Vec::new(),
                    reviewer: None,
                    verified_at: None,
                    notes: String::new(),
                    content_hash_at_verify: None,
                    category: "section".to_string(),
                    sub_items: Vec::new(),
                    label: None,
                },
                VerificationItem {
                    fragment_seq: Some(1),
                    heading: "H".to_string(),
                    status: "pending".to_string(),
                    impl_refs: Vec::new(),
                    test_refs: Vec::new(),
                    reviewer: None,
                    verified_at: None,
                    notes: String::new(),
                    content_hash_at_verify: None,
                    category: "section".to_string(),
                    sub_items: Vec::new(),
                    label: None,
                },
            ],
        });

        let with_verification = doc_graph_node_json(&d, true);
        assert_eq!(
            with_verification["verification_progress"],
            json!({ "total": 2, "verified": 1 })
        );

        let without_verification = doc_graph_node_json(&d, false);
        assert!(without_verification.get("verification_progress").is_none());
    }

    #[test]
    fn graph_node_json_omits_verification_progress_when_no_matrix() {
        let d = doc("doc-1", "a", "spec");
        let node = doc_graph_node_json(&d, true);
        assert!(node.get("verification_progress").is_none());
    }
}

#[cfg(test)]
mod sub_item_lookup_tests {
    use super::*;

    fn item_with_subs() -> VerificationItem {
        VerificationItem {
            fragment_seq: Some(1),
            heading: "1. 課題".to_string(),
            status: "pending".to_string(),
            impl_refs: Vec::new(),
            test_refs: Vec::new(),
            reviewer: None,
            verified_at: None,
            notes: String::new(),
            content_hash_at_verify: None,
            category: "section".to_string(),
            sub_items: vec![
                SubItem {
                    index: 0,
                    description: "req A".to_string(),
                    stable_id: Some("C01-1.1".to_string()),
                    ..Default::default()
                },
                SubItem {
                    index: 1,
                    description: "req B".to_string(),
                    stable_id: Some("C01-1.2".to_string()),
                    ..Default::default()
                },
            ],
            label: None,
        }
    }

    #[test]
    fn finds_by_stable_id_when_given() {
        let mut item = item_with_subs();
        let (sub, warning) =
            find_sub_item_mut_by_id(&mut item, Some("C01-1.2"), None, Some(1), "doc-1").unwrap();
        assert_eq!(sub.description, "req B");
        assert!(warning.is_none());
    }

    #[test]
    fn falls_back_to_index_when_no_id_given() {
        let mut item = item_with_subs();
        let (sub, warning) =
            find_sub_item_mut_by_id(&mut item, None, Some(0), Some(1), "doc-1").unwrap();
        assert_eq!(sub.description, "req A");
        assert!(warning.is_none());
    }

    #[test]
    fn prefers_stable_id_and_warns_on_index_mismatch() {
        let mut item = item_with_subs();
        // sub_item_id points at "req B" (index 1) but sub_item_index says 0
        // ("req A") — sub_item_id must win, and a warning must be returned.
        let (sub, warning) =
            find_sub_item_mut_by_id(&mut item, Some("C01-1.2"), Some(0), Some(1), "doc-1").unwrap();
        assert_eq!(sub.description, "req B");
        assert!(warning.is_some(), "expected a mismatch warning");
    }

    #[test]
    fn no_warning_when_id_and_index_agree() {
        let mut item = item_with_subs();
        let (sub, warning) =
            find_sub_item_mut_by_id(&mut item, Some("C01-1.1"), Some(0), Some(1), "doc-1").unwrap();
        assert_eq!(sub.description, "req A");
        assert!(warning.is_none());
    }

    #[test]
    fn errors_when_stable_id_not_found() {
        let mut item = item_with_subs();
        let result = find_sub_item_mut_by_id(&mut item, Some("C01-9.9"), None, Some(1), "doc-1");
        assert!(result.is_err());
    }

    #[test]
    fn errors_when_neither_id_nor_index_given() {
        let mut item = item_with_subs();
        let result = find_sub_item_mut_by_id(&mut item, None, None, Some(1), "doc-1");
        assert!(result.is_err());
    }
}

/// Requirements-traceability P0 (`.handoff/docs/_doc.req-traceability-mcp-plan.md`
/// §2.3, t300.3): `derive_stable_id` unit tests — category-prefix extraction,
/// heading-number extraction, description slug fallback, and collision
/// suffixing.
#[cfg(test)]
mod stable_id_derivation_tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn extracts_category_prefix_from_req_c_slug() {
        let existing = HashSet::new();
        let (id, warning) = derive_stable_id(
            "req-c01-board-setup",
            "## 2.1 基板外形",
            "外形形状定義",
            &existing,
        );
        assert!(id.starts_with("C01-"), "expected C01- prefix, got {id:?}");
        assert!(warning.is_none());
    }

    #[test]
    fn falls_back_to_uppercased_slug_when_no_category_pattern() {
        let existing = HashSet::new();
        let (id, _) = derive_stable_id("misc-notes", "## 2.1 基板外形", "外形形状定義", &existing);
        assert!(
            id.starts_with("MISC-NOTES-"),
            "expected uppercased slug prefix, got {id:?}"
        );
    }

    #[test]
    fn extracts_heading_number_from_heading_text() {
        let existing = HashSet::new();
        let (id, _) = derive_stable_id(
            "req-c01-board-setup",
            "## 2.1 基板外形",
            "何らかの説明",
            &existing,
        );
        assert!(
            id.contains("2.1"),
            "expected heading number 2.1 in id, got {id:?}"
        );
    }

    #[test]
    fn extracts_description_number_when_present() {
        let existing = HashSet::new();
        let (id, _) = derive_stable_id(
            "req-c01-board-setup",
            "## 2.1 基板外形",
            "2.1.1 外形形状定義",
            &existing,
        );
        assert_eq!(id, "C01-2.1.1");
    }

    #[test]
    fn slugifies_description_when_no_number_extractable() {
        // Pure-Japanese description has no ASCII-alphanumeric characters to
        // slugify, so it falls back further to the heading number alone —
        // still deterministic and collision-checked.
        let existing = HashSet::new();
        let (id, _) = derive_stable_id(
            "req-c01-board-setup",
            "## 2.1 基板外形",
            "矩形外形",
            &existing,
        );
        assert_eq!(id, "C01-2.1");
    }

    #[test]
    fn slugifies_ascii_description_when_no_number_extractable() {
        let existing = HashSet::new();
        let (id, _) = derive_stable_id(
            "req-c01-board-setup",
            "## 2.1 基板外形",
            "Rectangular Outline!",
            &existing,
        );
        assert_eq!(id, "C01-2.1-rectangular-outline");
        assert!(!id.contains(' '));
        assert!(!id.contains("--"));
    }

    #[test]
    fn appends_suffix_and_warns_on_collision() {
        let mut existing = HashSet::new();
        existing.insert("C01-2.1.1".to_string());
        let (id, warning) = derive_stable_id(
            "req-c01-board-setup",
            "## 2.1 基板外形",
            "2.1.1 外形形状定義",
            &existing,
        );
        assert_eq!(id, "C01-2.1.1-2");
        assert!(warning.is_some(), "expected a collision warning");
    }

    #[test]
    fn appends_incrementing_suffix_on_repeated_collision() {
        let mut existing = HashSet::new();
        existing.insert("C01-2.1.1".to_string());
        existing.insert("C01-2.1.1-2".to_string());
        let (id, warning) = derive_stable_id(
            "req-c01-board-setup",
            "## 2.1 基板外形",
            "2.1.1 外形形状定義",
            &existing,
        );
        assert_eq!(id, "C01-2.1.1-3");
        assert!(warning.is_some());
    }

    #[test]
    fn no_warning_when_no_collision() {
        let existing = HashSet::new();
        let (_, warning) = derive_stable_id(
            "req-c01-board-setup",
            "## 2.1 基板外形",
            "2.1.1 外形形状定義",
            &existing,
        );
        assert!(warning.is_none());
    }
}

/// Requirements-traceability P0 §2.3, t300.3: fuzzy description matching
/// used by `sync`/`add_item` to re-link a new SubItem description to an
/// existing SubItem's `stable_id` instead of minting a fresh one.
#[cfg(test)]
mod fuzzy_match_tests {
    use super::*;

    #[test]
    fn exact_description_matches() {
        assert!(descriptions_fuzzy_match("外形形状定義", "外形形状定義"));
    }

    #[test]
    fn near_identical_descriptions_match_after_normalization() {
        // Trailing punctuation / whitespace differences should not defeat
        // the match — normalization strips them before comparing.
        assert!(descriptions_fuzzy_match(
            "形状=八面体であること",
            "形状=八面体であること。"
        ));
    }

    #[test]
    fn substring_containment_matches() {
        assert!(descriptions_fuzzy_match(
            "外形形状定義",
            "2.1.1 外形形状定義（矩形）"
        ));
    }

    #[test]
    fn unrelated_descriptions_do_not_match() {
        assert!(!descriptions_fuzzy_match(
            "外形形状定義",
            "電源電圧の許容範囲"
        ));
    }
}

#[cfg(test)]
mod requirements_summary_tests {
    use super::*;

    fn doc_with_items(id: &str, slug: &str, items: Vec<VerificationItem>) -> DocMetadata {
        let mut d = DocMetadata::new(
            id.to_string(),
            slug.to_string(),
            format!("Title {id}"),
            "spec".to_string(),
            "2026-09-20T00:00:00Z".to_string(),
        );
        d.verification = Some(Verification {
            status: "in_review".to_string(),
            created_at: "2026-09-20T00:00:00Z".to_string(),
            updated_at: "2026-09-20T00:00:00Z".to_string(),
            items,
        });
        d
    }

    fn section_item(sub_items: Vec<SubItem>) -> VerificationItem {
        VerificationItem {
            fragment_seq: Some(1),
            heading: "1. 要件".to_string(),
            status: "pending".to_string(),
            impl_refs: Vec::new(),
            test_refs: Vec::new(),
            reviewer: None,
            verified_at: None,
            notes: String::new(),
            content_hash_at_verify: None,
            category: "section".to_string(),
            sub_items,
            label: None,
        }
    }

    /// ISO 29119 (SPEC-VT-001): `method`/`environment` flow from the
    /// `SubItem` into the summary item and the serialized JSON; an item
    /// without them omits both keys (back-compat).
    #[test]
    fn summary_items_carry_method_and_environment() {
        let d = doc_with_items(
            "doc-1",
            "at-1",
            vec![section_item(vec![
                SubItem {
                    index: 0,
                    description: "with".to_string(),
                    stable_id: Some("AT-REQ-001-1".to_string()),
                    method: Some("manual".to_string()),
                    environment: Some("staging".to_string()),
                    ..Default::default()
                },
                SubItem {
                    index: 1,
                    description: "without".to_string(),
                    stable_id: Some("AT-REQ-001-2".to_string()),
                    ..Default::default()
                },
            ])],
        );
        let summary = aggregate_requirements(&[d]);
        assert_eq!(summary.items[0].method.as_deref(), Some("manual"));
        assert_eq!(summary.items[0].environment.as_deref(), Some("staging"));
        let j0 = serde_json::to_value(&summary.items[0]).unwrap();
        assert_eq!(j0["method"], "manual");
        assert_eq!(j0["environment"], "staging");
        let j1 = serde_json::to_value(&summary.items[1]).unwrap();
        assert!(j1.get("method").is_none());
        assert!(j1.get("environment").is_none());
    }

    #[test]
    fn empty_docs_yield_zero_total() {
        let summary = aggregate_requirements(&[]);
        assert_eq!(summary.total, 0);
        assert!(summary.by_status.is_empty());
        assert!(summary.by_priority.is_empty());
        assert!(summary.by_category.is_empty());
        assert_eq!(summary.coverage.impl_pct, 0.0);
    }

    /// t370.7: `aggregate_requirements_bench_metrics` (the `#[doc(hidden)]
    /// pub` wrapper `benches/docs_read.rs` calls, since it cannot see
    /// `pub(crate)` items across the crate boundary) must report the exact
    /// same `(total, items.len())` as calling `aggregate_requirements`
    /// directly — it is a pure delegation, not a reimplementation.
    #[test]
    fn aggregate_requirements_bench_metrics_matches_direct_call() {
        let d = doc_with_items(
            "doc-1",
            "req-1",
            vec![section_item(vec![
                SubItem {
                    index: 0,
                    description: "req A".to_string(),
                    stable_id: Some("REQ-001".to_string()),
                    ..Default::default()
                },
                SubItem {
                    index: 1,
                    description: "req B".to_string(),
                    stable_id: Some("REQ-002".to_string()),
                    ..Default::default()
                },
            ])],
        );
        let direct = aggregate_requirements(std::slice::from_ref(&d));
        let (total, items) = aggregate_requirements_bench_metrics(&[d]);
        assert_eq!(total, direct.total);
        assert_eq!(items, direct.items.len());
        assert_eq!((total, items), (2, 2));
    }

    #[test]
    fn doc_with_no_verification_matrix_contributes_nothing() {
        let d = DocMetadata::new(
            "doc-1".to_string(),
            "no-verify".to_string(),
            "Title".to_string(),
            "spec".to_string(),
            "2026-09-20T00:00:00Z".to_string(),
        );
        let summary = aggregate_requirements(&[d]);
        assert_eq!(summary.total, 0);
    }

    #[test]
    fn single_doc_aggregates_status_priority_category_and_coverage() {
        let subs = vec![
            SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                priority: Some("P0".to_string()),
                dev_stage: Some("implemented".to_string()),
                impl_refs: vec![CodeRef {
                    path: "src/a.rs".to_string(),
                    lines: None,
                    label: None,
                    content_hash: None,
                }],
                ..Default::default()
            },
            SubItem {
                index: 1,
                description: "req B".to_string(),
                stable_id: Some("C01-1.2".to_string()),
                priority: None,
                dev_stage: None,
                ..Default::default()
            },
            SubItem {
                index: 2,
                description: "req C".to_string(),
                stable_id: Some("C07-2.1".to_string()),
                priority: Some("P0".to_string()),
                dev_stage: Some("verified".to_string()),
                impl_refs: vec![CodeRef {
                    path: "src/c.rs".to_string(),
                    lines: None,
                    label: None,
                    content_hash: None,
                }],
                test_refs: vec![CodeRef {
                    path: "tests/c.rs".to_string(),
                    lines: None,
                    label: None,
                    content_hash: None,
                }],
                ..Default::default()
            },
        ];
        let doc = doc_with_items("doc-1", "req-c01", vec![section_item(subs)]);

        let summary = aggregate_requirements(&[doc]);

        assert_eq!(summary.total, 3);

        // by_status: dev_stage=None -> "not_started" fallback.
        assert_eq!(summary.by_status.get("implemented"), Some(&1));
        assert_eq!(summary.by_status.get("not_started"), Some(&1));
        assert_eq!(summary.by_status.get("verified"), Some(&1));

        // by_priority: priority=None -> "unset" fallback.
        let p0 = summary.by_priority.get("P0").expect("P0 bucket");
        assert_eq!(p0.total, 2);
        assert_eq!(p0.implemented, 2);
        assert_eq!(p0.tested, 1);
        assert_eq!(p0.verified, 1);
        let unset = summary.by_priority.get("unset").expect("unset bucket");
        assert_eq!(unset.total, 1);

        // by_category: extracted from stable_id prefix.
        let c01 = summary.by_category.get("C01").expect("C01 bucket");
        assert_eq!(c01.total, 2);
        assert_eq!(c01.implemented, 1);
        assert_eq!(c01.coverage_pct, 50.0);
        let c07 = summary.by_category.get("C07").expect("C07 bucket");
        assert_eq!(c07.total, 1);
        assert_eq!(c07.implemented, 1);
        assert_eq!(c07.coverage_pct, 100.0);

        // coverage: 2/3 impl, 1/3 test, 1/3 verified.
        assert!((summary.coverage.impl_pct - (2.0 / 3.0 * 100.0)).abs() < 1e-9);
        assert!((summary.coverage.test_pct - (1.0 / 3.0 * 100.0)).abs() < 1e-9);
        assert!((summary.coverage.verified_pct - (1.0 / 3.0 * 100.0)).abs() < 1e-9);
    }

    #[test]
    fn multiple_docs_aggregate_across_documents() {
        let doc_a = doc_with_items(
            "doc-a",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                priority: Some("P1".to_string()),
                dev_stage: Some("tested".to_string()),
                ..Default::default()
            }])],
        );
        let doc_b = doc_with_items(
            "doc-b",
            "req-c07",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req B".to_string(),
                stable_id: Some("C07-3.1".to_string()),
                priority: Some("P1".to_string()),
                dev_stage: Some("tested".to_string()),
                ..Default::default()
            }])],
        );

        let summary = aggregate_requirements(&[doc_a, doc_b]);

        assert_eq!(summary.total, 2);
        assert_eq!(summary.by_status.get("tested"), Some(&2));
        let p1 = summary.by_priority.get("P1").expect("P1 bucket");
        assert_eq!(p1.total, 2);
        assert_eq!(summary.by_category.len(), 2);
        assert_eq!(summary.by_category.get("C01").unwrap().total, 1);
        assert_eq!(summary.by_category.get("C07").unwrap().total, 1);
    }

    /// t377.3: a SubItem with no `stable_id` (`None`) or an empty string
    /// `stable_id` (`Some("")`) has nothing stable to key it on — it must
    /// be excluded from `summary.items` entirely (not just from `total`),
    /// matching `handle_doc_req_list`'s existing skip rule (that handler
    /// already skips `stable_id: None`; this covers `aggregate_requirements`
    /// plus the `Some("")` shape real aelm documents have 35 of).
    #[test]
    fn sub_items_with_no_stable_id_are_excluded_from_items_and_total() {
        let subs = vec![
            SubItem {
                index: 0,
                description: "real requirement".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                priority: Some("P0".to_string()),
                ..Default::default()
            },
            SubItem {
                index: 1,
                description: "no stable_id at all".to_string(),
                stable_id: None,
                priority: Some("P0".to_string()),
                ..Default::default()
            },
            SubItem {
                index: 2,
                description: "empty-string stable_id".to_string(),
                stable_id: Some("".to_string()),
                priority: Some("P0".to_string()),
                ..Default::default()
            },
        ];
        let doc = doc_with_items("doc-1", "req-c01", vec![section_item(subs)]);

        let summary = aggregate_requirements(&[doc]);

        assert_eq!(
            summary.total, 1,
            "only the SubItem with a real stable_id counts toward total"
        );
        assert_eq!(
            summary.items.len(),
            1,
            "SubItems without a stable_id must not appear in items at all"
        );
        assert_eq!(summary.items[0].stable_id, "C01-1.1");
        let p0 = summary.by_priority.get("P0").expect("P0 bucket");
        assert_eq!(
            p0.total, 1,
            "the empty/missing-stable_id items must not inflate by_priority either"
        );
    }

    #[test]
    fn write_requirements_summary_skips_file_when_no_requirements() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();

        write_requirements_summary(&handoff, &[]).unwrap();

        let path = docs_dir(&handoff).join("_requirements_summary.json");
        assert!(
            !path.exists(),
            "no requirements => no file should be written"
        );
    }

    #[test]
    fn write_requirements_summary_writes_file_when_requirements_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();

        let doc = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                ..Default::default()
            }])],
        );

        write_requirements_summary(&handoff, &[doc]).unwrap();

        let path = docs_dir(&handoff).join("_requirements_summary.json");
        assert!(path.exists());
        let content = std::fs::read_to_string(&path).unwrap();
        let parsed: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed["total"], 1);
        assert_eq!(parsed["by_status"]["not_started"], 1);
    }

    #[test]
    fn write_requirements_summary_gitignores_the_derived_file() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();
        let doc = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                ..Default::default()
            }])],
        );
        write_requirements_summary(&handoff, &[doc]).unwrap();
        let gitignore = std::fs::read_to_string(handoff.join(".gitignore")).unwrap();
        assert!(
            gitignore
                .lines()
                .any(|l| l == "/docs/_requirements_summary.json"),
            "{gitignore}"
        );
    }

    /// FR-905 (wiki/220 §4.3): "MCP は SubItem が 0 件になったとき summary
    /// ファイルを削除する（古い summary の残留防止）" — a prior call that
    /// wrote the cache while requirements existed must not leave a stale
    /// file behind once the last SubItem is gone (e.g. the owning document
    /// was deleted, or its matrix was synced down to nothing). Without this,
    /// a FileWatcher-based reader (the VSCode extension) would keep showing
    /// long-gone requirements.
    #[test]
    fn write_requirements_summary_deletes_stale_file_when_requirements_drop_to_zero() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();

        let doc = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                ..Default::default()
            }])],
        );
        write_requirements_summary(&handoff, &[doc]).unwrap();
        let path = docs_dir(&handoff).join("_requirements_summary.json");
        assert!(path.exists(), "precondition: summary file must exist");

        // The last SubItem is gone (doc deleted / matrix emptied) — the next
        // refresh call sees zero requirements and must remove the stale file.
        write_requirements_summary(&handoff, &[]).unwrap();

        assert!(
            !path.exists(),
            "stale _requirements_summary.json must be deleted once total requirements reaches 0"
        );
    }

    /// t360.42 N1 (M1 adversarial review, wiki/220 §4.3): the delete
    /// condition is "zero SubItems", not `total == 0` — `total` excludes
    /// `category == "check"` SubItems (t360.6), so a document that has only
    /// check-category items (e.g. mid-way through building out a layer's
    /// right-side verification items, before any requirement items exist
    /// yet) has `total == 0` while `items` is non-empty. The summary file
    /// must survive in that case, not be wrongly deleted out from under the
    /// VSCode extension.
    #[test]
    fn write_requirements_summary_keeps_file_when_only_check_category_items_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();

        let doc = doc_with_items(
            "doc-1",
            "req-check-only",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "UT-101 unit test".to_string(),
                stable_id: Some("UT-101".to_string()),
                category: "check".to_string(),
                ..Default::default()
            }])],
        );

        write_requirements_summary(&handoff, &[doc]).unwrap();

        let path = docs_dir(&handoff).join("_requirements_summary.json");
        assert!(
            path.exists(),
            "a check-only document (total == 0, items non-empty) must not have \
             its summary file deleted"
        );
        let content = std::fs::read_to_string(&path).unwrap();
        let parsed: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed["total"], 0, "check items are excluded from total");
        assert_eq!(
            parsed["items"].as_array().unwrap().len(),
            1,
            "the check item must still be listed in items"
        );
    }

    /// P-M4 (wiki/240-performance-design.md §4, wiki/220 §4.3 r3):
    /// `_requirements_summary.json` must be unformatted JSON (compact, no
    /// indentation) and must carry an `inputs` fingerprint alongside the
    /// pre-existing top-level fields — `total`/`by_status`/... must read
    /// back exactly as before (existing-field stability, checked by
    /// deserializing the written file rather than diffing raw text against a
    /// golden pretty-printed fixture).
    #[test]
    fn write_requirements_summary_is_compact_json_with_inputs_fingerprint() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();

        let doc = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                ..Default::default()
            }])],
        );
        write_doc(&handoff, &doc).unwrap();

        write_requirements_summary(&handoff, &[doc]).unwrap();

        let path = docs_dir(&handoff).join("_requirements_summary.json");
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(
            !content.contains('\n'),
            "expected unformatted (single-line) JSON, got: {content}"
        );
        let parsed: Value = serde_json::from_str(&content).unwrap();
        // Pre-existing fields must round-trip unchanged.
        assert_eq!(parsed["total"], 1);
        assert_eq!(parsed["by_status"]["not_started"], 1);
        assert_eq!(parsed["items"][0]["stable_id"], "C01-1.1");
        // New fingerprint field, per wiki/220 §4.3 r3.
        let inputs = &parsed["inputs"];
        assert!(inputs["docs_count"].as_u64().unwrap() >= 1);
        assert!(inputs["docs_max_mtime_ns"].as_u64().unwrap() > 0);
        assert_eq!(inputs["tasks_count"], 0);
        assert_eq!(inputs["tasks_max_mtime_ns"], 0);
        assert_eq!(inputs["runs_count"], 0);
        assert!(inputs["runs_max_id"].is_null());
    }

    /// t378.5 (M5): `_requirements_summary.json` must carry the same
    /// DIAG-R001 (layer-unset/no-matrix) diagnostic the `req_*` read tools
    /// (`doc_req_list`/`doc_req_status`) already surface in their own
    /// `warnings[]` — so a lightweight reader of the persisted file
    /// (handoff-vscode, or M4's `load_context` health summary) sees it
    /// without calling a tool itself.
    #[test]
    fn write_requirements_summary_carries_layer_unset_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();

        // One document with a real requirement (so `items` is non-empty and
        // the file actually gets written), plus one document with neither
        // `layer` nor `verification` set at all -- the DIAG-R001 condition.
        let doc_with_req = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                ..Default::default()
            }])],
        );
        let doc_unset = DocMetadata::new(
            "doc-2".to_string(),
            "doc-unset".to_string(),
            "Unset doc".to_string(),
            "note".to_string(),
            "2026-09-20T00:00:00Z".to_string(),
        );

        write_requirements_summary(&handoff, &[doc_with_req, doc_unset]).unwrap();

        let path = docs_dir(&handoff).join("_requirements_summary.json");
        let content = std::fs::read_to_string(&path).unwrap();
        let parsed: Value = serde_json::from_str(&content).unwrap();

        let warnings = parsed["warnings"]
            .as_array()
            .expect("expected a warnings array");
        let codes: Vec<&str> = warnings
            .iter()
            .filter_map(|w| w.get("code").and_then(|c| c.as_str()))
            .collect();
        assert!(
            codes.contains(&"DIAG-R001"),
            "expected DIAG-R001 (layer-unset/no-matrix), got: {codes:?}"
        );
    }

    /// Counterpart: a project where every document has either a `layer` or a
    /// verification matrix must not carry any DIAG-R0* warning.
    #[test]
    fn write_requirements_summary_has_no_warnings_when_every_doc_is_covered() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();

        let doc = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                ..Default::default()
            }])],
        );

        write_requirements_summary(&handoff, &[doc]).unwrap();

        let path = docs_dir(&handoff).join("_requirements_summary.json");
        let content = std::fs::read_to_string(&path).unwrap();
        let parsed: Value = serde_json::from_str(&content).unwrap();

        let warnings = parsed.get("warnings").and_then(|w| w.as_array());
        assert!(
            warnings.is_none_or(|w| w.is_empty()),
            "a fully-covered project must have no warnings, got: {:?}",
            parsed.get("warnings")
        );
    }

    /// Done criterion: a pre-M5 `_requirements_summary.json` on disk (no
    /// `warnings` field at all, written by some earlier binary version) must
    /// not break the write path's own existing-file comparison when a fresh
    /// call happens to produce content identical in substance (M5 adds no
    /// warnings here, so a healthy project's output is unchanged except for
    /// the field's absence either way) — proving `#[serde(default,
    /// skip_serializing_if = "Vec::is_empty")]` on `warnings` keeps a
    /// healthy-project file's shape stable across the M5 upgrade, not just
    /// that some isolated struct can deserialize it.
    #[test]
    fn write_requirements_summary_tolerates_a_pre_m5_file_with_no_warnings_field_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        ensure_docs_dir(&handoff).unwrap();

        let doc = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                ..Default::default()
            }])],
        );
        write_doc(&handoff, &doc).unwrap();
        let inputs = compute_derived_inputs(&handoff).unwrap();

        // Simulate a file left behind by a pre-M5 binary: every field this
        // M5 call would also produce, but no `warnings` key at all.
        let path = docs_dir(&handoff).join("_requirements_summary.json");
        let pre_m5_body = serde_json::json!({
            "total": 1,
            "by_status": {"not_started": 1},
            "by_priority": {},
            "by_category": {},
            "coverage": {},
            "task_coverage": {},
            "items": [
                {
                    "stable_id": "C01-1.1",
                    "description": "req A",
                    "dev_stage": "not_started",
                    "priority": "unset",
                    "category": "",
                    "doc_id": "doc-1",
                    "task_ids": []
                }
            ],
            "inputs": inputs,
        });
        std::fs::write(&path, serde_json::to_string(&pre_m5_body).unwrap()).unwrap();

        // Must not error, and (this doc has a `layer`-or-matrix on every
        // doc, so no DIAG-R001 applies) must not rewrite the file either —
        // the pre-M5 content, modulo the absent `warnings` key, already
        // matches what this call would produce.
        write_requirements_summary(&handoff, &[doc]).unwrap();

        let content = std::fs::read_to_string(&path).unwrap();
        let parsed: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(
            parsed["total"], 1,
            "content must still parse and read back correctly"
        );
        assert!(
            parsed
                .get("warnings")
                .is_none_or(|w| w.as_array().unwrap().is_empty()),
            "a healthy project upgrading from a pre-M5 file must not gain a non-empty warnings \
             field: {:?}",
            parsed.get("warnings")
        );
    }

    /// P-M4: a derived-file write is skipped entirely when neither the
    /// aggregate nor the input fingerprint changed — proven via inode
    /// identity (an `atomic_write` create-then-rename always mints a new
    /// inode, so "same inode" can only mean "no write syscall happened").
    #[cfg(unix)]
    #[test]
    fn write_requirements_summary_skips_write_when_nothing_changed() {
        use std::os::unix::fs::MetadataExt;

        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();

        let doc = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                ..Default::default()
            }])],
        );
        write_doc(&handoff, &doc).unwrap();
        write_requirements_summary(&handoff, std::slice::from_ref(&doc)).unwrap();

        let path = docs_dir(&handoff).join("_requirements_summary.json");
        let ino_before = std::fs::metadata(&path).unwrap().ino();

        // Nothing on disk changed since the previous call (same doc content,
        // no new/touched files) => the fingerprint is identical => no write.
        write_requirements_summary(&handoff, std::slice::from_ref(&doc)).unwrap();
        let ino_after_noop = std::fs::metadata(&path).unwrap().ino();
        assert_eq!(
            ino_before, ino_after_noop,
            "identical inputs must not rewrite the file"
        );

        // A new task file changes `tasks_count`, so the fingerprint really
        // did change this time => the file must be rewritten.
        std::fs::create_dir_all(handoff.join("tasks").join("t1")).unwrap();
        std::fs::write(
            handoff.join("tasks").join("t1").join("_task.todo.json"),
            "{}",
        )
        .unwrap();
        write_requirements_summary(&handoff, &[doc]).unwrap();
        let ino_after_change = std::fs::metadata(&path).unwrap().ino();
        assert_ne!(
            ino_after_noop, ino_after_change,
            "a real fingerprint change must rewrite the file"
        );
    }

    /// t370.11 (wiki/240-performance-design.md §4 P-M4 follow-up): repeat
    /// same-process calls must not keep re-reading the existing
    /// `_requirements_summary.json` body to decide whether to write —
    /// that full-file `fs::read` regressed `update_task_status_with_links`
    /// at L scale (rchar 115KB -> 829KB, p50 17ms -> 50ms). Proven via the
    /// test-only fallback-read counter rather than only the externally-
    /// visible skip-write behavior (which would still pass even if the read
    /// happened on every call).
    #[test]
    fn write_requirements_summary_does_not_reread_file_on_repeat_calls_in_same_process() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();
        let path = docs_dir(&handoff).join("_requirements_summary.json");

        let doc_a = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                dev_stage: Some("not_started".to_string()),
                ..Default::default()
            }])],
        );
        write_doc(&handoff, &doc_a).unwrap();

        // First call for this path in this process: cache is cold, so a
        // fallback read attempt is expected (the file doesn't exist yet,
        // but the code path is still taken).
        write_requirements_summary(&handoff, std::slice::from_ref(&doc_a)).unwrap();
        assert_eq!(summary_read_fallback_count(&path), 1);

        // A genuinely different aggregate (dev_stage flip) written by this
        // same process must still be detected and written — without a
        // second fallback read, because the in-process cache already holds
        // the previous call's value and the file's stat still matches it.
        let mut doc_b = doc_a.clone();
        doc_b.verification.as_mut().unwrap().items[0].sub_items[0].dev_stage =
            Some("in_progress".to_string());
        write_requirements_summary(&handoff, &[doc_b.clone()]).unwrap();
        assert_eq!(
            summary_read_fallback_count(&path),
            1,
            "a real content change observed via the in-process cache must not trigger a re-read"
        );
        let content_after_change = std::fs::read_to_string(&path).unwrap();
        assert!(content_after_change.contains("in_progress"));

        // Calling again with identical content must still skip both the
        // read and the write, purely via the cached value.
        write_requirements_summary(&handoff, &[doc_b]).unwrap();
        assert_eq!(summary_read_fallback_count(&path), 1);
    }

    /// t370.11 round 2 (rework, reviewer MAJOR: round 1's cache still held
    /// and deep-compared a `serde_json::Value` on every call, which meant
    /// building a full `Value` tree from the ~0.7-1MB aggregate on every
    /// single `write_requirements_summary` call even when the file's stat
    /// matched the cache). The hot, same-process, stat-matches path — every
    /// repeat call, whether the content is unchanged or genuinely changed —
    /// must compare the cached native struct directly and never call
    /// `serde_json::to_value` at all. Only a stat mismatch (an externally
    /// modified file — nothing on disk this process wrote/observed) may
    /// fall back to a `Value`-based comparison, and only once per
    /// modification. Proven via the dedicated counter rather than only the
    /// externally-visible skip-write behavior (which would still pass even
    /// if a `Value` was built and thrown away every time).
    #[test]
    fn write_requirements_summary_does_not_serialize_to_value_on_repeat_calls_in_same_process() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();
        let path = docs_dir(&handoff).join("_requirements_summary.json");

        let doc = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                dev_stage: Some("not_started".to_string()),
                ..Default::default()
            }])],
        );
        write_doc(&handoff, &doc).unwrap();

        // First call for this path in this process: the file does not exist
        // yet, so there is nothing on disk to compare against — zero
        // `Value` construction even on this cold-cache call.
        write_requirements_summary(&handoff, std::slice::from_ref(&doc)).unwrap();
        assert_eq!(summary_compare_serialize_count(&path), 0);

        // Repeat calls with unchanged content must hit the fast, native-
        // struct-comparison path — still zero `Value` construction.
        write_requirements_summary(&handoff, std::slice::from_ref(&doc)).unwrap();
        write_requirements_summary(&handoff, std::slice::from_ref(&doc)).unwrap();
        assert_eq!(
            summary_compare_serialize_count(&path),
            0,
            "a stat-matching repeat call must compare the cached native struct, not build \
             and compare a serde_json::Value"
        );

        // A genuine change must also be detected via the cheap native
        // comparison (no serialization needed to reach that verdict either).
        let mut doc_changed = doc.clone();
        doc_changed.verification.as_mut().unwrap().items[0].sub_items[0].dev_stage =
            Some("in_progress".to_string());
        write_requirements_summary(&handoff, &[doc_changed.clone()]).unwrap();
        assert_eq!(
            summary_compare_serialize_count(&path),
            0,
            "detecting a real change via the in-process cache must not require building a \
             serde_json::Value either"
        );
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("in_progress"));

        // Only an externally modified file (stat mismatch — the cache can
        // no longer be trusted) falls back to a `Value`-based comparison,
        // and only once, not on every subsequent stat-matching call.
        std::fs::write(&path, b"{\"external\":true}").unwrap();
        write_requirements_summary(&handoff, &[doc_changed.clone()]).unwrap();
        assert_eq!(
            summary_compare_serialize_count(&path),
            1,
            "a stat mismatch must fall back to a Value-based comparison exactly once"
        );
        write_requirements_summary(&handoff, &[doc_changed]).unwrap();
        assert_eq!(
            summary_compare_serialize_count(&path),
            1,
            "the next stat-matching call must go back to the fast native comparison"
        );
    }

    /// t370.11 (reviewer round 2): when the slow path (cold cache — e.g. a
    /// freshly started server process — or a stat mismatch) finds the file
    /// already on disk is identical to the freshly computed aggregate, no
    /// write happens, but the cache must still be seeded with what was
    /// observed. Otherwise every subsequent unchanged call in this process
    /// (typically the read-side `doc_req_status` refresh, which never changes
    /// anything) keeps falling back to a full `fs::read` + `Value` compare
    /// until some unrelated write finally populates the cache.
    #[cfg(unix)]
    #[test]
    fn write_requirements_summary_seeds_cache_when_disk_already_matches() {
        use std::os::unix::fs::MetadataExt;

        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();
        let path = docs_dir(&handoff).join("_requirements_summary.json");

        let doc = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                ..Default::default()
            }])],
        );
        write_doc(&handoff, &doc).unwrap();
        write_requirements_summary(&handoff, std::slice::from_ref(&doc)).unwrap();
        let ino_before = std::fs::metadata(&path).unwrap().ino();

        // Simulate a process restart: this process no longer remembers what
        // it wrote, but the file on disk is still exactly current.
        summary_write_cache()
            .lock()
            .expect("summary write cache poisoned")
            .remove(&path);
        let fallbacks_before = summary_read_fallback_count(&path);

        write_requirements_summary(&handoff, std::slice::from_ref(&doc)).unwrap();
        assert_eq!(
            summary_read_fallback_count(&path),
            fallbacks_before + 1,
            "a cold cache must fall back to reading the file once"
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().ino(),
            ino_before,
            "an already-current file must not be rewritten"
        );

        write_requirements_summary(&handoff, std::slice::from_ref(&doc)).unwrap();
        write_requirements_summary(&handoff, std::slice::from_ref(&doc)).unwrap();
        assert_eq!(
            summary_read_fallback_count(&path),
            fallbacks_before + 1,
            "after observing a matching file once, repeat unchanged calls must use the cache"
        );
    }

    /// t370.11: the in-process write cache must be invalidated by a stat
    /// mismatch. If another writer (a second MCP server process sharing
    /// this `.handoff/`, or a manual edit) replaced the file after this
    /// process cached it, the next call must fall back to reading the disk
    /// and rewrite the correct aggregate, not trust its stale cached
    /// value and skip the write. Without this test, dropping the stamp
    /// check (always trusting the cache) passes every other test.
    #[test]
    fn write_requirements_summary_rereads_and_rewrites_after_external_modification() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();
        let path = docs_dir(&handoff).join("_requirements_summary.json");

        let doc = doc_with_items(
            "doc-1",
            "req-c01",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("C01-1.1".to_string()),
                ..Default::default()
            }])],
        );
        write_doc(&handoff, &doc).unwrap();
        write_requirements_summary(&handoff, std::slice::from_ref(&doc)).unwrap();
        let expected: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let fallbacks_before = summary_read_fallback_count(&path);

        // External writer replaces the file with different content (and a
        // different length, so the stamp is guaranteed to change).
        std::fs::write(&path, b"{\"external\":true}").unwrap();

        // Same inputs as the cached call: only the disk changed.
        write_requirements_summary(&handoff, std::slice::from_ref(&doc)).unwrap();
        assert_eq!(
            summary_read_fallback_count(&path),
            fallbacks_before + 1,
            "a stat mismatch must fall back to reading the file"
        );
        let on_disk: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            on_disk, expected,
            "an externally replaced summary must be rewritten, not skipped via the stale cache"
        );
    }

    /// t370.11 (wiki/240-performance-design.md §4 P-M4 follow-up):
    /// `stat_tasks_input` parallelizes its per-top-level-subtree stat walk
    /// across worker threads once there are enough top-level task
    /// directories to be worth it (measured ~21ms -> ~4-5ms for 3,000
    /// tasks at L scale). The combine step must still find the *global*
    /// max mtime across every worker's chunk, not just e.g. the last
    /// chunk's — this deliberately puts the newest file in the very last
    /// top-level directory (whichever worker chunk that lands in) so a
    /// merge bug that drops or overwrites earlier chunks' maxima would
    /// make this test fail.
    #[test]
    fn compute_derived_inputs_finds_global_max_mtime_across_many_top_level_task_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();
        let tasks_dir = handoff.join("tasks");

        // Enough top-level directories to exceed `available_parallelism()`
        // on any real machine, forcing at least 2 tasks into the same
        // worker's chunk somewhere — exercising the recursive per-chunk
        // walk, not just one file per thread.
        const TOP_LEVEL_DIRS: usize = 40;
        for i in 0..TOP_LEVEL_DIRS {
            let dir = tasks_dir.join(format!("t{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("_task.todo.json"), b"{}").unwrap();
        }
        // The newest file lives in the very last top-level directory
        // created above — give it a distinctly later mtime via
        // `filetime`-free means: write it again after a short sleep so its
        // mtime is strictly greater than every earlier file's.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let newest = tasks_dir
            .join(format!("t{}", TOP_LEVEL_DIRS - 1))
            .join("_task.todo.json");
        std::fs::write(&newest, b"{}").unwrap();
        let expected_max_ns = mtime_ns(&std::fs::metadata(&newest).unwrap()).unwrap();

        let inputs = compute_derived_inputs(&handoff).unwrap();
        assert_eq!(inputs.tasks_count, TOP_LEVEL_DIRS);
        assert_eq!(
            inputs.tasks_max_mtime_ns, expected_max_ns,
            "must find the global max mtime, not just one worker chunk's"
        );
    }

    /// `compute_derived_inputs` (wiki/220 §4.3 r3): an empty `.handoff/`
    /// (no `docs/`, no `tasks/`, no `runs/`) reports every count as zero and
    /// `runs_max_id` as `None` — `runs/` in particular does not exist yet
    /// pre-M1 (t360.8), so this must not error.
    #[test]
    fn compute_derived_inputs_on_empty_handoff_is_all_zero() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();

        let inputs = compute_derived_inputs(&handoff).unwrap();

        assert_eq!(inputs.docs_count, 0);
        assert_eq!(inputs.docs_max_mtime_ns, 0);
        assert_eq!(inputs.tasks_count, 0);
        assert_eq!(inputs.tasks_max_mtime_ns, 0);
        assert_eq!(inputs.runs_count, 0);
        assert_eq!(inputs.runs_max_id, None);
        assert_eq!(inputs.config_fnv, None);
    }

    /// wiki/260 §5.2/E8 (M2-07): `config_fnv` is the FNV-1a 64bit hex of
    /// `config.toml`'s raw bytes, present only when the file exists, and
    /// changes when the file's bytes change (even a comment-only edit,
    /// deliberately coarse per §5.2 — no TOML-aware normalization).
    #[test]
    fn compute_derived_inputs_config_fnv_present_only_when_config_toml_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();

        let absent = compute_derived_inputs(&handoff).unwrap();
        assert_eq!(absent.config_fnv, None);

        std::fs::write(
            handoff.join("config.toml"),
            "[trace]\nprofile = \"standard\"\n",
        )
        .unwrap();
        let present = compute_derived_inputs(&handoff).unwrap();
        assert_eq!(
            present.config_fnv,
            Some(lexsim::fnv1a_hex(
                b"[trace]\nprofile = \"standard\"\n".as_slice()
            ))
        );

        std::fs::write(handoff.join("config.toml"), "# just a comment\n").unwrap();
        let changed = compute_derived_inputs(&handoff).unwrap();
        assert_ne!(changed.config_fnv, present.config_fnv);
    }

    /// `tasks_*` must count `_task.<status>.json` files recursively (child
    /// tasks live in nested directories), and `runs_*` must count files
    /// under month subdirectories while excluding `_latest.json`.
    #[test]
    fn compute_derived_inputs_counts_nested_tasks_and_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks/t1/t1.1")).unwrap();
        std::fs::write(handoff.join("tasks/t1/_task.todo.json"), "{}").unwrap();
        std::fs::write(handoff.join("tasks/t1/t1.1/_task.done.json"), "{}").unwrap();
        std::fs::create_dir_all(handoff.join("runs/2026-09")).unwrap();
        std::fs::write(handoff.join("runs/2026-09/run-001.json"), "{}").unwrap();
        std::fs::write(handoff.join("runs/2026-09/run-002.json"), "{}").unwrap();
        std::fs::write(handoff.join("runs/_latest.json"), "{}").unwrap();

        let inputs = compute_derived_inputs(&handoff).unwrap();

        assert_eq!(inputs.tasks_count, 2, "must recurse into t1/t1.1");
        assert_eq!(
            inputs.runs_count, 2,
            "must exclude _latest.json from the count"
        );
        assert_eq!(inputs.runs_max_id, Some("run-002.json".to_string()));
    }

    /// N6 (t360.43 M1 review): a dot-prefixed in-flight temp file under
    /// `runs/` — `crate::storage::atomic_write`/`runs::write_run_record`'s
    /// `.{file_name}.tmp.{pid}.{seq}` staging name — must never be counted
    /// toward `runs_count`/`runs_max_id`. Uses a temp *directory* under
    /// `runs/` too (`.tmp-dir`), proving the exclusion applies to both
    /// `file_type.is_dir()` and the plain-file branch of
    /// `stat_runs_input_recursive`.
    #[test]
    fn compute_derived_inputs_excludes_dot_prefixed_temp_files_under_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("runs")).unwrap();
        std::fs::write(handoff.join("runs/run-001.json"), "{}").unwrap();
        // A staged-but-not-yet-renamed run file, as `atomic_write` briefly
        // leaves on disk mid-write — lexicographically *greater* than
        // "run-001.json" would be if it were ever wrongly compared (leading
        // `.` sorts before any digit/letter, but this asserts the exclusion
        // directly rather than relying on that ordering).
        std::fs::write(
            handoff.join("runs/.run-002.json.tmp.12345.1"),
            "{\"incomplete",
        )
        .unwrap();
        // A dot-prefixed *directory* under runs/ (defensive: the recursive
        // walk must not descend into or count entries from one either).
        std::fs::create_dir_all(handoff.join("runs/.tmp-dir")).unwrap();
        std::fs::write(handoff.join("runs/.tmp-dir/run-999.json"), "{}").unwrap();

        let inputs = compute_derived_inputs(&handoff).unwrap();

        assert_eq!(
            inputs.runs_count, 1,
            "the dot-prefixed temp file and the dot-prefixed directory's contents must both be \
             excluded"
        );
        assert_eq!(inputs.runs_max_id, Some("run-001.json".to_string()));
    }

    #[test]
    fn coverage_counts_by_dev_stage_not_impl_refs() {
        let subs = vec![
            SubItem {
                index: 0,
                description: "impl no refs".to_string(),
                stable_id: Some("POCHI-1.1".to_string()),
                dev_stage: Some("implemented".to_string()),
                impl_refs: vec![],
                ..Default::default()
            },
            SubItem {
                index: 1,
                description: "tested no refs".to_string(),
                stable_id: Some("POCHI-1.2".to_string()),
                dev_stage: Some("tested".to_string()),
                ..Default::default()
            },
            SubItem {
                index: 2,
                description: "verified no refs".to_string(),
                stable_id: Some("POCHI-1.3".to_string()),
                dev_stage: Some("verified".to_string()),
                ..Default::default()
            },
            SubItem {
                index: 3,
                description: "not started".to_string(),
                stable_id: Some("POCHI-1.4".to_string()),
                dev_stage: None,
                ..Default::default()
            },
        ];
        let doc = doc_with_items("doc-1", "req-pochi", vec![section_item(subs)]);
        let summary = aggregate_requirements(&[doc]);

        assert_eq!(summary.total, 4);

        assert_eq!(summary.by_status.get("implemented"), Some(&1));
        assert_eq!(summary.by_status.get("tested"), Some(&1));
        assert_eq!(summary.by_status.get("verified"), Some(&1));
        assert_eq!(summary.by_status.get("not_started"), Some(&1));

        let cat = summary.by_category.get("POCHI").expect("POCHI bucket");
        assert_eq!(cat.total, 4);
        assert_eq!(cat.implemented, 3, "implemented+tested+verified all count");
        assert_eq!(cat.coverage_pct, 75.0);

        assert_eq!(summary.coverage.impl_pct, 75.0);
        assert_eq!(summary.coverage.test_pct, 50.0);
        assert_eq!(summary.coverage.verified_pct, 25.0);

        let p = summary.by_priority.get("unset").expect("unset priority");
        assert_eq!(p.implemented, 3);
        assert_eq!(p.tested, 2);
        assert_eq!(p.verified, 1);
    }

    /// t360.13 (wiki/220 §2.7/S4): `SummaryRequirementItem` carries no
    /// `state` field at all — `_requirements_summary.json`'s fallback
    /// aggregation path never reads runs/task links, so a `state` key here
    /// would always be absent contract noise. Verification `state` lives in
    /// `_trace_report.json`'s `items[]` instead (built from a real
    /// `crate::trace::TraceGraph`, see `trace.rs`'s `build_report_items`).
    #[test]
    fn aggregate_requirements_items_never_carry_a_state_field() {
        let d = doc_with_items(
            "doc-1",
            "req-1",
            vec![section_item(vec![SubItem {
                index: 0,
                description: "req A".to_string(),
                stable_id: Some("REQ-001".to_string()),
                ..Default::default()
            }])],
        );
        let summary = aggregate_requirements(&[d]);
        assert_eq!(summary.items.len(), 1);
        let json = serde_json::to_value(&summary.items[0]).unwrap();
        assert!(
            json.get("state").is_none(),
            "SummaryRequirementItem must never serialize a state key: {json}"
        );
    }

    /// NFR-005 (wiki/220 §4.3, minimal implementation): `aggregate_requirements`
    /// must produce exactly the aggregate recorded in the shared
    /// `tests/fixtures/summary/` contract fixture — the same fixture the
    /// VSCode extension's TS `summarizeRequirements` is tested against
    /// (handoff-vscode t122), so the two implementations cannot silently
    /// drift apart. See `tests/fixtures/summary/README.md` for the fixture
    /// format and the boundary cases it covers.
    #[derive(serde::Deserialize)]
    struct FixtureDoc {
        id: String,
        slug: String,
        #[serde(default)]
        verification: Option<Verification>,
    }

    #[derive(serde::Deserialize)]
    struct FixtureInput {
        docs: Vec<FixtureDoc>,
    }

    #[test]
    fn aggregate_requirements_matches_shared_fixture() {
        let fixtures_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/summary");

        let input_json = std::fs::read_to_string(fixtures_dir.join("input.json"))
            .expect("tests/fixtures/summary/input.json must exist");
        let input: FixtureInput =
            serde_json::from_str(&input_json).expect("input.json must match FixtureInput shape");

        let docs: Vec<DocMetadata> = input
            .docs
            .into_iter()
            .map(|fd| {
                // Every DocMetadata field aggregate_requirements does not
                // read (title, doc_type, created_at, ...) is an arbitrary
                // placeholder — only id/slug/verification feed the
                // aggregation.
                let mut doc = DocMetadata::new(
                    fd.id,
                    fd.slug,
                    "fixture".to_string(),
                    "spec".to_string(),
                    "2026-09-26T00:00:00Z".to_string(),
                );
                doc.verification = fd.verification;
                doc
            })
            .collect();

        let actual = serde_json::to_value(aggregate_requirements(&docs))
            .expect("RequirementsSummary must serialize");

        let expected_json = std::fs::read_to_string(fixtures_dir.join("expected_output.json"))
            .expect("tests/fixtures/summary/expected_output.json must exist");
        let expected: Value =
            serde_json::from_str(&expected_json).expect("expected_output.json must be valid JSON");

        // Compared as parsed `Value`s, not raw text: by_status/by_priority/
        // by_category/task_coverage are HashMaps, whose serialized key
        // order is not guaranteed (see README.md).
        assert_eq!(
            actual, expected,
            "aggregate_requirements output must match tests/fixtures/summary/expected_output.json exactly"
        );
    }
}

#[cfg(test)]
mod propagate_dev_stage_tests {
    use super::*;
    use crate::storage::docs::{write_doc, DocMetadata, SubItem, Verification, VerificationItem};
    use crate::storage::tasks::{write_task, TaskData, TaskLink};

    fn setup_handoff(tmp: &std::path::Path) -> std::path::PathBuf {
        let handoff = tmp.join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).unwrap();
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        handoff
    }

    fn make_task(handoff: &std::path::Path, id: &str, status: &str, req_links: &[&str]) {
        make_task_with_links(handoff, id, status, task_links_for(req_links));
    }

    fn make_task_with_links(
        handoff: &std::path::Path,
        id: &str,
        status: &str,
        task_links: Vec<TaskLink>,
    ) {
        let task_dir = handoff.join("tasks").join(id);
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: id.to_string(),
            title: format!("Task {id}"),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links,
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: std::collections::HashMap::new(),
        };
        write_task(&task_dir, status, &data).unwrap();
    }

    fn make_doc_with_sub_items(handoff: &std::path::Path, sub_items: Vec<SubItem>) {
        let mut doc = DocMetadata::new(
            "doc-1".to_string(),
            "req-test".to_string(),
            "Test Doc".to_string(),
            "spec".to_string(),
            chrono::Utc::now().to_rfc3339(),
        );
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            items: vec![VerificationItem {
                fragment_seq: Some(1),
                heading: "Section 1".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "section".to_string(),
                sub_items,
                label: None,
            }],
        });
        write_doc(handoff, &doc).unwrap();
    }

    fn read_sub_item_dev_stage(handoff: &std::path::Path, sub_index: usize) -> Option<String> {
        let doc = read_doc(handoff, "req-test").unwrap().unwrap();
        let v = doc.verification.as_ref().unwrap();
        v.items[0].sub_items[sub_index].dev_stage.clone()
    }

    fn task_links_for(stable_ids: &[&str]) -> Vec<TaskLink> {
        stable_ids
            .iter()
            .map(|sid| TaskLink {
                target: "doc-1".to_string(),
                link_type: "requirement".to_string(),
                label: Some(sid.to_string()),
                ..Default::default()
            })
            .collect()
    }

    fn task_link_with_role(stable_id: &str, role: &str) -> TaskLink {
        TaskLink {
            target: "doc-1".to_string(),
            link_type: "requirement".to_string(),
            label: Some(stable_id.to_string()),
            role: Some(role.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn single_task_done_sets_implemented() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string()],
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("implemented".to_string())
        );
    }

    /// t360.7 (wiki/220 §2.5): `propagate_dev_stage_for_task` is restricted
    /// to `role == "implements"` (or unset, pre-M1 links) links —
    /// `"executes"` links (a test-execution task completing) must never move
    /// a requirement's `dev_stage`. This is what keeps a verification
    /// (right-side / `unit_test`-style) task's completion from marking the
    /// requirement it merely *tests* as implemented.
    #[test]
    fn executes_role_task_done_does_not_change_dev_stage() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string()],
                dev_stage: Some("not_started".to_string()),
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &[task_link_with_role("REQ-1", "executes")])
            .unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("not_started".to_string()),
            "an 'executes' link must not propagate dev_stage"
        );
    }

    /// Same restriction, verified end-to-end through a check-category
    /// (right-side effective layer) `SubItem` as well as the `role` field —
    /// belt-and-suspenders per §2.5 ("role == implements かつ実効層 left
    /// （または層なし）の項目に限定").
    #[test]
    fn check_category_sub_item_does_not_get_dev_stage_propagated_even_with_implements_role() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["ST-1"]);
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "system test 1".to_string(),
                stable_id: Some("ST-1".to_string()),
                task_ids: vec!["t1".to_string()],
                category: "check".to_string(),
                dev_stage: Some("not_started".to_string()),
                ..Default::default()
            }],
        );

        // Role says "implements" (e.g. an older link never re-inferred), but
        // the SubItem's own category says right-side — the item-level guard
        // must still hold.
        propagate_dev_stage_for_task(&handoff, &[task_link_with_role("ST-1", "implements")])
            .unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("not_started".to_string())
        );
    }

    #[test]
    fn single_task_in_progress_sets_in_progress() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "in_progress", &["REQ-1"]);
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string()],
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("in_progress".to_string())
        );
    }

    #[test]
    fn done_and_todo_implements_tasks_are_in_progress() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        make_task(&handoff, "t2", "todo", &["REQ-1"]);
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string(), "t2".to_string()],
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("in_progress".to_string()),
            "done + todo = in_progress"
        );
    }

    /// FR-V0512-003 AC1 (S4): the role is looked up on each co-linked task,
    /// not only on the task whose change triggered the recompute.
    #[test]
    fn co_linked_executes_task_is_not_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        make_task_with_links(
            &handoff,
            "t2",
            "todo",
            vec![task_link_with_role("REQ-1", "executes")],
        );
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string(), "t2".to_string()],
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("implemented".to_string())
        );
    }

    #[test]
    fn unreadable_co_linked_task_leaves_the_value_and_warns() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        let broken = handoff.join("tasks").join("t2");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("_task.todo.json"), "{ not json").unwrap();
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string(), "t2".to_string()],
                dev_stage: Some("in_progress".to_string()),
                ..Default::default()
            }],
        );

        let out = propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("in_progress".to_string())
        );
        assert!(
            out.warnings.iter().any(|w| w.contains("REQ-1")),
            "warnings={:?}",
            out.warnings
        );
    }

    /// The unreadable directory's name says nothing about `t9`, which the
    /// requirement lists: a moved subtask keeps its id.
    #[test]
    fn a_listed_task_that_was_not_read_keeps_the_value_whatever_the_directory_is_called() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        let broken = handoff.join("tasks").join("t5-elsewhere");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("_task.todo.json"), "{ not json").unwrap();
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string(), "t9".to_string()],
                dev_stage: Some("in_progress".to_string()),
                ..Default::default()
            }],
        );

        let out = propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("in_progress".to_string())
        );
        let warnings = out.warnings.join("\n");
        for needle in ["REQ-1", "t9", "t5-elsewhere"] {
            assert!(warnings.contains(needle), "{needle}: {warnings}");
        }
    }

    #[test]
    fn multi_task_all_done_sets_implemented() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        make_task(&handoff, "t2", "done", &["REQ-1"]);
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string(), "t2".to_string()],
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("implemented".to_string()),
            "all done = implemented"
        );
    }

    #[test]
    fn tested_stage_is_protected() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                dev_stage: Some("tested".to_string()),
                task_ids: vec!["t1".to_string()],
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("tested".to_string()),
            "tested must not be overwritten"
        );
    }

    #[test]
    fn verified_stage_is_protected() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "in_progress", &["REQ-1"]);
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                dev_stage: Some("verified".to_string()),
                task_ids: vec!["t1".to_string()],
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("verified".to_string()),
            "verified must not be overwritten"
        );
    }

    #[test]
    fn skipped_task_excluded_from_computation() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        make_task(&handoff, "t2", "skipped", &["REQ-1"]);
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string(), "t2".to_string()],
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("implemented".to_string()),
            "skipped excluded, only done remains = implemented"
        );
    }

    #[test]
    fn no_requirement_links_is_noop() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        let empty_links: Vec<TaskLink> = vec![];
        propagate_dev_stage_for_task(&handoff, &empty_links).unwrap();
    }

    #[test]
    fn multi_task_mixed_in_progress_and_done() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        make_task(&handoff, "t2", "in_progress", &["REQ-1"]);
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string(), "t2".to_string()],
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("in_progress".to_string()),
            "done + in_progress is in_progress"
        );
    }

    #[test]
    fn requirements_summary_updated_after_propagation() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string()],
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        let path = docs_dir(&handoff).join("_requirements_summary.json");
        assert!(path.exists(), "summary file should be regenerated");
        let content = std::fs::read_to_string(&path).unwrap();
        let parsed: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed["by_status"]["implemented"], 1);
    }

    #[test]
    fn deleted_task_in_task_ids_does_not_abort_propagation() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_task(&handoff, "t1", "done", &["REQ-1"]);
        // t2 is referenced in task_ids but does not exist on disk
        make_doc_with_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "req 1".to_string(),
                stable_id: Some("REQ-1".to_string()),
                task_ids: vec!["t1".to_string(), "t-deleted".to_string()],
                ..Default::default()
            }],
        );

        propagate_dev_stage_for_task(&handoff, &task_links_for(&["REQ-1"])).unwrap();

        assert_eq!(
            read_sub_item_dev_stage(&handoff, 0),
            Some("implemented".to_string()),
            "deleted task skipped, remaining done task = implemented"
        );
    }
}

/// FR-806 (§4.1, wiki/220): freeform `SubItem`s (living in a
/// `VerificationItem` with `fragment_seq: None`, e.g. one created by an
/// older `handoff_doc_req_import` run before this task's fix, or via
/// `handoff_doc_verify(action="add_item")` on a hand-authored freeform
/// bucket) used to be invisible to `resolve_stable_ids` — every one of
/// `link_requirements_to_task` / `unlink_requirements_from_task` /
/// `propagate_dev_stage_for_task` therefore treated their `stable_id`s as
/// permanently unresolvable. These tests construct a document with such a
/// freeform item directly (bypassing the (now-fixed) `req_import`/`add_item`
/// paths) to prove the fix covers *any* freeform SubItem already on disk,
/// not just newly-created ones.
#[cfg(test)]
mod freeform_sub_item_resolution_tests {
    use super::*;
    use crate::storage::docs::{write_doc, DocMetadata, SubItem, Verification, VerificationItem};
    use crate::storage::tasks::{write_task, TaskData, TaskLink};

    fn setup_handoff(tmp: &std::path::Path) -> std::path::PathBuf {
        let handoff = tmp.join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).unwrap();
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        handoff
    }

    /// Writes a document whose *only* verification item is freeform
    /// (`fragment_seq: None`), containing `sub_items` directly — the exact
    /// shape `handoff_doc_req_import` used to bootstrap before this task's
    /// fix (see wiki/220 §4.1's repro).
    fn make_doc_with_freeform_sub_items(handoff: &std::path::Path, sub_items: Vec<SubItem>) {
        let mut doc = DocMetadata::new(
            "doc-1".to_string(),
            "req-freeform".to_string(),
            "Test Doc".to_string(),
            "spec".to_string(),
            chrono::Utc::now().to_rfc3339(),
        );
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            items: vec![VerificationItem {
                fragment_seq: None,
                heading: "要件ツリー".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "requirement".to_string(),
                sub_items,
                label: Some("imported requirements".to_string()),
            }],
        });
        write_doc(handoff, &doc).unwrap();
    }

    fn make_task(handoff: &std::path::Path, id: &str, status: &str) {
        let task_dir = handoff.join("tasks").join(id);
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: id.to_string(),
            title: format!("Task {id}"),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links: Vec::new(),
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: std::collections::HashMap::new(),
        };
        write_task(&task_dir, status, &data).unwrap();
    }

    fn read_freeform_sub_item(handoff: &std::path::Path) -> SubItem {
        let doc = read_doc(handoff, "req-freeform").unwrap().unwrap();
        doc.verification.unwrap().items[0].sub_items[0].clone()
    }

    #[test]
    fn resolve_stable_ids_finds_freeform_sub_item() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_freeform_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "freeform req".to_string(),
                stable_id: Some("FREEFORM-1".to_string()),
                ..Default::default()
            }],
        );

        let (resolved, unresolved, ambiguous) =
            resolve_stable_ids(&handoff, &["FREEFORM-1".to_string()]).unwrap();
        assert!(unresolved.is_empty(), "unresolved={unresolved:?}");
        assert!(ambiguous.is_empty(), "ambiguous={ambiguous:?}");
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].fragment_seq, None);
        assert_eq!(resolved[0].stable_id, "FREEFORM-1");
    }

    /// A status change renames `_task.<status>.json` while the fingerprint
    /// walk is between listing it and reading its metadata.
    #[test]
    fn stat_tasks_input_tolerates_task_files_renamed_under_it() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        for i in 0..40 {
            make_task(&handoff, &format!("t{i}"), "todo");
        }
        let tasks = handoff.join("tasks");
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let (mut from, mut to) = ("todo", "done");
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    for i in 0..40 {
                        let dir = tasks.join(format!("t{i}"));
                        std::fs::rename(
                            dir.join(format!("_task.{from}.json")),
                            dir.join(format!("_task.{to}.json")),
                        )
                        .unwrap();
                    }
                    std::mem::swap(&mut from, &mut to);
                }
            });
            let failure = (0..2000).find_map(|_| stat_tasks_input(&tasks).err());
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(failure.is_none(), "{failure:?}");
        });
    }

    /// A preloaded set made stale by another writer must be reloaded even when
    /// the value recomputed from it equals the value it holds.
    #[test]
    fn a_stale_preloaded_doc_set_is_reloaded_even_when_it_leaves_nothing_to_write() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_freeform_sub_items(
            &handoff,
            vec![SubItem {
                stable_id: Some("FR-1".to_string()),
                category: "requirement".to_string(),
                ..Default::default()
            }],
        );
        make_task(&handoff, "t1", "todo");
        link_requirements_to_task(&handoff, "t1", &["FR-1".to_string()]).unwrap();
        let preloaded = DocSet::load(&handoff).unwrap();

        // Another process records a stage the todo task does not derive.
        let mut doc = read_doc(&handoff, "req-freeform").unwrap().unwrap();
        doc.verification.as_mut().unwrap().items[0].sub_items[0].dev_stage =
            Some("implemented".to_string());
        write_doc(&handoff, &doc).unwrap();

        let links = [TaskLink {
            target: "doc-1".to_string(),
            link_type: "requirement".to_string(),
            label: Some("FR-1".to_string()),
            ..Default::default()
        }];
        recompute_requirement_dev_stages(&handoff, Some(preloaded), &links).unwrap();

        let doc = read_doc(&handoff, "req-freeform").unwrap().unwrap();
        let stage = &doc.verification.unwrap().items[0].sub_items[0].dev_stage;
        assert_eq!(stage.as_deref(), Some("not_started"));
    }

    #[test]
    fn link_requirements_to_task_links_freeform_sub_item() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_freeform_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "freeform req".to_string(),
                stable_id: Some("FREEFORM-1".to_string()),
                ..Default::default()
            }],
        );
        make_task(&handoff, "t1", "todo");

        let warnings =
            link_requirements_to_task(&handoff, "t1", &["FREEFORM-1".to_string()]).unwrap();
        assert!(warnings.is_empty(), "warnings={warnings:?}");

        let sub = read_freeform_sub_item(&handoff);
        assert_eq!(sub.task_ids, vec!["t1".to_string()]);
    }

    #[test]
    fn unlink_requirements_from_task_unlinks_freeform_sub_item() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_freeform_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "freeform req".to_string(),
                stable_id: Some("FREEFORM-1".to_string()),
                task_ids: vec!["t1".to_string()],
                ..Default::default()
            }],
        );
        make_task(&handoff, "t1", "todo");

        let warnings =
            unlink_requirements_from_task(&handoff, "t1", &["FREEFORM-1".to_string()]).unwrap();
        assert!(warnings.is_empty(), "warnings={warnings:?}");

        let sub = read_freeform_sub_item(&handoff);
        assert!(sub.task_ids.is_empty());
    }

    #[test]
    fn propagate_dev_stage_for_task_updates_freeform_sub_item() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_freeform_sub_items(
            &handoff,
            vec![SubItem {
                index: 0,
                description: "freeform req".to_string(),
                stable_id: Some("FREEFORM-1".to_string()),
                task_ids: vec!["t1".to_string()],
                ..Default::default()
            }],
        );
        make_task(&handoff, "t1", "done");
        let task_links = vec![TaskLink {
            target: "doc-1".to_string(),
            link_type: "requirement".to_string(),
            label: Some("FREEFORM-1".to_string()),
            ..Default::default()
        }];
        // The derivation reads each listed task's own link to the item.
        let task_dir = handoff.join("tasks").join("t1");
        let (mut data, status) = crate::storage::tasks::read_task(&task_dir)
            .unwrap()
            .unwrap();
        data.task_links = task_links.clone();
        write_task(&task_dir, &status, &data).unwrap();

        propagate_dev_stage_for_task(&handoff, &task_links).unwrap();

        let sub = read_freeform_sub_item(&handoff);
        assert_eq!(sub.dev_stage, Some("implemented".to_string()));
    }
}

/// Review round 2 MAJOR fix (wiki/240 §4 P-M3): `apply_requirement_links`
/// combines what used to be two separate `link_requirements_to_task` /
/// `unlink_requirements_from_task` calls into one `DocSet` load/flush, one
/// task read-modify-write, and one summary write — the shape
/// `update_task.rs`'s `apply_requirement_ids_diff` now always uses when a
/// single `handoff_update_task(task.requirement_ids)` call both adds and
/// removes stable_ids.
#[cfg(test)]
mod apply_requirement_links_tests {
    use super::*;
    use crate::storage::docs::{write_doc, DocMetadata, SubItem, Verification, VerificationItem};
    use crate::storage::tasks::{task_file_write_count, write_task, TaskData, TaskLink};

    fn setup_handoff(tmp: &std::path::Path) -> std::path::PathBuf {
        let handoff = tmp.join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).unwrap();
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        handoff
    }

    fn make_task(
        handoff: &std::path::Path,
        id: &str,
        req_links: &[(&str, &str)],
    ) -> std::path::PathBuf {
        let task_dir = handoff.join("tasks").join(id);
        std::fs::create_dir_all(&task_dir).unwrap();
        let task_links: Vec<TaskLink> = req_links
            .iter()
            .map(|(doc_id, stable_id)| TaskLink {
                target: doc_id.to_string(),
                link_type: "requirement".to_string(),
                label: Some(stable_id.to_string()),
                ..Default::default()
            })
            .collect();
        let data = TaskData {
            id: id.to_string(),
            title: format!("Task {id}"),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links,
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: std::collections::HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();
        task_dir
    }

    fn make_doc_with_sub_item(
        handoff: &std::path::Path,
        doc_id: &str,
        slug: &str,
        stable_id: &str,
        task_ids: Vec<String>,
    ) {
        let mut doc = DocMetadata::new(
            doc_id.to_string(),
            slug.to_string(),
            "Test Doc".to_string(),
            "spec".to_string(),
            chrono::Utc::now().to_rfc3339(),
        );
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            items: vec![VerificationItem {
                fragment_seq: Some(1),
                heading: "Section 1".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "section".to_string(),
                sub_items: vec![SubItem {
                    index: 0,
                    description: "req".to_string(),
                    stable_id: Some(stable_id.to_string()),
                    task_ids,
                    ..Default::default()
                }],
                label: None,
            }],
        });
        write_doc(handoff, &doc).unwrap();
    }

    fn sub_item_task_ids(handoff: &std::path::Path, slug: &str) -> Vec<String> {
        let doc = read_doc(handoff, slug).unwrap().unwrap();
        doc.verification.unwrap().items[0].sub_items[0]
            .task_ids
            .clone()
    }

    #[test]
    fn combined_add_and_remove_updates_both_sub_items_in_one_call() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        // REQ-B starts linked to t1; REQ-A starts unlinked. A single call
        // adds REQ-A and removes REQ-B — the "swap one requirement for
        // another" shape `apply_requirement_ids_diff` produces whenever
        // `requirement_ids` both grows and shrinks in the same
        // `handoff_update_task` call.
        make_doc_with_sub_item(&handoff, "doc-a", "req-a", "REQ-A", Vec::new());
        make_doc_with_sub_item(&handoff, "doc-b", "req-b", "REQ-B", vec!["t1".to_string()]);
        let task_dir = make_task(&handoff, "t1", &[("doc-b", "REQ-B")]);
        let writes_before = task_file_write_count(&task_dir);

        let warnings = apply_requirement_links(
            &handoff,
            "t1",
            &["REQ-A".to_string()],
            &["REQ-B".to_string()],
            &HashMap::new(),
            &mut None,
        )
        .unwrap();
        assert!(warnings.is_empty(), "warnings={warnings:?}");

        assert_eq!(
            sub_item_task_ids(&handoff, "req-a"),
            vec!["t1".to_string()],
            "REQ-A's SubItem must gain t1"
        );
        assert!(
            sub_item_task_ids(&handoff, "req-b").is_empty(),
            "REQ-B's SubItem must lose t1"
        );

        let (data, _status) = read_task(&task_dir).unwrap().unwrap();
        let req_links: Vec<&TaskLink> = data
            .task_links
            .iter()
            .filter(|l| l.link_type == "requirement")
            .collect();
        assert_eq!(req_links.len(), 1, "task_links={:?}", data.task_links);
        assert_eq!(req_links[0].target, "doc-a");
        assert_eq!(req_links[0].label.as_deref(), Some("REQ-A"));

        assert_eq!(
            task_file_write_count(&task_dir) - writes_before,
            1,
            "combined add+remove must write the task file exactly once, not once per side \
             (the bug this test guards against: link_requirements_to_task and \
             unlink_requirements_from_task each doing their own read-modify-write)"
        );
    }

    #[test]
    fn add_only_call_still_writes_task_file_exactly_once() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_doc_with_sub_item(&handoff, "doc-a", "req-a", "REQ-A", Vec::new());
        let task_dir = make_task(&handoff, "t1", &[]);
        let writes_before = task_file_write_count(&task_dir);

        apply_requirement_links(
            &handoff,
            "t1",
            &["REQ-A".to_string()],
            &[],
            &HashMap::new(),
            &mut None,
        )
        .unwrap();

        assert_eq!(task_file_write_count(&task_dir) - writes_before, 1);
    }

    fn make_doc_with_sub_item_category(
        handoff: &std::path::Path,
        doc_id: &str,
        slug: &str,
        stable_id: &str,
        category: &str,
    ) {
        let mut doc = DocMetadata::new(
            doc_id.to_string(),
            slug.to_string(),
            "Test Doc".to_string(),
            "spec".to_string(),
            chrono::Utc::now().to_rfc3339(),
        );
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            items: vec![VerificationItem {
                fragment_seq: Some(1),
                heading: "Section 1".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "section".to_string(),
                sub_items: vec![SubItem {
                    index: 0,
                    description: "req".to_string(),
                    stable_id: Some(stable_id.to_string()),
                    category: category.to_string(),
                    ..Default::default()
                }],
                label: None,
            }],
        });
        write_doc(handoff, &doc).unwrap();
    }

    fn requirement_link_role<'a>(links: &'a [TaskLink], label: &str) -> Option<&'a str> {
        links
            .iter()
            .find(|l| l.link_type == "requirement" && l.label.as_deref() == Some(label))
            .and_then(|l| l.role.as_deref())
    }

    /// t360.7 (wiki/220 §2.5): role omitted -> inferred from the resolved
    /// SubItem's effective-layer side. `category == "requirement"` (left
    /// side / no layer) infers `"implements"`.
    #[test]
    fn apply_requirement_links_infers_implements_role_when_omitted_for_left_side_item() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_sub_item_category(&handoff, "doc-a", "req-a", "REQ-A", "requirement");
        make_task(&handoff, "t1", &[]);

        apply_requirement_links(
            &handoff,
            "t1",
            &["REQ-A".to_string()],
            &[],
            &HashMap::new(),
            &mut None,
        )
        .unwrap();

        let (data, _) = read_task(&handoff.join("tasks").join("t1"))
            .unwrap()
            .unwrap();
        assert_eq!(
            requirement_link_role(&data.task_links, "REQ-A"),
            Some("implements")
        );
    }

    /// t360.7 (wiki/220 §2.5): role omitted -> `category == "check"` (right
    /// side, e.g. a system_test/unit_test layer item) infers `"executes"`.
    #[test]
    fn apply_requirement_links_infers_executes_role_when_omitted_for_check_category_item() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_sub_item_category(&handoff, "doc-a", "req-a", "ST-001", "check");
        make_task(&handoff, "t1", &[]);

        apply_requirement_links(
            &handoff,
            "t1",
            &["ST-001".to_string()],
            &[],
            &HashMap::new(),
            &mut None,
        )
        .unwrap();

        let (data, _) = read_task(&handoff.join("tasks").join("t1"))
            .unwrap()
            .unwrap();
        assert_eq!(
            requirement_link_role(&data.task_links, "ST-001"),
            Some("executes")
        );
    }

    /// t360.7: an explicit `roles` entry overrides the inferred value even
    /// when it disagrees with the SubItem's effective-layer side.
    #[test]
    fn apply_requirement_links_honors_explicit_role_override() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_sub_item_category(&handoff, "doc-a", "req-a", "REQ-A", "requirement");
        make_task(&handoff, "t1", &[]);

        let mut roles = HashMap::new();
        roles.insert("REQ-A".to_string(), "executes".to_string());
        apply_requirement_links(
            &handoff,
            "t1",
            &["REQ-A".to_string()],
            &[],
            &roles,
            &mut None,
        )
        .unwrap();

        let (data, _) = read_task(&handoff.join("tasks").join("t1"))
            .unwrap()
            .unwrap();
        assert_eq!(
            requirement_link_role(&data.task_links, "REQ-A"),
            Some("executes")
        );
    }

    /// t360.7 (wiki/220 §2.5, unresolved-link cleanup): a `to_remove`
    /// stable_id that no longer resolves to any `SubItem` (its requirement
    /// item was deleted) must still have its task-side `task_links` entry
    /// removed — the key is `label`, not resolvability (a deleted item has
    /// nothing left to resolve against).
    #[test]
    fn apply_requirement_links_unlinks_task_when_stable_id_no_longer_resolves() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        // No document declares "GONE-1" at all (simulates the item having
        // been deleted from its owning document/layer body).
        let task_dir = make_task(&handoff, "t1", &[("doc-a", "GONE-1")]);

        let warnings = apply_requirement_links(
            &handoff,
            "t1",
            &[],
            &["GONE-1".to_string()],
            &HashMap::new(),
            &mut None,
        )
        .unwrap();
        assert!(
            warnings.iter().any(|w| w.contains("GONE-1")),
            "warnings={warnings:?}"
        );

        let (data, _) = read_task(&task_dir).unwrap().unwrap();
        assert!(
            !data
                .task_links
                .iter()
                .any(|l| l.link_type == "requirement" && l.label.as_deref() == Some("GONE-1")),
            "task_links={:?}",
            data.task_links
        );
    }

    /// Documents the exact regression this task fixes: calling the add-only
    /// and remove-only wrappers *separately* for one logical
    /// add-and-remove update — the shape `apply_requirement_ids_diff` used
    /// before review round 2 — writes the task file twice. The combined
    /// `apply_requirement_links` call above
    /// (`combined_add_and_remove_updates_both_sub_items_in_one_call`) does
    /// the same logical change in one write. Both wrappers delegate to
    /// `apply_requirement_links` internally, so this is a live comparison
    /// against the current code, not a frozen snapshot of removed code.
    #[test]
    fn separate_add_then_remove_calls_write_the_task_file_twice() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());

        make_doc_with_sub_item(&handoff, "doc-a", "req-a", "REQ-A", Vec::new());
        make_doc_with_sub_item(&handoff, "doc-b", "req-b", "REQ-B", vec!["t1".to_string()]);
        let task_dir = make_task(&handoff, "t1", &[("doc-b", "REQ-B")]);
        let writes_before = task_file_write_count(&task_dir);

        link_requirements_to_task(&handoff, "t1", &["REQ-A".to_string()]).unwrap();
        unlink_requirements_from_task(&handoff, "t1", &["REQ-B".to_string()]).unwrap();

        assert_eq!(
            task_file_write_count(&task_dir) - writes_before,
            2,
            "two separate calls for one logical add+remove still cost two writes — this is \
             exactly why apply_requirement_ids_diff must call apply_requirement_links once \
             instead"
        );
    }

    #[test]
    fn empty_add_and_remove_is_a_no_op_and_does_not_write() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        let task_dir = make_task(&handoff, "t1", &[]);
        let writes_before = task_file_write_count(&task_dir);

        let warnings =
            apply_requirement_links(&handoff, "t1", &[], &[], &HashMap::new(), &mut None).unwrap();

        assert!(warnings.is_empty());
        assert_eq!(task_file_write_count(&task_dir) - writes_before, 0);
    }

    // -- M2-04: TaskLink.baseline_hash (wiki/260 §2.3/§3.2/§4.11) --

    fn make_doc_with_def_hash(
        handoff: &std::path::Path,
        doc_id: &str,
        slug: &str,
        stable_id: &str,
        def_hash: Option<&str>,
    ) {
        let mut doc = DocMetadata::new(
            doc_id.to_string(),
            slug.to_string(),
            "Test Doc".to_string(),
            "spec".to_string(),
            chrono::Utc::now().to_rfc3339(),
        );
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            items: vec![VerificationItem {
                fragment_seq: Some(1),
                heading: "Section 1".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "section".to_string(),
                sub_items: vec![SubItem {
                    index: 0,
                    description: "req".to_string(),
                    stable_id: Some(stable_id.to_string()),
                    def_hash: def_hash.map(str::to_string),
                    ..Default::default()
                }],
                label: None,
            }],
        });
        write_doc(handoff, &doc).unwrap();
    }

    fn requirement_link<'a>(links: &'a [TaskLink], stable_id: &str) -> &'a TaskLink {
        links
            .iter()
            .find(|l| l.link_type == "requirement" && l.label.as_deref() == Some(stable_id))
            .unwrap_or_else(|| panic!("no requirement link for {stable_id}: {links:?}"))
    }

    /// wiki/260 §2.3/§3.2 (M2-04): `update_task(requirement_ids=[...])`
    /// adding a brand-new link records `TaskLink.baseline_hash` from the
    /// linked `SubItem`'s current `def_hash` — the `task` suspect baseline.
    #[test]
    fn adding_a_requirement_link_records_baseline_hash_from_current_def_hash() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_def_hash(&handoff, "doc-a", "req-a", "REQ-A", Some("defhash123"));
        let task_dir = make_task(&handoff, "t1", &[]);

        apply_requirement_links(
            &handoff,
            "t1",
            &["REQ-A".to_string()],
            &[],
            &HashMap::new(),
            &mut None,
        )
        .unwrap();

        let (data, _status) = read_task(&task_dir).unwrap().unwrap();
        let link = requirement_link(&data.task_links, "REQ-A");
        assert_eq!(link.baseline_hash.as_deref(), Some("defhash123"));
    }

    /// §7 (back-compat): a linked item with no `def_hash` yet (never synced
    /// by an M2-02-or-later binary) gets an unbaselined link — `None`, never
    /// a placeholder — exactly like a pre-M2 link.
    #[test]
    fn adding_a_requirement_link_to_an_item_with_no_def_hash_yet_stays_unbaselined() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_def_hash(&handoff, "doc-a", "req-a", "REQ-A", None);
        let task_dir = make_task(&handoff, "t1", &[]);

        apply_requirement_links(
            &handoff,
            "t1",
            &["REQ-A".to_string()],
            &[],
            &HashMap::new(),
            &mut None,
        )
        .unwrap();

        let (data, _status) = read_task(&task_dir).unwrap().unwrap();
        let link = requirement_link(&data.task_links, "REQ-A");
        assert_eq!(link.baseline_hash, None);
    }

    /// §2.5 ("role 変更では保持"): changing only the role of an already-
    /// linked requirement (membership unchanged) never touches the
    /// previously-recorded `baseline_hash`.
    #[test]
    fn role_only_change_preserves_the_recorded_baseline_hash() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_def_hash(&handoff, "doc-a", "req-a", "REQ-A", Some("defhash123"));
        let task_dir = make_task(&handoff, "t1", &[]);
        apply_requirement_links(
            &handoff,
            "t1",
            &["REQ-A".to_string()],
            &[],
            &HashMap::new(),
            &mut None,
        )
        .unwrap();

        apply_requirement_role_changes(
            &handoff,
            "t1",
            None,
            &[("REQ-A".to_string(), "executes".to_string())],
        )
        .unwrap();

        let (data, _status) = read_task(&task_dir).unwrap().unwrap();
        let link = requirement_link(&data.task_links, "REQ-A");
        assert_eq!(link.role.as_deref(), Some("executes"));
        assert_eq!(
            link.baseline_hash.as_deref(),
            Some("defhash123"),
            "a role-only change must never touch baseline_hash"
        );
    }
}

/// t360.7 (wiki/220 §2.5 full rebuild / §4.3 r3): `rebuild_item_task_ids_full`
/// is the expensive, all-tasks-scanning repair reserved for `trace_report`
/// self-repair — gated on the `tasks_*` input fingerprint so calling it twice
/// in a row with no task changes in between is a no-op.
#[cfg(test)]
mod full_rebuild_tests {
    use super::*;
    use crate::storage::docs::{write_doc, DocMetadata, SubItem, Verification, VerificationItem};
    use crate::storage::tasks::{write_task, TaskData, TaskLink};

    fn setup_handoff(tmp: &std::path::Path) -> std::path::PathBuf {
        let handoff = tmp.join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).unwrap();
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        handoff
    }

    fn make_task_with_links(handoff: &std::path::Path, id: &str, req_links: &[(&str, &str)]) {
        let task_dir = handoff.join("tasks").join(id);
        std::fs::create_dir_all(&task_dir).unwrap();
        let task_links: Vec<TaskLink> = req_links
            .iter()
            .map(|(doc_id, stable_id)| TaskLink {
                target: doc_id.to_string(),
                link_type: "requirement".to_string(),
                label: Some(stable_id.to_string()),
                ..Default::default()
            })
            .collect();
        let data = TaskData {
            id: id.to_string(),
            title: format!("Task {id}"),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links,
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: std::collections::HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();
    }

    fn make_doc_with_sub_item(
        handoff: &std::path::Path,
        doc_id: &str,
        slug: &str,
        stable_id: &str,
        task_ids: Vec<String>,
    ) {
        let mut doc = DocMetadata::new(
            doc_id.to_string(),
            slug.to_string(),
            "Test Doc".to_string(),
            "spec".to_string(),
            chrono::Utc::now().to_rfc3339(),
        );
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            items: vec![VerificationItem {
                fragment_seq: Some(1),
                heading: "Section 1".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "section".to_string(),
                sub_items: vec![SubItem {
                    index: 0,
                    description: "req".to_string(),
                    stable_id: Some(stable_id.to_string()),
                    task_ids,
                    ..Default::default()
                }],
                label: None,
            }],
        });
        write_doc(handoff, &doc).unwrap();
    }

    fn sub_item_task_ids(handoff: &std::path::Path, slug: &str) -> Vec<String> {
        let doc = read_doc(handoff, slug).unwrap().unwrap();
        doc.verification.unwrap().items[0].sub_items[0]
            .task_ids
            .clone()
    }

    /// The task side (`TaskData.task_links`) is the source of truth (D3):
    /// a `SubItem.task_ids` that has drifted out of sync (here, missing t1
    /// entirely and carrying a stale "ghost" task_id) is corrected by a full
    /// rebuild.
    #[test]
    fn full_rebuild_recomputes_task_ids_from_task_links_source_of_truth() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_task_with_links(&handoff, "t1", &[("doc-a", "REQ-A")]);
        make_doc_with_sub_item(
            &handoff,
            "doc-a",
            "req-a",
            "REQ-A",
            vec!["ghost".to_string()],
        );

        let outcome = rebuild_item_task_ids_full(&handoff).unwrap();

        assert!(outcome.ran, "must run when no prior fingerprint exists");
        assert_eq!(outcome.sub_items_changed, 1);
        assert_eq!(sub_item_task_ids(&handoff, "req-a"), vec!["t1".to_string()]);
    }

    /// A requirement `REQ-A` listing `t1`, which links it, beside a task file
    /// that does not parse.
    fn with_a_corrupt_task(handoff: &std::path::Path) {
        make_task_with_links(handoff, "t1", &[("doc-a", "REQ-A")]);
        make_doc_with_sub_item(handoff, "doc-a", "req-a", "REQ-A", Vec::new());
        let broken = handoff.join("tasks").join("t2");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("_task.todo.json"), "{ broken").unwrap();
    }

    #[test]
    fn self_repair_fails_rather_than_rebuild_from_a_partial_task_set() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        with_a_corrupt_task(&handoff);

        let Err(error) = rebuild_item_task_ids_full(&handoff) else {
            panic!("a partial task set was accepted");
        };

        assert!(
            format!("{error:#}").contains("_task.todo.json"),
            "{error:#}"
        );
        assert!(sub_item_task_ids(&handoff, "req-a").is_empty());
    }

    /// Making a task readable again need not change the tasks fingerprint, so
    /// recording it would make the next self-repair skip that task for good.
    #[test]
    fn an_incomplete_repair_records_no_rebuild_fingerprint() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        with_a_corrupt_task(&handoff);

        let repaired = repair_task_ids_and_dev_stage(&handoff, false).unwrap();

        assert_eq!(repaired.outcome.sub_items_changed, 1, "the repair ran");
        assert!(read_task_ids_rebuild_fingerprint(&handoff)
            .unwrap()
            .is_none());
    }

    /// t360.20.36: `label` (the stable_id) is the only join key of a
    /// requirement `task_links` entry (t360.7) — a pre-M1 link whose `target`
    /// (the owning-document hint) is empty must still be seen by the
    /// task-side scan. (`link_task`'s old doc-scoped baseline scan that
    /// matched on `target` was removed at the M3 release.)
    #[test]
    fn the_task_scan_sees_a_legacy_link_with_an_empty_target() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_task_with_links(&handoff, "t1", &[("", "REQ-A")]);

        let scan = TaskScan::load_complete(&handoff.join("tasks")).unwrap();

        assert_eq!(
            scan.tasks
                .get("REQ-A")
                .map(|s| s.keys().cloned().collect::<Vec<_>>()),
            Some(vec!["t1".to_string()])
        );
    }

    /// Calling it a second time with no task changes in between must be a
    /// no-op (§4.3 r3 fingerprint gate: only `trace_report` self-repair /
    /// explicit repair, and only when `tasks_*` differs from last time).
    #[test]
    fn full_rebuild_is_a_no_op_when_tasks_fingerprint_is_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_task_with_links(&handoff, "t1", &[("doc-a", "REQ-A")]);
        make_doc_with_sub_item(&handoff, "doc-a", "req-a", "REQ-A", Vec::new());

        let first = rebuild_item_task_ids_full(&handoff).unwrap();
        assert!(first.ran);

        let second = rebuild_item_task_ids_full(&handoff).unwrap();
        assert!(
            !second.ran,
            "a second call with no task changes must be a no-op"
        );
    }

    /// Round-2 rework MINOR fix: the fingerprint gate compares *both*
    /// `tasks_max_mtime_ns` AND `tasks_count` (§4.3 r3, done_criteria calls
    /// out both fields explicitly) — but the only fingerprint-change test
    /// above (`full_rebuild_runs_again_after_tasks_fingerprint_changes`) adds
    /// a new task file, which moves both fields together, so a mutation that
    /// dropped the `tasks_count` half of the comparison (keeping only
    /// `tasks_max_mtime_ns`) still passed all three prior tests. This test
    /// isolates the `tasks_count`-only-changed branch: it *removes* the
    /// task with the smaller (non-max) mtime, so `tasks_max_mtime_ns` is
    /// unchanged (the remaining task's file was never touched) while
    /// `tasks_count` drops from 2 to 1.
    #[test]
    fn full_rebuild_runs_again_when_only_tasks_count_changes_but_max_mtime_does_not() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        // t1 is written first (smaller mtime) and carries the link under
        // test; t2 is written after a delay so it alone holds the max mtime.
        make_task_with_links(&handoff, "t1", &[("doc-a", "REQ-A")]);
        std::thread::sleep(std::time::Duration::from_millis(20));
        make_task_with_links(&handoff, "t2", &[]);
        make_doc_with_sub_item(&handoff, "doc-a", "req-a", "REQ-A", Vec::new());

        let first = rebuild_item_task_ids_full(&handoff).unwrap();
        assert!(first.ran);
        assert_eq!(sub_item_task_ids(&handoff, "req-a"), vec!["t1".to_string()]);

        let tasks_dir = handoff.join("tasks");
        let before = stat_tasks_input(&tasks_dir).unwrap();

        // Remove t1 (the non-max-mtime task): tasks_count drops 2 -> 1, but
        // tasks_max_mtime_ns is unaffected because t2's file is untouched.
        std::fs::remove_dir_all(tasks_dir.join("t1")).unwrap();

        let after = stat_tasks_input(&tasks_dir).unwrap();
        assert_eq!(
            after.0, before.0,
            "tasks_max_mtime_ns must be unchanged by removing the non-max task"
        );
        assert_eq!(after.1, before.1 - 1, "tasks_count must drop by one");

        let second = rebuild_item_task_ids_full(&handoff).unwrap();
        assert!(
            second.ran,
            "tasks_count alone changed (max_mtime unchanged); a full rebuild must still run"
        );
        assert_eq!(
            sub_item_task_ids(&handoff, "req-a"),
            Vec::<String>::new(),
            "t1's link must be gone from the rebuilt task_ids after t1 was removed"
        );
    }

    /// Once a task changes (moving the `tasks_*` fingerprint), a subsequent
    /// call runs again and reflects the new state.
    #[test]
    fn full_rebuild_runs_again_after_tasks_fingerprint_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_task_with_links(&handoff, "t1", &[("doc-a", "REQ-A")]);
        make_doc_with_sub_item(&handoff, "doc-a", "req-a", "REQ-A", Vec::new());

        let first = rebuild_item_task_ids_full(&handoff).unwrap();
        assert!(first.ran);
        assert_eq!(sub_item_task_ids(&handoff, "req-a"), vec!["t1".to_string()]);

        // A new task linking the same requirement changes tasks_count.
        make_task_with_links(&handoff, "t2", &[("doc-a", "REQ-A")]);
        let second = rebuild_item_task_ids_full(&handoff).unwrap();
        assert!(second.ran, "tasks_count changed; must run again");
        let ids = sub_item_task_ids(&handoff, "req-a");
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"t1".to_string()));
        assert!(ids.contains(&"t2".to_string()));
    }

    /// t360.42 S5 (M1 adversarial review): a `SubItem.task_ids` that is
    /// membership-identical to the source-of-truth set, but stored in a
    /// different order (e.g. `["t2", "t1"]` from insertion order, vs.
    /// `expected`'s sorted `["t1", "t2"]`), must NOT be reported as drift —
    /// no sub_item/doc rewrite, `sub_items_changed == 0` — even though this
    /// call's `tasks_*` fingerprint has genuinely moved (so `ran` is still
    /// `true`).
    #[test]
    fn full_rebuild_does_not_report_false_drift_for_order_only_difference() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_task_with_links(&handoff, "t1", &[("doc-a", "REQ-A")]);
        make_task_with_links(&handoff, "t2", &[("doc-a", "REQ-A")]);
        // Seed task_ids in reverse-sorted (insertion) order — membership is
        // identical to {t1, t2}, only the order differs from the sorted
        // `BTreeSet`-derived `expected` the full rebuild computes.
        make_doc_with_sub_item(
            &handoff,
            "doc-a",
            "req-a",
            "REQ-A",
            vec!["t2".to_string(), "t1".to_string()],
        );

        let outcome = rebuild_item_task_ids_full(&handoff).unwrap();

        assert!(outcome.ran, "must run when no prior fingerprint exists");
        assert_eq!(
            outcome.sub_items_changed, 0,
            "an order-only difference must not count as drift"
        );
        assert_eq!(
            outcome.docs_changed, 0,
            "an order-only difference must not mark the document dirty"
        );
    }

    fn make_task_with_doc_link(handoff: &std::path::Path, id: &str, doc_id: &str) {
        let task_dir = handoff.join("tasks").join(id);
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: id.to_string(),
            title: format!("Task {id}"),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links: vec![TaskLink {
                target: doc_id.to_string(),
                link_type: "doc".to_string(),
                label: Some("Test Doc".to_string()),
                ..Default::default()
            }],
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: std::collections::HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();
    }

    /// A plain (no verification matrix) document, so the doc-level
    /// `task_ids` repair below is exercised independently of the per-SubItem
    /// one.
    fn make_plain_doc(handoff: &std::path::Path, doc_id: &str, slug: &str, task_ids: Vec<String>) {
        let mut doc = DocMetadata::new(
            doc_id.to_string(),
            slug.to_string(),
            "Test Doc".to_string(),
            "spec".to_string(),
            chrono::Utc::now().to_rfc3339(),
        );
        doc.task_ids = task_ids;
        write_doc(handoff, &doc).unwrap();
    }

    fn doc_task_ids(handoff: &std::path::Path, slug: &str) -> Vec<String> {
        read_doc(handoff, slug).unwrap().unwrap().task_ids
    }

    /// M2-15 (wiki/260 §4.8/FR-601): the document-level counterpart of
    /// `full_rebuild_recomputes_task_ids_from_task_links_source_of_truth`
    /// above — but **append-only**, unlike the per-SubItem rebuild: a
    /// pre-existing id with no matching `TaskLink{doc}` (`"manual-extra"`,
    /// simulating a hand-added or no-longer-resolvable entry) must survive
    /// the rescan untouched, while the task side's own link (`t1`) is
    /// appended.
    #[test]
    fn full_rebuild_appends_doc_task_ids_without_removing_unmatched_existing_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_task_with_doc_link(&handoff, "t1", "doc-a");
        make_plain_doc(
            &handoff,
            "doc-a",
            "plain-a",
            vec!["manual-extra".to_string()],
        );

        let outcome = rebuild_item_task_ids_full(&handoff).unwrap();

        assert!(outcome.ran);
        assert_eq!(
            outcome.doc_task_ids_appended, 1,
            "doc-a's task_ids gained t1 this rescan"
        );
        let mut ids = doc_task_ids(&handoff, "plain-a");
        ids.sort();
        assert_eq!(
            ids,
            vec!["manual-extra".to_string(), "t1".to_string()],
            "the unmatched pre-existing id must survive, and t1 must be appended"
        );
    }

    /// A no-op rescan (task side already agrees with `doc.task_ids`) must not
    /// report any doc-level append and must not rewrite the document.
    #[test]
    fn full_rebuild_does_not_report_doc_task_ids_append_when_already_in_agreement() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_task_with_doc_link(&handoff, "t1", "doc-a");
        make_plain_doc(&handoff, "doc-a", "plain-a", vec!["t1".to_string()]);

        let outcome = rebuild_item_task_ids_full(&handoff).unwrap();

        assert!(outcome.ran);
        assert_eq!(outcome.doc_task_ids_appended, 0);
        assert_eq!(outcome.docs_changed, 0);
    }
}

/// M0-b (wiki/220-vmodel-integration-design.md §4.2, FR-105): a `stable_id`
/// is only guaranteed unique *within* one document (`derive_stable_id`'s
/// `existing_ids` collision check never sees other documents). These tests
/// build two documents that independently carry the same `stable_id` and
/// confirm the corpus-wide collision report (`collect_all_stable_ids`) and
/// the ambiguous-resolution behavior (`resolve_stable_ids_in`,
/// `apply_requirement_links`) this task adds around that pre-existing gap.
#[cfg(test)]
mod stable_id_collision_tests {
    use super::*;
    use crate::storage::docs::{write_doc, DocMetadata, SubItem, Verification, VerificationItem};
    use crate::storage::tasks::{write_task, TaskData};

    fn setup_handoff(tmp: &std::path::Path) -> std::path::PathBuf {
        let handoff = tmp.join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).unwrap();
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        handoff
    }

    fn make_doc_with_sub_item(
        handoff: &std::path::Path,
        doc_id: &str,
        slug: &str,
        stable_id: &str,
    ) {
        let mut doc = DocMetadata::new(
            doc_id.to_string(),
            slug.to_string(),
            "Test Doc".to_string(),
            "spec".to_string(),
            chrono::Utc::now().to_rfc3339(),
        );
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            items: vec![VerificationItem {
                fragment_seq: Some(1),
                heading: "Section 1".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "section".to_string(),
                sub_items: vec![SubItem {
                    index: 0,
                    description: "req".to_string(),
                    stable_id: Some(stable_id.to_string()),
                    ..Default::default()
                }],
                label: None,
            }],
        });
        write_doc(handoff, &doc).unwrap();
    }

    fn make_task(handoff: &std::path::Path, id: &str) -> std::path::PathBuf {
        let task_dir = handoff.join("tasks").join(id);
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: id.to_string(),
            title: format!("Task {id}"),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links: Vec::new(),
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: std::collections::HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();
        task_dir
    }

    #[test]
    fn collect_all_stable_ids_reports_every_document_that_owns_an_id() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_sub_item(&handoff, "doc-a", "req-a", "DUP-1");
        make_doc_with_sub_item(&handoff, "doc-b", "req-b", "DUP-1");
        make_doc_with_sub_item(&handoff, "doc-c", "req-c", "UNIQUE-1");

        let docs = read_all_docs(&handoff).unwrap();
        let all = collect_all_stable_ids(&docs);

        let mut dup_owners = all.get("DUP-1").expect("DUP-1 must be present").clone();
        dup_owners.sort();
        assert_eq!(dup_owners, vec!["doc-a".to_string(), "doc-b".to_string()]);
        assert_eq!(all.get("UNIQUE-1").unwrap().len(), 1);
    }

    #[test]
    fn resolve_stable_ids_in_reports_id_owned_by_two_documents_as_ambiguous() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_sub_item(&handoff, "doc-a", "req-a", "DUP-1");
        make_doc_with_sub_item(&handoff, "doc-b", "req-b", "DUP-1");
        make_doc_with_sub_item(&handoff, "doc-c", "req-c", "UNIQUE-1");

        let docs = read_all_docs(&handoff).unwrap();
        let (resolved, unresolved, ambiguous) = resolve_stable_ids_in(
            &docs,
            &[
                "DUP-1".to_string(),
                "UNIQUE-1".to_string(),
                "MISSING-1".to_string(),
            ],
        );

        assert_eq!(ambiguous, vec!["DUP-1".to_string()]);
        assert_eq!(unresolved, vec!["MISSING-1".to_string()]);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].stable_id, "UNIQUE-1");
        assert!(
            !resolved.iter().any(|r| r.stable_id == "DUP-1"),
            "an ambiguous id must not be linked to either owning document: {resolved:?}"
        );
    }

    #[test]
    fn apply_requirement_links_warns_ambiguous_stable_id_and_links_neither_document() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_sub_item(&handoff, "doc-a", "req-a", "DUP-1");
        make_doc_with_sub_item(&handoff, "doc-b", "req-b", "DUP-1");
        make_task(&handoff, "t1");

        let warnings = apply_requirement_links(
            &handoff,
            "t1",
            &["DUP-1".to_string()],
            &[],
            &HashMap::new(),
            &mut None,
        )
        .unwrap();

        assert!(
            warnings
                .iter()
                .any(|w| w.contains("ambiguous") && w.contains("DUP-1")),
            "warnings={warnings:?}"
        );
        let doc_a = read_doc(&handoff, "req-a").unwrap().unwrap();
        assert!(doc_a.verification.unwrap().items[0].sub_items[0]
            .task_ids
            .is_empty());
        let doc_b = read_doc(&handoff, "req-b").unwrap().unwrap();
        assert!(doc_b.verification.unwrap().items[0].sub_items[0]
            .task_ids
            .is_empty());
    }

    #[test]
    fn cross_document_collision_warning_reports_other_document_but_none_for_own() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = setup_handoff(tmp.path());
        make_doc_with_sub_item(&handoff, "doc-a", "req-a", "DUP-1");
        make_doc_with_sub_item(&handoff, "doc-b", "req-b", "DUP-1");

        // Another document already owns DUP-1 -> warns.
        let warning = cross_document_collision_warning(&handoff, "doc-a", "DUP-1").unwrap();
        assert!(
            warning.is_some(),
            "expected a warning for a cross-document duplicate"
        );
        assert!(warning.unwrap().contains("doc-b"));

        // An id nobody else owns -> no warning, even for the doc that owns it.
        let warning = cross_document_collision_warning(&handoff, "doc-a", "NOBODY-ELSE").unwrap();
        assert!(warning.is_none());
    }
}

/// t370.12 (wiki/240-performance-design.md §4 P-M1, PR-4): `set_dev_stage` /
/// `link_task` only ever mutate `SubItem`/`VerificationItem` metadata
/// fields, never the document body or a section's `content_hash` — so
/// resolving the document lazily (no `lexsim::content_hash` pass at read
/// time) and reusing this process's already-proven `content_hash` at write
/// time (both paid, pre-fix, on every call at JA scale) must not cost a
/// single `lexsim::content_hash` call once the doc's hash has been proven
/// once. `check`/`check_all` still need a real per-section hash
/// (`content_hash_at_verify`) and must be unaffected.
#[cfg(test)]
mod doc_verify_hash_reuse_tests {
    use super::*;
    use crate::storage::docs::{
        doc_body_path, hash_compute_count, write_doc_with_body, DocMetadata, SubItem, Verification,
        VerificationItem,
    };

    fn ctx(handoff: PathBuf) -> HandlerContext {
        HandlerContext {
            agent_id: None,
            project_dir: handoff.parent().unwrap().to_path_buf(),
            handoff_dir: handoff,
        }
    }

    fn setup() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        (tmp, handoff)
    }

    /// t370.15 (PR-4, wiki/240-performance-design.md §6): the value a fresh
    /// hashed read now composes for `body`'s whole-document `content_hash`
    /// (section-hash composition scheme, not a direct
    /// `lexsim::content_hash(whole_body)` pass) — mirrors
    /// `storage::docs::mod::tests::expected_content_hash`.
    fn expected_content_hash(body: &str) -> String {
        let split_doc = split(body, crate::storage::docs::split::DEFAULT_SPLIT_LEVEL).unwrap();
        let sections = compute_sections(&split_doc, true);
        compose_doc_hash(&sections)
    }

    /// Writes a document the way `doc_save` would: `content_hash` already
    /// computed against `body` before the write, so the on-disk value (and
    /// this process's trusted-hash cache entry for it) is proven-correct —
    /// mirrors the state any real document is in immediately after a save.
    fn seed_doc(handoff: &Path, body: &str) {
        let mut doc = DocMetadata::new(
            "doc-1".to_string(),
            "hash-reuse".to_string(),
            "Hash Reuse Test Doc".to_string(),
            "spec".to_string(),
            chrono::Utc::now().to_rfc3339(),
        );
        doc.sections = compute_sections(&split(body, doc.split_level).unwrap(), false);
        doc.content_hash = Some(lexsim::content_hash(body));
        doc.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            items: vec![VerificationItem {
                fragment_seq: Some(1),
                heading: "Section 1".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "section".to_string(),
                sub_items: vec![SubItem {
                    index: 0,
                    description: "Test requirement".to_string(),
                    stable_id: Some("C01-1.1".to_string()),
                    dev_stage: Some("not_started".to_string()),
                    ..Default::default()
                }],
                label: None,
            }],
        });
        write_doc_with_body(handoff, &doc, body).unwrap();
    }

    #[test]
    fn set_dev_stage_does_not_recompute_content_hash_once_proven() {
        let (_tmp, handoff) = setup();
        let body = "# Doc\n\n## Section 1\n\nBody one.\n";
        seed_doc(&handoff, body);
        let path = doc_body_path(&handoff, "hash-reuse");
        let before = hash_compute_count(&path);

        let result = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({
                "doc_id": "hash-reuse", "action": "set_dev_stage",
                "fragment_seq": 1, "sub_item_index": 0, "dev_stage": "in_progress",
            }),
        )
        .unwrap();
        assert!(result.contains("doc-1"));

        assert_eq!(
            hash_compute_count(&path),
            before,
            "set_dev_stage must resolve the document lazily and reuse the already-proven \
             content_hash at write time, never recomputing lexsim::content_hash"
        );

        // Correctness: the persisted content_hash must still be right.
        let reread = read_doc_hashed(&handoff, "hash-reuse").unwrap().unwrap();
        assert_eq!(
            reread.content_hash.as_deref(),
            Some(expected_content_hash(body).as_str())
        );
        assert_eq!(
            reread.verification.unwrap().items[0].sub_items[0]
                .dev_stage
                .as_deref(),
            Some("in_progress")
        );
    }

    /// Regression guard: `check` still needs a trustworthy per-section
    /// `content_hash` for `content_hash_at_verify` — it must keep using the
    /// hashed resolve path (unaffected by this task's laziness change).
    #[test]
    fn check_action_still_records_a_real_content_hash_at_verify() {
        let (_tmp, handoff) = setup();
        let body = "# Doc\n\n## Section 1\n\nBody one.\n";
        seed_doc(&handoff, body);

        handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({
                "doc_id": "hash-reuse", "action": "check",
                "sub_item_id": "C01-1.1",
            }),
        )
        .unwrap();

        let reread = read_doc_hashed(&handoff, "hash-reuse").unwrap().unwrap();
        let sub = &reread.verification.unwrap().items[0].sub_items[0];
        assert_eq!(sub.status, "verified");
    }

    /// t370.12 rework (MINOR, integration feedback round 1): `need_hash`
    /// must be a deny-list (default to needing a hash, with a short,
    /// explicit list of actions proven never to read one) rather than an
    /// allow-list (default to *not* needing one) — an allow-list silently
    /// defaults any future action added to `handle_doc_verify`'s match block
    /// to the lazy (no-hash) path unless a developer remembers to add it
    /// here too. `"check"`/`"check_all"` are the only two actions that read
    /// a section's `content_hash` (for `content_hash_at_verify`); every
    /// other currently-known action, plus anything not yet written, must
    /// default to `true`.
    #[test]
    fn action_needs_content_hash_defaults_to_true_for_unknown_actions() {
        assert!(action_needs_content_hash("check"));
        assert!(action_needs_content_hash("check_all"));
        assert!(
            action_needs_content_hash("some_future_action_not_yet_written"),
            "an action this function doesn't recognize must default to needing a hash, not \
             silently skip it"
        );
        for safe in [
            "generate",
            "skip",
            "uncheck",
            "sync",
            "set_refs",
            "set_dev_stage",
            "set_priority",
            "add_item",
            "backfill_stable_ids",
            "suggest_refs",
        ] {
            assert!(
                !action_needs_content_hash(safe),
                "{safe} is proven to never read a content_hash and must stay on the lazy path"
            );
        }
    }
}

/// wiki/220-vmodel-integration-design.md §2.4, M1 t360.6: `sync_layer_items`
/// wired into `doc_save`/`doc_update_section`/`doc_verify(action="sync")`.
#[cfg(test)]
mod layer_sync_wiring_tests {
    use super::*;
    use crate::storage::docs::read_doc_hashed;

    fn ctx(handoff: PathBuf) -> HandlerContext {
        HandlerContext {
            agent_id: None,
            project_dir: handoff.parent().unwrap().to_path_buf(),
            handoff_dir: handoff,
        }
    }

    fn setup() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        (tmp, handoff)
    }

    #[test]
    fn a_task_id_delta_is_applied_to_the_file_not_to_a_cached_copy() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let task_dir = handoff.join("tasks").join("t1-task");
        std::fs::create_dir_all(&task_dir).unwrap();
        std::fs::write(
            task_dir.join("_task.todo.json"),
            r#"{"id":"t1","title":"Task"}"#,
        )
        .unwrap();
        let saved: Value = serde_json::from_str(
            &handle_doc_save(
                &c,
                &json!({"slug": "spec", "title": "Spec", "tags": ["aaaa"], "body": "# Spec\n"}),
            )
            .unwrap(),
        )
        .unwrap();
        let doc_id = saved["doc_id"].as_str().unwrap();
        find_doc_by_id(&handoff, doc_id).unwrap();

        // Another writer: same length, same timestamp.
        let path = handoff.join("docs").join("_doc.spec.md");
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("- aaaa", "- bbbb")).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();

        handle_doc_save(&c, &json!({"doc_id": doc_id, "add_task_ids": ["t1"]})).unwrap();

        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("- bbbb"), "{written}");
        assert!(written.contains("- t1"), "{written}");
    }

    /// `VALID_DOC_TYPES` is the storage-layer default vocabulary, not an
    /// enforced enum: `doc_save` stores any `doc_type` string verbatim (only the
    /// MCP tool schema advertises the default set), so a project-specific type
    /// round-trips.
    #[test]
    fn doc_save_accepts_a_doc_type_outside_valid_doc_types() {
        let (_tmp, handoff) = setup();
        let custom = "runbook";
        assert!(!crate::storage::docs::model::VALID_DOC_TYPES.contains(&custom));

        let result = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "ops-runbook",
                "title": "Ops runbook",
                "body": "# Ops runbook\n\nSteps.\n",
                "doc_type": custom,
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(out["doc_type"], custom);
        let doc = read_doc_hashed(&handoff, "ops-runbook").unwrap().unwrap();
        assert_eq!(doc.doc_type, custom);
    }

    /// `doc_save(layer=...)` with a body must populate `verification` from
    /// the body's item headings — the timing rule in §2.4 ("実行タイミング:
    /// doc_save (...) の最後").
    #[test]
    fn doc_save_with_layer_syncs_body_items_into_verification() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n### SPEC-001 Lockout\n\n- priority: P1\n\nBody.\n";
        let result = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&result).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap();

        let doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
        assert_eq!(doc.id, doc_id);
        let v = doc
            .verification
            .expect("layer doc_save must sync a verification matrix");
        let sub = v
            .items
            .iter()
            .flat_map(|i| i.sub_items.iter())
            .find(|s| s.stable_id.as_deref() == Some("SPEC-001"))
            .expect("SPEC-001 synced from body");
        assert_eq!(sub.origin.as_deref(), Some("body"));
        assert_eq!(sub.priority.as_deref(), Some("P1"));
        assert_eq!(sub.category, "requirement");
        assert!(doc.source.body_raw_hash.is_some());
    }

    // -- requirement tree create-time validation (SPEC-TREE-002) --

    fn save_layer(handoff: &Path, slug: &str, layer: &str, body: &str) -> Result<String> {
        handle_doc_save(
            &ctx(handoff.to_path_buf()),
            &json!({"slug": slug, "title": slug, "body": body, "layer": layer}),
        )
    }

    #[test]
    fn doc_save_syncs_parent_declarations_and_accepts_a_dag() {
        let (_tmp, handoff) = setup();
        let body = "# Req\n\n### REQ-001 Root\n\nR.\n\n### REQ-002 Other root\n\nR.\n\n\
                    ### REQ-003 Shared\n\n- parent: REQ-001, REQ-002\n- order@REQ-002: 2\n\nS.\n";
        save_layer(&handoff, "req-doc", "requirement", body).unwrap();
        let doc = read_doc_hashed(&handoff, "req-doc").unwrap().unwrap();
        let sub = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items)
            .find(|s| s.stable_id.as_deref() == Some("REQ-003"))
            .unwrap();
        assert_eq!(sub.tree_parents, vec!["REQ-001", "REQ-002"]);
        assert_eq!(sub.tree_order_per_parent.get("REQ-002"), Some(&2));
    }

    // -- orphaned_children on removal (SPEC-TREE-013) --

    fn orphaned_children(response: &str) -> Vec<String> {
        let v: Value = serde_json::from_str(response).unwrap();
        v.get("orphaned_children")
            .and_then(|o| o.as_array())
            .map(|a| a.iter().map(|s| s.as_str().unwrap().to_string()).collect())
            .unwrap_or_default()
    }

    /// Re-saves an existing `req-doc` with a new body (same document id).
    fn resave_req_doc(handoff: &Path, body: &str) -> String {
        let doc = read_doc_hashed(handoff, "req-doc").unwrap().unwrap();
        handle_doc_save(
            &ctx(handoff.to_path_buf()),
            &json!({"doc_id": doc.id, "body": body}),
        )
        .unwrap()
    }

    const TREE_BODY: &str = "# Req\n\n### REQ-001 Root\n\nR.\n\n### REQ-002 Other root\n\nR.\n\n\
        ### REQ-003 Only child\n\n- parent: REQ-001\n\nC.\n\n\
        ### REQ-004 Shared\n\n- parent: REQ-001, REQ-002\n\nS.\n";

    #[test]
    fn doc_save_reports_a_child_whose_only_parent_was_removed() {
        let (_tmp, handoff) = setup();
        save_layer(&handoff, "req-doc", "requirement", TREE_BODY).unwrap();
        // Drop REQ-001 (and nothing else).
        let body = "# Req\n\n### REQ-002 Other root\n\nR.\n\n\
            ### REQ-003 Only child\n\n- parent: REQ-001\n\nC.\n\n\
            ### REQ-004 Shared\n\n- parent: REQ-001, REQ-002\n\nS.\n";
        let out = resave_req_doc(&handoff, body);
        // REQ-003 lost its only parent; REQ-004 still has REQ-002.
        assert_eq!(orphaned_children(&out), vec!["REQ-003"], "{out}");
    }

    #[test]
    fn a_child_is_orphaned_only_once_every_parent_is_gone() {
        let (_tmp, handoff) = setup();
        save_layer(&handoff, "req-doc", "requirement", TREE_BODY).unwrap();
        let body = "# Req\n\n### REQ-003 Only child\n\n- parent: REQ-001\n\nC.\n\n\
            ### REQ-004 Shared\n\n- parent: REQ-001, REQ-002\n\nS.\n";
        let out = resave_req_doc(&handoff, body);
        assert_eq!(orphaned_children(&out), vec!["REQ-003", "REQ-004"], "{out}");
    }

    #[test]
    fn a_child_keeps_its_place_while_one_of_its_parents_survives() {
        let (_tmp, handoff) = setup();
        save_layer(&handoff, "req-doc", "requirement", TREE_BODY).unwrap();
        // Drop only REQ-002: REQ-004 still has REQ-001, REQ-003 never had it.
        let body = "# Req\n\n### REQ-001 Root\n\nR.\n\n\
            ### REQ-003 Only child\n\n- parent: REQ-001\n\nC.\n\n\
            ### REQ-004 Shared\n\n- parent: REQ-001, REQ-002\n\nS.\n";
        let out = resave_req_doc(&handoff, body);
        assert!(orphaned_children(&out).is_empty(), "{out}");
    }

    #[test]
    fn a_save_that_removes_no_parent_has_no_orphaned_children() {
        let (_tmp, handoff) = setup();
        save_layer(&handoff, "req-doc", "requirement", TREE_BODY).unwrap();
        let body = format!("{TREE_BODY}\n### REQ-005 New\n\nN.\n");
        let out = resave_req_doc(&handoff, &body);
        assert!(orphaned_children(&out).is_empty(), "{out}");
    }

    #[test]
    fn doc_update_section_reports_orphaned_children() {
        let (_tmp, handoff) = setup();
        let body = "# Req\n\n## Section A\n\n### REQ-001 Root\n\nR.\n\n\
            ## Section B\n\n### REQ-002 Child\n\n- parent: REQ-001\n\nC.\n";
        let saved = save_layer(&handoff, "req-doc", "requirement", body).unwrap();
        let doc_id = serde_json::from_str::<Value>(&saved).unwrap()["doc_id"]
            .as_str()
            .unwrap()
            .to_string();
        let doc = read_doc_hashed(&handoff, "req-doc").unwrap().unwrap();
        let seq = doc
            .sections
            .iter()
            .find(|s| s.heading == "Section A")
            .unwrap()
            .seq;
        let out = handle_doc_update_section(
            &ctx(handoff.clone()),
            &json!({"doc_id": doc_id, "seq": seq, "new_content": "## Section A\n\nEmptied.\n"}),
        )
        .unwrap();
        assert_eq!(orphaned_children(&out), vec!["REQ-002"], "{out}");
    }

    #[test]
    fn doc_save_rejects_tree_errors_and_writes_nothing() {
        let (_tmp, handoff) = setup();
        save_layer(
            &handoff,
            "spec-doc",
            "basic_spec",
            "# Spec\n\n### SPEC-001 Spec\n\nS.\n",
        )
        .unwrap();
        let cases = [
            ("self_parent", "### REQ-001 A\n\n- parent: REQ-001\n\nA.\n"),
            ("parent_dangling", "### REQ-001 A\n\n- parent: REQ-ZZZ\n\nA.\n"),
            ("parent_cross_layer", "### REQ-001 A\n\n- parent: SPEC-001\n\nA.\n"),
            (
                "tree_cycle",
                "### REQ-001 A\n\n- parent: REQ-002\n\nA.\n\n### REQ-002 B\n\n- parent: REQ-001\n\nB.\n",
            ),
        ];
        for (code, items) in cases {
            let err = save_layer(
                &handoff,
                "req-doc",
                "requirement",
                &format!("# Req\n\n{items}"),
            )
            .expect_err(code);
            let failed = err
                .downcast_ref::<TreeValidationFailed>()
                .unwrap_or_else(|| panic!("{code}: expected a structured tree failure: {err}"));
            let err = err.to_string();
            assert!(err.contains(code), "{code}: {err}");
            assert!(
                failed.errors.iter().any(|e| e.code.as_str() == code),
                "structured errors expected: {:?}",
                failed.errors
            );
            assert!(
                read_doc(&handoff, "req-doc").unwrap().is_none(),
                "{code}: a rejected save must create nothing"
            );
        }
    }

    #[test]
    fn doc_save_cycle_error_carries_the_path() {
        let (_tmp, handoff) = setup();
        let err = save_layer(
            &handoff,
            "req-doc",
            "requirement",
            "# Req\n\n### REQ-001 A\n\n- parent: REQ-002\n\nA.\n\n### REQ-002 B\n\n- parent: REQ-001\n\nB.\n",
        )
        .unwrap_err();
        let failed = err
            .downcast_ref::<TreeValidationFailed>()
            .expect("structured tree failure");
        let errors: Value = failed.errors_json();
        let cycle = errors
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["code"] == "tree_cycle")
            .expect("tree_cycle error");
        let path = cycle["path"].as_array().unwrap();
        assert_eq!(path.first(), path.last());
    }

    #[test]
    fn doc_save_rewrite_with_a_bad_parent_keeps_the_stored_body() {
        let (_tmp, handoff) = setup();
        let good = "# Req\n\n### REQ-001 A\n\nA.\n";
        save_layer(&handoff, "req-doc", "requirement", good).unwrap();
        let bad = "# Req\n\n### REQ-001 A\n\n- parent: REQ-GONE\n\nA.\n";
        let doc_id = read_doc(&handoff, "req-doc").unwrap().unwrap().id;
        let err = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({"doc_id": doc_id, "body": bad}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("parent_dangling"), "{err}");
        assert_eq!(read_doc_body(&handoff, "req-doc").unwrap().unwrap(), good);
    }

    #[test]
    fn doc_save_does_not_recheck_a_parent_that_was_already_declared() {
        let (_tmp, handoff) = setup();
        save_layer(
            &handoff,
            "parent-doc",
            "requirement",
            "# Req\n\n### REQ-900 Parent\n\nP.\n",
        )
        .unwrap();
        save_layer(
            &handoff,
            "child-doc",
            "requirement",
            "# Req\n\n### REQ-001 A\n\n- parent: REQ-900\n\nA.\n",
        )
        .unwrap();
        // The parent disappears (deleted document): REQ-001's parent now
        // dangles, as a legacy / hand-edited corpus would have.
        delete_doc(&handoff, "parent-doc").unwrap();

        let child_id = read_doc(&handoff, "child-doc").unwrap().unwrap().id;
        let edited = "# Req\n\n### REQ-001 A\n\n- parent: REQ-900\n\nEdited.\n";
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({"doc_id": child_id, "body": edited}),
        )
        .expect("an already-declared (legacy-invalid) parent must not block an edit");
    }

    #[test]
    fn doc_save_warns_about_a_dotted_heading_id_but_saves() {
        let (_tmp, handoff) = setup();
        let saved = save_layer(
            &handoff,
            "req-doc",
            "requirement",
            "# Req\n\n### REQ-1.2.3 Dotted\n\nBody.\n",
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("dotted_id")),
            "{out}"
        );
        assert!(read_doc(&handoff, "req-doc").unwrap().is_some());
    }

    #[test]
    fn doc_update_section_rejects_a_bad_parent_and_leaves_the_body_alone() {
        let (_tmp, handoff) = setup();
        let body = "# Req\n\n## Items\n\n### REQ-001 A\n\nA.\n";
        save_layer(&handoff, "req-doc", "requirement", body).unwrap();
        let doc = read_doc_hashed(&handoff, "req-doc").unwrap().unwrap();
        let seq = doc.sections.last().unwrap().seq;
        let err = handle_doc_update_section(
            &ctx(handoff.clone()),
            &json!({"doc_id": doc.id, "seq": seq,
                    "new_content": "## Items\n\n### REQ-001 A\n\n- parent: REQ-001\n\nA.\n"}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("self_parent"), "{err}");
        assert_eq!(read_doc_body(&handoff, "req-doc").unwrap().unwrap(), body);
    }

    /// wiki/270-vmodel-m3-design.md §3.2 (M3-03, FR-406): a layer sync that
    /// changes an item's `def_hash` must automatically reset `approval` back
    /// to `"draft"` when it was `"review"` or `"approved"` — but must leave
    /// `approved_hash` untouched (§2.3's "前回の承認時のハッシュ").
    #[test]
    fn layer_sync_auto_resets_approval_to_draft_when_def_hash_changes() {
        let (_tmp, handoff) = setup();
        let body_v1 = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody v1.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body_v1,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        // Approve the item directly (bypassing trace_update, to isolate this
        // test from that module).
        let original_def_hash = {
            let mut doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
            let v = doc.verification.as_mut().unwrap();
            let sub = v
                .items
                .iter_mut()
                .flat_map(|i| i.sub_items.iter_mut())
                .find(|s| s.stable_id.as_deref() == Some("SPEC-001"))
                .unwrap();
            sub.approval = Some("approved".to_string());
            sub.approved_hash = sub.def_hash.clone();
            sub.approved_by = Some("erika".to_string());
            sub.approved_at = Some("2026-10-01T00:00:00Z".to_string());
            let def_hash = sub.def_hash.clone();
            crate::storage::docs::write_doc(&handoff, &doc).unwrap();
            def_hash
        };

        // Edit the body text (changes def_hash) and save again.
        let body_v2 = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody v2, changed.\n";
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({"doc_id": doc_id, "body": body_v2}),
        )
        .unwrap();

        let doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
        let sub = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items.into_iter())
            .find(|s| s.stable_id.as_deref() == Some("SPEC-001"))
            .unwrap();
        assert_ne!(
            sub.def_hash, original_def_hash,
            "body edit must change def_hash"
        );
        assert_eq!(
            sub.approval.as_deref(),
            Some("draft"),
            "def_hash change must auto-reset approval to draft"
        );
        assert_eq!(
            sub.approved_hash, original_def_hash,
            "approved_hash must NOT be cleared by the automatic reset"
        );
        assert_eq!(sub.approved_by.as_deref(), Some("erika"));
    }

    /// Companion to the above: an item whose `def_hash` changes but whose
    /// `approval` was already `"draft"` (the common case) is left alone —
    /// no spurious write, no panic on an item that was never approved.
    #[test]
    fn layer_sync_leaves_draft_items_untouched_on_def_hash_change() {
        let (_tmp, handoff) = setup();
        let body_v1 = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody v1.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body_v1,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        let body_v2 = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody v2, changed.\n";
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({"doc_id": doc_id, "body": body_v2}),
        )
        .unwrap();

        let doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
        let sub = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items.into_iter())
            .find(|s| s.stable_id.as_deref() == Some("SPEC-001"))
            .unwrap();
        assert!(sub.approval.is_none());
    }

    /// A metadata-only `doc_save` (no `body`/`append_body`) on an already
    /// synced layer document, whose `.md` file was not hand-edited in
    /// between, must not re-run the parse+rebuild pass — the body's raw byte
    /// hash still matches `source.body_raw_hash` from the previous sync
    /// (wiki/240-performance-design.md §5-3). Observable here as: the
    /// existing runtime field set by a manual edit of the in-memory matrix
    /// survives, and the SubItem's `body_hash` (which sync would otherwise
    /// freshly recompute — a harmless no-op here, but demonstrates the skip
    /// indirectly via the retained warnings behavior) round-trips with no
    /// warnings.
    #[test]
    fn metadata_only_doc_save_on_layer_doc_does_not_lose_manual_runtime_edits() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        // Manually set a runtime field, as `doc_verify(set_dev_stage)` would.
        // Rework round 2 (MAJOR fix): also directly corrupt a *body-owned*
        // field (`description`) to a value that mismatches the actual body
        // text — this is the part that actually distinguishes "the
        // short-circuit skipped the resync" from "dev_stage is restored by
        // stable_id regardless of whether a resync ran at all" (the previous
        // version of this test asserted only `dev_stage`, which round-trips
        // either way and therefore passed even with the short-circuit
        // removed entirely, per rework feedback). If the short-circuit is
        // ever accidentally removed, `sync_layer_items` would reset
        // `description` back to "Lockout" (re-parsed from the unchanged
        // body) on the very next metadata-only save — this test would then
        // fail on the `description` assertion below.
        {
            let mut doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
            let v = doc.verification.as_mut().unwrap();
            let sub = v
                .items
                .iter_mut()
                .flat_map(|i| i.sub_items.iter_mut())
                .find(|s| s.stable_id.as_deref() == Some("SPEC-001"))
                .unwrap();
            sub.dev_stage = Some("implemented".to_string());
            sub.description = "MANUALLY EDITED, MISMATCHES THE BODY".to_string();
            write_doc(&handoff, &doc).unwrap();
        }

        // Metadata-only save: no body/append_body, and no layer/split_level
        // change either — the raw-body-hash short-circuit must skip the
        // resync entirely.
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "tags": ["x"] }),
        )
        .unwrap();

        let doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
        let v = doc.verification.unwrap();
        let sub = v
            .items
            .iter()
            .flat_map(|i| i.sub_items.iter())
            .find(|s| s.stable_id.as_deref() == Some("SPEC-001"))
            .unwrap();
        assert_eq!(
            sub.dev_stage.as_deref(),
            Some("implemented"),
            "metadata-only save must not discard a manually-set runtime field by re-syncing \
             from an unchanged body"
        );
        assert_eq!(
            sub.description, "MANUALLY EDITED, MISMATCHES THE BODY",
            "metadata-only save on an unchanged layer/split_level/body must skip the resync \
             entirely — a body-owned field like description would otherwise be reset back to \
             the body's own text (\"Lockout\")"
        );
    }

    /// `doc_update_section` on a layer document re-syncs the matrix at the
    /// end of the call, picking up a body item added via the section
    /// replacement.
    #[test]
    fn doc_update_section_on_layer_doc_resyncs_new_body_item() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n## Section A\n\nOld content.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        let doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
        let seq = doc
            .sections
            .iter()
            .find(|s| s.heading == "Section A")
            .unwrap()
            .seq;

        handle_doc_update_section(
            &ctx(handoff.clone()),
            &json!({
                "doc_id": doc_id,
                "seq": seq,
                "new_content": "## Section A\n\n### SPEC-002 New item\n\nDetails.\n",
            }),
        )
        .unwrap();

        let doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
        let v = doc
            .verification
            .expect("verification must exist after update_section sync");
        assert!(v
            .items
            .iter()
            .flat_map(|i| i.sub_items.iter())
            .any(|s| s.stable_id.as_deref() == Some("SPEC-002")));
    }

    /// `doc_verify(action="sync")` on a layer document delegates to the
    /// layer sync instead of the plain per-section rebuild. The body is
    /// hand-edited on disk (bypassing `doc_save`, so no sync has run yet) to
    /// add a new item and drop an old one *within the same section*: the
    /// plain per-section rebuild only adds/removes whole sections by seq, so
    /// it would neither pick up `SPEC-002` nor drop `SPEC-001` — only the
    /// layer sync does both.
    #[test]
    fn doc_verify_sync_on_layer_doc_delegates_to_layer_sync() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        // Direct `.md` edit: same single section, SPEC-001 replaced by SPEC-002.
        let edited = "# Basic spec\n\n### SPEC-002 Replacement\n\nBody.\n";
        crate::storage::docs::write_doc_body(&handoff, "spec-doc", edited).unwrap();

        let result = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "action": "sync" }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&result).unwrap();
        assert!(
            out["warnings"].as_array().is_some_and(|w| w
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("SPEC-001"))),
            "layer sync must report SPEC-001 as removed: {out}"
        );

        let doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
        let v = doc.verification.unwrap();
        let ids: Vec<&str> = v
            .items
            .iter()
            .flat_map(|i| i.sub_items.iter())
            .filter_map(|s| s.stable_id.as_deref())
            .collect();
        assert_eq!(ids, vec!["SPEC-002"]);
    }

    /// t373 (wiki/220 §4.2, FR-105): `doc_verify(action="sync")`'s layer arm
    /// must warn about a `stable_id` collision with a *different* document,
    /// same as `doc_save`/`doc_update_section`'s `refresh_after_layer_sync`
    /// call (`doc_save_layer_doc_cross_document_stable_id_collision_warns`
    /// above covers the `doc_save` side of this). Before this fix the layer
    /// arm only ran `duplicate_stable_id_warnings_within_doc` (a same-document
    /// check) and never looked at the rest of the corpus, so re-syncing a
    /// layer document through `doc_verify` (as opposed to `doc_save`) could
    /// silently mint an id that's already ambiguous.
    #[test]
    fn doc_verify_sync_on_layer_doc_warns_on_cross_document_stable_id_collision() {
        let (_tmp, handoff) = setup();
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc-a",
                "title": "Spec A",
                "body": "# Spec A\n\n### SPEC-001 First owner\n\nBody.\n",
                "layer": "basic_spec",
            }),
        )
        .unwrap();

        let saved_b = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc-b",
                "title": "Spec B",
                "body": "# Spec B\n\n### SPEC-002 Unrelated\n\nBody.\n",
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved_b).unwrap();
        let doc_id_b = out["doc_id"].as_str().unwrap().to_string();

        // Direct `.md` edit (bypassing `doc_save`, so `refresh_after_layer_sync`
        // never runs until the explicit `doc_verify(sync)` call below):
        // doc B's body now reuses doc A's SPEC-001.
        crate::storage::docs::write_doc_body(
            &handoff,
            "spec-doc-b",
            "# Spec B\n\n### SPEC-001 Second owner\n\nBody.\n",
        )
        .unwrap();

        let result = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id_b, "action": "sync" }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&result).unwrap();
        let warnings = out["warnings"].as_array().expect("warnings array");
        assert!(
            warnings
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("SPEC-001")
                    && w.as_str().unwrap_or("").contains("other document")),
            "doc_verify(sync) on a layer document with a colliding stable_id must warn: {warnings:?}"
        );
    }

    /// wiki/260 §3.3 (FR-604, t360.20.13 rework round 3 MAJOR): `check_all`
    /// on a layer document mutates `VerificationItem.status`, but M2's
    /// `approval` aggregation reads `SubItem.status` instead (E12) — the
    /// mutation is invisible to the trace model. Must warn instead of
    /// silently no-op-ing from the caller's point of view.
    #[test]
    fn doc_verify_check_all_on_layer_doc_warns_not_used_for_aggregation() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc-check-all",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        let result = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "action": "check_all" }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&result).unwrap();
        let warnings = out["warnings"].as_array().expect("warnings array");
        assert!(
            warnings.iter().any(|w| w
                .as_str()
                .unwrap_or("")
                .contains("does not feed layer aggregation")),
            "doc_verify(check_all) on a layer document must warn it is not used for \
             aggregation: {warnings:?}"
        );
    }

    /// t-vfix.1: `check_all` on a layer document must leave every item's
    /// resolved `approval` untouched — a human approval is the only thing
    /// that may move an item to `approved` (the E12 read-mapping would turn
    /// `SubItem.status = "verified"` into `approved`).
    #[test]
    fn doc_verify_check_all_on_layer_doc_does_not_approve_items() {
        let (_tmp, handoff) = setup();
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc-noapprove-all",
                "title": "Basic spec doc",
                "body": "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n",
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "action": "check_all", "reviewer": "ai" }),
        )
        .unwrap();

        let doc = read_doc_hashed(&handoff, "spec-doc-noapprove-all")
            .unwrap()
            .unwrap();
        let sub = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items.into_iter())
            .find(|s| s.stable_id.as_deref() == Some("SPEC-001"))
            .unwrap();
        assert_eq!(
            super::super::trace::approval_str(sub.approval.as_deref(), &sub.status),
            "draft",
            "check_all must not approve a layer item (status={:?}, approval={:?})",
            sub.status,
            sub.approval
        );
    }

    /// t-vfix.1: same for the single-item `check` action.
    #[test]
    fn doc_verify_check_on_layer_doc_does_not_approve_item() {
        let (_tmp, handoff) = setup();
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc-noapprove",
                "title": "Basic spec doc",
                "body": "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n",
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "action": "check", "sub_item_id": "SPEC-001" }),
        )
        .unwrap();

        let doc = read_doc_hashed(&handoff, "spec-doc-noapprove")
            .unwrap()
            .unwrap();
        let sub = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items.into_iter())
            .find(|s| s.stable_id.as_deref() == Some("SPEC-001"))
            .unwrap();
        assert_eq!(
            super::super::trace::approval_str(sub.approval.as_deref(), &sub.status),
            "draft",
            "check must not approve a layer item (status={:?}, approval={:?})",
            sub.status,
            sub.approval
        );
    }

    /// t-vfix.1: `doc_verify(sync)` goes through the shared layer sync, so a
    /// definition change made by a direct `.md` edit resets an approved item
    /// back to `draft` (like `doc_save` does), while an unchanged item keeps
    /// its approval, and an unregistered `assignee` warns.
    #[test]
    fn doc_verify_sync_on_layer_doc_resets_approval_when_definition_changed() {
        let (_tmp, handoff) = setup();
        let body_v1 =
            "# Basic spec\n\n### SPEC-001 Lockout\n\nBody v1.\n\n### SPEC-002 Other\n\nStable.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc-sync-reset",
                "title": "Basic spec doc",
                "body": body_v1,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        {
            let mut doc = read_doc_hashed(&handoff, "spec-doc-sync-reset")
                .unwrap()
                .unwrap();
            for sub in doc
                .verification
                .as_mut()
                .unwrap()
                .items
                .iter_mut()
                .flat_map(|i| i.sub_items.iter_mut())
            {
                sub.approval = Some("approved".to_string());
                sub.approved_hash = sub.def_hash.clone();
            }
            crate::storage::docs::write_doc(&handoff, &doc).unwrap();
        }

        let body_v2 = "# Basic spec\n\n### SPEC-001 Lockout\n\n- assignee: ghost\n\nBody v2 changed.\n\n### SPEC-002 Other\n\nStable.\n";
        crate::storage::docs::write_doc_body(&handoff, "spec-doc-sync-reset", body_v2).unwrap();

        let result = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "action": "sync" }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&result).unwrap();
        assert!(
            out["warnings"]
                .as_array()
                .is_some_and(|w| w.iter().any(|w| {
                    let s = w.as_str().unwrap_or("");
                    s.contains("ghost") && s.contains("assignee")
                })),
            "sync must run the assignee roster check: {out}"
        );

        let doc = read_doc_hashed(&handoff, "spec-doc-sync-reset")
            .unwrap()
            .unwrap();
        let subs: Vec<_> = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items.into_iter())
            .collect();
        let s1 = subs
            .iter()
            .find(|s| s.stable_id.as_deref() == Some("SPEC-001"))
            .unwrap();
        let s2 = subs
            .iter()
            .find(|s| s.stable_id.as_deref() == Some("SPEC-002"))
            .unwrap();
        assert_eq!(
            s1.approval.as_deref(),
            Some("draft"),
            "changed definition must reset approval"
        );
        assert_eq!(
            s2.approval.as_deref(),
            Some("approved"),
            "unchanged definition must keep approval"
        );
    }

    /// t-vfix.1: a `doc_verify(sync)` on an already-synced document is a
    /// real (forced) sync, not skipped by the `body_raw_hash` short-circuit,
    /// and does not disturb approvals when nothing changed.
    #[test]
    fn doc_verify_sync_on_unchanged_layer_doc_keeps_approval() {
        let (_tmp, handoff) = setup();
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc-sync-keep",
                "title": "Basic spec doc",
                "body": "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n",
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();
        {
            let mut doc = read_doc_hashed(&handoff, "spec-doc-sync-keep")
                .unwrap()
                .unwrap();
            for sub in doc
                .verification
                .as_mut()
                .unwrap()
                .items
                .iter_mut()
                .flat_map(|i| i.sub_items.iter_mut())
            {
                sub.approval = Some("approved".to_string());
            }
            crate::storage::docs::write_doc(&handoff, &doc).unwrap();
        }
        handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "action": "sync" }),
        )
        .unwrap();
        let doc = read_doc_hashed(&handoff, "spec-doc-sync-keep")
            .unwrap()
            .unwrap();
        let sub = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items.into_iter())
            .find(|s| s.stable_id.as_deref() == Some("SPEC-001"))
            .unwrap();
        assert_eq!(sub.approval.as_deref(), Some("approved"));
    }

    /// Same as above for the single-item `check` action (§3.3).
    #[test]
    fn doc_verify_check_on_layer_doc_warns_not_used_for_aggregation() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc-check",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        let result = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "action": "check", "sub_item_id": "SPEC-001" }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&result).unwrap();
        let warnings = out["warnings"].as_array().expect("warnings array");
        assert!(
            warnings.iter().any(|w| w
                .as_str()
                .unwrap_or("")
                .contains("does not feed layer aggregation")),
            "doc_verify(check) on a layer document must warn it is not used for \
             aggregation: {warnings:?}"
        );
    }

    /// §2.3 write guard: `add_item` on a layer document is refused with an
    /// error directing the caller to edit the body instead.
    #[test]
    fn add_item_on_layer_doc_is_refused() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();
        let doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
        let seq = doc.sections[0].seq;

        let err = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({
                "doc_id": doc_id, "action": "add_item",
                "fragment_seq": seq, "description": "hand-added",
            }),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("本文を編集"),
            "error must direct the caller to edit the body: {err}"
        );
    }

    /// §2.3 write guard: `set_priority` on a layer document is refused.
    #[test]
    fn set_priority_on_layer_doc_is_refused() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        let err = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({
                "doc_id": doc_id, "action": "set_priority",
                "sub_item_id": "SPEC-001", "priority": "P0",
            }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("本文を編集"));
    }

    /// §2.3 write guard: `set_refs` with `test_refs` on a layer document is
    /// refused, but `impl_refs`-only is allowed (impl_refs is a runtime
    /// field, not body-owned).
    #[test]
    fn set_refs_with_test_refs_on_layer_doc_is_refused_but_impl_refs_only_is_allowed() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        let err = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({
                "doc_id": doc_id, "action": "set_refs",
                "sub_item_id": "SPEC-001", "test_refs": [{"path": "tests/x.rs"}],
            }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("本文を編集"));

        // impl_refs-only must still succeed.
        let result = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({
                "doc_id": doc_id, "action": "set_refs",
                "sub_item_id": "SPEC-001", "impl_refs": [{"path": "src/x.rs"}],
            }),
        );
        assert!(
            result.is_ok(),
            "impl_refs-only set_refs must be allowed on a layer document: {result:?}"
        );
    }

    /// REQ-LAG-020: `doc_verify(set_refs)` stamps `content_hash` on the refs
    /// it stores (existing file -> SHA-256, missing file -> none).
    #[test]
    fn set_refs_records_content_hash_for_existing_files() {
        let (tmp, handoff) = {
            let tmp = tempfile::tempdir().unwrap();
            let handoff = tmp.path().join(".handoff");
            std::fs::create_dir_all(&handoff).unwrap();
            (tmp, handoff)
        };
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join("src/x.rs"), "abc").unwrap();
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc", "title": "Spec", "layer": "basic_spec",
                "body": "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n",
            }),
        )
        .unwrap();
        let doc_id = serde_json::from_str::<Value>(&saved).unwrap()["doc_id"]
            .as_str()
            .unwrap()
            .to_string();

        handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({
                "doc_id": doc_id, "action": "set_refs", "sub_item_id": "SPEC-001",
                "impl_refs": [{"path": "src/x.rs"}, {"path": "src/none.rs"}],
            }),
        )
        .unwrap();

        let doc = crate::storage::docs::read_doc(&handoff, "spec-doc")
            .unwrap()
            .unwrap();
        let sub = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items)
            .find(|s| s.stable_id.as_deref() == Some("SPEC-001"))
            .unwrap();
        let hashes: Vec<Option<String>> = sub
            .impl_refs
            .iter()
            .map(|r| r.content_hash.clone())
            .collect();
        assert_eq!(
            hashes,
            vec![
                Some(
                    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_string()
                ),
                None
            ]
        );
    }

    /// §2.3 write guard: `backfill_stable_ids` on a layer document is
    /// refused.
    #[test]
    fn backfill_stable_ids_on_layer_doc_is_refused() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n### SPEC-001 Lockout\n\nBody.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        let err = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "action": "backfill_stable_ids" }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("本文を編集"));
    }

    /// Non-layer documents are completely unaffected by any of the above —
    /// existing `add_item`/`set_priority`/`set_refs`/`backfill_stable_ids`
    /// behavior is preserved (NFR-001/002).
    #[test]
    fn non_layer_doc_is_unaffected_by_write_guards() {
        let (_tmp, handoff) = setup();
        let body = "# Doc\n\n## Section 1\n\nBody one.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "plain-doc", "title": "Plain", "body": body }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "action": "generate" }),
        )
        .unwrap();

        let result = handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({
                "doc_id": doc_id, "action": "add_item",
                "fragment_seq": 1, "description": "plain requirement",
            }),
        );
        assert!(
            result.is_ok(),
            "add_item on a non-layer document must be unaffected: {result:?}"
        );
    }

    /// Rework round 2 (MAJOR): wiki/220 §2.4 step 7's summary regeneration is
    /// `t360.6`'s own responsibility (only `rebuild_item_task_ids` moved to
    /// t360.7) — a layer `doc_save` that actually re-syncs the matrix must
    /// refresh `_requirements_summary.json` so the VSCode extension's
    /// Requirements Explorer never has to fall back to its own aggregation.
    #[test]
    fn doc_save_on_layer_doc_refreshes_requirements_summary() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n### SPEC-001 Lockout\n\n- priority: P1\n\nBody.\n";
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();

        let path = docs_dir(&handoff).join("_requirements_summary.json");
        assert!(
            path.exists(),
            "doc_save on a layer document must write _requirements_summary.json"
        );
        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let items = parsed["items"].as_array().expect("items array");
        let spec_001 = items
            .iter()
            .find(|i| i["stable_id"] == "SPEC-001")
            .expect("SPEC-001 present in summary items");
        assert_eq!(spec_001["category"], "requirement");
        assert_eq!(spec_001["layer"], "basic_spec");
    }

    /// t360.20.22 (M2-S2 tester/reviewer/dev B finding, FR-804/E11): a
    /// `doc_save`/`doc_update_section`/`doc_verify(sync)` call's own
    /// `refresh_after_layer_sync` loads the corpus via `DocSet::load` (for
    /// the cross-document stable_id collision check and
    /// `_requirements_summary.json` refresh) — a sibling document whose
    /// frontmatter fails to parse must not simply vanish from that load
    /// without a trace, the same FR-804 policy `handoff_doc_list`'s
    /// `unreadable` already applies. Pre-fix, this write path silently
    /// dropped it (`DocSet::unreadable()` was never read here at all).
    #[test]
    fn doc_save_on_layer_doc_reports_an_unreadable_sibling_document_in_warnings() {
        let (_tmp, handoff) = setup();
        // The real aelm shape (same as
        // `read_all_docs_with_unreadable_reports_corrupt_frontmatter_alongside_good_docs`,
        // `src/storage/docs/mod.rs`): a bare key followed by a lone
        // flow-collection line at the same indentation.
        std::fs::write(
            docs_dir(&handoff).join("_doc.broken-sibling.md"),
            "---\nid: doc-broken\ntitle: T\ndoc_type: spec\nscope_paths:\n[]\n\
             created_at: 2026-01-01T00:00:00Z\nupdated_at: 2026-01-01T00:00:00Z\n---\nbody\n",
        )
        .unwrap();

        let body = "# Basic spec\n\n### SPEC-900 Lockout\n\nBody.\n";
        let result = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc-900",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&result).unwrap();
        let warnings: Vec<String> = out["warnings"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|v| v.as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            warnings.iter().any(|w| w.contains("broken-sibling")),
            "doc_save must report the unreadable sibling document (FR-804) instead of silently \
             dropping it from the DocSet load this call already performs — got warnings: \
             {warnings:?}"
        );
    }

    /// `doc_list(fields=...)` validates against `DOC_LIST_FIELDS`; adding a
    /// key to `doc_metadata_json` without adding it there (or vice versa)
    /// must fail here.
    #[test]
    fn doc_list_fields_allow_list_matches_doc_metadata_json_keys() {
        let doc = DocMetadata::new(
            "doc-x".to_string(),
            "x".to_string(),
            "X".to_string(),
            "spec".to_string(),
            "2026-01-01T00:00:00Z".to_string(),
        );
        let emitted: BTreeSet<String> = doc_metadata_json(&doc)
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let allowed: BTreeSet<String> = DOC_LIST_FIELDS.iter().map(|s| s.to_string()).collect();
        assert_eq!(emitted, allowed);
        assert_eq!(DOC_LIST_FIELDS.len(), allowed.len(), "no duplicates");
    }

    /// t377.1 (A-6): `handoff_doc_list`'s per-document `unreadable` array
    /// (`{slug, error, line}`) already exists, but a caller still has to
    /// count entries itself to know "how many documents are unreadable
    /// right now" — the same aggregated, human-readable warning shape
    /// `doc_save`/`trace_report` already surface via
    /// `unreadable_doc_warnings` must also appear on `doc_list`'s own
    /// response, not just the raw per-doc objects.
    #[test]
    fn doc_list_aggregates_unreadable_documents_into_warnings() {
        let (_tmp, handoff) = setup();
        write_doc(
            &handoff,
            &DocMetadata::new(
                "doc-good".to_string(),
                "doc-good".to_string(),
                "Good".to_string(),
                "spec".to_string(),
                "2026-01-01T00:00:00Z".to_string(),
            ),
        )
        .unwrap();
        // The real aelm shape (bare key followed by a lone flow-collection
        // line at the same indentation) — same fixture as
        // `read_all_docs_with_unreadable_reports_corrupt_frontmatter_alongside_good_docs`.
        std::fs::write(
            docs_dir(&handoff).join("_doc.doc-bad.md"),
            "---\nid: doc-bad\ntitle: T\ndoc_type: spec\nscope_paths:\n[]\n\
             created_at: 2026-01-01T00:00:00Z\nupdated_at: 2026-01-01T00:00:00Z\n---\nbody\n",
        )
        .unwrap();

        let out: Value =
            serde_json::from_str(&handle_doc_list(&ctx(handoff), &json!({})).unwrap()).unwrap();
        assert_eq!(out["unreadable"].as_array().unwrap().len(), 1);

        let warnings: Vec<String> = out["warnings"]
            .as_array()
            .unwrap_or_else(|| panic!("doc_list response must include a warnings array: {out}"))
            .iter()
            .map(|v| v.as_str().unwrap_or_default().to_string())
            .collect();
        assert!(
            warnings.iter().any(|w| w.contains("doc-bad")),
            "doc_list must aggregate the unreadable document into warnings: {warnings:?}"
        );
    }

    /// Same regression, via `doc_update_section` (§2.4's timing rule applies
    /// to both entry points identically).
    #[test]
    fn doc_update_section_on_layer_doc_refreshes_requirements_summary() {
        let (_tmp, handoff) = setup();
        let body = "# Basic spec\n\n## Section A\n\nOld content.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();
        let doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
        let seq = doc
            .sections
            .iter()
            .find(|s| s.heading == "Section A")
            .unwrap()
            .seq;

        handle_doc_update_section(
            &ctx(handoff.clone()),
            &json!({
                "doc_id": doc_id,
                "seq": seq,
                "new_content": "## Section A\n\n### SPEC-002 New item\n\nDetails.\n",
            }),
        )
        .unwrap();

        let path = docs_dir(&handoff).join("_requirements_summary.json");
        assert!(
            path.exists(),
            "doc_update_section on a layer document must write _requirements_summary.json"
        );
        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let items = parsed["items"].as_array().expect("items array");
        assert!(items.iter().any(|i| i["stable_id"] == "SPEC-002"));
    }

    /// wiki/220 §4.2 (FR-105) applied to layer sync: two layer documents
    /// whose bodies independently declare the same `stable_id` must warn on
    /// the second `doc_save` — silently creating an ambiguous id (unlinkable
    /// by `resolve_stable_ids`) with no explanation is the bug this guards.
    #[test]
    fn doc_save_layer_doc_cross_document_stable_id_collision_warns() {
        let (_tmp, handoff) = setup();
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc-a",
                "title": "Spec A",
                "body": "# Spec A\n\n### SPEC-001 First owner\n\nBody.\n",
                "layer": "basic_spec",
            }),
        )
        .unwrap();

        let saved_b = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc-b",
                "title": "Spec B",
                "body": "# Spec B\n\n### SPEC-001 Second owner\n\nBody.\n",
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved_b).unwrap();
        let warnings = out["warnings"].as_array().expect("warnings array");
        assert!(
            warnings
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("SPEC-001")
                    && w.as_str().unwrap_or("").contains("other document")),
            "saving a second layer document with a colliding stable_id must warn: {warnings:?}"
        );
    }

    /// wiki/220 §4.2 (FR-105) applied *within* a single document: a
    /// pre-existing `origin=None` (legacy) SubItem and a freshly synced
    /// `origin=body` SubItem can end up sharing a `stable_id` (e.g. a
    /// document `req_import`ed before `layer` was ever set, whose body later
    /// grows a heading that reuses the same id) — `collect_all_stable_ids`'s
    /// per-document dedup cannot see this, so it needs its own check.
    #[test]
    fn doc_save_layer_doc_legacy_and_body_stable_id_collision_within_document_warns() {
        let (_tmp, handoff) = setup();
        let body_v1 = "# Basic spec\n\n## Login\n\nOld content.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body_v1,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();

        // Inject a legacy (origin=None) SubItem under "Login" with the same
        // id the next body revision will (re)declare via a heading.
        {
            let mut doc = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
            let v = doc.verification.as_mut().unwrap();
            let item = v.items.iter_mut().find(|i| i.heading == "Login").unwrap();
            item.sub_items.push(SubItem {
                index: item.sub_items.len(),
                description: "hand-authored legacy item".to_string(),
                stable_id: Some("FR-001".to_string()),
                category: "requirement".to_string(),
                ..Default::default()
            });
            write_doc(&handoff, &doc).unwrap();
        }

        let body_v2 =
            "# Basic spec\n\n## Login\n\n### FR-001 Body item reusing the same id\n\nDetails.\n";
        let resynced = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "body": body_v2 }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&resynced).unwrap();
        let warnings = out["warnings"].as_array().expect("warnings array");
        assert!(
            warnings
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("FR-001")),
            "a legacy SubItem and a body item sharing a stable_id within the same document \
             must warn: {warnings:?}"
        );
    }

    /// t-vskill.11: setting a layer on a document that still holds legacy
    /// (`req_import`/`add_item`, `origin=None`) SubItems leaves those items
    /// next to the freshly synced body items. `doc_save` must say so and
    /// point at the migration procedure instead of duplicating silently.
    #[test]
    fn doc_save_layer_on_doc_with_legacy_subitems_warns_to_migrate() {
        let (_tmp, handoff) = setup();
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "legacy-spec",
                "title": "Legacy spec",
                "body": "# Legacy spec\n\n## Login\n\nOld content.\n",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();
        let seq = read_doc_hashed(&handoff, "legacy-spec")
            .unwrap()
            .unwrap()
            .sections[0]
            .seq;
        handle_doc_verify(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "action": "generate" }),
        )
        .unwrap();
        for n in 1..=2 {
            handle_doc_verify(
                &ctx(handoff.clone()),
                &json!({
                    "doc_id": doc_id, "action": "add_item",
                    "fragment_seq": seq, "description": format!("imported {n}"),
                }),
            )
            .unwrap();
        }

        let layered = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "layer": "requirement" }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&layered).unwrap();
        let warnings = out["warnings"].as_array().expect("warnings array");
        let hit = warnings
            .iter()
            .filter_map(|w| w.as_str())
            .find(|w| w.contains("req_import") && w.contains("doc_delete"))
            .unwrap_or_else(|| panic!("expected a migration warning: {warnings:?}"));
        assert!(hit.contains("2 "), "must count the legacy SubItems: {hit}");

        // Only the transition warns: a later save of the same layered doc is quiet.
        let again = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "title": "Legacy spec 2" }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&again).unwrap();
        assert!(
            !out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("doc_delete")),
            "the migration warning must fire only when the layer is first set: {out}"
        );
    }

    /// t-vskill.11: no legacy SubItems -> no migration warning.
    #[test]
    fn doc_save_layer_on_doc_without_legacy_subitems_has_no_migration_warning() {
        let (_tmp, handoff) = setup();
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "fresh-spec",
                "title": "Fresh",
                "body": "# Fresh\n\n### FR-001 Thing\n\nBody.\n",
                "layer": "requirement",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        assert!(
            !out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("req_import")),
            "{out}"
        );
    }

    /// Rework round 2 (MAJOR): `sync_layer_items_if_needed`'s short-circuit
    /// only compared the raw body hash — but `sync_layer_items`'s output
    /// also depends on `doc.layer` (it decides each item's `category`).
    /// Changing `layer` on a metadata-only `doc_save` (body byte-identical)
    /// must still force a re-sync, or the matrix silently keeps stale
    /// `category` values.
    #[test]
    fn doc_save_changing_layer_forces_resync_even_when_body_is_unchanged() {
        let (_tmp, handoff) = setup();
        let body = "# System test\n\n### ST-001 Lockout works\n\nSteps.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "st-doc",
                "title": "System test doc",
                "body": body,
                "layer": "basic_spec",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();
        let before = read_doc_hashed(&handoff, "st-doc").unwrap().unwrap();
        let sub_before = before
            .verification
            .as_ref()
            .unwrap()
            .items
            .iter()
            .flat_map(|i| i.sub_items.iter())
            .find(|s| s.stable_id.as_deref() == Some("ST-001"))
            .unwrap();
        assert_eq!(sub_before.category, "requirement");

        // Metadata-only save (no body/append_body) that only changes `layer`
        // to a right-side layer — must flip category to "check" even though
        // the body bytes never changed.
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "layer": "system_test" }),
        )
        .unwrap();

        let after = read_doc_hashed(&handoff, "st-doc").unwrap().unwrap();
        let sub_after = after
            .verification
            .as_ref()
            .unwrap()
            .items
            .iter()
            .flat_map(|i| i.sub_items.iter())
            .find(|s| s.stable_id.as_deref() == Some("ST-001"))
            .unwrap();
        assert_eq!(
            sub_after.category, "check",
            "changing layer on a metadata-only save must re-sync and flip category, even \
             though the body byte hash is unchanged"
        );
    }

    /// Same short-circuit gap, for `split_level`: changing it re-shapes
    /// `doc.sections` (and therefore layer sync's section-to-item mapping)
    /// without changing a single body byte.
    #[test]
    fn doc_save_changing_split_level_forces_resync_even_when_body_is_unchanged() {
        let (_tmp, handoff) = setup();
        let body =
            "# Basic spec\n\n## Login\n\n### SPEC-001 Lockout\n\nBody.\n\n## Session\n\n### SPEC-002 Timeout\n\nBody.\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "spec-doc",
                "title": "Basic spec doc",
                "body": body,
                "layer": "basic_spec",
                "split_level": 2,
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();
        // At split_level=2, "## Login" and "## Session" each start their own
        // section, so SPEC-001/SPEC-002 land under two different items.
        let before = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
        let v_before = before.verification.unwrap();
        let heading_of = |v: &Verification, id: &str| -> String {
            v.items
                .iter()
                .find(|i| {
                    i.sub_items
                        .iter()
                        .any(|s| s.stable_id.as_deref() == Some(id))
                })
                .map(|i| i.heading.clone())
                .unwrap_or_else(|| panic!("{id} not found in any item"))
        };
        assert_ne!(
            heading_of(&v_before, "SPEC-001"),
            heading_of(&v_before, "SPEC-002"),
            "split_level=2 must place SPEC-001/SPEC-002 under different sections"
        );

        // Metadata-only save that only changes split_level to 1 (a single
        // top-level "# Basic spec" section covers the whole body) — must
        // re-sync so the matrix reflects the new section shape, even though
        // the body bytes never changed.
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "split_level": 1 }),
        )
        .unwrap();

        let after = read_doc_hashed(&handoff, "spec-doc").unwrap().unwrap();
        let v_after = after.verification.unwrap();
        assert_eq!(
            heading_of(&v_after, "SPEC-001"),
            heading_of(&v_after, "SPEC-002"),
            "changing split_level on a metadata-only save must re-sync to the new (merged) \
             section shape, even though the body byte hash is unchanged"
        );
    }

    /// Same short-circuit gap, for `trace_profile` (session review round 2):
    /// since the M2-02 rework, `sync_layer_items_if_needed` resolves
    /// `implicit_acceptance` from `doc.trace_profile`
    /// (`resolve_doc_implicit_acceptance`), so the sync output depends on it.
    /// A metadata-only `doc_save` that only sets/clears `trace_profile` must
    /// re-sync — otherwise the implicit acceptance-verification items
    /// (`REQ-100#AC1`) are neither materialized nor removed until the body
    /// happens to change.
    #[test]
    fn doc_save_changing_trace_profile_forces_resync_even_when_body_is_unchanged() {
        let (_tmp, handoff) = setup();
        let body = "# Requirements\n\n### REQ-100 Password reset\n\nExpires in 10 minutes.\n\n\
受入基準:\n- AC1: Given 10 minutes passed When the link is opened Then it fails\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "req-doc",
                "title": "Requirements doc",
                "body": body,
                "layer": "requirement",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();
        let has_implicit = |handoff: &Path| -> bool {
            read_doc_hashed(handoff, "req-doc")
                .unwrap()
                .unwrap()
                .verification
                .unwrap()
                .items
                .iter()
                .flat_map(|i| i.sub_items.iter())
                .any(|s| s.stable_id.as_deref() == Some("REQ-100#AC1"))
        };
        assert!(
            !has_implicit(&handoff),
            "no profile configured: implicit acceptance item must not exist yet"
        );

        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "trace_profile": "minimal" }),
        )
        .unwrap();
        assert!(
            has_implicit(&handoff),
            "setting trace_profile=minimal on a metadata-only save must re-sync and \
             materialize REQ-100#AC1, even though the body byte hash is unchanged"
        );

        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "trace_profile": "" }),
        )
        .unwrap();
        assert!(
            !has_implicit(&handoff),
            "clearing trace_profile on a metadata-only save must re-sync and drop REQ-100#AC1"
        );
    }

    /// M2-04 (E7), follow-up t360.20.23: changing the *project default*
    /// `[trace] profile` in `config.toml` — with no `doc_save` argument
    /// touching this document at all, and its body byte-identical — must
    /// still force exactly one resync on the next read/save, materializing
    /// (or removing) implicit acceptance-verification items accordingly.
    /// Before `layer_sync_stamp` (E7), `sync_layer_items_if_needed`'s
    /// short-circuit only ever compared `body_raw_hash`, so a project-level
    /// profile change alone never triggered a resync until some unrelated
    /// document edit happened to also touch the body.
    #[test]
    fn changing_project_default_profile_in_config_toml_forces_a_resync() {
        let (_tmp, handoff) = setup();
        std::fs::write(
            handoff.join("config.toml"),
            "[project]\nname = \"t\"\n\n[trace]\nprofile = \"standard\"\n",
        )
        .unwrap();
        let body = "# Requirements\n\n### REQ-100 Password reset\n\nExpires in 10 minutes.\n\n\
受入基準:\n- AC1: Given 10 minutes passed When the link is opened Then it fails\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "req-doc",
                "title": "Requirements doc",
                "body": body,
                "layer": "requirement",
            }),
        )
        .unwrap();
        let out: Value = serde_json::from_str(&saved).unwrap();
        let doc_id = out["doc_id"].as_str().unwrap().to_string();
        let has_implicit = |handoff: &Path| -> bool {
            read_doc_hashed(handoff, "req-doc")
                .unwrap()
                .unwrap()
                .verification
                .unwrap()
                .items
                .iter()
                .flat_map(|i| i.sub_items.iter())
                .any(|s| s.stable_id.as_deref() == Some("REQ-100#AC1"))
        };
        assert!(
            !has_implicit(&handoff),
            "standard profile: implicit acceptance item must not exist yet"
        );

        // Change *only* config.toml's project default profile — no doc_save
        // argument on this document at all, body untouched.
        std::fs::write(
            handoff.join("config.toml"),
            "[project]\nname = \"t\"\n\n[trace]\nprofile = \"minimal\"\n",
        )
        .unwrap();
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "tags": ["untouched-body-metadata-only-save"] }),
        )
        .unwrap();
        assert!(
            has_implicit(&handoff),
            "a config-only project default profile change must force a resync on this \
             document's next save/read, materializing REQ-100#AC1 (t360.20.23)"
        );

        std::fs::write(
            handoff.join("config.toml"),
            "[project]\nname = \"t\"\n\n[trace]\nprofile = \"standard\"\n",
        )
        .unwrap();
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "tags": [] }),
        )
        .unwrap();
        assert!(
            !has_implicit(&handoff),
            "switching back must likewise force a resync and drop REQ-100#AC1"
        );
    }

    /// wiki/260 §2.5 step 4, R-05 (M2-04): a reference to a stable_id owned
    /// by a *different* document (the common cross-layer case: a system_test
    /// item verifying a requirement in another file) gets its baseline
    /// recorded via the corpus-wide resolution pass, using that other
    /// document's *current* `def_hash` — not left unbaselined just because
    /// it isn't local to the document being saved.
    #[test]
    fn cross_document_upstream_reference_gets_its_baseline_recorded() {
        let (_tmp, handoff) = setup();
        let req_body = "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n本文。\n";
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "req-doc",
                "title": "Requirements doc",
                "body": req_body,
                "layer": "requirement",
            }),
        )
        .unwrap();
        let req_def_hash = read_doc_hashed(&handoff, "req-doc")
            .unwrap()
            .unwrap()
            .verification
            .unwrap()
            .items
            .iter()
            .flat_map(|i| i.sub_items.iter())
            .find(|s| s.stable_id.as_deref() == Some("REQ-003"))
            .unwrap()
            .def_hash
            .clone()
            .expect("REQ-003 must have a def_hash after its own sync");

        let st_body =
            "# System test\n\n### ST-040 ロック動作の確認\n\n- verifies: REQ-003\n\n手順。\n";
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "st-doc",
                "title": "System test doc",
                "body": st_body,
                "layer": "system_test",
            }),
        )
        .unwrap();

        let st_doc = read_doc_hashed(&handoff, "st-doc").unwrap().unwrap();
        let st_040 = st_doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items)
            .find(|s| s.stable_id.as_deref() == Some("ST-040"))
            .unwrap();
        assert_eq!(
            st_040.link_baselines.get("REQ-003"),
            Some(&req_def_hash),
            "ST-040's baseline for REQ-003 must be recorded from the other document's current \
             def_hash, not left unbaselined"
        );
    }

    /// t360.20.29 (M2-S6 reviewer finding, wiki/260-vmodel-m2-design.md §2.5):
    /// a new upstream item added to a layer document *by a direct `.md` body
    /// edit* (never round-tripped through `doc_save`/sync since, so its
    /// stored `verification` still predates the edit) must still resolve as
    /// a cross-document baseline owner — ownership must be derived from the
    /// document's current body content, not its possibly-stale stored
    /// `SubItem` list.
    #[test]
    fn cross_document_baseline_resolves_against_an_upstream_item_added_by_a_direct_body_edit_not_yet_synced(
    ) {
        let (_tmp, handoff) = setup();
        // req-doc is synced once with only REQ-003 — its stored
        // `verification`/`source.body_raw_hash` reflect that initial body.
        let req_body = "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n本文。\n";
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "req-doc",
                "title": "Requirements doc",
                "body": req_body,
                "layer": "requirement",
            }),
        )
        .unwrap();

        // Direct body edit: REQ-300 is added straight to the file on disk,
        // bypassing `doc_save` entirely — req-doc's stored `verification`
        // still has no `SubItem` for REQ-300 at all (unsynced since the
        // edit), exactly §7's "直接 .md 編集された層文書" scenario.
        let req_body_edited = "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n本文。\n\n### REQ-300 新しい要件\n\n本文。\n";
        crate::storage::docs::write_doc_body(&handoff, "req-doc", req_body_edited).unwrap();

        // st-doc's own `doc_save` sync run is the one that discovers the new
        // `verifies: REQ-300` reference and must resolve its baseline against
        // req-doc's *current* (edited, unsynced) body.
        let st_body = "# System test\n\n### ST-041 新規確認\n\n- verifies: REQ-300\n\n手順。\n";
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({
                "slug": "st-doc",
                "title": "System test doc",
                "body": st_body,
                "layer": "system_test",
            }),
        )
        .unwrap();

        let st_doc = read_doc_hashed(&handoff, "st-doc").unwrap().unwrap();
        let st_041 = st_doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items)
            .find(|s| s.stable_id.as_deref() == Some("ST-041"))
            .unwrap();
        assert!(
            st_041.link_baselines.contains_key("REQ-300"),
            "ST-041's baseline for REQ-300 must be recorded even though req-doc's own stored \
             verification had not yet been resynced since REQ-300 was added by a direct body \
             edit (t360.20.29) — got link_baselines={:?}",
            st_041.link_baselines
        );
    }

    // -- Milestone attribute / document-level milestone (REQ-MS-ITEM-001, REQ-MS-DOC-001) --

    fn write_milestone_config(handoff: &Path) {
        std::fs::write(
            handoff.join("config.toml"),
            "[project]\nname = \"p\"\n\n[milestones.v0-1]\ndate = \"2026-11-19\"\n",
        )
        .unwrap();
    }

    fn warnings_of(out: &str) -> Vec<String> {
        let v: Value = serde_json::from_str(out).unwrap();
        v["warnings"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|w| w.as_str().map(str::to_string))
            .collect()
    }

    /// AC1/AC4: `- milestone: v0-1` lands on the SubItem; a registered name
    /// does not warn.
    #[test]
    fn doc_save_item_milestone_is_stored_and_registered_name_does_not_warn() {
        let (_tmp, handoff) = setup();
        write_milestone_config(&handoff);
        let body = "# Requirements\n\n### REQ-003 ロック\n\n- milestone: v0-1\n\n本文。\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "R", "body": body, "layer": "requirement" }),
        )
        .unwrap();
        assert!(
            !warnings_of(&out).iter().any(|w| w.contains("milestone")),
            "registered milestone must not warn: {out}"
        );
        let doc = read_doc_hashed(&handoff, "req-doc").unwrap().unwrap();
        let sub = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items)
            .find(|s| s.stable_id.as_deref() == Some("REQ-003"))
            .unwrap();
        assert_eq!(sub.milestone.as_deref(), Some("v0-1"));
    }

    /// AC4: an item milestone with no `[milestones.<name>]` definition warns
    /// but is still stored as authored.
    #[test]
    fn doc_save_item_milestone_not_in_config_warns_but_still_stores_the_value() {
        let (_tmp, handoff) = setup();
        write_milestone_config(&handoff);
        let body = "# Requirements\n\n### REQ-003 ロック\n\n- milestone: ghost\n\n本文。\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "R", "body": body, "layer": "requirement" }),
        )
        .unwrap();
        assert!(
            warnings_of(&out)
                .iter()
                .any(|w| w.contains("REQ-003") && w.contains("ghost") && w.contains("milestone")),
            "unregistered milestone must warn: {out}"
        );
        let doc = read_doc_hashed(&handoff, "req-doc").unwrap().unwrap();
        let sub = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items)
            .find(|s| s.stable_id.as_deref() == Some("REQ-003"))
            .unwrap();
        assert_eq!(sub.milestone.as_deref(), Some("ghost"));
    }

    /// AC5/AC6: `doc_save(doc_id, milestone)` sets the document milestone as a
    /// metadata-only update, `doc_list` reports it, and `""` clears it.
    #[test]
    fn doc_save_sets_and_clears_document_milestone_and_doc_list_reports_it() {
        let (_tmp, handoff) = setup();
        write_milestone_config(&handoff);
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "R", "body": "# R\n\n本文。\n" }),
        )
        .unwrap();
        let doc_id = serde_json::from_str::<Value>(&saved).unwrap()["doc_id"]
            .as_str()
            .unwrap()
            .to_string();
        let listed = |handoff: &Path| -> Value {
            let out = handle_doc_list(&ctx(handoff.to_path_buf()), &json!({})).unwrap();
            serde_json::from_str::<Value>(&out).unwrap()["documents"][0].clone()
        };
        assert!(listed(&handoff)["milestone"].is_null());

        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "milestone": "v0-1" }),
        )
        .unwrap();
        assert!(!warnings_of(&out).iter().any(|w| w.contains("milestone")));
        assert_eq!(listed(&handoff)["milestone"], "v0-1");
        assert_eq!(
            read_doc_hashed(&handoff, "req-doc")
                .unwrap()
                .unwrap()
                .milestone
                .as_deref(),
            Some("v0-1")
        );

        // Omitting `milestone` on a later save keeps it.
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "title": "R2" }),
        )
        .unwrap();
        assert_eq!(listed(&handoff)["milestone"], "v0-1");

        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "milestone": "" }),
        )
        .unwrap();
        assert!(listed(&handoff)["milestone"].is_null());
    }

    /// AC4 (document level): an unregistered document milestone warns but is
    /// stored.
    #[test]
    fn doc_save_document_milestone_not_in_config_warns_but_still_stores_the_value() {
        let (_tmp, handoff) = setup();
        write_milestone_config(&handoff);
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "R", "body": "# R\n\n本文。\n", "milestone": "ghost" }),
        )
        .unwrap();
        assert!(
            warnings_of(&out)
                .iter()
                .any(|w| w.contains("ghost") && w.contains("milestone")),
            "{out}"
        );
        assert_eq!(
            read_doc_hashed(&handoff, "req-doc")
                .unwrap()
                .unwrap()
                .milestone
                .as_deref(),
            Some("ghost")
        );
    }

    // -- M3 assignee roster validation (wiki/270-vmodel-m3-design.md §2.2, FR-307) --

    /// `- assignee: <key>` whose `<key>` matches a `[assignees.<key>]` roster
    /// entry in `config.toml` must sync cleanly with no roster warning.
    #[test]
    fn doc_save_assignee_matching_roster_produces_no_warning() {
        let (_tmp, handoff) = setup();
        std::fs::write(
            handoff.join("config.toml"),
            "[project]\nname = \"p\"\n\n[assignees.erika]\ndisplay_name = \"Erika\"\n",
        )
        .unwrap();
        let body =
            "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n- assignee: erika\n\n本文。\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "Requirements doc", "body": body, "layer": "requirement" }),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let warnings = v["warnings"].as_array().cloned().unwrap_or_default();
        assert!(
            !warnings
                .iter()
                .any(|w| w.as_str().unwrap_or("").contains("assignee")),
            "a roster-registered assignee must not warn: {warnings:?}"
        );
        let doc = read_doc_hashed(&handoff, "req-doc").unwrap().unwrap();
        let sub = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items)
            .find(|s| s.stable_id.as_deref() == Some("REQ-003"))
            .unwrap();
        assert_eq!(sub.assignee.as_deref(), Some("erika"));
    }

    /// `- assignee: <key>` whose `<key>` has **no** matching
    /// `[assignees.<key>]` roster entry must still be stored as authored
    /// (never rejected) but must warn (§2.2).
    #[test]
    fn doc_save_assignee_not_in_roster_warns_but_still_stores_the_value() {
        let (_tmp, handoff) = setup();
        std::fs::write(
            handoff.join("config.toml"),
            "[project]\nname = \"p\"\n\n[assignees.erika]\ndisplay_name = \"Erika\"\n",
        )
        .unwrap();
        let body = "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n- assignee: nobody\n\n本文。\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "Requirements doc", "body": body, "layer": "requirement" }),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let warnings = v["warnings"].as_array().cloned().unwrap_or_default();
        assert!(
            warnings.iter().any(|w| {
                let s = w.as_str().unwrap_or("");
                s.contains("nobody") && s.contains("assignee")
            }),
            "an unregistered assignee key must warn: {warnings:?}"
        );
        let doc = read_doc_hashed(&handoff, "req-doc").unwrap().unwrap();
        let sub = doc
            .verification
            .unwrap()
            .items
            .into_iter()
            .flat_map(|i| i.sub_items)
            .find(|s| s.stable_id.as_deref() == Some("REQ-003"))
            .unwrap();
        assert_eq!(
            sub.assignee.as_deref(),
            Some("nobody"),
            "an unregistered key is still stored verbatim, never rejected"
        );
    }

    /// No `[assignees.*]` roster configured at all: every `assignee` key is
    /// by definition unregistered and warns.
    #[test]
    fn doc_save_assignee_with_no_roster_configured_warns() {
        let (_tmp, handoff) = setup();
        let body =
            "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n- assignee: erika\n\n本文。\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "Requirements doc", "body": body, "layer": "requirement" }),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let warnings = v["warnings"].as_array().cloned().unwrap_or_default();
        assert!(
            warnings.iter().any(|w| {
                let s = w.as_str().unwrap_or("");
                s.contains("erika") && s.contains("assignee")
            }),
            "with no roster at all, every assignee key must warn: {warnings:?}"
        );
    }
}

/// M2-06 (wiki/260-vmodel-m2-design.md §4.11): `doc_save`/`doc_update_section`'s
/// `suspect_introduced` response summary.
#[cfg(test)]
mod suspect_introduced_tests {
    use super::*;
    use crate::storage::docs::read_doc_hashed;
    use crate::storage::runs::RunResultInput;
    use crate::trace::record::record_run;

    fn ctx(handoff: PathBuf) -> HandlerContext {
        HandlerContext {
            agent_id: None,
            project_dir: handoff.parent().unwrap().to_path_buf(),
            handoff_dir: handoff,
        }
    }

    fn setup() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        (tmp, handoff)
    }

    /// t-vfix.6: on a first save every item is *created*, none *changed* —
    /// listing them all as `changed` hid the real changes among them.
    #[test]
    fn doc_save_reports_a_brand_new_item_as_created_not_changed() {
        let (_tmp, handoff) = setup();
        let body = "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n本文。\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "Requirements doc", "body": body, "layer": "requirement" }),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let si = &v["suspect_introduced"];
        assert_eq!(si["changed"], json!([]));
        assert_eq!(si["created"], json!(["REQ-003"]));
        assert_eq!(si["approval_reset"], json!([]));
        assert_eq!(si["links"], json!([]));
        assert_eq!(si["tasks"], json!([]));
        assert_eq!(si["reverify"], json!([]));
    }

    /// t-vfix.6: editing an item that was approved resets its approval to
    /// `draft`; `suspect_introduced` says so (and keeps the edited item under
    /// `changed`, a new sibling under `created`).
    #[test]
    fn doc_save_reports_changed_created_and_approval_reset_separately() {
        let (_tmp, handoff) = setup();
        let body = "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n本文。\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "Requirements doc", "body": body, "layer": "requirement" }),
        )
        .unwrap();
        let doc_id = serde_json::from_str::<Value>(&saved).unwrap()["doc_id"]
            .as_str()
            .unwrap()
            .to_string();
        {
            let mut doc = read_doc_hashed(&handoff, "req-doc").unwrap().unwrap();
            let sub = doc
                .verification
                .as_mut()
                .unwrap()
                .items
                .iter_mut()
                .flat_map(|i| i.sub_items.iter_mut())
                .find(|s| s.stable_id.as_deref() == Some("REQ-003"))
                .unwrap();
            sub.approval = Some("approved".to_string());
            write_doc(&handoff, &doc).unwrap();
        }

        let edited = "# Requirements\n\n### REQ-003 ログイン失敗時のロック（改訂）\n\n改訂後。\n\n### REQ-004 新規\n\n新しい項目。\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "body": edited, "layer": "requirement" }),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let si = &v["suspect_introduced"];
        assert_eq!(si["changed"], json!(["REQ-003"]), "{si}");
        assert_eq!(si["created"], json!(["REQ-004"]), "{si}");
        assert_eq!(si["approval_reset"], json!(["REQ-003"]), "{si}");
    }

    /// t-vfix.6: an authored `verifies: X#ACn` link is reported when AC n of
    /// X changes, even in a project whose profile materialises no implicit
    /// `X#ACn` items (the old code only knew the hash through those).
    #[test]
    fn doc_save_reports_an_ac_level_link_without_implicit_acceptance_items() {
        let (_tmp, handoff) = setup();
        let req_body = "# Requirements\n\n### REQ-003 ロック\n\n本文。\n\n受入基準:\n- AC1: 5回失敗でロック\n- AC2: 15分後に解除\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "Requirements doc", "body": req_body, "layer": "requirement" }),
        )
        .unwrap();
        let req_doc_id = serde_json::from_str::<Value>(&saved).unwrap()["doc_id"]
            .as_str()
            .unwrap()
            .to_string();
        let st_body =
            "# System test\n\n### ST-040 ロック確認\n\n- verifies: REQ-003#AC1\n\n手順。\n";
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "st-doc", "title": "System test doc", "body": st_body, "layer": "system_test" }),
        )
        .unwrap();

        // AC2 changes: the link to AC1 stays quiet.
        let ac2_changed = "# Requirements\n\n### REQ-003 ロック\n\n本文。\n\n受入基準:\n- AC1: 5回失敗でロック\n- AC2: 30分後に解除\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": req_doc_id, "body": ac2_changed, "layer": "requirement" }),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["suspect_introduced"]["links"], json!([]), "{v}");

        // AC1 changes: the link is reported.
        let ac1_changed = "# Requirements\n\n### REQ-003 ロック\n\n本文。\n\n受入基準:\n- AC1: 3回失敗でロック\n- AC2: 30分後に解除\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": req_doc_id, "body": ac1_changed, "layer": "requirement" }),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let links = v["suspect_introduced"]["links"].as_array().unwrap();
        assert_eq!(links.len(), 1, "{v}");
        assert_eq!(links[0]["child"], "ST-040");
        assert_eq!(links[0]["upstream"], "REQ-003#AC1");
    }

    /// A metadata-only save (nothing textual changes) must never carry a
    /// `suspect_introduced` key at all — `def_changed` is empty because the
    /// short-circuit skips the resync entirely.
    #[test]
    fn doc_save_omits_suspect_introduced_when_nothing_changed() {
        let (_tmp, handoff) = setup();
        let body = "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n本文。\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "Requirements doc", "body": body, "layer": "requirement" }),
        )
        .unwrap();
        let doc_id = serde_json::from_str::<Value>(&saved).unwrap()["doc_id"]
            .as_str()
            .unwrap()
            .to_string();

        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": doc_id, "tags": ["x"] }),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert!(
            v.get("suspect_introduced").is_none(),
            "a metadata-only save that skips the resync must not report suspect_introduced: {v}"
        );
    }

    /// §4.11's `links` row: a cross-document child's own stored baseline for
    /// a changed upstream is reported once the upstream's body text actually
    /// changes — mirrors `cross_document_upstream_reference_gets_its_baseline_recorded`
    /// above, but this time re-saving the upstream after the baseline was
    /// already recorded.
    #[test]
    fn doc_save_reports_suspect_introduced_link_for_a_cross_document_child() {
        let (_tmp, handoff) = setup();
        let req_body = "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n本文。\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "Requirements doc", "body": req_body, "layer": "requirement" }),
        )
        .unwrap();
        let req_doc_id = serde_json::from_str::<Value>(&saved).unwrap()["doc_id"]
            .as_str()
            .unwrap()
            .to_string();

        let st_body =
            "# System test\n\n### ST-040 ロック動作の確認\n\n- verifies: REQ-003\n\n手順。\n";
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "st-doc", "title": "System test doc", "body": st_body, "layer": "system_test" }),
        )
        .unwrap();

        // Change REQ-003's own body text — its def_hash moves, and ST-040's
        // baseline (recorded above, from the cross-document resolution pass)
        // no longer matches it.
        let req_body_changed =
            "# Requirements\n\n### REQ-003 ログイン失敗時のロック（改訂）\n\n改訂後の本文。\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": req_doc_id, "body": req_body_changed, "layer": "requirement" }),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let si = &v["suspect_introduced"];
        assert_eq!(si["changed"], json!(["REQ-003"]));
        let links = si["links"].as_array().unwrap();
        assert_eq!(
            links.len(),
            1,
            "expected exactly one would-be-suspect link: {si}"
        );
        assert_eq!(links[0]["child"], "ST-040");
        assert_eq!(links[0]["upstream"], "REQ-003");
        assert_eq!(links[0]["type"], "verifies");
    }

    /// §4.11's `tasks` row: a changed item's own stored `task_ids` (never a
    /// task-file read) is reported directly.
    #[test]
    fn doc_save_reports_suspect_introduced_task_from_the_items_own_task_ids() {
        let (_tmp, handoff) = setup();
        let req_body = "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n本文。\n";
        let saved = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "Requirements doc", "body": req_body, "layer": "requirement" }),
        )
        .unwrap();
        let req_doc_id = serde_json::from_str::<Value>(&saved).unwrap()["doc_id"]
            .as_str()
            .unwrap()
            .to_string();

        {
            let mut doc = read_doc_hashed(&handoff, "req-doc").unwrap().unwrap();
            let v = doc.verification.as_mut().unwrap();
            let sub = v
                .items
                .iter_mut()
                .flat_map(|i| i.sub_items.iter_mut())
                .find(|s| s.stable_id.as_deref() == Some("REQ-003"))
                .unwrap();
            sub.task_ids = vec!["t1".to_string()];
            write_doc(&handoff, &doc).unwrap();
        }

        let req_body_changed =
            "# Requirements\n\n### REQ-003 ログイン失敗時のロック（改訂）\n\n改訂後の本文。\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": req_doc_id, "body": req_body_changed, "layer": "requirement" }),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let tasks = v["suspect_introduced"]["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0]["task"], "t1");
        assert_eq!(tasks[0]["item"], "REQ-003");
    }

    /// §4.11's `reverify`: a `verifies`-typed child with a recorded `pass`
    /// becomes reverify once the upstream it verifies changes (the
    /// link-suspect-implies-reverify case, §3.2).
    #[test]
    fn doc_save_reports_reverify_for_a_passing_verifier_whose_upstream_changed() {
        let (_tmp, handoff) = setup();
        let req_body = "# Requirements\n\n### REQ-003 ログイン失敗時のロック\n\n本文。\n";
        handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "req-doc", "title": "Requirements doc", "body": req_body, "layer": "requirement" }),
        )
        .unwrap();
        let st_body =
            "# System test\n\n### ST-040 ロック動作の確認\n\n- verifies: REQ-003\n\n手順。\n";
        let saved_st = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "slug": "st-doc", "title": "System test doc", "body": st_body, "layer": "system_test" }),
        )
        .unwrap();
        let req_doc_id_saved = serde_json::from_str::<Value>(&saved_st).unwrap()["doc_id"].clone();
        let _ = req_doc_id_saved;

        // Record a passing run for ST-040 against its current def_hash.
        let docs = read_all_docs(&handoff).unwrap();
        record_run(
            &handoff,
            &docs,
            &[RunResultInput {
                item: "ST-040",
                result: "pass",
                note: None,
                evidence: Vec::new(),
            }],
            "ai",
            None,
            None,
            None,
            None,
        )
        .unwrap();

        let req_doc_id = docs
            .iter()
            .find(|d| d.slug == "req-doc")
            .unwrap()
            .id
            .clone();
        let req_body_changed =
            "# Requirements\n\n### REQ-003 ログイン失敗時のロック（改訂）\n\n改訂後の本文。\n";
        let out = handle_doc_save(
            &ctx(handoff.clone()),
            &json!({ "doc_id": req_doc_id, "body": req_body_changed, "layer": "requirement" }),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let reverify = v["suspect_introduced"]["reverify"].as_array().unwrap();
        assert_eq!(
            reverify,
            &vec![json!("ST-040")],
            "ST-040 verifies REQ-003 and has a recorded pass, so REQ-003 changing must flag it \
             as reverify: {v}"
        );
    }
}

#[cfg(test)]
mod unresolved_prefix_hint_tests {
    use super::*;

    fn hint(ids: &[&str], config: &HashMap<String, Vec<String>>) -> String {
        let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
        unresolved_prefix_hint(&ids, &LayerRegistry::build(&[]), config)
    }

    #[test]
    fn unregistered_prefix_gets_hint_with_allowed_list() {
        let h = hint(&["RQ-VGAP-001"], &HashMap::new());
        assert!(
            h.contains("the prefix 'RQ' is not in the allowed list"),
            "{h}"
        );
        assert!(h.contains("requirement=[REQ,FR,NFR,PL]"), "{h}");
        assert!(h.contains("[trace.id_prefixes]"), "{h}");
    }

    #[test]
    fn digit_containing_prefix_is_reported_whole_and_accepted_once_registered() {
        // t468: only `RB` is registered, so the unknown prefix is `RB2`, not
        // an (allowed) `RB`.
        let mut config = HashMap::new();
        config.insert("requirement".to_string(), vec!["RB".to_string()]);
        let h = hint(&["RB2-001"], &config);
        assert!(
            h.contains("the prefix 'RB2' is not in the allowed list"),
            "{h}"
        );
        config.insert(
            "requirement".to_string(),
            vec!["RB".to_string(), "RB2".to_string()],
        );
        assert_eq!(hint(&["RB2-001"], &config), "");
    }

    #[test]
    fn multiple_unknown_prefixes_are_deduplicated_and_pluralised() {
        let h = hint(&["RQ-A-001", "RQ-A-002", "XY-001"], &HashMap::new());
        assert!(h.contains("the prefixes 'RQ', 'XY' are not"), "{h}");
    }

    #[test]
    fn registered_prefix_or_non_prefix_ids_get_no_hint() {
        assert_eq!(hint(&["REQ-999"], &HashMap::new()), "");
        assert_eq!(hint(&["a-1", "X-1"], &HashMap::new()), "");
    }

    #[test]
    fn config_added_prefix_counts_as_allowed_and_is_listed() {
        let mut config = HashMap::new();
        config.insert("requirement".to_string(), vec!["RQ".to_string()]);
        assert_eq!(hint(&["RQ-VGAP-001"], &config), "");
        let h = hint(&["ZZ-001"], &config);
        assert!(h.contains("requirement=[REQ,FR,NFR,PL,RQ]"), "{h}");
    }
}

/// t391.3 (DS-P4-004 / DS-P4-005): `NEW_REQUIREMENT_DETECTED` /
/// `REQUIREMENT_REMOVED` structured warnings on layer-document saves.
#[cfg(test)]
mod requirement_change_warning_tests {
    use super::*;
    use crate::storage::docs::read_doc_hashed;
    use crate::storage::tasks::{write_task, TaskData, TaskLink};

    fn ctx(handoff: PathBuf) -> HandlerContext {
        HandlerContext {
            agent_id: None,
            project_dir: handoff.parent().unwrap().to_path_buf(),
            handoff_dir: handoff,
        }
    }

    fn setup() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).unwrap();
        std::fs::create_dir_all(handoff.join("docs")).unwrap();
        (tmp, handoff)
    }

    fn make_task_linked_to(handoff: &Path, id: &str, stable_id: &str) {
        let task_dir = handoff.join("tasks").join(id);
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: id.to_string(),
            title: format!("Task {id}"),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links: vec![TaskLink {
                target: "doc-1".to_string(),
                link_type: "requirement".to_string(),
                label: Some(stable_id.to_string()),
                ..Default::default()
            }],
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: std::collections::HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();
    }

    fn save(handoff: &Path, slug: &str, body: &str, layer: Option<&str>) -> Value {
        let mut args = json!({ "slug": slug, "title": slug, "body": body });
        if let Some(existing) = read_doc_hashed(handoff, slug).unwrap() {
            args["doc_id"] = json!(existing.id);
        }
        if let Some(l) = layer {
            args["layer"] = json!(l);
        }
        serde_json::from_str(&handle_doc_save(&ctx(handoff.to_path_buf()), &args).unwrap()).unwrap()
    }

    fn with_code<'a>(out: &'a Value, code: &str) -> Vec<&'a Value> {
        out["warnings"]
            .as_array()
            .map(|a| a.iter().filter(|w| w["code"] == code).collect())
            .unwrap_or_default()
    }

    #[test]
    fn new_sub_item_on_resave_warns_new_requirement_detected() {
        let (_tmp, handoff) = setup();
        save(
            &handoff,
            "spec",
            "# Spec\n\n### REQ-001 First\n\nBody.\n",
            Some("requirement"),
        );
        let out = save(
            &handoff,
            "spec",
            "# Spec\n\n### REQ-001 First\n\nBody.\n\n### REQ-002 Second\n\nBody.\n",
            None,
        );
        let hits = with_code(&out, "NEW_REQUIREMENT_DETECTED");
        assert_eq!(hits.len(), 1, "{out}");
        assert_eq!(hits[0]["severity"], "info");
        assert_eq!(hits[0]["affected_items"], json!(["REQ-002"]));
    }

    /// What details a requirement is not work of its own to plan.
    #[test]
    fn a_new_spec_is_not_announced() {
        let (_tmp, handoff) = setup();
        let body = "# Spec\n\n### SPEC-001 First\n\nBody.\n";
        let out = save(&handoff, "spec", body, Some("basic_spec"));
        assert!(
            with_code(&out, "NEW_REQUIREMENT_DETECTED").is_empty(),
            "{out}"
        );
    }

    fn use_minimal_profile(handoff: &Path) {
        std::fs::write(
            handoff.join("config.toml"),
            "[project]\nname = \"t\"\n\n[trace]\nprofile = \"minimal\"\n",
        )
        .unwrap();
    }

    fn new_requirement_ids(out: &Value) -> Vec<String> {
        let mut ids: Vec<String> = with_code(out, "NEW_REQUIREMENT_DETECTED")
            .iter()
            .filter_map(|w| w["affected_items"].as_array())
            .flatten()
            .filter_map(|id| id.as_str().map(String::from))
            .collect();
        ids.sort();
        ids
    }

    /// t-vfix.5: the implicit `X#ACn` acceptance items are generated, not
    /// authored, so they are never announced as a new requirement.
    #[test]
    fn implicit_acceptance_items_are_not_announced_as_new_requirements() {
        let (_tmp, handoff) = setup();
        use_minimal_profile(&handoff);
        let out = save(
            &handoff,
            "req",
            "# Req\n\n### REQ-001 Login\n\nBody.\n\n受入基準:\n- AC1: Given a user When login Then ok\n- AC2: Given bad pw When login Then rejected\n",
            Some("requirement"),
        );
        assert_eq!(new_requirement_ids(&out), vec!["REQ-001"], "{out}");
    }

    /// t-vfix.5: a composite (a `kind: group`, or any item with a tree child)
    /// is rolled up from its leaves; only the leaf definitions are announced.
    #[test]
    fn composite_nodes_are_not_announced_as_new_requirements() {
        let (_tmp, handoff) = setup();
        use_minimal_profile(&handoff);
        let out = save(
            &handoff,
            "req",
            "# Req\n\n### REQ-001 Checkout\n\n- kind: group\n\nTop.\n\n\
### REQ-002 Pay\n\n- parent: REQ-001\n\nMid (has a child, no kind declared).\n\n\
### REQ-003 Charge card\n\n- parent: REQ-002\n\nLeaf.\n\n\
### REQ-004 Standalone\n\nLeaf.\n",
            Some("requirement"),
        );
        assert_eq!(
            new_requirement_ids(&out),
            vec!["REQ-003", "REQ-004"],
            "{out}"
        );
    }

    #[test]
    fn existing_sub_item_edit_does_not_warn() {
        let (_tmp, handoff) = setup();
        save(
            &handoff,
            "spec",
            "# Spec\n\n### SPEC-001 First\n\nBody.\n",
            Some("basic_spec"),
        );
        let out = save(
            &handoff,
            "spec",
            "# Spec\n\n### SPEC-001 First\n\nChanged body.\n",
            None,
        );
        assert!(
            with_code(&out, "NEW_REQUIREMENT_DETECTED").is_empty(),
            "{out}"
        );
        assert!(with_code(&out, "REQUIREMENT_REMOVED").is_empty(), "{out}");
    }

    #[test]
    fn non_layer_doc_never_warns() {
        let (_tmp, handoff) = setup();
        save(
            &handoff,
            "plain",
            "# Plain\n\n### SPEC-001 First\n\nBody.\n",
            None,
        );
        let out = save(
            &handoff,
            "plain",
            "# Plain\n\n### SPEC-001 First\n\nBody.\n\n### SPEC-002 Second\n\nBody.\n",
            None,
        );
        assert!(
            with_code(&out, "NEW_REQUIREMENT_DETECTED").is_empty(),
            "{out}"
        );
    }

    #[test]
    fn removed_sub_item_unlinks_tasks_and_warns_with_unlinked_task_ids() {
        let (_tmp, handoff) = setup();
        save(
            &handoff,
            "spec",
            "# Spec\n\n### SPEC-001 First\n\nBody.\n\n### SPEC-002 Second\n\nBody.\n",
            Some("basic_spec"),
        );
        make_task_linked_to(&handoff, "t1", "SPEC-002");
        make_task_linked_to(&handoff, "t2", "SPEC-002");
        make_task_linked_to(&handoff, "t3", "SPEC-001");

        let out = save(
            &handoff,
            "spec",
            "# Spec\n\n### SPEC-001 First\n\nBody.\n",
            None,
        );
        let hits = with_code(&out, "REQUIREMENT_REMOVED");
        assert_eq!(hits.len(), 1, "{out}");
        assert_eq!(hits[0]["severity"], "warning");
        let msg = hits[0]["message"].as_str().unwrap();
        assert!(
            msg.contains("Requirement SPEC-002 removed from document."),
            "{msg}"
        );
        assert!(msg.contains("Unlinked tasks: [t1, t2]"), "{msg}");
        assert!(
            !msg.contains("t3"),
            "unrelated task must not be listed: {msg}"
        );

        // REQ-PLA-007: the removed requirement's links are gone from t1/t2 ...
        let read = |id: &str| {
            crate::storage::tasks::read_task(&handoff.join("tasks").join(id))
                .unwrap()
                .unwrap()
        };
        assert!(read("t1").0.task_links.is_empty());
        assert!(read("t2").0.task_links.is_empty());
        // ... status is untouched, the unrelated task keeps its link, and the
        // two now link-less tasks are reported as orphaned.
        assert_eq!(read("t1").1, "todo");
        assert_eq!(read("t3").0.task_links.len(), 1);
        let orphaned: Vec<&str> = out["orphaned_tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["task_id"].as_str().unwrap())
            .collect();
        assert_eq!(orphaned, vec!["t1", "t2"], "{out}");
        assert_eq!(out["orphaned_tasks"][0]["title"], "Task t1");
    }

    #[test]
    fn removed_sub_item_without_tasks_still_warns_with_empty_list() {
        let (_tmp, handoff) = setup();
        save(
            &handoff,
            "spec",
            "# Spec\n\n### SPEC-001 First\n\nBody.\n\n### SPEC-002 Second\n\nBody.\n",
            Some("basic_spec"),
        );
        let out = save(
            &handoff,
            "spec",
            "# Spec\n\n### SPEC-001 First\n\nBody.\n",
            None,
        );
        let hits = with_code(&out, "REQUIREMENT_REMOVED");
        assert_eq!(hits.len(), 1, "{out}");
        assert!(
            hits[0]["message"]
                .as_str()
                .unwrap()
                .contains("Affected tasks: []"),
            "{out}"
        );
    }

    #[test]
    fn update_section_returns_structured_warnings() {
        let (_tmp, handoff) = setup();
        let saved = save(
            &handoff,
            "spec",
            "# Spec\n\n## Section A\n\nOld.\n",
            Some("requirement"),
        );
        let doc_id = saved["doc_id"].as_str().unwrap().to_string();
        let doc = read_doc_hashed(&handoff, "spec").unwrap().unwrap();
        let seq = doc
            .sections
            .iter()
            .find(|s| s.heading == "Section A")
            .unwrap()
            .seq;
        let out: Value = serde_json::from_str(
            &handle_doc_update_section(
                &ctx(handoff.clone()),
                &json!({
                    "doc_id": doc_id,
                    "seq": seq,
                    "new_content": "## Section A\n\n### REQ-002 New item\n\nDetails.\n",
                }),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            with_code(&out, "NEW_REQUIREMENT_DETECTED").len(),
            1,
            "{out}"
        );
    }
}

#[cfg(test)]
mod read_existing_doc_body_tests {
    use super::*;

    #[test]
    fn missing_body_file_is_an_error_not_an_empty_body() {
        let tmp = tempfile::tempdir().unwrap();
        let err = read_existing_doc_body(tmp.path(), "vanished").unwrap_err();
        assert!(
            err.to_string().contains("doc body file missing"),
            "unexpected error: {err:#}"
        );
    }

    #[test]
    fn present_empty_body_file_reads_as_empty() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("docs")).unwrap();
        std::fs::write(tmp.path().join("docs/_doc.empty.md"), "").unwrap();
        assert_eq!(read_existing_doc_body(tmp.path(), "empty").unwrap(), "");
    }

    #[test]
    fn present_body_is_returned_verbatim() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("docs")).unwrap();
        std::fs::write(tmp.path().join("docs/_doc.full.md"), "hello\n").unwrap();
        assert_eq!(
            read_existing_doc_body(tmp.path(), "full").unwrap(),
            "hello\n"
        );
    }
}

/// t-p4-followup-nits: `NEW_REQUIREMENT_DETECTED` suppression for a requirement
/// that *reappeared* (an added id some task still links) and the behavior when
/// the task-link scan behind that decision fails.
#[cfg(test)]
mod requirement_change_diag_tests {
    use super::*;
    use crate::storage::docs::DocMetadata;
    use crate::storage::tasks::{write_task, TaskData, TaskLink};

    fn make_task_linking(handoff: &Path, id: &str, stable_id: &str) {
        let task_dir = handoff.join("tasks").join(id);
        std::fs::create_dir_all(&task_dir).unwrap();
        let data = TaskData {
            id: id.to_string(),
            title: format!("Task {id}"),
            notes: None,
            priority: None,
            created_at: None,
            updated_at: None,
            completed_at: None,
            labels: Vec::new(),
            links: Vec::new(),
            task_links: vec![TaskLink {
                target: "doc-1".to_string(),
                link_type: "requirement".to_string(),
                label: Some(stable_id.to_string()),
                ..Default::default()
            }],
            done_criteria: Vec::new(),
            schedule: None,
            dependencies: Vec::new(),
            order: None,
            assignee: None,
            lock: None,
            scope_paths: Vec::new(),
            extra: HashMap::new(),
        };
        write_task(&task_dir, "todo", &data).unwrap();
    }

    /// A `requirement`-layer document whose section index covers `BODY`
    /// (layer sync attaches each body item to the section containing it).
    fn layer_doc() -> DocMetadata {
        let mut doc = DocMetadata::new(
            "doc-1".to_string(),
            "req-doc".to_string(),
            "Req".to_string(),
            "spec".to_string(),
            "2026-01-01T00:00:00Z".to_string(),
        );
        doc.layer = Some("requirement".to_string());
        doc.split_level = 2;
        let split_doc = crate::storage::docs::split::split(BODY, doc.split_level).unwrap();
        doc.sections = crate::storage::docs::split::compute_sections(&split_doc, false);
        doc
    }

    const BODY: &str = "# Spec\n\n### REQ-001 First\n\nBody.\n\n### REQ-002 Second\n\nBody.\n";

    fn new_requirement_ids(sync: &LocalLayerSync) -> Vec<String> {
        sync.requirement_warnings
            .iter()
            .filter(|w| w.code == CODE_NEW_REQUIREMENT)
            .flat_map(|w| w.affected_items.clone())
            .collect()
    }

    #[test]
    fn requirement_change_warnings_skips_an_added_id_that_a_task_still_links() {
        let mut by_stable_id: HashMap<String, BTreeSet<String>> = HashMap::new();
        by_stable_id
            .entry("REQ-001".to_string())
            .or_default()
            .insert("t1".to_string());

        let added = ["REQ-001", "REQ-002", "REQ-003"].map(str::to_string);
        let out = requirement_change_warnings("doc-1", &added, &[], &HashMap::new(), &by_stable_id);

        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].code, CODE_NEW_REQUIREMENT);
        assert_eq!(out[0].affected_items, ["REQ-002", "REQ-003"]);
    }

    #[test]
    fn sync_does_not_announce_a_reappeared_requirement_and_restores_its_task_ids() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).unwrap();
        // t1 still links REQ-001 although no document defines it (it was
        // removed / is being moved): when it reappears it is not "new".
        make_task_linking(&handoff, "t1", "REQ-001");

        let mut doc = layer_doc();
        let mut warnings = Vec::new();
        let sync = sync_layer_items_local(&handoff, &mut doc, BODY, "now", true, &mut warnings)
            .expect("layer doc must sync");

        let announced = new_requirement_ids(&sync);
        assert_eq!(announced.len(), 1, "{announced:?} / {warnings:?}");
        assert!(announced[0].contains("REQ-002"), "{announced:?}");
        let req1 = doc
            .verification
            .as_ref()
            .unwrap()
            .items
            .iter()
            .flat_map(|i| &i.sub_items)
            .find(|s| s.stable_id.as_deref() == Some("REQ-001"))
            .unwrap();
        assert_eq!(req1.task_ids, vec!["t1".to_string()]);
    }

    #[test]
    fn failed_task_scan_warns_and_does_not_announce_added_requirements_as_new() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();
        // `tasks` exists but is not a directory: `read_dir` fails, so the
        // task-link scan fails and `by_stable_id` stays empty. Without the
        // scan result "no task links this id" is unknown, not true.
        std::fs::write(handoff.join("tasks"), "not a dir").unwrap();

        let mut doc = layer_doc();
        let mut warnings = Vec::new();
        let sync = sync_layer_items_local(&handoff, &mut doc, BODY, "now", true, &mut warnings)
            .expect("layer doc must sync");

        assert!(
            warnings
                .iter()
                .any(|w| w.contains("failed to scan task links")),
            "{warnings:?}"
        );
        assert!(
            new_requirement_ids(&sync).is_empty(),
            "a failed scan must not produce NEW_REQUIREMENT_DETECTED: {:?}",
            sync.requirement_warnings
        );
        assert_eq!(sync.created.len(), 2, "the sync itself must still succeed");
    }

    fn sync_body(doc: &mut DocMetadata, body: &str, structural: bool) -> Option<LocalLayerSync> {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).unwrap();
        let mut warnings = Vec::new();
        sync_layer_items_local(&handoff, doc, body, "now", structural, &mut warnings)
    }

    #[test]
    fn zero_item_warning_fires_for_unrecognized_prefix() {
        let body = "# Spec\n\n### RB4-P-001 Odd id\n\nBody.\n";
        let mut doc = layer_doc();
        let sync = sync_body(&mut doc, body, true).expect("layer doc must sync");

        let w = sync.zero_item_warning.expect("DIAG-D002 expected");
        assert_eq!(w.code, "DIAG-D002");
        assert_eq!(w.severity, "warning");
        assert!(w.message.contains("'requirement'"), "{w:?}");
        assert!(w.message.contains("### <PREFIX>-<NUMBER>"), "{w:?}");
        let hint = w.fix_hint.expect("fix_hint");
        assert!(
            hint.contains("REQ") && hint.contains("FR") && hint.contains("NFR"),
            "{hint}"
        );
        assert!(hint.contains("[trace.id_prefixes.requirement]"), "{hint}");
        assert_eq!(w.affected_doc_ids, vec!["doc-1".to_string()]);
    }

    #[test]
    fn zero_item_warning_absent_when_items_recognized() {
        let mut doc = layer_doc();
        let sync = sync_body(&mut doc, BODY, true).expect("layer doc must sync");
        assert!(
            sync.zero_item_warning.is_none(),
            "{:?}",
            sync.zero_item_warning
        );
    }

    #[test]
    fn zero_item_warning_absent_for_non_layer_doc() {
        let mut doc = layer_doc();
        doc.layer = None;
        let body = "# Spec\n\n### RB4-P-001 Odd id\n";
        assert!(sync_body(&mut doc, body, true).is_none());
    }

    #[test]
    fn zero_item_warning_absent_on_unchanged_body_short_circuit() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).unwrap();
        let body = "# Spec\n\n### RB4-P-001 Odd id\n";
        let mut doc = layer_doc();
        let mut warnings = Vec::new();
        let first = sync_layer_items_local(&handoff, &mut doc, body, "now", true, &mut warnings)
            .expect("first sync runs");
        assert!(first.zero_item_warning.is_some());
        // Same body, same config, no structural change: the sync short-circuits.
        let second = sync_layer_items_local(&handoff, &mut doc, body, "now", false, &mut warnings);
        assert!(second.is_none(), "short-circuit must return None");
    }

    #[test]
    fn zero_item_warning_lists_custom_prefixes_from_config() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(handoff.join("tasks")).unwrap();
        std::fs::write(
            handoff.join("config.toml"),
            "[project]\nname = \"t\"\n[trace.id_prefixes]\nrequirement = [\"RB\"]\n",
        )
        .unwrap();
        let mut doc = layer_doc();
        let mut warnings = Vec::new();
        let sync = sync_layer_items_local(
            &handoff,
            &mut doc,
            "# Spec\n\n### ZZ-001 Nope\n",
            "now",
            true,
            &mut warnings,
        )
        .expect("layer doc must sync");
        let hint = sync.zero_item_warning.expect("DIAG-D002").fix_hint.unwrap();
        assert!(hint.contains("RB"), "custom prefix must be listed: {hint}");
    }
}

#[cfg(test)]
mod plan_item_attribute_warning_tests {
    use super::*;

    fn item(id: Option<&str>, order: Option<u32>, milestone: Option<&str>) -> SubItem {
        SubItem {
            stable_id: id.map(String::from),
            tree_order: order,
            milestone: milestone.map(String::from),
            ..Default::default()
        }
    }

    fn doc(doc_type: &str, doc_milestone: Option<&str>, subs: Vec<SubItem>) -> DocMetadata {
        let mut d = DocMetadata::new(
            "doc-1".to_string(),
            "p".to_string(),
            "P".to_string(),
            doc_type.to_string(),
            "2026-11-29T00:00:00Z".to_string(),
        );
        d.milestone = doc_milestone.map(String::from);
        let vi: VerificationItem = serde_json::from_value(serde_json::json!({
            "heading": "h", "status": "pending", "sub_items": subs,
        }))
        .unwrap();
        d.verification = Some(Verification {
            status: "pending".to_string(),
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![vi],
        });
        d
    }

    #[test]
    fn complete_items_yield_no_warning() {
        let d = doc("plan", None, vec![item(Some("PL-001"), Some(1), Some("m"))]);
        assert!(plan_item_attribute_warnings(&d, true).is_empty());
    }

    #[test]
    fn per_parent_order_counts_as_order() {
        let mut s = item(Some("PL-001"), None, Some("m"));
        s.tree_order_per_parent.insert("PL-000".to_string(), 3);
        let d = doc("plan", None, vec![s]);
        assert!(plan_item_attribute_warnings(&d, true).is_empty());
    }

    #[test]
    fn one_warning_per_missing_attribute_listing_every_item() {
        let d = doc(
            "plan",
            None,
            vec![
                item(Some("PL-001"), None, None),
                item(Some("PL-002"), Some(2), None),
                item(Some("PL-003"), None, Some("m")),
            ],
        );
        let ws = plan_item_attribute_warnings(&d, true);
        assert_eq!(ws.len(), 2);
        assert!(ws
            .iter()
            .all(|w| w.code == "DIAG-D004" && w.severity == "warning"));
        assert_eq!(ws[0].affected_items, vec!["PL-001", "PL-003"]);
        assert!(ws[0].message.contains("order"));
        assert_eq!(ws[1].affected_items, vec!["PL-001", "PL-002"]);
        assert!(ws[1].message.contains("milestone"));
        assert!(ws[1].fix_hint.as_deref().unwrap().contains("- milestone:"));
        // Without milestones there is none to name.
        assert_eq!(plan_item_attribute_warnings(&d, false).len(), 1);
    }

    #[test]
    fn document_level_milestone_satisfies_the_milestone_check() {
        let d = doc("plan", Some("m"), vec![item(Some("PL-001"), Some(1), None)]);
        assert!(plan_item_attribute_warnings(&d, true).is_empty());
    }

    #[test]
    fn items_without_stable_id_and_non_plan_docs_are_ignored() {
        let d = doc("plan", None, vec![item(None, None, None)]);
        assert!(plan_item_attribute_warnings(&d, true).is_empty());
        let d = doc("spec", None, vec![item(Some("SPEC-1"), None, None)]);
        assert!(plan_item_attribute_warnings(&d, true).is_empty());
    }

    #[test]
    fn plan_without_verification_matrix_yields_nothing() {
        let mut d = doc("plan", None, vec![]);
        d.verification = None;
        assert!(plan_item_attribute_warnings(&d, true).is_empty());
    }
}
