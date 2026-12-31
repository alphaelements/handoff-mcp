//! Real-binary E2E of SPEC-RMAP-013 (FR-RMAP-018): a link to a plan item is
//! not a requirement link, and a plan item is not judged as a requirement.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

const PLAN_BODY: &str = "# Plan\n\n## PL-001 Build the first thing\n\n- milestone: m1\n\nBody.\n\n受入基準:\n- AC1: it is built\n\n## PL-002 Build the second thing\n\n- milestone: m1\n\nBody.\n";

const REQUIREMENT_BODY: &str = "# Requirements\n\n## REQ-001 The first requirement\n\n- milestone: m1\n\nThe system does the first thing.\n\n受入基準:\n- AC1: it does\n\n## REQ-002 The second requirement\n\n- milestone: m1\n\nThe system does the second thing.\n";

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn new() -> Self {
        let sandbox = Sandbox::initialized("");
        let mut server = sandbox.server();
        server.ok(
            "handoff_update_config",
            json!({ "updates": { "settings.require_estimate_hours": false } }),
        );
        Self { sandbox, server }
    }

    fn save_plan(&mut self) {
        self.save_doc("plan", "plan", "requirement", PLAN_BODY);
    }

    fn save_requirements(&mut self) {
        self.save_doc("reqs", "spec", "requirement", REQUIREMENT_BODY);
    }

    fn save_doc(&mut self, slug: &str, doc_type: &str, layer: &str, body: &str) {
        self.server.ok(
            "handoff_doc_save",
            json!({ "slug": slug, "title": slug, "doc_type": doc_type, "layer": layer, "body": body }),
        );
    }

    /// Saves a new body over the document `slug`.
    fn resave_doc(&mut self, slug: &str, body: &str) {
        let id = self
            .server
            .call("handoff_doc_get", json!({ "doc_id": slug }))["id"]
            .clone();
        self.server.ok(
            "handoff_doc_save",
            json!({ "doc_id": id, "slug": slug, "title": slug, "body": body }),
        );
    }

    fn config(&mut self, updates: Value) {
        self.server
            .ok("handoff_update_config", json!({ "updates": updates }));
    }

    fn create(&mut self, id: &str, extra: Value) -> String {
        let mut task = json!({ "id": id, "title": format!("Task {id}") });
        for (key, value) in extra.as_object().expect("object") {
            task[key] = value.clone();
        }
        self.server
            .ok("handoff_update_task", json!({ "task": task }))
    }

    fn update(&mut self, id: &str, mut task: Value) -> String {
        task["id"] = json!(id);
        self.server
            .ok("handoff_update_task", json!({ "task": task }))
    }

    fn update_err(&mut self, id: &str, mut task: Value) -> String {
        task["id"] = json!(id);
        self.server
            .err("handoff_update_task", json!({ "task": task }))
    }

    fn get_task(&mut self, id: &str) -> Value {
        self.server.call(
            "handoff_get_task",
            json!({ "task_id": id, "include_orphan": true }),
        )
    }

    /// The ids the requirement-type links of the task name.
    fn linked_ids(&mut self, id: &str) -> Vec<String> {
        self.get_task(id)["task_links"]
            .as_array()
            .expect("task_links")
            .iter()
            .filter(|l| l["link_type"] == "requirement")
            .map(|l| l["label"].as_str().unwrap().to_string())
            .collect()
    }

    fn lint(&mut self) -> Vec<Value> {
        self.server.call("handoff_trace_lint", json!({}))["findings"]
            .as_array()
            .expect("findings")
            .clone()
    }

    fn orphan_ids(&mut self) -> Vec<String> {
        self.lint()
            .iter()
            .filter(|f| f["rule"] == "task_orphan")
            .map(|f| f["task_id"].as_str().unwrap().to_string())
            .collect()
    }

    /// The ids of the items `rule` reports.
    fn items_of(&mut self, rule: &str) -> Vec<String> {
        self.lint()
            .iter()
            .filter(|f| f["rule"] == rule)
            .filter_map(|f| f["item"].as_str().map(str::to_string))
            .collect()
    }

    fn coverage_total(&mut self, layer: &str) -> u64 {
        let report = self.server.call("handoff_trace_report", json!({}));
        report["coverage"][layer]["total"].as_u64().unwrap_or(0)
    }
}

