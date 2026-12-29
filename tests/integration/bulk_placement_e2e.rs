//! Real-binary E2E of putting the tasks of the bulk creation paths on the
//! roadmap (FR-RMAP-002 AC12, FR-RMAP-003 AC3, SPEC-RMAP-005):
//! `handoff_import_context`, `handoff_trace_tasks` and the escalation of
//! `handoff_review_resolve`.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

const UPDATE: &str = "handoff_update_task";
const IMPORT: &str = "handoff_import_context";

fn plan_body(slug: &str, items: &[&str]) -> String {
    let mut body = format!("# {slug}\n");
    for id in items {
        body.push_str(&format!("\n## {id} Item {id}\n\nBody.\n"));
    }
    body
}

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn empty() -> Self {
        let sandbox = Sandbox::initialized("");
        let server = sandbox.server();
        Self { sandbox, server }
    }

    /// Plan `alpha` with `PL-A-1` and `PL-A-2`, plan `beta` with `PL-B-1`.
    fn new() -> Self {
        let mut p = Self::empty();
        p.doc("alpha", "plan", &plan_body("alpha", &["PL-A-1", "PL-A-2"]));
        p.doc("beta", "plan", &plan_body("beta", &["PL-B-1"]));
        p
    }

    fn doc(&mut self, slug: &str, doc_type: &str, body: &str) {
        self.server.ok(
            "handoff_doc_save",
            json!({ "slug": slug, "title": slug, "doc_type": doc_type, "layer": "requirement",
                    "body": body }),
        );
    }

    /// The task `t<n>` on `items`.
    fn add(&mut self, id: &str, items: &[&str]) {
        self.server.ok(
            UPDATE,
            json!({ "task": { "id": id, "title": format!("Task {id}"), "plan_items": items } }),
        );
    }

    fn import(&mut self, tasks: Value) -> String {
        self.server.ok(
            IMPORT,
            json!({ "source": { "description": "old notes" }, "tasks": tasks }),
        )
    }

    fn task(&mut self, id: &str) -> Value {
        self.server
            .call("handoff_get_task", json!({ "task_id": id }))
    }

    /// The `origin_task_id` stored in the task file, which `get_task` does
    /// not show. Task directories are named after their id.
    fn origin(&self, id: &str) -> Value {
        let tasks = self.sandbox.handoff().join("tasks");
        let dir = std::fs::read_dir(&tasks)
            .expect("tasks")
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                let name = path.file_name().unwrap().to_string_lossy();
                name == id || name.starts_with(&format!("{id}-"))
            })
            .unwrap_or_else(|| panic!("no directory of {id}"));
        let file = std::fs::read_dir(dir)
            .expect("task dir")
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                let name = path.file_name().unwrap().to_string_lossy();
                name.starts_with("_task.")
            })
            .expect("task file");
        let task: Value =
            serde_json::from_str(&std::fs::read_to_string(file).expect("read")).expect("json");
        task["origin_task_id"].clone()
    }

    /// The stable ids of the requirement-type links of `id`.
    fn links(&mut self, id: &str) -> Vec<String> {
        self.task(id)["task_links"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| l["link_type"] == "requirement")
            .map(|l| l["label"].as_str().unwrap().to_string())
            .collect()
    }

    /// The tasks the document side records for `item`.
    fn item_tasks(&mut self, item: &str) -> Vec<String> {
        let list = self.server.call("handoff_doc_req_list", json!({}));
        list["items"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|i| i["stable_id"] == json!(item))
            .unwrap_or_else(|| panic!("no {item} in {list}"))["task_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|id| id.as_str().unwrap().to_string())
            .collect()
    }

    fn review_item(&mut self, extra: Value) -> String {
        let mut args = json!({ "title": "Needs the user", "category": "decision" });
        for (key, value) in extra.as_object().expect("object") {
            args[key] = value.clone();
        }
        self.server.call("handoff_review_add", args)["id"]
            .as_str()
            .expect("id")
            .to_string()
    }

    fn escalate(&mut self, id: &str) -> Value {
        self.server.call(
            "handoff_review_resolve",
            json!({ "id": id, "decision": "A person has to do it", "escalate": true }),
        )
    }
}

