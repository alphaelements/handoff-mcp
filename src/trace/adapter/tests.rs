use std::collections::HashMap;

use super::*;
use crate::storage::docs::model::{DocMetadata, SubItem, Verification, VerificationItem};
use crate::storage::runs::LatestItemResult;
use crate::storage::tasks::TaskLink;

fn sub_item(stable_id: &str, layer: Option<&str>) -> SubItem {
    SubItem {
        stable_id: Some(stable_id.to_string()),
        layer: layer.map(str::to_string),
        ..Default::default()
    }
}

fn doc_with_items(id: &str, layer: Option<&str>, sub_items: Vec<SubItem>) -> DocMetadata {
    let mut doc = DocMetadata::new(
        id.to_string(),
        format!("{id}-slug"),
        "Doc".to_string(),
        "spec".to_string(),
        "2026-09-27T00:00:00Z".to_string(),
    );
    doc.layer = layer.map(str::to_string);
    doc.verification = Some(Verification {
        status: "pending".to_string(),
        created_at: "2026-09-27T00:00:00Z".to_string(),
        updated_at: "2026-09-27T00:00:00Z".to_string(),
        items: vec![VerificationItem {
            fragment_seq: None,
            heading: "section".to_string(),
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
    doc
}

fn task(id: &str, task_links: Vec<TaskLink>) -> crate::storage::tasks::TaskData {
    crate::storage::tasks::TaskData {
        id: id.to_string(),
        title: id.to_string(),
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
        extra: HashMap::new(),
    }
}

#[test]
fn collect_trace_items_uses_item_layer_override_then_falls_back_to_doc_layer() {
    let doc = doc_with_items(
        "doc-1",
        Some("basic_spec"),
        vec![
            sub_item("SPEC-1", None),
            sub_item("AT-1", Some("acceptance")),
        ],
    );
    let items = collect_trace_items(&[doc]);
    let spec = items.iter().find(|i| i.stable_id == "SPEC-1").unwrap();
    assert_eq!(spec.layer.as_deref(), Some("basic_spec"));
    let at = items.iter().find(|i| i.stable_id == "AT-1").unwrap();
    assert_eq!(at.layer.as_deref(), Some("acceptance"));
}

/// M3-04/M3-03 (wiki/270-vmodel-m3-design.md §2.3/§3.3, FR-406):
/// `collect_trace_items` resolves each item's `approval` the same way
/// the canonical `approval_str` does — `SubItem.approval`
/// when `Some`, else the M2 E12 read-mapping of `SubItem.status`.
#[test]
fn collect_trace_items_resolves_approval_with_the_priority_rule() {
    let explicit_review = SubItem {
        approval: Some("review".to_string()),
        status: "verified".to_string(), // must be ignored: `approval` wins.
        ..sub_item("REQ-1", None)
    };
    let fallback_from_verified_status = SubItem {
        approval: None,
        status: "verified".to_string(),
        ..sub_item("REQ-2", None)
    };
    let fallback_from_pending_status = SubItem {
        approval: None,
        status: "pending".to_string(),
        ..sub_item("REQ-3", None)
    };
    let doc = doc_with_items(
        "doc-1",
        Some("requirement"),
        vec![
            explicit_review,
            fallback_from_verified_status,
            fallback_from_pending_status,
        ],
    );
    let items = collect_trace_items(&[doc]);
    let approval_of = |id: &str| {
        items
            .iter()
            .find(|i| i.stable_id == id)
            .unwrap()
            .approval
            .clone()
    };
    assert_eq!(approval_of("REQ-1"), "review");
    assert_eq!(approval_of("REQ-2"), "approved");
    assert_eq!(approval_of("REQ-3"), "draft");
}

#[test]
fn collect_layer_doc_ids_only_includes_docs_with_frontmatter_layer_set() {
    let with_layer = doc_with_items("doc-1", Some("requirement"), vec![]);
    let without_layer = doc_with_items("doc-2", None, vec![]);
    let ids = collect_layer_doc_ids(&[with_layer, without_layer]);
    assert!(ids.contains("doc-1"));
    assert!(!ids.contains("doc-2"));
}

#[test]
fn collect_task_links_splits_requirement_and_doc_links_with_role_default() {
    let t = task(
        "t1",
        vec![
            TaskLink {
                target: "doc-1".to_string(),
                link_type: "requirement".to_string(),
                label: Some("REQ-1".to_string()),
                role: None,
                baseline_hash: None,
            },
            TaskLink {
                target: "doc-1".to_string(),
                link_type: "requirement".to_string(),
                label: Some("AT-1".to_string()),
                role: Some("executes".to_string()),
                baseline_hash: None,
            },
            TaskLink {
                target: "doc-2".to_string(),
                link_type: "doc".to_string(),
                label: None,
                role: None,
                baseline_hash: None,
            },
        ],
    );
    let (req_links, doc_links) = collect_task_links(&[t]);
    assert_eq!(req_links.len(), 2);
    let implements = req_links.iter().find(|l| l.stable_id == "REQ-1").unwrap();
    assert_eq!(implements.role, TaskLinkRole::Implements);
    let executes = req_links.iter().find(|l| l.stable_id == "AT-1").unwrap();
    assert_eq!(executes.role, TaskLinkRole::Executes);
    assert_eq!(doc_links.len(), 1);
    assert_eq!(doc_links[0].doc_id, "doc-2");
}

#[test]
fn collect_runs_latest_flattens_the_latest_cache() {
    let mut cache = crate::storage::runs::LatestCache::default();
    cache.items.insert(
        "REQ-1".to_string(),
        LatestItemResult {
            result: "pass".to_string(),
            executed_at: "2026-09-27T00:00:00.000Z".to_string(),
            run_id: "run-1".to_string(),
            body_hash: None,
            def_hash: None,
            note: String::new(),
            evidence: Vec::new(),
            carried_from: None,
            verified_hashes: Default::default(),
        },
    );
    let latest = collect_runs_latest(&cache);
    assert_eq!(latest.get("REQ-1").map(String::as_str), Some("pass"));
}

/// wiki/270-vmodel-m3-design.md §2.3 (M3-03, FR-406): `approval_str`'s
/// priority rule (approval present -> authoritative, absent -> E12
/// read-mapping of status).
#[test]
fn approval_str_field_present_is_authoritative_regardless_of_status() {
    assert_eq!(approval_str(Some("draft"), "verified"), "draft");
    assert_eq!(approval_str(Some("review"), "verified"), "review");
    assert_eq!(approval_str(Some("approved"), "pending"), "approved");
}

#[test]
fn approval_str_field_absent_falls_back_to_e12_status_read_mapping() {
    assert_eq!(approval_str(None, "verified"), "approved");
    assert_eq!(approval_str(None, "pending"), "draft");
    assert_eq!(approval_str(None, "skipped"), "draft");
}

#[test]
fn approval_str_unrecognized_value_is_treated_as_absent() {
    assert_eq!(approval_str(Some("bogus"), "verified"), "approved");
    assert_eq!(approval_str(Some("bogus"), "pending"), "draft");
}

#[test]
fn an_item_is_a_plan_item_only_when_no_other_document_defines_it() {
    let doc = |id: &str, doc_type: &str, items: &[&str]| {
        let mut doc = doc_with_items(
            id,
            Some("requirement"),
            items.iter().map(|i| sub_item(i, None)).collect(),
        );
        doc.doc_type = doc_type.to_string();
        doc
    };
    let docs = [
        doc("plan", "plan", &["PL-001", "REQ-001"]),
        doc("reqs", "spec", &["REQ-001", "REQ-002"]),
    ];
    assert_eq!(
        collect_plan_item_ids(&docs),
        std::collections::HashSet::from(["PL-001".to_string()])
    );
}
