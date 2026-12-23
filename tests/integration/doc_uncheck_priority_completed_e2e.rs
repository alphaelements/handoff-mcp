//! Real-binary E2E for FR-V0512-014 (`doc verify` uncheck, clearing a
//! priority) and FR-V0512-017 (`completed_at` of a task created as done),
//! driven over stdio JSON-RPC and through the CLI.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot, Sandbox, Server};

const VERIFY: &str = "handoff_doc_verify";
const STATUS: &str = "handoff_doc_verify_status";
const UPDATE: &str = "handoff_trace_update";

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn new() -> Self {
        let sandbox = Sandbox::initialized("");
        let server = sandbox.server();
        Self { sandbox, server }
    }

    /// A document without a layer: two sections, the first holding one
    /// SubItem `FR-900`-like; returns that SubItem's stable_id.
    fn plain_doc(&mut self) -> String {
        self.server.ok(
            "handoff_doc_save",
            json!({ "slug": "plain", "title": "Plain",
                    "body": "# Plain\n\n## One\n\ntext\n\n## Two\n\ntext\n" }),
        );
        self.server
            .ok(VERIFY, json!({ "doc_id": "plain", "action": "generate" }));
        self.server.ok(
            VERIFY,
            json!({ "doc_id": "plain", "action": "add_item", "fragment_seq": 2,
                    "description": "FR-900 layerless requirement" }),
        );
        let item = self.item("plain", 2);
        item["sub_items"][0]["stable_id"]
            .as_str()
            .unwrap_or_else(|| panic!("no stable_id in {item}"))
            .to_string()
    }

    fn layer_doc(&mut self) {
        self.server.ok(
            "handoff_doc_save",
            json!({ "slug": "reqs", "title": "Reqs", "layer": "requirement",
                    "body": "# Reqs\n\n### REQ-001 Login\n\n- priority: P2\n\nBody.\n" }),
        );
    }

    fn item(&mut self, slug: &str, seq: u64) -> Value {
        let status = self
            .server
            .call(STATUS, json!({ "doc_id": slug, "include_items": true }));
        status["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|i| i["fragment_seq"] == json!(seq))
            .unwrap_or_else(|| panic!("no item {seq} in {status}"))
            .clone()
    }

    fn sub_item(&mut self, slug: &str, stable_id: &str) -> Value {
        let status = self
            .server
            .call(STATUS, json!({ "doc_id": slug, "include_items": true }));
        status["items"]
            .as_array()
            .expect("items")
            .iter()
            .flat_map(|i| i["sub_items"].as_array().expect("sub_items"))
            .find(|s| s["stable_id"] == json!(stable_id))
            .unwrap_or_else(|| panic!("no sub item {stable_id} in {status}"))
            .clone()
    }

    fn sub_item_ids(&mut self, slug: &str) -> Vec<String> {
        let status = self
            .server
            .call(STATUS, json!({ "doc_id": slug, "include_items": true }));
        status["items"]
            .as_array()
            .expect("items")
            .iter()
            .flat_map(|i| i["sub_items"].as_array().expect("sub_items"))
            .filter_map(|s| s["stable_id"].as_str().map(String::from))
            .collect()
    }

    fn file(&self, slug: &str) -> String {
        std::fs::read_to_string(
            self.sandbox
                .handoff()
                .join("docs")
                .join(format!("_doc.{slug}.md")),
        )
        .expect("document file")
    }
}

fn assert_pending(entry: &Value) {
    assert_eq!(entry["status"], "pending", "{entry}");
    assert!(entry["reviewer"].is_null(), "{entry}");
    assert!(entry["verified_at"].is_null(), "{entry}");
}

// -- FR-V0512-014 AC1: uncheck --

