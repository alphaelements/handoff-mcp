//! Real-binary E2E of putting a new task on the roadmap (FR-RMAP-002,
//! FR-RMAP-003, SPEC-RMAP-005, and the second half of FR-RMAP-009 AC4).

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

const UPDATE: &str = "handoff_update_task";

/// `v1` is released, `v2` takes work, `cold` is frozen.
const MILESTONES: &str = r#"
[milestones.v1]
status = "released"

[milestones.v2]
status = "active"

[milestones.cold]
status = "frozen"
"#;

/// Items of a plan as `(id, milestone)`.
fn plan_body(slug: &str, items: &[(&str, &str)]) -> String {
    let mut body = format!("# {slug}\n");
    for (id, milestone) in items {
        body.push_str(&format!("\n## {id} Item {id}\n\n"));
        if !milestone.is_empty() {
            body.push_str(&format!("- milestone: {milestone}\n\n"));
        }
        body.push_str("Body.\n");
    }
    body
}

fn save_doc(server: &mut Server, slug: &str, doc_type: &str, body: &str) {
    server.ok(
        "handoff_doc_save",
        json!({ "slug": slug, "title": slug, "doc_type": doc_type, "layer": "requirement",
                "body": body }),
    );
}

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn empty(config: &str) -> Self {
        let sandbox = Sandbox::initialized(&format!("{config}\n{MILESTONES}"));
        let server = sandbox.server();
        Self { sandbox, server }
    }

    /// Plan `alpha` with `PL-A-1` and `PL-A-2`, plan `beta` with `PL-B-1`.
    fn new() -> Self {
        Self::with_config("")
    }

    fn with_config(config: &str) -> Self {
        let mut p = Self::empty(config);
        p.plan("alpha", &[("PL-A-1", ""), ("PL-A-2", "")]);
        p.plan("beta", &[("PL-B-1", "")]);
        p
    }

    fn plan(&mut self, slug: &str, items: &[(&str, &str)]) {
        save_doc(&mut self.server, slug, "plan", &plan_body(slug, items));
    }

    /// Creates a task and returns the response.
    fn create(&mut self, mut task: Value) -> String {
        if task.get("title").is_none() {
            task["title"] = json!("New work");
        }
        self.server.ok(UPDATE, json!({ "task": task }))
    }

    fn add(&mut self, id: &str, items: &[&str]) {
        self.create(json!({ "id": id, "title": format!("Task {id}"), "plan_items": items }));
    }

    fn finish(&mut self, id: &str) {
        self.server.ok(
            UPDATE,
            json!({ "task": { "id": id, "status": "done",
                              "schedule": { "estimate_hours": 1 } } }),
        );
    }

    fn task(&mut self, id: &str) -> Value {
        self.server
            .call("handoff_get_task", json!({ "task_id": id }))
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

    /// The task file as stored, for keys `get_task` does not show.
    fn stored(&self, id: &str) -> Value {
        fn find(dir: &std::path::Path, id: &str) -> Option<Value> {
            for entry in std::fs::read_dir(dir).ok()?.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if let Some(found) = find(&path, id) {
                        return Some(found);
                    }
                } else if path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("_task."))
                {
                    let value: Value =
                        serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
                    if value["id"] == json!(id) {
                        return Some(value);
                    }
                }
            }
            None
        }
        find(&self.sandbox.handoff().join("tasks"), id).unwrap_or_else(|| panic!("no task {id}"))
    }

    /// The `dev_stage` of a plan item.
    fn stage(&mut self, item: &str) -> String {
        let list = self.server.call("handoff_doc_req_list", json!({}));
        list["items"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|i| i["stable_id"] == json!(item))
            .unwrap_or_else(|| panic!("no {item} in {list}"))["dev_stage"]
            .as_str()
            .unwrap_or("not_started")
            .to_string()
    }

    fn start_session(server: &mut Server, scope: Value) {
        server.ok(
            "handoff_save_context",
            json!({ "summary": "work", "session_status": "active", "plan_scope": scope }),
        );
    }
}

/// The `roadmap_placement` line of a response.
fn placement(response: &str) -> Option<Value> {
    let line = response
        .lines()
        .find_map(|l| l.strip_prefix("roadmap_placement: "))?;
    Some(serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
}

fn placed(response: &str) -> Value {
    placement(response).unwrap_or_else(|| panic!("no placement line in: {response}"))
}

/// The item ids of the candidates, in order.
fn candidates(response: &str) -> Vec<String> {
    placed(response)["candidates"]
        .as_array()
        .expect("candidates")
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_string())
        .collect()
}

