//! Builds [`super::types::TraceInput`] from the live storage layer — a
//! `DocSet`'s documents, every task's requirement/doc links, and the
//! `runs/_latest.json` cache. **Not wired into any MCP handler yet**
//! (`handoff_trace_report`/`handoff_trace_slice` wiring is t360.10/11's
//! scope) — this module exists so those tasks have a ready-made, pure
//! conversion function rather than re-deriving the mapping themselves.

use std::collections::{HashMap, HashSet};

use crate::roadmap::PLAN_DOC_TYPE;
use crate::storage::config::TraceConfig;
use crate::storage::docs::layer::{LayerRegistry, RegisteredLayer};
use crate::storage::docs::model::DocMetadata;
use crate::storage::runs::LatestCache;
use crate::storage::tasks::TaskData;

use super::profile::{resolve_profile_by_name, resolve_project_profile};
use super::types::{
    DocRefInput, EffectiveProfile, RunResultHashes, TaskDocLink, TaskLinkRole, TaskRequirementLink,
    TraceInput, TraceItemInput, TreeItemInput, WaiverAxis,
};

/// `SubItem.approval`/`status` -> the approval axis's resolved value
/// (wiki/270-vmodel-m3-design.md §2.3's priority rule, M3-03, FR-406). This is
/// the single canonical definition — every handler (`trace.rs`,
/// `trace_lint.rs`, `trace_update.rs`, `trace_tree.rs`, `docs.rs`) and
/// [`collect_trace_items`] below resolve approval through it, so the rule
/// cannot drift between call sites.
///
/// When `approval` is `Some(_)` it is the sole authority (`status` is ignored
/// entirely, no matter what it holds): `"draft"`/`"review"`/`"approved"`. Only
/// when `approval` is `None` (a pre-M3 item, or one an M3 binary has
/// genuinely never written) does the M2 E12 read-mapping of `status` apply:
/// `"verified"` -> `"approved"`, anything else (`"pending"`, `"skipped"`) ->
/// `"draft"`.
pub fn approval_str(approval: Option<&str>, status: &str) -> &'static str {
    match approval {
        Some("approved") => "approved",
        Some("review") => "review",
        Some("draft") => "draft",
        // Defensive only: `trace_update`'s "set" validation and layer sync
        // both only ever write one of the 3 valid values — an unrecognized
        // string here would only come from hand-edited JSON on disk, treated
        // the same as "no approval value at all" (E12 read-mapping).
        Some(_) | None => {
            if status == "verified" {
                "approved"
            } else {
                "draft"
            }
        }
    }
}

/// Collects every layer item (any `SubItem` with a `stable_id`) across
/// `docs` into [`TraceItemInput`]s, keyed by the item's effective layer
/// (`sub.layer.or(doc.layer)`, wiki/220 §2.3).
pub fn collect_trace_items(docs: &[DocMetadata]) -> Vec<TraceItemInput> {
    let mut out = Vec::new();
    for doc in docs {
        let Some(verification) = &doc.verification else {
            continue;
        };
        // Document order of the doc's items (SPEC-TREE-003's `seq` sibling key).
        let mut seq = 0usize;
        for item in &verification.items {
            for sub in &item.sub_items {
                let Some(stable_id) = &sub.stable_id else {
                    continue;
                };
                seq += 1;
                let waived_axes = sub
                    .waivers
                    .iter()
                    .filter_map(|w| match w.axis.as_str() {
                        "verify" => Some(WaiverAxis::Verify),
                        "refine" => Some(WaiverAxis::Refine),
                        _ => None,
                    })
                    .collect();
                out.push(TraceItemInput {
                    stable_id: stable_id.clone(),
                    doc_id: doc.id.clone(),
                    layer: sub.layer.clone().or_else(|| doc.layer.clone()),
                    refines: sub.refines.clone(),
                    verifies: match &sub.implicit_of {
                        // t-vfix.5: an implicit acceptance item stores no
                        // link; it verifies "AC<n> of its parent", written
                        // as the `PARENT#ACn` sub-reference, which is also
                        // its own id by construction.
                        Some(_) => vec![stable_id.clone()],
                        None => sub.verifies.clone(),
                    },
                    method: sub.method.clone(),
                    has_test_refs: !sub.test_refs.is_empty(),
                    acceptance_labels: sub.acceptance.iter().map(|a| a.label.clone()).collect(),
                    ac_hashes: sub
                        .acceptance
                        .iter()
                        .filter_map(|a| Some((a.label.clone(), a.ac_hash.clone()?)))
                        .collect(),
                    implicit_of: sub.implicit_of.clone(),
                    derived: sub.derived.is_some(),
                    waived_axes,
                    def_hash: sub.def_hash.clone(),
                    body_hash: sub.body_hash.clone(),
                    link_baselines: sub.link_baselines.clone(),
                    needs: sub.needs.clone(),
                    approval: approval_str(sub.approval.as_deref(), &sub.status).to_string(),
                    tree: TreeItemInput {
                        parents: sub.tree_parents.clone(),
                        order: sub.tree_order,
                        order_per_parent: sub.tree_order_per_parent.clone(),
                        kind_decl: sub.tree_kind_decl,
                        condition: sub.tree_condition.clone(),
                        condition_per_parent: sub.tree_condition_per_parent.clone(),
                        doc_path: doc.slug.clone(),
                        seq,
                        dev_stage: sub.dev_stage.clone(),
                    },
                });
            }
        }
    }
    out
}

