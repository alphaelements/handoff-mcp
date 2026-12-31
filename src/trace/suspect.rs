//! Suspect derivation (wiki/260-vmodel-m2-design.md §3.2/§4.1, M2-05): the 4
//! suspect kinds (`link`/`task`/`result`, plus `code` from wiki/430 §3.1), the `unbaselined` links/tasks that
//! never got a suspect check in the first place (no baseline recorded yet),
//! and the `reverify` item set — a pure function over an already-loaded
//! [`TraceInput`] plus the `state` map [`super::engine::TraceGraph::build`]
//! already computed, called once per graph build (wiki/240 §5-5's "1
//! リクエスト内でグラフを1回だけ構築する", extended here to "suspect もその
//! ついでに求める", §3.2's own wording).
//!
//! Deliberately does **not** depend on [`super::engine`]'s private
//! `ResolvedItem` — every field this module needs (`def_hash`, `body_hash`,
//! `link_baselines`, `refines`/`verifies`) is already present, unresolved,
//! on [`TraceItemInput`] itself (unlike `layer`/`side`/`level`, which do need
//! registry resolution). This keeps the module a standalone, independently
//! testable pure function, and keeps `engine.rs` from having to expose its
//! internal item representation just for this.

use std::collections::{BTreeMap, HashMap, HashSet};

pub use crate::storage::runs::REMOVED_CRITERION;

use super::types::{
    ItemState, RunResultHashes, Suspect, SuspectKind, TaskLinkRole, TaskRequirementLink,
    TraceInput, TraceItemInput, UnbackedReason, UnbackedReference, UnbaselinedCounts,
    UnbaselinedLink, UnbaselinedTask,
};

/// Everything [`compute`] returns, gathered once per graph build.
#[derive(Debug, Clone, Default)]
pub struct SuspectDerivation {
    /// Sorted deterministically (kind, item, upstream/task) — never depends
    /// on `TraceInput.items`'/`task_requirement_links`' own (filesystem-
    /// dependent) iteration order (mirrors `TraceGraph::build`'s own `gaps`
    /// sort, wiki/240 §5-5/NFR-004).
    pub suspects: Vec<Suspect>,
    pub unbaselined: UnbaselinedCounts,
    pub unbaselined_links: Vec<UnbaselinedLink>,
    pub unbaselined_tasks: Vec<UnbaselinedTask>,
    /// stable_ids of `state == Passing` verification items whose own result
    /// is suspect, whose referenced code drifted (`code`), or one of whose
    /// `verifies` links is suspect (§3.2's "再検証要 reverify" — FR-402) or not
    /// backed by its result ([`Self::unbacked`]).
    pub reverify: HashSet<String>,
    /// The `verifies` references of passing items that the pass does not back,
    /// sorted (SPEC-VFY-017).
    pub unbacked: Vec<UnbackedReference>,
    /// The `reverify` items whose mark no later pass has answered
    /// (SPEC-VFY-017). A `verifies`-link mark is answered by a pass recorded
    /// against the upstream as it is now ([`verified_hashes`]); the link
    /// stays suspect, and the item stays in `reverify`, until it is cleared.
    /// A `result` or `code` mark has no such answer, nor has a removed criterion.
    pub outdated: HashSet<String>,
}

/// Splits a `refines`/`verifies` entry into its edge target and, when
/// present, the acceptance-criteria sub-reference (mirrors
/// `super::engine::split_ac_ref` — duplicated rather than shared across a
/// `pub(super)` boundary, since it is 3 lines and this module must not
/// depend on `engine`'s internals, see this module's doc comment).
fn split_ref(raw: &str) -> (&str, Option<&str>) {
    match raw.split_once('#') {
        Some((base, ac)) if !ac.is_empty() => (base, Some(ac)),
        _ => (raw, None),
    }
}