#[track_caller]
fn assert_unplaced(response: &str) {
    let line = placed(response);
    assert_eq!(line["placed"], false, "{response}");
    assert_eq!(line["items"], json!([]), "{response}");
    assert_eq!(line["reason"], Value::Null, "{response}");
    assert!(
        response.contains("Info [ROADMAP_UNPLACED]"),
        "no notice in: {response}"
    );
}

#[track_caller]
fn assert_silent(response: &str) {
    assert!(
        !response.contains("roadmap_placement") && !response.contains("ROADMAP_"),
        "{response}"
    );
}

#[test]
fn a_task_found_while_working_goes_to_the_item_of_its_origin() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-2"]);
    let response = p.create(json!({ "id": "t2", "origin_task_id": "t1" }));

    assert_eq!(p.links("t2"), ["PL-A-2"], "{response}");
    assert_eq!(p.stored("t2")["origin_task_id"], "t1");
    assert_eq!(
        response.lines().last().unwrap(),
        r#"roadmap_placement: {"placed":true,"items":["PL-A-2"],"reason":"origin","milestone":null,"candidates":[]}"#
    );
    assert_eq!(p.task("t2")["task_links"][0]["role"], "implements");
}

#[test]
fn a_child_inherits_the_item_of_its_parent_without_a_link() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-2"]);
    let response = p.server.ok(
        UPDATE,
        json!({ "task": { "title": "Child" }, "parent_id": "t1" }),
    );

    let line = placed(&response);
    assert_eq!(line["placed"], true, "{response}");
    assert_eq!(line["reason"], "inherited", "{response}");
    assert_eq!(line["items"], json!(["PL-A-2"]), "{response}");
    assert!(p.links("t1.1").is_empty(), "{response}");
    assert!(!response.contains("ROADMAP_UNPLACED"), "{response}");
}

#[test]
fn the_one_item_of_the_session_scope_takes_a_task_without_origin_or_parent() {
    let mut p = Project::new();
    Project::start_session(
        &mut p.server,
        json!([{ "doc_id": "alpha", "items": ["PL-A-2"] }]),
    );
    let response = p.create(json!({ "id": "t1" }));

    assert_eq!(p.links("t1"), ["PL-A-2"], "{response}");
    assert_eq!(placed(&response)["reason"], "session", "{response}");
}

/// FR-RMAP-009 AC4, second half.
#[test]
fn the_scope_of_another_agents_session_is_never_used() {
    let mut p = Project::new();
    Project::start_session(
        &mut p.server,
        json!([{ "doc_id": "alpha", "items": ["PL-A-1"] }]),
    );
    let mut other = p.sandbox.server();
    Project::start_session(
        &mut other,
        json!([{ "doc_id": "alpha", "items": ["PL-A-2"] }]),
    );
    // Each agent gets its own item, also while the other's session is newer.
    p.create(json!({ "id": "t1" }));
    other.ok(UPDATE, json!({ "task": { "id": "t2", "title": "Two" } }));
    assert_eq!(p.links("t1"), ["PL-A-1"]);
    assert_eq!(p.links("t2"), ["PL-A-2"]);

    // An agent without a session, with two other scopes in the worktree.
    let mut third = p.sandbox.server();
    let response = third.ok(UPDATE, json!({ "task": { "id": "t3", "title": "Three" } }));
    assert!(p.links("t3").is_empty(), "{response}");
    assert_unplaced(&response);
}

/// FR-RMAP-002 AC11.
#[test]
fn a_cli_caller_without_an_agent_id_uses_no_session_scope() {
    let mut p = Project::new();
    Project::start_session(
        &mut p.server,
        json!([{ "doc_id": "alpha", "items": ["PL-A-2"] }]),
    );
    let output = p
        .sandbox
        .cli(&["task", "update", "--id", "t1", "--title", "From CLI"]);

    assert_eq!(output.code, 0, "{}{}", output.stdout, output.stderr);
    assert!(p.links("t1").is_empty(), "{}", output.stdout);
    assert_unplaced(output.stdout.trim_end());
    assert_eq!(candidates(output.stdout.trim_end()), ["PL-A-1", "PL-B-1"]);
}