fn plan_only() -> Value {
    json!({ "plan_items": ["PL-001"] })
}

#[test]
fn a_task_linked_only_to_plan_items_is_an_orphan() {
    let mut p = Project::new();
    p.save_plan();
    p.save_requirements();
    p.create("planned", plan_only());
    p.create(
        "both",
        json!({ "plan_items": ["PL-001"], "requirement_ids": ["REQ-001"] }),
    );
    p.create("bare", json!({}));

    // FR-RMAP-018 AC1, SPEC-RMAP-013 AC1.
    assert_eq!(p.orphan_ids(), ["bare", "planned"]);
    assert_eq!(p.get_task("planned")["orphan"], true);
    assert_eq!(p.get_task("both")["orphan"], false);

    // The report section lists the same set.
    let report = p.server.call(
        "handoff_report",
        json!({ "action": "generate", "report_type": "weekly" }),
    );
    let id = report["report"]["report_id"].as_str().unwrap().to_string();
    let got = p.server.call(
        "handoff_report",
        json!({ "action": "get", "report_id": id }),
    );
    let body = got["body"].as_str().unwrap();
    let section = body.split("Orphan Tasks").nth(1).expect("orphan section");
    assert!(section.contains("| planned |"), "{section}");
    assert!(!section.contains("| both |"), "{section}");
}

/// Both changes are made to the files by hand: a save through the tool would
/// take the link off the task, and leave nothing dangling.
#[test]
fn a_dangling_plan_link_is_still_not_a_requirement_link() {
    let mut p = Project::new();
    p.save_plan();
    p.save_requirements();
    p.create("planned", plan_only());
    let plan = p.sandbox.handoff().join("docs/_doc.plan.md");

    // The item is gone from the plan document.
    let text = std::fs::read_to_string(&plan).unwrap();
    std::fs::write(&plan, text.replace("PL-001", "PL-009")).unwrap();
    assert_eq!(p.orphan_ids(), ["planned"]);
    assert_eq!(p.linked_ids("planned"), ["PL-001"]);

    // The whole document is gone.
    std::fs::remove_file(&plan).unwrap();
    assert_eq!(p.orphan_ids(), ["planned"]);
    assert_eq!(p.linked_ids("planned"), ["PL-001"]);
}

#[test]
fn creating_a_task_with_only_plan_items_still_says_the_requirement_link_is_missing() {
    let mut p = Project::new();
    p.save_plan();
    p.save_requirements();
    // FR-RMAP-018 AC3.
    for (id, extra) in [
        ("t1", plan_only()),
        ("t2", json!({ "requirement_ids": ["PL-001"] })),
    ] {
        let msg = p.create(id, extra);
        assert!(msg.contains("Info [REQUIREMENT_LINK_MISSING]"), "{msg}");
        assert!(msg.contains("Info [TRACE_PROPOSE]"), "{msg}");
    }
    let msg = p.create(
        "t3",
        json!({ "plan_items": ["PL-001"], "requirement_ids": ["REQ-001"] }),
    );
    assert!(!msg.contains("REQUIREMENT_LINK_MISSING"), "{msg}");
}

#[test]
fn the_orphan_guard_rejects_a_task_linked_only_to_plan_items() {
    let mut p = Project::new();
    p.save_plan();
    p.save_requirements();
    p.create("t1", plan_only());
    p.create("t2", plan_only());

    let msg = p.update("t1", json!({ "status": "review" }));
    assert!(msg.contains("Warning [ORPHAN_TASK]"), "{msg}");

    // SPEC-RMAP-013 AC2.
    p.config(json!({ "trace.orphan_guard": "block" }));
    let err = p.update_err("t2", json!({ "status": "done" }));
    assert!(err.contains("orphan_guard"), "{err}");
    let bulk = p.server.call(
        "handoff_bulk_update_tasks",
        json!({ "updates": [{ "task_id": "t2", "status": "done" }] }),
    );
    assert!(bulk.to_string().contains("orphan_guard"), "{bulk}");
    let err = p.server.err(
        "handoff_update_task",
        json!({ "task": { "title": "New", "status": "done", "plan_items": ["PL-001"] } }),
    );
    assert!(err.contains("orphan_guard"), "{err}");

    p.update("t2", json!({ "labels": ["no-trace"], "status": "done" }));
    // A requirement link gets the other task through.
    p.update(
        "t1",
        json!({ "requirement_ids": ["REQ-001"], "status": "done" }),
    );
}

