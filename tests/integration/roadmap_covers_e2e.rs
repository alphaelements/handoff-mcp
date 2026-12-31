//! Real-binary E2E of planning by the roadmap (SPEC-PLN-002, 003, 006 to 008):
//! what a plan item covers, the gate for new tasks, and proposing tasks.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

const REQS: &str = "# R\n\n## FR-001 Log in\n\nUsers log in with a password.\n\nAcceptance criteria:\n- AC1: A wrong password is refused\n\n## FR-002 Log out\n\nUsers log out.\n\n## FR-003 Audit\n\nLogins are recorded.\n";
const PLAN: &str = "# P\n\n## PL-001 Sessions\n- order: 1\n- covers: FR-001, FR-002\n\nBody.\n\n## PL-002 Audit\n- order: 2\n- covers: FR-003\n\nBody.\n";

fn save(server: &mut Server, slug: &str, doc_type: &str, body: &str) -> Value {
    server.call(
        "handoff_doc_save",
        json!({ "slug": slug, "title": slug, "doc_type": doc_type, "layer": "requirement",
                "body": body }),
    )
}

/// Saves a new body of the stored document `slug`.
fn resave(server: &mut Server, slug: &str, body: &str) -> Value {
    let docs = server.call("handoff_doc_list", json!({}));
    let mut docs = docs["documents"].as_array().unwrap().iter();
    let id = &docs.find(|d| d["slug"] == slug).unwrap()["id"];
    server.call(
        "handoff_doc_save",
        json!({ "doc_id": id, "slug": slug, "title": slug, "body": body }),
    )
}

fn project(config: &str) -> (Sandbox, Server) {
    let sandbox = Sandbox::initialized(config);
    let mut server = sandbox.server();
    save(&mut server, "reqs", "spec", REQS);
    save(&mut server, "plan", "plan", PLAN);
    (sandbox, server)
}

fn next(server: &mut Server) -> Value {
    server.call("handoff_roadmap", json!({ "action": "next" }))
}

#[test]
fn a_plan_item_says_which_requirements_have_no_task() {
    let (_sandbox, mut server) = project("");
    let answer = next(&mut server);
    assert_eq!(answer["state"], "ready", "{answer}");
    let items = &answer["unlinked_items"];
    assert_eq!(items[0]["missing"], json!(["FR-001", "FR-002"]));
    assert_eq!(items[0]["before_batch"], true);
    assert_eq!(items[1]["missing"], json!(["FR-003"]));
    // `ready` without a task to start says what is to be done.
    let step = answer["next_step"].as_str().unwrap();
    assert!(step.contains("plan_item=\"PL-001\""), "{step}");

    server.ok(
        "handoff_update_task",
        json!({ "task": { "title": "Log in", "plan_items": ["PL-001"],
                          "requirement_ids": ["FR-001"] } }),
    );
    let answer = next(&mut server);
    assert_eq!(answer["unlinked_items"][0]["missing"], json!(["FR-002"]));
    assert_eq!(
        answer["tracks"]["main"]["batch"][0]["needs_detail"], true,
        "{answer}"
    );

    let list = server.call("handoff_doc_req_list", json!({}));
    let items = list["items"].as_array().unwrap();
    let plan_item = items.iter().find(|i| i["stable_id"] == "PL-001").unwrap();
    assert_eq!(plan_item["covers"], json!(["FR-001", "FR-002"]));
}

/// `covers` is read from the body, whichever read comes first and whoever wrote
/// the index last.
#[test]
fn covers_outlives_a_rewrite_of_the_index_and_a_search() {
    let (sandbox, mut server) = project("");
    server.ok(
        "handoff_update_task",
        json!({ "task": { "title": "Log in", "status": "done", "plan_items": ["PL-001"],
                          "requirement_ids": ["FR-001"], "schedule": { "estimate_hours": 1 } } }),
    );
    let missing = |server: &mut Server| next(server)["unlinked_items"][0]["missing"].clone();
    assert_eq!(missing(&mut server), json!(["FR-002"]));

    // A search that is the first to read the documents of a new process.
    let mut server = sandbox.server();
    server.ok("handoff_doc_query", json!({ "text": "Sessions" }));
    assert_eq!(missing(&mut server), json!(["FR-002"]));

    let docs = server.call("handoff_doc_list", json!({}));
    let mut docs = docs["documents"].as_array().unwrap().iter();
    let id = docs.find(|d| d["slug"] == "plan").unwrap()["id"].clone();
    let set = server.call(
        "handoff_trace_update",
        json!({ "ops": [{ "op": "set", "item": "PL-002", "dev_stage": "in_progress" }] }),
    );
    assert_eq!(set["applied"].as_array().unwrap().len(), 1, "{set} {id}");
    assert_eq!(missing(&mut server), json!(["FR-002"]));
}