#[test]
fn the_cli_takes_the_origin_of_a_task() {
    let mut p = Project::new();
    p.add("t1", &["PL-B-1"]);
    let output = p.sandbox.cli(&[
        "task",
        "update",
        "--id",
        "t2",
        "--title",
        "From CLI",
        "--origin-task-id",
        "t1",
    ]);

    assert_eq!(output.code, 0, "{}{}", output.stdout, output.stderr);
    assert_eq!(p.links("t2"), ["PL-B-1"], "{}", output.stdout);
    assert_eq!(p.stored("t2")["origin_task_id"], "t1");
}

/// FR-RMAP-002 AC4, SPEC-RMAP-005 AC2.
#[test]
fn the_item_of_a_released_milestone_takes_nothing() {
    let mut p = Project::new();
    p.plan("old", &[("PL-O-1", "v1")]);
    p.add("t1", &["PL-O-1"]);
    let response = p.create(json!({ "id": "t2", "origin_task_id": "t1", "labels": ["bug"] }));

    assert!(p.links("t2").is_empty(), "{response}");
    assert_unplaced(&response);
    assert_eq!(candidates(&response), ["PL-A-1", "PL-B-1"], "{response}");
}

/// FR-RMAP-002 AC5.
#[test]
fn tasks_kept_off_the_roadmap_are_neither_placed_nor_reported() {
    let mut p = Project::new();
    save_doc(
        &mut p.server,
        "reqs",
        "spec",
        "# R\n\n## FR-001 A\n\nBody.\n",
    );
    p.add("t1", &["PL-A-1"]);
    p.create(json!({ "id": "t2", "labels": ["no-roadmap"] }));

    for task in [
        json!({ "id": "t3", "origin_task_id": "t1", "labels": ["no-roadmap"] }),
        json!({ "id": "t4", "origin_task_id": "t1", "requirement_ids": ["FR-001"],
                "requirement_roles": { "FR-001": "executes" } }),
        json!({ "id": "t5", "origin_task_id": "t1", "status": "skipped" }),
    ] {
        let id = task["id"].as_str().unwrap().to_string();
        let response = p.create(task);
        assert_silent(&response);
        assert!(!p.links(&id).contains(&"PL-A-1".to_string()), "{response}");
    }
    let child = p.server.ok(
        UPDATE,
        json!({ "task": { "title": "Child" }, "parent_id": "t2" }),
    );
    assert_silent(&child);
}

/// FR-RMAP-002 AC6.
#[test]
fn suggest_names_the_item_first_and_writes_nothing() {
    let mut p = Project::with_config("[roadmap]\nauto_place = \"suggest\"\n");
    p.add("t1", &["PL-B-1"]);
    let response = p.create(json!({ "id": "t2", "origin_task_id": "t1" }));

    assert!(p.links("t2").is_empty(), "{response}");
    assert_unplaced(&response);
    assert_eq!(candidates(&response)[0], "PL-B-1", "{response}");
    assert_eq!(placed(&response)["candidates"][0]["reason"], "origin");

    // Inheriting writes no link, and an explicit item is always linked.
    let child = p.server.ok(
        UPDATE,
        json!({ "task": { "title": "Child" }, "parent_id": "t1" }),
    );
    assert_eq!(placed(&child)["reason"], "inherited", "{child}");
    let explicit = p.create(json!({ "id": "t3", "plan_items": ["PL-A-1"] }));
    assert_eq!(placed(&explicit)["reason"], "explicit", "{explicit}");
}

/// SPEC-RMAP-005 AC5.
#[test]
fn off_places_only_what_the_call_names_and_says_nothing_else() {
    let mut p = Project::with_config("[roadmap]\nauto_place = \"off\"\n");
    Project::start_session(
        &mut p.server,
        json!([{ "doc_id": "alpha", "items": ["PL-A-2"] }]),
    );
    p.add("t1", &["PL-B-1"]);
    let response = p.create(json!({ "id": "t2", "origin_task_id": "t1" }));
    assert!(p.links("t2").is_empty(), "{response}");
    assert_silent(&response);
    assert_silent(&p.create(json!({ "id": "t3" })));

    let explicit = p.create(json!({ "id": "t4", "plan_items": ["PL-A-1"] }));
    assert_eq!(placed(&explicit)["reason"], "explicit", "{explicit}");
}

