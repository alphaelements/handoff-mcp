//! Unit tests for [`super::compute`] (wiki/260-vmodel-m2-design.md §3.2,
//! M2-05): the 3 suspect kinds, unbaselined, and reverify.

use std::collections::{BTreeMap, HashMap};

use super::*;
use crate::trace::types::{TaskLinkRole, TaskRequirementLink};

fn item(id: &str) -> TraceItemInput {
    TraceItemInput {
        stable_id: id.to_string(),
        doc_id: "doc".to_string(),
        layer: Some("requirement".to_string()),
        refines: Vec::new(),
        verifies: Vec::new(),
        method: None,
        has_test_refs: false,
        acceptance_labels: Vec::new(),
        ac_hashes: Default::default(),
        implicit_of: None,
        derived: false,
        waived_axes: Vec::new(),
        def_hash: None,
        body_hash: None,
        link_baselines: BTreeMap::new(),
        needs: None,
        approval: "draft".to_string(),
        tree: Default::default(),
    }
}

fn states(pairs: &[(&str, ItemState)]) -> HashMap<String, ItemState> {
    pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

#[test]
fn link_suspect_when_upstream_def_hash_changed_since_baseline() {
    let upstream = TraceItemInput {
        def_hash: Some("new-hash".to_string()),
        ..item("REQ-001")
    };
    let mut baselines = BTreeMap::new();
    baselines.insert("REQ-001".to_string(), "old-hash".to_string());
    let child = TraceItemInput {
        refines: vec!["REQ-001".to_string()],
        link_baselines: baselines,
        ..item("SPEC-001")
    };
    let input = TraceInput {
        items: vec![upstream, child],
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert_eq!(out.suspects.len(), 1);
    let s = &out.suspects[0];
    assert_eq!(s.kind, SuspectKind::Link);
    assert_eq!(s.item, "SPEC-001");
    assert_eq!(s.upstream.as_deref(), Some("REQ-001"));
    assert_eq!(s.link_type.as_deref(), Some("refines"));
    assert_eq!(s.baseline_hash, "old-hash");
    assert_eq!(s.current_hash, "new-hash");
    assert_eq!(out.unbaselined, UnbaselinedCounts::default());
}

#[test]
fn link_not_suspect_when_current_hash_matches_baseline() {
    let upstream = TraceItemInput {
        def_hash: Some("same-hash".to_string()),
        ..item("REQ-001")
    };
    let mut baselines = BTreeMap::new();
    baselines.insert("REQ-001".to_string(), "same-hash".to_string());
    let child = TraceItemInput {
        refines: vec!["REQ-001".to_string()],
        link_baselines: baselines,
        ..item("SPEC-001")
    };
    let input = TraceInput {
        items: vec![upstream, child],
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert!(out.suspects.is_empty());
}

#[test]
fn unbaselined_link_is_not_a_suspect() {
    // A reference present in `refines` but absent from `link_baselines`
    // (e.g. an M1-era link, §7) is counted as unbaselined, never a suspect.
    let upstream = TraceItemInput {
        def_hash: Some("hash".to_string()),
        ..item("REQ-001")
    };
    let child = TraceItemInput {
        refines: vec!["REQ-001".to_string()],
        ..item("SPEC-001")
    };
    let input = TraceInput {
        items: vec![upstream, child],
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert!(out.suspects.is_empty());
    assert_eq!(out.unbaselined.links, 1);
    assert_eq!(out.unbaselined_links.len(), 1);
    assert_eq!(out.unbaselined_links[0].item, "SPEC-001");
    assert_eq!(out.unbaselined_links[0].upstream, "REQ-001");
    assert_eq!(
        out.unbaselined_links[0].current_hash.as_deref(),
        Some("hash")
    );
}

#[test]
fn ac_level_link_resolves_against_the_implicit_items_def_hash() {
    // `REQ-001#AC1`'s own `def_hash` mirrors `ac_hash(REQ-001, AC1)` by
    // construction (§2.4/§2.5 step 4) — an AC-level reference's *current*
    // hash resolves through that implicit item, not through the parent's
    // own (whole-item) `def_hash`.
    let parent = TraceItemInput {
        def_hash: Some("parent-hash".to_string()),
        acceptance_labels: vec!["AC1".to_string()],
        ..item("REQ-001")
    };
    let implicit = TraceItemInput {
        def_hash: Some("ac1-hash-v2".to_string()),
        ..item("REQ-001#AC1")
    };
    let mut baselines = BTreeMap::new();
    baselines.insert("REQ-001#AC1".to_string(), "ac1-hash-v1".to_string());
    let verifier = TraceItemInput {
        verifies: vec!["REQ-001#AC1".to_string()],
        link_baselines: baselines,
        ..item("AT-001")
    };
    let input = TraceInput {
        items: vec![parent, implicit, verifier],
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert_eq!(out.suspects.len(), 1);
    let s = &out.suspects[0];
    assert_eq!(s.kind, SuspectKind::Link);
    assert_eq!(s.item, "AT-001");
    assert_eq!(s.upstream.as_deref(), Some("REQ-001#AC1"));
    assert_eq!(s.baseline_hash, "ac1-hash-v1");
    assert_eq!(s.current_hash, "ac1-hash-v2");
}

#[test]
fn ac_level_link_cannot_be_determined_without_an_implicit_item() {
    // implicit_acceptance disabled (or the implicit item was never synced):
    // no `REQ-001#AC1` item exists to resolve the current ac_hash against —
    // "can't determine", not a suspect, and not unbaselined either (it *has*
    // a baseline, we just can't check it right now).
    let parent = TraceItemInput {
        def_hash: Some("parent-hash".to_string()),
        acceptance_labels: vec!["AC1".to_string()],
        ..item("REQ-001")
    };
    let mut baselines = BTreeMap::new();
    baselines.insert("REQ-001#AC1".to_string(), "ac1-hash-v1".to_string());
    let verifier = TraceItemInput {
        verifies: vec!["REQ-001#AC1".to_string()],
        link_baselines: baselines,
        ..item("AT-001")
    };
    let input = TraceInput {
        items: vec![parent, verifier],
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert!(out.suspects.is_empty());
    assert_eq!(out.unbaselined, UnbaselinedCounts::default());
}

#[test]
fn ac_level_link_to_a_removed_criterion_is_suspect_and_never_answered() {
    // SPEC-VFY-017: AC1 is gone (its parent lists the criteria it has), so a
    // pass that verified it backs nothing any more, whatever was recorded.
    let input = TraceInput {
        items: vec![
            TraceItemInput {
                acceptance_labels: vec!["AC2".to_string()],
                ..item("REQ-001")
            },
            TraceItemInput {
                verifies: vec!["REQ-001#AC1".to_string()],
                link_baselines: BTreeMap::from([("REQ-001#AC1".to_string(), "v1".to_string())]),
                ..item("AT-001")
            },
        ],
        runs_latest_verified_hashes: HashMap::from([(
            "AT-001".to_string(),
            BTreeMap::from([("REQ-001#AC1".to_string(), "v1".to_string())]),
        )]),
        ..Default::default()
    };

    let out = compute(&input, &states(&[("AT-001", ItemState::Passing)]));

    assert_eq!(out.suspects.len(), 1, "{:?}", out.suspects);
    assert_eq!(out.suspects[0].kind, SuspectKind::Link);
    assert_eq!(out.suspects[0].upstream.as_deref(), Some("REQ-001#AC1"));
    assert_eq!(out.suspects[0].baseline_hash, "v1");
    assert_eq!(out.suspects[0].current_hash, "");
    assert!(out.outdated.contains("AT-001"));
}

#[test]
fn ac_level_link_resolves_against_the_parents_stored_ac_hash_without_an_implicit_item() {
    // t-vfix.6: a profile without `implicit_acceptance` has no `REQ-001#AC1`
    // item, yet an authored `verifies: REQ-001#AC1` must still go suspect
    // when AC1's text changes — the parent carries each criterion's
    // `ac_hash`.
    let parent = TraceItemInput {
        def_hash: Some("parent-hash".to_string()),
        acceptance_labels: vec!["AC1".to_string(), "AC2".to_string()],
        ac_hashes: [
            ("AC1".to_string(), "ac1-v2".to_string()),
            ("AC2".to_string(), "ac2-v1".to_string()),
        ]
        .into_iter()
        .collect(),
        ..item("REQ-001")
    };
    let verifier = TraceItemInput {
        verifies: vec!["REQ-001#AC1".to_string(), "REQ-001#AC2".to_string()],
        link_baselines: [
            ("REQ-001#AC1".to_string(), "ac1-v1".to_string()),
            ("REQ-001#AC2".to_string(), "ac2-v1".to_string()),
        ]
        .into_iter()
        .collect(),
        ..item("AT-001")
    };
    let input = TraceInput {
        items: vec![parent, verifier],
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert_eq!(out.suspects.len(), 1, "{:?}", out.suspects);
    let s = &out.suspects[0];
    assert_eq!(s.item, "AT-001");
    assert_eq!(s.upstream.as_deref(), Some("REQ-001#AC1"));
    assert_eq!(s.baseline_hash, "ac1-v1");
    assert_eq!(s.current_hash, "ac1-v2");
    assert_eq!(out.unbaselined, UnbaselinedCounts::default());
}

#[test]
fn implicit_acceptance_item_has_no_suspect_or_unbaselined_link_for_its_own_ac_reference() {
    // t-vfix.5: the implicit item `REQ-001#AC1` "verifies" `REQ-001#AC1`
    // only in the adapter's derived form; that is not a real link, so it
    // is neither a suspect (the item compared against its own hash) nor
    // unbaselined (it never has a baseline).
    let parent = TraceItemInput {
        def_hash: Some("parent-hash".to_string()),
        acceptance_labels: vec!["AC1".to_string()],
        ac_hashes: [("AC1".to_string(), "ac1-v2".to_string())]
            .into_iter()
            .collect(),
        ..item("REQ-001")
    };
    let implicit = TraceItemInput {
        verifies: vec!["REQ-001#AC1".to_string()],
        implicit_of: Some("REQ-001".to_string()),
        def_hash: Some("ac1-v2".to_string()),
        ..item("REQ-001#AC1")
    };
    let input = TraceInput {
        items: vec![parent, implicit],
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert!(out.suspects.is_empty(), "{:?}", out.suspects);
    assert_eq!(out.unbaselined, UnbaselinedCounts::default());
    assert!(out.unbaselined_links.is_empty());
}

#[test]
fn passing_implicit_item_whose_ac_changed_is_reverify_through_its_result_suspect() {
    // The re-verify signal an implicit item used to get from its
    // self-referential link suspect now comes from the result suspect: the
    // recorded `def_hash` (the AC hash at run time) differs from today's.
    let parent = TraceItemInput {
        def_hash: Some("parent-hash".to_string()),
        acceptance_labels: vec!["AC1".to_string()],
        ..item("REQ-001")
    };
    let implicit = TraceItemInput {
        verifies: vec!["REQ-001#AC1".to_string()],
        implicit_of: Some("REQ-001".to_string()),
        def_hash: Some("ac1-v2".to_string()),
        ..item("REQ-001#AC1")
    };
    let mut runs_latest = HashMap::new();
    runs_latest.insert("REQ-001#AC1".to_string(), "pass".to_string());
    let mut hashes = HashMap::new();
    hashes.insert(
        "REQ-001#AC1".to_string(),
        RunResultHashes {
            def_hash: Some("ac1-v1".to_string()),
            body_hash: None,
        },
    );
    let input = TraceInput {
        items: vec![parent, implicit],
        runs_latest,
        runs_latest_hashes: hashes,
        ..Default::default()
    };

    let out = compute(&input, &states(&[("REQ-001#AC1", ItemState::Passing)]));

    assert!(out.reverify.contains("REQ-001#AC1"));
}

#[test]
fn task_suspect_when_linked_items_def_hash_changed() {
    let item = TraceItemInput {
        def_hash: Some("v2".to_string()),
        ..item("REQ-001")
    };
    let input = TraceInput {
        items: vec![item],
        task_requirement_links: vec![TaskRequirementLink {
            task_id: "t1".to_string(),
            stable_id: "REQ-001".to_string(),
            role: TaskLinkRole::Implements,
            baseline_hash: Some("v1".to_string()),
        }],
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert_eq!(out.suspects.len(), 1);
    let s = &out.suspects[0];
    assert_eq!(s.kind, SuspectKind::Task);
    assert_eq!(s.item, "REQ-001");
    assert_eq!(s.task.as_deref(), Some("t1"));
    assert_eq!(s.baseline_hash, "v1");
    assert_eq!(s.current_hash, "v2");
}

#[test]
fn unbaselined_task_link_is_not_a_suspect() {
    let item = TraceItemInput {
        def_hash: Some("v1".to_string()),
        ..item("REQ-001")
    };
    let input = TraceInput {
        items: vec![item],
        task_requirement_links: vec![TaskRequirementLink {
            task_id: "t1".to_string(),
            stable_id: "REQ-001".to_string(),
            role: TaskLinkRole::Implements,
            baseline_hash: None,
        }],
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert!(out.suspects.is_empty());
    assert_eq!(out.unbaselined.tasks, 1);
    assert_eq!(out.unbaselined_tasks[0].task_id, "t1");
    assert_eq!(out.unbaselined_tasks[0].item, "REQ-001");
    assert_eq!(out.unbaselined_tasks[0].current_hash.as_deref(), Some("v1"));
}

#[test]
fn result_suspect_when_passing_runs_def_hash_no_longer_matches() {
    let verifier = TraceItemInput {
        def_hash: Some("v2".to_string()),
        ..item("AT-001")
    };
    let mut runs_latest = HashMap::new();
    runs_latest.insert("AT-001".to_string(), "pass".to_string());
    let mut runs_latest_hashes = HashMap::new();
    runs_latest_hashes.insert(
        "AT-001".to_string(),
        RunResultHashes {
            def_hash: Some("v1".to_string()),
            body_hash: None,
        },
    );
    let input = TraceInput {
        items: vec![verifier],
        runs_latest,
        runs_latest_hashes,
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert_eq!(out.suspects.len(), 1);
    let s = &out.suspects[0];
    assert_eq!(s.kind, SuspectKind::Result);
    assert_eq!(s.item, "AT-001");
    assert_eq!(s.baseline_hash, "v1");
    assert_eq!(s.current_hash, "v2");
}

#[test]
fn result_not_suspect_when_latest_is_not_pass() {
    let verifier = TraceItemInput {
        def_hash: Some("v2".to_string()),
        ..item("AT-001")
    };
    let mut runs_latest = HashMap::new();
    runs_latest.insert("AT-001".to_string(), "fail".to_string());
    let mut runs_latest_hashes = HashMap::new();
    runs_latest_hashes.insert(
        "AT-001".to_string(),
        RunResultHashes {
            def_hash: Some("v1".to_string()),
            body_hash: None,
        },
    );
    let input = TraceInput {
        items: vec![verifier],
        runs_latest,
        runs_latest_hashes,
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert!(out.suspects.is_empty());
}

#[test]
fn result_falls_back_to_body_hash_when_recorded_def_hash_absent() {
    // A pre-M2-02 run never had a `def_hash` at all (§7/E13).
    let verifier = TraceItemInput {
        body_hash: Some("b2".to_string()),
        ..item("AT-001")
    };
    let mut runs_latest = HashMap::new();
    runs_latest.insert("AT-001".to_string(), "pass".to_string());
    let mut runs_latest_hashes = HashMap::new();
    runs_latest_hashes.insert(
        "AT-001".to_string(),
        RunResultHashes {
            def_hash: None,
            body_hash: Some("b1".to_string()),
        },
    );
    let input = TraceInput {
        items: vec![verifier],
        runs_latest,
        runs_latest_hashes,
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert_eq!(out.suspects.len(), 1);
    assert_eq!(out.suspects[0].baseline_hash, "b1");
    assert_eq!(out.suspects[0].current_hash, "b2");
}

#[test]
fn reverify_when_passing_item_has_its_own_result_suspect() {
    let verifier = TraceItemInput {
        def_hash: Some("v2".to_string()),
        ..item("AT-001")
    };
    let mut runs_latest = HashMap::new();
    runs_latest.insert("AT-001".to_string(), "pass".to_string());
    let mut runs_latest_hashes = HashMap::new();
    runs_latest_hashes.insert(
        "AT-001".to_string(),
        RunResultHashes {
            def_hash: Some("v1".to_string()),
            body_hash: None,
        },
    );
    let input = TraceInput {
        items: vec![verifier],
        runs_latest,
        runs_latest_hashes,
        ..Default::default()
    };

    let out = compute(&input, &states(&[("AT-001", ItemState::Passing)]));

    assert!(out.reverify.contains("AT-001"));
}

#[test]
fn reverify_when_passing_verifier_has_a_suspect_verifies_link() {
    let upstream = TraceItemInput {
        def_hash: Some("new-hash".to_string()),
        ..item("REQ-001")
    };
    let mut baselines = BTreeMap::new();
    baselines.insert("REQ-001".to_string(), "old-hash".to_string());
    let verifier = TraceItemInput {
        verifies: vec!["REQ-001".to_string()],
        link_baselines: baselines,
        ..item("AT-001")
    };
    let input = TraceInput {
        items: vec![upstream, verifier],
        ..Default::default()
    };

    let out = compute(&input, &states(&[("AT-001", ItemState::Passing)]));

    assert!(out.reverify.contains("AT-001"));
}

#[test]
fn reverify_not_set_for_a_refines_only_link_suspect_on_a_passing_item() {
    // FR-402: reverify only looks at `verifies` links, not `refines`.
    let upstream = TraceItemInput {
        def_hash: Some("new-hash".to_string()),
        ..item("REQ-001")
    };
    let mut baselines = BTreeMap::new();
    baselines.insert("REQ-001".to_string(), "old-hash".to_string());
    let child = TraceItemInput {
        refines: vec!["REQ-001".to_string()],
        link_baselines: baselines,
        ..item("SPEC-001")
    };
    let input = TraceInput {
        items: vec![upstream, child],
        ..Default::default()
    };

    let out = compute(&input, &states(&[("SPEC-001", ItemState::Passing)]));

    assert!(!out.reverify.contains("SPEC-001"));
}

#[test]
fn reverify_not_set_when_item_is_not_passing() {
    let verifier = TraceItemInput {
        def_hash: Some("v2".to_string()),
        ..item("AT-001")
    };
    let mut runs_latest = HashMap::new();
    runs_latest.insert("AT-001".to_string(), "pass".to_string());
    let mut runs_latest_hashes = HashMap::new();
    runs_latest_hashes.insert(
        "AT-001".to_string(),
        RunResultHashes {
            def_hash: Some("v1".to_string()),
            body_hash: None,
        },
    );
    let input = TraceInput {
        items: vec![verifier],
        runs_latest,
        runs_latest_hashes,
        ..Default::default()
    };

    // Not marked Passing in `states` (e.g. failing elsewhere) — not
    // eligible for reverify regardless of its own result suspect.
    let out = compute(&input, &states(&[("AT-001", ItemState::Failing)]));

    assert!(!out.reverify.contains("AT-001"));
}

#[test]
fn dangling_refines_target_is_neither_suspect_nor_unbaselined() {
    let child = TraceItemInput {
        refines: vec!["REQ-999".to_string()],
        ..item("SPEC-001")
    };
    let input = TraceInput {
        items: vec![child],
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert!(out.suspects.is_empty());
    assert_eq!(out.unbaselined, UnbaselinedCounts::default());
}

#[test]
fn code_suspect_emitted_for_each_code_drift_item() {
    let input = TraceInput {
        items: vec![item("SPEC-001"), item("SPEC-002")],
        code_drift_items: ["SPEC-001".to_string()].into_iter().collect(),
        ..Default::default()
    };

    let out = compute(&input, &HashMap::new());

    assert_eq!(out.suspects.len(), 1);
    let s = &out.suspects[0];
    assert_eq!(s.kind, SuspectKind::Code);
    assert_eq!(s.item, "SPEC-001");
    assert!(s.upstream.is_none() && s.task.is_none() && s.link_type.is_none());
}

#[test]
fn code_drift_item_not_resolving_to_an_item_is_ignored() {
    let input = TraceInput {
        items: vec![item("SPEC-001")],
        code_drift_items: ["GHOST-9".to_string()].into_iter().collect(),
        ..Default::default()
    };

    assert!(compute(&input, &HashMap::new()).suspects.is_empty());
}

#[test]
fn code_suspect_adds_passing_item_to_reverify_but_not_a_failing_one() {
    let input = TraceInput {
        items: vec![item("AT-001"), item("AT-002")],
        code_drift_items: ["AT-001".to_string(), "AT-002".to_string()]
            .into_iter()
            .collect(),
        ..Default::default()
    };

    let out = compute(
        &input,
        &states(&[
            ("AT-001", ItemState::Passing),
            ("AT-002", ItemState::Failing),
        ]),
    );

    assert!(out.reverify.contains("AT-001"));
    assert!(!out.reverify.contains("AT-002"));
}

#[test]
fn no_code_drift_items_means_no_code_suspects() {
    let input = TraceInput {
        items: vec![item("AT-001")],
        ..Default::default()
    };

    let out = compute(&input, &states(&[("AT-001", ItemState::Passing)]));

    assert!(out.suspects.is_empty());
    assert!(out.reverify.is_empty());
}

// -- SPEC-VFY-017: what a recorded pass verified --

/// `AT-001` passes and verifies `REQ-001` and `REQ-001#AC1`; both changed
/// since the links were baselined. `verified` is what the pass recorded.
fn changed_requirement(verified: &[(&str, &str)]) -> TraceInput {
    let requirement = TraceItemInput {
        def_hash: Some("req-v2".to_string()),
        acceptance_labels: vec!["AC1".to_string()],
        ac_hashes: BTreeMap::from([("AC1".to_string(), "ac-v2".to_string())]),
        ..item("REQ-001")
    };
    let verifier = TraceItemInput {
        verifies: vec!["REQ-001".to_string(), "REQ-001#AC1".to_string()],
        link_baselines: BTreeMap::from([
            ("REQ-001".to_string(), "req-v1".to_string()),
            ("REQ-001#AC1".to_string(), "ac-v1".to_string()),
        ]),
        ..item("AT-001")
    };
    let verified: BTreeMap<String, String> = verified
        .iter()
        .map(|(upstream, hash)| (upstream.to_string(), hash.to_string()))
        .collect();
    TraceInput {
        items: vec![requirement, verifier],
        runs_latest: HashMap::from([("AT-001".to_string(), "pass".to_string())]),
        runs_latest_verified_hashes: HashMap::from([("AT-001".to_string(), verified)]),
        ..Default::default()
    }
}

#[test]
fn a_pass_recorded_against_the_current_upstream_answers_the_link_mark() {
    let input = changed_requirement(&[("REQ-001", "req-v2"), ("REQ-001#AC1", "ac-v2")]);
    let out = compute(&input, &states(&[("AT-001", ItemState::Passing)]));

    assert!(out.outdated.is_empty(), "{:?}", out.outdated);
    // The link is still to be reviewed.
    assert!(out.reverify.contains("AT-001"));
    assert_eq!(out.suspects.len(), 2);
}

#[test]
fn a_link_mark_is_unanswered_unless_every_changed_upstream_was_verified() {
    for verified in [
        &[][..],
        &[("REQ-001", "req-v1"), ("REQ-001#AC1", "ac-v1")][..],
        &[("REQ-001", "req-v2")][..],
    ] {
        let input = changed_requirement(verified);
        let out = compute(&input, &states(&[("AT-001", ItemState::Passing)]));
        assert!(out.outdated.contains("AT-001"), "{verified:?}");
    }
}

#[test]
fn a_reference_added_after_the_result_is_not_verified_by_it() {
    let passing = states(&[("AT-001", ItemState::Passing)]);
    let mut input = changed_requirement(&[("REQ-001", "req-v2")]);
    // Baselined as it is now, as for a reference that was just written.
    input.items[1].link_baselines = BTreeMap::from([
        ("REQ-001".to_string(), "req-v2".to_string()),
        ("REQ-001#AC1".to_string(), "ac-v2".to_string()),
    ]);
    let out = compute(&input, &passing);
    assert!(out.suspects.is_empty(), "{:?}", out.suspects);
    assert!(out.reverify.contains("AT-001") && out.outdated.contains("AT-001"));

    // An older result does not say what it verified: nothing is concluded.
    input.runs_latest_verified_hashes.clear();
    let out = compute(&input, &passing);
    assert!(out.reverify.is_empty() && out.outdated.is_empty());
}

/// Judged without a baseline too: the verifying document may have been saved
/// before the requirement was.
#[test]
fn what_a_result_verified_is_compared_without_a_baseline() {
    let reasons = |verified: &[(&str, &str)], labels: &[&str]| {
        let mut input = changed_requirement(verified);
        input.items[1].link_baselines.clear();
        input.items[0].acceptance_labels = labels.iter().map(|l| l.to_string()).collect();
        let out = compute(&input, &states(&[("AT-001", ItemState::Passing)]));
        assert_eq!(out.outdated.contains("AT-001"), !out.unbacked.is_empty());
        out.unbacked
            .into_iter()
            .map(|u| (u.upstream, u.reason))
            .collect::<Vec<_>>()
    };
    let ac1 = |reason| vec![("REQ-001#AC1".to_string(), reason)];
    let req = ("REQ-001", "req-v2");
    use UnbackedReason::*;

    assert_eq!(reasons(&[req, ("REQ-001#AC1", "ac-v2")], &["AC1"]), []);
    assert_eq!(
        reasons(&[req, ("REQ-001#AC1", "ac-v1")], &["AC1"]),
        ac1(Changed)
    );
    // Written after the result.
    assert_eq!(
        reasons(&[req, ("REQ-001#AC1", "")], &["AC1"]),
        ac1(AddedLater)
    );
    assert_eq!(
        reasons(&[req, ("REQ-001#AC1", "ac-v1")], &["AC2"]),
        ac1(CriterionRemoved)
    );
    // Never existed: such a reference verifies the whole item.
    assert_eq!(reasons(&[req, ("REQ-001#AC1", "")], &["AC2"]), []);
}

#[test]
fn result_and_code_marks_are_not_answered_by_what_was_verified() {
    let verified = [("REQ-001", "req-v2"), ("REQ-001#AC1", "ac-v2")];
    let passing = states(&[("AT-001", ItemState::Passing)]);

    let mut result = changed_requirement(&verified);
    result.items[1].def_hash = Some("at-v2".to_string());
    result.runs_latest_hashes.insert(
        "AT-001".to_string(),
        RunResultHashes {
            def_hash: Some("at-v1".to_string()),
            body_hash: None,
        },
    );
    assert!(compute(&result, &passing).outdated.contains("AT-001"));

    let mut code = changed_requirement(&verified);
    code.code_drift_items.insert("AT-001".to_string());
    assert!(compute(&code, &passing).outdated.contains("AT-001"));
}

#[test]
fn verified_hashes_are_the_current_ones_and_empty_for_a_criterion_there_is_not() {
    let requirement = TraceItemInput {
        def_hash: Some("req".to_string()),
        acceptance_labels: vec!["AC1".to_string()],
        ac_hashes: BTreeMap::from([("AC1".to_string(), "ac".to_string())]),
        ..item("REQ-001")
    };
    let verifier = TraceItemInput {
        verifies: ["REQ-001", "REQ-001#AC1", "REQ-001#AC9", "REQ-404"]
            .map(str::to_string)
            .to_vec(),
        ..item("AT-001")
    };
    let items = [requirement, verifier];

    let verified = verified_hashes(&items, &HashSet::from(["AT-001", "REQ-001", "AT-404"]));

    assert_eq!(
        verified,
        HashMap::from([(
            "AT-001".to_string(),
            BTreeMap::from([
                ("REQ-001".to_string(), "req".to_string()),
                ("REQ-001#AC1".to_string(), "ac".to_string()),
                ("REQ-001#AC9".to_string(), String::new()),
            ])
        )])
    );
}

/// `SPEC-001` refines and `ST-001` verifies `REQ-001`, which changed after both
/// links and the link of task `t1` were made.
fn changed_with_a_task(linked_item: &str, role: TaskLinkRole, status: Option<&str>) -> TraceInput {
    let baselines = BTreeMap::from([("REQ-001".to_string(), "old".to_string())]);
    TraceInput {
        items: vec![
            TraceItemInput {
                def_hash: Some("new".to_string()),
                ..item("REQ-001")
            },
            TraceItemInput {
                refines: vec!["REQ-001".to_string()],
                link_baselines: baselines.clone(),
                def_hash: Some("spec".to_string()),
                ..item("SPEC-001")
            },
            TraceItemInput {
                verifies: vec!["REQ-001".to_string()],
                link_baselines: baselines,
                def_hash: Some("test".to_string()),
                ..item("ST-001")
            },
        ],
        task_requirement_links: vec![TaskRequirementLink {
            task_id: "t1".to_string(),
            stable_id: linked_item.to_string(),
            role,
            baseline_hash: Some("old".to_string()),
        }],
        task_status: status
            .map(|s| ("t1".to_string(), s.to_string()))
            .into_iter()
            .collect(),
        ..Default::default()
    }
}

/// The suspects to act on, as `kind item`.
fn to_act_on(input: &TraceInput, states: &HashMap<String, ItemState>) -> Vec<String> {
    compute(input, states)
        .suspects
        .iter()
        .filter(|s| s.actionable)
        .map(|s| format!("{:?} {}", s.kind, s.item))
        .collect()
}

#[test]
fn a_change_matters_to_a_task_only_while_it_is_being_worked_on() {
    for (status, expected) in [
        (Some("todo"), false),
        (Some("in_progress"), true),
        (Some("review"), true),
        (Some("blocked"), true),
        (Some("done"), false),
        (Some("skipped"), false),
        (None, true),
    ] {
        let input = changed_with_a_task("REQ-001", TaskLinkRole::Implements, status);
        let out = to_act_on(&input, &HashMap::new());
        assert_eq!(
            out.contains(&"Task REQ-001".to_string()),
            expected,
            "{status:?}: {out:?}"
        );

        let input = changed_with_a_task("SPEC-001", TaskLinkRole::Implements, status);
        let out = to_act_on(&input, &HashMap::new());
        assert_eq!(
            out.contains(&"Link SPEC-001".to_string()),
            expected,
            "{status:?}: {out:?}"
        );
    }
}

#[test]
fn the_upstream_of_a_spec_matters_to_who_implements_it_not_to_who_runs_it() {
    let input = changed_with_a_task("SPEC-001", TaskLinkRole::Executes, Some("in_progress"));
    let out = to_act_on(&input, &HashMap::new());
    assert!(!out.contains(&"Link SPEC-001".to_string()), "{out:?}");
}

#[test]
fn a_change_of_the_plan_is_nothing_to_act_on() {
    let mut input = changed_with_a_task("REQ-001", TaskLinkRole::Implements, Some("in_progress"));
    input.plan_item_ids = ["REQ-001".to_string()].into();
    assert_eq!(to_act_on(&input, &HashMap::new()), Vec::<String>::new());
}

#[test]
fn a_verification_never_run_has_nothing_to_repeat() {
    let input = changed_with_a_task("SPEC-001", TaskLinkRole::Implements, Some("todo"));
    let not_run = states(&[("ST-001", ItemState::NotRun)]);
    assert_eq!(to_act_on(&input, &not_run), Vec::<String>::new());
    let passing = states(&[("ST-001", ItemState::Passing)]);
    assert_eq!(to_act_on(&input, &passing), ["Link ST-001"]);
}

#[test]
fn a_repeated_verification_ends_its_link_mark_though_a_file_changed_too() {
    let mut input = changed_with_a_task("SPEC-001", TaskLinkRole::Implements, Some("todo"));
    input.runs_latest = HashMap::from([("ST-001".to_string(), "pass".to_string())]);
    input.runs_latest_verified_hashes = HashMap::from([(
        "ST-001".to_string(),
        BTreeMap::from([("REQ-001".to_string(), "new".to_string())]),
    )]);
    input.code_drift_items = ["ST-001".to_string()].into();
    let passing = states(&[("ST-001", ItemState::Passing)]);
    assert_eq!(to_act_on(&input, &passing), ["Code ST-001"]);
}

#[test]
fn a_pass_of_an_older_definition_matters_whatever_the_state() {
    let mut input = changed_with_a_task("SPEC-001", TaskLinkRole::Implements, Some("todo"));
    input.runs_latest = HashMap::from([("SPEC-001".to_string(), "pass".to_string())]);
    input.runs_latest_hashes = HashMap::from([(
        "SPEC-001".to_string(),
        RunResultHashes {
            def_hash: Some("before".to_string()),
            body_hash: None,
        },
    )]);
    let uncovered = states(&[("SPEC-001", ItemState::Uncovered)]);
    assert_eq!(to_act_on(&input, &uncovered), ["Result SPEC-001"]);
}

#[test]
fn a_changed_file_matters_to_a_pass_only() {
    let mut input = changed_with_a_task("SPEC-001", TaskLinkRole::Implements, Some("todo"));
    input.code_drift_items = ["SPEC-001".to_string()].into();
    assert_eq!(to_act_on(&input, &HashMap::new()), Vec::<String>::new());
    input.runs_latest = HashMap::from([("SPEC-001".to_string(), "pass".to_string())]);
    assert_eq!(to_act_on(&input, &HashMap::new()), ["Code SPEC-001"]);
}
