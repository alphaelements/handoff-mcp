//! M1 trace derivation engine (wiki/220-vmodel-integration-design.md §2.7,
//! t360.9), extended by M2-03 (wiki/260-vmodel-m2-design.md §2.1/§2.2/§3.1)
//! with per-item effective profiles/layers, `derived`/`waive-*` exemptions,
//! horizontal/vertical `partial` (deep coverage), and `X#ACn` acceptance
//! sub-references: a **pure function**, `TraceGraph::build`, over
//! [`TraceInput`]. No file I/O — wiring this into `handoff_trace_report`/
//! `handoff_trace_slice` and the `_trace_report.json` derived file is
//! t360.10/11's (M1) / M2-04's (M2) scope.
//!
//! Builds the graph exactly once (wiki/240-performance-design.md §5-5) and
//! computes every left-side item's `state` via a memoized DP over the
//! `refines` DAG (`TraceGraph::build`'s `Dp` helper) — each item's state is
//! computed at most once regardless of how many ancestors query it, and a
//! `refines` back-edge (cycle) is detected via an in-progress set and
//! reported as a `cycle` gap rather than recursing forever. M2-03 folds the
//! new vertical "deep coverage" classification (wiki/260 §3.1, §11 Q7) into
//! this *same* traversal (the spec's "メモ化 DP の同じ走査で求める") rather
//! than adding a second recursive pass.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::storage::docs::layer::{LayerSide, RegisteredLayer};

use super::suspect;
use super::tree::{
    compute_subtrees, LeafExclusion, Subtree, TreeGap, TreeIndex, TreeKind, TreeNodeFacts,
    TreeRollup, TreeTotals,
};
use super::types::{
    CoverageStatus, Gap, GapKind, InUseLayers, ItemState, LayersSource, Suspect, TaskLinkRole,
    TraceInput, TraceItemInput, UnbackedReference, UnbaselinedCounts, UnbaselinedLink,
    UnbaselinedTask, WaiverAxis,
};

/// An item resolved against the project's [`LayerRegistry`](crate::storage::docs::layer::LayerRegistry)
/// (built-ins + `[[trace.layer]]` custom declarations, wiki/260 §2.1,
/// M2-01) — `side`/`level` are `None` when the item has no layer, or a
/// layer id the registry doesn't recognize (wiki/220 §2.1: "層なし").
#[derive(Debug, Clone)]
struct ResolvedItem {
    doc_id: String,
    layer: Option<String>,
    side: Option<LayerSide>,
    level: Option<u8>,
    refines: Vec<String>,
    verifies: Vec<String>,
    /// Left-side item with a `method` or `test_refs` attribute — verifies
    /// itself via its own run result (wiki/220 §2.7's inline verification).
    is_inline: bool,
    /// M2 §2.2/§2.3: this item's declared acceptance-criteria labels (empty
    /// = no acceptance block, horizontal stays the M1 binary classification).
    acceptance_labels: Vec<String>,
    /// M2 §2.2/§3.1: `- derived:` present — suppresses `orphan`.
    derived: bool,
    /// M2 §2.2/§3.1: `- waive-verify:` present — exempts horizontal.
    waived_verify: bool,
    /// M2 §2.2/§3.1: `- waive-refine:` present — exempts vertical.
    waived_refine: bool,
    /// M3 (wiki/270-vmodel-m3-design.md §2.1, FR-202): `SubItem.needs`'s raw
    /// 3-state value, carried through unresolved — [`TraceGraph::build`]
    /// resolves it against `TraceInput::project_default_needs` into this
    /// item's *effective* required-layer set once, in
    /// [`resolve_effective_needs`].
    needs: Option<Vec<String>>,
}

impl ResolvedItem {
    fn resolve(raw: &TraceItemInput, registry: &[RegisteredLayer]) -> Self {
        let def = raw
            .layer
            .as_deref()
            .and_then(|l| registry.iter().find(|r| r.id == l));
        let side = def.map(|d| d.side);
        let is_inline =
            side == Some(LayerSide::Left) && (raw.method.is_some() || raw.has_test_refs);
        let waived_verify = raw.waived_axes.contains(&WaiverAxis::Verify);
        let waived_refine = raw.waived_axes.contains(&WaiverAxis::Refine);
        Self {
            doc_id: raw.doc_id.clone(),
            layer: raw.layer.clone(),
            side,
            level: def.map(|d| d.level),
            refines: raw.refines.clone(),
            verifies: raw.verifies.clone(),
            is_inline,
            acceptance_labels: raw.acceptance_labels.clone(),
            derived: raw.derived,
            waived_verify,
            waived_refine,
            needs: raw.needs.clone(),
        }
    }
}

/// Splits a `verifies` entry into its edge target and, when present, the
/// acceptance-criteria sub-reference (wiki/260 §2.2: `"REQ-003#AC2"` links
/// to `REQ-003` for edge-legitimacy purposes; the `#AC2` suffix only narrows
/// which acceptance criterion this verifier counts as covering, §3.1).
fn split_ac_ref(raw: &str) -> (&str, Option<&str>) {
    match raw.split_once('#') {
        Some((base, ac)) if !ac.is_empty() => (base, Some(ac)),
        _ => (raw, None),
    }
}

/// Result of one MCP-request's worth of trace derivation — built once
/// (wiki/240 §5-5), then queried by report/slice callers.
pub struct TraceGraph {
    items: HashMap<String, ResolvedItem>,
    in_use_layers: InUseLayers,
    in_use: HashSet<String>,
    states: HashMap<String, ItemState>,
    coverage: HashMap<String, super::types::LayerCoverage>,
    gaps: Vec<Gap>,
    /// child (refines source) -> valid parent ids (upward).
    refines_parents: HashMap<String, Vec<String>>,
    /// parent (refines target) -> valid child ids (downward, i.e. "items
    /// that legitimately refine this one").
    refines_children: HashMap<String, Vec<String>>,
    /// verifier -> valid left-side targets it verifies (base ids, deduped —
    /// an `X#ACn` sub-reference resolves to the same base target as a plain
    /// `X` reference here; AC-level detail lives in `verified_by_ac` only).
    verifies_targets: HashMap<String, Vec<String>>,
    /// left-side target -> valid verifiers (base ids, deduped).
    verified_by: HashMap<String, Vec<String>>,
    /// M2 §2.1: per-item effective profile names (sorted, deduped) reached
    /// by walking this item's `refines`/`verifies` chain up to its tree
    /// root(s) (§2.1 規則 1, M2-03) — `items[].profile`.
    effective_profile_names: HashMap<String, Vec<String>>,
    /// M2 §3.1: per-item final horizontal/vertical classification (left-side,
    /// in-scope items only) — `items[].coverage`.
    item_horizontal: HashMap<String, CoverageStatus>,
    item_vertical: HashMap<String, CoverageStatus>,
    /// M2 §3.2 (M2-05): see [`super::suspect::compute`].
    suspects: Vec<Suspect>,
    unbaselined: UnbaselinedCounts,
    unbaselined_links: Vec<UnbaselinedLink>,
    unbaselined_tasks: Vec<UnbaselinedTask>,
    reverify: HashSet<String>,
    /// See [`super::suspect::SuspectDerivation::unbacked`].
    unbacked: Vec<UnbackedReference>,
    /// See [`super::suspect::SuspectDerivation::outdated`].
    outdated_marks: HashSet<String>,
    /// See [`TraceInput::notice_all_suspects`].
    notice_all_suspects: bool,
    /// Every item's own run result, resolved independently of aggregation
    /// (wiki/260 §3.4, M2-07 rework): `tasks[].blockers` for an `implements`
    /// link needs the *own* run of an inline-verified left item (its result
    /// never appears in `verified_by`, which only holds other items'
    /// `verifies` edges onto it) — same `own_run_state` semantics as a
    /// right-side verifier (a missing result resolves to `NotRun`; only a
    /// `skipped` result is absent here, deliberately contributing nothing).
    own_states: HashMap<String, ItemState>,
    /// M2 §2.1 規則 3: items within their own effective scope (in-use layer
    /// reached by their profile tree) — the same set [`Dp::in_scope`] uses to
    /// decide whether a verifier/`refines` child may contribute to the
    /// state/vertical DP. Exposed via [`Self::in_scope`] so other
    /// post-processing passes over this graph (`tasks[].blockers`'s
    /// `implements` branch, wiki/260 §3.4, t360.20.31) can apply the exact
    /// same filter instead of re-deriving a parallel notion of scope.
    in_scope_items: HashSet<String>,
    /// M3 (wiki/270-vmodel-m3-design.md §2.1/§3.1, FR-202): per left-side,
    /// in-scope item, its effective `needs` set — `None` means "no
    /// requirement set at all" (an authored `Some(vec![])`, i.e. explicit
    /// "no coverage required": present in this map with an empty
    /// `HashSet`, not absent — see [`resolve_effective_needs`]'s doc
    /// comment for the full 3-state -> 2-state collapse). An id *absent*
    /// from this map means "not gated" (every verifier/child counts,
    /// §3.1's pre-M3 behavior) — the common case for a project that never
    /// authors `needs` and has no `default_needs` configured.
    effective_needs: HashMap<String, HashSet<String>>,
    /// M3 (wiki/270-vmodel-m3-design.md §3.1, `unwanted_coverage` lint): for
    /// every left-side, in-scope, needs-gated item, the ids of verifiers
    /// whose own layer is *not* in that item's `effective_needs` set — the
    /// `trace_lint` rule's exact finding set, precomputed here (same
    /// "derive once during graph build, let `lint.rs` just read it" pattern
    /// as `suspects`).
    unwanted_coverage: Vec<(String, String)>,
    /// Requirement tree (wiki/300-requirement-tree-design.md, SPEC-TREE-003):
    /// the decomposition DAG built from every item's `parent` declarations.
    /// Independent of `refines_*`/`verifies_*` above.
    tree: TreeIndex,
    /// SPEC-TREE-006: per-node sub-tree roll-up and the de-duplicated totals.
    rollup: TreeRollup,
    /// SPEC-TREE-014: in-scope composites / decisions with children that carry
    /// their own acceptance criteria, inline `method`/`test` or verifier
    /// (`CompositeInfo::integrated`).
    integrated_composites: HashSet<String>,
}