/// FR-RMAP-002 AC7.
#[test]
fn without_an_active_plan_the_response_is_unchanged() {
    let mut p = Project::empty("");
    p.plan("alpha", &[("PL-A-1", "")]);
    p.add("t1", &["PL-A-1"]);
    p.finish("t1");
    // A finished plan in the session scope takes no new task by itself.
    Project::start_session(&mut p.server, json!([]));
    p.server.ok(
        "handoff_save_context",
        json!({ "summary": "work", "session_status": "active",
                "plan_scope": [{ "doc_id": "alpha" }] }),
    );
    p.create(json!({ "id": "t2", "title": "Unrelated", "labels": ["no-roadmap"] }));

    let response = p.create(json!({ "id": "t3", "title": "New work" }));
    assert_eq!(response, "Created task t3: New work [todo]");
    let response = p.create(json!({ "id": "t4", "title": "Also", "origin_task_id": "t2" }));
    assert_eq!(response, "Created task t4: Also [todo]");
    assert!(p.links("t3").is_empty());
}

/// FR-RMAP-002 AC8.
#[test]
fn a_task_added_to_an_implemented_item_reopens_it() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-1"]);
    p.finish("t1");
    assert_eq!(p.stage("PL-A-1"), "implemented");

    let response = p.create(json!({ "id": "t2", "origin_task_id": "t1" }));

    assert_eq!(p.links("t2"), ["PL-A-1"], "{response}");
    assert_eq!(p.stage("PL-A-1"), "in_progress");
}

/// FR-RMAP-002 AC9.
#[test]
fn the_plan_whose_last_task_was_just_finished_takes_the_next_one() {
    let mut p = Project::empty("");
    p.plan("alpha", &[("PL-A-1", "")]);
    p.add("t1", &["PL-A-1"]);
    p.finish("t1");

    let response = p.create(json!({ "id": "t2", "origin_task_id": "t1" }));
    assert_eq!(p.links("t2"), ["PL-A-1"], "{response}");
    assert_eq!(placed(&response)["reason"], "origin", "{response}");
}

/// FR-RMAP-002 AC10.
#[test]
fn an_origin_on_two_plans_leaves_the_choice_to_the_caller() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-1", "PL-B-1"]);
    // Also when the session has one item of its own.
    Project::start_session(
        &mut p.server,
        json!([{ "doc_id": "alpha", "items": ["PL-A-2"] }]),
    );
    let response = p.create(json!({ "id": "t2", "origin_task_id": "t1" }));

    assert!(p.links("t2").is_empty(), "{response}");
    assert_unplaced(&response);
    assert_eq!(candidates(&response)[..2], ["PL-A-1", "PL-B-1"]);
    let first = &placed(&response)["candidates"][0];
    assert_eq!(first["reason"], "origin", "{response}");
    assert_eq!(first["title"], "Item PL-A-1", "{response}");
    assert!(first["doc_id"].as_str().is_some_and(|d| !d.is_empty()));
}

/// SPEC-RMAP-005 AC1.
#[test]
fn of_two_items_of_the_origin_the_unfinished_one_is_taken() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-1", "PL-A-2"]);
    p.add("t2", &["PL-A-2"]);
    p.finish("t2");
    p.finish("t1");
    p.add("t3", &["PL-A-1"]);

    let response = p.create(json!({ "id": "t4", "origin_task_id": "t1" }));
    assert_eq!(p.links("t4"), ["PL-A-1"], "{response}");
}

/// FR-RMAP-002 AC13, SPEC-RMAP-005 AC3.
#[test]
fn a_frozen_item_takes_bugs_and_no_improvements() {
    let mut p = Project::new();
    p.plan("ice", &[("PL-I-1", "cold")]);
    p.add("t1", &["PL-I-1"]);

    let bug = p.create(json!({ "id": "t2", "origin_task_id": "t1", "labels": ["bug"] }));
    assert_eq!(p.links("t2"), ["PL-I-1"], "{bug}");
    assert!(bug.contains("Warning [ROADMAP_FROZEN_SCOPE]"), "{bug}");
    assert_eq!(placed(&bug)["milestone"], "cold", "{bug}");
    assert_eq!(bug.matches("frozen").count(), 1, "said once: {bug}");

    let improvement = p.create(json!({ "id": "t3", "origin_task_id": "t1",
                                       "labels": ["review-followup"] }));
    assert!(p.links("t3").is_empty(), "{improvement}");
    assert_unplaced(&improvement);
    assert_eq!(candidates(&improvement)[0], "PL-I-1", "{improvement}");
    assert_eq!(placed(&improvement)["candidates"][0]["reason"], "frozen");
    // The work that was there stays, and is still offered.
    assert_eq!(p.links("t1"), ["PL-I-1"]);
    let next = p.server.call(
        "handoff_roadmap",
        json!({ "action": "next", "selector": "ice" }),
    );
    let batch = crate::support::onboarding_e2e::ids(&next["tracks"]["main"]["batch"]);
    assert!(batch.contains(&"t1"), "{next}");
}

