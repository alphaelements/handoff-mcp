//! Acceptance criteria of the roadmap specification that no other test sets up
//! as a whole, each named in its comment.

use serde_json::{json, Value};

use crate::roadmap_next_e2e::{
    batch, close, listed, next, resume, save_plan, set, start, task, Project,
};

/// SPEC-RMAP-003 AC5: a real claim, its session closed, and the next session
/// asks what to do.
#[test]
fn the_claim_of_a_closed_session_is_resumed_and_claimed_by_the_next_one() {
    let mut p = Project::new();
    task(
        &mut p.server,
        "t1",
        &["PL-A-1"],
        json!({ "schedule": { "estimate_hours": 1 } }),
    );
    let first = start(&mut p.server, json!({}));
    let claim = json!({ "task_id": "t1" });
    p.server.ok("handoff_claim_task", claim.clone());
    close(&mut p.server, &first);
    start(&mut p.server, json!({}));
    let got = next(&mut p.server, json!({}));
    assert_eq!(resume(&got), ["t1"], "{got}");
    let claimed: Value =
        serde_json::from_str(&p.server.ok("handoff_claim_task", claim)).expect("task JSON");
    assert_ne!(claimed["lock"]["session_id"], first.as_str(), "{claimed}");
}

/// SPEC-RMAP-003 AC2, the lease of the other one of the two sessions.
#[test]
fn with_two_own_sessions_the_lease_of_neither_counts_as_own() {
    let mut p = Project::new();
    let mut sessions: Vec<String> = Vec::new();
    for id in ["t1", "t2"] {
        let estimate = json!({ "schedule": { "estimate_hours": 1 } });
        task(&mut p.server, id, &["PL-A-1"], estimate);
        // An active session of the caller would be updated, not joined.
        for earlier in &sessions {
            p.edit_session(earlier, |s| s["agent_id"] = json!("aside"));
        }
        let session = start(&mut p.server, json!({}));
        let claim = json!({ "task_id": id, "session_id": session });
        p.server.ok("handoff_claim_task", claim);
        sessions.push(session);
    }
    let mut agent = Value::Null;
    p.edit_session(&sessions[1], |s| agent = s["agent_id"].clone());
    p.edit_session(&sessions[0], |s| s["agent_id"] = agent);

    let got = next(&mut p.server, json!({}));
    assert!(got.to_string().contains("ROADMAP_SESSION_AMBIGUOUS"));
    assert!(resume(&got).is_empty(), "{got}");
    for id in ["t1", "t2"] {
        assert_eq!(listed(&got, "waiting", id)["reason"], "leased", "{got}");
    }
}

/// SPEC-RMAP-003 AC4: whatever runs after the lease would have ended.
#[test]
fn no_operation_reopens_a_task_that_left_in_progress_when_its_lease_ends() {
    for status in ["blocked", "review"] {
        let mut p = Project::new();
        for id in ["t1", "t2"] {
            let estimate = json!({ "schedule": { "estimate_hours": 1 } });
            task(&mut p.server, id, &["PL-A-1"], estimate);
        }
        p.server.ok(
            "handoff_claim_task",
            json!({ "task_id": "t1", "lease_ttl": 1 }),
        );
        set(&mut p.server, "t1", status);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        for (tool, arguments) in [
            ("handoff_claim_task", json!({ "task_id": "t2" })),
            ("handoff_release_task", json!({ "task_id": "t2" })),
            ("handoff_list_agents", json!({})),
            ("handoff_overview", json!({})),
            ("handoff_dashboard", json!({ "scan_dirs": ["."] })),
            ("handoff_get_metrics", json!({})),
            ("handoff_roadmap", json!({ "action": "next" })),
            (
                "handoff_update_task",
                json!({ "task": { "id": "t2", "priority": "low" } }),
            ),
        ] {
            p.server.ok(tool, arguments);
            let t1 = p
                .server
                .call("handoff_get_task", json!({ "task_id": "t1" }));
            assert_eq!(t1["status"], status, "after {tool}");
        }
    }
}

