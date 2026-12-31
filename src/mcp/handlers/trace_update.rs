//! `handoff_trace_update` (wiki/260-vmodel-m2-design.md §4.8, M2-14,
//! FR-702/FR-601's remainder): a single bulk-mutation entry point over 5 op
//! kinds — `upsert_item` (layer-document body), `link`/`unlink` (task-side
//! requirement links, via `docs::change_requirement_links`),
//! `set` (an item's runtime fields — `dev_stage`/`approval`/`impl_refs`, plus
//! `priority`/`test_refs` on a non-layer item only), `record` (one merged
//! `runs/<id>.json`, via `trace::handle_trace_record`), `clear_suspect` (one
//! `trace_suspect(action="clear")` call per op, via
//! `trace_suspect::clear_suspects`).
//!
//! **E15 (atomicity)**: every op is validated — input shape, enum values
//! (`role` ∈ implements/executes, `priority` ∈ P0-P3, `result`, `dev_stage`,
//! `approval`), and every referential lookup this op kind actually commits to
//! (document existence, `upsert_item`'s `after` target and its own `id`
//! resolving to a real item heading once rendered, `link`/`unlink`'s `item`
//! and `task`, `set`'s `item`) — *before* anything is written. An `item`
//! lookup is checked against the union of the phase-1 corpus snapshot and
//! every `id` an earlier `upsert_item` op *in this same call* already
//! planned (see [`ItemRegistry`]) — not just the snapshot — so a `link`/`set`
//! op can legally target an item an earlier op in the same call creates
//! (the fixed body-first write order below is what makes this safe to
//! *apply*, not just to validate). `record`'s `item` is deliberately **not**
//! existence-checked here: it is forwarded to `handle_trace_record`, which
//! already has its own established, documented policy of recording an
//! unresolvable `item` anyway with a warning (`runs::record_run`'s
//! `record_run_unknown_stable_id_is_saved_with_a_warning_and_no_body_hash`) —
//! duplicating a stricter check here would make `trace_update`'s `record` op
//! reject inputs the single-op `handoff_trace_record` tool still accepts,
//! for no spec-mandated reason. Validation is pure reads plus in-memory text
//! construction (the `upsert_item` rewrite happens entirely in memory at
//! this stage, which is also what makes `dry_run`'s unified-diff preview
//! possible without a second code path). If any op fails validation, nothing
//! is written and the response's `failed` names the first offending op —
//! the same contract a write-time failure (rare: an `IO`/optimistic-lock
//! error inside one of the 5 category-apply steps below) also uses, except
//! that `applied` there lists whichever earlier *categories* had already
//! been durably written (E15: "ファイルをまたぐトランザクションにはしない...
//! 途中で失敗したら適用済みの ops を返す" — this module cannot roll back a
//! category that already landed on disk, only stop before starting the next
//! one).
//!
//! Writes run in the fixed category order §4.8/E15 specify — 本文
//! (`upsert_item`) → リンク (`link`/`unlink`) → 実行時データ (`set`) → 記録
//! (`record`) → 解除 (`clear_suspect`) — regardless of the input order of
//! `ops` (an op's own `op_index`, preserved through validation, is what the
//! response's `applied[].op_index` echoes back).
//!
//! `upsert_item` across multiple target documents in one call batches them
//! through the same two-pass in-memory sequence `trace::resync_direct_edited_layer_docs`
//! uses (§2.5 step 4: "全対象文書をメモリ上で同期してからベースラインを記録
//! する") — local sync for every touched document first, then cross-document
//! `link_baselines` resolution against an in-memory corpus snapshot that
//! already reflects every touched document's brand-new hash, never a stale
//! on-disk one. Unlike that batch (which never changes any document's body
//! itself, only its derived verification metadata, so it can reuse `DocSet`'s
//! read-mutate-flush cycle as-is), `upsert_item` also changes the body, so
//! each touched document's frontmatter+body are written together in one
//! [`write_doc_with_body`] call per document under its own P-M7-style
//! optimistic-lock check — see [`apply_upsert_ops`]'s doc comment.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{json, Value};

use super::docs::{
    change_requirement_links, plain_requirement_messages, preview_link_change,
    resolve_pending_cross_doc_baselines_with_bodies, suspect_introduced_summary,
    sync_layer_items_local, unknown_covers_warning, write_requirements_summary, SyncChanges,
};
use super::suspect_summary;
use super::trace::{current_base_layer_statuses, handle_trace_record, refresh_trace_report};
use super::trace_suspect::clear_suspects;
use super::tree_guard::{
    node_from_parsed, nodes_from_corpus, nodes_from_stored_doc, orphaned_children,
    previous_from_parsed, TreeValidationFailed,
};
use super::HandlerContext;
use crate::storage::config::{push_config_warning, read_trace_config_lenient};
use crate::storage::docs::code_hash;
use crate::storage::docs::layer::{LayerRegistry, LayerSide, RegisteredLayer};
use crate::storage::docs::layer_parse::{
    default_prefix_table, parse_layer_body, ExtAttrs, ParsedItem,
};
use crate::storage::docs::layer_render::{render_acceptance_block, render_item, ItemRenderAttrs};
use crate::storage::docs::layer_sync::PendingBaseline;
use crate::storage::docs::model::{
    CodeRef, DocMetadata, TreeKindDecl, Waiver, VALID_DEV_STAGES, VALID_PRIORITIES,
};
use crate::storage::docs::split::{compose_doc_hash, compute_sections, split};
use crate::storage::docs::{
    doc_body_path, find_doc_by_id, read_all_docs, read_all_docs_with_unreadable, read_doc,
    read_doc_body, write_doc_with_body,
};
use crate::storage::layer_status::{
    read_layer_status_store, write_layer_status_store, LayerReviewRecord, LayerStatusExecutor,
};
use crate::storage::runs::is_valid_result;
use crate::storage::tasks::find_task_dir_by_id;
use crate::trace::adapter::approval_str;
use crate::trace::layer_status::{LayerStatus, ReviewStatus};
use crate::trace::tree_validate::{dotted_id_error, validate_tree_edits, TreeEdit, TreeWritePath};

const DEFAULT_HEADING_LEVEL: u8 = 3;

/// `stable_id -> [(owning doc_id, owning doc is a layer document)]`, with more
/// than one entry for a stable_id defined in several documents — built once
/// in [`handle_trace_update`] from the phase-1 corpus snapshot and extended
/// in place as each `upsert_item` op is planned, so a `link`/`unlink`/`set`
/// op later in the *same* call can target an item an earlier op in that same
/// call just created (M2-S10 rework round 2, MAJOR: the fixed body-first
/// write order, §4.8/E15, already makes this safe to *apply* — the item is
/// durably on disk by the time the `link`/`set` category runs — this map is
/// what lets *validation* see it too, instead of only consulting the
/// pre-call snapshot and rejecting a perfectly legal same-call sequence).
type ItemRegistry = HashMap<String, Vec<(String, bool)>>;

/// Seeds an [`ItemRegistry`] from every `SubItem.stable_id` already present
/// in `docs` — the pre-call state `plan_one_op` extends as `upsert_item` ops
/// are planned. A `stable_id` that (incorrectly) exists in more than one
/// document keeps every one, so a `set` op can refuse to guess
/// ([`resolve_set_owner`]).
fn build_item_registry(docs: &[DocMetadata]) -> ItemRegistry {
    let mut registry = ItemRegistry::new();
    for d in docs {
        let Some(v) = &d.verification else { continue };
        for item in &v.items {
            for sub in &item.sub_items {
                if let Some(id) = &sub.stable_id {
                    register_owner(&mut registry, id, &d.id, d.layer.is_some());
                }
            }
        }
    }
    registry
}

fn register_owner(registry: &mut ItemRegistry, stable_id: &str, doc_id: &str, is_layer: bool) {
    let owners = registry.entry(stable_id.to_string()).or_default();
    owners.retain(|(owner, _)| owner != doc_id);
    owners.push((doc_id.to_string(), is_layer));
}

/// The document whose copy of `item` a `set` op writes: the one its `doc` (slug
/// or doc_id) names, or the only one there is (FR-V0512-008).
fn resolve_set_owner(
    op_index: usize,
    raw_op: &Value,
    item: &str,
    docs: &[DocMetadata],
    registry: &ItemRegistry,
) -> Result<(String, bool)> {
    let owners = registry.get(item).ok_or_else(|| {
        anyhow::anyhow!("ops[{op_index}]: item '{item}' not found in any document")
    })?;
    let slug_of = |doc_id: &str| {
        docs.iter()
            .find(|d| d.id == doc_id)
            .map_or_else(|| doc_id.to_string(), |d| d.slug.clone())
    };
    let Some(doc) = raw_op.get("doc") else {
        if let [owner] = owners.as_slice() {
            return Ok(owner.clone());
        }
        let slugs: Vec<String> = owners.iter().map(|(id, _)| slug_of(id)).collect();
        anyhow::bail!(
            "ops[{op_index}]: item '{item}' is defined in several documents ({}); name the one to \
             write with 'doc' (slug or doc_id)",
            slugs.join(", ")
        );
    };
    let doc = doc
        .as_str()
        .filter(|d| !d.is_empty())
        .ok_or_else(|| anyhow::anyhow!("ops[{op_index}].doc must be a slug or doc_id"))?;
    owners
        .iter()
        .find(|(id, _)| id == doc || slug_of(id) == doc)
        .cloned()
        .ok_or_else(|| {
            anyhow::anyhow!("ops[{op_index}]: item '{item}' not found in document '{doc}'")
        })
}

/// Test-only injection point (SPEC-TREE-012 tests): runs between phase 1 and
/// phase 2 of every attempt, keyed by handoff directory so parallel tests
/// never see each other's hook — lets a test land a "concurrent" write
/// deterministically, without sleeps or threads.
#[cfg(test)]
mod retry_hook {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    type Hook = Box<dyn Fn(u32) + Send>;

    static HOOKS: Mutex<Option<HashMap<PathBuf, Hook>>> = Mutex::new(None);

    pub(super) fn install(handoff: PathBuf, hook: Hook) {
        HOOKS
            .lock()
            .expect("retry hook registry poisoned")
            .get_or_insert_with(HashMap::new)
            .insert(handoff, hook);
    }

    pub(super) fn run(handoff: &Path, attempt: u32) {
        if let Some(hook) = HOOKS
            .lock()
            .expect("retry hook registry poisoned")
            .as_ref()
            .and_then(|m| m.get(handoff))
        {
            hook(attempt);
        }
    }
}

/// `(len, mtime_ns)` of a document's body file, `None` when it does not exist.
type DocFingerprint = Option<(u64, u64)>;

/// `(len, mtime_ns)` of a document's `_doc.<slug>.md` file — the same
/// optimistic-lock fingerprint shape `DocSet` (`docset.rs`'s private
/// `stat_fingerprint`) uses, duplicated here rather than exposed from that
/// module (small, self-contained, no shared state) so `upsert_item`'s
/// phase-1 body read and phase-2 write can detect a concurrent writer in
/// between without routing the whole write through a `DocSet` (which would
/// reintroduce the write_doc_body + DocSet::flush double-write this same
/// rework fixes — see [`apply_upsert_ops`]'s doc comment).
fn stat_doc_fingerprint(handoff: &Path, slug: &str) -> Result<DocFingerprint> {
    match std::fs::metadata(doc_body_path(handoff, slug)) {
        Ok(meta) => {
            let mtime_ns = meta
                .modified()
                .map(|m| {
                    m.duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos() as u64
                })
                .unwrap_or(0);
            Ok(Some((meta.len(), mtime_ns)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Reads a document's optimistic-lock fingerprint FIRST, then its metadata
/// (t360.20.36). The reverse order (metadata, then fingerprint) leaves a
/// window where a concurrent write between the two is folded into the
/// "original" fingerprint although the metadata never saw it, so
/// [`apply_upsert_ops`]' re-stat finds no difference and overwrites the
/// writer's change. `None` when the document no longer exists.
fn read_doc_after_fingerprint(
    handoff: &Path,
    slug: &str,
) -> Result<Option<(DocMetadata, DocFingerprint)>> {
    read_doc_after_fingerprint_with(handoff, slug, || {})
}

/// [`read_doc_after_fingerprint`] with a seam: `after_fingerprint` runs once
/// the fingerprint is taken and before the metadata is read — the window in
/// which a concurrent writer can land. Tests use it to make that race
/// deterministic and pin the stat-then-read order.
fn read_doc_after_fingerprint_with(
    handoff: &Path,
    slug: &str,
    after_fingerprint: impl FnOnce(),
) -> Result<Option<(DocMetadata, DocFingerprint)>> {
    let fingerprint = stat_doc_fingerprint(handoff, slug)?;
    after_fingerprint();
    Ok(read_doc(handoff, slug)?.map(|doc| (doc, fingerprint)))
}

/// Maximum number of automatic retries after a concurrent-document-change
/// conflict (SPEC-TREE-012). Bounded so sustained contention fails loudly
/// instead of spinning (same budget as `DocSet`'s `load_mutate_flush_with_retry`).
const MAX_CONFLICT_RETRIES: u32 = 3;
/// Sleep before the first retry; doubled for each further one (10/20/40 ms).
const RETRY_BACKOFF_BASE_MS: u64 = 10;

/// Raised by [`apply_upsert_ops`] — before it has written anything — when a
/// touched document changed on disk after phase 1 read it. It is the only
/// failure [`handle_trace_update`] retries: no category has been applied at
/// that point, so re-running the whole call from phase 1 against the latest
/// state is a correct "reapply", and — because `record`/`clear_suspect` are
/// the categories *after* `upsert_item` — no audit file (`runs/<id>.json`,
/// `trace/clears/<id>.json`) can have been written by a failed attempt, so a
/// retried call can never record one twice.
#[derive(Debug)]
struct DocChangedConflict {
    slugs: Vec<String>,
}

impl std::fmt::Display for DocChangedConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "document(s) changed on disk since this trace_update call started, refusing to \
             overwrite: {}",
            self.slugs.join(", ")
        )
    }
}

impl std::error::Error for DocChangedConflict {}

/// Result of one [`trace_update_attempt`].
enum Attempt {
    /// The call finished (successfully or with a reported failure).
    Done(String),
    /// A touched document changed on disk before anything was written; the
    /// caller may re-run the call from phase 1.
    Conflict,
}

/// `handoff_trace_update` entry point. See this module's doc comment.
///
/// SPEC-TREE-012: when a touched document changed between validation and the
/// write (an optimistic-lock conflict), every op is re-validated and re-applied
/// against the latest on-disk state, up to [`MAX_CONFLICT_RETRIES`] times
/// with 10/20/40 ms backoff. Re-validation means a retry that the new state
/// makes illegal (e.g. someone else claimed the id) reports that failure
/// instead of overwriting.
pub fn handle_trace_update(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    for retries_used in 0..=MAX_CONFLICT_RETRIES {
        match trace_update_attempt(ctx, arguments, retries_used)? {
            Attempt::Done(out) => return Ok(out),
            Attempt::Conflict => {
                std::thread::sleep(std::time::Duration::from_millis(
                    RETRY_BACKOFF_BASE_MS << retries_used,
                ));
            }
        }
    }
    unreachable!("the final attempt (retries_used == MAX_CONFLICT_RETRIES) never returns Conflict")
}

fn trace_update_attempt(
    ctx: &HandlerContext,
    arguments: &Value,
    retries_used: u32,
) -> Result<Attempt> {
    let handoff = &ctx.handoff_dir;

    let ops_val = arguments
        .get("ops")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow::anyhow!("'ops' (non-empty array) is required"))?;
    if ops_val.is_empty() {
        anyhow::bail!("'ops' must not be empty");
    }
    let dry_run = arguments
        .get("dry_run")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // wiki/270-vmodel-m3-design.md §4.3 (M3-08, FR-407): `propose=true` runs
    // the exact same phase-1 validation + preview generation as `dry_run`,
    // but persists the result as a pending delta instead of merely returning
    // it. The two are mutually exclusive — `dry_run` throws the preview away,
    // `propose` keeps it on disk; "doing both" has no coherent meaning.
    let propose = arguments
        .get("propose")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if dry_run && propose {
        anyhow::bail!("'dry_run' and 'propose' must not both be true");
    }
    if propose {
        super::trace_delta::reject_ops_not_allowed_in_a_delta(ops_val)?;
    }
    let default_task_id = arguments
        .get("task_id")
        .and_then(|v| v.as_str())
        .map(String::from);
    let executor_kind = arguments
        .get("executor_kind")
        .and_then(|v| v.as_str())
        .unwrap_or("ai");
    if executor_kind != "ai" && executor_kind != "human" {
        anyhow::bail!("executor_kind={executor_kind:?} must be \"ai\" or \"human\"");
    }
    let executor_id = arguments
        .get("executor_id")
        .and_then(|v| v.as_str())
        .map(String::from);
    let commit = arguments
        .get("commit")
        .and_then(|v| v.as_str())
        .map(String::from);

    let (trace_config, config_warning) = read_trace_config_lenient(handoff);
    let registry = LayerRegistry::build(&trace_config.layer);
    let prefix_table = default_prefix_table(&registry, &trace_config.id_prefixes);

    // Phase 1 (E15): validate every op, in input order, before any write.
    // Building each plan is pure reads + in-memory text construction (the
    // `upsert_item` rewrite happens here, in `working_bodies`, which is also
    // what `dry_run`'s diff preview reads from — there is no second
    // "preview" code path).
    let (all_docs_snapshot, unreadable_docs) = read_all_docs_with_unreadable(handoff)?;
    let mut item_registry = build_item_registry(&all_docs_snapshot);
    let mut working_bodies: HashMap<String, WorkingBody> = HashMap::new();
    let mut plans = Plans::default();
    let mut warnings: Vec<String> = Vec::new();
    push_config_warning(&mut warnings, config_warning);
    // An unreadable document may define the item of a `set` op that names no
    // document, which `resolve_set_owner` then cannot see.
    if ops_val
        .iter()
        .any(|op| op.get("op").and_then(Value::as_str) == Some("set") && op.get("doc").is_none())
    {
        warnings.extend(super::docs::unreadable_doc_warnings(&unreadable_docs));
    }

    for (op_index, raw_op) in ops_val.iter().enumerate() {
        if let Err(msg) = plan_one_op(
            handoff,
            op_index,
            raw_op,
            default_task_id.as_deref(),
            &prefix_table,
            &registry,
            &all_docs_snapshot,
            &mut item_registry,
            &mut working_bodies,
            &mut plans,
            &mut warnings,
        ) {
            return Ok(Attempt::Done(failure_response(op_index, &msg, &warnings)));
        }
    }

    for record in &plans.records {
        let field = format!("ops[{}].evidence", record.op_index);
        warnings.extend(
            record
                .evidence
                .iter()
                .filter_map(|e| super::evidence_paths::warning(ctx, &field, e)),
        );
    }

    #[cfg(test)]
    retry_hook::run(handoff, retries_used);

    if dry_run {
        let refused = preview_refused_links(handoff, &plans.links, &mut warnings)?;
        return Ok(Attempt::Done(dry_run_response(
            &plans,
            &working_bodies,
            &refused,
            &warnings,
        )));
    }

    if propose {
        // §4.3 steps 1-2 (phase-1 validation + preview) are already done
        // above — reuse `dry_run_response`'s exact preview shape as the
        // ops-to-persist input to `trace_delta`'s shared create path (step
        // 3), skipping phase 2 (no write to the body ever happens, step 4).
        let description = arguments
            .get("description")
            .and_then(|v| v.as_str())
            .map(String::from);
        let extra_args = match default_task_id.as_deref() {
            Some(tid) => json!({"task_id": tid}),
            None => json!({}),
        };
        let super::trace_delta::ValidatedDelta {
            record,
            warnings,
            refused,
        } = super::trace_delta::create_delta_from_validated_ops(
            ctx,
            ops_val,
            description,
            executor_kind,
            executor_id.as_deref(),
            &extra_args,
        )?;
        let mut out = json!({
            "delta_id": record.delta_id,
            "ops_count": record.ops.len(),
            "previews": record.previews.iter().map(|p| json!({"op_index": p.op_index, "diff": p.diff})).collect::<Vec<_>>(),
            "warnings": warnings,
            "propose": true,
        });
        if let Some(refused) = refused {
            out["refused"] = refused;
        }
        return Ok(Attempt::Done(
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()),
        ));
    }

    // Phase 2: apply in the fixed §4.8/E15 category order. Each category
    // function either fully succeeds (appending to `applied`) or returns an
    // error, in which case this function stops immediately — categories not
    // yet reached are never attempted, matching E15's "途中で失敗したら適用
    // 済みの ops を返す" (the categories already durably written stay
    // written; this module does not attempt a cross-file rollback, E15's own
    // "ファイルをまたぐトランザクションにはしない").
    let mut applied: Vec<Value> = Vec::new();
    let now = chrono::Utc::now().to_rfc3339();
    let mut all_def_changed = SyncChanges::default();
    let mut orphaned: Vec<String> = Vec::new();

    if let Err(e) = apply_upsert_ops(
        handoff,
        &plans.upserts,
        &working_bodies,
        &all_docs_snapshot,
        &now,
        &mut applied,
        &mut warnings,
        &mut all_def_changed,
        &mut orphaned,
    ) {
        if e.downcast_ref::<DocChangedConflict>().is_some() && retries_used < MAX_CONFLICT_RETRIES {
            return Ok(Attempt::Conflict);
        }
        let mut message = e.to_string();
        if retries_used > 0 {
            message.push_str(&format!(
                " (gave up after {retries_used} automatic retries)"
            ));
        }
        return Ok(Attempt::Done(partial_failure_response(
            plans.upserts.first().map(|p| p.op_index).unwrap_or(0),
            &message,
            applied,
            warnings,
        )));
    }

    let refused = match apply_link_ops(handoff, &plans.links, &mut applied, &mut warnings) {
        Ok(refused) => refused,
        Err(e) => {
            return Ok(Attempt::Done(partial_failure_response(
                plans.links.first().map(|p| p.op_index).unwrap_or(0),
                &e.to_string(),
                applied,
                warnings,
            )))
        }
    };

    if let Err(e) = apply_set_ops(
        handoff,
        &plans.sets,
        &now,
        executor_kind,
        executor_id.as_deref(),
        &mut applied,
        &mut warnings,
    ) {
        return Ok(Attempt::Done(partial_failure_response(
            plans.sets.first().map(|p| p.op_index).unwrap_or(0),
            &e.to_string(),
            applied,
            warnings,
        )));
    }

    if let Err(e) = apply_record_ops(
        ctx,
        &plans.records,
        executor_kind,
        executor_id.as_deref(),
        commit.as_deref(),
        default_task_id.as_deref(),
        &mut applied,
        &mut warnings,
    ) {
        return Ok(Attempt::Done(partial_failure_response(
            plans.records.first().map(|p| p.op_index).unwrap_or(0),
            &e.to_string(),
            applied,
            warnings,
        )));
    }

    if let Err(e) = apply_clear_ops(
        ctx,
        &plans.clears,
        executor_kind,
        executor_id.as_deref(),
        &mut applied,
        &mut warnings,
    ) {
        return Ok(Attempt::Done(partial_failure_response(
            plans.clears.first().map(|p| p.op_index).unwrap_or(0),
            &e.to_string(),
            applied,
            warnings,
        )));
    }

    // Last category: the `verified` precondition must see the state every
    // earlier category (notably `record`) just wrote.
    if let Err(e) = apply_layer_status_ops(
        handoff,
        &plans.layer_statuses,
        &now,
        executor_kind,
        executor_id.as_deref(),
        &mut applied,
    ) {
        return Ok(Attempt::Done(partial_failure_response(
            plans
                .layer_statuses
                .first()
                .map(|p| p.op_index)
                .unwrap_or(0),
            &e.to_string(),
            applied,
            warnings,
        )));
    }

    applied.sort_by_key(|v| v.get("op_index").and_then(|i| i.as_u64()).unwrap_or(0));

    let suspect_introduced = if all_def_changed.is_empty() {
        Value::Null
    } else {
        let fresh_docs = read_all_docs(handoff)?;
        suspect_introduced_summary(handoff, &fresh_docs, &all_def_changed)?.unwrap_or(Value::Null)
    };

    let sets_covers = |op: &Value| op["attrs"].get("covers").is_some();
    let ops = arguments.get("ops").and_then(Value::as_array);
    if ops.is_some_and(|ops| ops.iter().any(sets_covers)) {
        let docs = read_all_docs(handoff)?;
        let told = docs
            .iter()
            .filter_map(|doc| unknown_covers_warning(&docs, &doc.id));
        warnings.extend(told);
    }

    let mut out = json!({
        "applied": applied,
        "warnings": warnings,
        "suspect_introduced": suspect_introduced,
        "orphaned_children": orphaned,
    });
    report_refused(&mut out, &refused);
    Ok(Attempt::Done(serde_json::to_string_pretty(&out)?))
}