/// The `roadmap` summary line of a text response.
fn summary(response: &str) -> Option<Value> {
    let lines: Vec<&str> = response
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("roadmap: "))
        .collect();
    assert!(lines.len() <= 1, "{response}");
    lines
        .first()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
}

fn unplaced_notices(response: &str) -> Vec<&str> {
    response
        .lines()
        .filter(|l| l.contains("ROADMAP_UNPLACED"))
        .collect()
}

fn placed(task_id: &str, items: &[&str], reason: &str) -> Value {
    json!({ "task_id": task_id, "items": items, "reason": reason })
}

#[test]
fn an_import_puts_its_tasks_on_the_plan_and_names_the_rest_in_one_line() {
    let mut p = Project::new();
    p.add("t1", &["PL-B-1"]);

    let response = p.import(json!([
        { "title": "Named", "plan_items": ["PL-A-2"], "children": [{ "title": "Below" }] },
        { "title": "Found", "origin_task_id": "t1" },
        { "title": "Nowhere one" },
        { "title": "Nowhere two" },
    ]));

    assert_eq!(
        summary(&response),
        Some(json!({
            "placed": [
                placed("t2", &["PL-A-2"], "explicit"),
                placed("t2.1", &["PL-A-2"], "inherited"),
                placed("t3", &["PL-B-1"], "origin"),
            ],
            "unplaced": ["t4", "t5"],
        })),
        "{response}"
    );
    let notices = unplaced_notices(&response);
    assert_eq!(notices.len(), 1, "{response}");
    assert!(
        notices[0].contains("t4") && notices[0].contains("t5"),
        "{response}"
    );
    assert!(!response.contains("roadmap_placement"), "{response}");

    assert_eq!(p.links("t2"), ["PL-A-2"]);
    assert!(p.links("t2.1").is_empty());
    assert_eq!(p.links("t3"), ["PL-B-1"]);
    assert_eq!(p.origin("t3"), "t1");
    assert_eq!(p.item_tasks("PL-A-2"), ["t2"]);
    assert_eq!(p.item_tasks("PL-B-1"), ["t1", "t3"]);
}

/// The session scope is read before the import closes the session.
#[test]
fn an_import_uses_the_scope_of_the_session_it_replaces() {
    let mut p = Project::new();
    p.server.ok(
        "handoff_save_context",
        json!({ "summary": "work", "session_status": "active",
                "plan_scope": [{ "doc_id": "beta" }] }),
    );

    let response = p.server.ok(
        IMPORT,
        json!({ "source": { "description": "d" }, "session": { "summary": "imported" },
                "tasks": [{ "title": "In the session" }] }),
    );

    assert_eq!(
        summary(&response),
        Some(json!({ "placed": [placed("t1", &["PL-B-1"], "session")], "unplaced": [] })),
        "{response}"
    );
}