#[test]
fn a_child_of_a_task_on_a_frozen_item_is_told_the_scope_grows() {
    let mut p = Project::new();
    p.plan("ice", &[("PL-I-1", "cold")]);
    p.add("t1", &["PL-I-1"]);
    let response = p.server.ok(
        UPDATE,
        json!({ "task": { "title": "Child" }, "parent_id": "t1" }),
    );

    assert_eq!(placed(&response)["reason"], "inherited", "{response}");
    assert!(
        response.contains("Warning [ROADMAP_FROZEN_SCOPE]"),
        "{response}"
    );
    assert_eq!(p.stored("t1.1")["schedule"]["milestone"], "cold");
}

#[test]
fn a_closed_item_named_by_the_call_is_linked_with_a_warning() {
    let mut p = Project::new();
    p.plan("old", &[("PL-O-1", "v1")]);
    let response = p.create(json!({ "id": "t1", "plan_items": ["PL-O-1"] }));

    assert_eq!(p.links("t1"), ["PL-O-1"], "{response}");
    assert!(
        response.contains("Warning [ROADMAP_CLOSED_ITEM]"),
        "{response}"
    );
    assert_eq!(placed(&response)["reason"], "explicit", "{response}");
}

/// FR-RMAP-002 AC14, SPEC-RMAP-005 AC4.
#[test]
fn the_milestone_of_the_item_is_given_to_a_task_without_one() {
    let mut p = Project::new();
    p.plan("next", &[("PL-N-1", "v2")]);
    p.add("t1", &["PL-N-1"]);
    assert_eq!(p.stored("t1")["schedule"]["milestone"], "v2");

    let response = p.create(json!({ "id": "t2", "origin_task_id": "t1" }));
    assert_eq!(placed(&response)["milestone"], "v2", "{response}");
    assert_eq!(p.stored("t2")["schedule"]["milestone"], "v2");

    let response = p.create(json!({ "id": "t3", "origin_task_id": "t1",
                                    "schedule": { "milestone": "v1" } }));
    assert!(
        response.contains("Warning [ROADMAP_MILESTONE_DIFFERS]"),
        "{response}"
    );
    assert_eq!(p.stored("t3")["schedule"]["milestone"], "v1");
    assert_eq!(p.links("t3"), ["PL-N-1"]);
    assert_eq!(placed(&response)["milestone"], "v1", "{response}");
}

/// FR-RMAP-003 AC1: requirement links do not silence the notice, and the
/// lines the response already had stay.
#[test]
fn an_unplaced_task_is_told_with_candidates() {
    let mut p = Project::new();
    save_doc(
        &mut p.server,
        "reqs",
        "spec",
        "# R\n\n## FR-001 A\n\nBody.\n",
    );
    let linked = p.create(json!({ "id": "t1", "requirement_ids": ["FR-001"] }));
    assert_unplaced(&linked);
    assert_eq!(candidates(&linked), ["PL-A-1", "PL-B-1"], "{linked}");

    let unlinked = p.create(json!({ "id": "t2" }));
    let at = |needle: &str| {
        unlinked
            .find(needle)
            .unwrap_or_else(|| panic!("no {needle} in {unlinked}"))
    };
    assert!(at("Info [REQUIREMENT_LINK_MISSING]") < at("Info [TRACE_PROPOSE]"));
    assert!(at("Info [TRACE_PROPOSE]") < at("roadmap_placement:"));
    assert!(at("roadmap_placement:") < at("Info [ROADMAP_UNPLACED]"));
}