fn failure_response(op_index: usize, error: &anyhow::Error, warnings: &[String]) -> String {
    let mut failed = json!({"op_index": op_index, "error": error.to_string()});
    // SPEC-TREE-002: a requirement-tree rejection also carries its errors in
    // the structured `{code, item, message, path?}` shape.
    if let Some(tree) = error.downcast_ref::<TreeValidationFailed>() {
        failed["errors"] = tree.errors_json();
    }
    let out = json!({
        "applied": [],
        "failed": failed,
        "warnings": warnings,
    });
    serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string())
}

fn partial_failure_response(
    op_index: usize,
    error: &str,
    applied: Vec<Value>,
    warnings: Vec<String>,
) -> String {
    let out = json!({
        "applied": applied,
        "failed": {"op_index": op_index, "error": error},
        "warnings": warnings,
    });
    serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string())
}

fn dry_run_response(
    plans: &Plans,
    working_bodies: &HashMap<String, WorkingBody>,
    refused: &[&PlannedLink],
    warnings: &[String],
) -> String {
    let mut applied: Vec<Value> = Vec::new();
    for p in &plans.upserts {
        let wb = &working_bodies[&p.doc_id];
        applied.push(json!({
            "op_index": p.op_index,
            "op": "upsert_item",
            "result": {
                "doc": wb.slug,
                "id": p.id,
                "created": p.created,
                "diff": p.diff,
            },
        }));
    }
    for p in &plans.links {
        if !refused.iter().any(|r| r.op_index == p.op_index) {
            applied.push(p.report());
        }
    }
    for p in &plans.sets {
        applied.push(json!({
            "op_index": p.op_index,
            "op": "set",
            "result": {
                "item": p.item,
                "doc_id": p.doc_id,
                "dev_stage": p.dev_stage,
                "approval": p.approval,
                "waive_reason": waive_reason_json(&p.waive),
                "waive_approved_by": waive_approved_by_json(&p.waive),
            },
        }));
    }
    for p in &plans.records {
        applied.push(json!({
            "op_index": p.op_index,
            "op": "record",
            "result": {"item": p.item, "result": p.result},
        }));
    }
    for p in &plans.clears {
        applied.push(json!({
            "op_index": p.op_index,
            "op": "clear_suspect",
            "result": {"target": p.target, "reason": p.reason},
        }));
    }
    for p in &plans.layer_statuses {
        applied.push(json!({
            "op_index": p.op_index,
            "op": "set_layer_status",
            "result": {"layer": p.layer, "status": review_status_label(p.review)},
        }));
    }
    applied.sort_by_key(|v| v.get("op_index").and_then(|i| i.as_u64()).unwrap_or(0));
    let mut out = json!({
        "applied": applied,
        "warnings": warnings,
        "dry_run": true,
    });
    report_refused(&mut out, refused);
    serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string())
}

#[derive(Default)]
struct Plans {
    upserts: Vec<PlannedUpsert>,
    links: Vec<PlannedLink>,
    sets: Vec<PlannedSet>,
    records: Vec<PlannedRecord>,
    clears: Vec<PlannedClear>,
    layer_statuses: Vec<PlannedLayerStatus>,
}

struct WorkingBody {
    slug: String,
    current: String,
    /// This document's metadata exactly as the phase-1 snapshot read it
    /// (`all_docs_snapshot`'s own copy) — the base [`apply_upsert_ops`]
    /// mutates in memory (new `content_hash`/sections/verification) before
    /// its single [`write_doc_with_body`] write, never a value re-read from
    /// disk mid-call.
    doc: DocMetadata,
    /// `(len, mtime_ns)` of `_doc.<slug>.md` at the moment this document's
    /// body was first read into `current` (phase 1) — `None` only in the
    /// pathological case where the file vanished between `resolve_doc` and
    /// the stat call. [`apply_upsert_ops`] re-stats and compares against
    /// this right before writing (P-M7-style optimistic lock, M2-S10 rework
    /// round 2 MAJOR fix): a mismatch means another process wrote this
    /// document between validation and write, which must not be silently
    /// overwritten.
    original_fingerprint: DocFingerprint,
}

struct PlannedUpsert {
    op_index: usize,
    doc_id: String,
    id: String,
    created: bool,
    diff: String,
}

struct PlannedLink {
    op_index: usize,
    link: bool, // true = link, false = unlink
    task_id: String,
    item: String,
    role: Option<String>,
}

impl PlannedLink {
    /// Its entry in `applied`.
    fn report(&self) -> Value {
        json!({
            "op_index": self.op_index,
            "op": if self.link { "link" } else { "unlink" },
            "result": {"task_id": self.task_id, "item": self.item, "role": self.role},
        })
    }
}

/// Adds `refused` to a response: the link ops that were (or would be) left out
/// although the call succeeds, because of a document that cannot be read or an
/// id several documents define. The warnings say why. No key when there is
/// none.
fn report_refused(out: &mut Value, refused: &[&PlannedLink]) {
    if refused.is_empty() {
        return;
    }
    out["refused"] = refused
        .iter()
        .map(|p| {
            json!({
                "op_index": p.op_index,
                "op": if p.link { "link" } else { "unlink" },
                "task_id": p.task_id,
                "item": p.item,
            })
        })
        .collect();
}

struct PlannedSet {
    op_index: usize,
    item: String,
    doc_id: String,
    dev_stage: Option<String>,
    approval: Option<String>,
    impl_refs: Option<Vec<CodeRef>>,
    /// `None` = leave as is, `Some(None)` = clear (an explicit `null`).
    priority: Option<Option<String>>,
    test_refs: Option<Vec<CodeRef>>,
    waive: Option<WaiveUpdate>,
}

/// FR-522 `set.waive_reason`/`waive_approved_by`: both are written together
/// (a waiver without an approver is not a valid record) or cleared together.
enum WaiveUpdate {
    Set { reason: String, approved_by: String },
    Clear,
}

struct PlannedRecord {
    op_index: usize,
    item: String,
    result: String,
    note: Option<String>,
    evidence: Vec<String>,
}

struct PlannedClear {
    op_index: usize,
    target: Value,
    reason: String,
}

/// One `set_layer_status` op (FR-510): `review` is the explicit status to
/// record, `None` for `reset` (drop the explicit record, falling back to the
/// derived status).
struct PlannedLayerStatus {
    op_index: usize,
    layer: String,
    review: Option<ReviewStatus>,
}

/// Resolves a document by either its file-naming `slug` or its stable `id`
/// (same small duplicate as `trace_scaffold::resolve_doc_by_slug_or_id` /
/// `task_checklist::resolve_doc_by_slug_or_id` — `docs::resolve_doc` itself
/// stays private, per those modules' own precedent).
fn parse_waive_update(op_index: usize, raw_op: &Value) -> Result<Option<WaiveUpdate>> {
    let reason = raw_op.get("waive_reason");
    let approver = raw_op.get("waive_approved_by");
    let text = |key: &str, v: &Value| -> Result<String> {
        let s = v
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "ops[{op_index}]: {key} must be a non-empty string (or null to clear)"
                )
            })?;
        Ok(s.to_string())
    };
    match (reason, approver) {
        (None, None) => Ok(None),
        (Some(Value::Null), Some(Value::Null)) => Ok(Some(WaiveUpdate::Clear)),
        (Some(r), Some(a)) if !r.is_null() && !a.is_null() => Ok(Some(WaiveUpdate::Set {
            reason: text("waive_reason", r)?,
            approved_by: text("waive_approved_by", a)?,
        })),
        _ => anyhow::bail!(
            "ops[{op_index}]: waive_reason and waive_approved_by must be given together \
             (both strings to record a waiver, both null to clear it)"
        ),
    }
}

fn waive_reason_json(w: &Option<WaiveUpdate>) -> Option<&str> {
    match w {
        Some(WaiveUpdate::Set { reason, .. }) => Some(reason),
        _ => None,
    }
}

fn waive_approved_by_json(w: &Option<WaiveUpdate>) -> Option<&str> {
    match w {
        Some(WaiveUpdate::Set { approved_by, .. }) => Some(approved_by),
        _ => None,
    }
}

fn resolve_doc_by_slug_or_id(handoff: &Path, slug_or_id: &str) -> Result<Option<DocMetadata>> {
    if let Some(doc) = read_doc(handoff, slug_or_id)? {
        return Ok(Some(doc));
    }
    find_doc_by_id(handoff, slug_or_id)
}

fn str_or_none(v: &Value) -> Option<String> {
    v.as_str().and_then(|s| {
        if s.is_empty() {
            None
        } else {
            Some(s.to_string())
        }
    })
}

fn string_list(v: &Value) -> Vec<String> {
    match v {
        Value::Array(arr) => arr
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect(),
        Value::String(s) => vec![s.clone()],
        _ => Vec::new(),
    }
}