#[test]
fn uncheck_returns_verified_and_skipped_entries_to_pending() {
    let mut p = Project::new();
    let sub = p.plain_doc();
    p.server.ok(
        VERIFY,
        json!({ "doc_id": "plain", "action": "check", "fragment_seq": 1, "reviewer": "user" }),
    );
    p.server.ok(
        VERIFY,
        json!({ "doc_id": "plain", "action": "check", "sub_item_id": sub, "reviewer": "ai" }),
    );
    p.server.ok(
        VERIFY,
        json!({ "doc_id": "plain", "action": "skip", "fragment_seq": 2 }),
    );
    assert!(p.file("plain").contains("content_hash_at_verify"));

    let out = p.server.call(
        VERIFY,
        json!({ "doc_id": "plain", "action": "uncheck", "fragment_seq": [1, 2] }),
    );
    assert_eq!(out["warnings"], json!([]), "{out}");
    assert_pending(&p.item("plain", 1));
    assert_pending(&p.item("plain", 2));
    assert!(
        !p.file("plain").contains("content_hash_at_verify"),
        "the hash recorded at verification must be gone"
    );
    // The SubItem was addressed separately and is still verified.
    assert_eq!(p.sub_item("plain", &sub)["status"], "verified");

    p.server.ok(
        VERIFY,
        json!({ "doc_id": "plain", "action": "uncheck", "sub_item_id": sub }),
    );
    assert_pending(&p.sub_item("plain", &sub));

    p.server.ok(
        VERIFY,
        json!({ "doc_id": "plain", "action": "skip", "fragment_seq": 2, "sub_item_index": 0 }),
    );
    let out = p.server.call(
        VERIFY,
        json!({ "doc_id": "plain", "action": "uncheck", "fragment_seq": 2, "sub_item_index": 0 }),
    );
    assert_eq!(out["verification_status"], "pending", "{out}");
    assert_pending(&p.sub_item("plain", &sub));
}

