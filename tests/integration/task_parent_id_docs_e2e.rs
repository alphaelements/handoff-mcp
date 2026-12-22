//! Real-binary E2E for FR-V0512-006: the five documented facts about how
//! `parent_id` relates to task ID naming, each checked against the server, and
//! the README and `handoff_update_task` description stating them.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

/// The five points, as both documents word them.
const POINTS: [&str; 5] = [
    "does not have to be in dot form",
    "directory nesting is the source of truth",
    "`parent_id` given and `id` omitted produces a dot-form id",
    "dot-form id that disagrees with `parent_id` is rejected",
    "dot-form id without `parent_id` is created under the parent its name indicates",
];

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    /// Two top-level tasks, `t1` and `t2`.
    fn new() -> Self {
        let sandbox = Sandbox::initialized("");
        let server = sandbox.server();
        let mut project = Self { sandbox, server };
        for title in ["First", "Second"] {
            project.create(json!({ "title": title }), None).unwrap();
        }
        project
    }

    fn create(&mut self, task: Value, parent_id: Option<&str>) -> Result<String, String> {
        let mut arguments = json!({ "task": task });
        if let Some(parent) = parent_id {
            arguments["parent_id"] = json!(parent);
        }
        self.server.call_text("handoff_update_task", arguments)
    }

    /// The directory of `task_id`, relative to `tasks/`, as the ids of the
    /// directories on the way down.
    fn nesting(&self, task_id: &str) -> Vec<String> {
        fn walk(dir: &Path, task_id: &str, trail: &mut Vec<String>) -> bool {
            for entry in std::fs::read_dir(dir).expect("read dir") {
                let path: PathBuf = entry.expect("entry").path();
                if !path.is_dir() {
                    continue;
                }
                let name = path.file_name().expect("name").to_string_lossy();
                // Directories are `{id}-{slug}`; every title used here is a
                // single word, so the slug is the part after the last dash.
                let id = name.rsplit_once('-').map_or(&*name, |(id, _)| id);
                trail.push(id.to_string());
                if id == task_id || walk(&path, task_id, trail) {
                    return true;
                }
                trail.pop();
            }
            false
        }
        let mut trail = Vec::new();
        assert!(
            walk(&self.sandbox.handoff().join("tasks"), task_id, &mut trail),
            "no directory for {task_id}"
        );
        trail
    }
}

#[test]
fn point_1_a_child_created_with_parent_id_may_have_a_dotless_id() {
    let mut p = Project::new();

    p.create(json!({ "id": "cleanup", "title": "Cleanup" }), Some("t1"))
        .unwrap();

    assert_eq!(p.nesting("cleanup"), ["t1", "cleanup"]);
}

#[test]
fn point_2_the_directory_nesting_decides_the_parent() {
    let mut p = Project::new();
    p.create(json!({ "title": "Child" }), Some("t1")).unwrap();

    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1.1" }, "move_to": "t2" }),
    );

    assert_eq!(p.nesting("t1.1"), ["t2", "t1.1"]);
    // The listed tree follows the directories, not the id's prefix.
    let listed = p.server.call("handoff_list_tasks", json!({}));
    let parent = listed["task_tree"]
        .as_array()
        .unwrap_or_else(|| panic!("no tasks in {listed}"))
        .iter()
        .find(|t| t["id"] == "t2")
        .expect("t2")
        .clone();
    assert_eq!(parent["children"][0]["id"], "t1.1", "{listed}");
}

#[test]
fn point_3_parent_id_without_an_id_produces_a_dot_form_id() {
    let mut p = Project::new();

    let message = p.create(json!({ "title": "Child" }), Some("t2")).unwrap();

    assert!(message.starts_with("Created task t2.1:"), "{message}");
    assert_eq!(p.nesting("t2.1"), ["t2", "t2.1"]);
}

#[test]
fn point_4_a_dot_form_id_that_disagrees_with_parent_id_is_rejected() {
    let mut p = Project::new();

    let error = p
        .create(json!({ "id": "t1.5", "title": "Child" }), Some("t2"))
        .unwrap_err();

    assert!(error.contains("names 't1' as its parent"), "{error}");
    let listed = p.server.ok("handoff_list_tasks", json!({}));
    assert!(!listed.contains("t1.5"), "{listed}");
}

#[test]
fn point_5_a_dot_form_id_without_parent_id_goes_under_the_named_parent() {
    let mut p = Project::new();

    p.create(json!({ "id": "t2.7", "title": "Child" }), None)
        .unwrap();

    assert_eq!(p.nesting("t2.7"), ["t2", "t2.7"]);
    let error = p
        .create(json!({ "id": "t9.1", "title": "Orphan" }), None)
        .unwrap_err();
    assert!(error.contains("does not exist"), "{error}");
}

#[test]
fn readme_and_tool_description_state_all_five_points() {
    let readme = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md"))
        .expect("README.md");
    let sandbox = Sandbox::initialized("");
    let definition = sandbox.server().tool_definition("handoff_update_task");
    let description = definition["description"].as_str().expect("description");

    for (name, text) in [("README.md", readme.as_str()), ("tool", description)] {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for point in POINTS {
            assert!(flat.contains(point), "{name} lacks {point:?}");
        }
    }
}