/// `attrs.parent`: a comma-separated string or an array of strings (each
/// possibly comma-separated); entries trimmed, empty ones dropped, repeats
/// removed. An empty string / empty array / `null` clears the parents.
fn parent_list(v: &Value) -> Vec<String> {
    let raw: Vec<&str> = match v {
        Value::String(s) => vec![s.as_str()],
        Value::Array(arr) => arr.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    for entry in raw.iter().flat_map(|s| s.split(',')) {
        let entry = entry.trim();
        if !entry.is_empty() && !out.iter().any(|p| p == entry) {
            out.push(entry.to_string());
        }
    }
    out
}

/// `attrs.order` / `attrs.order@<parent>`: a non-negative integer that fits
/// a `u32`; anything else (including `null` / `""`) means "unset".
fn order_value(v: &Value) -> Option<u32> {
    v.as_u64().and_then(|n| u32::try_from(n).ok())
}

/// `attrs.condition` / `attrs.condition@<parent>`: a trimmed, non-empty,
/// single-line label; anything else (including `null` / `""` / whitespace
/// only) means "unset".
fn condition_value(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Rejects malformed requirement-tree and reserved attrs (`parent` / `order` /
/// `order@<parent>` / `kind` / `condition` / `condition@<parent>` /
/// `assignee` / `needs`) up front: `null` and `""` clear a value, any
/// other wrong shape or out-of-range value is an error rather than being
/// silently dropped.
fn validate_tree_attrs(op_index: usize, attrs: Option<&Value>) -> Result<()> {
    let Some(map) = attrs.and_then(Value::as_object) else {
        return Ok(());
    };
    let is_clear = |v: &Value| v.is_null() || v.as_str().is_some_and(str::is_empty);
    for (key, v) in map {
        let problem = match key.as_str() {
            "parent" => {
                let ok = match v {
                    Value::Null | Value::String(_) => true,
                    Value::Array(arr) => arr.iter().all(Value::is_string),
                    _ => false,
                };
                (!ok).then(|| {
                    "attrs.parent must be a string (comma-separated ids) or an array of id \
                     strings"
                        .to_string()
                })
            }
            "kind" => {
                let valid = is_clear(v) || v.as_str().and_then(TreeKindDecl::parse).is_some();
                (!valid).then(|| {
                    let expected = TreeKindDecl::VALUES
                        .iter()
                        .map(|k| format!("\"{k}\""))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("invalid attrs.kind {v}; expected one of {expected} (or \"\" to clear)")
                })
            }
            k if k == "condition" || k.starts_with("condition@") => {
                let valid = v.is_null() || v.as_str().is_some_and(|s| !s.contains(['\n', '\r']));
                (!valid).then(|| {
                    format!(
                        "invalid attrs.{k} {v}; expected a single-line label string (or \"\" \
                         to clear)"
                    )
                })
            }
            k if k == "order" || k.starts_with("order@") => {
                let valid = is_clear(v) || order_value(v).is_some();
                (!valid).then(|| {
                    format!(
                        "invalid attrs.{k} {v}; expected a non-negative integer (or \"\" to \
                         clear)"
                    )
                })
            }
            "assignee" => {
                let valid = v.is_null() || v.as_str().is_some_and(|s| !s.contains(['\n', '\r']));
                (!valid).then(|| {
                    "invalid attrs.assignee; expected a single-line roster key string (or \"\" \
                     to clear)"
                        .to_string()
                })
            }
            "needs" => {
                let valid = match v {
                    Value::Null => true,
                    Value::String(s) => !s.contains(['\n', '\r']),
                    Value::Array(arr) => arr.iter().all(Value::is_string),
                    _ => false,
                };
                (!valid).then(|| {
                    "invalid attrs.needs; expected a comma-separated layer-id string or an array \
                     of layer-id strings (or \"\" to clear)"
                        .to_string()
                })
            }
            _ => None,
        };
        if let Some(problem) = problem {
            anyhow::bail!("ops[{op_index}]: {problem}");
        }
        if let Some(target) = key
            .strip_prefix("order@")
            .or_else(|| key.strip_prefix("condition@"))
        {
            if target.trim().is_empty() {
                anyhow::bail!("ops[{op_index}]: attrs.{key} needs a parent id after '@'");
            }
        }
    }
    Ok(())
}

/// Every `attrs` key `upsert_item` understands (the `order@<parent>` /
/// `condition@<parent>` families are matched by prefix in
/// [`unknown_attr_keys`]).
const KNOWN_ATTR_KEYS: [&str; 24] = [
    "layer",
    "refines",
    "verifies",
    "priority",
    "method",
    "test",
    "parent",
    "order",
    "kind",
    "condition",
    "rationale",
    "derived",
    "waive-verify",
    "waive-refine",
    "needs",
    "assignee",
    "from",
    "environment",
    "milestone",
    "covers",
    "mock",
    "golden",
    "viewport",
    "capture_method",
];

/// The `attrs` keys of an `upsert_item` op that nothing reads — they would be
/// dropped without a trace, so the caller reports them as a warning.
fn unknown_attr_keys(attrs: Option<&Value>) -> Vec<&str> {
    attrs
        .and_then(Value::as_object)
        .map(|m| {
            m.keys()
                .map(String::as_str)
                .filter(|k| {
                    !KNOWN_ATTR_KEYS.contains(k)
                        && !k.starts_with("order@")
                        && !k.starts_with("condition@")
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The op-level keys each `ops[]` entry kind reads. Anything else on the op
/// object is dropped without effect, so [`plan_one_op`] reports it as a
/// warning (a warning, not an error: a client that always sent an extra key
/// keeps working). `None` for an unrecognised op kind, which is rejected on
/// its own further down.
fn known_op_keys(op: &str) -> Option<&'static [&'static str]> {
    Some(match op {
        "upsert_item" => &[
            "op",
            "doc",
            "id",
            "title",
            "statement",
            "acceptance",
            "attrs",
            "after",
        ],
        "link" | "unlink" => &["op", "item", "task", "role"],
        "set" => &[
            "op",
            "item",
            "doc",
            "dev_stage",
            "approval",
            "impl_refs",
            "priority",
            "test_refs",
            "waive_reason",
            "waive_approved_by",
        ],
        "record" => &["op", "item", "result", "note", "evidence"],
        "clear_suspect" => &[
            "op", "reason", "item", "upstream", "task_id", "layer", "result",
        ],
        "set_layer_status" => &["op", "layer", "status"],
        _ => return None,
    })
}

/// The `order@X` / `condition@X` rule: after the op's attrs are merged into
/// the item, every remaining per-parent key's `X` must be one of the item's
/// declared `- parent:` ids (declared, not validated: whether the parent is
/// valid is the tree guard's concern, which rejects a dangling one on its own).
/// Only checked when the op itself
/// touches `parent` or an `@` key, so an unrelated edit of an item carrying a
/// legacy stale key still goes through (the `attr_unknown_parent` lint gap
/// reports it). Clearing a key removes it before this check, so clearing is
/// always allowed.
fn validate_at_targets(
    op_index: usize,
    id: &str,
    attrs_arg: Option<&Value>,
    item: &ParsedItem,
) -> Result<()> {
    let touches = attrs_arg.and_then(Value::as_object).is_some_and(|m| {
        m.keys()
            .any(|k| k == "parent" || k.starts_with("order@") || k.starts_with("condition@"))
    });
    if !touches {
        return Ok(());
    }
    let ext = &item.ext_attrs;
    let stale: Vec<String> = ext
        .tree_order_per_parent
        .keys()
        .map(|p| format!("order@{p}"))
        .chain(
            ext.tree_condition_per_parent
                .keys()
                .map(|p| format!("condition@{p}")),
        )
        .filter(|key| {
            let target = key.split_once('@').map_or("", |(_, t)| t);
            !ext.tree_parents.iter().any(|p| p == target)
        })
        .collect();
    if stale.is_empty() {
        return Ok(());
    }
    let declared = if ext.tree_parents.is_empty() {
        "none".to_string()
    } else {
        ext.tree_parents.join(", ")
    };
    anyhow::bail!(
        "ops[{op_index}]: item '{id}' has {} whose target is not among its declared parents \
         ({declared}); add the target to attrs.parent, or clear the key in the same op (e.g. \
         {{\"{}\": \"\"}})",
        stale.join(", "),
        stale[0]
    )
}

/// The renderable `reserved` map for an existing item: its generic reserved
/// keys plus `assignee` / `needs`, which the parser promoted out of
/// `ExtAttrs::reserved` into their own fields — without folding them back in
/// here, re-rendering the item would silently drop both lines.
fn reserved_from_ext(ext: &ExtAttrs) -> BTreeMap<String, String> {
    let mut reserved = ext.reserved.clone();
    if let Some(assignee) = &ext.assignee {
        reserved.insert("assignee".to_string(), assignee.clone());
    }
    if let Some(needs) = &ext.needs {
        reserved.insert("needs".to_string(), needs.join(", "));
    }
    reserved
}

/// `attrs.assignee` / `attrs.needs` value -> the line value to render, or
/// `None` to clear. `needs` accepts a comma-separated string or an array of
/// ids (entries trimmed, empties dropped); an empty array is the explicit
/// "no coverage" list (`- needs:` with nothing after it), while `""` / `null`
/// clear the attribute.
fn reserved_attr_value(key: &str, v: &Value) -> Option<String> {
    match (key, v) {
        (_, Value::Null) => None,
        (_, Value::String(s)) if s.trim().is_empty() => None,
        ("needs", Value::Array(arr)) => Some(
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        (_, Value::String(s)) => Some(s.trim().to_string()),
        _ => None,
    }
}

/// Builds the merged [`ItemRenderAttrs`] for an `upsert_item` op: starts from
/// `existing`'s current attributes (full fidelity, including reserved
/// `assignee`/`needs` keys the op's `attrs` schema doesn't even expose) and
/// overlays only the sub-keys actually present in `attrs_arg` — "渡した部分
/// だけを置き換える" (§4.8) applied at the per-attribute-key granularity
/// (the alternative reading — `attrs` as a single all-or-nothing block
/// replacement — would silently drop an existing `assignee`/`needs`/
/// `rationale` the op never mentioned; see this task's dev report for the
/// full reasoning). Returns the merged attrs plus every `(axis, reason)` pair
/// whose derived/waive-* value is new or changed since `existing` (E4's
/// `waiver_added` warning input). `existing: None` (brand-new item) is
/// itself a "before" of all-`None`/empty, so a creation call that sets
/// `attrs.derived`/`attrs.waive-verify`/`attrs.waive-refine` to a non-empty
/// value *also* reports it here (M2-S10 rework round 2, MAJOR fix: creating
/// an already-waived item used to be the one way to add a waiver with no
/// `waiver_added` warning at all — exactly the silent-AI-waiver E4 exists to
/// prevent).
fn build_render_attrs(
    existing: Option<&ParsedItem>,
    attrs_arg: Option<&Value>,
) -> (ItemRenderAttrs, Vec<(String, String)>) {
    let mut out = match existing {
        Some(item) => ItemRenderAttrs {
            layer: item.attrs.layer.clone(),
            refines: item.attrs.refines.clone(),
            verifies: item.attrs.verifies.clone(),
            priority: item.attrs.priority.clone(),
            from: item.ext_attrs.from.clone(),
            method: item.attrs.method.clone(),
            environment: item.ext_attrs.environment.clone(),
            milestone: item.ext_attrs.milestone.clone(),
            covers: item.ext_attrs.covers.clone(),
            mock: item.ext_attrs.mock.clone(),
            golden: item.ext_attrs.golden.clone(),
            viewport: item.ext_attrs.viewport.clone(),
            capture_method: item.ext_attrs.capture_method.clone(),
            test_refs: item.attrs.test_refs.clone(),
            rationale: item.ext_attrs.rationale.clone(),
            derived: item.ext_attrs.derived.clone(),
            waivers: item.ext_attrs.waivers.clone(),
            reserved: reserved_from_ext(&item.ext_attrs),
            parents: item.ext_attrs.tree_parents.clone(),
            order: item.ext_attrs.tree_order,
            order_per_parent: item.ext_attrs.tree_order_per_parent.clone(),
            kind: item.ext_attrs.tree_kind_decl,
            condition: item.ext_attrs.tree_condition.clone(),
            condition_per_parent: item.ext_attrs.tree_condition_per_parent.clone(),
        },
        None => ItemRenderAttrs::default(),
    };

    let derived_before = out.derived.clone();
    let verify_before = out
        .waivers
        .iter()
        .find(|w| w.axis == "verify")
        .map(|w| w.reason.clone());
    let refine_before = out
        .waivers
        .iter()
        .find(|w| w.axis == "refine")
        .map(|w| w.reason.clone());

    if let Some(attrs) = attrs_arg {
        if let Some(v) = attrs.get("layer") {
            out.layer = str_or_none(v);
        }
        if let Some(v) = attrs.get("refines") {
            out.refines = string_list(v);
        }
        if let Some(v) = attrs.get("verifies") {
            out.verifies = string_list(v);
        }
        if let Some(v) = attrs.get("priority") {
            out.priority = str_or_none(v);
        }
        if let Some(v) = attrs.get("method") {
            out.method = str_or_none(v);
        }
        if let Some(v) = attrs.get("from") {
            out.from = str_or_none(v);
        }
        if let Some(v) = attrs.get("environment") {
            out.environment = str_or_none(v);
        }
        if let Some(v) = attrs.get("milestone") {
            out.milestone = str_or_none(v);
        }
        if let Some(v) = attrs.get("covers") {
            out.covers = parent_list(v);
        }
        if let Some(v) = attrs.get("mock") {
            out.mock = str_or_none(v);
        }
        if let Some(v) = attrs.get("golden") {
            out.golden = str_or_none(v);
        }
        if let Some(v) = attrs.get("viewport") {
            out.viewport = str_or_none(v);
        }
        if let Some(v) = attrs.get("capture_method") {
            out.capture_method = str_or_none(v);
        }
        if let Some(v) = attrs.get("test") {
            out.test_refs = string_list(v);
        }
        if let Some(v) = attrs.get("parent") {
            out.parents = parent_list(v);
        }
        if let Some(v) = attrs.get("order") {
            out.order = order_value(v);
        }
        if let Some(v) = attrs.get("kind") {
            out.kind = v.as_str().and_then(TreeKindDecl::parse);
        }
        if let Some(v) = attrs.get("condition") {
            out.condition = condition_value(v);
        }
        if let Some(map) = attrs.as_object() {
            for (key, v) in map {
                if let Some(parent_id) = key.strip_prefix("order@") {
                    match order_value(v) {
                        Some(n) => {
                            out.order_per_parent.insert(parent_id.to_string(), n);
                        }
                        None => {
                            out.order_per_parent.remove(parent_id);
                        }
                    }
                } else if let Some(parent_id) = key.strip_prefix("condition@") {
                    match condition_value(v) {
                        Some(label) => {
                            out.condition_per_parent
                                .insert(parent_id.to_string(), label);
                        }
                        None => {
                            out.condition_per_parent.remove(parent_id);
                        }
                    }
                }
            }
        }
        for key in ["assignee", "needs"] {
            if let Some(v) = attrs.get(key) {
                match reserved_attr_value(key, v) {
                    Some(value) => {
                        out.reserved.insert(key.to_string(), value);
                    }
                    None => {
                        out.reserved.remove(key);
                    }
                }
            }
        }
        if let Some(v) = attrs.get("rationale") {
            out.rationale = str_or_none(v);
        }
        if let Some(v) = attrs.get("derived") {
            out.derived = str_or_none(v);
        }
        if attrs.get("waive-verify").is_some() || attrs.get("waive-refine").is_some() {
            let verify_reason = match attrs.get("waive-verify") {
                Some(v) => str_or_none(v),
                None => verify_before.clone(),
            };
            let refine_reason = match attrs.get("waive-refine") {
                Some(v) => str_or_none(v),
                None => refine_before.clone(),
            };
            let mut new_waivers = Vec::new();
            if let Some(r) = verify_reason {
                new_waivers.push(Waiver {
                    axis: "verify".to_string(),
                    reason: r,
                });
            }
            if let Some(r) = refine_reason {
                new_waivers.push(Waiver {
                    axis: "refine".to_string(),
                    reason: r,
                });
            }
            out.waivers = new_waivers;
        }
    }

    // M2-S10 rework round 2 (MAJOR fix): this diff-based detection used to
    // run only `if existing.is_some()` — exempting a brand-new item from
    // E4's warning entirely, so creating REQ-002 with `derived`/`waive-*`
    // attrs already set in the same `upsert_item` call that creates it never
    // warned at all (the easiest way to slip an unreviewed waiver past E4).
    // No `existing.is_some()` guard is needed here: for a new item `out` was
    // built from `ItemRenderAttrs::default()` above, so `derived_before`/
    // `verify_before`/`refine_before` are already `None` — comparing
    // `out.derived != derived_before` etc. unconditionally correctly fires
    // exactly when a creation call's `attrs` sets a new non-empty value, and
    // still correctly stays silent when an existing item's `upsert_item`
    // call omits `attrs.derived`/`attrs.waive-*` entirely (the match arms
    // above leave `out` equal to `*_before` in that case) or re-sends the
    // exact same reason it already had.
    let mut waiver_added: Vec<(String, String)> = Vec::new();
    if out.derived != derived_before {
        if let Some(reason) = &out.derived {
            waiver_added.push(("derived".to_string(), reason.clone()));
        }
    }
    let verify_after = out
        .waivers
        .iter()
        .find(|w| w.axis == "verify")
        .map(|w| w.reason.clone());
    if verify_after != verify_before {
        if let Some(reason) = &verify_after {
            waiver_added.push(("verify".to_string(), reason.clone()));
        }
    }
    let refine_after = out
        .waivers
        .iter()
        .find(|w| w.axis == "refine")
        .map(|w| w.reason.clone());
    if refine_after != refine_before {
        if let Some(reason) = &refine_after {
            waiver_added.push(("refine".to_string(), reason.clone()));
        }
    }

    (out, waiver_added)
}

/// A minimal unified-diff-style hunk scoped to exactly the lines this one
/// `upsert_item` op changed — not a whole-document diff (which would need a
/// general LCS/Myers implementation this crate has no dependency for). Since
/// this module already knows the precise line range being replaced (or the
/// insertion point for a new item), a single `@@ -start,oldlen +start,newlen
/// @@` hunk is both a faithful unified-diff rendering of this specific
/// change and cheaper than diffing the whole body. `start` is 1-based,
/// matching `ParsedItem::start_line`'s own convention.
fn unified_diff_hunk(start_line: usize, old_lines: &[&str], new_lines: &[&str]) -> String {
    let mut out = format!(
        "@@ -{},{} +{},{} @@\n",
        start_line,
        old_lines.len(),
        start_line,
        new_lines.len()
    );
    for line in old_lines {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in new_lines {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Applies one `upsert_item` op's effect to `body` (already parsed into
/// `parsed` by the caller — re-parsed fresh for every op touching the same
/// document, see `plan_one_op`'s doc comment on `working_bodies`). Returns
/// the new full body text, whether this created a new item, and a unified
/// diff hunk of just the change.
#[allow(clippy::too_many_arguments)] // established codebase convention (see other call sites of this attribute); these are independent op-field values from a single JSON input, not something a struct would meaningfully group without adding indirection for its own sake.
fn apply_upsert_to_body(
    body: &str,
    doc_layer: Option<&str>,
    prefix_table: &HashMap<String, Vec<String>>,
    id: &str,
    title_arg: Option<&str>,
    statement_arg: Option<&str>,
    acceptance_arg: Option<&[(String, String)]>,
    attrs_arg: Option<&Value>,
    after_arg: Option<&str>,
) -> (String, bool, String, Vec<(String, String)>) {
    let parsed = parse_layer_body(body, doc_layer, prefix_table);
    let existing = parsed.items.iter().find(|it| it.id == id);

    let (attrs, waiver_added) = build_render_attrs(existing, attrs_arg);
    let title = title_arg
        .map(str::to_string)
        .unwrap_or_else(|| existing.map(|e| e.title.clone()).unwrap_or_default());
    let base_statement = match statement_arg {
        Some(s) => s.trim_end().to_string(),
        None => existing
            .map(|e| e.def_statement.clone())
            .unwrap_or_default(),
    };
    let acceptance_items: Vec<(String, String)> = match acceptance_arg {
        Some(v) => v.to_vec(),
        None => existing
            .map(|e| {
                e.acceptance
                    .iter()
                    .map(|ac| (ac.label.clone(), ac.text.clone()))
                    .collect()
            })
            .unwrap_or_default(),
    };
    let ac_block = render_acceptance_block(&acceptance_items);
    let combined_statement = if ac_block.is_empty() {
        base_statement
    } else if base_statement.trim().is_empty() {
        ac_block.trim_end().to_string()
    } else {
        format!("{base_statement}\n\n{}", ac_block.trim_end())
    };

    let heading_level = existing
        .map(|e| e.heading_level)
        .unwrap_or(DEFAULT_HEADING_LEVEL);
    let rendered = render_item(heading_level, id, &title, &attrs, &combined_statement);
    let new_item_lines: Vec<&str> = rendered.trim_end_matches('\n').split('\n').collect();

    // M2-S10 rework round 2 (MAJOR fix): whether the *original* body ends
    // with a trailing newline, captured before any `lines`-based splicing —
    // `body.split('\n')` turns a trailing "\n" into a phantom empty last
    // element, and the append-at-end branch below used to let that phantom
    // element get "consumed" as the new item's separator blank, silently
    // dropping the document's own trailing newline. Restoring it
    // unconditionally (always ending in "\n") would instead *change* the
    // trailing-newline state of a body that never had one — preserving
    // whatever the original had is the only choice that leaves every other
    // byte of an unrelated part of the document untouched.
    let body_ends_with_newline = body.ends_with('\n');
    let mut lines: Vec<&str> = body.split('\n').collect();
    let created;
    let diff;
    if let Some(item) = existing {
        created = false;
        let start = item.start_line - 1;
        // `ParsedItem::end_line` includes this item's own trailing blank
        // separator line (the blank line before the next heading, or
        // nothing extra when this is the last item — see
        // `parse_layer_body`'s `end_byte`/`end_line` derivation). Trimming
        // those trailing blank lines back out of the replaced range (MAJOR
        // fix: the pre-fix code spliced the whole range, including the
        // separator, with `new_item_lines` — which never carries one of its
        // own — permanently dropping the blank line between this item and
        // whatever follows it) leaves them completely untouched in `lines`,
        // so the separator's original formatting (exactly as it was on
        // disk) survives the edit byte-for-byte. Never trims past the
        // heading line itself (`start + 1`).
        let mut end = item.end_line;
        while end > start + 1 && lines[end - 1].trim().is_empty() {
            end -= 1;
        }
        let old_lines: Vec<&str> = lines[start..end].to_vec();
        diff = unified_diff_hunk(item.start_line, &old_lines, &new_item_lines);
        lines.splice(start..end, new_item_lines.iter().copied());
    } else {
        created = true;
        let insertion_idx = after_arg.and_then(|after_id| {
            parsed
                .items
                .iter()
                .find(|it| it.id == after_id)
                .map(|it| it.end_line)
        });
        let insert_at = insertion_idx.unwrap_or(lines.len());
        let diff_start_line = insert_at + 1;
        diff = unified_diff_hunk(diff_start_line, &[], &new_item_lines);
        // Nothing but blank lines (typically just the phantom "" a trailing
        // "\n" leaves in `lines`) from `insert_at` onward means there is
        // nothing to separate the new item *from* on its far side — this is
        // an append at the document's end even when `after` named an item
        // explicitly (`after` = the document's last item: its `end_line`
        // stops before the phantom trailing element, so `insert_at` lands one
        // short of `lines.len()`). Routing that case through the
        // middle-insert branch below glued the new heading directly onto the
        // previous item's last statement line (no blank separator) and left
        // an extra blank line at EOF (session review, round 2).
        let nothing_follows = lines[insert_at.min(lines.len())..]
            .iter()
            .all(|l| l.trim().is_empty());
        if nothing_follows {
            // Append at the absolute end of the document — nothing follows,
            // so a separator is only needed *before* the new item (when the
            // current last line isn't already blank), never after.
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push("");
            }
            lines.extend(new_item_lines.iter().copied());
            // MAJOR fix: restore the original body's own trailing newline —
            // the pre-fix code let it get silently swallowed by the blank
            // separator above (or simply never re-added it), so an append
            // onto a body that ended in "\n" came back without one.
            if body_ends_with_newline {
                lines.push("");
            }
        } else {
            // Inserting right before `insert_at` (another item's heading, or
            // trailing content): the gap immediately before `insert_at`
            // already *is* the preceding item's own trailing blank
            // separator (untouched, per `end_line`'s own derivation above —
            // this zero-width splice never looks at it), so only a
            // *trailing* blank is needed here to separate the new item from
            // whatever follows. MAJOR fix: the pre-fix code additionally
            // prepended a blank line here, producing two blank lines before
            // the new item and none after it.
            // Defensive: a preceding item authored with no blank line before
            // the next heading has no separator to reuse — add one so the
            // new heading never lands directly on a statement line.
            let mut insert_block: Vec<&str> = Vec::new();
            if insert_at > 0 && !lines[insert_at - 1].trim().is_empty() {
                insert_block.push("");
            }
            insert_block.extend(new_item_lines.iter().copied());
            insert_block.push("");
            lines.splice(insert_at..insert_at, insert_block);
        }
    }
    (lines.join("\n"), created, diff, waiver_added)
}

/// The effective layer (`sub.layer.or(doc.layer)`, wiki/220 §2.3) of the item
/// `stable_id`, as it will stand once the ops planned so far are applied: a
/// document already rewritten in `working_bodies` (same-call `upsert_item`,
/// E15) is read from its working body, any other from the phase-1 snapshot.
/// `None` when the item does not exist anywhere (a dangling target).
fn planned_effective_layer(
    stable_id: &str,
    all_docs_snapshot: &[DocMetadata],
    working_bodies: &HashMap<String, WorkingBody>,
    prefix_table: &HashMap<String, Vec<String>>,
) -> Option<String> {
    for wb in working_bodies.values() {
        let parsed = parse_layer_body(&wb.current, wb.doc.layer.as_deref(), prefix_table);
        if let Some(it) = parsed.items.iter().find(|it| it.id == stable_id) {
            return it.effective_layer.clone();
        }
    }
    all_docs_snapshot
        .iter()
        .filter(|d| !working_bodies.contains_key(&d.id))
        .filter_map(|d| {
            let v = d.verification.as_ref()?;
            v.items
                .iter()
                .flat_map(|i| &i.sub_items)
                .find(|s| s.stable_id.as_deref() == Some(stable_id))
                .map(|s| s.layer.clone().or_else(|| d.layer.clone()))
        })
        .next()
        .flatten()
}

/// REQ-PLA-003: rejects a newly added `refines`/`verifies` link that
/// `trace::engine`'s `refines_edge_valid` / `verifies_edge_valid` would flag
/// as `invalid_link` (same rules, evaluated at write time). Links already
/// present on `previous` are not re-checked; targets that don't resolve or
/// whose layer is unknown to the registry are skipped (`dangling` /
/// `invalid_link` stay `trace_lint`'s job, which this check complements).
fn validate_new_links(
    op_index: usize,
    previous: Option<&ParsedItem>,
    item: &ParsedItem,
    layers: &LayerRegistry,
    all_docs_snapshot: &[DocMetadata],
    working_bodies: &HashMap<String, WorkingBody>,
    prefix_table: &HashMap<String, Vec<String>>,
) -> Result<()> {
    let Some(own) = item.effective_layer.as_deref().and_then(|l| layers.get(l)) else {
        return Ok(());
    };
    let describe = |l: &RegisteredLayer| format!("{} ({})", l.id, l.side.as_str());
    let resolve_target = |raw: &str| -> Option<RegisteredLayer> {
        // `REQ-003#AC2` links to `REQ-003`; the suffix only narrows the AC.
        let target_id = raw.split_once('#').map_or(raw, |(id, _)| id);
        let layer =
            planned_effective_layer(target_id, all_docs_snapshot, working_bodies, prefix_table)?;
        layers.get(&layer).cloned()
    };

    for target_raw in &item.attrs.refines {
        if previous.is_some_and(|p| p.attrs.refines.contains(target_raw)) {
            continue;
        }
        let Some(target) = resolve_target(target_raw) else {
            continue;
        };
        let valid = own.side == LayerSide::Left
            && target.side == LayerSide::Left
            && own.level > target.level;
        if !valid {
            let kind = if own.id == target.id {
                "same-layer refines link"
            } else {
                "invalid refines link"
            };
            anyhow::bail!(
                "ops[{op_index}]: {kind}: '{}' is {} but refines '{target_raw}' which is {}. \
                 refines must point to a strictly upper-layer item on the left (definition) \
                 side (e.g. basic_spec refines requirement); to link items on the same layer \
                 use a different relation, or set attrs.layer to the correct layer",
                item.id,
                describe(own),
                describe(&target),
            );
        }
    }

    for target_raw in &item.attrs.verifies {
        if previous.is_some_and(|p| p.attrs.verifies.contains(target_raw)) {
            continue;
        }
        let Some(target) = resolve_target(target_raw) else {
            continue;
        };
        let valid = own.side == LayerSide::Right
            && target.side == LayerSide::Left
            && own.level >= target.level;
        if !valid {
            anyhow::bail!(
                "ops[{op_index}]: invalid verifies direction: '{}' is {} but verifies \
                 '{target_raw}' which is {}. verifies must go from a right-side (verification) \
                 item to a left-side (definition) item whose level is not deeper than the \
                 verifier's (e.g. acceptance verifies requirement, system_test verifies \
                 basic_spec)",
                item.id,
                describe(own),
                describe(&target),
            );
        }
    }
    Ok(())
}

/// Parses `upsert_item.acceptance`: an array of `{label, text}` objects, both
/// strings. A malformed entry is rejected rather than skipped — acceptance is
/// replaced as a whole, so a silently skipped entry would delete that
/// criterion from the document.
fn parse_acceptance_arg(op_index: usize, raw_op: &Value) -> Result<Option<Vec<(String, String)>>> {
    let Some(v) = raw_op.get("acceptance") else {
        return Ok(None);
    };
    let arr = v.as_array().ok_or_else(|| {
        anyhow::anyhow!("ops[{op_index}].acceptance must be an array of {{label, text}} objects")
    })?;
    arr.iter()
        .enumerate()
        .map(|(i, e)| {
            let field = |name: &str| e.get(name).and_then(Value::as_str).map(String::from);
            match (field("label"), field("text")) {
                (Some(label), Some(text)) => Ok((label, text)),
                _ => Err(anyhow::anyhow!(
                    "ops[{op_index}].acceptance[{i}] must be an object with string 'label' and \
                     'text'"
                )),
            }
        })
        .collect::<Result<Vec<_>>>()
        .map(Some)
}

/// `acceptance_dropped` warning for an `upsert_item` that passes `acceptance`
/// for an existing item: the list replaces the item's criteria as a whole
/// (policy: whole replacement, not a label-wise merge — the op states the
/// complete desired list, and a merge could never remove a criterion), so
/// every existing label missing from it disappears. Names each dropped label,
/// and — because a result recorded against a verifier of `<id>#<label>` is
/// orphaned by the removal — the verifiers that reference it and whether they
/// hold a recorded result. `None` when nothing is dropped.
fn dropped_acceptance_warning(
    handoff: &Path,
    op_index: usize,
    id: &str,
    previous: &ParsedItem,
    new_acceptance: &[(String, String)],
    all_docs_snapshot: &[DocMetadata],
) -> Option<String> {
    let dropped: Vec<&str> = previous
        .acceptance
        .iter()
        .map(|ac| ac.label.as_str())
        .filter(|label| !new_acceptance.iter().any(|(l, _)| l == label))
        .collect();
    if dropped.is_empty() {
        return None;
    }
    // A failed read of the results cache must not hide the warning itself;
    // it only means the per-verifier result detail below is omitted.
    let latest = crate::storage::runs::load_latest_readonly(handoff).ok();
    let mut details: Vec<String> = Vec::new();
    for label in &dropped {
        let reference = format!("{id}#{label}");
        let verifiers: Vec<String> = all_docs_snapshot
            .iter()
            .filter_map(|d| d.verification.as_ref())
            .flat_map(|v| v.items.iter().flat_map(|i| &i.sub_items))
            // An implicit acceptance item (`implicit_of`) stores no link; it
            // verifies exactly the criterion it is named after.
            .filter(|sub| {
                sub.verifies.iter().any(|r| r == &reference)
                    || (sub.implicit_of.is_some()
                        && sub.stable_id.as_deref() == Some(reference.as_str()))
            })
            .filter_map(|sub| sub.stable_id.as_deref())
            .map(|vid| match latest.as_ref().and_then(|l| l.items.get(vid)) {
                Some(r) => format!("{vid} (latest result: {})", r.result),
                None => vid.to_string(),
            })
            .collect();
        if !verifiers.is_empty() {
            details.push(format!(
                "{reference} is verified by {}",
                verifiers.join(", ")
            ));
        }
    }
    let detail = if details.is_empty() {
        String::new()
    } else {
        format!(" — {}; their verifies links now dangle", details.join("; "))
    };
    Some(format!(
        "acceptance_dropped: ops[{op_index}] {id}: 'acceptance' replaces the whole criteria list, \
         so {} not in the new list {} removed{detail}. Re-send every criterion you want to keep.",
        dropped.join(", "),
        if dropped.len() == 1 { "was" } else { "were" },
    ))
}

/// Parses a `set` op's `impl_refs` / `test_refs`. Absent -> `None` (leave the
/// stored refs alone). `null` -> `Some(vec![])` (explicit clear). A non-empty
/// array of `{path, lines?, label?}` objects -> the new list. An empty array
/// is treated as "no change" (with a warning pointing at `null`), never as a
/// clear. Anything malformed is an error: the old behaviour skipped bad
/// entries, so one typo could turn the whole list into `[]` and wipe the
/// stored refs.
///
/// Every entry's `content_hash` is (re)derived from the referenced file below
/// `project_root` (wiki/430 §3.1) — a caller-supplied value is ignored, and a
/// file that does not exist leaves it `None`.
fn parse_code_refs_arg(
    op_index: usize,
    project_root: &Path,
    raw_op: &Value,
    key: &str,
    warnings: &mut Vec<String>,
) -> Result<Option<Vec<CodeRef>>> {
    let Some(v) = raw_op.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(Some(Vec::new()));
    }
    let arr = v.as_array().ok_or_else(|| {
        anyhow::anyhow!(
            "ops[{op_index}].{key} must be an array of {{path, lines?, label?}} objects (or null \
             to clear)"
        )
    })?;
    if arr.is_empty() {
        warnings.push(format!(
            "ops[{op_index}]: empty {key} array ignored — the stored {key} are unchanged (pass \
             null to clear them)"
        ));
        return Ok(None);
    }
    let mut refs = Vec::with_capacity(arr.len());
    for (i, entry) in arr.iter().enumerate() {
        let optional_str = |name: &str| -> Result<Option<String>> {
            match entry.get(name) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.clone())),
                Some(_) => Err(anyhow::anyhow!(
                    "ops[{op_index}].{key}[{i}].{name} must be a string"
                )),
            }
        };
        let path = entry
            .get("path")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "ops[{op_index}].{key}[{i}] must be an object with a non-empty string 'path'"
                )
            })?
            .to_string();
        refs.push(CodeRef {
            path,
            lines: optional_str("lines")?,
            label: optional_str("label")?,
            content_hash: None,
        });
    }
    code_hash::stamp_content_hashes(project_root, &mut refs);
    Ok(Some(refs))
}

#[allow(clippy::too_many_arguments)]
fn plan_one_op(
    handoff: &Path,
    op_index: usize,
    raw_op: &Value,
    default_task_id: Option<&str>,
    prefix_table: &HashMap<String, Vec<String>>,
    layer_registry: &LayerRegistry,
    all_docs_snapshot: &[DocMetadata],
    item_registry: &mut ItemRegistry,
    working_bodies: &mut HashMap<String, WorkingBody>,
    plans: &mut Plans,
    warnings: &mut Vec<String>,
) -> Result<()> {
    let op = raw_op
        .get("op")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("ops[{op_index}].op is required"))?;

    if let (Some(known), Some(obj)) = (known_op_keys(op), raw_op.as_object()) {
        for key in obj.keys().filter(|k| !known.contains(&k.as_str())) {
            warnings.push(format!(
                "ops[{op_index}]: unknown key '{key}' on a {op} op was ignored (accepted keys: {})",
                known.join(", ")
            ));
        }
    }

    match op {
        "upsert_item" => {
            let doc_arg = raw_op
                .get("doc")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("ops[{op_index}].doc is required"))?;
            let id = raw_op
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("ops[{op_index}].id is required"))?
                .to_string();
            // SPEC-TREE-002 check 1: a dotted id would be silently split by
            // the ID grammar, so it is refused before anything is rendered.
            if let Some(error) = dotted_id_error(&id) {
                return Err(TreeValidationFailed::new(vec![error])
                    .with_prefix(format!("ops[{op_index}]: "))
                    .into());
            }

            let located = resolve_doc_by_slug_or_id(handoff, doc_arg)?
                .ok_or_else(|| anyhow::anyhow!("ops[{op_index}]: document not found: {doc_arg}"))?;
            // Optimistic lock (t360.20.36): the fingerprint of a document not
            // yet in `working_bodies` is taken BEFORE its metadata and body
            // are (re)read, so a concurrent writer landing in between is
            // caught by `apply_upsert_ops`' re-stat instead of being folded
            // into the "original" snapshot. `located` only discovers the
            // slug (the argument may be a stable id).
            let (doc, new_fingerprint) = if working_bodies.contains_key(&located.id) {
                (located, None)
            } else {
                let (doc, fingerprint) = read_doc_after_fingerprint(handoff, &located.slug)?
                    .ok_or_else(|| {
                        anyhow::anyhow!("ops[{op_index}]: document not found: {doc_arg}")
                    })?;
                (doc, Some(fingerprint))
            };
            if doc.layer.is_none() {
                anyhow::bail!(
                    "ops[{op_index}]: document '{doc_arg}' is not a layer document (no 'layer' \
                     set) — upsert_item writes layer-item body syntax"
                );
            }

            if let Some(original_fingerprint) = new_fingerprint {
                // `doc` was just resolved, so a missing body file means it
                // vanished underneath us: masking that as an empty body would
                // make the upsert silently overwrite the document with
                // nothing (same rule as `doc_save`).
                let original = read_doc_body(handoff, &doc.slug)?.ok_or_else(|| {
                    anyhow::anyhow!("doc body file missing for document '{}'", doc.slug)
                })?;
                working_bodies.insert(
                    doc.id.clone(),
                    WorkingBody {
                        slug: doc.slug.clone(),
                        current: original,
                        doc: doc.clone(),
                        original_fingerprint,
                    },
                );
            }
            // A stable_id that already exists in a *different* document is a
            // pre-existing corpus issue when this op merely edits an item
            // already in `doc` (`trace_lint`'s own `duplicate_id` territory)
            // — warned about below. Creating a *new* item whose id another
            // document owns is rejected by the tree validation (SPEC-TREE-002
            // check 2).
            let duplicate_elsewhere = all_docs_snapshot.iter().any(|d| {
                d.id != doc.id
                    && d.verification.as_ref().is_some_and(|v| {
                        v.items
                            .iter()
                            .flat_map(|i| &i.sub_items)
                            .any(|s| s.stable_id.as_deref() == Some(id.as_str()))
                    })
            });

            let title_arg = raw_op.get("title").and_then(|v| v.as_str());
            let statement_arg = raw_op.get("statement").and_then(|v| v.as_str());
            let acceptance_arg = parse_acceptance_arg(op_index, raw_op)?;
            let attrs_arg = raw_op.get("attrs");
            validate_tree_attrs(op_index, attrs_arg)?;
            for key in unknown_attr_keys(attrs_arg) {
                warnings.push(format!(
                    "ops[{op_index}]: unknown attrs key '{key}' was ignored (known keys: {}, \
                     plus order@<parent_id> / condition@<parent_id>)",
                    KNOWN_ATTR_KEYS.join(", ")
                ));
            }
            // M2-S10 rework round 2 (MAJOR fix): `attrs.priority` used to
            // accept any string unchecked — `doc_verify(action="set_priority")`
            // enforces P0-P3 (see `VALID_PRIORITIES` there), and `upsert_item`
            // must not be a looser back door onto the same `SubItem.priority`
            // field (layer sync derives it straight from this attribute).
            if let Some(p) = attrs_arg
                .and_then(|a| a.get("priority"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                if !VALID_PRIORITIES.contains(&p) {
                    anyhow::bail!(
                        "ops[{op_index}]: invalid attrs.priority {p:?}; expected one of \
                         {VALID_PRIORITIES:?}"
                    );
                }
            }
            let after_arg = raw_op.get("after").and_then(|v| v.as_str());

            let wb = working_bodies.get(&doc.id).expect("just inserted above");
            // M2-S10 rework round 2 (MAJOR fix): `after` used to be silently
            // treated as "insert at the document's end" whenever it didn't
            // resolve — including a typo'd id — instead of failing
            // validation. Checked against this *document's own current
            // working body* (not just the phase-1 snapshot), so `after`
            // referencing an item an earlier `upsert_item` op in this same
            // call just created in this same document still resolves.
            if let Some(after_id) = after_arg {
                let current_items =
                    parse_layer_body(&wb.current, doc.layer.as_deref(), prefix_table);
                if !current_items.items.iter().any(|it| it.id == after_id) {
                    anyhow::bail!(
                        "ops[{op_index}]: after='{after_id}' does not resolve to an existing \
                         item in '{doc_arg}'"
                    );
                }
            }

            let (new_body, created, diff, waiver_added) = apply_upsert_to_body(
                &wb.current,
                doc.layer.as_deref(),
                prefix_table,
                &id,
                title_arg,
                statement_arg,
                acceptance_arg.as_deref(),
                attrs_arg,
                after_arg,
            );
            // M2-S10 rework round 2 (MAJOR fix): `id` used to never be
            // checked against the ID-prefix grammar `parse_layer_body` (and
            // hence every reader of this document) actually recognizes —
            // `upsert_item{id: "zzz bad"}` silently appended a heading that
            // parsed as *no item at all*, reporting `created: true` on every
            // call (nothing was ever actually created) and never producing a
            // `SubItem`. Re-parsing the just-built `new_body` and requiring
            // `id` to resolve there closes that gap for both the "new item"
            // and "edit existing item" cases (an edit can't normally break
            // its own already-valid id, but this also catches a document
            // whose `[trace.id_prefixes]` configuration doesn't actually
            // allow the id anymore).
            let rendered_items = parse_layer_body(&new_body, doc.layer.as_deref(), prefix_table);
            if !rendered_items.items.iter().any(|it| it.id == id) {
                anyhow::bail!(
                    "ops[{op_index}]: id '{id}' does not form a recognized item heading for this \
                     document's layer/ID-prefix configuration — no item \
                     was written"
                );
            }
            // REQ-PLA-003: refuse a structurally illegal `refines`/`verifies`
            // link at authoring time (the engine's `invalid_link` gap only
            // reports it after the fact). Only links *added* by this op are
            // checked, so editing an item that already carries a legacy
            // invalid link stays possible.
            let previous = parse_layer_body(&wb.current, doc.layer.as_deref(), prefix_table);
            let previous_item = previous.items.iter().find(|it| it.id == id);
            let rendered_item = rendered_items
                .items
                .iter()
                .find(|it| it.id == id)
                .expect("presence checked above");
            validate_at_targets(op_index, &id, attrs_arg, rendered_item)?;
            if let (Some(prev), Some(new_acceptance)) = (previous_item, acceptance_arg.as_deref()) {
                if let Some(warning) = dropped_acceptance_warning(
                    handoff,
                    op_index,
                    &id,
                    prev,
                    new_acceptance,
                    all_docs_snapshot,
                ) {
                    warnings.push(warning);
                }
            }
            validate_new_links(
                op_index,
                previous_item,
                rendered_item,
                layer_registry,
                all_docs_snapshot,
                working_bodies,
                prefix_table,
            )?;
            if duplicate_elsewhere && previous_item.is_some() {
                warnings.push(format!(
                    "ops[{op_index}]: id '{id}' already exists in another document — this item \
                     is a duplicate stable_id"
                ));
            }
            // SPEC-TREE-002 checks 2-6 against the graph as it stands before
            // this op (documents already rewritten by earlier ops of this
            // call are read from their working bodies).
            let tree_changed = previous_item.is_none_or(|prev| {
                prev.effective_layer != rendered_item.effective_layer
                    || prev.ext_attrs.tree_parents != rendered_item.ext_attrs.tree_parents
            });
            if tree_changed {
                let bodies: HashMap<&str, &str> = working_bodies
                    .iter()
                    .map(|(doc_id, wb)| (doc_id.as_str(), wb.current.as_str()))
                    .collect();
                let before = nodes_from_corpus(all_docs_snapshot, &bodies, prefix_table);
                let edit = TreeEdit {
                    node: node_from_parsed(rendered_item, &doc.id),
                    previous: previous_item.map(previous_from_parsed),
                    dotted_heading: false,
                };
                let verdict = validate_tree_edits(&before, &[edit], TreeWritePath::TraceUpdate);
                if !verdict.errors.is_empty() {
                    return Err(TreeValidationFailed::new(verdict.errors)
                        .with_prefix(format!("ops[{op_index}]: "))
                        .into());
                }
            }
            for (axis, reason) in waiver_added {
                warnings.push(format!("waiver_added: {id} {axis} {reason}"));
            }
            working_bodies.get_mut(&doc.id).unwrap().current = new_body;
            register_owner(item_registry, &id, &doc.id, true);

            plans.upserts.push(PlannedUpsert {
                op_index,
                doc_id: doc.id.clone(),
                id,
                created,
                diff,
            });
        }
        "link" | "unlink" => {
            let item = raw_op
                .get("item")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("ops[{op_index}].item is required"))?
                .to_string();
            let task_id = raw_op
                .get("task")
                .and_then(|v| v.as_str())
                .map(String::from)
                .or_else(|| default_task_id.map(String::from))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "ops[{op_index}]: 'task' is required (no op-level 'task' and no \
                         top-level 'task_id' default)"
                    )
                })?;
            if find_task_dir_by_id(&handoff.join("tasks"), &task_id)?.is_none() {
                anyhow::bail!("ops[{op_index}]: task '{task_id}' not found");
            }
            // M2-S10 rework round 2 (MAJOR fix): an override role used to be
            // forwarded unchecked straight into `task_links[].role` —
            // `handoff_update_task(requirement_roles)`'s own
            // `extract_requirement_roles` rejects anything but
            // implements/executes; `trace_update` must not be a looser back
            // door onto the same field.
            let role = raw_op
                .get("role")
                .and_then(|v| v.as_str())
                .map(String::from);
            if let Some(r) = &role {
                if r != "implements" && r != "executes" {
                    anyhow::bail!(
                        "ops[{op_index}]: invalid role {r:?}; expected 'implements' or 'executes'"
                    );
                }
            }
            // M2-S10 rework round 2 (MAJOR fix): an unresolvable `item` used
            // to still appear in `applied` as a success (only a top-level
            // "Could not resolve" warning), so a caller retrying per §4.8's
            // "retry only ops missing from applied" contract would never
            // know this op actually did nothing. Checked against the union
            // of the phase-1 snapshot and every id an earlier `upsert_item`
            // op in this same call already planned (`item_registry`).
            if !item_registry.contains_key(&item) {
                anyhow::bail!("ops[{op_index}]: item '{item}' not found in any document");
            }
            plans.links.push(PlannedLink {
                op_index,
                link: op == "link",
                task_id,
                item,
                role,
            });
        }
        "set" => {
            let item = raw_op
                .get("item")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("ops[{op_index}].item is required"))?
                .to_string();
            let dev_stage = raw_op
                .get("dev_stage")
                .and_then(|v| v.as_str())
                .map(String::from);
            if let Some(ds) = &dev_stage {
                if !VALID_DEV_STAGES.contains(&ds.as_str()) {
                    anyhow::bail!(
                        "ops[{op_index}]: invalid dev_stage {ds:?}; expected one of \
                         {VALID_DEV_STAGES:?}"
                    );
                }
            }
            let approval = raw_op
                .get("approval")
                .and_then(|v| v.as_str())
                .map(String::from);
            if let Some(a) = &approval {
                // wiki/270-vmodel-m3-design.md §2.3 (M3-03, FR-406): 3-value
                // approval axis — `draft -> review`, `review -> approved`,
                // and the direct `draft -> approved` shortcut are all valid
                // targets for a `set` op (the *current* value is not checked
                // here; `apply_set_ops` below records `approved_hash`/`by`/
                // `at` only when the new value is `"approved"`, matching
                // both the `review -> approved` and `draft -> approved`
                // transitions the design calls out).
                if a != "draft" && a != "review" && a != "approved" {
                    anyhow::bail!(
                        "ops[{op_index}]: invalid approval {a:?}; expected 'draft', 'review', or \
                         'approved'"
                    );
                }
            }
            let impl_refs = parse_code_refs_arg(
                op_index,
                code_hash::project_root(handoff),
                raw_op,
                "impl_refs",
                warnings,
            )?;
            let priority = raw_op
                .get("priority")
                .map(super::docs::priority_update)
                .transpose()
                .map_err(|rejected| {
                    anyhow::anyhow!(
                        "ops[{op_index}]: invalid priority {rejected}; expected one of \
                         {VALID_PRIORITIES:?} or null"
                    )
                })?;
            let test_refs = parse_code_refs_arg(
                op_index,
                code_hash::project_root(handoff),
                raw_op,
                "test_refs",
                warnings,
            )?;
            let waive = parse_waive_update(op_index, raw_op)?;

            if dev_stage.is_none()
                && approval.is_none()
                && impl_refs.is_none()
                && priority.is_none()
                && test_refs.is_none()
                && waive.is_none()
            {
                anyhow::bail!(
                    "ops[{op_index}]: 'set' requires at least one of dev_stage/approval/\
                     impl_refs/priority/test_refs/waive_reason+waive_approved_by"
                );
            }

            // M2-S10 rework round 2 (MAJOR fix): resolved against
            // `item_registry` (phase-1 snapshot ∪ ids upserted earlier in
            // this same call), not just `all_docs_snapshot` directly — the
            // body-first write order (§4.8/E15) already makes it safe to
            // `set` an item an earlier `upsert_item` op in this same call
            // just created (it is durably on disk, with a `SubItem`, by the
            // time the `set` category runs); the old snapshot-only lookup
            // rejected that legal sequence at validation time.
            let (owner_doc_id, owner_is_layer) =
                resolve_set_owner(op_index, raw_op, &item, all_docs_snapshot, item_registry)?;
            if owner_is_layer && (priority.is_some() || test_refs.is_some()) {
                anyhow::bail!(
                    "ops[{op_index}]: item '{item}' is on a layer document — priority/test_refs \
                     are body-owned there (only dev_stage/approval/impl_refs can be set directly)"
                );
            }

            // E4: a waiver is never silent, even though this one is a
            // runtime record rather than a body attribute.
            if let Some(WaiveUpdate::Set { reason, .. }) = &waive {
                warnings.push(format!("waiver_added: {item} waive {reason}"));
            }

            plans.sets.push(PlannedSet {
                op_index,
                item,
                doc_id: owner_doc_id,
                dev_stage,
                approval,
                impl_refs,
                priority,
                test_refs,
                waive,
            });
        }
        "record" => {
            // Deliberately not existence-checked against `item_registry`
            // (M2-S10 rework round 2, MAJOR-finding follow-up): `record` ops
            // are forwarded verbatim to `handle_trace_record`
            // (`apply_record_ops`), which already has its own established,
            // documented policy — same as the single-op `handoff_trace_record`
            // tool — of recording an unresolvable `item` anyway with a
            // warning rather than rejecting it (`runs::record_run`'s
            // `record_run_unknown_stable_id_is_saved_with_a_warning_and_no_body_hash`).
            // Adding a stricter check here would make this op reject inputs
            // the underlying tool still accepts for no spec-mandated reason.
            let item = raw_op
                .get("item")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("ops[{op_index}].item is required"))?
                .to_string();
            let result = raw_op
                .get("result")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("ops[{op_index}].result is required"))?
                .to_string();
            if !is_valid_result(&result) {
                anyhow::bail!(
                    "ops[{op_index}].result={result:?} is invalid (must be one of pass, fail, \
                     blocked, not_run, skipped)"
                );
            }
            let note = raw_op
                .get("note")
                .and_then(|v| v.as_str())
                .map(String::from);
            let evidence: Vec<String> = raw_op
                .get("evidence")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            plans.records.push(PlannedRecord {
                op_index,
                item,
                result,
                note,
                evidence,
            });
        }
        "clear_suspect" => {
            let reason = raw_op
                .get("reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("ops[{op_index}].reason is required"))?
                .to_string();
            let has_target_key = ["item", "upstream", "task_id", "layer", "result"]
                .iter()
                .any(|k| raw_op.get(*k).and_then(|v| v.as_str()).is_some());
            if !has_target_key {
                anyhow::bail!(
                    "ops[{op_index}]: expected one of item/upstream, item, upstream, task_id, \
                     layer, result"
                );
            }
            let target = json!({
                "item": raw_op.get("item"),
                "upstream": raw_op.get("upstream"),
                "task_id": raw_op.get("task_id"),
                "layer": raw_op.get("layer"),
                "result": raw_op.get("result"),
            });
            plans.clears.push(PlannedClear {
                op_index,
                target,
                reason,
            });
        }
        "set_layer_status" => {
            let layer = raw_op
                .get("layer")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("ops[{op_index}].layer is required"))?;
            if !prefix_table.contains_key(layer) {
                anyhow::bail!("ops[{op_index}].layer {layer:?} is not a registered layer");
            }
            let review = match raw_op.get("status").and_then(|v| v.as_str()) {
                Some("under_review") => Some(ReviewStatus::UnderReview),
                Some("approved") => Some(ReviewStatus::Approved),
                Some("reset") => None,
                _ => anyhow::bail!(
                    "ops[{op_index}].status is required: one of under_review, approved, reset"
                ),
            };
            plans.layer_statuses.push(PlannedLayerStatus {
                op_index,
                layer: layer.to_string(),
                review,
            });
        }
        other => anyhow::bail!(
            "ops[{op_index}]: unknown op {other:?} (expected one of upsert_item, link, unlink, \
             set, record, clear_suspect, set_layer_status)"
        ),
    }
    Ok(())
}