/// Resolves upstream reference `raw_ref`'s *current* hash (wiki/260 §2.4:
/// `X` -> `def_hash`, `X#ACn` -> `ac_hash(X, ACn)`). An AC-level reference
/// resolves via the `ac_hash` the parent `X` stored for `ACn` at its last
/// layer sync (t-vfix.6: independent of `implicit_acceptance`). For a
/// document last synced before that hash was stored, it falls back to the
/// implicit acceptance-verification item `"X#ACn"`'s own `def_hash`, which
/// mirrors `ac_hash(X, ACn)` exactly by construction (§2.4/§2.5 step 4).
/// This module is a pure function with no body text to re-parse (D1), so an
/// AC-level reference with neither returns `None`: "can't determine", never
/// a guess. `None` also covers a dangling base (target doesn't resolve to
/// any item at all).
fn resolve_current_upstream_hash(raw_ref: &str, index: &ItemIndex) -> Option<String> {
    let (base, ac_label) = split_ref(raw_ref);
    let base_item = index.by_id.get(base)?;
    match ac_label {
        None => base_item.def_hash.clone(),
        Some(label) => index
            .with_criterion(base, label)
            .and_then(|item| item.ac_hashes.get(label).cloned())
            .or_else(|| {
                let implicit_id = format!("{base}#{label}");
                index.by_id.get(implicit_id.as_str())?.def_hash.clone()
            }),
    }
}

/// Whether `raw_ref` is an `X#ACn` whose `X` exists and has no criterion `ACn`.
/// Told from the labels, not the hashes: a document last synced before the
/// hashes were stored lacks those of criteria it does have. Every definition of
/// `X` counts, as a plan may define the id of a requirement.
pub fn criterion_is_gone(raw_ref: &str, index: &ItemIndex) -> bool {
    let (base, Some(label)) = split_ref(raw_ref) else {
        return false;
    };
    index.by_id.contains_key(base) && index.with_criterion(base, label).is_none()
}

/// [`resolve_current_upstream_hash`], and `""` for a removed criterion.
fn current_upstream_hash(raw_ref: &str, index: &ItemIndex) -> Option<String> {
    if criterion_is_gone(raw_ref, index) {
        return Some(String::new());
    }
    resolve_current_upstream_hash(raw_ref, index)
}

/// The `verifies` references of `item` that its latest result, a pass, does not
/// back. `None` of the hashes known: nothing is concluded.
fn unbacked_references(
    input: &TraceInput,
    index: &ItemIndex,
    item: &TraceItemInput,
) -> Vec<UnbackedReference> {
    if item.implicit_of.is_some() {
        return Vec::new();
    }
    // An older result does not say what it verified.
    let recorded = input.runs_latest_verified_hashes.get(&item.stable_id);
    let reason_of = |raw: &str| {
        let current = current_upstream_hash(raw, index)?;
        let baseline = item.link_baselines.get(raw);
        let verified = recorded.and_then(|recorded| recorded.get(raw));
        if current.is_empty() {
            // Without a trace of the criterion it never existed, and such a
            // reference verifies the whole item (`engine::build_verifies_edges`).
            let existed = baseline.is_some() || verified.is_some_and(|hash| !hash.is_empty());
            return existed.then_some(UnbackedReason::CriterionRemoved);
        }
        match verified {
            Some(hash) if *hash == current => None,
            Some(hash) if hash.is_empty() || hash == REMOVED_CRITERION => {
                Some(UnbackedReason::AddedLater)
            }
            None if recorded.is_some() => Some(UnbackedReason::AddedLater),
            // A baseline equal to the current hash: the change was reviewed.
            Some(_) => (baseline != Some(&current)).then_some(UnbackedReason::Changed),
            None => baseline
                .is_some_and(|baseline| *baseline != current)
                .then_some(UnbackedReason::Changed),
        }
    };
    item.verifies
        .iter()
        .filter_map(|raw| {
            Some(UnbackedReference {
                item: item.stable_id.clone(),
                upstream: raw.clone(),
                reason: reason_of(raw)?,
            })
        })
        .collect()
}

/// What a `pass` of each of `ids` recorded now verifies: every `verifies`
/// reference of the item with the hash it currently resolves to, `""` for a
/// criterion that was removed. A reference whose hash is not known is left out.
pub fn verified_hashes(
    items: &[TraceItemInput],
    ids: &HashSet<&str>,
) -> HashMap<String, BTreeMap<String, String>> {
    let index = ItemIndex::new(items);
    ids.iter()
        .filter_map(|id| {
            let item = index.by_id.get(id)?;
            let hashes: BTreeMap<String, String> = item
                .verifies
                .iter()
                .filter_map(|raw| Some((raw.clone(), current_upstream_hash(raw, &index)?)))
                .collect();
            (!hashes.is_empty()).then(|| (id.to_string(), hashes))
        })
        .collect()
}