/// SPEC-RMAP-012 AC9: a finished scope is not taken over, so the work goes on
/// with the only plan that is left.
#[test]
fn after_a_finished_scope_the_next_session_goes_to_the_plan_that_is_left() {
    let mut p = Project::new();
    save_plan(&mut p.server, "beta", "B", "Small steps.");
    task(&mut p.server, "t1", &["PL-A-1", "PL-A-2"], json!({}));
    task(&mut p.server, "t2", &["PL-B-1"], json!({}));
    let first = start(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha" }] }),
    );
    set(&mut p.server, "t1", "done");
    close(&mut p.server, &first);
    start(&mut p.server, json!({}));
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["scope"][0]["slug"], "beta", "{got}");
    assert_eq!(batch(&got), ["t2"], "{got}");
}

/// SPEC-RMAP-007 AC5: the plan of a released milestone has no work to offer.
#[test]
fn a_released_plan_named_by_its_slug_offers_no_work() {
    let mut p = Project::new();
    p.server.ok(
        "handoff_add_milestone",
        json!({ "name": "v1", "date": "2026-01-01" }),
    );
    let body = "# Old\n\n## PL-OLD-1 Ship\n\n- order: 1\n- milestone: v1\n";
    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "old", "title": "Old", "doc_type": "plan", "layer": "requirement",
                "body": body }),
    );
    task(&mut p.server, "t1", &["PL-OLD-1"], json!({}));
    task(&mut p.server, "t2", &["PL-A-1"], json!({}));
    p.server.ok(
        "handoff_update_milestone",
        json!({ "name": "v1", "status": "released", "force": true }),
    );
    let got = next(&mut p.server, json!({ "selector": "old" }));
    assert_eq!(got["state"], "closed", "{got}");
    assert!(batch(&got).is_empty() && resume(&got).is_empty(), "{got}");
}

/// SPEC-RMAP-002 AC3: labels say what kind of work a task is, its title does
/// not.
#[test]
fn a_title_that_begins_with_bug_makes_no_bug() {
    let mut p = Project::new();
    let title = json!({ "title": "[bug] Names with accents" });
    task(&mut p.server, "t1", &["PL-A-1"], title);
    let got = next(&mut p.server, json!({}));
    assert_eq!(batch(&got), ["t1"], "{got}");
    let status = p.server.call(
        "handoff_roadmap",
        json!({ "action": "status", "all": true }),
    );
    let progress = &status["plans"][0]["task_progress"];
    assert_eq!(progress["mainline"]["total"], 1, "{progress}");
    assert_eq!(progress["bug"]["total"], 0, "{progress}");
}

/// SPEC-RMAP-018 AC1: the two keys a newer release added to tasks survive a
/// change of status.
#[test]
fn a_change_of_status_keeps_where_a_task_came_from() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    let session = start(&mut p.server, json!({}));
    task(&mut p.server, "t2", &[], json!({ "origin_task_id": "t1" }));
    set(&mut p.server, "t2", "in_progress");
    let text = std::fs::read_to_string(p.task_file("t2")).expect("task file");
    let t2: Value = serde_json::from_str(&text).expect("task JSON");
    assert_eq!(t2["origin_task_id"], "t1", "{t2}");
    assert_eq!(t2["created_by_session"], session.as_str(), "{t2}");
}

/// The ids a task is linked to.
fn links(p: &mut Project, id: &str) -> Vec<String> {
    let task = p.server.call("handoff_get_task", json!({ "task_id": id }));
    let links = task["task_links"].as_array().cloned().unwrap_or_default();
    let mut ids: Vec<String> = links
        .iter()
        .map(|link| link["label"].as_str().unwrap().to_string())
        .collect();
    ids.sort();
    ids
}

fn requirements(p: &mut Project) {
    let body = "# R\n\n## REQ-001 One\n\n## REQ-002 Two\n";
    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "r", "title": "R", "layer": "requirement", "body": body }),
    );
}