/// Syncs every `upsert_item`-touched document's new body in memory (the same
/// two-pass batching `trace::resync_direct_edited_layer_docs` uses, §2.5 step
/// 4 — local sync first for every touched document, deferring cross-document
/// `pending_baselines`, then resolving every pending baseline against a
/// snapshot that already reflects every touched document's brand-new hashes,
/// never a stale on-disk one), then writes each touched document's
/// frontmatter *and* new body together in exactly one [`write_doc_with_body`]
/// call.
///
/// M2-S10 rework round 2 (MAJOR fix): the pre-fix version of this function
/// called `write_doc_body` (one fsync, writing the new body under the *old*,
/// now-stale, frontmatter) and then let `DocSet::flush()` write the same file
/// a second time via `write_doc` (which reads the body right back off disk
/// and calls `write_doc_with_body` itself) — two writes, two fsyncs, per
/// touched document, contradicting §4.8's "文書の書き込みは1リクエスト1文書
/// 1回（DocSet と P-M7 の楽観ロック）". Worse, that first raw body write
/// carried no optimistic-lock check at all: a concurrent writer's change
/// landing between this call's phase-1 body read and that write was silently
/// discarded, and `DocSet::load`'s own P-M7 fingerprint (taken *after* the
/// unguarded write already landed) could never catch it. This version
/// instead: (1) re-stats every touched document's fingerprint and compares
/// it against the one [`WorkingBody::original_fingerprint`] captured at
/// phase-1 read time, refusing to write *any* of them if even one has
/// changed since (same refuse-the-whole-batch policy as
/// [`crate::storage::docs::DocSet::flush`]'s own [`DocSetConflict`]); (2)
/// mutates an owned, in-memory copy of each touched [`DocMetadata`] (sections/
/// content_hash/`updated_at`, then `sync_layer_items_local`) exactly like
/// `handle_doc_update_section` does for its own single-document body change;
/// (3) writes each one back with a single [`write_doc_with_body`] call.
///
/// [`DocSetConflict`]: crate::storage::docs::DocSetConflict
#[allow(clippy::too_many_arguments)] // established codebase convention (see other call sites of this attribute); these are independent request-shaped values, not something a struct would meaningfully group without adding indirection for its own sake.
fn apply_upsert_ops(
    handoff: &Path,
    plans: &[PlannedUpsert],
    working_bodies: &HashMap<String, WorkingBody>,
    all_docs_snapshot: &[DocMetadata],
    now: &str,
    applied: &mut Vec<Value>,
    warnings: &mut Vec<String>,
    all_def_changed: &mut SyncChanges,
    orphaned_out: &mut Vec<String>,
) -> Result<()> {
    if plans.is_empty() {
        return Ok(());
    }

    let mut touched_doc_ids: Vec<String> = Vec::new();
    for p in plans {
        if !touched_doc_ids.contains(&p.doc_id) {
            touched_doc_ids.push(p.doc_id.clone());
        }
    }

    // P-M7-style optimistic lock (MAJOR fix): refuse to write *any* touched
    // document if *any* of them changed on disk since phase 1 read it —
    // matching `DocSet::flush`'s own all-or-nothing conflict policy, so a
    // caller retrying this call against a freshly reloaded snapshot never
    // has to reason about a partially-applied previous attempt.
    let mut conflicts: Vec<&str> = Vec::new();
    for doc_id in &touched_doc_ids {
        let wb = &working_bodies[doc_id];
        let current = stat_doc_fingerprint(handoff, &wb.slug)?;
        if current != wb.original_fingerprint {
            conflicts.push(wb.slug.as_str());
        }
    }
    if !conflicts.is_empty() {
        conflicts.sort_unstable();
        return Err(DocChangedConflict {
            slugs: conflicts.into_iter().map(str::to_string).collect(),
        }
        .into());
    }

    // Owned, mutable corpus: every document from the phase-1 snapshot,
    // touched ones about to be replaced by their own freshly-synced copy
    // below. Seeded from `all_docs_snapshot` (read at the very top of
    // `handle_trace_update`, before any op's own validation reads) so an
    // untouched sibling document's metadata — needed by
    // `resolve_pending_cross_doc_baselines`'s own corpus-wide resolution and
    // by `write_requirements_summary`'s aggregation — is exactly what phase 1
    // already validated against.
    let mut corpus: HashMap<String, DocMetadata> = all_docs_snapshot
        .iter()
        .map(|d| (d.id.clone(), d.clone()))
        .collect();

    let mut pending_by_doc: Vec<(String, Vec<PendingBaseline>)> = Vec::new();
    for doc_id in &touched_doc_ids {
        let wb = &working_bodies[doc_id];
        let mut doc = wb.doc.clone();
        // Same sections/content_hash/updated_at refresh `handle_doc_save`
        // performs for a body-changing save — MAJOR fix: the pre-fix
        // version never touched any of these three fields on `upsert_item`,
        // so a touched document's `content_hash`/`source.canonical_hash`
        // kept describing its *pre-upsert* body, and `updated_at` went
        // stale, after a successful `trace_update` call.
        let split_doc = split(&wb.current, doc.split_level)?;
        doc.has_bom = split_doc.has_bom;
        doc.line_ending = split_doc.line_ending.to_string();
        doc.sections = compute_sections(&split_doc, true);
        let content_hash = compose_doc_hash(&doc.sections);
        doc.content_hash = Some(content_hash.clone());
        doc.source.canonical_hash = Some(content_hash);
        doc.updated_at = now.to_string();

        if let Some(local) =
            sync_layer_items_local(handoff, &mut doc, &wb.current, now, false, warnings)
        {
            warnings.extend(plain_requirement_messages(&local.requirement_warnings));
            all_def_changed.extend(local.changes());
            if !local.pending.is_empty() {
                pending_by_doc.push((doc_id.clone(), local.pending));
            }
        }
        corpus.insert(doc_id.clone(), doc);
    }

    if !pending_by_doc.is_empty() {
        let (trace_config, config_warning) = read_trace_config_lenient(handoff);
        push_config_warning(warnings, config_warning);
        let registry = LayerRegistry::build(&trace_config.layer);
        // §2.5 step 4: every touched document's brand-new hash is already in
        // `corpus` (the loop above just inserted it), so a same-call
        // downstream item's link baseline resolves against *this* snapshot —
        // never a stale on-disk read. `body_overrides` (MAJOR fix, this
        // task's rework round 2): every touched document's body is only
        // ever written to disk once, at the very end of this function — so
        // without the override, resolving a same-call cross-document
        // baseline here would still read each upstream document's *stale*
        // on-disk body (`resolve_upstream_ref_across_corpus` otherwise
        // always reads from disk, never from `corpus_snapshot`'s
        // `DocMetadata`, which has no body field at all).
        let corpus_snapshot: Vec<DocMetadata> = corpus.values().cloned().collect();
        let body_overrides: HashMap<String, String> = touched_doc_ids
            .iter()
            .map(|id| (id.clone(), working_bodies[id].current.clone()))
            .collect();
        for (doc_id, pending) in &pending_by_doc {
            if let Some(doc) = corpus.get_mut(doc_id) {
                if let Err(e) = resolve_pending_cross_doc_baselines_with_bodies(
                    handoff,
                    doc,
                    pending,
                    &registry,
                    &trace_config.id_prefixes,
                    &corpus_snapshot,
                    &body_overrides,
                ) {
                    warnings.push(format!(
                        "failed to resolve {} cross-document link baseline(s): {e:#}",
                        pending.len()
                    ));
                }
            }
        }
    }

    // Single write per touched document (MAJOR fix — see this function's
    // doc comment).
    for doc_id in &touched_doc_ids {
        let wb = &working_bodies[doc_id];
        let doc = &corpus[doc_id];
        write_doc_with_body(handoff, doc, &wb.current)
            .with_context(|| format!("failed to write document '{}'", wb.slug))?;
    }
    let full_corpus: Vec<DocMetadata> = corpus.into_values().collect();
    write_requirements_summary(handoff, &full_corpus)?;

    // SPEC-TREE-013: an item that disappeared from a touched document (the
    // re-synced copy no longer lists it) may leave decomposition children
    // without a parent. `upsert_item` replaces or adds items, so this is
    // normally empty — computed rather than assumed so the response stays
    // truthful if a body rewrite ever drops one.
    let mut removed: Vec<String> = Vec::new();
    for doc_id in &touched_doc_ids {
        let Some(before) = all_docs_snapshot.iter().find(|d| &d.id == doc_id) else {
            continue;
        };
        let after_ids: std::collections::HashSet<String> = full_corpus
            .iter()
            .filter(|d| &d.id == doc_id)
            .flat_map(nodes_from_stored_doc)
            .map(|n| n.id)
            .collect();
        removed.extend(
            nodes_from_stored_doc(before)
                .into_iter()
                .map(|n| n.id)
                .filter(|id| !after_ids.contains(id)),
        );
    }
    orphaned_out.extend(orphaned_children(&full_corpus, &removed));

    for p in plans {
        let wb = &working_bodies[&p.doc_id];
        applied.push(json!({
            "op_index": p.op_index,
            "op": "upsert_item",
            "result": {"doc": wb.slug, "id": p.id, "created": p.created, "diff": p.diff},
        }));
    }
    Ok(())
}

/// Per-task `(to_add, to_remove, roles)` accumulator of [`links_by_task`] —
/// named to satisfy `clippy::type_complexity` rather than for reuse
/// elsewhere.
type LinkDiffByTask = BTreeMap<String, (Vec<String>, Vec<String>, HashMap<String, String>)>;

/// One call's link ops, grouped by task.
fn links_by_task(plans: &[PlannedLink]) -> LinkDiffByTask {
    let mut by_task = LinkDiffByTask::new();
    for p in plans {
        let entry = by_task.entry(p.task_id.clone()).or_default();
        if p.link {
            entry.0.push(p.item.clone());
            if let Some(role) = &p.role {
                entry.2.insert(p.item.clone(), role.clone());
            }
        } else {
            entry.1.push(p.item.clone());
        }
    }
    by_task
}

/// The ops among `plans` that one task's link change left out: `kept` ids were
/// not unlinked, `not_added` ids not linked.
fn refused_ops<'a>(
    plans: &'a [PlannedLink],
    task_id: &str,
    kept: &[String],
    not_added: &[String],
) -> Vec<&'a PlannedLink> {
    plans
        .iter()
        .filter(|p| p.task_id == task_id)
        .filter(|p| if p.link { not_added } else { kept }.contains(&p.item))
        .collect()
}