/// The items by `stable_id`.
pub struct ItemIndex<'a> {
    items: &'a [TraceItemInput],
    /// The first definition of each id wins (mirrors `engine::resolve_items`'s
    /// own tie-break — a `duplicate_id` gap, not this module's concern, is
    /// what surfaces the collision).
    by_id: HashMap<&'a str, &'a TraceItemInput>,
}

impl<'a> ItemIndex<'a> {
    pub fn new(items: &'a [TraceItemInput]) -> Self {
        let mut by_id = HashMap::with_capacity(items.len());
        for item in items {
            by_id.entry(item.stable_id.as_str()).or_insert(item);
        }
        Self { items, by_id }
    }

    /// The definition of `id` that has the criterion `label`.
    fn with_criterion(&self, id: &str, label: &str) -> Option<&'a TraceItemInput> {
        let has = |item: &&'a TraceItemInput| item.acceptance_labels.iter().any(|l| l == label);
        let first = self.by_id.get(id).copied()?;
        Some(first).filter(has).or_else(|| {
            self.items
                .iter()
                .filter(|item| item.stable_id == id)
                .find(has)
        })
    }
}

fn link_suspects_and_unbaselined(
    index: &ItemIndex,
    suspects: &mut Vec<Suspect>,
    unbaselined_links: &mut Vec<UnbaselinedLink>,
) {
    let mut ids: Vec<&str> = index.by_id.keys().copied().collect();
    ids.sort_unstable();
    for id in ids {
        let it = index.by_id[id];
        // t-vfix.5: an implicit acceptance item's only "link" is the derived
        // reference to its own acceptance criterion — not an authored link,
        // so it has no baseline and nothing to go suspect. Its re-verify
        // signal is the `result` suspect (its `def_hash` is the AC hash).
        let own_verifies: &[String] = if it.implicit_of.is_some() {
            &[]
        } else {
            &it.verifies
        };
        let refs = it
            .refines
            .iter()
            .map(|r| (r, "refines"))
            .chain(own_verifies.iter().map(|r| (r, "verifies")));
        for (raw_ref, link_type) in refs {
            // A dangling reference (base target doesn't resolve to any item)
            // is already reported as a `dangling` gap elsewhere — not this
            // module's concern, and it can never have a meaningful baseline
            // or current hash, so it is skipped entirely here (neither
            // suspect nor unbaselined).
            let (base, _) = split_ref(raw_ref);
            if !index.by_id.contains_key(base) {
                continue;
            }
            match it.link_baselines.get(raw_ref) {
                None => unbaselined_links.push(UnbaselinedLink {
                    item: id.to_string(),
                    upstream: raw_ref.clone(),
                    link_type,
                    current_hash: resolve_current_upstream_hash(raw_ref, index),
                }),
                Some(baseline) => {
                    if let Some(current) = current_upstream_hash(raw_ref, index) {
                        if &current != baseline {
                            suspects.push(Suspect {
                                kind: SuspectKind::Link,
                                item: id.to_string(),
                                upstream: Some(raw_ref.clone()),
                                task: None,
                                link_type: Some(link_type.to_string()),
                                baseline_hash: baseline.clone(),
                                current_hash: current,
                                actionable: false,
                            });
                        }
                    }
                    // `current == None`: the hash of an existing upstream (or
                    // AC) isn't known — "can't determine", not a suspect.
                }
            }
        }
    }
}

fn task_suspects_and_unbaselined(
    index: &ItemIndex,
    links: &[TaskRequirementLink],
    suspects: &mut Vec<Suspect>,
    unbaselined_tasks: &mut Vec<UnbaselinedTask>,
) {
    for link in links {
        let Some(item) = index.by_id.get(link.stable_id.as_str()) else {
            // Task links to an unresolvable stable_id: nothing to compare
            // against (a `duplicate_id`/dangling data-quality concern lives
            // elsewhere, not here).
            continue;
        };
        match &link.baseline_hash {
            None => unbaselined_tasks.push(UnbaselinedTask {
                task_id: link.task_id.clone(),
                item: link.stable_id.clone(),
                current_hash: item.def_hash.clone(),
            }),
            Some(baseline) => {
                if let Some(current) = &item.def_hash {
                    if current != baseline {
                        suspects.push(Suspect {
                            kind: SuspectKind::Task,
                            item: link.stable_id.clone(),
                            upstream: None,
                            task: Some(link.task_id.clone()),
                            link_type: None,
                            baseline_hash: baseline.clone(),
                            current_hash: current.clone(),
                            actionable: false,
                        });
                    }
                }
            }
        }
    }
}