#[test]
fn saving_says_what_covers_cannot_mean() {
    let (_sandbox, mut server) = project("");
    let told = |answer: &Value| answer["warnings"].to_string();
    let answer = resave(
        &mut server,
        "plan",
        &PLAN.replace("FR-003", "FR-003, FR-404, PL-001"),
    );
    assert!(told(&answer).contains("PLAN_COVERS_UNKNOWN"), "{answer}");
    assert!(told(&answer).contains("FR-404, PL-001"), "{answer}");

    let odd = REQS.replace("## FR-003 Audit\n", "## FR-003 Audit\n- covers: FR-001\n");
    let answer = resave(&mut server, "reqs", &odd);
    assert!(told(&answer).contains("has no effect"), "{answer}");
}

#[test]
fn new_requirements_are_announced_once_and_not_for_a_plan() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let answer = save(&mut server, "reqs", "spec", REQS);
    let announced = |answer: &Value| -> Vec<Value> {
        let text = answer.to_string();
        assert!(
            text.matches("NEW_REQUIREMENT_DETECTED").count() <= 1,
            "{text}"
        );
        let lists = answer.as_object().unwrap().values();
        lists
            .filter_map(Value::as_array)
            .flatten()
            .filter(|w| w["code"] == "NEW_REQUIREMENT_DETECTED")
            .cloned()
            .collect()
    };
    let found = announced(&answer);
    assert_eq!(found.len(), 1, "{answer}");
    assert_eq!(
        found[0]["affected_items"],
        json!(["FR-001", "FR-002", "FR-003"])
    );
    assert!(announced(&save(&mut server, "plan", "plan", PLAN)).is_empty());
}

#[test]
fn requirements_of_an_item_that_was_not_started_are_one_number() {
    let (_sandbox, mut server) = project("");
    let answer = server.call("handoff_trace_next", json!({ "limit": 50 }));
    assert_eq!(answer["awaiting_start"], 3, "{answer}");
    for action in answer["actions"].as_array().unwrap() {
        let kind = action["kind"].as_str().unwrap();
        let waits = ["create_task", "write_verification", "refine"].contains(&kind);
        let of_plan = ["FR-001", "FR-002", "FR-003"]
            .iter()
            .any(|id| action["item"] == **id);
        assert!(!(waits && of_plan), "{action}");
    }
    let lint = server.call("handoff_trace_lint", json!({}));
    assert_eq!(lint["awaiting_start"], 3, "{lint}");
}

#[test]
fn a_requirement_without_a_plan_is_to_be_proposed_for() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    save(&mut server, "reqs", "spec", REQS);
    let answer = server.call("handoff_trace_next", json!({ "kinds": ["create_task"] }));
    let first = &answer["actions"][0]["suggest"];
    assert_eq!(first["arguments"]["mode"], "propose", "{answer}");
    assert_eq!(answer.get("awaiting_start"), None);
    server.ok("handoff_trace_tasks", first["arguments"].clone());
}

#[test]
fn a_new_task_has_to_be_on_the_active_plan() {
    let (_sandbox, mut server) = project("");
    let create = |server: &mut Server, task: Value| {
        server.call_text("handoff_update_task", json!({ "task": task }))
    };
    let error = create(&mut server, json!({ "title": "Loose" })).unwrap_err();
    assert!(error.contains("ROADMAP_TASK_GATE"), "{error}");
    assert!(error.contains("PL-001"), "{error}");
    let tasks = server.call("handoff_list_tasks", json!({}));
    assert!(!tasks.to_string().contains("Loose"), "{tasks}");

    let error = create(&mut server, json!({ "title": "X", "plan_items": ["PL-9"] })).unwrap_err();
    assert!(error.contains("No plan item: PL-9"), "{error}");
    let error = create(
        &mut server,
        json!({ "title": "X", "labels": ["no-roadmap"] }),
    )
    .unwrap_err();
    assert!(error.contains("notes"), "{error}");
    // Refused under an id of its own as well.
    let error = create(&mut server, json!({ "id": "t77", "title": "X" })).unwrap_err();
    assert!(error.contains("ROADMAP_TASK_GATE"), "{error}");

    for task in [
        json!({ "title": "A", "labels": ["no-roadmap"], "notes": "Housekeeping" }),
        json!({ "title": "B", "labels": ["bug", "triage"] }),
        json!({ "id": "t50", "title": "C", "plan_items": ["PL-001"] }),
        json!({ "id": "t50.1", "title": "Below C" }),
        json!({ "title": "D", "origin_task_id": "t50" }),
    ] {
        create(&mut server, task.clone()).unwrap_or_else(|e| panic!("{task}: {e}"));
    }
    let thin = create(
        &mut server,
        json!({ "title": "E", "plan_items": ["PL-001"] }),
    )
    .unwrap();
    assert!(thin.contains("TASK_THIN"), "{thin}");
    let full = create(
        &mut server,
        json!({ "title": "F", "plan_items": ["PL-001"], "notes": "Why and how",
                "done_criteria": [{ "item": "Tested" }] }),
    )
    .unwrap();
    assert!(!full.contains("TASK_THIN"), "{full}");
}