#[test]
fn an_import_checks_its_plan_items_and_origins() {
    let mut p = Project::new();
    p.doc("reqs", "spec", "# Reqs\n\n### REQ-001 Lock\n\nIt locks.\n");

    for (task, key) in [
        (
            json!({ "title": "x", "plan_items": "PL-A-1" }),
            "plan_items",
        ),
        (json!({ "title": "x", "plan_items": [1] }), "plan_items"),
        (
            json!({ "title": "x", "origin_task_id": 5 }),
            "origin_task_id",
        ),
        (
            json!({ "title": "x", "children": [{ "title": "y", "plan_items": "PL-A-1" }] }),
            "plan_items",
        ),
    ] {
        let error = p.server.err(
            IMPORT,
            json!({ "source": { "description": "d" },
                    "tasks": [{ "title": "fine" }, task] }),
        );
        assert!(error.contains(key), "{error}");
    }
    assert!(
        p.server
            .call_text("handoff_get_task", json!({ "task_id": "t1" }))
            .is_err(),
        "a rejected import writes nothing"
    );

    let response = p.import(json!([
        { "title": "Mixed", "plan_items": ["REQ-001", "PL-404", "PL-A-1"] },
        { "title": "Lost origin", "origin_task_id": "t99" },
    ]));

    assert!(
        response.contains("NOT_A_PLAN_ITEM") && response.contains("REQ-001"),
        "{response}"
    );
    assert!(response.contains("PL-404"), "{response}");
    assert!(
        response.contains("UNKNOWN_ORIGIN_TASK") && response.contains("t99"),
        "{response}"
    );
    assert_eq!(p.links("t1"), ["PL-A-1"]);
    assert_eq!(p.task("t2")["origin_task_id"], Value::Null);
}

/// One import writes many tasks, so a warning about a link must say whose it
/// is.
#[test]
fn an_import_names_the_task_of_each_link_warning() {
    let mut p = Project::new();
    p.doc("reqs", "spec", "# Reqs\n\n### REQ-001 Lock\n\nIt locks.\n");

    let response = p.import(json!([
        { "title": "One", "plan_items": ["PL-999", "PL-A-1"] },
        { "title": "Two", "plan_items": ["PL-999", "REQ-001", "PL-A-1"] },
    ]));

    let lines = |part: &str| -> Vec<&str> {
        response
            .lines()
            .filter(|line| line.contains(part))
            .collect()
    };
    let unresolved = lines("Could not resolve requirement stable_id(s): PL-999");
    assert_eq!(unresolved.len(), 2, "{response}");
    assert!(unresolved[0].contains("task t1: "), "{response}");
    assert!(unresolved[1].contains("task t2: "), "{response}");
    let wrong = lines("NOT_A_PLAN_ITEM");
    assert_eq!(wrong.len(), 1, "{response}");
    assert!(
        wrong[0].contains("Warning [NOT_A_PLAN_ITEM]: task t2: REQ-001"),
        "{response}"
    );
}

/// A named item of a frozen milestone gets no placement notice, so the
/// advisory about the milestone is what says which task joined it.
#[test]
fn an_import_names_the_task_of_each_frozen_milestone_warning() {
    let sandbox = Sandbox::initialized("\n[milestones.cold]\nstatus = \"frozen\"\n");
    let server = sandbox.server();
    let mut p = Project { sandbox, server };
    p.doc(
        "alpha",
        "plan",
        "# alpha\n\n## PL-A-1 One\n\n- milestone: cold\n\nBody.\n",
    );

    let response = p.import(json!([
        { "title": "One", "plan_items": ["PL-A-1"] },
        { "title": "Two", "plan_items": ["PL-A-1"] },
    ]));

    let frozen: Vec<&str> = response
        .lines()
        .filter(|line| line.contains("'cold' is frozen"))
        .collect();
    assert_eq!(frozen.len(), 2, "{response}");
    assert!(
        frozen[0].contains("Warning: task t1: milestone"),
        "{response}"
    );
    assert!(
        frozen[1].contains("Warning: task t2: milestone"),
        "{response}"
    );
}

/// The second task cannot be written: the first one, already on disk, must
/// not be listed by an item it does not link to, or the other way around.
#[test]
fn an_import_that_fails_half_way_leaves_no_link_on_one_side() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-1"]);
    // A file where the directory of the second imported task would go.
    std::fs::write(p.sandbox.handoff().join("tasks").join("t3-second"), "").unwrap();

    let error = p.server.err(
        IMPORT,
        json!({ "source": { "description": "d" }, "tasks": [
            { "title": "First", "plan_items": ["PL-A-2"] },
            { "title": "Second", "plan_items": ["PL-A-2"] },
        ] }),
    );

    assert!(error.contains("t3"), "{error}");
    assert!(p.links("t2").is_empty(), "{error}");
    assert!(p.item_tasks("PL-A-2").is_empty(), "{error}");
}