fn result_suspects(
    index: &ItemIndex,
    runs_latest: &HashMap<String, String>,
    runs_latest_hashes: &HashMap<String, RunResultHashes>,
    suspects: &mut Vec<Suspect>,
) {
    let mut ids: Vec<&String> = runs_latest.keys().collect();
    ids.sort_unstable();
    for id in ids {
        if runs_latest.get(id).map(String::as_str) != Some("pass") {
            continue;
        }
        let Some(item) = index.by_id.get(id.as_str()) else {
            continue;
        };
        let recorded = runs_latest_hashes.get(id);
        // §4.11/E13: prefer `def_hash` when the recorded entry has one, else
        // fall back to `body_hash` (a pre-M2-02 run never had a `def_hash`
        // at all).
        let (baseline, current) = match recorded.and_then(|r| r.def_hash.clone()) {
            Some(recorded_def) => (Some(recorded_def), item.def_hash.clone()),
            None => match recorded.and_then(|r| r.body_hash.clone()) {
                Some(recorded_body) => (Some(recorded_body), item.body_hash.clone()),
                None => (None, None),
            },
        };
        if let (Some(baseline), Some(current)) = (baseline, current) {
            if baseline != current {
                suspects.push(Suspect {
                    kind: SuspectKind::Result,
                    item: (*id).clone(),
                    upstream: None,
                    task: None,
                    link_type: None,
                    baseline_hash: baseline,
                    current_hash: current,
                    actionable: false,
                });
            }
        }
    }
}

/// One `code` suspect per [`TraceInput::code_drift_items`] entry that
/// resolves to an item (an id naming no item has nothing to attach to — a
/// dangling/duplicate concern reported elsewhere). `baseline_hash`/
/// `current_hash` are empty: the hashes live on the item's `CodeRef`s.
fn code_suspects(
    index: &ItemIndex,
    code_drift_items: &HashSet<String>,
    suspects: &mut Vec<Suspect>,
) {
    for id in code_drift_items {
        if !index.by_id.contains_key(id.as_str()) {
            continue;
        }
        suspects.push(Suspect {
            kind: SuspectKind::Code,
            item: id.clone(),
            upstream: None,
            task: None,
            link_type: None,
            baseline_hash: String::new(),
            current_hash: String::new(),
            actionable: false,
        });
    }
}

/// Statuses under which a change of what a task is linked to matters to nobody
/// now: the work has not begun, or is over. A task whose status is not known
/// counts as being worked on.
const SETTLED_STATUSES: [&str; 3] = ["todo", "done", "skipped"];

/// [`Suspect::actionable`] of each of `suspects` (SPEC-SUS-001). Judged one
/// suspect at a time: by item, a changed file would keep the link of a repeated
/// verification among those to act on.
fn actionable_flags(
    input: &TraceInput,
    suspects: &[Suspect],
    unbacked: &[UnbackedReference],
) -> Vec<bool> {
    let in_progress = |task: &str| {
        input
            .task_status
            .get(task)
            .is_none_or(|status| !SETTLED_STATUSES.contains(&status.as_str()))
    };
    let being_implemented: HashSet<&str> = input
        .task_requirement_links
        .iter()
        .filter(|link| link.role == TaskLinkRole::Implements && in_progress(&link.task_id))
        .map(|link| link.stable_id.as_str())
        .collect();
    let unbacked: HashSet<(&str, &str)> = unbacked
        .iter()
        .map(|u| (u.item.as_str(), u.upstream.as_str()))
        .collect();
    suspects
        .iter()
        .map(|s| match s.kind {
            SuspectKind::Link if s.link_type.as_deref() == Some("verifies") => s
                .upstream
                .as_deref()
                .is_some_and(|upstream| unbacked.contains(&(s.item.as_str(), upstream))),
            SuspectKind::Link => being_implemented.contains(s.item.as_str()),
            // A plan item says when the work is done, not what it has to satisfy.
            SuspectKind::Task => {
                !input.plan_item_ids.contains(&s.item) && s.task.as_deref().is_some_and(in_progress)
            }
            // Only a pass becomes one.
            SuspectKind::Result => true,
            SuspectKind::Code => input.runs_latest.get(&s.item).map(String::as_str) == Some("pass"),
        })
        .collect()
}