/// The stable_ids that plan documents define and no other document does
/// ([`TraceInput::plan_item_ids`]). An id that a plan and another document
/// both define stays judged: hiding it would hide the requirement.
pub fn collect_plan_item_ids(docs: &[DocMetadata]) -> HashSet<String> {
    let ids = |of_plans: bool| {
        docs.iter()
            .filter(move |d| (d.doc_type == PLAN_DOC_TYPE) == of_plans)
            .flat_map(|d| d.verification.iter())
            .flat_map(|v| &v.items)
            .flat_map(|i| &i.sub_items)
            .filter_map(|s| s.stable_id.as_deref())
    };
    let elsewhere: HashSet<&str> = ids(false).collect();
    ids(true)
        .filter(|id| !elsewhere.contains(id))
        .map(str::to_string)
        .collect()
}

/// The ids of every document whose frontmatter sets `layer` (wiki/220
/// §2.1) — the "層文書" set the `task_unlinked` gap checks doc-links
/// against.
pub fn collect_layer_doc_ids(docs: &[DocMetadata]) -> std::collections::HashSet<String> {
    docs.iter()
        .filter(|d| d.layer.is_some())
        .map(|d| d.id.clone())
        .collect()
}

/// Task-side requirement links (wiki/220 §2.5, D3 — the task is the
/// authority) and doc links (wiki/220 §2.7's `task_unlinked`), gathered from
/// every task's normalized [`TaskData::links`].
pub fn collect_task_links(tasks: &[TaskData]) -> (Vec<TaskRequirementLink>, Vec<TaskDocLink>) {
    let mut requirement_links = Vec::new();
    let mut doc_links = Vec::new();
    for task in tasks {
        for link in task.links() {
            match link.link_type.as_str() {
                "requirement" => {
                    let Some(stable_id) = link.label else {
                        continue;
                    };
                    // §2.5: role defaults to "implements" when unset (older
                    // links, or a caller that never set it) — the effective
                    // side inference itself is `update_task`'s job
                    // (t360.7); here we only read whatever role is already
                    // stored.
                    let role = match link.role.as_deref() {
                        Some("executes") => TaskLinkRole::Executes,
                        _ => TaskLinkRole::Implements,
                    };
                    requirement_links.push(TaskRequirementLink {
                        task_id: task.id.clone(),
                        stable_id,
                        role,
                        baseline_hash: link.baseline_hash.clone(),
                    });
                }
                "doc" => {
                    doc_links.push(TaskDocLink {
                        task_id: task.id.clone(),
                        doc_id: link.target,
                    });
                }
                _ => {}
            }
        }
    }
    (requirement_links, doc_links)
}

/// `runs/_latest.json`'s per-item latest result (t360.8's [`LatestCache`]),
/// flattened to the `stable_id -> result` map [`TraceInput::runs_latest`]
/// needs.
pub fn collect_runs_latest(cache: &LatestCache) -> HashMap<String, String> {
    cache
        .items
        .iter()
        .map(|(id, latest)| (id.clone(), latest.result.clone()))
        .collect()
}

/// M2 (wiki/260 §3.2/E13, M2-05): `runs/_latest.json`'s per-item
/// `{def_hash, body_hash}` twin, flattened to the `stable_id ->
/// RunResultHashes` map [`TraceInput::runs_latest_hashes`] needs — a
/// separate pass over the same [`LatestCache`] [`collect_runs_latest`]
/// already reads, so a caller that doesn't need `trace_suspect`'s
/// `result`-kind check can skip calling this (kept as its own function
/// rather than folded into `collect_runs_latest`'s return value, which
/// every existing call site destructures as a plain
/// `HashMap<String, String>`).
pub fn collect_runs_latest_hashes(cache: &LatestCache) -> HashMap<String, RunResultHashes> {
    cache
        .items
        .iter()
        .map(|(id, latest)| {
            (
                id.clone(),
                RunResultHashes {
                    def_hash: latest.def_hash.clone(),
                    body_hash: latest.body_hash.clone(),
                },
            )
        })
        .collect()
}