/// The link ops a real call would refuse, with its warnings about them.
/// Writes nothing.
fn preview_refused_links<'a>(
    handoff: &Path,
    plans: &'a [PlannedLink],
    warnings: &mut Vec<String>,
) -> Result<Vec<&'a PlannedLink>> {
    let mut scan = None;
    let mut refused = Vec::new();
    for (task_id, (to_add, to_remove, roles)) in &links_by_task(plans) {
        let plan = preview_link_change(handoff, task_id, to_add, to_remove, roles, &mut scan)?;
        warnings.extend(plan.warnings_for(task_id));
        refused.extend(refused_ops(plans, task_id, &plan.kept, &plan.not_added));
    }
    refused.sort_by_key(|p| p.op_index);
    Ok(refused)
}

/// Applies the link ops and returns the refused ones, which are not reported
/// as done.
fn apply_link_ops<'a>(
    handoff: &Path,
    plans: &'a [PlannedLink],
    applied: &mut Vec<Value>,
    warnings: &mut Vec<String>,
) -> Result<Vec<&'a PlannedLink>> {
    let mut scan = None;
    let mut refused = Vec::new();
    for (task_id, (to_add, to_remove, roles)) in &links_by_task(plans) {
        let w = change_requirement_links(handoff, task_id, to_add, to_remove, roles, &mut scan)?;
        warnings.extend(w.warnings);
        refused.extend(refused_ops(plans, task_id, &w.kept, &w.not_added));
    }
    refused.sort_by_key(|p| p.op_index);
    for p in plans {
        if !refused.iter().any(|r| r.op_index == p.op_index) {
            applied.push(p.report());
        }
    }
    Ok(refused)
}

fn find_sub_item_mut<'a>(
    doc: &'a mut DocMetadata,
    stable_id: &str,
) -> Option<&'a mut crate::storage::docs::SubItem> {
    let v = doc.verification.as_mut()?;
    for item in &mut v.items {
        for sub in &mut item.sub_items {
            if sub.stable_id.as_deref() == Some(stable_id) {
                return Some(sub);
            }
        }
    }
    None
}

/// One item this call's `set` category moved to `approval: "approved"` —
/// collected while [`apply_set_ops`] holds the write lock, then flushed to a
/// single `.handoff/trace/approvals/<id>.json` audit file (wiki/270-vmodel-m3-design.md
/// §2.3, M3-03) once the mutation itself is durably on disk.
struct ApprovedTransition {
    item: String,
    from_approval: String,
    def_hash: Option<String>,
}

#[allow(clippy::too_many_arguments)] // established codebase convention (see other call sites of this attribute); these are independent request-shaped values, not something a struct would meaningfully group without adding indirection for its own sake.
fn apply_set_ops(
    handoff: &Path,
    plans: &[PlannedSet],
    now: &str,
    executor_kind: &str,
    executor_id: Option<&str>,
    applied: &mut Vec<Value>,
    warnings: &mut Vec<String>,
) -> Result<()> {
    if plans.is_empty() {
        return Ok(());
    }
    // t-vfix.1: an approval records the item's *current* `def_hash` as
    // `approved_hash`. A layer document whose body was edited directly on
    // disk (bypassing `doc_save`) still stores the previous `def_hash`, which
    // would be stamped as the approved definition. Re-sync direct-edited
    // layer documents first (the same call the trace read/suspect paths make),
    // which also applies the automatic approval rollback to any item whose
    // definition moved — this call's own `approved` then lands on the fresh
    // hash.
    if plans
        .iter()
        .any(|p| p.approval.as_deref() == Some("approved"))
    {
        super::trace::resync_direct_edited_layer_docs(handoff, warnings)?;
    }
    let mut approved_transitions: Vec<ApprovedTransition> = Vec::new();
    let (doc_set, ()) = crate::storage::docs::load_mutate_flush_with_retry(handoff, |doc_set| {
        approved_transitions.clear();
        for p in plans {
            let doc = doc_set
                .get_mut(&p.doc_id)
                .ok_or_else(|| anyhow::anyhow!("document for item '{}' disappeared", p.item))?;
            let sub = find_sub_item_mut(doc, &p.item)
                .ok_or_else(|| anyhow::anyhow!("item '{}' disappeared", p.item))?;
            if let Some(dev_stage) = &p.dev_stage {
                sub.dev_stage = Some(dev_stage.clone());
            }
            if let Some(approval) = &p.approval {
                // wiki/270-vmodel-m3-design.md §2.3 (M3-03, FR-406): the
                // *new* write path only ever writes `SubItem.approval` (plus
                // `approved_hash`/`approved_by`/`approved_at` on a
                // `-> approved` transition) — `status`/`reviewer`/
                // `verified_at` are left untouched from here on, kept only
                // for M2-binary compatibility (the E12 read-mapping in
                // `approval_str` is the sole remaining reader of `status`).
                // No bidirectional sync: writing `approval` never updates
                // `status` (§2.3's priority rule assumes exactly this).
                let from_approval = sub
                    .approval
                    .clone()
                    .unwrap_or_else(|| approval_str(None, &sub.status).to_string());
                sub.approval = Some(approval.clone());
                if approval == "approved" {
                    sub.approved_hash = sub.def_hash.clone();
                    sub.approved_by = executor_id.map(str::to_string);
                    sub.approved_at = Some(now.to_string());
                    approved_transitions.push(ApprovedTransition {
                        item: p.item.clone(),
                        from_approval,
                        def_hash: sub.def_hash.clone(),
                    });
                }
            }
            if let Some(impl_refs) = &p.impl_refs {
                sub.impl_refs = impl_refs.clone();
            }
            if let Some(priority) = &p.priority {
                sub.priority = priority.clone();
            }
            if let Some(test_refs) = &p.test_refs {
                sub.test_refs = test_refs.clone();
            }
            match &p.waive {
                Some(WaiveUpdate::Set {
                    reason,
                    approved_by,
                }) => {
                    sub.waive_reason = Some(reason.clone());
                    sub.waive_approved_by = Some(approved_by.clone());
                }
                Some(WaiveUpdate::Clear) => {
                    sub.waive_reason = None;
                    sub.waive_approved_by = None;
                }
                None => {}
            }
            doc_set.mark_dirty(&p.doc_id);
        }
        for doc_id in plans
            .iter()
            .map(|p| &p.doc_id)
            .collect::<std::collections::HashSet<_>>()
        {
            if let Some(doc) = doc_set.get_mut(doc_id) {
                if let Some(v) = doc.verification.as_mut() {
                    v.updated_at = now.to_string();
                    v.status = super::docs::recompute_verification_status(&v.items);
                }
            }
        }
        Ok(())
    })?;
    write_requirements_summary(handoff, doc_set.docs())?;

    if !approved_transitions.is_empty() {
        let mut record = crate::storage::approvals::ApprovalRecord {
            approval_id: String::new(),
            approved_at: now.to_string(),
            executor: crate::storage::approvals::ApprovalExecutor {
                kind: executor_kind.to_string(),
                id: executor_id.map(str::to_string),
            },
            items: approved_transitions
                .iter()
                .map(|t| crate::storage::approvals::ApprovedItem {
                    id: t.item.clone(),
                    from_approval: t.from_approval.clone(),
                    to_approval: "approved".to_string(),
                    def_hash: t.def_hash.clone(),
                })
                .collect(),
        };
        crate::storage::approvals::write_approval_record(handoff, &mut record)?;
    }

    for p in plans {
        applied.push(json!({
            "op_index": p.op_index,
            "op": "set",
            "result": {
                "item": p.item,
                "doc_id": p.doc_id,
                "dev_stage": p.dev_stage,
                "approval": p.approval,
                "waive_reason": waive_reason_json(&p.waive),
                "waive_approved_by": waive_approved_by_json(&p.waive),
            },
        }));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)] // established codebase convention (see other call sites of this attribute); these are independent request-shaped values, not something a struct would meaningfully group without adding indirection for its own sake.
fn apply_record_ops(
    ctx: &HandlerContext,
    plans: &[PlannedRecord],
    executor_kind: &str,
    executor_id: Option<&str>,
    commit: Option<&str>,
    task_id: Option<&str>,
    applied: &mut Vec<Value>,
    warnings: &mut Vec<String>,
) -> Result<()> {
    if plans.is_empty() {
        return Ok(());
    }
    let results: Vec<Value> = plans
        .iter()
        .map(|p| {
            json!({
                "item": p.item,
                "result": p.result,
                "note": p.note,
                "evidence": p.evidence,
            })
        })
        .collect();
    let mut args = json!({
        "results": results,
        "executor_kind": executor_kind,
        "executor_id": executor_id,
        "commit": commit,
    });
    if let Some(tid) = task_id {
        args["task_id"] = json!(tid);
    }
    let out = handle_trace_record(ctx, &args)?;
    let parsed: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
    let run_id = parsed.get("run_id").cloned().unwrap_or(Value::Null);
    if let Some(ws) = parsed.get("warnings").and_then(|v| v.as_array()) {
        for w in ws {
            if let Some(s) = w.as_str() {
                warnings.push(s.to_string());
            }
        }
    }
    for p in plans {
        applied.push(json!({
            "op_index": p.op_index,
            "op": "record",
            "result": {"item": p.item, "result": p.result, "run_id": run_id},
        }));
    }
    Ok(())
}

fn apply_clear_ops(
    ctx: &HandlerContext,
    plans: &[PlannedClear],
    executor_kind: &str,
    executor_id: Option<&str>,
    applied: &mut Vec<Value>,
    warnings: &mut Vec<String>,
) -> Result<()> {
    for p in plans {
        let args = json!({
            "action": "clear",
            "targets": [p.target],
            "reason": p.reason,
            "executor_kind": executor_kind,
            "executor_id": executor_id,
        });
        let parsed = clear_suspects(ctx, &args)?;
        if let Some(ws) = parsed.get("warnings").and_then(|v| v.as_array()) {
            for w in ws {
                if let Some(s) = w.as_str() {
                    warnings.push(s.to_string());
                }
            }
        }
        applied.push(json!({
            "op_index": p.op_index,
            "op": "clear_suspect",
            "result": {
                "cleared": parsed.get("cleared").cloned().unwrap_or(Value::Null),
                "clear_id": parsed.get("clear_id").cloned().unwrap_or(Value::Null),
            },
        }));
    }
    if !plans.is_empty() {
        if let Err(e) = suspect_summary::refresh(&ctx.handoff_dir) {
            warnings.push(format!(
                "the suspects shown at session start were not updated: {e:#}"
            ));
        }
    }
    Ok(())
}

fn review_status_label(review: Option<ReviewStatus>) -> &'static str {
    match review {
        Some(ReviewStatus::UnderReview) => "under_review",
        Some(ReviewStatus::Approved) => "approved",
        None => "reset",
    }
}