/// SPEC-RMAP-004 AC2 and SPEC-RMAP-022 AC1: with `plan_items` given, a plan id
/// among the requirements is ignored and named.
#[test]
fn a_plan_id_beside_plan_items_is_ignored_and_named() {
    let mut p = Project::new();
    save_plan(&mut p.server, "beta", "B", "Small steps.");
    requirements(&mut p);
    for (wanted, linked) in [
        (json!(["PL-B-1", "REQ-002"]), ["PL-A-2", "REQ-002"]),
        (json!(["PL-B-1"]), ["PL-A-2", "REQ-001"]),
    ] {
        p.server.ok(
            "handoff_update_task",
            json!({ "task": { "id": "t1", "title": "One", "plan_items": ["PL-A-1"],
                              "requirement_ids": ["REQ-001"] } }),
        );
        let answer = p.server.ok(
            "handoff_update_task",
            json!({ "task": { "id": "t1", "plan_items": ["PL-A-2"], "requirement_ids": wanted } }),
        );
        assert!(answer.contains("PLAN_ITEMS_WIN"), "{answer}");
        assert!(answer.contains("PL-B-1"), "{answer}");
        assert_eq!(links(&mut p, "t1"), linked, "{answer}");
    }
}

/// SPEC-RMAP-004 AC3: the item is gone, its document is still there.
#[test]
fn a_link_to_an_item_taken_out_of_the_plan_can_be_removed() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-2"], json!({}));
    p.server.ok(
        "handoff_doc_save",
        json!({ "doc_id": "alpha", "body": "# Plan A\n\n## PL-A-1 Prepare\n\n- order: 1\n" }),
    );
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "plan_items": [] } }),
    );
    assert!(links(&mut p, "t1").is_empty());
}

/// SPEC-RMAP-015 AC2 and SPEC-RMAP-016 AC3: what waits for an answer or is
/// being worked on is told apart, and the rest can be started.
#[test]
fn other_work_goes_on_beside_a_task_that_waits_and_one_that_is_claimed() {
    let mut p = Project::new();
    for id in ["t1", "t2", "t3"] {
        let estimate = json!({ "schedule": { "estimate_hours": 1 } });
        task(&mut p.server, id, &["PL-A-1"], estimate);
    }
    let filed = p.server.call(
        "handoff_review_add",
        json!({ "title": "Publish?", "category": "Decisions", "item_type": "decision",
                "body": "- [ ] Yes\n- [ ] No", "task_id": "t1" }),
    );
    let review = filed["id"].as_str().expect("review id").to_string();
    set(&mut p.server, "t1", "blocked");

    let session = start(&mut p.server, json!({}));
    p.server.ok(
        "handoff_claim_task",
        json!({ "task_id": "t2", "session_id": session, "lease_ttl": 7200 }),
    );
    // Claimed an hour ago by a session of somebody else.
    let past =
        |minutes: i64| (chrono::Utc::now() + chrono::Duration::minutes(minutes)).to_rfc3339();
    p.edit_task("t2", |t| {
        t["lock"]["agent_id"] = json!("somebody-else");
        t["lock"]["session_id"] = json!("s-other");
        t["lock"]["claimed_at"] = json!(past(-60));
        t["lock"]["lease_expires_at"] = json!(past(60));
    });

    let got = next(&mut p.server, json!({}));
    assert_eq!(batch(&got), ["t3"], "{got}");
    assert_eq!(listed(&got, "blocked", "t1")["review_ids"], json!([review]));
    assert_eq!(listed(&got, "waiting", "t2")["reason"], "leased");
}

/// SPEC-RMAP-016 AC4: the priority that was asked for is finished; another
/// plan with work left is not offered instead.
#[test]
fn a_finished_priority_is_complete_although_another_plan_has_work() {
    let mut p = Project::new();
    save_plan(&mut p.server, "beta", "B", "Small steps.");
    let body = "# Plan B\n\n## PL-B-1 Later\n\n- priority: P2\n- order: 1\n";
    p.server.ok(
        "handoff_doc_save",
        json!({ "doc_id": "beta", "body": body }),
    );
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    task(&mut p.server, "t2", &["PL-B-1"], json!({}));
    set(&mut p.server, "t1", "done");
    let got = next(&mut p.server, json!({ "selector": "P0" }));
    assert_eq!(got["state"], "complete", "{got}");
    assert!(batch(&got).is_empty() && resume(&got).is_empty(), "{got}");
}

