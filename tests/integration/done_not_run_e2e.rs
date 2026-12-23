//! Real-binary E2E for FR-V0512-005: the `done_not_run` lint rule reports
//! basic-spec and verification items whose linked tasks are all done while no
//! result was ever recorded, and the README and skills explain why finishing a
//! task is not a result.

use std::path::Path;

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

const RULE: &str = "done_not_run";

struct Project {
    _sandbox: Sandbox,
    server: Server,
}

impl Project {
    /// One item per layer, chained `FR-001 <- SPEC-001 <- ST-001`, plus an
    /// acceptance item and a unit test.
    fn new(config_tail: &str) -> Self {
        let sandbox = Sandbox::initialized(config_tail);
        let server = sandbox.server();
        let mut project = Self {
            _sandbox: sandbox,
            server,
        };
        for (slug, layer, body) in [
            ("reqs", "requirement", "### FR-001 Requirement\n\nBody.\n"),
            (
                "spec",
                "basic_spec",
                "### SPEC-001 Spec\n\n- refines: FR-001\n\nBody.\n",
            ),
            (
                "at",
                "acceptance",
                "### AT-001 Acceptance\n\n- verifies: FR-001\n\nBody.\n",
            ),
            (
                "st",
                "system_test",
                "### ST-001 System test\n\n- verifies: SPEC-001\n\nBody.\n",
            ),
            ("ut", "unit_test", "### UT-001 Unit test\n\nBody.\n"),
        ] {
            project.server.ok(
                "handoff_doc_save",
                json!({ "slug": slug, "title": slug, "layer": layer,
                        "body": format!("# {slug}\n\n{body}") }),
            );
        }
        project
    }

    fn task(&mut self, status: &str, item: &str) {
        self.server.ok(
            "handoff_update_task",
            json!({ "task": {
                "title": format!("Task for {item}"),
                "status": status,
                "schedule": { "estimate_hours": 1.0 },
                "requirement_ids": [item],
            }}),
        );
    }

    fn record(&mut self, item: &str, result: &str) {
        self.server.ok(
            "handoff_trace_record",
            json!({ "results": [{ "item": item, "result": result }] }),
        );
    }

    fn lint(&mut self) -> Value {
        self.server
            .call("handoff_trace_lint", json!({ "rules": [RULE] }))
    }

    fn reported(&mut self) -> Vec<String> {
        let mut ids: Vec<String> = self.lint()["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .map(|f| f["item"].as_str().expect("item").to_string())
            .collect();
        ids.sort();
        ids
    }
}

#[test]
fn ac1_done_tasks_without_a_result_are_reported_as_info() {
    let mut p = Project::new("");
    for item in ["SPEC-001", "AT-001", "ST-001", "UT-001"] {
        p.task("done", item);
    }

    assert_eq!(p.reported(), ["AT-001", "SPEC-001", "ST-001", "UT-001"]);
    let out = p.lint();
    assert_eq!(
        out["counts"],
        json!({ "error": 0, "warning": 0, "info": 4 })
    );
    assert_eq!(out["exit_code"], 0);
    let message = out["findings"][0]["message"].as_str().expect("message");
    assert!(message.contains("trace_record"), "{message}");
}

#[test]
fn requirement_layer_items_are_not_reported() {
    let mut p = Project::new("");
    p.task("done", "FR-001");

    assert_eq!(p.reported(), Vec::<String>::new());
}

#[test]
fn unfinished_review_skipped_only_and_unlinked_items_are_not_reported() {
    let mut p = Project::new("");
    p.task("done", "AT-001");
    p.task("todo", "AT-001");
    p.task("review", "ST-001");
    p.task("skipped", "UT-001");

    assert_eq!(p.reported(), Vec::<String>::new());
}

#[test]
fn a_skipped_task_does_not_hide_the_done_ones() {
    let mut p = Project::new("");
    p.task("done", "AT-001");
    p.task("skipped", "AT-001");

    assert_eq!(p.reported(), ["AT-001"]);
}

#[test]
fn ac2_items_with_a_recorded_result_are_not_reported() {
    let mut p = Project::new("");
    for item in ["AT-001", "ST-001", "UT-001"] {
        p.task("done", item);
    }
    p.record("AT-001", "pass");
    p.record("ST-001", "fail");
    p.record("UT-001", "skipped");

    assert_eq!(p.reported(), Vec::<String>::new());
}

/// A basic-spec item takes its state from its verifiers, so results are
/// recorded there and the finding has to say so.
#[test]
fn a_basic_spec_item_is_reported_until_its_verifier_has_a_result() {
    let mut p = Project::new("");
    p.task("done", "SPEC-001");

    let out = p.lint();
    assert_eq!(out["findings"][0]["item"], "SPEC-001", "{out}");
    let message = out["findings"][0]["message"].as_str().expect("message");
    assert!(message.contains("items that verify SPEC-001"), "{message}");

    p.record("ST-001", "pass");

    assert_eq!(p.reported(), Vec::<String>::new());
}

#[test]
fn a_basic_spec_item_with_a_done_task_and_a_passed_verifier_is_not_reported() {
    let mut p = Project::new("");
    p.task("done", "SPEC-001");
    p.task("done", "ST-001");
    p.record("ST-001", "pass");

    assert_eq!(p.reported(), Vec::<String>::new());
}

/// An item nothing verifies is `uncovered`, not `not_run`: that is a coverage
/// gap (`unverified`), outside this rule.
#[test]
fn an_uncovered_basic_spec_item_is_left_to_the_unverified_rule() {
    let mut p = Project::new("");
    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "uncovered", "title": "uncovered", "layer": "basic_spec",
                "body": "# uncovered\n\n### SPEC-002 Uncovered\n\n- refines: FR-001\n\nBody.\n" }),
    );
    p.task("done", "SPEC-002");

    assert_eq!(p.reported(), Vec::<String>::new());
    let unverified = p
        .server
        .call("handoff_trace_lint", json!({ "rules": ["unverified"] }));
    assert!(
        unverified["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .any(|f| f["item"] == "SPEC-002"),
        "{unverified}"
    );
}

#[test]
fn the_rule_can_be_switched_off() {
    let mut p = Project::new("[trace.lint.rules]\ndone_not_run = \"off\"\n");
    p.task("done", "AT-001");

    assert_eq!(p.reported(), Vec::<String>::new());
}

/// AC3: the README and the skills say where each value comes from and which
/// tools record a result.
#[test]
fn ac3_readme_and_skills_explain_dev_stage_and_verification_state() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for path in [
        "README.md",
        "skills/handoff-trace/references/verification.md",
        "plugin/skills/handoff-trace/references/verification.md",
    ] {
        let text = std::fs::read_to_string(root.join(path)).expect(path);
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for phrase in [
            "`dev_stage` comes from tasks",
            "Verification state comes from run results",
            "`review` also counts as `implemented`",
            "handoff_trace_record",
            "handoff_trace_ingest",
            "handoff_trace_test_run",
            "done_not_run",
        ] {
            assert!(flat.contains(phrase), "{path} lacks {phrase:?}");
        }
    }
}