fn own_run_state(runs_latest: &HashMap<String, String>, id: &str) -> Option<ItemState> {
    match runs_latest.get(id).map(String::as_str) {
        Some("pass") => Some(ItemState::Passing),
        Some("fail") => Some(ItemState::Failing),
        Some("blocked") => Some(ItemState::Blocked),
        Some("not_run") | None => Some(ItemState::NotRun),
        // skipped results are excluded from aggregation (wiki/220 §2.7);
        // this returns `None` (no element contributed) rather than
        // defaulting to `NotRun` here — callers with no other possible
        // element (a bare right-side verifier) fold that back to `NotRun`
        // themselves ("他に要素がなければ not_run").
        Some("skipped") => None,
        // Any other string is a caller/data bug (`is_valid_result` should
        // have rejected it before it ever reached `runs/_latest.json`) —
        // `not_run` is the safe, non-panicking fallback: it neither hides a
        // pass/fail nor claims coverage that was never demonstrated.
        Some(_) => Some(ItemState::NotRun),
    }
}

/// A right-side (or inline-left) verifier's own displayed state — always
/// resolves to a concrete state since a verifier has no other element to
/// fall back on ("他に要素がなければ not_run").
fn verifier_state(runs_latest: &HashMap<String, String>, id: &str) -> ItemState {
    own_run_state(runs_latest, id).unwrap_or(ItemState::NotRun)
}

impl TraceGraph {
    pub fn build(input: &TraceInput) -> Self {
        let items = resolve_items(&input.items, &input.layer_registry);
        let in_use = resolve_in_use_layers(input, &items);
        let in_use_set: HashSet<String> = in_use.layers.iter().cloned().collect();

        let mut gaps = Vec::new();
        let (refines_parents, refines_children) = build_refines_edges(&items, &mut gaps);
        let (verifies_targets, verified_by, verified_by_ac) =
            build_verifies_edges(&items, &mut gaps);

        let (task_implements, task_implements_pending) =
            task_implements_sets(&input.task_requirement_links, &input.task_status);

        // Requirement tree (SPEC-TREE-003): the decomposition DAG over the
        // items' `parent` declarations — a relation of its own, never mixed
        // into the refines/verifies edges built above.
        let mut seen_ids: HashSet<&str> = HashSet::new();
        let unique_items: Vec<&TraceItemInput> = input
            .items
            .iter()
            .filter(|it| seen_ids.insert(it.stable_id.as_str()))
            .collect();
        let tree = TreeIndex::build(&unique_items);

        // M2-03 (wiki/260 §2.1 規則 1-4): per-item effective profile set and
        // the union of those profiles' layers — replaces the M1 single
        // global `in_use` set for every scope/coverage decision below. With
        // no `doc_profile_overrides` at all this reduces to exactly the
        // project-wide `in_use_set` for every item (full M1 backward
        // compatibility).
        let (effective_layers, effective_profile_names) =
            resolve_effective_layers(input, &items, &refines_parents, &verifies_targets, &in_use);
        let in_scope_items: HashSet<String> = items
            .iter()
            .filter(|(id, it)| {
                it.layer
                    .as_deref()
                    .is_some_and(|l| it.side.is_some() && effective_layers[*id].contains(l))
            })
            .map(|(id, _)| id.clone())
            .collect();
        let deeper_layer_in_use: HashMap<String, bool> = items
            .iter()
            .filter(|(_, it)| it.side == Some(LayerSide::Left))
            .map(|(id, it)| {
                let level = it.level.unwrap_or(0);
                let has_deeper = input.layer_registry.iter().any(|l| {
                    l.side == LayerSide::Left
                        && l.level > level
                        && effective_layers[id].contains(l.id.as_str())
                });
                (id.clone(), has_deeper)
            })
            .collect();

        let mut states: HashMap<String, ItemState> = HashMap::new();
        // Right-side items are leaves: resolve directly, no recursion.
        for (id, item) in &items {
            if item.side == Some(LayerSide::Right) {
                states.insert(id.clone(), verifier_state(&input.runs_latest, id));
            }
        }

        // M3 (wiki/270-vmodel-m3-design.md §2.1/§3.1, FR-202).
        let effective_needs =
            resolve_effective_needs(&items, &in_scope_items, &input.project_default_needs);

        let (mut horizontal, unwanted_coverage) = precompute_horizontal_coverage(
            &items,
            &in_scope_items,
            &effective_layers,
            &verified_by_ac,
            &input.layer_registry,
            &effective_needs,
        );
        // SPEC-TREE-005: a composite without its own acceptance criteria /
        // verifier takes its horizontal coverage from the leaves below it.
        let composites = aggregate_composite_horizontal(
            &tree,
            &items,
            &in_scope_items,
            &verified_by_ac,
            &mut horizontal,
        );

        let mut vertical: HashMap<String, CoverageStatus> = HashMap::new();
        let mut vertical_flags: HashMap<String, CoverageFlags> = HashMap::new();
        let mut dp = Dp {
            items: &items,
            refines_children: &refines_children,
            verified_by: &verified_by,
            runs_latest: &input.runs_latest,
            horizontal: &horizontal,
            in_scope_items: &in_scope_items,
            task_implements: &task_implements,
            task_implements_pending: &task_implements_pending,
            deeper_layer_in_use: &deeper_layer_in_use,
            effective_needs: &effective_needs,
            tree: &tree,
            integrated: &composites.integrated,
            vertical_flags: &mut vertical_flags,
            memo: &mut states,
            vertical: &mut vertical,
            in_progress: HashSet::new(),
            reported_cycles: HashSet::new(),
            gaps: &mut gaps,
            #[cfg(test)]
            memo_misses: 0,
        };
        let mut left_ids: Vec<String> = items
            .iter()
            .filter(|(_, it)| it.side == Some(LayerSide::Left))
            .map(|(id, _)| id.clone())
            .collect();
        // Deepest layer first, and within a layer the tree's leaves before
        // their parents: by the time a composite is resolved every item it
        // aggregates (its tree children, its refines children) is already
        // memoized, so neither relation is walked recursively here beyond a
        // single step (a thousand-deep decomposition must not overflow).
        let tree_rank: HashMap<&str, usize> = tree
            .children_first()
            .iter()
            .enumerate()
            .map(|(rank, id)| (id.as_str(), rank))
            .collect();
        left_ids.sort_by(|a, b| {
            let level = |id: &String| items[id].level.unwrap_or(0);
            let rank = |id: &String| tree_rank.get(id.as_str()).copied().unwrap_or(0);
            level(b)
                .cmp(&level(a))
                .then_with(|| rank(a).cmp(&rank(b)))
                .then_with(|| a.cmp(b))
        });
        for id in &left_ids {
            dp.resolve(id);
        }
        resolve_right_side_composite_states(
            &tree,
            &items,
            &in_scope_items,
            &input.runs_latest,
            &mut states,
        );

        let coverage_status: HashMap<String, (CoverageStatus, CoverageStatus)> = left_ids
            .iter()
            .filter_map(|id| match (horizontal.get(id), vertical.get(id)) {
                (Some(h), Some(v)) => Some((id.clone(), (*h, *v))),
                _ => None,
            })
            .collect();

        // Items of plan documents stay in the graph (states, tree, links)
        // but are planned work: they are asked for no verification or
        // refinement and count in no coverage.
        let judged_items: HashSet<String> = in_scope_items
            .difference(&input.plan_item_ids)
            .cloned()
            .collect();

        push_unverified_unrefined_orphan_gaps(
            &items,
            &judged_items,
            &coverage_status,
            &effective_layers,
            &input.layer_registry,
            &tree,
            &composites,
            &mut gaps,
        );
        push_duplicate_id_gaps(&input.stable_id_owners, &items, &mut gaps);
        push_task_unlinked_gaps(input, &items, &mut gaps);

        gaps.sort_by(|a, b| {
            (
                a.kind as u8,
                a.item.as_deref().unwrap_or(""),
                a.detail.as_str(),
            )
                .cmp(&(
                    b.kind as u8,
                    b.item.as_deref().unwrap_or(""),
                    b.detail.as_str(),
                ))
        });

        let mut coverage =
            aggregate_layer_coverage(&items, &judged_items, &coverage_status, &states);

        // M2 §3.2 (M2-05): suspects are derived "グラフ構築のついでに" from
        // the same per-request data — folded into the per-layer aggregate
        // (`coverage[layer].suspect`) right after it, keeping
        // `aggregate_layer_coverage` itself unaware of suspects (it's the
        // one function every existing M1/M2-03 test already exercises in
        // isolation).
        let suspect_derivation = suspect::compute(input, &states);
        let judged_suspects: Vec<Suspect> = suspect_derivation
            .suspects
            .iter()
            .filter(|s| !input.plan_item_ids.contains(&s.item))
            .cloned()
            .collect();
        aggregate_suspect_counts(&items, &judged_suspects, &mut coverage);

        let own_states: HashMap<String, ItemState> = items
            .keys()
            .filter_map(|id| own_run_state(&input.runs_latest, id).map(|state| (id.clone(), state)))
            .collect();

        // SPEC-TREE-006: roll the leaves up the decomposition DAG.
        let rollup = compute_subtrees(
            &tree,
            &tree_node_facts(
                &unique_items,
                &tree,
                &states,
                &horizontal,
                &in_scope_items,
                &suspect_derivation.suspects,
                &input.task_requirement_links,
            ),
        );

        Self {
            items,
            in_use_layers: in_use,
            in_use: in_use_set,
            states,
            coverage,
            gaps,
            refines_parents,
            refines_children,
            verifies_targets,
            verified_by,
            effective_profile_names,
            item_horizontal: horizontal,
            item_vertical: vertical,
            suspects: suspect_derivation.suspects,
            unbaselined: suspect_derivation.unbaselined,
            unbaselined_links: suspect_derivation.unbaselined_links,
            unbaselined_tasks: suspect_derivation.unbaselined_tasks,
            reverify: suspect_derivation.reverify,
            unbacked: suspect_derivation.unbacked,
            outdated_marks: suspect_derivation.outdated,
            notice_all_suspects: input.notice_all_suspects,
            own_states,
            in_scope_items,
            effective_needs,
            unwanted_coverage,
            tree,
            rollup,
            integrated_composites: composites.integrated,
        }
    }

