//! Real-binary E2E for the plans in the `roadmap` section of
//! `handoff_dashboard` and `handoff_get_metrics` (FR-RMAP-012, FR-RMAP-007
//! AC6, SPEC-RMAP-009): every plan is aggregated, the keys of v0.51.4 keep
//! their values, and plan links are not counted as requirements.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

const DASHBOARD: &str = "handoff_dashboard";
const METRICS: &str = "handoff_get_metrics";
const ROADMAP: &str = "handoff_roadmap";

const ONE_MILESTONE: &str = "[roadmap]\nauto_place = \"off\"\n\
    [milestones.v1]\nversion = \"1.0.0\"\ndate = \"2027-01-01\"\norder = 1\n\
    description = \"First\"\n";

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn new(config: &str) -> Self {
        let sandbox = Sandbox::initialized(config);
        let server = sandbox.server();
        Self { sandbox, server }
    }

    /// A plan whose items `(id, title, milestone)` come in this order.
    fn plan(&mut self, slug: &str, items: &[(&str, &str, &str)]) {
        let mut body = "# Plan\n".to_string();
        for (order, (id, title, milestone)) in items.iter().enumerate() {
            body.push_str(&format!("\n## {id} {title}\n\n- order: {}\n", order + 1));
            if !milestone.is_empty() {
                body.push_str(&format!("- milestone: {milestone}\n"));
            }
            body.push_str("\nBody.\n");
        }
        self.server.ok(
            "handoff_doc_save",
            json!({ "slug": slug, "title": format!("Plan {slug}"), "doc_type": "plan",
                    "layer": "requirement", "body": body }),
        );
    }

    fn requirement(&mut self, id: &str) {
        self.server.ok(
            "handoff_doc_save",
            json!({ "slug": "reqs", "title": "Requirements", "doc_type": "requirement",
                    "layer": "requirement",
                    "body": format!("# Requirements\n\n## {id} Something\n\nBody.\n") }),
        );
    }

    /// A task of one estimated hour on milestone `v1`.
    fn task(&mut self, id: &str, extra: Value) {
        let mut args = json!({ "task": { "id": id, "title": format!("Task {id}"),
                                         "schedule": { "estimate_hours": 1,
                                                       "milestone": "v1" } } });
        for (key, value) in extra.as_object().expect("object") {
            match key.as_str() {
                "parent_id" => args["parent_id"] = value.clone(),
                field => args["task"][field] = value.clone(),
            }
        }
        self.server.ok("handoff_update_task", args);
    }

    fn set(&mut self, id: &str, status: &str) {
        self.server.ok(
            "handoff_update_task",
            json!({ "task": { "id": id, "status": status } }),
        );
    }

    /// The entry of this project in a dashboard over the sandbox.
    fn dashboard(&mut self) -> Value {
        let scan = self.sandbox.project.parent().expect("parent");
        let scan = scan.to_string_lossy().to_string();
        let all = self.server.call(DASHBOARD, json!({ "scan_dirs": [scan] }));
        let path = self.sandbox.project.to_string_lossy().to_string();
        all["projects"]
            .as_array()
            .expect("projects")
            .iter()
            .find(|p| p["path"] == json!(path))
            .unwrap_or_else(|| panic!("no project {path}: {all}"))
            .clone()
    }

    fn metrics(&mut self) -> Value {
        self.server.call(METRICS, json!({}))
    }

    /// `handoff-mcp metrics`, the call the VS Code extension makes.
    fn metrics_cli(&self) -> Value {
        let out = self.sandbox.cli(&["metrics"]);
        assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
        out.json()
    }

    /// Makes the frontmatter of the document `slug` unparsable.
    fn corrupt(&self, slug: &str) {
        let file = self
            .sandbox
            .handoff()
            .join("docs")
            .join(format!("_doc.{slug}.md"));
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replacen("---\n", "---\n\t: [\n", 1)).unwrap();
    }

    fn status_all(&mut self) -> Value {
        self.server
            .call(ROADMAP, json!({ "action": "status", "all": true }))
    }
}

/// The keys of a plan in the dashboard and metrics responses, taken from a
/// plan of `status`.
fn summary_of(plan: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in [
        "doc_id",
        "slug",
        "title",
        "state",
        "item_progress",
        "task_progress",
    ] {
        out.insert(key.to_string(), plan[key].clone());
    }
    Value::Object(out)
}