/// A freeform item has neither a section number nor a stable_id, so its label
/// is what addresses it.
#[test]
fn uncheck_returns_a_freeform_item_to_pending_by_its_label() {
    let mut p = Project::new();
    p.plain_doc();
    p.server.ok(
        VERIFY,
        json!({ "doc_id": "plain", "action": "add_item", "label": "Visual check" }),
    );
    p.server.ok(
        VERIFY,
        json!({ "doc_id": "plain", "action": "check_all", "reviewer": "user" }),
    );
    let freeform = |p: &mut Project| {
        let status = p
            .server
            .call(STATUS, json!({ "doc_id": "plain", "include_items": true }));
        status["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|i| i["label"] == "Visual check")
            .unwrap_or_else(|| panic!("no freeform item in {status}"))
            .clone()
    };
    assert_eq!(freeform(&mut p)["status"], "verified");

    // Rejected calls change nothing.
    let before = snapshot(&p.sandbox.handoff());
    for (arguments, expected) in [
        (json!({ "label": "Missing" }), "Missing"),
        (
            json!({ "label": "Visual check", "fragment_seq": 1 }),
            "cannot be combined",
        ),
        (
            json!({ "label": "Visual check", "sub_item_index": 0 }),
            "cannot be combined",
        ),
        (json!({ "label": 1 }), "'label' must be a string"),
    ] {
        let mut call = arguments.clone();
        call["doc_id"] = json!("plain");
        call["action"] = json!("uncheck");
        let error = p.server.err(VERIFY, call);
        assert!(error.contains(expected), "{arguments}: {error}");
    }
    assert_eq!(before, snapshot(&p.sandbox.handoff()));

    let out = p.sandbox.cli(&[
        "doc",
        "verify",
        "--doc-id",
        "plain",
        "--action",
        "uncheck",
        "--label",
        "Visual check",
    ]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    assert_eq!(out.json()["warnings"], json!([]), "{}", out.stdout);
    assert_pending(&freeform(&mut p));
    assert_eq!(p.item("plain", 1)["status"], "verified");

    // Pending already: nothing is written.
    let before = snapshot(&p.sandbox.handoff());
    p.server.call(
        VERIFY,
        json!({ "doc_id": "plain", "action": "uncheck", "label": "Visual check" }),
    );
    assert_eq!(before, snapshot(&p.sandbox.handoff()));
}

#[test]
fn uncheck_refreshes_the_requirements_summary() {
    let mut p = Project::new();
    p.plain_doc();
    p.server.ok(
        VERIFY,
        json!({ "doc_id": "plain", "action": "check_all", "reviewer": "user" }),
    );
    let summary_status = |p: &Project| {
        let path = p
            .sandbox
            .handoff()
            .join("docs")
            .join("_requirements_summary.json");
        let summary: Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("summary file"))
                .expect("summary JSON");
        summary["items"][0]["verification_status"].clone()
    };
    assert_eq!(summary_status(&p), "verified");

    let sub = p.sub_item_ids("plain").remove(0);
    p.server.ok(
        VERIFY,
        json!({ "doc_id": "plain", "action": "uncheck", "sub_item_id": sub }),
    );

    assert_eq!(summary_status(&p), "pending");
}

// -- FR-V0512-014 AC2: uncheck on a pending entry changes nothing --

#[test]
fn uncheck_on_a_pending_entry_succeeds_and_writes_nothing() {
    let mut p = Project::new();
    let sub = p.plain_doc();
    let before = snapshot(&p.sandbox.handoff());

    p.server.call(
        VERIFY,
        json!({ "doc_id": "plain", "action": "uncheck", "fragment_seq": 1 }),
    );
    p.server.call(
        VERIFY,
        json!({ "doc_id": "plain", "action": "uncheck", "sub_item_id": sub }),
    );

    assert_eq!(before, snapshot(&p.sandbox.handoff()));
}

#[test]
fn uncheck_of_an_unknown_section_is_rejected_and_writes_nothing() {
    let mut p = Project::new();
    p.plain_doc();
    p.server.ok(
        VERIFY,
        json!({ "doc_id": "plain", "action": "check", "fragment_seq": 1 }),
    );
    let before = snapshot(&p.sandbox.handoff());

    let error = p.server.err(
        VERIFY,
        json!({ "doc_id": "plain", "action": "uncheck", "fragment_seq": [1, 99] }),
    );

    assert!(error.contains("99"), "{error}");
    assert_eq!(before, snapshot(&p.sandbox.handoff()));
}

// -- FR-V0512-014 AC3: a layer document follows the rule of `check` --

#[test]
fn uncheck_on_a_layer_document_warns_like_check_and_undoes_only_a_skip() {
    let mut p = Project::new();
    p.layer_doc();
    p.server.ok(
        UPDATE,
        json!({ "ops": [{ "op": "set", "item": "REQ-001", "approval": "approved" }] }),
    );
    // `skip` is the one action that writes a layer SubItem's status.
    p.server.ok(
        VERIFY,
        json!({ "doc_id": "reqs", "action": "skip", "sub_item_id": "REQ-001" }),
    );
    let checked = p.server.call(
        VERIFY,
        json!({ "doc_id": "reqs", "action": "check", "fragment_seq": 1 }),
    );

    let unchecked = p.server.call(
        VERIFY,
        json!({ "doc_id": "reqs", "action": "uncheck", "fragment_seq": 1 }),
    );
    assert_eq!(unchecked["warnings"], checked["warnings"], "{unchecked}");
    assert_eq!(unchecked["warnings"].as_array().map(Vec::len), Some(1));
    assert_pending(&p.item("reqs", 1));

    let sub_check = p.server.call(
        VERIFY,
        json!({ "doc_id": "reqs", "action": "check", "sub_item_id": "REQ-001" }),
    );
    assert_eq!(p.sub_item("reqs", "REQ-001")["status"], "skipped");
    let sub_uncheck = p.server.call(
        VERIFY,
        json!({ "doc_id": "reqs", "action": "uncheck", "sub_item_id": "REQ-001" }),
    );
    assert_eq!(sub_uncheck["warnings"], sub_check["warnings"]);
    assert_eq!(p.sub_item("reqs", "REQ-001")["status"], "pending");
    let file = p.file("reqs");
    assert!(
        file.contains("approval: approved"),
        "uncheck must not touch the approval: {file}"
    );
}

#[test]
fn cli_uncheck_returns_a_section_to_pending() {
    let mut p = Project::new();
    p.plain_doc();
    let args = |action: &'static str| {
        [
            "doc",
            "verify",
            "--doc-id",
            "plain",
            "--action",
            action,
            "--fragment-seq",
            "1",
        ]
    };
    assert_eq!(p.sandbox.cli(&args("check")).code, 0);
    let out = p.sandbox.cli(&args("uncheck"));
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    assert_pending(&p.item("plain", 1));
}