#[test]
fn the_gate_can_be_lowered() {
    let task = json!({ "task": { "title": "Loose" } });
    let (_sandbox, mut server) = project("[roadmap]\ntask_gate = \"warn\"\n");
    let said = server.ok("handoff_update_task", task.clone());
    assert!(said.contains("ROADMAP_UNPLACED"), "{said}");
    let (_sandbox, mut server) = project("[roadmap]\ntask_gate = \"off\"\n");
    let said = server.ok("handoff_update_task", task);
    assert!(!said.contains("ROADMAP_UNPLACED"), "{said}");
    // The judgement is the one that places tasks, whatever `auto_place` says.
    let (_sandbox, mut server) = project("[roadmap]\nauto_place = \"off\"\n");
    let answer = server.call_text(
        "handoff_update_task",
        json!({ "task": { "title": "Loose" } }),
    );
    assert!(answer.unwrap_err().contains("ROADMAP_TASK_GATE"));
}

#[test]
fn proposing_gathers_what_the_tasks_need_and_writes_nothing() {
    let (_sandbox, mut server) = project("");
    let answer = server.call(
        "handoff_trace_tasks",
        json!({ "mode": "propose", "plan_item": "PL-001" }),
    );
    let materials = answer["materials"].as_array().unwrap();
    assert_eq!(materials.len(), 2, "{answer}");
    assert_eq!(materials[0]["item"], "FR-001");
    assert_eq!(materials[0]["statement"], "Users log in with a password.");
    assert_eq!(materials[0]["acceptance"][0]["label"], "AC1");
    assert!(answer["guide"].as_str().unwrap().contains("deliverable"));
    let tasks = server.call("handoff_list_tasks", json!({}));
    assert!(!tasks.to_string().contains("Log in"), "{tasks}");

    let mut bulk = json!({ "mode": "apply", "estimate_hours": 1 });
    let refused = |server: &mut Server, args: &Value| {
        server
            .call_text("handoff_trace_tasks", args.clone())
            .unwrap_err()
    };
    assert!(refused(&mut server, &bulk).contains("allow_bulk"));
    bulk["allow_bulk"] = json!(true);
    assert!(refused(&mut server, &bulk).contains("plan_item"));
    bulk["plan_item"] = json!("PL-9");
    assert!(refused(&mut server, &bulk).contains("no plan item"));
    bulk["plan_item"] = json!("PL-001");
    let made = server.call("handoff_trace_tasks", bulk);
    assert_eq!(made["created"].as_array().unwrap().len(), 2, "{made}");
    let answer = next(&mut server);
    assert_eq!(answer["unlinked_items"][0]["id"], "PL-002", "{answer}");
}

#[test]
fn a_requirement_whose_only_task_was_dropped_can_be_proposed_again() {
    let (_sandbox, mut server) = project("");
    server.ok(
        "handoff_update_task",
        json!({ "task": { "title": "FR-001 Log in", "status": "skipped",
                          "plan_items": ["PL-001"], "requirement_ids": ["FR-001"] } }),
    );
    let propose = json!({ "mode": "propose", "plan_item": "PL-001" });
    let answer = server.call("handoff_trace_tasks", propose);
    assert_eq!(answer["materials"].as_array().unwrap().len(), 2, "{answer}");
}

#[test]
fn test_runs_need_no_plan_item_and_a_misspelled_id_is_told_by_every_way_in() {
    let (_sandbox, mut server) = project("");
    server.call(
        "handoff_doc_save",
        json!({ "slug": "at", "title": "AT", "layer": "acceptance",
                "body": "# AT\n\n## AT-001 Try\n- verifies: FR-001\n\nTry it.\n" }),
    );
    let made = server.call(
        "handoff_trace_tasks",
        json!({ "mode": "apply", "allow_bulk": true, "estimate_hours": 1,
                "select": { "layers": ["acceptance"] } }),
    );
    assert_eq!(made["created"].as_array().unwrap().len(), 1, "{made}");

    let answer = server.call(
        "handoff_trace_update",
        json!({ "ops": [{ "op": "upsert_item", "doc": "plan", "id": "PL-002",
                          "attrs": { "covers": "FR-003, FR-404" } }] }),
    );
    assert!(
        answer["warnings"]
            .to_string()
            .contains("PLAN_COVERS_UNKNOWN"),
        "{answer}"
    );
}