/// FR-RMAP-003 AC2.
#[test]
fn the_item_of_a_task_for_the_same_requirement_is_suggested_first() {
    let mut p = Project::new();
    p.plan("gamma", &[("PL-004", "")]);
    save_doc(
        &mut p.server,
        "reqs",
        "spec",
        "# R\n\n## FR-001 A\n\nBody.\n",
    );
    p.create(json!({ "id": "t1", "requirement_ids": ["FR-001"], "plan_items": ["PL-004"] }));

    let response = p.create(json!({ "id": "t2", "requirement_ids": ["FR-001"] }));
    assert_eq!(candidates(&response)[0], "PL-004", "{response}");
    assert_eq!(
        placed(&response)["candidates"][0]["reason"],
        "same_requirement"
    );
    assert_eq!(candidates(&response).len(), 3, "{response}");
}

#[test]
fn items_of_the_tasks_milestone_come_before_the_first_item_of_each_plan() {
    let mut p = Project::new();
    p.plan("next", &[("PL-N-1", ""), ("PL-N-2", "v2")]);
    let response = p.create(json!({ "id": "t1", "schedule": { "milestone": "v2" } }));

    assert_eq!(candidates(&response)[0], "PL-N-2", "{response}");
    assert_eq!(
        placed(&response)["candidates"][0]["reason"],
        "same_milestone"
    );
}

/// FR-RMAP-003 AC4.
#[test]
fn an_unreadable_plan_document_is_named_and_the_task_is_created() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-1"]);
    p.sandbox.write(
        ".handoff/docs/_doc.broken-plan.md",
        "---\nid: doc-x\ndoc_type: plan\ntitle: [unclosed\n---\n# X\n",
    );
    let response = p.create(json!({ "id": "t2", "origin_task_id": "t1" }));

    assert_eq!(p.links("t2"), ["PL-A-1"], "{response}");
    assert!(
        response.lines().any(|l| l.starts_with("Warning")
            && l.contains("broken-plan")
            && l.contains("roadmap")),
        "{response}"
    );
}

#[test]
fn a_failed_placement_is_a_warning_and_the_task_is_created() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-1"]);
    p.sandbox.append_config("[roadmap\n");
    let response = p.create(json!({ "id": "t2", "origin_task_id": "t1" }));

    assert!(
        response.contains("Warning [ROADMAP_PLACEMENT_FAILED]"),
        "{response}"
    );
    assert!(response.starts_with("Created task t2"), "{response}");
    assert!(p.links("t2").is_empty(), "{response}");
}

/// SPEC-RMAP-005 AC6.
#[test]
fn without_a_plan_item_only_the_origin_is_stored() {
    let mut p = Project::empty("");
    p.create(json!({ "id": "t1" }));
    let response = p.create(json!({ "id": "t2", "origin_task_id": "t1" }));
    assert_eq!(response, "Created task t2: New work [todo]");
    assert_eq!(p.stored("t2")["origin_task_id"], "t1");
}

#[test]
fn an_unknown_origin_is_a_warning_and_is_not_stored() {
    let mut p = Project::new();
    let response = p.create(json!({ "id": "t1", "origin_task_id": "t99" }));

    assert!(
        response.contains("Warning [UNKNOWN_ORIGIN_TASK]"),
        "{response}"
    );
    assert!(response.contains("t99"), "{response}");
    assert!(p.stored("t1").get("origin_task_id").is_none());
    assert_unplaced(&response);
}

/// SPEC-RMAP-005 AC7.
#[test]
fn the_origin_cannot_be_changed_after_creation() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-1"]);
    p.create(json!({ "id": "t2" }));

    let error = p.server.err(
        UPDATE,
        json!({ "task": { "id": "t2", "title": "Renamed", "origin_task_id": "t1" } }),
    );

    assert!(error.contains("origin_task_id"), "{error}");
    assert_eq!(p.task("t2")["title"], "New work");
    assert!(p.stored("t2").get("origin_task_id").is_none());
    let error = p.server.err(
        UPDATE,
        json!({ "task": { "title": "Bad", "origin_task_id": 1 } }),
    );
    assert!(error.contains("origin_task_id"), "{error}");
}

#[test]
fn a_blank_origin_and_the_new_task_itself_are_unknown_origins() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-1"]);
    for (id, origin) in [("t2", ""), ("t3", "t3")] {
        let response = p.create(json!({ "id": id, "origin_task_id": origin }));
        assert!(
            response.contains("Warning [UNKNOWN_ORIGIN_TASK]"),
            "{origin:?}: {response}"
        );
        assert!(p.stored(id).get("origin_task_id").is_none());
        assert!(p.links(id).is_empty(), "{response}");
    }
}