// -- FR-V0512-014 AC4 / AC5: clearing a priority --

#[test]
fn set_priority_null_clears_and_an_absent_priority_is_still_an_error() {
    let mut p = Project::new();
    let sub = p.plain_doc();
    let set = |priority: Value| {
        json!({ "doc_id": "plain", "action": "set_priority",
                "sub_item_id": sub, "priority": priority })
    };
    p.server.ok(VERIFY, set(json!("P1")));
    assert_eq!(p.sub_item("plain", &sub)["priority"], "P1");

    let error = p.server.err(
        VERIFY,
        json!({ "doc_id": "plain", "action": "set_priority", "sub_item_id": sub }),
    );
    assert!(error.contains("'priority' is required"), "{error}");
    let error = p.server.err(VERIFY, set(json!(1)));
    assert!(error.contains("priority"), "{error}");
    assert_eq!(p.sub_item("plain", &sub)["priority"], "P1");

    p.server.ok(VERIFY, set(Value::Null));
    assert!(p.sub_item("plain", &sub)["priority"].is_null());
    assert!(!p.file("plain").contains("priority:"));
}

#[test]
fn trace_update_set_priority_null_clears_and_an_absent_key_keeps_it() {
    let mut p = Project::new();
    let sub = p.plain_doc();
    let set = |mut fields: Value| {
        fields["op"] = json!("set");
        fields["item"] = json!(sub);
        json!({ "ops": [fields] })
    };
    let out = p.server.call(UPDATE, set(json!({ "priority": "P0" })));
    assert!(out.get("failed").is_none(), "{out}");

    let out = p
        .server
        .call(UPDATE, set(json!({ "dev_stage": "in_progress" })));
    assert!(out.get("failed").is_none(), "{out}");
    assert_eq!(p.sub_item("plain", &sub)["priority"], "P0");

    let out = p.server.call(UPDATE, set(json!({ "priority": 1 })));
    assert_eq!(out["failed"]["op_index"], 0, "{out}");
    assert_eq!(p.sub_item("plain", &sub)["priority"], "P0");

    let before = snapshot(&p.sandbox.handoff());
    let mut preview = set(json!({ "priority": null }));
    preview["dry_run"] = json!(true);
    let out = p.server.call(UPDATE, preview);
    assert!(out.get("failed").is_none(), "{out}");
    assert_eq!(before, snapshot(&p.sandbox.handoff()));

    let out = p.server.call(UPDATE, set(json!({ "priority": null })));
    assert!(out.get("failed").is_none(), "{out}");
    assert!(p.sub_item("plain", &sub)["priority"].is_null());
}