/// What the next session needs is asked for when a session ends.
#[test]
fn opening_a_session_does_not_ask_for_closing_notes() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let save = |server: &mut Server, status: &str| {
        server.ok(
            "handoff_save_context",
            json!({ "session_status": status, "summary": "Work" }),
        )
    };
    let opened = save(&mut server, "active");
    assert!(!opened.contains("Warning"), "{opened}");
    assert!(save(&mut server, "closed").contains("No context_pointers"));
}

/// Tasks written by hand are left alone; copies of what the requirement says are
/// not detail.
#[test]
fn only_tasks_without_any_detail_need_some() {
    let (_sandbox, mut server) = project("");
    for (id, more) in [
        (
            "t1",
            json!({ "done_criteria": [{ "item": "t1 の実装と検証" }] }),
        ),
        (
            "t2",
            json!({ "done_criteria": [{ "item": "AC1: A wrong password is refused" }] }),
        ),
        (
            "t3",
            json!({ "done_criteria": [{ "item": "Three wrong tries lock it" }] }),
        ),
        ("t4", json!({ "notes": "Use the library that is there." })),
        ("t5", json!({ "scope_paths": ["src/login"] })),
    ] {
        let mut task = json!({ "id": id, "title": id, "plan_items": ["PL-001"],
                               "requirement_ids": ["FR-001"] });
        for (key, value) in more.as_object().unwrap() {
            task[key] = value.clone();
        }
        server.ok("handoff_update_task", json!({ "task": task }));
    }
    let answer = next(&mut server);
    let bare: Vec<&str> = answer["tracks"]["main"]["batch"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["needs_detail"] == true)
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(bare, ["t1", "t2"], "{answer}");
}

/// While the document of a covered requirement cannot be read, its item is not
/// taken for finished.
#[test]
fn an_unreadable_requirement_document_finishes_no_plan() {
    let (sandbox, mut server) = project("");
    for (item, ids) in [
        ("PL-001", vec!["FR-001", "FR-002"]),
        ("PL-002", vec!["FR-003"]),
    ] {
        server.ok(
            "handoff_update_task",
            json!({ "task": { "title": item, "status": "done", "plan_items": [item],
                              "requirement_ids": ids, "schedule": { "estimate_hours": 1 } } }),
        );
    }
    assert_eq!(next(&mut server)["state"], "no_plan");

    let docs = sandbox.handoff().join("docs");
    let slug = std::fs::read_dir(&docs)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| std::fs::read_to_string(path).is_ok_and(|text| text.contains("# FR-002")))
        .expect("the requirements");
    std::fs::write(&slug, "---\nid: [\n---\n# R\n").unwrap();
    let answer = next(&mut server);
    assert_eq!(answer["state"], "ready", "{answer}");
    assert!(answer.to_string().contains("counts as missing"), "{answer}");
    let other = json!({ "task": { "title": "Something else" } });
    assert!(server.call_text("handoff_update_task", other).is_err());
}

/// A plan made from a brainstorm is detailed item by item.
#[test]
fn a_bug_on_an_untouched_item_of_a_brainstorm_plan_does_not_finish_it() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    server.ok(
        "handoff_doc_save",
        json!({ "slug": "report", "title": "Report", "body": "# Report\n",
                "tags": ["brainstorm", "brainstorm-report"] }),
    );
    let docs = server.call("handoff_doc_list", json!({}));
    let report = docs["documents"][0]["id"].clone();
    server.ok(
        "handoff_doc_save",
        json!({ "slug": "shop", "title": "Shop", "doc_type": "plan", "layer": "requirement",
                "related": [{ "id": report, "rel": "implements" }],
                "body": "# Shop\n\n## PL-001 Pay\n- order: 1\n\nPay.\n" }),
    );
    server.ok(
        "handoff_update_task",
        json!({ "task": { "title": "Typo", "status": "done", "plan_items": ["PL-001"],
                          "labels": ["bug", "found-during-loop"],
                          "schedule": { "estimate_hours": 1 } } }),
    );
    let answer = next(&mut server);
    assert_eq!(answer["unlinked_items"][0]["id"], "PL-001", "{answer}");
    let step = answer["next_step"].as_str().unwrap();
    assert!(
        step.contains("/requirement-loop plan: shop item: PL-001"),
        "{step}"
    );

    // Nothing is left to do for it, and the user agrees.
    server.ok(
        "handoff_doc_verify",
        json!({ "action": "set_dev_stage", "doc_id": "shop", "sub_item_id": "PL-001",
                "dev_stage": "verified" }),
    );
    assert_eq!(next(&mut server)["state"], "no_plan");
}