#[test]
fn a_task_created_as_done_is_placed_too() {
    let mut p = Project::new();
    p.add("t1", &["PL-A-1"]);
    let response = p.create(
        json!({ "id": "t2", "origin_task_id": "t1", "status": "done",
                                    "schedule": { "estimate_hours": 1 } }),
    );
    assert_eq!(p.links("t2"), ["PL-A-1"], "{response}");
}

#[test]
fn a_plan_item_in_requirement_ids_is_an_explicit_choice() {
    let mut p = Project::new();
    let response = p.create(json!({ "id": "t1", "requirement_ids": ["PL-B-1"] }));
    let line = placed(&response);
    assert_eq!(line["reason"], "explicit", "{response}");
    assert_eq!(line["items"], json!(["PL-B-1"]), "{response}");
}

/// SPEC-RMAP-003: with two sessions of its own in the worktree the caller's
/// scope is unknown.
#[test]
fn several_sessions_of_the_caller_give_no_scope_and_are_named() {
    let mut p = Project::new();
    Project::start_session(
        &mut p.server,
        json!([{ "doc_id": "alpha", "items": ["PL-A-1"] }]),
    );
    // A second active session of the same owner and worktree.
    let dir = p.sandbox.handoff().join("sessions");
    let first = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.to_string_lossy().ends_with(".active.json"))
        .expect("an active session");
    let mut copy: Value = serde_json::from_str(&std::fs::read_to_string(first).unwrap()).unwrap();
    copy["id"] = json!("s-copy");
    std::fs::write(
        dir.join("s-copy.active.json"),
        serde_json::to_string(&copy).unwrap(),
    )
    .unwrap();

    let response = p.create(json!({ "id": "t1" }));

    assert!(p.links("t1").is_empty(), "{response}");
    assert!(
        response
            .lines()
            .any(|l| l.starts_with("Info [ROADMAP_SESSION_AMBIGUOUS]") && l.contains("s-copy")),
        "{response}"
    );
}

/// Truncates the task file of `id`, so that it cannot be parsed.
fn corrupt_task(p: &Project, id: &str) {
    let tasks = p.sandbox.handoff().join("tasks");
    let dir = std::fs::read_dir(&tasks)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|dir| {
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            name == id || name.starts_with(&format!("{id}-"))
        })
        .unwrap_or_else(|| panic!("no directory of {id}"));
    std::fs::write(dir.join("_task.todo.json"), "{").unwrap();
}

/// One broken task file must not stop every later task from being placed.
#[test]
fn a_task_file_that_cannot_be_read_is_named_and_left_out() {
    let mut p = Project::new();
    p.plan("gamma", &[("PL-G-1", "v2")]);
    p.add("t1", &["PL-G-1"]);
    p.create(json!({ "id": "t2", "labels": ["no-roadmap"] }));
    corrupt_task(&p, "t2");

    for (id, task) in [
        ("t3", json!({ "id": "t3", "origin_task_id": "t1" })),
        ("t4", json!({ "id": "t4", "plan_items": ["PL-G-1"] })),
    ] {
        let response = p.create(task);

        assert_eq!(p.links(id), ["PL-G-1"], "{response}");
        assert_eq!(placed(&response)["placed"], true, "{response}");
        assert_eq!(p.stored(id)["schedule"]["milestone"], "v2", "{response}");
        assert!(!response.contains("ROADMAP_PLACEMENT_FAILED"), "{response}");
        assert!(
            response.lines().any(|l| l.starts_with("Warning")
                && l.contains("t2")
                && l.contains("could not be read")),
            "{response}"
        );
    }
}

/// A misspelled `auto_place` is read as `auto`, which writes links: the
/// response that creates a task says so.
#[test]
fn a_bad_auto_place_is_warned_about_where_it_takes_effect() {
    let config = "[roadmap]\nauto_place = \"sugest\"\n";
    let mut p = Project::with_config(config);
    let response = p.create(json!({ "id": "t1" }));

    assert!(
        response.lines().any(|l| l.starts_with("Warning")
            && l.contains("roadmap.auto_place")
            && l.contains("sugest")),
        "{response}"
    );

    // Without a plan item the setting has nothing to act on.
    let mut p = Project::empty(config);
    let response = p.create(json!({ "id": "t1" }));
    assert_eq!(response, "Created task t1: New work [todo]");
}