/// Applies `set_layer_status` ops (FR-510): moving a layer to `under_review`
/// or `approved` requires its derived base status to be `verified` (checked
/// against a fresh graph, after every other category of this call has
/// landed); `reset` always succeeds. All ops are checked before the store is
/// written, so a failing op leaves the store untouched; on success
/// `_trace_report.json` is refreshed so readers see the new status without
/// waiting for the next `handoff_trace_report`.
fn apply_layer_status_ops(
    handoff: &Path,
    plans: &[PlannedLayerStatus],
    now: &str,
    executor_kind: &str,
    executor_id: Option<&str>,
    applied: &mut Vec<Value>,
) -> Result<()> {
    if plans.is_empty() {
        return Ok(());
    }
    let base = current_base_layer_statuses(handoff)?;
    let mut store = read_layer_status_store(handoff)?;
    let mut results = Vec::with_capacity(plans.len());
    for p in plans {
        let previous = store.layers.get(&p.layer).map(|r| r.status);
        match p.review {
            Some(review) => {
                let current = base.get(&p.layer).copied();
                if current != Some(LayerStatus::Verified) {
                    let shown = current
                        .and_then(|s| serde_json::to_value(s).ok())
                        .and_then(|v| v.as_str().map(String::from))
                        .unwrap_or_else(|| "not in use".to_string());
                    anyhow::bail!(
                        "ops[{}]: layer {:?} is {shown}; only a verified layer can be set to {}",
                        p.op_index,
                        p.layer,
                        review_status_label(p.review)
                    );
                }
                store.layers.insert(
                    p.layer.clone(),
                    LayerReviewRecord {
                        status: review,
                        updated_at: now.to_string(),
                        executor: LayerStatusExecutor {
                            kind: executor_kind.to_string(),
                            id: executor_id.map(String::from),
                        },
                    },
                );
            }
            None => {
                store.layers.remove(&p.layer);
            }
        }
        results.push(json!({
            "op_index": p.op_index,
            "op": "set_layer_status",
            "result": {
                "layer": p.layer,
                "status": review_status_label(p.review),
                "previous": previous.map(|r| review_status_label(Some(r))),
            },
        }));
    }
    write_layer_status_store(handoff, &store)?;
    applied.extend(results);
    refresh_trace_report(handoff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::handlers::docs::handle_doc_save;
    use crate::storage::docs::{write_doc, DocMetadata as Doc};
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn ctx(handoff: PathBuf) -> HandlerContext {
        HandlerContext {
            agent_id: None,
            project_dir: handoff.parent().unwrap().to_path_buf(),
            handoff_dir: handoff,
        }
    }

    fn setup() -> (TempDir, PathBuf) {
        let tmp = TempDir::new().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();
        (tmp, handoff)
    }

    /// Finds a `SubItem` by `stable_id` anywhere in a reloaded document's
    /// verification matrix — a document's items aren't laid out predictably
    /// by index (a preamble section with no layer items of its own, e.g.
    /// `fragment_seq: Some(0)`, commonly occupies index 0).
    fn find_sub_item<'a>(doc: &'a Doc, stable_id: &str) -> &'a crate::storage::docs::SubItem {
        doc.verification
            .as_ref()
            .unwrap()
            .items
            .iter()
            .flat_map(|i| &i.sub_items)
            .find(|s| s.stable_id.as_deref() == Some(stable_id))
            .unwrap_or_else(|| panic!("stable_id {stable_id} not found"))
    }

    fn make_task(handoff: &std::path::Path, id: &str) -> std::path::PathBuf {
        use crate::storage::tasks::{write_task, TaskData};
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

    fn layer_doc(id: &str, slug: &str, layer: &str) -> Doc {
        let mut doc = Doc::new(
            id.to_string(),
            slug.to_string(),
            format!("Title {id}"),
            "spec".to_string(),
            "2026-09-28T00:00:00Z".to_string(),
        );
        doc.layer = Some(layer.to_string());
        doc
    }

    #[test]
    fn upsert_item_creates_a_new_item_in_an_empty_doc() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# Requirements\n"}),
        )
        .unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001",
                    "title": "Something", "statement": "A requirement."}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        let applied = out["applied"].as_array().unwrap();
        assert_eq!(applied.len(), 1, "{out}");
        assert_eq!(applied[0]["result"]["created"], true);

        let body = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert!(body.contains("REQ-001"), "{body}");
        assert!(body.contains("A requirement."), "{body}");
    }

    #[test]
    fn upsert_item_replaces_only_an_existing_items_own_lines() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Old title\n\nOld statement.\n\n### REQ-002 Other\n\nOther statement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001",
                    "statement": "New statement."}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        assert_eq!(out["applied"][0]["result"]["created"], false);

        let new_body = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert!(
            new_body.contains("Old title"),
            "title preserved: {new_body}"
        );
        assert!(new_body.contains("New statement."), "{new_body}");
        assert!(!new_body.contains("Old statement."), "{new_body}");
        assert!(new_body.contains("REQ-002"), "{new_body}");
        assert!(new_body.contains("Other statement."), "{new_body}");
    }

    #[test]
    fn upsert_item_dry_run_does_not_write_and_returns_a_diff() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"dry_run": true, "ops": [{"op": "upsert_item", "doc": "req-doc",
                    "id": "REQ-001", "statement": "Changed."}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["dry_run"], true, "{out}");
        let diff = out["applied"][0]["result"]["diff"].as_str().unwrap();
        assert!(diff.contains("-Statement."), "{diff}");
        assert!(diff.contains("+Changed."), "{diff}");

        let unchanged = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_eq!(unchanged, body, "dry_run must not write anything");
    }

    #[test]
    fn validation_failure_writes_nothing_and_reports_the_failing_op_index() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [
                    {"op": "upsert_item", "doc": "req-doc", "id": "REQ-001", "statement": "Changed."},
                    {"op": "record", "item": "REQ-001", "result": "not-a-real-result"},
                ]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["failed"]["op_index"], 1, "{out}");
        assert!(out["applied"].as_array().unwrap().is_empty(), "{out}");

        let unchanged = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_eq!(
            unchanged, body,
            "a later op's validation failure must prevent every write"
        );
    }

    #[test]
    fn set_op_updates_dev_stage_and_approval_fields() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "set", "item": "REQ-001", "dev_stage": "implemented",
                    "approval": "approved"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        let sub = find_sub_item(&doc, "REQ-001").clone();
        assert_eq!(sub.dev_stage.as_deref(), Some("implemented"));
        // wiki/270-vmodel-m3-design.md §2.3 (M3-03): the new write path
        // writes only `SubItem.approval` (plus `approved_hash`/`by`/`at`) —
        // `status`/`reviewer`/`verified_at` are left at their M2 defaults,
        // no bidirectional sync (§2.3's priority rule).
        assert_eq!(sub.approval.as_deref(), Some("approved"));
        assert_eq!(sub.status, "pending");
        assert!(sub.verified_at.is_none());
        assert_eq!(sub.approved_hash, sub.def_hash);
        assert!(sub.approved_at.is_some());
    }

    /// FR-522 / SPEC-522: `set.waive_reason` + `set.waive_approved_by`
    /// persist a structured waiver record on the SubItem (survives a layer
    /// re-sync, since it is a runtime field, not a body attribute), and
    /// adding one always emits an E4 `waiver_added` warning.
    #[test]
    fn set_op_records_structured_waiver_and_survives_resync() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        write_doc(&handoff, &layer_doc("doc-req", "req-doc", "requirement")).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "set", "item": "REQ-001",
                    "waive_reason": "known limitation, tracked in BUG-9",
                    "waive_approved_by": "alice"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        let warnings = out["warnings"].to_string();
        assert!(warnings.contains("waiver_added: REQ-001"), "{out}");
        assert_eq!(out["applied"][0]["result"]["waive_approved_by"], "alice");

        let read = || {
            let doc = crate::storage::docs::read_doc(&handoff, "req-doc")
                .unwrap()
                .unwrap();
            find_sub_item(&doc, "REQ-001").clone()
        };
        let sub = read();
        assert_eq!(
            sub.waive_reason.as_deref(),
            Some("known limitation, tracked in BUG-9")
        );
        assert_eq!(sub.waive_approved_by.as_deref(), Some("alice"));

        // Re-sync from the body (a direct edit) must not drop the record.
        let body2 = "# Requirements\n\n### REQ-001 Title\n\nStatement edited.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body2})).unwrap();
        let sub = read();
        assert_eq!(sub.waive_approved_by.as_deref(), Some("alice"));
    }

    #[test]
    fn set_op_waive_fields_are_validated() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        write_doc(&handoff, &layer_doc("doc-req", "req-doc", "requirement")).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# R\n\n### REQ-001 T\n\nS.\n"}),
        )
        .unwrap();
        for op in [
            json!({"op": "set", "item": "REQ-001", "waive_reason": "why"}),
            json!({"op": "set", "item": "REQ-001", "waive_approved_by": "bob"}),
            json!({"op": "set", "item": "REQ-001", "waive_reason": "  ", "waive_approved_by": "bob"}),
            json!({"op": "set", "item": "REQ-001", "waive_reason": "why", "waive_approved_by": ""}),
        ] {
            let out: Value =
                serde_json::from_str(&handle_trace_update(&c, &json!({"ops": [op]})).unwrap())
                    .unwrap();
            assert!(out.get("failed").is_some(), "must fail validation: {out}");
        }
        let doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert!(find_sub_item(&doc, "REQ-001").waive_reason.is_none());
    }

    #[test]
    fn set_op_null_waive_fields_clear_the_record() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        write_doc(&handoff, &layer_doc("doc-req", "req-doc", "requirement")).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# R\n\n### REQ-001 T\n\nS.\n"}),
        )
        .unwrap();
        handle_trace_update(
            &c,
            &json!({"ops": [{"op": "set", "item": "REQ-001",
                "waive_reason": "r", "waive_approved_by": "bob"}]}),
        )
        .unwrap();
        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "set", "item": "REQ-001",
                    "waive_reason": null, "waive_approved_by": null}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        let doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        let sub = find_sub_item(&doc, "REQ-001");
        assert!(sub.waive_reason.is_none() && sub.waive_approved_by.is_none());
    }

    /// t-vfix.1: `set approval=approved` must stamp the *current* body's
    /// `def_hash` as `approved_hash` even when the body was edited directly on
    /// disk (bypassing `doc_save`, so the stored `SubItem.def_hash` is stale).
    #[test]
    fn set_approved_after_direct_body_edit_records_the_fresh_def_hash() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        write_doc(&handoff, &layer_doc("doc-req", "req-doc", "requirement")).unwrap();
        let body_v1 = "# Requirements\n\n### REQ-001 Title\n\nStatement v1.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body_v1})).unwrap();
        let stale = find_sub_item(
            &crate::storage::docs::read_doc(&handoff, "req-doc")
                .unwrap()
                .unwrap(),
            "REQ-001",
        )
        .def_hash
        .clone();

        let body_v2 = "# Requirements\n\n### REQ-001 Title\n\nStatement v2, edited.\n";
        crate::storage::docs::write_doc_body(&handoff, "req-doc", body_v2).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "set", "item": "REQ-001", "approval": "approved"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        let sub = find_sub_item(&doc, "REQ-001").clone();
        assert_eq!(sub.approval.as_deref(), Some("approved"));
        assert_ne!(
            sub.approved_hash, stale,
            "approved_hash must not be the stale hash"
        );
        assert_eq!(sub.approved_hash, sub.def_hash);
    }

    /// wiki/270-vmodel-m3-design.md §2.3 (M3-03, FR-406): the 3-value
    /// lifecycle `draft -> review -> approved`, each transition via its own
    /// `trace_update(set.approval=...)` call — `review` must not stamp
    /// `approved_hash`/`by`/`at` (only the `-> approved` transition does).
    #[test]
    fn approval_lifecycle_draft_review_approved() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        // draft -> review
        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "set", "item": "REQ-001", "approval": "review"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        let doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        let sub = find_sub_item(&doc, "REQ-001").clone();
        assert_eq!(sub.approval.as_deref(), Some("review"));
        assert!(sub.approved_hash.is_none(), "review must not stamp a hash");
        assert!(sub.approved_by.is_none());
        assert!(sub.approved_at.is_none());

        // review -> approved
        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "set", "item": "REQ-001", "approval": "approved"}],
                    "executor_kind": "human", "executor_id": "erika"}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        let doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        let sub = find_sub_item(&doc, "REQ-001").clone();
        assert_eq!(sub.approval.as_deref(), Some("approved"));
        assert_eq!(sub.approved_hash, sub.def_hash);
        assert_eq!(sub.approved_by.as_deref(), Some("erika"));
        assert!(sub.approved_at.is_some());

        // audit file written under .handoff/trace/approvals/
        let approvals_dir = handoff.join("trace").join("approvals");
        let entries: Vec<_> = std::fs::read_dir(&approvals_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(entries.len(), 1, "exactly one approval audit file expected");
        let content = std::fs::read_to_string(entries[0].path()).unwrap();
        let record: crate::storage::approvals::ApprovalRecord =
            serde_json::from_str(&content).unwrap();
        assert_eq!(record.items.len(), 1);
        assert_eq!(record.items[0].id, "REQ-001");
        assert_eq!(record.items[0].from_approval, "review");
        assert_eq!(record.items[0].to_approval, "approved");
        assert_eq!(record.executor.kind, "human");
        assert_eq!(record.executor.id.as_deref(), Some("erika"));
    }

    /// wiki/270-vmodel-m3-design.md §2.3: `draft -> approved` directly
    /// (skipping `review`) is allowed and still stamps `approved_hash`/`by`/
    /// `at` plus an audit file whose `from_approval` is `"draft"`.
    #[test]
    fn approval_direct_draft_to_approved_is_allowed() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "set", "item": "REQ-001", "approval": "approved"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        let doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        let sub = find_sub_item(&doc, "REQ-001").clone();
        assert_eq!(sub.approval.as_deref(), Some("approved"));
        assert_eq!(sub.approved_hash, sub.def_hash);

        let approvals_dir = handoff.join("trace").join("approvals");
        let entries: Vec<_> = std::fs::read_dir(&approvals_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(entries.len(), 1);
        let content = std::fs::read_to_string(entries[0].path()).unwrap();
        let record: crate::storage::approvals::ApprovalRecord =
            serde_json::from_str(&content).unwrap();
        assert_eq!(record.items[0].from_approval, "draft");
    }

    /// wiki/270-vmodel-m3-design.md §2.3: invalid approval values (not one
    /// of draft/review/approved) are rejected before any write (E15).
    #[test]
    fn set_op_rejects_invalid_approval_value() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "set", "item": "REQ-001", "approval": "bogus"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["failed"]["op_index"], 0, "{out}");
    }

    #[test]
    fn set_op_on_layer_item_rejects_priority_and_test_refs() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "set", "item": "REQ-001", "priority": "P1"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["failed"]["op_index"], 0, "{out}");
    }

    #[test]
    fn record_ops_are_merged_into_one_run_file() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-at", "at-doc", "acceptance");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Acceptance\n\n### AT-001 Title\n\n- verifies: REQ-001\n\nStatement.\n\n\
                    ### AT-002 Other\n\n- verifies: REQ-001\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-at", "body": body})).unwrap();

        // Two record ops, deliberately not adjacent in input order — §4.8
        // requires every record op in the call to land in exactly one run
        // file, so a per-op `handle_trace_record` call must fail this test.
        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [
                    {"op": "record", "item": "AT-001", "result": "pass"},
                    {"op": "set", "item": "AT-001", "dev_stage": "tested"},
                    {"op": "record", "item": "AT-002", "result": "fail"},
                ]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        let applied = out["applied"].as_array().unwrap();
        let run_ids: Vec<&str> = applied
            .iter()
            .filter(|a| a["op"] == "record")
            .map(|a| a["result"]["run_id"].as_str().unwrap())
            .collect();
        assert_eq!(run_ids.len(), 2, "{out}");
        assert_eq!(run_ids[0], run_ids[1], "both records share one run: {out}");

        let runs_dir = handoff.join("runs");
        let run_files: Vec<String> = std::fs::read_dir(&runs_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| !n.starts_with('_'))
            .collect();
        assert_eq!(
            run_files,
            vec![format!("{}.json", run_ids[0])],
            "exactly one run file must be written"
        );
    }

    #[test]
    fn multi_doc_upsert_uses_the_new_upstream_hash_as_baseline() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let req_doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &req_doc).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# Requirements\n\n### REQ-001 Title\n\nOld statement.\n"}),
        )
        .unwrap();
        let spec_doc = layer_doc("doc-spec", "spec-doc", "basic_spec");
        write_doc(&handoff, &spec_doc).unwrap();
        handle_doc_save(&c, &json!({"doc_id": "doc-spec", "body": "# Specs\n"})).unwrap();

        // Upsert REQ-001 (changing its def_hash) and add SPEC-001 refining it
        // in the *same* trace_update call — the new SPEC-001 link's baseline
        // must be REQ-001's brand-new hash, not the pre-call one.
        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [
                    {"op": "upsert_item", "doc": "req-doc", "id": "REQ-001", "statement": "New statement."},
                    {"op": "upsert_item", "doc": "spec-doc", "id": "SPEC-001", "title": "Spec",
                     "statement": "Spec text.", "attrs": {"refines": ["REQ-001"]}},
                ]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let req_doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        let req_hash = find_sub_item(&req_doc, "REQ-001").def_hash.clone().unwrap();

        let spec_doc = crate::storage::docs::read_doc(&handoff, "spec-doc")
            .unwrap()
            .unwrap();
        let baseline = find_sub_item(&spec_doc, "SPEC-001")
            .link_baselines
            .get("REQ-001")
            .cloned()
            .unwrap();
        assert_eq!(
            baseline, req_hash,
            "new link's baseline must be the same-call new hash"
        );
    }

    /// Seeds `req-doc` (requirement, REQ-001 + REQ-002), `spec-doc`
    /// (basic_spec) and `at-doc` (acceptance) so the link-validation tests
    /// below can target items on known layers.
    fn seed_layer_docs(c: &HandlerContext, handoff: &std::path::Path) {
        for (id, slug, layer, body) in [
            (
                "doc-req",
                "req-doc",
                "requirement",
                "# Requirements\n\n### REQ-001 One\n\nA.\n\n### REQ-002 Two\n\nB.\n",
            ),
            ("doc-spec", "spec-doc", "basic_spec", "# Specs\n"),
            ("doc-at", "at-doc", "acceptance", "# Acceptance\n"),
        ] {
            write_doc(handoff, &layer_doc(id, slug, layer)).unwrap();
            handle_doc_save(c, &json!({"doc_id": id, "body": body})).unwrap();
        }
    }

    fn run_ops(c: &HandlerContext, ops: Value) -> Value {
        serde_json::from_str(&handle_trace_update(c, &json!({"ops": ops})).unwrap()).unwrap()
    }

    // -- requirement tree (SPEC-TREE-001/002) --

    fn failed_codes(out: &Value) -> Vec<String> {
        out["failed"]["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("no failed.errors in {out}"))
            .iter()
            .map(|e| e["code"].as_str().unwrap().to_string())
            .collect()
    }

    fn upsert_with_attrs(doc: &str, id: &str, attrs: Value) -> Value {
        json!([{"op": "upsert_item", "doc": doc, "id": id, "title": id,
                "statement": "S.", "attrs": attrs}])
    }

    // -- SPEC-TREE-012: automatic retry on a concurrent document change --

    /// Installs a hook that runs between phase 1 (validation) and phase 2
    /// (writes) of every attempt of the next `handle_trace_update` call
    /// against `handoff`, simulating a concurrent writer.
    fn on_each_attempt(handoff: &std::path::Path, f: impl Fn(u32) + Send + 'static) {
        super::retry_hook::install(handoff.to_path_buf(), Box::new(f));
    }

    /// Appends a brand-new item to `req-doc` through the real `doc_save` path,
    /// as another agent would.
    fn external_append(handoff: &std::path::Path, heading: &str) {
        let c = ctx(handoff.to_path_buf());
        let body = read_doc_body(handoff, "req-doc").unwrap().unwrap();
        let body = format!("{body}\n### {heading} External\n\nEdited elsewhere.\n");
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();
    }

    #[test]
    fn every_response_carries_orphaned_children_even_when_empty() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-003", json!({"parent": "REQ-001"})),
        );
        assert_eq!(out["orphaned_children"], json!([]), "{out}");
    }

    #[test]
    fn apply_upsert_ops_reports_children_orphaned_by_a_dropped_item() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        write_doc(&handoff, &layer_doc("doc-req", "req-doc", "requirement")).unwrap();
        let body =
            "# Req\n\n### REQ-001 Root\n\nR.\n\n### REQ-002 Child\n\n- parent: REQ-001\n\nC.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let mut working_bodies: HashMap<String, WorkingBody> = HashMap::new();
        working_bodies.insert(
            "doc-req".to_string(),
            WorkingBody {
                slug: "req-doc".to_string(),
                // The rewritten body no longer has REQ-001.
                current: "# Req\n\n### REQ-002 Child\n\n- parent: REQ-001\n\nC.\n".to_string(),
                doc: doc.clone(),
                original_fingerprint: stat_doc_fingerprint(&handoff, "req-doc").unwrap(),
            },
        );
        let plans = vec![PlannedUpsert {
            op_index: 0,
            doc_id: "doc-req".to_string(),
            id: "REQ-002".to_string(),
            created: false,
            diff: String::new(),
        }];
        let mut orphaned = Vec::new();
        apply_upsert_ops(
            &handoff,
            &plans,
            &working_bodies,
            &[doc],
            &chrono::Utc::now().to_rfc3339(),
            &mut Vec::new(),
            &mut Vec::new(),
            &mut SyncChanges::default(),
            &mut orphaned,
        )
        .unwrap();
        assert_eq!(orphaned, vec!["REQ-002"]);
    }

    #[test]
    fn read_doc_after_fingerprint_stats_before_reading_the_metadata() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        write_doc(&handoff, &layer_doc("doc-req", "req-doc", "requirement")).unwrap();
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": "# Req\n"})).unwrap();
        let before = stat_doc_fingerprint(&handoff, "req-doc").unwrap();

        // A writer lands exactly between the fingerprint and the metadata read.
        let (_doc, fingerprint) = read_doc_after_fingerprint_with(&handoff, "req-doc", || {
            handle_doc_save(
                &c,
                &json!({"doc_id": "doc-req", "body": "# Req\n\nlonger body written concurrently\n"}),
            )
            .unwrap();
        })
        .unwrap()
        .expect("document exists");

        // The pairing keeps the pre-read fingerprint, so `apply_upsert_ops`
        // sees the concurrent change as a difference and refuses to clobber it.
        assert_eq!(fingerprint, before);
        assert_ne!(
            fingerprint,
            stat_doc_fingerprint(&handoff, "req-doc").unwrap()
        );
    }

    #[test]
    fn read_doc_after_fingerprint_pairs_metadata_with_the_fingerprint_taken_before_it() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        write_doc(&handoff, &layer_doc("doc-req", "req-doc", "requirement")).unwrap();
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": "# Req\n"})).unwrap();

        let (doc, fingerprint) = read_doc_after_fingerprint(&handoff, "req-doc")
            .unwrap()
            .expect("document exists");
        assert_eq!(doc.id, "doc-req");
        assert_eq!(
            fingerprint,
            stat_doc_fingerprint(&handoff, "req-doc").unwrap()
        );
        assert!(fingerprint.is_some());

        assert!(read_doc_after_fingerprint(&handoff, "no-such-doc")
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_concurrent_document_change_is_retried_and_both_changes_survive() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let h2 = handoff.clone();
        on_each_attempt(&handoff, move |attempt| {
            if attempt == 0 {
                external_append(&h2, "REQ-090");
            }
        });
        let out = run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-003", json!({"parent": "REQ-001"})),
        );
        assert!(out.get("failed").is_none(), "{out}");
        assert_eq!(out["applied"][0]["result"]["created"], true, "{out}");
        let body = read_doc_body(&handoff, "req-doc").unwrap().unwrap();
        assert!(body.contains("### REQ-003"), "our change lost: {body}");
        assert!(body.contains("### REQ-090"), "their change lost: {body}");
    }

    #[test]
    fn a_retried_call_records_its_audit_files_exactly_once() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let h2 = handoff.clone();
        on_each_attempt(&handoff, move |attempt| {
            if attempt == 0 {
                external_append(&h2, "REQ-090");
            }
        });
        let ops = json!([
            {"op": "upsert_item", "doc": "req-doc", "id": "REQ-003", "title": "T", "statement": "S."},
            {"op": "record", "item": "REQ-001", "result": "pass"},
        ]);
        let out = run_ops(&c, ops);
        assert!(out.get("failed").is_none(), "{out}");
        let run_files: Vec<_> = std::fs::read_dir(handoff.join("runs"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".json") && !n.starts_with('_'))
            .collect();
        assert_eq!(run_files.len(), 1, "duplicate audit record: {run_files:?}");
    }

    #[test]
    fn a_retry_revalidates_every_op_against_the_latest_state() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        write_doc(&handoff, &layer_doc("doc-req2", "req2-doc", "requirement")).unwrap();
        handle_doc_save(&c, &json!({"doc_id": "doc-req2", "body": "# R2\n"})).unwrap();
        let h2 = handoff.clone();
        on_each_attempt(&handoff, move |attempt| {
            if attempt == 0 {
                let c2 = ctx(h2.clone());
                // Another agent claims REQ-003 in a different document and
                // touches ours, so the first attempt conflicts.
                handle_doc_save(
                    &c2,
                    &json!({"doc_id": "doc-req2", "body": "# R2\n\n### REQ-003 Theirs\n\nX.\n"}),
                )
                .unwrap();
                external_append(&h2, "REQ-090");
            }
        });
        let out = run_ops(&c, upsert_with_attrs("req-doc", "REQ-003", json!({})));
        assert!(
            failed_codes(&out).contains(&"duplicate_id".to_string()),
            "{out}"
        );
    }

    #[test]
    fn persistent_contention_gives_up_after_three_retries_with_a_clear_error() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (h2, n) = (handoff.clone(), attempts.clone());
        on_each_attempt(&handoff, move |attempt| {
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            external_append(&h2, &format!("REQ-09{attempt}"));
        });
        let out = run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-003", json!({"parent": "REQ-001"})),
        );
        let err = out["failed"]["error"].as_str().unwrap();
        assert!(err.contains("changed on disk"), "{out}");
        assert!(err.contains("3 automatic retries"), "{out}");
        assert_eq!(
            attempts.load(std::sync::atomic::Ordering::SeqCst),
            4,
            "1 try + 3 retries"
        );
        let body = read_doc_body(&handoff, "req-doc").unwrap().unwrap();
        assert!(
            !body.contains("### REQ-003"),
            "nothing of ours may land: {body}"
        );
    }

    #[test]
    fn upsert_item_writes_parent_order_and_kind_attributes_and_syncs_them() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"parent": "REQ-001, REQ-002", "order": 2, "order@REQ-002": 1,
                       "kind": "decision"}),
            ),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let body = read_doc_body(&handoff, "req-doc").unwrap().unwrap();
        assert!(
            body.contains(
                "- parent: REQ-001, REQ-002\n- order: 2\n- order@REQ-002: 1\n- kind: decision\n"
            ),
            "{body}"
        );
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-003");
        assert_eq!(sub.tree_parents, vec!["REQ-001", "REQ-002"]);
        assert_eq!(sub.tree_order, Some(2));
        assert_eq!(sub.tree_order_per_parent.get("REQ-002"), Some(&1));
        assert_eq!(
            sub.tree_kind_decl,
            Some(crate::storage::docs::model::TreeKindDecl::Decision)
        );
    }

    #[test]
    fn upserting_other_fields_keeps_an_existing_items_tree_attributes() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"parent": ["REQ-001", "REQ-002"], "order": 4, "kind": "group"}),
            ),
        );
        let out = run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-003", json!({"priority": "P1"})),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-003");
        assert_eq!(sub.tree_parents, vec!["REQ-001", "REQ-002"]);
        assert_eq!(sub.tree_order, Some(4));
        assert!(sub.tree_kind_decl.is_some());
    }

    // -- t-vfix.2: upsert_item / set data-loss fixes --

    fn warnings_of(out: &Value) -> Vec<String> {
        out["warnings"]
            .as_array()
            .unwrap_or_else(|| panic!("no warnings in {out}"))
            .iter()
            .map(|w| w.as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn upsert_item_preserves_an_existing_items_assignee_and_needs() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"assignee": "alice", "needs": "unit_test, acceptance"}),
            ),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-003");
        assert_eq!(sub.assignee.as_deref(), Some("alice"));
        assert_eq!(
            sub.needs,
            Some(vec!["unit_test".to_string(), "acceptance".to_string()])
        );

        // An unrelated edit must keep both.
        let out = run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-003", json!({"priority": "P1"})),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-003");
        assert_eq!(sub.assignee.as_deref(), Some("alice"));
        assert_eq!(
            sub.needs,
            Some(vec!["unit_test".to_string(), "acceptance".to_string()])
        );

        // The rendered body must not contain duplicate M2 attribute lines.
        let body = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        let needs_count = body
            .lines()
            .filter(|l| l.trim().starts_with("- needs:"))
            .count();
        assert!(
            needs_count <= 1,
            "needs line duplicated in rendered body ({needs_count} occurrences):\n{body}"
        );
        let assignee_count = body
            .lines()
            .filter(|l| l.trim().starts_with("- assignee:"))
            .count();
        assert!(
            assignee_count <= 1,
            "assignee line duplicated in rendered body ({assignee_count} occurrences):\n{body}"
        );
    }

    #[test]
    fn upsert_item_attrs_can_change_and_clear_assignee_and_needs() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"assignee": "alice", "needs": ["unit_test"]}),
            ),
        );
        run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"assignee": "bob", "needs": ""}),
            ),
        );
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-003");
        assert_eq!(sub.assignee.as_deref(), Some("bob"));
        assert_eq!(sub.needs, None);

        run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-003", json!({"assignee": null, "needs": []})),
        );
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-003");
        assert_eq!(sub.assignee, None);
        // An empty array is the explicit "no coverage needed" list.
        assert_eq!(sub.needs, Some(Vec::new()));
    }

    /// Overwrites `req-doc`'s body with one item (`REQ-010`) carrying the given
    /// attribute bullet lines, through the real `doc_save` path.
    fn seed_item_with_attr_lines(c: &HandlerContext, attr_lines: &str) {
        let body = format!("# Requirements\n\n### REQ-010 Ten\n\n{attr_lines}\nStatement.\n");
        handle_doc_save(c, &json!({"doc_id": "doc-req", "body": body})).unwrap();
    }

    fn rendered_body(handoff: &std::path::Path) -> String {
        crate::storage::docs::read_doc_body(handoff, "req-doc")
            .unwrap()
            .unwrap()
    }

    #[test]
    fn test_upsert_preserves_environment() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        seed_item_with_attr_lines(&c, "- environment: staging\n");
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        assert_eq!(
            find_sub_item(&doc, "REQ-010").environment.as_deref(),
            Some("staging")
        );

        // An unrelated edit (title/priority) must keep `environment`.
        let out = run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-010", json!({"priority": "P1"})),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-010");
        assert_eq!(sub.environment.as_deref(), Some("staging"));
        let body = rendered_body(&handoff);
        assert_eq!(
            body.lines()
                .filter(|l| l.trim().starts_with("- environment:"))
                .count(),
            1,
            "{body}"
        );
    }

    #[test]
    fn test_upsert_preserves_gui_ext_attrs() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        seed_item_with_attr_lines(
            &c,
            "- milestone: m1\n- mock: mocks/a.html\n- golden: golden/a.png\n\
             - viewport: 1280x800\n- capture_method: playwright\n",
        );
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        assert_eq!(
            find_sub_item(&doc, "REQ-010").milestone.as_deref(),
            Some("m1")
        );

        let out = run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-010", json!({"priority": "P1"})),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-010");
        assert_eq!(sub.milestone.as_deref(), Some("m1"));
        assert_eq!(sub.mock.as_deref(), Some("mocks/a.html"));
        assert_eq!(sub.golden.as_deref(), Some("golden/a.png"));
        assert_eq!(sub.viewport.as_deref(), Some("1280x800"));
        assert_eq!(sub.capture_method.as_deref(), Some("playwright"));
        let body = rendered_body(&handoff);
        for attr in [
            "- milestone:",
            "- mock:",
            "- golden:",
            "- viewport:",
            "- capture_method:",
        ] {
            let count = body.lines().filter(|l| l.trim().starts_with(attr)).count();
            assert_eq!(count, 1, "{attr} count in:\n{body}");
        }
    }

    #[test]
    fn test_upsert_overlay_gui_ext_attrs() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        seed_item_with_attr_lines(&c, "- milestone: m1\n- mock: mocks/a.html\n");

        let out = run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-010",
                json!({
                    "milestone": "m2",
                    "mock": "",
                    "golden": "golden/b.png",
                    "viewport": "800x600",
                    "capture_method": "manual",
                }),
            ),
        );
        assert!(out.get("failed").is_none(), "{out}");
        assert!(
            out.get("warnings").is_none_or(|w| w
                .as_array()
                .is_some_and(|a| a.iter().all(|x| !x.as_str().unwrap().contains("unknown")))),
            "GUI attrs must be known keys: {out}"
        );
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-010");
        assert_eq!(sub.milestone.as_deref(), Some("m2"));
        assert_eq!(sub.mock, None, "empty string clears");
        assert_eq!(sub.golden.as_deref(), Some("golden/b.png"));
        assert_eq!(sub.viewport.as_deref(), Some("800x600"));
        assert_eq!(sub.capture_method.as_deref(), Some("manual"));
    }

    #[test]
    fn test_upsert_overlay_environment() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        seed_item_with_attr_lines(&c, "- environment: staging\n- from: REQ-001#AC1\n");

        // Change environment and from.
        let out = run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-010",
                json!({"environment": "production", "from": "REQ-002#AC2"}),
            ),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-010");
        assert_eq!(sub.environment.as_deref(), Some("production"));
        assert_eq!(sub.from.as_deref(), Some("REQ-002#AC2"));

        // Set on an item that had none (new item), then clear.
        run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-011", json!({"environment": "qa"})),
        );
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        assert_eq!(
            find_sub_item(&doc, "REQ-011").environment.as_deref(),
            Some("qa")
        );
        run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-010", json!({"environment": ""})),
        );
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-010");
        assert_eq!(sub.environment, None);
        assert_eq!(sub.from.as_deref(), Some("REQ-002#AC2"), "from untouched");
    }

    #[test]
    fn upsert_item_no_duplicate_m2_attrs_in_rendered_body() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"assignee": "alice", "needs": "unit_test", "rationale": "important"}),
            ),
        );
        // Unrelated title edit must not duplicate M2 attrs.
        let out = run_ops(
            &c,
            json!([{
                "op": "upsert_item",
                "doc": "req-doc",
                "id": "REQ-003",
                "title": "Updated title"
            }]),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let body = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        for attr in ["- needs:", "- assignee:", "- rationale:"] {
            let count = body.lines().filter(|l| l.trim().starts_with(attr)).count();
            assert!(
                count <= 1,
                "{attr} duplicated in rendered body ({count} occurrences):\n{body}"
            );
        }
    }

    #[test]
    fn upsert_item_rejects_badly_typed_assignee_and_needs() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        for attrs in [json!({"assignee": 7}), json!({"needs": {"a": 1}})] {
            let out = run_ops(&c, upsert_with_attrs("req-doc", "REQ-003", attrs));
            assert!(out["failed"]["error"].is_string(), "{out}");
        }
    }

    /// t-vfix.16: an op-level key no op kind reads (a typo such as `docs`
    /// for `doc`, or `statment`) used to vanish silently; it now surfaces as
    /// a warning naming the op index, the key and the op's accepted keys.
    #[test]
    fn unknown_op_level_keys_produce_a_warning_not_a_failure() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            json!([
                {"op": "upsert_item", "doc": "req-doc", "id": "REQ-003", "title": "T",
                 "statment": "typo", "statement": "S."},
                {"op": "set_layer_status", "layer": "requirement", "status": "reset", "reasn": "x"}
            ]),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let warnings = warnings_of(&out);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("ops[0]") && w.contains("unknown key 'statment'")),
            "{warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("ops[1]") && w.contains("unknown key 'reasn'")),
            "{warnings:?}"
        );
    }

    #[test]
    fn known_op_level_keys_never_warn() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            json!([
                {"op": "upsert_item", "doc": "req-doc", "id": "REQ-003", "title": "T",
                 "statement": "S.", "acceptance": [{"label": "a", "text": "t"}],
                 "attrs": {"priority": "P1"}, "after": "REQ-001"},
                {"op": "set_layer_status", "layer": "requirement", "status": "reset"}
            ]),
        );
        assert!(out.get("failed").is_none(), "{out}");
        assert!(
            !warnings_of(&out).iter().any(|w| w.contains("unknown key")),
            "{out}"
        );
    }

    #[test]
    fn every_op_kind_has_a_known_key_table() {
        for op in [
            "upsert_item",
            "link",
            "unlink",
            "set",
            "record",
            "clear_suspect",
            "set_layer_status",
        ] {
            let keys = known_op_keys(op).unwrap_or_else(|| panic!("no key table for {op}"));
            assert!(keys.contains(&"op"), "{op}");
        }
        assert!(known_op_keys("bogus").is_none());
    }

    #[test]
    fn upsert_item_warns_about_unknown_attrs_keys() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"priorty": "P1", "owner": "x", "priority": "P2", "parent": "REQ-001", "order@REQ-001": 1}),
            ),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let warnings = warnings_of(&out);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("unknown attrs key 'priorty'")),
            "{warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("unknown attrs key 'owner'")),
            "{warnings:?}"
        );
        // Known keys (including the @-families) never warn.
        assert!(
            !warnings
                .iter()
                .any(|w| w.contains("'priority'") || w.contains("'order@REQ-001'")),
            "{warnings:?}"
        );
    }

    fn seed_item_with_acceptance(c: &HandlerContext, handoff: &std::path::Path) {
        write_doc(handoff, &layer_doc("doc-req", "req-doc", "requirement")).unwrap();
        handle_doc_save(c, &json!({"doc_id": "doc-req", "body": "# Requirements\n"})).unwrap();
        write_doc(handoff, &layer_doc("doc-at", "at-doc", "acceptance")).unwrap();
        handle_doc_save(c, &json!({"doc_id": "doc-at", "body": "# Acceptance\n"})).unwrap();
        let out = run_ops(
            c,
            json!([
                {"op": "upsert_item", "doc": "req-doc", "id": "REQ-001", "title": "T",
                 "statement": "S.",
                 "acceptance": [
                    {"label": "AC1", "text": "first"},
                    {"label": "AC2", "text": "second"}]},
                {"op": "upsert_item", "doc": "at-doc", "id": "AT-001", "title": "A",
                 "statement": "S.", "attrs": {"verifies": ["REQ-001#AC2"]}},
                {"op": "record", "item": "AT-001", "result": "pass"},
            ]),
        );
        assert!(out.get("failed").is_none(), "{out}");
    }

    #[test]
    fn acceptance_replacement_warns_about_dropped_criteria_with_results() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_item_with_acceptance(&c, &handoff);

        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001",
                "acceptance": [{"label": "AC1", "text": "first"}]}]),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let warnings = warnings_of(&out);
        let w = warnings
            .iter()
            .find(|w| w.starts_with("acceptance_dropped:"))
            .unwrap_or_else(|| panic!("no acceptance_dropped in {warnings:?}"));
        assert!(w.contains("AC2"), "{w}");
        assert!(!w.contains("AC1"), "{w}");
        assert!(w.contains("AT-001") && w.contains("pass"), "{w}");
    }

    #[test]
    fn acceptance_resend_or_omission_does_not_warn() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_item_with_acceptance(&c, &handoff);

        // Re-sending every criterion (plus a new one) drops nothing.
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001",
                "acceptance": [{"label": "AC1", "text": "first"},
                               {"label": "AC2", "text": "second"},
                               {"label": "AC3", "text": "third"}]}]),
        );
        assert!(
            !warnings_of(&out)
                .iter()
                .any(|w| w.contains("acceptance_dropped")),
            "{out}"
        );
        // Omitting acceptance keeps the criteria and never warns.
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001", "title": "T2"}]),
        );
        assert!(
            !warnings_of(&out)
                .iter()
                .any(|w| w.contains("acceptance_dropped")),
            "{out}"
        );
    }

    #[test]
    fn upsert_item_rejects_a_malformed_acceptance_entry() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_item_with_acceptance(&c, &handoff);
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001",
                "acceptance": [{"label": "AC1"}]}]),
        );
        assert!(
            out["failed"]["error"]
                .as_str()
                .is_some_and(|e| e.contains("acceptance[0]")),
            "{out}"
        );
    }

    fn set_impl_refs(c: &HandlerContext, impl_refs: Value) -> Value {
        run_ops(
            c,
            json!([{"op": "set", "item": "REQ-001", "impl_refs": impl_refs, "dev_stage": "implemented"}]),
        )
    }

    fn stored_impl_paths(handoff: &std::path::Path) -> Vec<String> {
        let doc = read_doc(handoff, "req-doc").unwrap().unwrap();
        find_sub_item(&doc, "REQ-001")
            .impl_refs
            .iter()
            .map(|r| r.path.clone())
            .collect()
    }

    #[test]
    fn set_impl_refs_rejects_malformed_entries_and_keeps_the_stored_refs() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = set_impl_refs(&c, json!([{"path": "src/a.rs", "lines": "1-5"}]));
        assert!(out.get("failed").is_none(), "{out}");
        assert_eq!(stored_impl_paths(&handoff), vec!["src/a.rs"]);

        for bad in [
            json!(["src/b.rs"]),
            json!([{"file": "src/b.rs"}]),
            json!([{"path": ""}]),
            json!([{"path": "src/b.rs", "lines": 5}]),
            json!("src/b.rs"),
            json!({"path": "src/b.rs"}),
        ] {
            let out = set_impl_refs(&c, bad.clone());
            assert!(out["failed"]["error"].is_string(), "{bad}: {out}");
            assert_eq!(stored_impl_paths(&handoff), vec!["src/a.rs"], "{bad}");
        }
    }

    #[test]
    fn set_impl_refs_empty_array_is_no_change_and_null_clears() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        set_impl_refs(&c, json!([{"path": "src/a.rs"}]));

        let out = set_impl_refs(&c, json!([]));
        assert!(out.get("failed").is_none(), "{out}");
        assert!(
            warnings_of(&out)
                .iter()
                .any(|w| w.contains("empty impl_refs array ignored")),
            "{out}"
        );
        assert_eq!(stored_impl_paths(&handoff), vec!["src/a.rs"]);

        let out = set_impl_refs(&c, Value::Null);
        assert!(out.get("failed").is_none(), "{out}");
        assert!(stored_impl_paths(&handoff).is_empty());
    }

    fn stored_impl_hashes(handoff: &std::path::Path) -> Vec<Option<String>> {
        let doc = read_doc(handoff, "req-doc").unwrap().unwrap();
        find_sub_item(&doc, "REQ-001")
            .impl_refs
            .iter()
            .map(|r| r.content_hash.clone())
            .collect()
    }

    fn lint_rule_items(c: &HandlerContext, rule: &str) -> Vec<String> {
        let out: Value = serde_json::from_str(
            &crate::mcp::handlers::trace_lint::handle_trace_lint(c, &json!({})).unwrap(),
        )
        .unwrap();
        out["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["rule"] == rule)
            .map(|f| f["item"].as_str().unwrap().to_string())
            .collect()
    }

    /// REQ-LAG-020 AC1/AC2: `set` records the SHA-256 of an existing file and
    /// leaves `None` (no error) for a missing one; a caller-supplied
    /// `content_hash` is ignored.
    #[test]
    fn set_impl_refs_records_content_hash_of_existing_files_only() {
        let (tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join("src/a.rs"), "abc").unwrap();

        let out = set_impl_refs(
            &c,
            json!([
                {"path": "src/a.rs", "content_hash": "forged"},
                {"path": "src/missing.rs"},
            ]),
        );

        assert!(out.get("failed").is_none(), "{out}");
        assert_eq!(
            stored_impl_hashes(&handoff),
            vec![
                Some(
                    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_string()
                ),
                None,
            ]
        );
    }

    /// REQ-LAG-021/022 through the real handlers: no drift right after
    /// `set`, a `code_drift` lint warning and a `code` suspect once the file
    /// changes, and drift cleared again by re-setting the refs.
    #[test]
    fn changed_referenced_file_surfaces_as_code_drift_lint_and_code_suspect() {
        let (tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        let file = tmp.path().join("src/a.rs");
        std::fs::write(&file, "v1").unwrap();
        set_impl_refs(&c, json!([{"path": "src/a.rs"}]));

        assert!(lint_rule_items(&c, "code_drift").is_empty());

        std::fs::write(&file, "v2").unwrap();
        assert_eq!(lint_rule_items(&c, "code_drift"), vec!["REQ-001"]);
        let suspects: Value = serde_json::from_str(
            &crate::mcp::handlers::trace_suspect::handle_trace_suspect(
                &c,
                &json!({"action": "list", "kinds": ["code"]}),
            )
            .unwrap(),
        )
        .unwrap();
        let list = suspects["suspects"].as_array().unwrap();
        assert_eq!(list.len(), 1, "{suspects}");
        assert_eq!(list[0]["kind"], "code");
        assert_eq!(list[0]["item"], "REQ-001");

        set_impl_refs(&c, json!([{"path": "src/a.rs"}]));
        assert!(lint_rule_items(&c, "code_drift").is_empty());
    }

    /// REQ-LAG-021 AC2: a ref with no recorded hash (pre-feature data, or
    /// its file was missing when set) never drifts, even once the file
    /// appears or changes.
    #[test]
    fn ref_without_recorded_hash_does_not_report_code_drift() {
        let (tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        set_impl_refs(&c, json!([{"path": "src/later.rs"}]));
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join("src/later.rs"), "now exists").unwrap();

        assert!(lint_rule_items(&c, "code_drift").is_empty());
    }

    #[test]
    fn empty_parent_attr_clears_parents() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-003", json!({"parent": "REQ-001"})),
        );
        let out = run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-003", json!({"parent": ""})),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        assert!(find_sub_item(&doc, "REQ-003").tree_parents.is_empty());
    }

    #[test]
    fn upsert_item_rejects_invalid_order_and_kind_values() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        for attrs in [
            json!({"order": -1}),
            json!({"order": "abc"}),
            json!({"kind": "foo"}),
        ] {
            let out = run_ops(&c, upsert_with_attrs("req-doc", "REQ-003", attrs.clone()));
            assert!(out["failed"]["error"].is_string(), "{attrs}: {out}");
        }
        let body = read_doc_body(&handoff, "req-doc").unwrap().unwrap();
        assert!(!body.contains("REQ-003"));
    }

    #[test]
    fn upsert_item_writes_select_kind_and_condition_attrs_and_syncs_them() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"parent": "REQ-001, REQ-002", "kind": "select",
                       "condition": " yes ", "condition@REQ-002": "case:2"}),
            ),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let body = read_doc_body(&handoff, "req-doc").unwrap().unwrap();
        assert!(
            body.contains(
                "- parent: REQ-001, REQ-002\n- kind: select\n- condition: yes\n\
                 - condition@REQ-002: case:2\n"
            ),
            "{body}"
        );
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-003");
        assert_eq!(
            sub.tree_kind_decl,
            Some(crate::storage::docs::model::TreeKindDecl::Select)
        );
        assert_eq!(sub.tree_condition.as_deref(), Some("yes"));
        assert_eq!(
            sub.tree_condition_per_parent
                .get("REQ-002")
                .map(String::as_str),
            Some("case:2")
        );
    }

    #[test]
    fn condition_attrs_are_cleared_by_empty_string_or_null() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"parent": "REQ-001", "condition": "yes", "condition@REQ-001": "no"}),
            ),
        );
        let out = run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"condition": "", "condition@REQ-001": null}),
            ),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let body = read_doc_body(&handoff, "req-doc").unwrap().unwrap();
        assert!(!body.contains("condition"), "{body}");
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-003");
        assert_eq!(sub.tree_condition, None);
        assert!(sub.tree_condition_per_parent.is_empty());
    }

    #[test]
    fn at_keys_must_target_a_declared_parent() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let before = read_doc_body(&handoff, "req-doc").unwrap().unwrap();
        for attrs in [
            json!({"parent": "REQ-001", "condition@REQ-002": "yes"}),
            json!({"parent": "REQ-001", "order@REQ-002": 1}),
            json!({"condition@REQ-002": "yes"}),
        ] {
            let out = run_ops(&c, upsert_with_attrs("req-doc", "REQ-004", attrs.clone()));
            let err = out["failed"]["error"].as_str().unwrap_or_default();
            assert!(err.contains("declared parents"), "{attrs}: {out}");
        }
        assert_eq!(read_doc_body(&handoff, "req-doc").unwrap().unwrap(), before);
    }

    #[test]
    fn removing_a_parent_with_a_stale_at_key_is_rejected_unless_cleared_together() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"parent": "REQ-001, REQ-002", "condition@REQ-002": "no",
                       "order@REQ-002": 1}),
            ),
        );
        let out = run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-003", json!({"parent": "REQ-001"})),
        );
        let err = out["failed"]["error"].as_str().unwrap_or_default();
        assert!(
            err.contains("order@REQ-002") && err.contains("condition@REQ-002"),
            "{out}"
        );
        let out = run_ops(
            &c,
            upsert_with_attrs(
                "req-doc",
                "REQ-003",
                json!({"parent": "REQ-001", "condition@REQ-002": "", "order@REQ-002": null}),
            ),
        );
        assert!(out.get("failed").is_none(), "{out}");
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        let sub = find_sub_item(&doc, "REQ-003");
        assert_eq!(sub.tree_parents, vec!["REQ-001"]);
        assert!(sub.tree_condition_per_parent.is_empty());
        assert!(sub.tree_order_per_parent.is_empty());
    }

    #[test]
    fn upsert_item_rejects_bad_condition_values_and_lists_all_kinds() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        for attrs in [
            json!({"condition": 5}),
            json!({"condition": "a\nb"}),
            json!({"parent": "REQ-001", "condition@": "x"}),
        ] {
            let out = run_ops(&c, upsert_with_attrs("req-doc", "REQ-003", attrs.clone()));
            assert!(out["failed"]["error"].is_string(), "{attrs}: {out}");
        }
        let out = run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-003", json!({"kind": "foo"})),
        );
        assert!(
            out["failed"]["error"].as_str().unwrap().contains("select"),
            "{out}"
        );
        let body = read_doc_body(&handoff, "req-doc").unwrap().unwrap();
        assert!(!body.contains("REQ-003"));
    }

    #[test]
    fn upsert_item_rejects_each_tree_error_and_writes_nothing() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        // A basic_spec item to be a cross-layer parent.
        run_ops(
            &c,
            upsert_with_attrs("spec-doc", "SPEC-001", json!({"refines": ["REQ-001"]})),
        );
        let before = read_doc_body(&handoff, "req-doc").unwrap().unwrap();

        let cases: Vec<(&str, &str, Value, &str)> = vec![
            ("req-doc", "REQ-003.1", json!({}), "dotted_id"),
            (
                "req-doc",
                "REQ-003",
                json!({"parent": "REQ-003, REQ-001"}),
                "self_parent",
            ),
            (
                "req-doc",
                "REQ-003",
                json!({"parent": "REQ-001, REQ-ZZZ"}),
                "parent_dangling",
            ),
            (
                "req-doc",
                "REQ-003",
                json!({"parent": "REQ-001, SPEC-001"}),
                "parent_cross_layer",
            ),
            // Same stable_id already lives in another document.
            ("spec-doc", "REQ-001", json!({}), "duplicate_id"),
        ];
        for (doc, id, attrs, code) in cases {
            let out = run_ops(&c, upsert_with_attrs(doc, id, attrs));
            assert_eq!(failed_codes(&out), vec![code.to_string()], "{id}: {out}");
            assert_eq!(out["failed"]["op_index"], 0);
            assert!(
                out["failed"]["error"].as_str().unwrap().contains(code),
                "{out}"
            );
        }
        assert_eq!(read_doc_body(&handoff, "req-doc").unwrap().unwrap(), before);
    }

    #[test]
    fn upsert_item_rejects_a_dag_cycle_with_the_path() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        // REQ-002 <- REQ-003 (003's parents: 001, 002); 002's parent: 001.
        run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-002", json!({"parent": "REQ-001"})),
        );
        run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-003", json!({"parent": "REQ-001, REQ-002"})),
        );
        let out = run_ops(
            &c,
            upsert_with_attrs("req-doc", "REQ-001", json!({"parent": "REQ-003"})),
        );
        assert_eq!(failed_codes(&out), vec!["tree_cycle".to_string()], "{out}");
        let path = out["failed"]["errors"][0]["path"].as_array().unwrap();
        assert_eq!(path.first(), path.last());
        assert!(path.len() >= 3, "{out}");
        let doc = read_doc(&handoff, "req-doc").unwrap().unwrap();
        assert!(find_sub_item(&doc, "REQ-001").tree_parents.is_empty());
    }

    #[test]
    fn a_cycle_made_by_two_ops_of_one_call_is_rejected_atomically() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let before = read_doc_body(&handoff, "req-doc").unwrap().unwrap();
        let out = run_ops(
            &c,
            json!([
                {"op": "upsert_item", "doc": "req-doc", "id": "REQ-001", "title": "One",
                 "statement": "A.", "attrs": {"parent": "REQ-002"}},
                {"op": "upsert_item", "doc": "req-doc", "id": "REQ-002", "title": "Two",
                 "statement": "B.", "attrs": {"parent": "REQ-001"}}
            ]),
        );
        assert_eq!(out["failed"]["op_index"], 1, "{out}");
        assert_eq!(failed_codes(&out), vec!["tree_cycle".to_string()]);
        assert_eq!(read_doc_body(&handoff, "req-doc").unwrap().unwrap(), before);
    }

    #[test]
    fn a_dangling_parent_may_point_at_an_item_created_earlier_in_the_same_call() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            json!([
                {"op": "upsert_item", "doc": "req-doc", "id": "REQ-010", "title": "Ten", "statement": "T."},
                {"op": "upsert_item", "doc": "req-doc", "id": "REQ-011", "title": "Eleven",
                 "statement": "E.", "attrs": {"parent": "REQ-010"}}
            ]),
        );
        assert!(out.get("failed").is_none(), "{out}");
    }

    #[test]
    fn upsert_item_rejects_same_layer_refines_with_guidance() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "req-doc", "id": "REQ-003", "title": "Three",
                    "statement": "C.", "attrs": {"refines": ["REQ-001"]}}]),
        );
        let err = out["failed"]["error"]
            .as_str()
            .unwrap_or_else(|| panic!("{out}"));
        assert!(err.contains("same-layer refines link"), "{err}");
        assert!(err.contains("requirement (left)"), "{err}");
        assert!(err.contains("REQ-001"), "{err}");
        assert!(
            err.contains("refines must point to a strictly upper-layer item"),
            "{err}"
        );
        // Nothing written.
        let body = read_doc_body(&handoff, "req-doc").unwrap().unwrap();
        assert!(!body.contains("REQ-003"), "body must be untouched");
    }

    #[test]
    fn upsert_item_rejects_refines_to_a_lower_layer() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "spec-doc", "id": "SPEC-001", "title": "S",
                    "statement": "S.", "attrs": {"refines": ["REQ-001"]}}]),
        );
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "req-doc", "id": "REQ-004", "title": "Four",
                    "statement": "D.", "attrs": {"refines": ["SPEC-001"]}}]),
        );
        assert!(
            out["failed"]["error"]
                .as_str()
                .unwrap()
                .contains("refines link"),
            "{out}"
        );
    }

    #[test]
    fn upsert_item_allows_refines_to_an_upper_layer() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "spec-doc", "id": "SPEC-001", "title": "S",
                    "statement": "S.", "attrs": {"refines": ["REQ-001", "REQ-002"]}}]),
        );
        assert!(out.get("failed").is_none(), "{out}");
    }

    #[test]
    fn upsert_item_rejects_verifies_from_a_left_side_item() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "spec-doc", "id": "SPEC-001", "title": "S",
                    "statement": "S.", "attrs": {"verifies": ["REQ-001"]}}]),
        );
        let err = out["failed"]["error"]
            .as_str()
            .unwrap_or_else(|| panic!("{out}"));
        assert!(err.contains("invalid verifies direction"), "{err}");
        assert!(err.contains("basic_spec (left)"), "{err}");
        assert!(err.contains("requirement (left)"), "{err}");
        assert!(err.contains("right-side"), "{err}");
    }

    #[test]
    fn upsert_item_rejects_verifies_targeting_a_right_side_item() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "at-doc", "id": "AT-001", "title": "A",
                    "statement": "A.", "attrs": {"verifies": ["REQ-001"]}}]),
        );
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "at-doc", "id": "AT-002", "title": "B",
                    "statement": "B.", "attrs": {"verifies": ["AT-001"]}}]),
        );
        assert!(
            out["failed"]["error"]
                .as_str()
                .unwrap()
                .contains("invalid verifies direction"),
            "{out}"
        );
    }

    #[test]
    fn upsert_item_rejects_verifier_shallower_than_target() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "spec-doc", "id": "SPEC-001", "title": "S",
                    "statement": "S.", "attrs": {"refines": ["REQ-001"]}}]),
        );
        // acceptance (level 1) verifying basic_spec (level 2): v < t.
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "at-doc", "id": "AT-001", "title": "A",
                    "statement": "A.", "attrs": {"verifies": ["SPEC-001"]}}]),
        );
        assert!(
            out["failed"]["error"]
                .as_str()
                .unwrap()
                .contains("invalid verifies direction"),
            "{out}"
        );
    }

    #[test]
    fn upsert_item_allows_valid_verifies_including_ac_suffix() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "at-doc", "id": "AT-001", "title": "A",
                    "statement": "A.", "attrs": {"verifies": ["REQ-001#AC1", "REQ-002"]}}]),
        );
        assert!(out.get("failed").is_none(), "{out}");
    }

    #[test]
    fn upsert_item_validates_links_against_same_call_upserts() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        // REQ-009 is created in the same call on requirement; refining it
        // from a second requirement item must still be rejected.
        let out = run_ops(
            &c,
            json!([
                {"op": "upsert_item", "doc": "req-doc", "id": "REQ-009", "title": "N",
                 "statement": "N."},
                {"op": "upsert_item", "doc": "req-doc", "id": "REQ-010", "title": "M",
                 "statement": "M.", "attrs": {"refines": ["REQ-009"]}},
            ]),
        );
        assert_eq!(out["failed"]["op_index"], 1, "{out}");
        // ... while a legal same-call refine succeeds.
        let ok = run_ops(
            &c,
            json!([
                {"op": "upsert_item", "doc": "req-doc", "id": "REQ-011", "title": "N",
                 "statement": "N."},
                {"op": "upsert_item", "doc": "spec-doc", "id": "SPEC-002", "title": "M",
                 "statement": "M.", "attrs": {"refines": ["REQ-011"]}},
            ]),
        );
        assert!(ok.get("failed").is_none(), "{ok}");
    }

    #[test]
    fn upsert_item_does_not_revalidate_preexisting_links_on_edit() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        write_doc(&handoff, &layer_doc("doc-req", "req-doc", "requirement")).unwrap();
        // A legacy same-layer refines authored directly in the body.
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body":
                "# R\n\n### REQ-001 One\n\nA.\n\n### REQ-002 Two\n\n- refines: REQ-001\n\nB.\n"}),
        )
        .unwrap();
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "req-doc", "id": "REQ-002",
                    "statement": "B edited."}]),
        );
        assert!(out.get("failed").is_none(), "{out}");
    }

    #[test]
    fn upsert_item_ignores_dangling_link_targets() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        seed_layer_docs(&c, &handoff);
        // Dangling targets stay trace_lint's `dangling` territory.
        let out = run_ops(
            &c,
            json!([{"op": "upsert_item", "doc": "spec-doc", "id": "SPEC-001", "title": "S",
                    "statement": "S.", "attrs": {"refines": ["REQ-404"]}}]),
        );
        assert!(out.get("failed").is_none(), "{out}");
    }

    #[test]
    fn link_op_links_an_item_to_a_task_with_a_baseline_hash() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# Requirements\n\n### REQ-001 Title\n\nStatement.\n"}),
        )
        .unwrap();
        make_task(&handoff, "t1");

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "link", "item": "REQ-001", "task": "t1"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let (task_data, _status) =
            crate::storage::tasks::read_task(&handoff.join("tasks").join("t1"))
                .unwrap()
                .unwrap();
        let link = task_data
            .task_links
            .iter()
            .find(|l| l.link_type == "requirement" && l.label.as_deref() == Some("REQ-001"))
            .expect("link must exist");
        assert!(link.baseline_hash.is_some(), "{link:?}");
    }

    #[test]
    fn unlink_op_removes_the_task_link() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# Requirements\n\n### REQ-001 Title\n\nStatement.\n"}),
        )
        .unwrap();
        make_task(&handoff, "t1");
        handle_trace_update(
            &c,
            &json!({"ops": [{"op": "link", "item": "REQ-001", "task": "t1"}]}),
        )
        .unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "unlink", "item": "REQ-001", "task": "t1"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let (task_data, _status) =
            crate::storage::tasks::read_task(&handoff.join("tasks").join("t1"))
                .unwrap()
                .unwrap();
        assert!(task_data
            .task_links
            .iter()
            .all(|l| !(l.link_type == "requirement" && l.label.as_deref() == Some("REQ-001"))));
    }

    #[test]
    fn link_op_without_a_task_id_fails_validation_and_writes_nothing() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let out: Value = serde_json::from_str(
            &handle_trace_update(&c, &json!({"ops": [{"op": "link", "item": "REQ-001"}]})).unwrap(),
        )
        .unwrap();
        assert_eq!(out["failed"]["op_index"], 0, "{out}");
    }

    #[test]
    fn clear_suspect_op_delegates_to_trace_suspect_clear() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let req_doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &req_doc).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# Requirements\n\n### REQ-001 Title\n\nStatement.\n"}),
        )
        .unwrap();
        let spec_doc = layer_doc("doc-spec", "spec-doc", "basic_spec");
        write_doc(&handoff, &spec_doc).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-spec", "body": "### SPEC-001 Spec\n\n- refines: REQ-001\n\nSpec text.\n"}),
        )
        .unwrap();
        // Make REQ-001 -> SPEC-001 a real link-suspect: edit REQ-001's body
        // directly (no baseline update), forcing its def_hash to move.
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# Requirements\n\n### REQ-001 Title\n\nChanged statement.\n"}),
        )
        .unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "clear_suspect", "item": "SPEC-001", "upstream": "REQ-001",
                    "reason": "text-only change"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        assert_eq!(out["applied"][0]["result"]["cleared"]["links"], 1, "{out}");

        let clears_dir = handoff.join("trace").join("clears");
        let count = std::fs::read_dir(&clears_dir)
            .map(|d| d.count())
            .unwrap_or(0);
        assert_eq!(count, 1, "exactly one audit file must be written");
    }

    // -- M2-S10 rework round 2 (review round 1 MAJOR findings) --

    #[test]
    fn link_op_with_an_invalid_role_fails_validation() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# Requirements\n\n### REQ-001 Title\n\nStatement.\n"}),
        )
        .unwrap();
        make_task(&handoff, "t1");

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "link", "item": "REQ-001", "task": "t1", "role": "bogus"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["failed"]["op_index"], 0, "{out}");

        let (task_data, _status) =
            crate::storage::tasks::read_task(&handoff.join("tasks").join("t1"))
                .unwrap()
                .unwrap();
        assert!(
            task_data.task_links.is_empty(),
            "an invalid role must never reach task_links: {:?}",
            task_data.task_links
        );
    }

    #[test]
    fn link_op_on_an_unresolvable_item_fails_validation_and_is_not_applied() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        make_task(&handoff, "t1");

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "link", "item": "NOPE-001", "task": "t1"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["failed"]["op_index"], 0, "{out}");
        assert!(
            out["applied"].as_array().unwrap().is_empty(),
            "an op on an unresolvable item must never appear in applied: {out}"
        );

        let (task_data, _status) =
            crate::storage::tasks::read_task(&handoff.join("tasks").join("t1"))
                .unwrap()
                .unwrap();
        assert!(
            task_data.task_links.is_empty(),
            "{:?}",
            task_data.task_links
        );
    }

    #[test]
    fn set_op_with_an_invalid_priority_fails_validation() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        // A non-layer document (no `layer` set): `set.priority` is allowed
        // there, so the only thing under test is the enum check itself.
        let doc = Doc::new(
            "doc-plain".to_string(),
            "plain-doc".to_string(),
            "Plain".to_string(),
            "note".to_string(),
            "2026-09-28T00:00:00Z".to_string(),
        );
        write_doc(&handoff, &doc).unwrap();
        use crate::storage::docs::{SubItem, Verification, VerificationItem};
        let mut doc = crate::storage::docs::read_doc(&handoff, "plain-doc")
            .unwrap()
            .unwrap();
        doc.verification = Some(Verification {
            status: "in_review".to_string(),
            created_at: "2026-09-28T00:00:00Z".to_string(),
            updated_at: "2026-09-28T00:00:00Z".to_string(),
            items: vec![VerificationItem {
                fragment_seq: Some(0),
                heading: "heading".to_string(),
                status: "pending".to_string(),
                impl_refs: Vec::new(),
                test_refs: Vec::new(),
                reviewer: None,
                verified_at: None,
                notes: String::new(),
                content_hash_at_verify: None,
                category: "requirement".to_string(),
                sub_items: vec![SubItem {
                    index: 0,
                    description: "ITEM-001".to_string(),
                    stable_id: Some("ITEM-001".to_string()),
                    ..Default::default()
                }],
                label: None,
            }],
        });
        write_doc(&handoff, &doc).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "set", "item": "ITEM-001", "priority": "high"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["failed"]["op_index"], 0, "{out}");

        let reloaded = crate::storage::docs::read_doc(&handoff, "plain-doc")
            .unwrap()
            .unwrap();
        assert_eq!(
            find_sub_item(&reloaded, "ITEM-001").priority,
            None,
            "an invalid priority must never be persisted"
        );
    }

    #[test]
    fn upsert_item_attrs_priority_invalid_fails_validation_and_writes_nothing() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001",
                    "attrs": {"priority": "high"}}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["failed"]["op_index"], 0, "{out}");

        let unchanged = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_eq!(
            unchanged, body,
            "nothing must be written on validation failure"
        );
    }

    #[test]
    fn upsert_item_with_an_id_that_does_not_match_any_allowed_prefix_fails_validation() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "zzz bad",
                    "title": "T", "statement": "S."}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["failed"]["op_index"], 0, "{out}");

        let unchanged = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_eq!(unchanged, body, "an unrecognizable id must write nothing");

        let reloaded = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert!(
            reloaded
                .verification
                .map(|v| v.items.iter().all(|i| i.sub_items.is_empty()))
                .unwrap_or(true),
            "no SubItem must ever be created from an unrecognizable id"
        );
    }

    #[test]
    fn upsert_item_with_an_unknown_after_id_fails_validation() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-002",
                    "title": "New", "statement": "New text.", "after": "REQ-999"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["failed"]["op_index"], 0, "{out}");

        let unchanged = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_eq!(unchanged, body, "an unresolvable after must write nothing");
    }

    #[test]
    fn set_op_on_an_item_created_earlier_in_the_same_call_succeeds() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# Requirements\n"}),
        )
        .unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [
                    {"op": "upsert_item", "doc": "req-doc", "id": "REQ-001", "title": "New",
                     "statement": "New text."},
                    {"op": "set", "item": "REQ-001", "dev_stage": "implemented"},
                ]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_eq!(
            find_sub_item(&doc, "REQ-001").dev_stage.as_deref(),
            Some("implemented")
        );
    }

    #[test]
    fn link_op_on_an_item_created_earlier_in_the_same_call_succeeds() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# Requirements\n"}),
        )
        .unwrap();
        make_task(&handoff, "t1");

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [
                    {"op": "upsert_item", "doc": "req-doc", "id": "REQ-001", "title": "New",
                     "statement": "New text."},
                    {"op": "link", "item": "REQ-001", "task": "t1"},
                ]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let (task_data, _status) =
            crate::storage::tasks::read_task(&handoff.join("tasks").join("t1"))
                .unwrap()
                .unwrap();
        assert!(task_data
            .task_links
            .iter()
            .any(|l| l.link_type == "requirement" && l.label.as_deref() == Some("REQ-001")));
    }

    #[test]
    fn waiver_added_fires_when_creating_a_new_item_with_a_waiver() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# Requirements\n"}),
        )
        .unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-002",
                    "title": "New", "statement": "New text.",
                    "attrs": {"waive-verify": "not yet verifiable"}}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        let warnings = out["warnings"].as_array().unwrap();
        assert!(
            warnings
                .iter()
                .any(|w| w.as_str().unwrap().contains("waiver_added: REQ-002 verify")),
            "creating an already-waived item must still warn: {out}"
        );
    }

    #[test]
    fn waiver_added_fires_when_adding_a_waiver_to_an_existing_item() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001",
                    "attrs": {"derived": "inferred from REQ-000"}}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        let warnings = out["warnings"].as_array().unwrap();
        assert!(
            warnings.iter().any(|w| w
                .as_str()
                .unwrap()
                .contains("waiver_added: REQ-001 derived")),
            "{out}"
        );
    }

    #[test]
    fn waiver_added_fires_when_changing_an_existing_waiver_reason() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body =
            "# Requirements\n\n### REQ-001 Title\n\n- waive-verify: first reason\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001",
                    "attrs": {"waive-verify": "second reason"}}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        let warnings = out["warnings"].as_array().unwrap();
        assert!(
            warnings.iter().any(|w| w
                .as_str()
                .unwrap()
                .contains("waiver_added: REQ-001 verify second reason")),
            "{out}"
        );
    }

    #[test]
    fn waiver_added_does_not_fire_when_resending_the_same_waiver_value() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body =
            "# Requirements\n\n### REQ-001 Title\n\n- waive-verify: same reason\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001",
                    "attrs": {"waive-verify": "same reason"}}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        let warnings = out["warnings"].as_array().unwrap();
        assert!(
            warnings
                .iter()
                .all(|w| !w.as_str().unwrap().contains("waiver_added")),
            "resending the exact same waiver value must not warn: {out}"
        );
    }

    #[test]
    fn upsert_item_replace_middle_item_preserves_the_exact_body_including_separators() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Old title\n\nOld statement.\n\n\
                    ### REQ-002 Other\n\nOther statement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001",
                    "statement": "New statement."}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let new_body = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_eq!(
            new_body,
            "# Requirements\n\n### REQ-001 Old title\n\nNew statement.\n\n\
             ### REQ-002 Other\n\nOther statement.\n",
            "exactly one blank line must separate REQ-001 from REQ-002, unchanged"
        );
    }

    #[test]
    fn upsert_item_insert_after_middle_item_has_exactly_one_blank_line_on_each_side() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Old title\n\nOld statement.\n\n\
                    ### REQ-002 Other\n\nOther statement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-003",
                    "title": "New", "statement": "New text.", "after": "REQ-001"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let new_body = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_eq!(
            new_body,
            "# Requirements\n\n### REQ-001 Old title\n\nOld statement.\n\n\
             ### REQ-003 New\n\nNew text.\n\n\
             ### REQ-002 Other\n\nOther statement.\n",
            "exactly one blank line must separate the new item from each neighbor"
        );
    }

    #[test]
    fn upsert_item_append_at_end_preserves_the_documents_trailing_newline() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-002",
                    "title": "New", "statement": "New text."}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let new_body = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_eq!(
            new_body,
            "# Requirements\n\n### REQ-001 Title\n\nStatement.\n\n### REQ-002 New\n\nNew text.\n",
            "the document's own trailing newline must survive an append"
        );
        assert!(new_body.ends_with('\n'), "{new_body:?}");
        assert!(!new_body.ends_with("\n\n"), "{new_body:?}");
    }

    /// Session review round 2: `after` naming the document's *last* item
    /// (whose `end_line` stops before the phantom element a trailing "\n"
    /// leaves) must behave exactly like an append — one blank line before
    /// the new heading, the document's single trailing newline preserved.
    /// The round-2 splice used to glue the heading onto "Statement." and
    /// leave "\n\n" at EOF.
    #[test]
    fn upsert_item_insert_after_the_last_item_separates_and_keeps_one_trailing_newline() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-002",
                    "title": "New", "statement": "New text.", "after": "REQ-001"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let new_body = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_eq!(
            new_body,
            "# Requirements\n\n### REQ-001 Title\n\nStatement.\n\n### REQ-002 New\n\nNew text.\n",
        );
    }

    #[test]
    fn upsert_item_refreshes_content_hash_and_updated_at() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();
        // `read_doc` (unlike `read_doc_hashed`) always discards `content_hash`
        // to `None` on read regardless of what's on disk (P-M1 perf
        // short-circuit) — `read_doc_hashed` is required here to actually
        // observe the persisted value.
        let before = crate::storage::docs::read_doc_hashed(&handoff, "req-doc")
            .unwrap()
            .unwrap();

        // Ensure the timestamp granularity (RFC3339 seconds) actually moves.
        std::thread::sleep(std::time::Duration::from_millis(1100));

        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "upsert_item", "doc": "req-doc", "id": "REQ-001",
                    "statement": "Changed."}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");

        let after = crate::storage::docs::read_doc_hashed(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_ne!(
            after.content_hash, before.content_hash,
            "content_hash must reflect the new body, not the stale pre-upsert one"
        );
        assert_ne!(
            after.source.canonical_hash, before.source.canonical_hash,
            "source.canonical_hash must be refreshed too"
        );
        assert_ne!(
            after.updated_at, before.updated_at,
            "updated_at must move on a body-changing upsert_item"
        );
    }

    /// M2-S10 rework round 2 (MAJOR fix): a document that changed on disk
    /// between this call's phase-1 body read and `apply_upsert_ops`'s write
    /// must not be silently overwritten — exercised directly against the
    /// private write function (there is no public hook to pause
    /// `handle_trace_update` mid-call), simulating a concurrent writer by
    /// mutating the document between capturing the fingerprint and calling
    /// `apply_upsert_ops`.
    #[test]
    fn apply_upsert_ops_refuses_to_write_when_the_document_changed_on_disk_since_validation() {
        let (_tmp, handoff) = setup();
        let c = ctx(handoff.clone());
        let doc = layer_doc("doc-req", "req-doc", "requirement");
        write_doc(&handoff, &doc).unwrap();
        let body = "# Requirements\n\n### REQ-001 Title\n\nStatement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": body})).unwrap();

        // Phase-1-equivalent: capture the fingerprint and the resolved
        // DocMetadata exactly as `plan_one_op` would.
        let stale_doc = crate::storage::docs::read_doc(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        let stale_fingerprint = stat_doc_fingerprint(&handoff, "req-doc").unwrap();

        // Simulate a concurrent writer landing between phase 1 and phase 2.
        std::thread::sleep(std::time::Duration::from_millis(10));
        let concurrent_body =
            "# Requirements\n\n### REQ-001 Title\n\nConcurrently-written statement.\n";
        handle_doc_save(&c, &json!({"doc_id": "doc-req", "body": concurrent_body})).unwrap();

        let mut working_bodies: HashMap<String, WorkingBody> = HashMap::new();
        working_bodies.insert(
            "doc-req".to_string(),
            WorkingBody {
                slug: "req-doc".to_string(),
                current: "# Requirements\n\n### REQ-001 Title\n\nMy own new statement.\n"
                    .to_string(),
                doc: stale_doc.clone(),
                original_fingerprint: stale_fingerprint,
            },
        );
        let plans = vec![PlannedUpsert {
            op_index: 0,
            doc_id: "doc-req".to_string(),
            id: "REQ-001".to_string(),
            created: false,
            diff: String::new(),
        }];
        let all_docs_snapshot = vec![stale_doc];
        let now = chrono::Utc::now().to_rfc3339();
        let mut applied = Vec::new();
        let mut warnings = Vec::new();
        let mut all_def_changed = SyncChanges::default();

        let result = apply_upsert_ops(
            &handoff,
            &plans,
            &working_bodies,
            &all_docs_snapshot,
            &now,
            &mut applied,
            &mut warnings,
            &mut all_def_changed,
            &mut Vec::new(),
        );
        assert!(
            result.is_err(),
            "a document that changed on disk since phase 1 must refuse the write"
        );

        let on_disk = crate::storage::docs::read_doc_body(&handoff, "req-doc")
            .unwrap()
            .unwrap();
        assert_eq!(
            on_disk, concurrent_body,
            "the concurrent writer's content must survive untouched — nothing applied here"
        );
    }
}