    pub fn in_use_layers(&self) -> &InUseLayers {
        &self.in_use_layers
    }

    pub fn is_layer_in_use(&self, layer_id: &str) -> bool {
        self.in_use.contains(layer_id)
    }

    pub fn has_item(&self, stable_id: &str) -> bool {
        self.items.contains_key(stable_id)
    }

    /// Which side of the V-model `stable_id`'s layer is on; `None` for an
    /// unknown item or one without a recognized layer.
    pub fn item_side(&self, stable_id: &str) -> Option<LayerSide> {
        self.items.get(stable_id).and_then(|it| it.side)
    }

    pub fn state(&self, stable_id: &str) -> Option<ItemState> {
        self.states.get(stable_id).copied()
    }

    /// wiki/220 §2.7: a left-side item with a `method` or `test_refs`
    /// attribute verifies itself via its own run result. `tasks[].blockers`
    /// (wiki/260 §3.4, M2-07 rework) needs this predicate to know when an
    /// `implements`-linked item's own run (not just its verifiers') must be
    /// folded into the tally.
    pub fn is_inline(&self, stable_id: &str) -> bool {
        self.items.get(stable_id).is_some_and(|it| it.is_inline)
    }

    /// This item's own run result, resolved independently of the aggregated
    /// [`Self::state`] (wiki/260 §3.4, M2-07 rework) — `NotRun` when there
    /// is no result; `None` only when the latest result is `skipped`
    /// (contributes nothing, same semantics as `own_run_state`).
    pub fn own_state(&self, stable_id: &str) -> Option<ItemState> {
        self.own_states.get(stable_id).copied()
    }

    /// M2 §2.1 規則 3: is `stable_id` within its own effective scope (the
    /// in-use layer set reached by its profile tree)? The same predicate
    /// [`Dp::in_scope`] applies to a verifier/`refines` child before letting
    /// it contribute to the state/vertical DP — `tasks[].blockers`'s
    /// `implements` branch (wiki/260 §3.4, t360.20.31) uses this to apply
    /// the identical filter to `verified_by(item)` instead of treating every
    /// declared verifier as a blocker regardless of whether its layer is
    /// actually in use.
    pub fn in_scope(&self, stable_id: &str) -> bool {
        self.in_scope_items.contains(stable_id)
    }

    pub fn coverage(&self) -> &HashMap<String, super::types::LayerCoverage> {
        &self.coverage
    }

    pub fn gaps(&self) -> &[Gap] {
        &self.gaps
    }

    pub fn gap_counts(&self) -> HashMap<GapKind, usize> {
        let mut counts = HashMap::new();
        for gap in &self.gaps {
            *counts.entry(gap.kind).or_insert(0) += 1;
        }
        counts
    }