#[test]
fn cli_clears_a_priority_through_doc_verify_and_trace_update() {
    let mut p = Project::new();
    let sub = p.plain_doc();
    let verify = |p: &Project, priority: &str| {
        p.sandbox.cli(&[
            "doc",
            "verify",
            "--doc-id",
            "plain",
            "--action",
            "set_priority",
            "--sub-item-id",
            &sub,
            "--priority",
            priority,
        ])
    };
    assert_eq!(verify(&p, "P1").code, 0);
    let out = verify(&p, "null");
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    assert!(p.sub_item("plain", &sub)["priority"].is_null());

    assert_eq!(verify(&p, "P2").code, 0);
    let ops = json!([{ "op": "set", "item": sub, "priority": null }]).to_string();
    let out = p.sandbox.cli(&["trace", "update", "--ops", &ops]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    assert!(p.sub_item("plain", &sub)["priority"].is_null());
}

#[test]
fn priority_null_on_a_layer_item_is_rejected_like_a_value() {
    let mut p = Project::new();
    p.layer_doc();
    let before = snapshot(&p.sandbox.handoff());

    for priority in [json!("P1"), Value::Null] {
        let out = p.server.call(
            UPDATE,
            json!({ "ops": [{ "op": "set", "item": "REQ-001",
                              "dev_stage": "in_progress", "priority": priority }] }),
        );
        assert_eq!(out["failed"]["op_index"], 0, "{out}");
        assert!(out.to_string().contains("body-owned"), "{out}");

        let error = p.server.err(
            VERIFY,
            json!({ "doc_id": "reqs", "action": "set_priority",
                    "sub_item_id": "REQ-001", "priority": priority }),
        );
        assert!(!error.is_empty());
    }

    assert_eq!(before, snapshot(&p.sandbox.handoff()));
    assert_eq!(p.sub_item("reqs", "REQ-001")["priority"], "P2");
}

// -- FR-V0512-017: completed_at of a task created as done --

fn get_task(server: &mut Server, id: &str) -> Value {
    let task = server.call("handoff_get_task", json!({ "task_id": id }));
    if task["task"].is_object() {
        task["task"].clone()
    } else {
        task
    }
}

fn created_id(message: &str) -> String {
    message
        .strip_prefix("Created task ")
        .and_then(|rest| rest.split(':').next())
        .unwrap_or_else(|| panic!("no task id in: {message}"))
        .to_string()
}

#[test]
fn a_task_created_as_done_records_its_creation_time_as_completed_at() {
    let mut p = Project::new();
    let task = |status: &str| json!({ "title": "T", "status": status, "schedule": { "estimate_hours": 1.0 } });

    let done = created_id(
        &p.server
            .ok("handoff_update_task", json!({ "task": task("done") })),
    );
    let todo = created_id(
        &p.server
            .ok("handoff_update_task", json!({ "task": task("todo") })),
    );
    // Upsert: an explicit id that does not exist yet.
    let mut upsert = task("done");
    upsert["id"] = json!("t40");
    p.server
        .ok("handoff_update_task", json!({ "task": upsert }));
    let mut upsert_todo = task("todo");
    upsert_todo["id"] = json!("t41");
    p.server
        .ok("handoff_update_task", json!({ "task": upsert_todo }));

    for id in [done.as_str(), "t40"] {
        let data = get_task(&mut p.server, id);
        assert!(data["completed_at"].is_string(), "{data}");
        assert_eq!(data["completed_at"], data["created_at"], "{data}");
    }
    for id in [todo.as_str(), "t41"] {
        let data = get_task(&mut p.server, id);
        assert!(data["completed_at"].is_null(), "{data}");
    }
}

#[test]
fn imported_and_cli_created_done_tasks_have_completed_at() {
    let mut p = Project::new();
    p.server.ok(
        "handoff_import_context",
        json!({ "source": { "description": "plan" },
                "tasks": [{ "title": "Imported", "status": "done",
                            "children": [{ "title": "Open", "status": "todo",
                                           "schedule": { "estimate_hours": 1.0 } }] }] }),
    );
    let imported = get_task(&mut p.server, "t1");
    assert!(imported["completed_at"].is_string(), "{imported}");
    let child = get_task(&mut p.server, "t1.1");
    assert!(child["completed_at"].is_null(), "{child}");

    let out = p.sandbox.cli(&[
        "task",
        "update",
        "--id",
        "t50",
        "--title",
        "From the CLI",
        "--status",
        "done",
        "--estimate-hours",
        "1",
    ]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    let data = get_task(&mut p.server, "t50");
    assert_eq!(data["completed_at"], data["created_at"], "{data}");
}