/// FR-510 / SPEC-510: `set_layer_status` op and the `layer_statuses` /
/// `project_status` it feeds in `_trace_report.json`.
#[cfg(test)]
mod layer_status_op_tests {
    use super::*;
    use crate::mcp::handlers::docs::handle_doc_save;
    use crate::mcp::handlers::trace::handle_trace_report;
    use crate::storage::docs::{write_doc, DocMetadata as Doc};
    use crate::storage::layer_status::{layer_status_path, read_layer_status_store};
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn ctx(handoff: PathBuf) -> HandlerContext {
        HandlerContext {
            agent_id: None,
            project_dir: handoff.parent().unwrap().to_path_buf(),
            handoff_dir: handoff,
        }
    }

    fn layer_doc(id: &str, slug: &str, layer: &str) -> Doc {
        let mut doc = Doc::new(
            id.to_string(),
            slug.to_string(),
            format!("Title {id}"),
            "spec".to_string(),
            "2026-09-28T00:00:00Z".to_string(),
        );
        doc.layer = Some(layer.to_string());
        doc
    }

    /// requirement(REQ-001) <- acceptance(AT-001 verifies REQ-001), nothing
    /// recorded yet: both layers in use, neither verified.
    fn setup() -> (TempDir, PathBuf, HandlerContext) {
        let tmp = TempDir::new().unwrap();
        let handoff = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();
        let c = ctx(handoff.clone());
        write_doc(&handoff, &layer_doc("doc-req", "req-doc", "requirement")).unwrap();
        write_doc(&handoff, &layer_doc("doc-at", "at-doc", "acceptance")).unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-req", "body": "# Req\n\n### REQ-001 Title\n\nStatement.\n"}),
        )
        .unwrap();
        handle_doc_save(
            &c,
            &json!({"doc_id": "doc-at", "body":
                "# AT\n\n### AT-001 Title\n\n- verifies: REQ-001\n\nStatement.\n"}),
        )
        .unwrap();
        // An implementing task is what covers REQ-001's vertical axis when no
        // deeper layer is in use (otherwise the requirement layer could never
        // be verified in this two-layer fixture).
        let task_dir = handoff.join("tasks").join("t1");
        std::fs::create_dir_all(&task_dir).unwrap();
        crate::storage::tasks::write_task(
            &task_dir,
            "in_progress",
            &crate::storage::tasks::TaskData {
                id: "t1".to_string(),
                title: "Implement REQ-001".to_string(),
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
            },
        )
        .unwrap();
        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"ops": [{"op": "link", "item": "REQ-001", "task": "t1"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(out.get("failed").is_none(), "{out}");
        (tmp, handoff, c)
    }

    fn update(c: &HandlerContext, ops: Value) -> Value {
        serde_json::from_str(&handle_trace_update(c, &json!({"ops": ops})).unwrap()).unwrap()
    }

    fn record(c: &HandlerContext, result: &str) {
        let out = update(
            c,
            json!([{"op": "record", "item": "AT-001", "result": result}]),
        );
        assert!(out.get("failed").is_none(), "{out}");
    }

    fn report(c: &HandlerContext) -> Value {
        serde_json::from_str(&handle_trace_report(c, &json!({})).unwrap()).unwrap()
    }

    fn persisted(handoff: &std::path::Path) -> Value {
        let path = crate::storage::docs::docs_dir(handoff).join("_trace_report.json");
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn report_carries_layer_statuses_and_project_status_without_any_approval() {
        let (_tmp, handoff, c) = setup();
        let r = report(&c);
        assert_eq!(r["layer_statuses"]["requirement"], "in_progress", "{r}");
        assert_eq!(r["layer_statuses"]["acceptance"], "in_progress", "{r}");
        assert_eq!(r["project_status"], "in_progress");
        let p = persisted(&handoff);
        assert_eq!(p["layer_statuses"], r["layer_statuses"]);
        assert_eq!(p["project_status"], "in_progress");
    }

    #[test]
    fn all_passing_and_gap_free_layers_are_verified() {
        let (_tmp, handoff, c) = setup();
        record(&c, "pass");
        report(&c);
        let p = persisted(&handoff);
        assert_eq!(p["layer_statuses"]["requirement"], "verified", "{p}");
        assert_eq!(p["layer_statuses"]["acceptance"], "verified", "{p}");
        assert_eq!(p["project_status"], "verified");
    }

    #[test]
    fn failing_result_keeps_layers_in_progress() {
        let (_tmp, handoff, c) = setup();
        record(&c, "fail");
        report(&c);
        let p = persisted(&handoff);
        assert_eq!(p["layer_statuses"]["acceptance"], "in_progress", "{p}");
    }

    #[test]
    fn approving_a_verified_layer_persists_and_refreshes_the_report() {
        let (_tmp, handoff, c) = setup();
        record(&c, "pass");
        let out = update(
            &c,
            json!([{"op": "set_layer_status", "layer": "requirement", "status": "approved"}]),
        );
        assert!(out.get("failed").is_none(), "{out}");
        assert_eq!(out["applied"][0]["op"], "set_layer_status");
        assert_eq!(out["applied"][0]["result"]["status"], "approved");

        // `_trace_report.json` is already fresh — no extra report call.
        let p = persisted(&handoff);
        assert_eq!(p["layer_statuses"]["requirement"], "approved", "{p}");
        assert_eq!(p["layer_statuses"]["acceptance"], "verified", "{p}");
        assert_eq!(p["project_status"], "verified");

        let store = read_layer_status_store(&handoff).unwrap();
        assert_eq!(store.layers["requirement"].executor.kind, "ai");
    }

    #[test]
    fn approving_every_layer_makes_the_project_complete() {
        let (_tmp, handoff, c) = setup();
        record(&c, "pass");
        let out = update(
            &c,
            json!([
                {"op": "set_layer_status", "layer": "requirement", "status": "approved"},
                {"op": "set_layer_status", "layer": "acceptance", "status": "approved"},
            ]),
        );
        assert!(out.get("failed").is_none(), "{out}");
        assert_eq!(persisted(&handoff)["project_status"], "complete");
    }

    #[test]
    fn under_review_is_recorded_and_can_be_promoted_to_approved() {
        let (_tmp, handoff, c) = setup();
        record(&c, "pass");
        update(
            &c,
            json!([{"op": "set_layer_status", "layer": "requirement", "status": "under_review"}]),
        );
        assert_eq!(
            persisted(&handoff)["layer_statuses"]["requirement"],
            "under_review"
        );
        let out = update(
            &c,
            json!([{"op": "set_layer_status", "layer": "requirement", "status": "approved"}]),
        );
        assert_eq!(
            out["applied"][0]["result"]["previous"], "under_review",
            "{out}"
        );
        assert_eq!(
            persisted(&handoff)["layer_statuses"]["requirement"],
            "approved"
        );
    }

    #[test]
    fn approving_a_layer_that_is_not_verified_fails_and_writes_nothing() {
        let (_tmp, handoff, c) = setup();
        let out = update(
            &c,
            json!([{"op": "set_layer_status", "layer": "requirement", "status": "approved"}]),
        );
        assert!(out["failed"]["error"]
            .as_str()
            .unwrap()
            .contains("only a verified layer"));
        assert!(!layer_status_path(&handoff).exists());
    }

    #[test]
    fn a_failing_op_in_the_batch_leaves_the_store_untouched() {
        let (_tmp, handoff, c) = setup();
        record(&c, "pass");
        // Second op targets a layer that is not in use -> fails; the first
        // (valid) op must not have been persisted.
        let out = update(
            &c,
            json!([
                {"op": "set_layer_status", "layer": "requirement", "status": "approved"},
                {"op": "set_layer_status", "layer": "unit_test", "status": "approved"},
            ]),
        );
        assert!(out.get("failed").is_some(), "{out}");
        assert!(!layer_status_path(&handoff).exists());
    }

    #[test]
    fn approved_layer_is_demoted_and_the_record_dropped_when_a_failure_appears() {
        let (_tmp, handoff, c) = setup();
        record(&c, "pass");
        update(
            &c,
            json!([{"op": "set_layer_status", "layer": "requirement", "status": "approved"}]),
        );
        record(&c, "fail");
        let r = report(&c);
        assert_eq!(r["layer_statuses"]["requirement"], "in_progress", "{r}");
        assert!(
            !layer_status_path(&handoff).exists(),
            "the demoted record must be dropped"
        );

        // Fixing the regression must NOT silently re-approve the layer.
        record(&c, "pass");
        let r = report(&c);
        assert_eq!(r["layer_statuses"]["requirement"], "verified", "{r}");
        assert_eq!(
            persisted(&handoff)["layer_statuses"]["requirement"],
            "verified"
        );
    }

    #[test]
    fn reset_drops_the_explicit_record() {
        let (_tmp, handoff, c) = setup();
        record(&c, "pass");
        update(
            &c,
            json!([{"op": "set_layer_status", "layer": "requirement", "status": "approved"}]),
        );
        let out = update(
            &c,
            json!([{"op": "set_layer_status", "layer": "requirement", "status": "reset"}]),
        );
        assert!(out.get("failed").is_none(), "{out}");
        assert_eq!(
            persisted(&handoff)["layer_statuses"]["requirement"],
            "verified"
        );
        assert!(!layer_status_path(&handoff).exists());
    }

    #[test]
    fn an_op_recording_a_pass_earlier_in_the_same_call_satisfies_the_precondition() {
        let (_tmp, handoff, c) = setup();
        let out = update(
            &c,
            json!([
                {"op": "set_layer_status", "layer": "acceptance", "status": "approved"},
                {"op": "record", "item": "AT-001", "result": "pass"},
            ]),
        );
        assert!(out.get("failed").is_none(), "{out}");
        assert_eq!(
            persisted(&handoff)["layer_statuses"]["acceptance"],
            "approved"
        );
    }

    #[test]
    fn invalid_status_unknown_layer_and_missing_fields_fail_validation() {
        let (_tmp, handoff, c) = setup();
        for op in [
            json!({"op": "set_layer_status", "layer": "requirement", "status": "bogus"}),
            json!({"op": "set_layer_status", "layer": "requirement"}),
            json!({"op": "set_layer_status", "status": "approved"}),
            json!({"op": "set_layer_status", "layer": "nope", "status": "approved"}),
        ] {
            let out = update(&c, json!([op.clone()]));
            assert!(out.get("failed").is_some(), "{op}: {out}");
        }
        assert!(!layer_status_path(&handoff).exists());
    }

    #[test]
    fn dry_run_previews_without_writing() {
        let (_tmp, handoff, c) = setup();
        record(&c, "pass");
        let out: Value = serde_json::from_str(
            &handle_trace_update(
                &c,
                &json!({"dry_run": true, "ops": [
                    {"op": "set_layer_status", "layer": "requirement", "status": "approved"}]}),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out["dry_run"], true);
        assert_eq!(out["applied"][0]["op"], "set_layer_status");
        assert!(!layer_status_path(&handoff).exists());
    }

    #[test]
    fn propose_rejects_set_layer_status() {
        let (_tmp, _handoff, c) = setup();
        let err = handle_trace_update(
            &c,
            &json!({"propose": true, "ops": [
                {"op": "set_layer_status", "layer": "requirement", "status": "approved"}]}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("not allowed in a delta"), "{err}");
    }
}
