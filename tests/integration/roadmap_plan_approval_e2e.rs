//! Real-binary E2E for approvals in a scope that mixes a plan approved once
//! (`approval: per_plan`) with one that asks every time (`per_session`): each
//! plan is judged on its own (SPEC-RMAP-012), and a batch never mixes work
//! the approval covers with work still to be asked about (SPEC-RMAP-008).

use serde_json::{json, Value};

use crate::roadmap_next_e2e::{
    batch, configure, next, queued, save_plan, set, start, task, unapproved, Project, SAVE,
};

/// `alpha` (`t1`) approved per plan and `beta` (`t2`) asking every time, in one
/// scope that the session records an approval of. Returns the session id.
fn mixed(scope: [&str; 2]) -> (Project, String) {
    let mut p = Project::new();
    save_plan(&mut p.server, "beta", "B", "Small steps.");
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    task(&mut p.server, "t2", &["PL-B-1"], json!({}));
    configure(&mut p.server, "alpha", json!({ "approval": "per_plan" }));
    let scope: Vec<Value> = scope.iter().map(|doc| json!({ "doc_id": doc })).collect();
    let id = start(
        &mut p.server,
        json!({ "plan_scope": scope, "plan_approval": "record" }),
    );
    (p, id)
}

/// `[alpha, beta]` of `approval.plans`, by the slug `scope` gives their ids.
fn plans_valid(response: &Value) -> Vec<(String, bool)> {
    let scope = response["scope"].as_array().expect("scope");
    response["approval"]["plans"]
        .as_array()
        .unwrap_or_else(|| panic!("no approval.plans: {response}"))
        .iter()
        .map(|plan| {
            let slug = scope
                .iter()
                .find(|part| part["doc_id"] == plan["doc_id"])
                .and_then(|part| part["slug"].as_str())
                .unwrap_or_else(|| panic!("unknown plan: {response}"));
            (slug.to_string(), plan["valid"] == json!(true))
        })
        .collect()
}

fn expected(plans: [(&str, bool); 2]) -> Vec<(String, bool)> {
    plans.iter().map(|(s, v)| (s.to_string(), *v)).collect()
}

/// SPEC-RMAP-012 AC11.
#[test]
fn the_approval_of_one_plan_holds_beside_a_plan_that_asks_every_time() {
    let (mut p, _) = mixed(["alpha", "beta"]);
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["approval"]["valid"], false, "{got}");
    assert_eq!(
        plans_valid(&got),
        expected([("alpha", true), ("beta", false)])
    );
    assert_eq!(batch(&got), ["t1"], "{got}");
    assert_eq!(got["approval"]["batch_covered"]["main"], true, "{got}");
    assert!(unapproved(&got).is_empty(), "{got}");

    // What a new session is told keeps meaning every plan of the scope.
    let loaded = p.server.call("handoff_load_context", json!({}));
    assert_eq!(
        loaded["roadmap_resume"]["approval_valid"], false,
        "{loaded}"
    );

    set(&mut p.server, "t1", "done");
    let got = next(&mut p.server, json!({}));
    assert_eq!(batch(&got), ["t2"], "{got}");
    assert_eq!(got["approval"]["batch_covered"]["main"], false, "{got}");
    assert!(unapproved(&got).is_empty(), "{got}");
    assert_eq!(got["state"], "ready", "{got}");
}

#[test]
fn a_batch_follows_the_plan_that_leads_and_leaves_the_other_queued() {
    let (mut p, _) = mixed(["beta", "alpha"]);
    // Rework is not bounded by one item: without the rule both would be taken.
    task(
        &mut p.server,
        "t3",
        &["PL-A-1"],
        json!({ "labels": ["rework"] }),
    );
    task(
        &mut p.server,
        "t4",
        &["PL-B-1"],
        json!({ "labels": ["rework"] }),
    );
    let got = next(&mut p.server, json!({}));
    assert_eq!(batch(&got), ["t4"], "{got}");
    assert!(queued(&got).contains(&"t3"), "{got}");
    assert_eq!(got["approval"]["batch_covered"]["main"], false, "{got}");

    set(&mut p.server, "t4", "done");
    let got = next(&mut p.server, json!({}));
    assert_eq!(batch(&got), ["t3"], "{got}");
    assert_eq!(got["approval"]["batch_covered"]["main"], true, "{got}");
}

#[test]
fn tasks_can_be_added_to_the_approval_of_the_plan_that_has_one() {
    let (mut p, session) = mixed(["alpha", "beta"]);
    for (id, item) in [("t3", "PL-A-1"), ("t4", "PL-B-1")] {
        task(
            &mut p.server,
            id,
            &[item],
            json!({ "labels": ["found-during-loop"] }),
        );
    }
    let got = next(&mut p.server, json!({}));
    // Only what the approval of `alpha` holds back is asked about one by one.
    assert_eq!(unapproved(&got), ["t3"], "{got}");

    let output = p.server.ok(
        SAVE,
        json!({ "summary": "work", "session_status": "active", "session_id": session,
                "plan_approval_add": ["t3", "t4"] }),
    );
    assert!(output.contains("Added to the approval: t3"), "{output}");
    let ignored = output
        .lines()
        .find(|l| l.contains("APPROVAL_TASK_IGNORED"))
        .unwrap_or_else(|| panic!("no warning about t4: {output}"));
    assert!(
        ignored.contains("t4") && ignored.contains("approval of their plan does not hold"),
        "{ignored}"
    );
    let got = next(&mut p.server, json!({}));
    assert!(unapproved(&got).is_empty(), "{got}");
    assert_eq!(got["approval"]["batch_covered"]["bugs"], true, "{got}");
}

#[test]
fn without_a_plan_that_has_an_approval_nothing_is_covered_or_added() {
    let (mut p, session) = mixed(["alpha", "beta"]);
    let got = next(
        &mut p.server,
        json!({ "overrides": { "approval": "per_session" } }),
    );
    assert_eq!(
        plans_valid(&got),
        expected([("alpha", false), ("beta", false)])
    );
    assert_eq!(got["approval"]["batch_covered"]["main"], false, "{got}");

    save_plan(&mut p.server, "alpha", "A", "Keep tests last.");
    let got = next(&mut p.server, json!({}));
    assert_eq!(
        plans_valid(&got),
        expected([("alpha", false), ("beta", false)])
    );
    assert_eq!(got["approval"]["batch_covered"]["main"], false, "{got}");
    let output = p.server.ok(
        SAVE,
        json!({ "summary": "work", "session_status": "active", "session_id": session,
                "plan_approval_add": ["t1"] }),
    );
    assert!(output.contains("NO_VALID_APPROVAL"), "{output}");
}

#[test]
fn recording_says_which_plans_will_still_be_asked_about() {
    let (mut p, session) = mixed(["alpha", "beta"]);
    let output = p.server.ok(
        SAVE,
        json!({ "summary": "work", "session_status": "active", "session_id": session,
                "plan_approval": "record" }),
    );
    let note = output
        .lines()
        .find(|l| l.starts_with("Note:"))
        .unwrap_or_else(|| panic!("no note: {output}"));
    assert!(note.contains("asked about every time"), "{note}");
    assert!(note.ends_with("without approval=per_plan: beta"), "{note}");
}