/// M2-03 (wiki/260 §2.1 規則 1): every document's `trace_profile` override,
/// resolved to `{name, layers}` via [`resolve_profile_by_name`] — a document
/// with no override, an empty override, or one that doesn't resolve (unknown
/// name, `extends` cycle) is simply absent here, so its root items fall back
/// to the project default tier (§2.1's "設定エラーは無効化" policy; the
/// warning `resolve_profile_by_name` returns is not re-surfaced by this
/// function — `handlers/trace.rs` already collects the *project-wide*
/// profile/layer warnings via the same underlying calls, M2-01).
pub fn collect_doc_profile_overrides(
    docs: &[DocMetadata],
    trace_config: &TraceConfig,
    registry: &LayerRegistry,
) -> HashMap<String, EffectiveProfile> {
    let mut out = HashMap::new();
    for doc in docs {
        let Some(name) = doc.trace_profile.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let (resolved, _warnings) = resolve_profile_by_name(name, trace_config, registry);
        if let Some(profile) = resolved {
            out.insert(
                doc.id.clone(),
                EffectiveProfile {
                    name: profile.name,
                    layers: profile.layers,
                    default_needs: profile.default_needs,
                },
            );
        }
    }
    out
}

/// M2-03 (wiki/260 §2.1 規則 2/4): the project default profile's own name,
/// when it resolves from a *named* profile (`[trace] profile = "..."`).
/// `None` when the default instead comes from raw `[trace] layers` or
/// auto-detection — both still serve as the project default *layer set*
/// (already carried by `TraceInput::profile_layers`/auto-detection), they
/// just have no profile name to attach to `items[].profile`.
pub fn project_default_profile_name(
    trace_config: &TraceConfig,
    registry: &LayerRegistry,
) -> Option<String> {
    resolve_project_profile(trace_config, registry)
        .0
        .map(|p| p.name)
}

/// Assembles a full [`TraceInput`] from already-loaded documents, tasks, the
/// runs cache, project-wide stable_id ownership (t360.2's
/// `collect_all_stable_ids`), the effective `[trace] layers` config (the only
/// piece a caller can override per-call via the `layers` MCP argument, hence
/// still a separate parameter), the project's [`LayerRegistry`] (built-ins +
/// `[[trace.layer]]`), and the raw `[trace]`/`[trace.profiles.*]` config —
/// this function derives the project default profile's resolved `layers`
/// (wiki/260 §2.1, M2-01) *and* name, plus every document's `trace_profile`
/// override (M2-03 §2.1 規則 1-4 — `resolve_effective_layers`'s
/// tree-inheritance input), from `trace_config`/`registry` itself rather than
/// taking them as separate arguments (`clippy::too_many_arguments`).
/// Takes everything pre-loaded — like [`super::engine`], this does no I/O of
/// its own (wiki/240-performance-design.md §5-5: one graph build per
/// request, from data the caller already loaded once).
pub fn build_trace_input(
    docs: &[DocMetadata],
    tasks: &[TaskData],
    runs_latest: &LatestCache,
    stable_id_owners: HashMap<String, Vec<String>>,
    configured_layers: Vec<String>,
    registry: &LayerRegistry,
    trace_config: &TraceConfig,
) -> TraceInput {
    let items = collect_trace_items(docs);
    let layer_doc_ids = collect_layer_doc_ids(docs);
    let (task_requirement_links, task_doc_links) = collect_task_links(tasks);
    let layer_registry: Vec<RegisteredLayer> = registry.all().to_vec();
    let doc_profile_overrides = collect_doc_profile_overrides(docs, trace_config, registry);
    let (resolved_default_profile, _warnings) = resolve_project_profile(trace_config, registry);
    let profile_layers = resolved_default_profile
        .as_ref()
        .map(|p| p.layers.clone())
        .unwrap_or_default();
    let project_default_needs = resolved_default_profile
        .as_ref()
        .map(|p| p.default_needs.clone())
        .unwrap_or_default();
    let project_default_profile_name = resolved_default_profile.map(|p| p.name);
    TraceInput {
        items,
        task_requirement_links,
        task_doc_links,
        layer_doc_ids,
        runs_latest: collect_runs_latest(runs_latest),
        runs_latest_hashes: collect_runs_latest_hashes(runs_latest),
        runs_latest_verified_hashes: runs_latest
            .items
            .iter()
            .filter(|(_, latest)| !latest.verified_hashes.is_empty())
            .map(|(id, latest)| (id.clone(), latest.verified_hashes.clone()))
            .collect(),
        stable_id_owners,
        configured_layers,
        profile_layers,
        layer_registry,
        doc_profile_overrides,
        project_default_profile_name,
        project_default_needs,
        // Statuses are not part of `TaskData` (they live in the task file's
        // name); the caller that has them fills this in (see
        // `TraceInput::task_status`). Empty = every task counts as started.
        task_status: HashMap::new(),
        // File hashing is I/O, which this module never does; the loader
        // (`load_trace_input_from_docs`) fills it in.
        code_drift_items: Default::default(),
        plan_item_ids: collect_plan_item_ids(docs),
        notice_all_suspects: trace_config.notices_all_suspects(),
        docs: docs
            .iter()
            .map(|d| DocRefInput {
                id: d.id.clone(),
                slug: d.slug.clone(),
                layer: d.layer.clone(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests;