/// SPEC-RMAP-017 AC2 and AC4: a bug that waits for its merge holds no lease,
/// and the merge is recommended although another bug could be started.
#[test]
fn a_bug_waiting_for_its_merge_has_no_lease_and_comes_before_other_bugs() {
    let mut p = Project::new();
    let bug = json!({ "labels": ["bug"], "schedule": { "estimate_hours": 1 } });
    task(&mut p.server, "t1", &["PL-A-1"], bug.clone());
    task(&mut p.server, "t2", &["PL-A-1"], bug);
    task(
        &mut p.server,
        "t3",
        &["PL-A-1"],
        json!({ "dependencies": ["t1"] }),
    );
    p.server
        .ok("handoff_claim_task", json!({ "task_id": "t1" }));
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "status": "review", "labels": ["bug", "awaiting-merge"] } }),
    );
    let t1 = p
        .server
        .call("handoff_get_task", json!({ "task_id": "t1" }));
    assert!(t1["lock"].is_null(), "{t1}");
    let got = next(&mut p.server, json!({}));
    let waiting = listed(&got, "waiting", "t1");
    assert_eq!(waiting["reason"], "merge", "{got}");
    assert_eq!(got["merge_recommended"], true, "{got}");
    assert_eq!(got["tracks"]["bugs"]["batch"][0]["id"], "t2", "{got}");
}

/// SPEC-RMAP-020 AC1, AC2 and AC5: a key that is not known, outside or inside,
/// writes nothing and is answered with what is accepted; a field of the task
/// is sent inside; free keys pass.
#[test]
fn a_refused_key_changes_no_file_and_free_keys_pass() {
    let mut p = Project::new();
    requirements(&mut p);
    let before = crate::support::onboarding_e2e::snapshot(&p.sandbox.handoff());
    for (arguments, said) in [
        (
            json!({ "task": { "title": "T" }, "colour": 1 }),
            ["colour", "task"],
        ),
        (
            json!({ "task": { "title": "T", "colour": 1 } }),
            ["colour", "title"],
        ),
        (
            json!({ "task": { "title": "T" }, "labels": ["x"] }),
            ["labels", "inside"],
        ),
    ] {
        let error = p.server.err("handoff_update_task", arguments);
        for word in said {
            assert!(error.contains(word), "{word:?} is not in {error}");
        }
    }
    let after = crate::support::onboarding_e2e::snapshot(&p.sandbox.handoff());
    assert!(before == after, "a file changed");

    let op = json!({ "op": "upsert_item", "doc": "r", "id": "REQ-003", "title": "Three",
                     "statement": "s", "attrs": { "priority": "P1", "colour": "red" } });
    let answer = p.server.call_text(
        "handoff_trace_update",
        json!({ "ops": [op], "dry_run": true }),
    );
    let answer = answer.unwrap_or_else(|e| e);
    assert!(!answer.contains("unknown argument"), "{answer}");
}

/// SPEC-RMAP-020 AC10: a decision without two choices and ids that lead
/// nowhere are filed with warnings.
#[test]
fn a_decision_with_too_few_choices_is_filed_with_a_warning() {
    let mut p = Project::new();
    let filed = p.server.call(
        "handoff_review_add",
        json!({ "title": "Colour?", "category": "Decisions", "item_type": "decision",
                "body": "Which colour?", "task_id": "t99", "doc_id": "none" }),
    );
    assert_eq!(filed["warnings"].as_array().unwrap().len(), 3, "{filed}");
    let id = filed["id"].as_str().expect("review id");
    let item = p.server.call("handoff_review_read", json!({ "id": id }));
    assert_eq!(item["title"], "Colour?", "{item}");
}