#[test]
fn a_project_whose_only_layer_documents_are_plans_has_no_orphans() {
    let mut p = Project::new();
    p.save_plan();
    let msg = p.create("t1", plan_only());
    assert!(!msg.contains("REQUIREMENT_LINK_MISSING"), "{msg}");
    p.create("t2", json!({}));
    // SPEC-RMAP-013 AC3.
    assert_eq!(p.orphan_ids(), Vec::<String>::new());
    assert_eq!(p.get_task("t2")["orphan"], false);
    p.config(json!({ "trace.orphan_guard": "block" }));
    p.update("t1", json!({ "status": "done" }));
}

#[test]
fn the_done_guard_does_not_judge_plan_items() {
    let mut p = Project::new();
    p.save_plan();
    p.save_requirements();
    p.config(json!({ "trace.profile": "standard", "trace.orphan_guard": "off" }));
    p.create("planned", plan_only());
    p.create("bulk", plan_only());
    p.create("linked", json!({ "requirement_ids": ["REQ-001"] }));
    p.config(json!({ "trace.done_guard": "block" }));

    // A requirement with a draft approval and no result is refused ...
    let err = p.update_err("linked", json!({ "status": "done" }));
    assert!(err.contains("done_guard"), "{err}");
    // ... a plan item is not (FR-RMAP-018 AC2).
    let trace = p.get_task("planned")["trace"].clone();
    for (name, count) in trace["blockers"].as_object().into_iter().flatten() {
        assert_eq!(count, 0, "{name}: {trace}");
    }
    let msg = p.update("planned", json!({ "status": "done" }));
    assert!(!msg.contains("done_guard"), "{msg}");
    let bulk = p.server.call(
        "handoff_bulk_update_tasks",
        json!({ "updates": [{ "task_id": "bulk", "status": "done" }] }),
    );
    assert!(!bulk.to_string().contains("done_guard"), "{bulk}");

    p.config(json!({ "trace.done_guard": "warn" }));
    p.create("warned", plan_only());
    let msg = p.update("warned", json!({ "status": "review" }));
    assert!(!msg.contains("done_guard"), "{msg}");
}

#[test]
fn lint_and_coverage_do_not_judge_plan_items() {
    let mut p = Project::new();
    p.config(json!({ "trace.profile": "standard" }));
    p.save_plan();
    p.save_requirements();
    // A lower layer in use, so that `unrefined` and layer needs apply.
    p.save_doc(
        "design",
        "spec",
        "basic_spec",
        "# Design\n\n## SPEC-001 Design\n\n- refines: REQ-001\n\nBody.\n",
    );

    // FR-RMAP-018 AC4: the control items are reported, the plan items are not.
    for rule in [
        "unverified",
        "unrefined",
        "missing_profile_layer",
        "leaf_without_acceptance",
        "missing_acceptance",
    ] {
        let items = p.items_of(rule);
        assert!(
            items.iter().any(|i| i.starts_with("REQ-")),
            "{rule}: {items:?}"
        );
        assert!(
            !items.iter().any(|i| i.starts_with("PL-")),
            "{rule}: {items:?}"
        );
    }

    // REQ-001 and REQ-002; PL-001 and PL-002 are not counted.
    assert_eq!(p.coverage_total("requirement"), 2);
}

#[test]
fn an_orphan_plan_item_in_a_lower_layer_is_not_reported() {
    let mut p = Project::new();
    p.save_requirements();
    p.save_doc(
        "plan",
        "plan",
        "basic_spec",
        "# Plan\n\n## PL-001 Lower\n\nBody.\n",
    );
    p.save_doc(
        "design",
        "spec",
        "basic_spec",
        "# Design\n\n## SPEC-001 Design\n\nBody.\n",
    );
    let orphans = p.items_of("orphan");
    assert!(orphans.contains(&"SPEC-001".to_string()), "{orphans:?}");
    assert!(!orphans.contains(&"PL-001".to_string()), "{orphans:?}");
}