fn plan<'a>(roadmap: &'a Value, slug: &str) -> &'a Value {
    roadmap["plans"]
        .as_array()
        .unwrap_or_else(|| panic!("no plans: {roadmap}"))
        .iter()
        .find(|p| p["slug"] == json!(slug))
        .unwrap_or_else(|| panic!("no plan {slug}: {roadmap}"))
}

fn two_plans_on_one_milestone() -> Project {
    let mut p = Project::new(ONE_MILESTONE);
    p.plan("alpha", &[("PL-A-1", "Prepare", "v1")]);
    p.plan("beta", &[("PL-B-1", "Build", "v1")]);
    p.task("t1", json!({ "plan_items": ["PL-A-1"] }));
    p.task("t2", json!({ "plan_items": ["PL-B-1"] }));
    p.task("t3", json!({ "plan_items": ["PL-B-1"], "labels": ["bug"] }));
    p.task("t4", json!({}));
    p.set("t1", "done");
    p
}

#[test]
fn every_active_plan_is_listed_and_counted_in_the_milestone_row() {
    let mut p = two_plans_on_one_milestone();

    for roadmap in [
        p.dashboard()["roadmap"].clone(),
        p.metrics()["roadmap"].clone(),
    ] {
        assert_eq!(roadmap["plans"].as_array().expect("plans").len(), 2);
        assert_eq!(roadmap["milestones"][0]["item_progress"]["total"], 2);

        let alpha = plan(&roadmap, "alpha");
        assert_eq!(alpha["state"], "complete");
        assert_eq!(alpha["title"], "Plan alpha");
        assert_eq!(alpha["item_progress"], json!({ "total": 1, "complete": 1 }));
        let beta = plan(&roadmap, "beta");
        assert_eq!(beta["state"], "active");
        assert_eq!(beta["item_progress"], json!({ "total": 1, "complete": 0 }));
        assert_eq!(
            beta["task_progress"],
            json!({ "mainline": { "done": 0, "total": 1 },
                    "bug": { "done": 0, "total": 1 },
                    "improvement": { "done": 0, "total": 0 } })
        );
        // `plans` carries the summary only, not the items of `status`.
        assert_eq!(beta.as_object().expect("object").len(), 6, "{beta}");
        assert_eq!(
            roadmap["off_roadmap"],
            json!({ "count": 1, "task_ids": ["t4"] })
        );
    }
}

#[test]
fn the_plans_show_the_numbers_of_status() {
    let mut p = two_plans_on_one_milestone();
    let status = p.status_all();
    let expected: Vec<Value> = status["plans"]
        .as_array()
        .expect("plans")
        .iter()
        .map(summary_of)
        .collect();

    let dashboard = p.dashboard();
    let metrics = p.metrics_cli();
    for roadmap in [&dashboard["roadmap"], &metrics["roadmap"]] {
        assert_eq!(roadmap["plans"], Value::Array(expected.clone()));
        assert_eq!(roadmap["off_roadmap"], status["off_roadmap"]);
    }
}

#[test]
fn a_finished_and_a_closed_plan_are_listed_with_their_state() {
    let mut p = Project::new(&format!(
        "{ONE_MILESTONE}[milestones.old]\nstatus = \"released\"\norder = 2\n"
    ));
    p.plan("alpha", &[("PL-A-1", "Prepare", "v1")]);
    p.plan("beta", &[("PL-B-1", "Old", "old")]);

    let roadmap = p.metrics()["roadmap"].clone();

    assert_eq!(plan(&roadmap, "alpha")["state"], "active");
    assert_eq!(plan(&roadmap, "beta")["state"], "closed");
    // A closed item is still an item of its milestone.
    assert_eq!(roadmap["milestones"][1]["item_progress"]["total"], 1);
}