fn suspect_sort_key(s: &Suspect) -> (u8, &str, &str, &str) {
    let kind = match s.kind {
        SuspectKind::Link => 0,
        SuspectKind::Task => 1,
        SuspectKind::Result => 2,
        SuspectKind::Code => 3,
    };
    (
        kind,
        s.item.as_str(),
        s.upstream.as_deref().unwrap_or(""),
        s.task.as_deref().unwrap_or(""),
    )
}

/// Computes every suspect/unbaselined/reverify entry for one graph build
/// (wiki/260 §3.2). `states` is `TraceGraph::build`'s own memoized-DP output
/// (only `Passing` items are eligible for `reverify`, FR-402).
pub fn compute(input: &TraceInput, states: &HashMap<String, ItemState>) -> SuspectDerivation {
    let index = ItemIndex::new(&input.items);

    let mut suspects = Vec::new();
    let mut unbaselined_links = Vec::new();
    let mut unbaselined_tasks = Vec::new();

    link_suspects_and_unbaselined(&index, &mut suspects, &mut unbaselined_links);
    task_suspects_and_unbaselined(
        &index,
        &input.task_requirement_links,
        &mut suspects,
        &mut unbaselined_tasks,
    );
    result_suspects(
        &index,
        &input.runs_latest,
        &input.runs_latest_hashes,
        &mut suspects,
    );
    code_suspects(&index, &input.code_drift_items, &mut suspects);

    suspects.sort_by(|a, b| suspect_sort_key(a).cmp(&suspect_sort_key(b)));

    let result_suspect_items: HashSet<&str> = suspects
        .iter()
        .filter(|s| s.kind == SuspectKind::Result)
        .map(|s| s.item.as_str())
        .collect();
    let code_suspect_items: HashSet<&str> = suspects
        .iter()
        .filter(|s| s.kind == SuspectKind::Code)
        .map(|s| s.item.as_str())
        .collect();
    let verifies_link_suspect_items: HashSet<&str> = suspects
        .iter()
        .filter(|s| s.kind == SuspectKind::Link && s.link_type.as_deref() == Some("verifies"))
        .map(|s| s.item.as_str())
        .collect();
    let mut unbacked: Vec<UnbackedReference> = index
        .by_id
        .values()
        .filter(|item| states.get(&item.stable_id) == Some(&ItemState::Passing))
        .flat_map(|item| unbacked_references(input, &index, item))
        .collect();
    unbacked.sort_by(|a, b| (&a.item, &a.upstream).cmp(&(&b.item, &b.upstream)));
    unbacked.dedup();
    let unbacked_items: HashSet<&str> = unbacked.iter().map(|u| u.item.as_str()).collect();
    let actionable = actionable_flags(input, &suspects, &unbacked);

    let reverify: HashSet<String> = states
        .iter()
        .filter(|(id, state)| {
            **state == ItemState::Passing
                && (result_suspect_items.contains(id.as_str())
                    || code_suspect_items.contains(id.as_str())
                    || verifies_link_suspect_items.contains(id.as_str())
                    || unbacked_items.contains(id.as_str()))
        })
        .map(|(id, _)| id.clone())
        .collect();
    let outdated: HashSet<String> = reverify
        .iter()
        .filter(|id| {
            result_suspect_items.contains(id.as_str())
                || code_suspect_items.contains(id.as_str())
                || unbacked_items.contains(id.as_str())
        })
        .cloned()
        .collect();

    for (suspect, actionable) in suspects.iter_mut().zip(actionable) {
        suspect.actionable = actionable;
    }

    let unbaselined = UnbaselinedCounts {
        links: unbaselined_links.len(),
        tasks: unbaselined_tasks.len(),
    };

    SuspectDerivation {
        suspects,
        unbaselined,
        unbaselined_links,
        unbaselined_tasks,
        reverify,
        unbacked,
        outdated,
    }
}

#[cfg(test)]
mod tests;