#[test]
fn generated_tasks_inherit_the_items_of_their_parent() {
    let mut p = Project::new();
    p.doc(
        "reqs",
        "spec",
        "# Reqs\n\n### REQ-001 Lock\n\nIt locks.\n\n### REQ-002 Open\n\nIt opens.\n",
    );
    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "checks", "title": "checks", "doc_type": "spec", "layer": "acceptance",
                "body": "# Checks\n\n### AT-001 Lock\n\n- verifies: REQ-001\n\nTry it.\n" }),
    );
    p.add("t1", &["PL-A-2"]);

    let out = p.server.call(
        "handoff_trace_tasks",
        json!({ "mode": "apply", "estimate_hours": 1, "parent_id": "t1",
                "items": ["REQ-001", "REQ-002", "AT-001"] }),
    );

    let created = out["created"].as_array().expect("created");
    let role_of = |role: &str| -> Vec<&str> {
        created
            .iter()
            .filter(|c| c["role"] == role)
            .map(|c| c["task_id"].as_str().unwrap())
            .collect()
    };
    let (implements, executes) = (role_of("implements"), role_of("executes"));
    assert_eq!((implements.len(), executes.len()), (2, 1), "{out}");
    let expected: Vec<Value> = implements
        .iter()
        .map(|id| placed(id, &["PL-A-2"], "inherited"))
        .collect();
    // The test run is neither placed nor reported.
    assert_eq!(
        out["roadmap"],
        json!({ "placed": expected, "unplaced": [] }),
        "{out}"
    );
    // Inherited: no new link.
    assert_eq!(p.links(implements[0]).len(), 1, "{out}");
    assert_eq!(p.item_tasks("PL-A-2"), ["t1"]);
}

#[test]
fn generated_tasks_without_a_place_are_named_in_one_warning() {
    let mut p = Project::new();
    p.doc(
        "reqs",
        "spec",
        "# Reqs\n\n### REQ-001 Lock\n\nIt locks.\n\n### REQ-002 Open\n\nIt opens.\n",
    );

    let out = p.server.call(
        "handoff_trace_tasks",
        json!({ "mode": "apply", "estimate_hours": 1, "items": ["REQ-001", "REQ-002"] }),
    );

    assert_eq!(
        out["roadmap"],
        json!({ "placed": [], "unplaced": ["t1", "t2"] }),
        "{out}"
    );
    let notices: Vec<&str> = out["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .filter_map(Value::as_str)
        .filter(|w| w.contains("ROADMAP_UNPLACED"))
        .collect();
    assert_eq!(notices.len(), 1, "{out}");
    assert!(
        notices[0].contains("t1") && notices[0].contains("t2"),
        "{out}"
    );
    let preview = p.server.call("handoff_trace_tasks", json!({}));
    assert_eq!(preview.get("roadmap"), None, "{preview}");
}

#[test]
fn an_escalated_item_goes_to_the_item_of_its_task() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-2"]);
    let item = p.review_item(json!({ "task_id": "t1" }));

    let out = p.escalate(&item);

    let task = out["escalated_task_id"].as_str().expect("task id");
    assert_eq!(out["roadmap_placement"]["placed"], true, "{out}");
    assert_eq!(
        out["roadmap_placement"]["items"],
        json!(["PL-A-2"]),
        "{out}"
    );
    assert_eq!(out["roadmap_placement"]["reason"], "origin", "{out}");
    assert_eq!(out["warnings"], json!([]), "{out}");
    assert_eq!(p.links(task), ["PL-A-2"]);
    assert_eq!(p.origin(task), "t1");
}