#[test]
fn with_one_plan_the_keys_of_the_earlier_release_keep_their_values() {
    let mut p = Project::new(ONE_MILESTONE);
    p.plan(
        "alpha",
        &[("PL-A-1", "Prepare", "v1"), ("PL-A-2", "Build", "v1")],
    );
    p.task("t1", json!({ "plan_items": ["PL-A-2"] }));
    p.task("t2", json!({ "plan_items": ["PL-A-1"] }));
    let doc_id = p.status_all()["plans"][0]["doc_id"].clone();

    let expected_row = json!({
        "name": "v1",
        "status": "planning",
        "date": "2027-01-01",
        "version": "1.0.0",
        "description": "First",
        "depends_on": [],
        "progress": { "done": 0, "total": 2, "rate": 0.0 },
        // Ordered by the items they link to, not by id.
        "tasks": [
            { "id": "t2", "title": "Task t2", "status": "todo",
              "start_date": null, "due_date": null },
            { "id": "t1", "title": "Task t1", "status": "todo",
              "start_date": null, "due_date": null },
        ],
        "item_progress": { "total": 2, "implemented": 0, "tested": 0 },
    });
    for roadmap in [
        p.dashboard()["roadmap"].clone(),
        p.metrics_cli()["roadmap"].clone(),
    ] {
        let mut existing = roadmap.as_object().expect("roadmap").clone();
        assert!(existing.remove("plans").is_some(), "{roadmap}");
        assert!(existing.remove("off_roadmap").is_some(), "{roadmap}");
        assert_eq!(
            Value::Object(existing),
            json!({ "source": "plan_subitems", "plan_doc_id": doc_id.clone(),
                    "plan_slug": "alpha", "milestones": [expected_row.clone()] })
        );
    }
}

#[test]
fn without_a_plan_item_the_roadmap_is_what_it_was() {
    let mut p = Project::new(ONE_MILESTONE);
    p.requirement("FR-100");
    p.task("t1", json!({ "requirement_ids": ["FR-100"] }));

    let expected = json!({
        "source": "milestone_fallback",
        "migration_available": true,
        "milestones": [{
            "name": "v1", "status": "planning", "date": "2027-01-01", "version": "1.0.0",
            "description": "First", "depends_on": [],
            "progress": { "done": 0, "total": 1, "rate": 0.0 },
            "tasks": [{ "id": "t1", "title": "Task t1", "status": "todo",
                        "start_date": null, "due_date": null }],
        }],
    });
    assert_eq!(p.metrics()["roadmap"], expected);
    assert_eq!(p.metrics_cli()["roadmap"], expected);
    assert_eq!(p.dashboard()["roadmap"], expected);
}

#[test]
fn a_project_without_milestones_gets_no_roadmap_even_with_a_plan() {
    let mut p = Project::new("[roadmap]\nauto_place = \"off\"\n");
    p.plan("alpha", &[("PL-A-1", "Prepare", "")]);

    assert_eq!(p.dashboard().get("roadmap"), None);
    assert_eq!(p.metrics().get("roadmap"), None);
}

#[test]
fn a_todo_child_under_a_finished_parent_reopens_the_item_everywhere() {
    let mut p = Project::new(ONE_MILESTONE);
    p.plan("alpha", &[("PL-A-1", "Prepare", "v1")]);
    p.task("t1", json!({ "plan_items": ["PL-A-1"] }));
    p.set("t1", "done");
    let before = p.dashboard();
    assert_eq!(
        plan(&before["roadmap"], "alpha")["item_progress"],
        json!({ "total": 1, "complete": 1 })
    );

    p.task("t1.1", json!({ "parent_id": "t1" }));

    let status = p.status_all();
    assert_eq!(status["plans"][0]["items"][0]["complete"], false);
    let next = p.server.call(ROADMAP, json!({ "action": "next" }));
    let offered = &next["tracks"]["main"]["batch"][0];
    assert_eq!(offered["id"], "t1.1", "{next}");
    assert_eq!(offered["item"], "PL-A-1", "{next}");
    assert_eq!(next["remaining"]["total"], 1, "{next}");
    let after = p.dashboard();
    let alpha = plan(&after["roadmap"], "alpha");
    assert_eq!(alpha["state"], "active");
    assert_eq!(alpha["item_progress"], json!({ "total": 1, "complete": 0 }));
}

#[test]
fn a_plan_link_is_not_a_requirement_of_the_milestone() {
    let mut p = Project::new(ONE_MILESTONE);
    p.requirement("FR-100");
    p.plan("alpha", &[("PL-A-1", "Prepare", "v1")]);
    p.task("t1", json!({ "requirement_ids": ["FR-100", "PL-A-1"] }));
    p.task("t2", json!({ "plan_items": ["PL-A-1"] }));

    let metrics = p.metrics();
    let coverage = &metrics["milestones"][0]["requirement_coverage"];
    assert_eq!(coverage["total"], 1, "{metrics}");
    // The dashboard counts the same requirement and no plan item.
    let dashboard = p.dashboard();
    assert_eq!(
        dashboard["milestones"][0]["requirement_coverage"]["total"],
        0
    );
}