    pub fn refines_parents(&self, stable_id: &str) -> &[String] {
        self.refines_parents
            .get(stable_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn refines_children(&self, stable_id: &str) -> &[String] {
        self.refines_children
            .get(stable_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn verifies_targets(&self, stable_id: &str) -> &[String] {
        self.verifies_targets
            .get(stable_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn verified_by(&self, stable_id: &str) -> &[String] {
        self.verified_by
            .get(stable_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// M2 §2.1 規則 4: the sorted, deduped effective profile names reached
    /// by this item's tree (`items[].profile`) — empty when no named
    /// profile applies anywhere in its reachable root set (project default
    /// via raw `[trace] layers`/auto-detection, or the item has no layer).
    pub fn item_profile(&self, stable_id: &str) -> &[String] {
        self.effective_profile_names
            .get(stable_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// M2 §3.1: this item's final horizontal classification — `None` for a
    /// right-side/layerless item, or a left-side item that is itself out of
    /// its own effective scope.
    pub fn item_horizontal(&self, stable_id: &str) -> Option<CoverageStatus> {
        self.item_horizontal.get(stable_id).copied()
    }

    /// M2 §3.1: this item's final vertical ("deep coverage") classification
    /// — same availability rule as [`Self::item_horizontal`].
    pub fn item_vertical(&self, stable_id: &str) -> Option<CoverageStatus> {
        self.item_vertical.get(stable_id).copied()
    }

    /// M3 (wiki/270-vmodel-m3-design.md §2.1/§3.1, FR-202): this item's
    /// effective `needs` set, if gated at all — `None` means "not gated"
    /// (see [`resolve_effective_needs`]'s doc comment for the full 3-state
    /// resolution this collapses).
    pub fn item_effective_needs(&self, stable_id: &str) -> Option<&HashSet<String>> {
        self.effective_needs.get(stable_id)
    }

    /// M3 (`unwanted_coverage` lint, wiki/270 §3.1): `(item, verifier)` pairs
    /// where `verifier`'s own layer is not in `item`'s `effective_needs` set
    /// — precomputed once during [`Self::build`] (same pattern as
    /// `suspects`).
    pub fn unwanted_coverage(&self) -> &[(String, String)] {
        &self.unwanted_coverage
    }

    /// M2 §3.2/§4.1 (M2-05): every suspect this graph found, sorted
    /// deterministically (kind, item, upstream/task — see
    /// `suspect::suspect_sort_key`).
    pub fn suspects(&self) -> &[Suspect] {
        &self.suspects
    }

    /// M2 §3.2/§7 (M2-05): counts of `refines`/`verifies` references and
    /// task requirement links that have no baseline hash yet — never
    /// suspects themselves (§7: never silently backfilled).
    pub fn unbaselined_counts(&self) -> UnbaselinedCounts {
        self.unbaselined
    }

    /// M2 §4.1's `trace_suspect(action="baseline")` input: every unbaselined
    /// `refines`/`verifies` reference, with its current hash when
    /// resolvable (`None` = can't determine yet, not written).
    pub fn unbaselined_links(&self) -> &[UnbaselinedLink] {
        &self.unbaselined_links
    }

    /// M2 §4.1's `trace_suspect(action="baseline")` input: every unbaselined
    /// task requirement link, with the linked item's current `def_hash` when
    /// resolvable.
    pub fn unbaselined_tasks(&self) -> &[UnbaselinedTask] {
        &self.unbaselined_tasks
    }

    /// M2 §3.2 (FR-402): stable_ids of `Passing` verification items that
    /// need re-verification (their own `result` is suspect, or one of their
    /// `verifies` links is suspect). Does not affect `state` (§11 Q1).
    pub fn reverify_items(&self) -> &HashSet<String> {
        &self.reverify
    }

    /// Whether `suspect` is one to tell the user about unasked (SPEC-SUS-002).
    pub fn is_noticed(&self, suspect: &Suspect) -> bool {
        suspect.actionable || self.notice_all_suspects
    }

    /// Whether to ask for `id` to be verified again: it is one of
    /// [`Self::reverify_items`], and no later pass has answered that.
    pub fn needs_reverification(&self, id: &str) -> bool {
        if self.notice_all_suspects {
            self.reverify.contains(id)
        } else {
            self.outdated_marks.contains(id)
        }
    }

    /// See [`super::suspect::SuspectDerivation::unbacked`].
    pub fn unbacked_references(&self) -> &[UnbackedReference] {
        &self.unbacked
    }

    /// The `passing` items whose pass rests on an outdated result
    /// (SPEC-VFY-017): an item of [`Self::reverify_items`] whose mark no
    /// later pass has answered ([`super::suspect::SuspectDerivation::outdated`])
    /// is found by following, within scope, what their state is computed from
    /// — their verifiers, their own run, their refining children and, for a
    /// composite, its tree children. `state` itself stays unchanged.
    ///
    /// Walked from the marked items upward, so every item is visited once
    /// whatever the depth, and a cycle ends at an item already seen.
    pub fn passing_on_outdated_results(&self) -> HashSet<&str> {
        let mut resting: HashSet<&str> = HashSet::new();
        let mut pending: Vec<&str> = Vec::new();
        for marked in &self.outdated_marks {
            if resting.insert(marked) {
                pending.push(marked);
            }
            // A verifier counts for its target with its own run only, so
            // only its own mark reaches the target.
            if self.in_scope(marked) {
                for target in self.verifies_targets(marked) {
                    if resting.insert(target) {
                        pending.push(target);
                    }
                }
            }
        }
        while let Some(child) = pending.pop() {
            if !self.in_scope(child) {
                continue;
            }
            // Only a right-side group or an in-scope composite is judged
            // from its tree children.
            let composites = self.tree.parents(child).iter().filter(|parent| {
                self.item_side(parent) == Some(LayerSide::Right) || self.in_scope(parent)
            });
            for parent in self.refines_parents(child).iter().chain(composites) {
                if resting.insert(parent) {
                    pending.push(parent);
                }
            }
        }
        resting.retain(|id| self.state(id) == Some(ItemState::Passing));
        resting
    }

    /// The decomposition DAG (SPEC-TREE-003): `parents_of` / `children_of` /
    /// `roots_by_layer`, in the stable sibling order.
    pub fn tree(&self) -> &TreeIndex {
        &self.tree
    }

    /// `leaf` | `composite` | `decision` (SPEC-TREE-004); `None` for an item
    /// without a layer, which takes no part in the tree.
    pub fn tree_kind(&self, stable_id: &str) -> Option<TreeKind> {
        self.tree.kind(stable_id)
    }

    /// Tree-structure findings — dangling / cross-layer / cyclic / self
    /// parents and conflicting or empty `kind` declarations. Kept apart from
    /// [`Self::gaps`], whose content is unchanged by the requirement tree.
    pub fn tree_gaps(&self) -> &[TreeGap] {
        self.tree.gaps()
    }

    /// SPEC-TREE-014: `true` for a composite (an item with decomposition
    /// children, or a `group`) or a `decision` with children that has **no**
    /// integrated acceptance criteria / verifier of its own — its state is
    /// just the aggregate of the leaves below it, so work (tasks, scaffolds,
    /// next actions) belongs on those leaves, and its done-guard blockers are
    /// the leaves' blockers. `false` for a leaf, for a composite/decision that
    /// carries its own integrated acceptance, and for unknown ids.
    pub fn is_unintegrated_composite(&self, stable_id: &str) -> bool {
        self.tree.is_branch(stable_id) && !self.integrated_composites.contains(stable_id)
    }

    /// The sub-tree roll-up of `stable_id` (SPEC-TREE-006).
    pub fn subtree(&self, stable_id: &str) -> Option<&Subtree> {
        self.rollup.subtrees.get(stable_id)
    }

    /// The de-duplicated project-wide roll-up (SPEC-TREE-006's `totals`).
    pub fn tree_totals(&self) -> &TreeTotals {
        &self.rollup.totals
    }
}

fn resolve_items(
    raw: &[TraceItemInput],
    registry: &[RegisteredLayer],
) -> HashMap<String, ResolvedItem> {
    let mut items = HashMap::with_capacity(raw.len());
    for item in raw {
        // First occurrence wins (wiki/220 §4.2's collision reporting is a
        // separate, project-wide concern fed via `stable_id_owners` — see
        // `push_duplicate_id_gaps`; the graph itself just needs one
        // definition per id to reason about).
        items
            .entry(item.stable_id.clone())
            .or_insert_with(|| ResolvedItem::resolve(item, registry));
    }
    items
}

/// Resolves the "使用中の層" set per wiki/260 §2.1's priority order
/// (`[trace] layers` explicit ＞ project default profile's `layers` ＞ auto
/// from `items`, M2-01). This project-wide tier is also the fallback profile
/// every root without its own document override resolves to (M2-03's
/// `resolve_effective_layers`, §2.1 規則 1-2).
fn resolve_in_use_layers(input: &TraceInput, items: &HashMap<String, ResolvedItem>) -> InUseLayers {
    if !input.configured_layers.is_empty() {
        let mut seen = HashSet::new();
        let layers = input
            .configured_layers
            .iter()
            .filter(|l| seen.insert((*l).clone()))
            .cloned()
            .collect();
        return InUseLayers {
            layers,
            source: LayersSource::Config,
        };
    }
    if !input.profile_layers.is_empty() {
        let mut seen = HashSet::new();
        let layers = input
            .profile_layers
            .iter()
            .filter(|l| seen.insert((*l).clone()))
            .cloned()
            .collect();
        return InUseLayers {
            layers,
            source: LayersSource::Profile,
        };
    }
    let present: HashSet<&str> = items
        .values()
        .filter_map(|it| it.layer.as_deref())
        .collect();
    let layers = input
        .layer_registry
        .iter()
        .filter(|l| present.contains(l.id.as_str()))
        .map(|l| l.id.clone())
        .collect();
    InUseLayers {
        layers,
        source: LayersSource::Auto,
    }
}

/// One document-rooted profile as consumed by the per-item tree walk below —
/// `name: None` is the (possibly unnamed) project default tier.
#[derive(Clone)]
struct RootProfile {
    name: Option<String>,
    layers: HashSet<String>,
}

/// M2-03 (wiki/260 §2.1 規則 1-4, §11 Q6: "リンクでたどれる要件ツリー"):
/// for every item, walks `refines` upward (a right-side/verifier item
/// instead walks its `verifies` targets, per 規則 1's parenthetical) until it
/// reaches root(s) with no further parent, collects each root's own document
/// profile (its `trace_profile` override, else the project default tier),
/// and unions the reached profiles' `layers` (規則 2: "厳しい側に倒す") —
/// this item's "実効使用層". Also returns the sorted, deduped set of *named*
/// profiles reached (`items[].profile`, 規則 4).
///
/// With `input.doc_profile_overrides` empty (no project uses `trace_profile`
/// yet), every item's only reachable root profile is the project default, so
/// this reduces to exactly `project_default.layers` for every item — full M1
/// backward compatibility.
fn resolve_effective_layers(
    input: &TraceInput,
    items: &HashMap<String, ResolvedItem>,
    refines_parents: &HashMap<String, Vec<String>>,
    verifies_targets: &HashMap<String, Vec<String>>,
    project_default: &InUseLayers,
) -> (
    HashMap<String, HashSet<String>>,
    HashMap<String, Vec<String>>,
) {
    let default_profile = RootProfile {
        name: input.project_default_profile_name.clone(),
        layers: project_default.layers.iter().cloned().collect(),
    };

    let mut roots_memo: HashMap<String, HashSet<String>> = HashMap::new();
    let mut ids: Vec<String> = items.keys().cloned().collect();
    ids.sort();
    for id in &ids {
        let mut in_progress = HashSet::new();
        compute_roots(
            id,
            items,
            refines_parents,
            verifies_targets,
            &mut roots_memo,
            &mut in_progress,
        );
    }

    let mut effective_layers = HashMap::with_capacity(items.len());
    let mut effective_profile_names = HashMap::with_capacity(items.len());
    for id in &ids {
        let item = &items[id];
        if item.side.is_none() {
            continue;
        }
        let roots = roots_memo.get(id).cloned().unwrap_or_default();
        let mut layers: HashSet<String> = HashSet::new();
        let mut names: Vec<String> = Vec::new();
        let mut seen_profiles: HashSet<Option<String>> = HashSet::new();
        for root in &roots {
            let Some(root_item) = items.get(root) else {
                continue;
            };
            let profile = input
                .doc_profile_overrides
                .get(&root_item.doc_id)
                .map(|p| RootProfile {
                    name: Some(p.name.clone()),
                    layers: p.layers.iter().cloned().collect(),
                })
                .unwrap_or_else(|| default_profile.clone());
            if seen_profiles.insert(profile.name.clone()) {
                layers.extend(profile.layers.iter().cloned());
                if let Some(name) = &profile.name {
                    names.push(name.clone());
                }
            }
        }
        if roots.is_empty() {
            // Defensive fallback (should not happen — every item is at
            // minimum its own root): never silently exclude an item from
            // every layer.
            layers = default_profile.layers.clone();
        }
        names.sort();
        names.dedup();
        effective_layers.insert(id.clone(), layers);
        effective_profile_names.insert(id.clone(), names);
    }
    (effective_layers, effective_profile_names)
}

/// Cycle-safe, memoized root-finder for [`resolve_effective_layers`]: a
/// left-side item's root set is its `refines` parents' root sets (or itself,
/// if it has none); a right-side item's root set is its `verifies` targets'
/// root sets (or itself, if it has none) — 規則 1's "検証項目は verifies 先
/// の項目の集合を使う". A `refines`/`verifies` cycle (already reported as a
/// `cycle` gap elsewhere) simply contributes nothing further through the
/// back-edge, mirroring the state DP's own cycle handling.
fn compute_roots(
    id: &str,
    items: &HashMap<String, ResolvedItem>,
    refines_parents: &HashMap<String, Vec<String>>,
    verifies_targets: &HashMap<String, Vec<String>>,
    memo: &mut HashMap<String, HashSet<String>>,
    in_progress: &mut HashSet<String>,
) -> HashSet<String> {
    if let Some(cached) = memo.get(id) {
        return cached.clone();
    }
    if !in_progress.insert(id.to_string()) {
        return HashSet::new();
    }
    let result = match items.get(id).map(|it| it.side) {
        Some(Some(LayerSide::Left)) => match refines_parents.get(id) {
            Some(parents) if !parents.is_empty() => {
                let mut acc = HashSet::new();
                for parent in parents {
                    acc.extend(compute_roots(
                        parent,
                        items,
                        refines_parents,
                        verifies_targets,
                        memo,
                        in_progress,
                    ));
                }
                acc
            }
            _ => std::iter::once(id.to_string()).collect(),
        },
        Some(Some(LayerSide::Right)) => match verifies_targets.get(id) {
            Some(targets) if !targets.is_empty() => {
                let mut acc = HashSet::new();
                for target in targets {
                    acc.extend(compute_roots(
                        target,
                        items,
                        refines_parents,
                        verifies_targets,
                        memo,
                        in_progress,
                    ));
                }
                acc
            }
            _ => std::iter::once(id.to_string()).collect(),
        },
        _ => HashSet::new(),
    };
    in_progress.remove(id);
    memo.insert(id.to_string(), result.clone());
    result
}

/// A `refines` edge is legitimate iff both ends are left-side items and the
/// source is strictly deeper (higher `level`) than the target (wiki/220
/// §2.7: "refines: 左側項目 → より上位（level が小さい）の左側項目").
fn refines_edge_valid(child: &ResolvedItem, parent: &ResolvedItem) -> bool {
    child.side == Some(LayerSide::Left)
        && parent.side == Some(LayerSide::Left)
        && matches!((child.level, parent.level), (Some(c), Some(p)) if c > p)
}

/// A `verifies` edge is legitimate iff the source is right-side, the target
/// is left-side, and the verifier's level is at least the target's (wiki/220
/// §2.7: "verifies: 右側項目 → 左側項目、かつ検証項目の level ≥ 対象の
/// level" — this single `>=` condition already covers both "pair 層" and
/// "より下位の検証層" verifiers).
fn verifies_edge_valid(verifier: &ResolvedItem, target: &ResolvedItem) -> bool {
    verifier.side == Some(LayerSide::Right)
        && target.side == Some(LayerSide::Left)
        && matches!((verifier.level, target.level), (Some(v), Some(t)) if v >= t)
}

/// `dangling`/`invalid_link` gaps below are **not** filtered by in-use scope
/// (unlike coverage/state, which skip out-of-use-layer contributors —
/// `precompute_horizontal_coverage`, `Dp::resolve`). They are project-wide
/// data-quality diagnostics: a broken reference or a structurally illegal
/// link is wrong regardless of whether the current `[trace] layers` view
/// happens to include that layer today, and hiding it behind scope would let
/// a real authoring mistake resurface silently the moment scope changes.
fn build_refines_edges(
    items: &HashMap<String, ResolvedItem>,
    gaps: &mut Vec<Gap>,
) -> (HashMap<String, Vec<String>>, HashMap<String, Vec<String>>) {
    let mut parents_of: HashMap<String, Vec<String>> = HashMap::new();
    let mut children_of: HashMap<String, Vec<String>> = HashMap::new();
    let mut ids: Vec<&String> = items.keys().collect();
    ids.sort();
    for id in ids {
        let child = &items[id];
        for parent_id in &child.refines {
            match items.get(parent_id) {
                None => gaps.push(Gap {
                    kind: GapKind::Dangling,
                    item: Some(id.clone()),
                    layer: child.layer.clone(),
                    detail: format!("refines target '{parent_id}' does not resolve to any item"),
                }),
                Some(parent) => {
                    if refines_edge_valid(child, parent) {
                        parents_of
                            .entry(id.clone())
                            .or_default()
                            .push(parent_id.clone());
                        children_of
                            .entry(parent_id.clone())
                            .or_default()
                            .push(id.clone());
                    } else {
                        gaps.push(Gap {
                            kind: GapKind::InvalidLink,
                            item: Some(id.clone()),
                            layer: child.layer.clone(),
                            detail: format!(
                                "refines target '{parent_id}' is not a strictly upper left-side item"
                            ),
                        });
                    }
                }
            }
        }
    }
    (parents_of, children_of)
}

/// verifier -> `(base target id, Some(ac_label) for an `X#ACn` sub-ref)`,
/// deduped per verifier+base-target (§2.2's "全体を優先する") — the AC-level
/// detail `precompute_horizontal_coverage` needs for §3.1's horizontal
/// `partial`, on top of the base-id-only `targets_of`/`verified_by` maps
/// [`build_verifies_edges`] also returns.
type VerifiedByAc = HashMap<String, Vec<(String, Option<BTreeSet<String>>)>>;

/// [`build_verifies_edges`]'s 3 return maps: base-id-only `targets_of`
/// (verifier -> targets), `verified_by` (target -> verifiers), and the
/// AC-level [`VerifiedByAc`] detail.
type VerifiesEdges = (
    HashMap<String, Vec<String>>,
    HashMap<String, Vec<String>>,
    VerifiedByAc,
);

/// Resolves every `verifies` entry (plain `"X"` or M2's `"X#ACn"` sub-ref,
/// wiki/260 §2.2) into: (1) `targets_of`/`verified_by`, deduped **base**-id
/// maps kept identical in shape to M1 (existing consumers — `trace.rs`'s
/// slice/impact neighbor walk, `verifies_targets`/`verified_by` accessors —
/// see only whole-item ids); (2) `verified_by_ac`, the AC-level detail
/// `precompute_horizontal_coverage` needs for §3.1's horizontal `partial`.
/// Per verifier+target, a plain `"X"` reference always wins over an `"X#ACn"`
/// one to the same base (§2.2: "同じ項目の中で...両方を書いた場合は...全体を
/// 優先する"). An `"X#ACn"` whose `ACn` isn't in `X`'s declared
/// `acceptance_labels` falls back to a whole-item reference (§2.2:
/// "AC2 がない場合は...全体を検証するリンクとして扱う"; the accompanying
/// `unknown_acceptance_ref` lint is `trace_lint`'s concern, not implemented
/// here — no lint-output type exists in this codebase yet).
fn build_verifies_edges(
    items: &HashMap<String, ResolvedItem>,
    gaps: &mut Vec<Gap>,
) -> VerifiesEdges {
    let mut targets_of: HashMap<String, Vec<String>> = HashMap::new();
    let mut verified_by: HashMap<String, Vec<String>> = HashMap::new();
    let mut verified_by_ac = VerifiedByAc::new();
    let mut ids: Vec<&String> = items.keys().collect();
    ids.sort();
    for id in ids {
        let verifier = &items[id];
        // Per-verifier (base target -> ac labels reached, `None` = whole-item)
        // dedup, so a duplicate/"both forms" reference to the same base only
        // ever contributes one edge/one `verified_by_ac` entry.
        let mut per_target: BTreeMap<&str, Option<BTreeSet<String>>> = BTreeMap::new();
        for raw_target in &verifier.verifies {
            let (base_id, ac_label) = split_ac_ref(raw_target);
            match items.get(base_id) {
                None => gaps.push(Gap {
                    kind: GapKind::Dangling,
                    item: Some(id.clone()),
                    layer: verifier.layer.clone(),
                    detail: format!("verifies target '{raw_target}' does not resolve to any item"),
                }),
                Some(target) => {
                    if !verifies_edge_valid(verifier, target) {
                        gaps.push(Gap {
                            kind: GapKind::InvalidLink,
                            item: Some(id.clone()),
                            layer: verifier.layer.clone(),
                            detail: format!(
                                "verifies target '{raw_target}' is not a left-side item at or below this verifier's level"
                            ),
                        });
                        continue;
                    }
                    // §2.2: an AC reference whose label the target doesn't
                    // declare falls back to a whole-item reference.
                    let effective_ac =
                        ac_label.filter(|ac| target.acceptance_labels.iter().any(|l| l == ac));
                    let entry = per_target
                        .entry(base_id)
                        .or_insert_with(|| Some(BTreeSet::new()));
                    match (effective_ac, entry.as_mut()) {
                        (Some(ac), Some(labels)) => {
                            labels.insert(ac.to_string());
                        }
                        // A whole-item reference always wins, whichever
                        // order the raw entries were authored in.
                        _ => *entry = None,
                    }
                }
            }
        }
        for (base_id, ac_labels) in per_target {
            targets_of
                .entry(id.clone())
                .or_default()
                .push(base_id.to_string());
            verified_by
                .entry(base_id.to_string())
                .or_default()
                .push(id.clone());
            verified_by_ac
                .entry(base_id.to_string())
                .or_default()
                .push((id.clone(), ac_labels));
        }
    }
    (targets_of, verified_by, verified_by_ac)
}

/// M3 (wiki/270-vmodel-m3-design.md §2.1/§3.1, FR-202): collapses each
/// left-side, in-scope item's raw `needs` 3-state value (`None`/
/// `Some(vec![])`/`Some(non-empty)`) plus the project's `default_needs`
/// fallback into an *effective* 2-state outcome:
///
/// - entry present, `HashSet` non-empty: coverage is gated — only a
///   verifier/refines-child in one of these layers counts (§3.1).
/// - entry present, `HashSet` empty: coverage is explicitly not required.
///   Reached by an item's own `needs: []` (`Some(vec![])`) or by a
///   `default_needs` entry that is an empty list for the item's layer
///   (`<layer> = []`). The item is still in the map: it is gated with an
///   empty set, so *every* verifier of it is reported as unwanted
///   (`unwanted_coverage`), which an ungated item never has.
/// - entry absent (ungated): the item's own `needs` is `None` *and*
///   `project_default_needs` has no entry for the item's layer — whether
///   because no default profile applies (the map is empty, every pre-M3
///   project) or because the profile's `default_needs` simply does not
///   mention that layer. Every in-scope verifier counts, as before M3. A
///   layer is exempted by listing it with an empty list, not by omitting it.
///
/// `project_default_needs` is the *project* default profile's
/// (`[trace] profile`) map only. A document's own `trace_profile` override
/// changes which layers/implicit acceptance apply to it but never swaps in
/// that profile's `default_needs`: its items fall back to the project
/// default's map, and an item that needs something different says so with
/// its own `needs` attribute.
///
/// Only left-side, in-scope items are considered — `needs` only ever gates a
/// left-side item's own horizontal/vertical coverage (§3.1).
fn resolve_effective_needs(
    items: &HashMap<String, ResolvedItem>,
    in_scope_items: &HashSet<String>,
    project_default_needs: &std::collections::BTreeMap<String, Vec<String>>,
) -> HashMap<String, HashSet<String>> {
    let mut out = HashMap::new();
    for (id, item) in items {
        if item.side != Some(LayerSide::Left) || !in_scope_items.contains(id) {
            continue;
        }
        let effective: Option<&[String]> = match &item.needs {
            Some(explicit) => Some(explicit.as_slice()),
            None => item
                .layer
                .as_deref()
                .and_then(|l| project_default_needs.get(l))
                .map(Vec::as_slice),
        };
        if let Some(required) = effective {
            out.insert(id.clone(), required.iter().cloned().collect());
        }
    }
    out
}

/// The stable_ids with an `implements` task, split by whether that task has
/// started: `(active, pending)`. A `todo` task has not implemented anything
/// yet, so it only counts as `pending` (-> vertical `partial`); any other
/// status (`in_progress`, `review`, `done`, ...) counts as `active`
/// (-> vertical `covered`). A task absent from `task_status` (a caller with
/// no statuses) is `active`, i.e. the pre-t-vfix.4 behaviour. An id with at
/// least one active task is never `pending`.
fn task_implements_sets(
    links: &[super::types::TaskRequirementLink],
    task_status: &HashMap<String, String>,
) -> (HashSet<String>, HashSet<String>) {
    let mut active = HashSet::new();
    let mut pending = HashSet::new();
    for l in links.iter().filter(|l| l.role == TaskLinkRole::Implements) {
        if task_status.get(&l.task_id).map(String::as_str) == Some("todo") {
            pending.insert(l.stable_id.clone());
        } else {
            active.insert(l.stable_id.clone());
        }
    }
    pending.retain(|id| !active.contains(id));
    (active, pending)
}

/// wiki/260 §3.1's horizontal classification (na → covered → partial →
/// waived → uncovered, restated as: verifier-based coverage first, then the
/// no-verifier na/waived/uncovered split) for every left-side, in-scope
/// item — computed once, ahead of the state/vertical DP (which needs it as
/// an element input) and reused again for the `unverified` gap.
///
/// M3 (wiki/270-vmodel-m3-design.md §2.1/§3.1, FR-202) folds `needs` gating
/// into the same pass: when `effective_needs` has an entry for an item, only
/// a verifier whose *own* layer is in that set counts toward horizontal
/// coverage (§3.1: "`needs` に含まれる層からの verifier が1つ以上あるかを
/// 検査") — a verifier from a layer outside `needs` is excluded from
/// coverage and instead recorded in the returned `unwanted_coverage` list
/// (`unwanted_coverage` lint, info by default). An item absent from
/// `effective_needs` is ungated: every in-scope verifier counts, identical
/// to pre-M3 behavior.
fn precompute_horizontal_coverage(
    items: &HashMap<String, ResolvedItem>,
    in_scope_items: &HashSet<String>,
    effective_layers: &HashMap<String, HashSet<String>>,
    verified_by_ac: &VerifiedByAc,
    registry: &[RegisteredLayer],
    effective_needs: &HashMap<String, HashSet<String>>,
) -> (HashMap<String, CoverageStatus>, Vec<(String, String)>) {
    let mut out = HashMap::new();
    let mut unwanted_coverage = Vec::new();
    for (id, item) in items {
        if item.side != Some(LayerSide::Left) || !in_scope_items.contains(id) {
            continue;
        }
        let layer_id = item.layer.as_deref().expect("in_scope implies layer set");
        let def = registry
            .iter()
            .find(|r| r.id == layer_id)
            .expect("in_scope implies a registered layer");
        let needs_gate = effective_needs.get(id);

        // A verifier living in a layer that isn't in *its own* effective
        // scope must not count toward coverage either — same "使用中でない
        // 層は対象外" policy the state DP applies (wiki/220 §2.1), kept
        // consistent here so coverage and state never disagree.
        let mut whole_covered = item.is_inline;
        let mut covered_acs: HashSet<&str> = HashSet::new();
        if let Some(verifiers) = verified_by_ac.get(id) {
            for (verifier_id, ac_labels) in verifiers {
                if !in_scope_items.contains(verifier_id) {
                    continue;
                }
                let verifier_layer = items.get(verifier_id).and_then(|v| v.layer.as_deref());
                let wanted = needs_gate
                    .is_none_or(|needed| verifier_layer.is_some_and(|l| needed.contains(l)));
                if !wanted {
                    unwanted_coverage.push((id.clone(), verifier_id.clone()));
                    continue;
                }
                match ac_labels {
                    None => whole_covered = true,
                    Some(labels) => covered_acs.extend(labels.iter().map(String::as_str)),
                }
            }
        }

        let status = if whole_covered {
            CoverageStatus::Covered
        } else if !covered_acs.is_empty() {
            if item.acceptance_labels.is_empty()
                || item
                    .acceptance_labels
                    .iter()
                    .all(|l| covered_acs.contains(l.as_str()))
            {
                CoverageStatus::Covered
            } else {
                CoverageStatus::Partial
            }
        } else if needs_gate.is_some_and(|needed| needed.is_empty()) {
            // §2.1: an empty effective needs set (an item's own `needs: []`,
            // or a `default_needs` entry that is `[]` for its layer) means
            // "no coverage required at all" — same effect as an explicit
            // `waive-verify` on the horizontal axis, regardless of whether
            // the pair layer is even in scope. A layer *absent* from
            // `default_needs` is not gated at all (see
            // `resolve_effective_needs`).
            CoverageStatus::Waived
        } else if effective_layers[id].contains(&def.pair) {
            if item.waived_verify {
                CoverageStatus::Waived
            } else {
                CoverageStatus::Uncovered
            }
        } else {
            CoverageStatus::Na
        };
        out.insert(id.clone(), status);
    }
    (out, unwanted_coverage)
}

/// Which of `covered` / `partial` / `uncovered` occur among a set of
/// leaves' coverage values (`waived` / `na` leaves are not counted) — the
/// input of SPEC-TREE-005's aggregation rule, kept as flags so a DAG's shared
/// nodes can be merged without double counting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct CoverageFlags {
    covered: bool,
    partial: bool,
    uncovered: bool,
}

impl CoverageFlags {
    fn of(status: Option<&CoverageStatus>) -> Self {
        match status {
            Some(CoverageStatus::Covered) => Self {
                covered: true,
                ..Self::default()
            },
            Some(CoverageStatus::Partial) => Self {
                partial: true,
                ..Self::default()
            },
            Some(CoverageStatus::Uncovered) => Self {
                uncovered: true,
                ..Self::default()
            },
            Some(CoverageStatus::Waived) | Some(CoverageStatus::Na) | None => Self::default(),
        }
    }

    fn merge(&mut self, other: Self) {
        self.covered |= other.covered;
        self.partial |= other.partial;
        self.uncovered |= other.uncovered;
    }

    /// REQ-TREE-022: all covered -> covered; any covered or partial (but not
    /// all covered) -> partial; all uncovered -> uncovered; nothing to count
    /// -> na.
    fn status(self) -> CoverageStatus {
        match (self.covered, self.partial, self.uncovered) {
            (false, false, false) => CoverageStatus::Na,
            (true, false, false) => CoverageStatus::Covered,
            (false, false, true) => CoverageStatus::Uncovered,
            _ => CoverageStatus::Partial,
        }
    }
}

/// What [`aggregate_composite_horizontal`] learned about the composites.
#[derive(Debug, Default)]
struct CompositeInfo {
    /// In-scope left-side composites that carry their own acceptance
    /// criteria, an inline `method`/`test`, or at least one in-scope
    /// verifier — they keep their own horizontal coverage.
    integrated: HashSet<String>,
    /// Composites without any of the above whose coverage was `uncovered`
    /// before aggregation (a pair layer is in use and nothing waived the
    /// verification) *and* stays `uncovered` after it (no leaf below is
    /// covered): these get the `unverified` gap.
    unverified: HashSet<String>,
}

/// SPEC-TREE-005 / REQ-TREE-022: replaces the horizontal coverage of every
/// in-scope left-side composite that has no integrated acceptance criteria /
/// verifier with the aggregate of the leaves below it. Leaf values are never
/// touched, so the aggregation is independent of processing order beyond
/// "children first" (which [`TreeIndex::children_first`] guarantees).
fn aggregate_composite_horizontal(
    tree: &TreeIndex,
    items: &HashMap<String, ResolvedItem>,
    in_scope_items: &HashSet<String>,
    verified_by_ac: &VerifiedByAc,
    horizontal: &mut HashMap<String, CoverageStatus>,
) -> CompositeInfo {
    let mut info = CompositeInfo::default();
    let mut flags: HashMap<&str, CoverageFlags> = HashMap::new();
    let mut updates: Vec<(String, CoverageStatus)> = Vec::new();
    for id in tree.children_first() {
        if !tree.is_branch(id) {
            flags.insert(id, CoverageFlags::of(horizontal.get(id)));
            continue;
        }
        let mut node = CoverageFlags::default();
        for child in tree.children(id) {
            if let Some(child_flags) = flags.get(child.as_str()) {
                node.merge(*child_flags);
            }
        }
        flags.insert(id, node);

        let Some(own) = horizontal.get(id).copied() else {
            continue; // right-side, layerless or out of scope
        };
        let Some(item) = items.get(id) else {
            continue;
        };
        let has_own_verifier = verified_by_ac
            .get(id)
            .is_some_and(|vs| vs.iter().any(|(v, _)| in_scope_items.contains(v)));
        if !item.acceptance_labels.is_empty() || item.is_inline || has_own_verifier {
            info.integrated.insert(id.clone());
            continue;
        }
        let aggregate = node.status();
        match own {
            // A waiver is only engaged when the axis would otherwise be
            // uncovered (wiki/260 §3.1): while the children leave the
            // composite uncovered (or have nothing to count) the waiver
            // stands; once they cover it, the aggregate wins and
            // `redundant_waiver` reports the now-unneeded waiver.
            CoverageStatus::Waived
                if matches!(aggregate, CoverageStatus::Uncovered | CoverageStatus::Na) => {}
            _ => {
                // The `unverified` gap and the coverage value must agree: a
                // composite is unverified exactly when the leaves below it
                // are all uncovered, never while they cover it.
                if own == CoverageStatus::Uncovered && aggregate == CoverageStatus::Uncovered {
                    info.unverified.insert(id.clone());
                }
                updates.push((id.clone(), aggregate));
            }
        }
    }
    horizontal.extend(updates);
    info
}

/// SPEC-TREE-005 for the right (verification) side: a composite verification
/// item (a group of tests) has no run of its own to speak of, so its state is
/// the worst state of its in-scope children, together with its own recorded
/// result when it has one. A leaf's state is untouched.
fn resolve_right_side_composite_states(
    tree: &TreeIndex,
    items: &HashMap<String, ResolvedItem>,
    in_scope_items: &HashSet<String>,
    runs_latest: &HashMap<String, String>,
    states: &mut HashMap<String, ItemState>,
) {
    for id in tree.children_first() {
        let is_right = items
            .get(id)
            .is_some_and(|it| it.side == Some(LayerSide::Right));
        if !is_right || !tree.is_branch(id) {
            continue;
        }
        let mut elements: Vec<ItemState> = Vec::new();
        if runs_latest.contains_key(id) {
            elements.extend(own_run_state(runs_latest, id));
        }
        for child in tree.children(id) {
            if in_scope_items.contains(child) {
                elements.extend(states.get(child).copied());
            }
        }
        let state = elements
            .into_iter()
            .max()
            .unwrap_or_else(|| verifier_state(runs_latest, id));
        states.insert(id.clone(), state);
    }
}

/// The per-node facts the sub-tree roll-up counts (SPEC-TREE-006).
fn tree_node_facts(
    unique_items: &[&TraceItemInput],
    tree: &TreeIndex,
    states: &HashMap<String, ItemState>,
    horizontal: &HashMap<String, CoverageStatus>,
    in_scope_items: &HashSet<String>,
    suspects: &[Suspect],
    task_links: &[super::types::TaskRequirementLink],
) -> HashMap<String, TreeNodeFacts> {
    let suspect_items: HashSet<&str> = suspects.iter().map(|s| s.item.as_str()).collect();
    let mut tasks_by_item: HashMap<&str, Vec<String>> = HashMap::new();
    for link in task_links {
        tasks_by_item
            .entry(link.stable_id.as_str())
            .or_default()
            .push(link.task_id.clone());
    }
    for tasks in tasks_by_item.values_mut() {
        tasks.sort();
        tasks.dedup();
    }
    unique_items
        .iter()
        .filter(|it| tree.contains(&it.stable_id))
        .map(|it| {
            let id = it.stable_id.as_str();
            let in_scope = in_scope_items.contains(id);
            let exclusion = if !in_scope {
                Some(LeafExclusion::Na)
            } else {
                match horizontal.get(id) {
                    Some(CoverageStatus::Waived) => Some(LeafExclusion::Waived),
                    Some(CoverageStatus::Na) => Some(LeafExclusion::Na),
                    _ => None,
                }
            };
            (
                it.stable_id.clone(),
                TreeNodeFacts {
                    state: if in_scope {
                        states.get(id).copied()
                    } else {
                        None
                    },
                    exclusion,
                    dev_stage: it.tree.dev_stage.clone(),
                    approval: it.approval.clone(),
                    suspect: suspect_items.contains(id),
                    tasks: tasks_by_item.get(id).cloned().unwrap_or_default(),
                },
            )
        })
        .collect()
}

/// Memoized DP over the `refines` DAG (wiki/240 §5-5): each left-side item's
/// state *and* vertical coverage classification (wiki/260 §3.1's "deep
/// coverage", M2-03) are resolved together, at most once, via `resolve`,
/// with `in_progress` acting as the "訪問済み集合" that turns a `refines`
/// back-edge into a `cycle` gap instead of infinite recursion.
struct Dp<'a> {
    items: &'a HashMap<String, ResolvedItem>,
    refines_children: &'a HashMap<String, Vec<String>>,
    verified_by: &'a HashMap<String, Vec<String>>,
    runs_latest: &'a HashMap<String, String>,
    horizontal: &'a HashMap<String, CoverageStatus>,
    /// Items currently within their own effective scope (wiki/260 §2.1
    /// 規則 3, M2-03) — a verifier or a refines child *not* in this set must
    /// not feed this item's state/vertical (n/a, not a silent pull-down).
    in_scope_items: &'a HashSet<String>,
    task_implements: &'a HashSet<String>,
    /// Items whose only `implements` tasks are still `todo` (see
    /// [`task_implements_sets`]): vertical `partial`, not `covered`.
    task_implements_pending: &'a HashSet<String>,
    /// Per (left) item: is there an in-use-for-*this item* left layer deeper
    /// than its own level (wiki/220 §2.1's "より下位の層")?
    deeper_layer_in_use: &'a HashMap<String, bool>,
    /// M3 (wiki/270-vmodel-m3-design.md §2.1/§3.1, FR-202): per left-side
    /// item, its effective `needs` set (see
    /// [`resolve_effective_needs`]) — an id absent here is ungated (every
    /// in-scope `refines` child counts toward vertical, pre-M3 behavior).
    effective_needs: &'a HashMap<String, HashSet<String>>,
    /// Requirement tree (SPEC-TREE-005): a composite aggregates its tree
    /// children; `integrated` is the composites that carry their own
    /// acceptance criteria / verifier and so keep their own verification.
    tree: &'a TreeIndex,
    integrated: &'a HashSet<String>,
    /// Per resolved node, the vertical coverage of the leaves (and refining
    /// children) at and below it — what a composite's own vertical is
    /// aggregated from.
    vertical_flags: &'a mut HashMap<String, CoverageFlags>,
    memo: &'a mut HashMap<String, ItemState>,
    vertical: &'a mut HashMap<String, CoverageStatus>,
    in_progress: HashSet<String>,
    reported_cycles: HashSet<String>,
    gaps: &'a mut Vec<Gap>,
    /// Test-only instrumentation: counts actual (non-memo-hit) computations,
    /// so a test can assert each item is resolved exactly once regardless of
    /// fan-in (wiki/240 §5-5's memoized DP).
    #[cfg(test)]
    memo_misses: usize,
}

impl Dp<'_> {
    fn in_scope(&self, id: &str) -> bool {
        self.in_scope_items.contains(id)
    }

    /// wiki/260 §3.1's vertical rule, folded into the same traversal as
    /// `state` — `in_scope_children`'s own `vertical` entries are already
    /// memoized by the time this runs (they were each `resolve`d earlier in
    /// this same call, per the children loop in [`Self::resolve`]).
    ///
    /// M3 (wiki/270-vmodel-m3-design.md §2.1/§3.1, FR-202): when `id` has an
    /// `effective_needs` entry, only a child whose own layer is in that set
    /// counts toward vertical coverage here (§3.1: "`needs` に含まれる下位層
    /// への refines 子があるかを検査") — a needs-gated-out child is still
    /// resolved for the state DP (`Self::resolve` always recurses into every
    /// in-scope child regardless of `needs`), it simply does not feed *this*
    /// item's own vertical classification.
    fn compute_vertical(&self, id: &str, in_scope_children: &[String]) -> CoverageStatus {
        let item = &self.items[id];
        let needs_gate = self.effective_needs.get(id);
        let counted_children: Vec<&String> = in_scope_children
            .iter()
            .filter(|c| {
                needs_gate.is_none_or(|needed| {
                    self.items
                        .get(c.as_str())
                        .and_then(|it| it.layer.as_deref())
                        .is_some_and(|l| needed.contains(l))
                })
            })
            .collect();
        let has_impl_task = self.task_implements.contains(id);
        let has_child = !counted_children.is_empty();
        let deeper_layer_in_use = *self.deeper_layer_in_use.get(id).unwrap_or(&false);
        let base_covered = if deeper_layer_in_use {
            has_child || has_impl_task
        } else {
            has_impl_task
        };
        let status = if !base_covered {
            if needs_gate.is_some_and(|needed| needed.is_empty()) {
                // §2.1: `Some(vec![])` (or a `None` item whose layer has no
                // `default_needs` entry) — no coverage required, same as an
                // explicit `waive-refine`.
                CoverageStatus::Waived
            } else if self.task_implements_pending.contains(id) {
                // t-vfix.4: the item has an implementing task but it is
                // still `todo` — work is planned, not done: `partial`, and
                // no `unrefined` gap (a task exists).
                CoverageStatus::Partial
            } else {
                CoverageStatus::Uncovered
            }
        } else if has_child {
            let any_bad = counted_children.iter().any(|c| {
                matches!(
                    self.vertical.get(c.as_str()),
                    Some(CoverageStatus::Uncovered) | Some(CoverageStatus::Partial)
                )
            });
            if any_bad {
                CoverageStatus::Partial
            } else {
                CoverageStatus::Covered
            }
        } else {
            CoverageStatus::Covered
        };
        match status {
            CoverageStatus::Uncovered if item.waived_refine => CoverageStatus::Waived,
            other => other,
        }
    }

    fn resolve(&mut self, id: &str) -> ItemState {
        if let Some(state) = self.memo.get(id) {
            return *state;
        }
        #[cfg(test)]
        {
            self.memo_misses += 1;
        }
        self.in_progress.insert(id.to_string());

        // `saw_skipped` records whether at least one contributing element
        // (a right-side verifier's own run, or this item's own inline run)
        // was `skipped` — the spec excludes a skipped result from the max()
        // aggregation, but if that leaves *no* element at all the fallback
        // is `not_run`, not `uncovered` (wiki/220 §2.7: "他に要素がなければ
        // not_run").
        let mut elements: Vec<ItemState> = Vec::new();
        let mut saw_skipped = false;
        if let Some(verifiers) = self.verified_by.get(id) {
            for v in verifiers {
                if !self.in_scope(v) {
                    continue;
                }
                match own_run_state(self.runs_latest, v) {
                    Some(state) => elements.push(state),
                    None => saw_skipped = true,
                }
            }
        }
        let is_inline = self.items.get(id).is_some_and(|it| it.is_inline);
        if is_inline {
            match own_run_state(self.runs_latest, id) {
                Some(state) => elements.push(state),
                None => saw_skipped = true,
            }
        }
        let mut in_scope_children: Vec<String> = Vec::new();
        if let Some(children) = self.refines_children.get(id).cloned() {
            for child in &children {
                if !self.in_scope(child) {
                    // Out-of-use layer: n/a, not a state/vertical
                    // contributor (wiki/220 §2.1: "使用中でない層は対象外").
                    continue;
                }
                if self.in_progress.contains(child) {
                    if self.reported_cycles.insert(child.clone()) {
                        let layer = self.items.get(child).and_then(|it| it.layer.clone());
                        self.gaps.push(Gap {
                            kind: GapKind::Cycle,
                            item: Some(child.clone()),
                            layer,
                            detail: format!(
                                "refines cycle: '{child}' is already being resolved (reached again via '{id}')"
                            ),
                        });
                    }
                    continue;
                }
                elements.push(self.resolve(child));
                in_scope_children.push(child.clone());
            }
        }

        if self.in_scope(id) && self.tree.is_branch(id) {
            // SPEC-TREE-005: a composite (an item with tree children, or one
            // declared `group`) is judged from what is below it. Its tree
            // children were resolved before it (see the processing order in
            // `TraceGraph::build`), so only memoized values are read here.
            let tree = self.tree;
            let mut flags = CoverageFlags::default();
            for child in tree.children(id) {
                if !self.in_scope(child) {
                    continue;
                }
                debug_assert!(self.memo.contains_key(child.as_str()));
                if let Some(state) = self.memo.get(child.as_str()) {
                    elements.push(*state);
                }
                if let Some(child_flags) = self.vertical_flags.get(child.as_str()) {
                    flags.merge(*child_flags);
                }
            }
            for refining_child in &in_scope_children {
                flags.merge(CoverageFlags::of(self.vertical.get(refining_child)));
            }
            self.vertical.insert(id.to_string(), flags.status());
            self.vertical_flags.insert(id.to_string(), flags);
            // Only a composite that carries its own acceptance criteria /
            // verifier is asked for its own verification; otherwise the
            // leaves' states (above) are all there is.
            if self.integrated.contains(id)
                && matches!(
                    self.horizontal.get(id),
                    Some(CoverageStatus::Uncovered) | Some(CoverageStatus::Partial)
                )
            {
                elements.push(ItemState::Uncovered);
            }
        } else if self.in_scope(id) {
            let vertical_status = self.compute_vertical(id, &in_scope_children);
            self.vertical.insert(id.to_string(), vertical_status);
            self.vertical_flags
                .insert(id.to_string(), CoverageFlags::of(Some(&vertical_status)));
            if matches!(
                vertical_status,
                CoverageStatus::Uncovered | CoverageStatus::Partial
            ) {
                elements.push(ItemState::Uncovered);
            }
            if matches!(
                self.horizontal.get(id),
                Some(CoverageStatus::Uncovered) | Some(CoverageStatus::Partial)
            ) {
                elements.push(ItemState::Uncovered);
            }
            // t-vfix.4: a left item whose horizontal axis is `waived`
            // (`waive-verify`, or an empty `needs`) has no verifier and no
            // run to contribute — a waiver means "not asked", so it must not
            // fall through to the `uncovered` fallback below and keep its
            // layer from ever being `verified`. Reaching here with no
            // elements means the vertical axis raised nothing either (an
            // open vertical gap pushed `Uncovered` above), so `passing` hides
            // no gap.
            if elements.is_empty()
                && !saw_skipped
                && self.horizontal.get(id) == Some(&CoverageStatus::Waived)
            {
                elements.push(ItemState::Passing);
            }
        }

        let result = elements.into_iter().max().unwrap_or(if saw_skipped {
            ItemState::NotRun
        } else {
            ItemState::Uncovered
        });
        self.memo.insert(id.to_string(), result);
        self.in_progress.remove(id);
        result
    }
}

#[allow(clippy::too_many_arguments)]
fn push_unverified_unrefined_orphan_gaps(
    items: &HashMap<String, ResolvedItem>,
    in_scope_items: &HashSet<String>,
    coverage_status: &HashMap<String, (CoverageStatus, CoverageStatus)>,
    effective_layers: &HashMap<String, HashSet<String>>,
    registry: &[RegisteredLayer],
    tree: &TreeIndex,
    composites: &CompositeInfo,
    gaps: &mut Vec<Gap>,
) {
    let mut ids: Vec<&String> = items.keys().collect();
    ids.sort();
    for id in ids {
        let item = &items[id];
        if !in_scope_items.contains(id) {
            continue;
        }
        match item.side {
            Some(LayerSide::Left) => {
                let (horizontal, vertical) = coverage_status
                    .get(id)
                    .copied()
                    .unwrap_or((CoverageStatus::Na, CoverageStatus::Uncovered));
                let is_composite = tree.is_branch(id);
                if is_composite && !composites.integrated.contains(id) {
                    // SPEC-TREE-005: a composite without its own acceptance
                    // criteria / verifier is judged by its leaves, so it gets
                    // the `unverified` gap exactly when none of them is
                    // covered (write an integration criterion, or
                    // `waive-verify`).
                    if composites.unverified.contains(id) {
                        gaps.push(Gap {
                            kind: GapKind::Unverified,
                            item: Some(id.clone()),
                            layer: item.layer.clone(),
                            detail: "composite has no integrated acceptance criteria or \
                                     verifier of its own and none of its children is \
                                     verified (verify a child, add one, or waive-verify)"
                                .to_string(),
                        });
                    }
                } else if horizontal == CoverageStatus::Uncovered {
                    gaps.push(Gap {
                        kind: GapKind::Unverified,
                        item: Some(id.clone()),
                        layer: item.layer.clone(),
                        detail: "no valid verifier and not inline-verified".to_string(),
                    });
                }
                // A composite is never asked to be refined itself: its
                // vertical coverage is aggregated from the leaves below.
                if vertical == CoverageStatus::Uncovered && !is_composite {
                    gaps.push(Gap {
                        kind: GapKind::Unrefined,
                        item: Some(id.clone()),
                        layer: item.layer.clone(),
                        detail: "no refining child and no implementing task".to_string(),
                    });
                }
                if !item.derived {
                    let level = item.level.expect("in_scope implies level resolved");
                    let upper_layer_in_use = registry.iter().any(|l| {
                        l.side == LayerSide::Left
                            && l.level < level
                            && effective_layers[id].contains(l.id.as_str())
                    });
                    if upper_layer_in_use && item.refines.is_empty() {
                        gaps.push(Gap {
                            kind: GapKind::Orphan,
                            item: Some(id.clone()),
                            layer: item.layer.clone(),
                            detail:
                                "an upper left-side layer is in use but this item has no refines"
                                    .to_string(),
                        });
                    }
                }
            }
            Some(LayerSide::Right) if item.verifies.is_empty() && !item.derived => {
                gaps.push(Gap {
                    kind: GapKind::Orphan,
                    item: Some(id.clone()),
                    layer: item.layer.clone(),
                    detail: "right-side item has no verifies target".to_string(),
                });
            }
            Some(LayerSide::Right) | None => {}
        }
    }
}

fn push_duplicate_id_gaps(
    stable_id_owners: &HashMap<String, Vec<String>>,
    items: &HashMap<String, ResolvedItem>,
    gaps: &mut Vec<Gap>,
) {
    let mut ids: Vec<&String> = stable_id_owners.keys().collect();
    ids.sort();
    for id in ids {
        let owners = &stable_id_owners[id];
        if owners.len() > 1 {
            gaps.push(Gap {
                kind: GapKind::DuplicateId,
                item: Some(id.clone()),
                layer: items.get(id).and_then(|it| it.layer.clone()),
                detail: format!(
                    "stable_id '{id}' is assigned in {} documents: {}",
                    owners.len(),
                    owners.join(", ")
                ),
            });
        }
    }
}

fn push_task_unlinked_gaps(
    input: &TraceInput,
    items: &HashMap<String, ResolvedItem>,
    gaps: &mut Vec<Gap>,
) {
    let mut linked_docs_by_task: HashMap<&str, HashSet<&str>> = HashMap::new();
    for link in &input.task_requirement_links {
        if let Some(item) = items.get(&link.stable_id) {
            linked_docs_by_task
                .entry(link.task_id.as_str())
                .or_default()
                .insert(item.doc_id.as_str());
        }
    }
    let mut doc_links: Vec<&super::types::TaskDocLink> = input.task_doc_links.iter().collect();
    doc_links.sort_by(|a, b| {
        (a.task_id.as_str(), a.doc_id.as_str()).cmp(&(b.task_id.as_str(), b.doc_id.as_str()))
    });
    for link in doc_links {
        if !input.layer_doc_ids.contains(&link.doc_id) {
            continue;
        }
        let has_item_link = linked_docs_by_task
            .get(link.task_id.as_str())
            .is_some_and(|docs| docs.contains(link.doc_id.as_str()));
        if !has_item_link {
            gaps.push(Gap {
                kind: GapKind::TaskUnlinked,
                item: Some(link.task_id.clone()),
                layer: None,
                detail: format!(
                    "task '{}' doc-links layer document '{}' but has no item-level requirement link into it",
                    link.task_id, link.doc_id
                ),
            });
        }
    }
}

fn aggregate_layer_coverage(
    items: &HashMap<String, ResolvedItem>,
    in_scope_items: &HashSet<String>,
    coverage_status: &HashMap<String, (CoverageStatus, CoverageStatus)>,
    states: &HashMap<String, ItemState>,
) -> HashMap<String, super::types::LayerCoverage> {
    let mut out: HashMap<String, super::types::LayerCoverage> = HashMap::new();
    for (id, item) in items {
        let Some(layer_id) = item.layer.as_deref() else {
            continue;
        };
        if !in_scope_items.contains(id) {
            continue;
        }
        let entry = out.entry(layer_id.to_string()).or_default();
        entry.total += 1;
        if let Some(state) = states.get(id) {
            entry.state.record(*state);
        }
        match item.side {
            Some(LayerSide::Left) => {
                if let Some((h, v)) = coverage_status.get(id) {
                    entry.horizontal.record(*h);
                    entry.vertical.record(*v);
                }
            }
            Some(LayerSide::Right) => {
                entry.horizontal.record(CoverageStatus::Na);
                entry.vertical.record(CoverageStatus::Na);
            }
            None => {}
        }
    }
    out
}

/// M2 §3.2 (M2-05): folds `suspects` into `coverage[layer].suspect` —
/// `suspect.item` (the child for `link`, the linked requirement item for
/// `task`, the item itself for `result`) resolves this suspect's layer.
/// Only counted when that layer already has a `coverage` entry (i.e. the
/// item is in its own effective scope, §2.1 規則 3 — the same rule every
/// other per-layer aggregate in this module already follows), never
/// silently creating a new layer entry.
fn aggregate_suspect_counts(
    items: &HashMap<String, ResolvedItem>,
    suspects: &[Suspect],
    coverage: &mut HashMap<String, super::types::LayerCoverage>,
) {
    let mut items_with_suspect: HashMap<&str, HashSet<&str>> = HashMap::new();
    for suspect in suspects {
        let Some(layer) = items.get(&suspect.item).and_then(|it| it.layer.as_deref()) else {
            continue;
        };
        let Some(entry) = coverage.get_mut(layer) else {
            continue;
        };
        match suspect.kind {
            super::types::SuspectKind::Link => entry.suspect.links += 1,
            super::types::SuspectKind::Task => entry.suspect.tasks += 1,
            super::types::SuspectKind::Result => entry.suspect.results += 1,
            super::types::SuspectKind::Code => entry.suspect.code += 1,
        }
        items_with_suspect
            .entry(layer)
            .or_default()
            .insert(suspect.item.as_str());
    }
    for (layer, item_ids) in items_with_suspect {
        if let Some(entry) = coverage.get_mut(layer) {
            entry.suspect.items = item_ids.len();
        }
    }
}

#[cfg(test)]
mod tests;