#[test]
fn an_escalated_item_without_a_task_is_offered_candidates() {
    let mut p = Project::new();
    let item = p.review_item(json!({}));

    let out = p.escalate(&item);

    assert_eq!(out["roadmap_placement"]["placed"], false, "{out}");
    assert_eq!(
        out["roadmap_placement"]["candidates"][0]["id"], "PL-A-1",
        "{out}"
    );
    let warnings = out["warnings"].to_string();
    assert!(warnings.contains("ROADMAP_UNPLACED"), "{out}");
}

/// A broken task file of the origin does not stop the escalation.
#[test]
fn an_escalation_whose_origin_cannot_be_read_is_still_done() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-2"]);
    let item = p.review_item(json!({ "task_id": "t1" }));
    break_task(&p, "t1");

    let out = p.escalate(&item);

    assert!(out["escalated_task_id"].is_string(), "{out}");
    let warnings = out["warnings"].to_string();
    assert!(warnings.contains("origin_task_id 't1'"), "{out}");
}

#[test]
fn a_project_without_plan_items_is_told_nothing_new() {
    let mut p = Project::empty();
    p.doc("reqs", "spec", "# Reqs\n\n### REQ-001 Lock\n\nIt locks.\n");

    let response = p.import(json!([{ "title": "Imported" }]));
    assert_eq!(summary(&response), None, "{response}");
    assert!(!response.contains("ROADMAP"), "{response}");

    let out = p.server.call(
        "handoff_trace_tasks",
        json!({ "mode": "apply", "estimate_hours": 1 }),
    );
    assert_eq!(out.get("roadmap"), None, "{out}");

    let item = p.review_item(json!({ "task_id": "t1" }));
    let out = p.escalate(&item);
    assert_eq!(out.get("roadmap_placement"), None, "{out}");
    assert_eq!(out["warnings"], json!([]), "{out}");
}

/// Replaces the task file of `id` with something that is not JSON.
fn break_task(p: &Project, id: &str) {
    let tasks = p.sandbox.handoff().join("tasks");
    let dir = std::fs::read_dir(&tasks)
        .expect("tasks")
        .flatten()
        .map(|e| e.path())
        .find(|path| {
            path.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(&format!("{id}-")))
        })
        .expect("task dir");
    for file in std::fs::read_dir(dir).expect("task").flatten() {
        if file.file_name().to_string_lossy().starts_with("_task.") {
            std::fs::write(file.path(), "not json").expect("break");
        }
    }
}

#[test]
fn an_origin_that_cannot_be_read_is_named_and_nothing_is_written() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-1"]);
    break_task(&p, "t1");

    let error = p.server.err(
        UPDATE,
        json!({ "task": { "title": "New", "origin_task_id": "t1" } }),
    );
    assert!(error.contains("origin_task_id 't1'"), "{error}");

    let error = p.server.err(
        IMPORT,
        json!({ "source": { "description": "d" }, "tasks": [
            { "title": "Fine" }, { "title": "New", "origin_task_id": "t1" },
        ] }),
    );
    assert!(error.contains("origin_task_id 't1'"), "{error}");
    let tasks = std::fs::read_dir(p.sandbox.handoff().join("tasks"))
        .expect("tasks")
        .flatten()
        .filter(|e| e.path().is_dir())
        .count();
    assert_eq!(tasks, 1, "{error}");
}

#[test]
fn a_task_file_with_an_unknown_status_is_named_when_placing() {
    let mut p = Project::new();
    let dir = p.sandbox.handoff().join("tasks").join("t7-odd");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("_task.wat.json"), r#"{"id":"t7","title":"Odd"}"#).unwrap();

    let response = p.server.ok(UPDATE, json!({ "task": { "title": "New" } }));

    let warning = response
        .lines()
        .find(|l| l.contains("without the task(s) that could not be read"))
        .unwrap_or_else(|| panic!("no warning in: {response}"));
    assert!(warning.contains("t7"), "{response}");
}