#[test]
fn a_task_that_cannot_be_read_keeps_its_plan_unfinished() {
    let mut p = Project::new(ONE_MILESTONE);
    p.plan("alpha", &[("PL-A-1", "Prepare", "v1")]);
    p.task("t1", json!({ "plan_items": ["PL-A-1"] }));
    p.task("t1.1", json!({ "parent_id": "t1" }));
    p.set("t1.1", "done");
    p.task("t1.2", json!({ "parent_id": "t1" }));
    p.set("t1.2", "done");
    // A status nobody knows: the file is there and cannot be read.
    let tasks = p.sandbox.handoff().join("tasks");
    let parent = std::fs::read_dir(&tasks)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|path| path.is_dir())
        .expect("t1");
    let child = std::fs::read_dir(parent)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            path.is_dir() && name.starts_with("t1.2")
        })
        .expect("t1.2");
    std::fs::rename(
        child.join("_task.done.json"),
        child.join("_task.unknown.json"),
    )
    .unwrap();

    let status = p.status_all();
    assert_eq!(status["plans"][0]["state"], "active", "{status}");
    let dashboard = p.dashboard();
    assert_eq!(plan(&dashboard["roadmap"], "alpha")["state"], "active");
}

fn warnings_of(response: &Value) -> Vec<&str> {
    response["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("no warnings: {response}"))
        .iter()
        .map(|w| w.as_str().expect("text"))
        .collect()
}

#[test]
fn the_dashboard_and_metrics_warn_about_a_plan_they_cannot_read() {
    let mut p = two_plans_on_one_milestone();
    // `alpha` stays active: with no active plan nothing is off the roadmap.
    p.task("t5", json!({ "plan_items": ["PL-A-1"] }));
    p.corrupt("beta");

    let dashboard = p.dashboard();
    assert_eq!(dashboard["roadmap"]["plans"].as_array().unwrap().len(), 1);
    let expected = warnings_of(&dashboard)
        .into_iter()
        .find(|w| w.contains("could not be read: beta"))
        .unwrap_or_else(|| panic!("{dashboard}"))
        .to_string();

    // The tasks of the unread plan are listed as off the roadmap, so the
    // answer has to say that a plan was not looked at.
    for metrics in [p.metrics(), p.metrics_cli()] {
        assert_eq!(
            metrics["roadmap"]["off_roadmap"],
            json!({ "count": 3, "task_ids": ["t2", "t3", "t4"] })
        );
        assert_eq!(warnings_of(&metrics), [expected.as_str()], "{metrics}");
    }
}

#[test]
fn metrics_warn_when_the_only_plan_cannot_be_read() {
    let mut p = Project::new(ONE_MILESTONE);
    p.plan("alpha", &[("PL-A-1", "Prepare", "v1")]);
    p.task("t1", json!({ "plan_items": ["PL-A-1"] }));
    p.corrupt("alpha");

    let metrics = p.metrics();

    assert_eq!(metrics["roadmap"]["source"], "milestone_fallback");
    let warnings = warnings_of(&metrics);
    assert!(
        warnings[0].contains("could not be read: alpha"),
        "{metrics}"
    );
}

#[test]
fn metrics_warn_when_the_documents_cannot_be_listed() {
    let mut p = Project::new(ONE_MILESTONE);
    p.task("t1", json!({}));
    // A file where the directory is expected.
    let docs = p.sandbox.handoff().join("docs");
    if docs.exists() {
        std::fs::remove_dir_all(&docs).unwrap();
    }
    std::fs::write(&docs, "").unwrap();

    let metrics = p.metrics_cli();

    assert_eq!(metrics["total"], 1);
    let warnings = warnings_of(&metrics);
    assert!(
        warnings[0].contains("could not read documents"),
        "{metrics}"
    );
}

#[test]
fn metrics_carry_no_warnings_when_the_roadmap_is_judged_whole() {
    let mut p = two_plans_on_one_milestone();
    assert_eq!(p.metrics().get("warnings"), None);

    // A broken document that is no plan does not change the roadmap.
    p.requirement("FR-100");
    p.corrupt("reqs");
    assert_eq!(p.metrics().get("warnings"), None);
}

#[test]
fn metrics_without_a_roadmap_carry_no_warning_about_it() {
    let mut p = Project::new("[roadmap]\nauto_place = \"off\"\n");
    p.plan("alpha", &[("PL-A-1", "Prepare", "")]);
    p.corrupt("alpha");

    let metrics = p.metrics();

    assert_eq!(metrics.get("roadmap"), None);
    assert_eq!(metrics.get("warnings"), None);
}