#[test]
fn an_unbaselined_plan_link_is_not_reported() {
    let mut p = Project::new();
    p.save_plan();
    p.save_requirements();
    p.create(
        "t1",
        json!({ "plan_items": ["PL-001"], "requirement_ids": ["REQ-001"] }),
    );
    // As a task written before baselines existed.
    let dir = std::fs::read_dir(p.sandbox.handoff().join("tasks"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|path| path.is_dir())
        .expect("task directory");
    let file = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|path| path.extension().is_some_and(|x| x == "json"))
        .expect("task file");
    let mut task: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    for link in task["task_links"].as_array_mut().expect("task_links") {
        link.as_object_mut().unwrap().remove("baseline_hash");
    }
    std::fs::write(&file, task.to_string()).unwrap();

    assert_eq!(p.items_of("unbaselined"), ["REQ-001"]);
}

#[test]
fn requirement_counts_of_load_context_and_dashboard_leave_plan_items_out() {
    let mut p = Project::new();
    p.save_plan();
    p.save_requirements();
    p.server
        .ok("handoff_add_milestone", json!({ "name": "m1", "order": 1 }));
    p.create("t1", plan_only());
    p.update("t1", json!({ "status": "done" }));

    let context = p.server.call("handoff_load_context", json!({}));
    assert_eq!(context["requirements_health"]["total"], 2, "{context}");

    let dashboard = p.server.call(
        "handoff_dashboard",
        json!({ "scan_dirs": [p.sandbox.root.path().to_string_lossy()] }),
    );
    let row = &dashboard["projects"][0]["milestones"][0];
    assert_eq!(row["requirement_coverage"]["total"], 2, "{dashboard}");

    // Unchanged: the plan item's dev_stage is derived and it stays listed.
    let list = p.server.call("handoff_doc_req_list", json!({}));
    let item = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["stable_id"] == "PL-001")
        .expect("PL-001 listed");
    assert_eq!(item["dev_stage"], "implemented", "{item}");
}

#[test]
fn user_require_rules_still_apply_to_plan_items() {
    let mut p = Project::new();
    p.save_plan();
    p.save_requirements();
    p.sandbox.append_config(
        "[[trace.lint.require]]\nid = \"all_done_by_task\"\nwhen = { layer = \"requirement\" }\nneed = \"implemented_by_task\"\n",
    );
    let items = p.items_of("all_done_by_task");
    assert!(items.contains(&"PL-002".to_string()), "{items:?}");
}

#[test]
fn a_suspect_on_a_plan_item_is_listed_but_not_counted() {
    let mut p = Project::new();
    p.save_plan();
    p.save_requirements();
    p.create(
        "t1",
        json!({ "plan_items": ["PL-001"], "requirement_ids": ["REQ-001"] }),
    );
    // Both definitions change after the task was linked to them.
    p.resave_doc(
        "plan",
        &PLAN_BODY.replace("the first thing", "the first thing, revised"),
    );
    p.resave_doc(
        "reqs",
        &REQUIREMENT_BODY.replace("does the first thing", "does the first thing, revised"),
    );

    // The plan item's link is suspect ...
    let listed = p.server.call(
        "handoff_trace_suspect",
        json!({ "action": "list", "include_informational": true }),
    );
    assert!(listed.to_string().contains("PL-001"), "{listed}");
    // ... and only the requirement's is counted.
    let report = p.server.call("handoff_trace_report", json!({}));
    assert_eq!(
        report["coverage"]["requirement"]["suspect"],
        json!({ "links": 0, "tasks": 1, "results": 0, "items": 1 }),
        "{report}"
    );
}

#[test]
fn an_unbaselined_link_from_a_plan_item_to_another_item_is_not_reported() {
    let mut p = Project::new();
    // Saved before their upstream exists, so neither link has a baseline.
    p.save_doc(
        "plan",
        "plan",
        "basic_spec",
        "# Plan\n\n## PL-001 Lower\n\n- refines: REQ-001\n\nBody.\n",
    );
    p.save_doc(
        "design",
        "spec",
        "basic_spec",
        "# Design\n\n## SPEC-001 Design\n\n- refines: REQ-002\n\nBody.\n",
    );
    p.save_requirements();

    assert_eq!(p.items_of("unbaselined"), ["SPEC-001"]);
}
