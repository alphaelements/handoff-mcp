//! Real-binary E2E for FR-V0512-004: `dev_stage` drift is reported by
//! `handoff_trace_lint` (`dev_stage_drift`) and repaired by
//! `handoff_doc_repair_task_ids`, whose `dry_run` previews the change without
//! writing anything.
//!
//! Drift is produced the way it happens in the field: a task status is changed
//! by rewriting the task file (another tool, no MCP call), a requirement moves
//! between documents, or a document write fails.

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot, Sandbox, Server};

const REPAIR: &str = "handoff_doc_repair_task_ids";
const RULE: &str = "dev_stage_drift";

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    /// A project with one requirement-layer document `reqs` holding `items`.
    fn new(items: &[&str]) -> Self {
        let sandbox = Sandbox::initialized("");
        let server = sandbox.server();
        let mut project = Self { sandbox, server };
        project.save_requirements("reqs", items);
        project
    }

    fn save_requirements(&mut self, slug: &str, items: &[&str]) -> String {
        self.save_document(json!({ "slug": slug }), slug, items)
    }

    /// Saves `slug` with exactly `items`; `address` selects a new document
    /// (`slug`) or an existing one (`doc_id`).
    fn save_document(&mut self, mut address: Value, slug: &str, items: &[&str]) -> String {
        let body = items
            .iter()
            .map(|id| format!("### {id} Item {id}\n\nBody.\n\n"))
            .collect::<String>();
        address["title"] = json!(slug);
        address["body"] = json!(format!("# {slug}\n\n{body}"));
        address["layer"] = json!("requirement");
        let saved = self.server.call("handoff_doc_save", address);
        saved["doc_id"].as_str().expect("doc_id").to_string()
    }

    /// A document without a layer holding one requirement SubItem; returns the
    /// minted stable_id.
    fn layerless_item(&mut self) -> String {
        self.server.ok(
            "handoff_doc_save",
            json!({ "slug": "plain", "title": "Plain", "body": "# Plain\n\n## Part\n\ntext\n" }),
        );
        self.server.ok(
            "handoff_doc_verify",
            json!({ "doc_id": "plain", "action": "generate" }),
        );
        self.server.ok(
            "handoff_doc_verify",
            json!({
                "doc_id": "plain",
                "action": "add_item",
                "fragment_seq": 1,
                "description": "FR-900 layerless requirement",
                "category": "requirement",
            }),
        );
        let status = self.server.call(
            "handoff_doc_verify_status",
            json!({ "doc_id": "plain", "include_items": true }),
        );
        status["items"]
            .as_array()
            .expect("items")
            .iter()
            .flat_map(|i| i["sub_items"].as_array().expect("sub_items"))
            .find_map(|s| s["stable_id"].as_str())
            .unwrap_or_else(|| panic!("no stable_id in {status}"))
            .to_string()
    }

    fn task(&mut self, mut fields: Value) -> String {
        fields["title"] = json!("Task");
        fields["schedule"] = json!({ "estimate_hours": 1.0 });
        let text = self
            .server
            .ok("handoff_update_task", json!({ "task": fields }));
        text.strip_prefix("Created task ")
            .and_then(|rest| rest.split(':').next())
            .unwrap_or_else(|| panic!("no task id in: {text}"))
            .to_string()
    }

    fn linked_task(&mut self, status: &str, requirement: &str) -> String {
        self.task(json!({ "status": status, "requirement_ids": [requirement] }))
    }

    fn task_dir(&self, task_id: &str) -> PathBuf {
        let prefix = format!("{task_id}-");
        std::fs::read_dir(self.sandbox.handoff().join("tasks"))
            .expect("tasks dir")
            .map(|e| e.expect("entry").path())
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
            })
            .unwrap_or_else(|| panic!("no directory for task {task_id}"))
    }

    /// Changes a task's status the way an external writer does: by renaming
    /// the task file, with no MCP call and so no propagation.
    fn set_status_externally(&mut self, task_id: &str, from: &str, to: &str) {
        let dir = self.task_dir(task_id);
        std::fs::rename(
            dir.join(format!("_task.{from}.json")),
            dir.join(format!("_task.{to}.json")),
        )
        .expect("rename task file");
    }

    fn set_stage(&mut self, requirement: &str, stage: &str) {
        let out = self.server.call(
            "handoff_trace_update",
            json!({ "ops": [{ "op": "set", "item": requirement, "dev_stage": stage }] }),
        );
        assert!(out.get("failed").is_none(), "trace_update failed: {out}");
    }

    fn sub_item(&mut self, slug: &str, requirement: &str) -> Value {
        let status = self.server.call(
            "handoff_doc_verify_status",
            json!({ "doc_id": slug, "include_items": true }),
        );
        status["items"]
            .as_array()
            .expect("items")
            .iter()
            .flat_map(|i| i["sub_items"].as_array().expect("sub_items"))
            .find(|s| s["stable_id"] == requirement)
            .unwrap_or_else(|| panic!("{requirement} not found in {status}"))
            .clone()
    }

    fn stage(&mut self, slug: &str, requirement: &str) -> String {
        self.sub_item(slug, requirement)["dev_stage"]
            .as_str()
            .unwrap_or("not_started")
            .to_string()
    }

    fn drift_findings(&mut self) -> Vec<Value> {
        let out = self
            .server
            .call("handoff_trace_lint", json!({ "rules": [RULE] }));
        out["findings"].as_array().expect("findings").clone()
    }

    fn drifted_ids(&mut self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .drift_findings()
            .iter()
            .map(|f| f["item"].as_str().expect("item").to_string())
            .collect();
        ids.sort();
        ids
    }

    fn files(&self) -> Vec<(PathBuf, Vec<u8>)> {
        snapshot(&self.sandbox.handoff())
    }

    /// Two drifted requirements: FR-001 behind, FR-002 ahead.
    fn with_drift_both_ways() -> Self {
        let mut p = Self::new(&["FR-001", "FR-002"]);
        let behind = p.linked_task("todo", "FR-001");
        let ahead = p.linked_task("done", "FR-002");
        p.set_status_externally(&behind, "todo", "done");
        p.set_status_externally(&ahead, "done", "todo");
        p
    }
}

fn both_ways_changes() -> Value {
    json!([
        { "stable_id": "FR-001", "from": "not_started", "to": "implemented" },
        { "stable_id": "FR-002", "from": "implemented", "to": "not_started" },
    ])
}

/// `dev_stage_changes` without the `doc_id` every entry carries (the document
/// ids are generated, so the expected values name only the requirement).
fn changes(answer: &Value) -> Value {
    let mut entries = answer["dev_stage_changes"].clone();
    for entry in entries.as_array_mut().expect("dev_stage_changes") {
        let doc_id = entry.as_object_mut().expect("entry").remove("doc_id");
        assert!(doc_id.is_some_and(|id| id.is_string()), "{answer}");
    }
    entries
}

fn assert_unchanged(before: &[(PathBuf, Vec<u8>)], after: &[(PathBuf, Vec<u8>)]) {
    let names = |files: &[(PathBuf, Vec<u8>)]| -> Vec<PathBuf> {
        files.iter().map(|(p, _)| p.clone()).collect()
    };
    assert_eq!(names(before), names(after), "the set of files changed");
    for ((path, old), (_, new)) in before.iter().zip(after) {
        assert!(old == new, "{} was rewritten", path.display());
    }
}

// ---- AC1 / AC2: the lint rule ----

#[test]
fn ac1_lint_reports_behind_and_ahead_with_both_values() {
    let mut p = Project::with_drift_both_ways();

    let findings = p.drift_findings();

    assert_eq!(p.drifted_ids(), ["FR-001", "FR-002"], "{findings:?}");
    for (id, recorded, derived) in [
        ("FR-001", "not_started", "implemented"),
        ("FR-002", "implemented", "not_started"),
    ] {
        let finding = findings.iter().find(|f| f["item"] == id).expect("finding");
        assert_eq!(finding["severity"], "warning");
        assert_eq!(finding["doc"], "reqs");
        let message = finding["message"].as_str().expect("message");
        assert!(
            message.contains(&format!("recorded as {recorded}")),
            "{message}"
        );
        assert!(message.contains(&format!("derive {derived}")), "{message}");
    }
}

#[test]
fn ac1_lint_covers_a_document_without_a_layer() {
    let mut p = Project::new(&["FR-001"]);
    let id = p.layerless_item();
    let task = p.linked_task("todo", &id);
    p.set_status_externally(&task, "todo", "done");

    assert_eq!(p.drifted_ids(), std::slice::from_ref(&id));

    let out = p.server.call(REPAIR, json!({}));
    assert_eq!(
        changes(&out),
        json!([{ "stable_id": id, "from": "not_started", "to": "implemented" }])
    );
    assert_eq!(p.stage("plain", &id), "implemented");
}

#[test]
fn ac2_manual_stages_and_requirements_without_implements_tasks_are_not_reported() {
    let mut p = Project::new(&["FR-001", "FR-002", "FR-003", "FR-004", "FR-005"]);
    p.linked_task("todo", "FR-001");
    p.set_stage("FR-001", "tested");
    p.linked_task("todo", "FR-002");
    p.set_stage("FR-002", "verified");
    p.set_stage("FR-003", "implemented");
    p.task(json!({
        "status": "done",
        "requirement_ids": ["FR-004"],
        "requirement_roles": { "FR-004": "executes" },
    }));
    p.task(json!({ "status": "skipped", "requirement_ids": ["FR-005"] }));

    assert_eq!(p.drifted_ids(), Vec::<String>::new());
    let out = p.server.call(REPAIR, json!({}));
    assert_eq!(changes(&out), json!([]));
}

#[test]
fn lint_writes_nothing() {
    let mut p = Project::with_drift_both_ways();
    let before = p.files();

    p.drift_findings();

    assert_unchanged(&before, &p.files());
}

// ---- AC3: dry run ----

#[test]
fn ac3_mcp_dry_run_reports_the_changes_and_writes_nothing() {
    let mut p = Project::with_drift_both_ways();
    let before = p.files();

    let out = p.server.call(REPAIR, json!({ "dry_run": true }));

    assert_eq!(out["dry_run"], true);
    assert_eq!(changes(&out), both_ways_changes());
    assert_unchanged(&before, &p.files());
}

#[test]
fn ac3_cli_dry_run_writes_nothing_and_the_real_cli_run_writes() {
    let p = Project::with_drift_both_ways();
    let before = p.files();

    let preview = p.sandbox.cli(&["doc", "repair-task-ids", "--dry-run"]);

    assert_eq!(preview.code, 0, "{}{}", preview.stdout, preview.stderr);
    assert_eq!(preview.json()["dry_run"], true);
    assert_eq!(changes(&preview.json()), both_ways_changes());
    assert_unchanged(&before, &p.files());

    let real = p.sandbox.cli(&["doc", "repair-task-ids"]);
    assert_eq!(real.code, 0, "{}{}", real.stdout, real.stderr);
    assert_eq!(real.json()["dry_run"], false);
    assert_eq!(changes(&real.json()), both_ways_changes());
    assert!(before != p.files(), "the real run must write");
}

/// A misspelled flag or a non-boolean value must not fall through to a real,
/// writing run.
#[test]
fn a_dry_run_argument_that_is_not_understood_is_rejected_without_writing() {
    let mut p = Project::with_drift_both_ways();
    let before = p.files();

    for args in [
        &["doc", "repair-task-ids", "--dryrun"][..],
        &["doc", "repair-task-ids", "--dry-run", "yes"][..],
    ] {
        let out = p.sandbox.cli(args);
        assert_eq!(out.code, 1, "{args:?}: {}", out.stdout);
    }
    p.server.err(REPAIR, json!({ "dry_run": "true" }));
    p.server.err(REPAIR, json!({ "dryrun": true }));

    assert_unchanged(&before, &p.files());
}

/// Legacy two-file documents are migrated by ordinary reads; a preview must
/// report their drift without migrating them.
#[test]
fn ac3_dry_run_does_not_migrate_a_legacy_document() {
    let mut p = Project::new(&["FR-001"]);
    let task = p.linked_task("done", "FR-001");
    // Point the link at the legacy requirement by hand: linking it through the
    // server would read, and so migrate, the legacy document.
    let task_file = p.task_dir(&task).join("_task.done.json");
    let linked = std::fs::read_to_string(&task_file).unwrap();
    std::fs::write(&task_file, linked.replace("FR-001", "FR-800")).unwrap();
    let docs = p.sandbox.handoff().join("docs");
    let legacy = json!({
        "version": 2,
        "id": "doc-legacy",
        "slug": "legacy",
        "title": "Legacy",
        "doc_type": "spec",
        "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-01T00:00:00Z",
        "verification": {
            "status": "pending",
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
            "items": [{
                "fragment_seq": 1,
                "heading": "Part",
                "status": "pending",
                "impl_refs": [],
                "test_refs": [],
                "notes": "",
                "category": "section",
                "sub_items": [{
                    "index": 0,
                    "description": "legacy requirement",
                    "status": "pending",
                    "notes": "",
                    "category": "requirement",
                    "stable_id": "FR-800",
                }],
            }],
        },
    });
    std::fs::write(docs.join("_doc.legacy.json"), legacy.to_string()).unwrap();
    std::fs::write(docs.join("_doc.legacy.md"), "# Legacy\n\n## Part\n\ntext\n").unwrap();
    let before = p.files();

    let preview = p.server.call(REPAIR, json!({ "dry_run": true }));

    assert_eq!(
        changes(&preview),
        json!([{ "stable_id": "FR-800", "from": "not_started", "to": "implemented" }]),
        "task {task} implements FR-800"
    );
    assert_unchanged(&before, &p.files());

    // The preview must not leave the unmigrated document in the read cache of
    // the same server: an ordinary read would then skip the migration.
    p.server
        .ok("handoff_doc_get", json!({ "doc_id": "legacy" }));
    assert!(
        !docs.join("_doc.legacy.json").exists(),
        "a read after the preview must migrate the legacy document"
    );
    let real = p.server.call(REPAIR, json!({}));
    assert_eq!(real["dev_stage_changes"], preview["dev_stage_changes"]);
    assert_eq!(real["sub_items_changed"], preview["sub_items_changed"]);
    assert_eq!(real["docs_changed"], preview["docs_changed"]);
}

/// The derivation depends on `task_ids`, which is repaired first: the preview
/// must already account for that.
#[test]
fn preview_equals_the_real_run_when_dev_stage_depends_on_the_task_ids_repair() {
    let mut p = Project::new(&["FR-001"]);
    let task = p.linked_task("todo", "FR-001");
    p.set_status_externally(&task, "todo", "done");
    // Drop the stored task_ids by hand, so the SubItem names no task at all.
    let path = p.sandbox.handoff().join("docs/_doc.reqs.md");
    let text = std::fs::read_to_string(&path).unwrap();
    let edited = text.replace(&format!("      task_ids:\n      - {task}\n"), "");
    assert_ne!(text, edited, "fixture: task_ids block not found in {text}");
    std::fs::write(&path, edited).unwrap();

    let preview = p.server.call(REPAIR, json!({ "dry_run": true }));
    let real = p.server.call(REPAIR, json!({}));

    for key in [
        "ran",
        "sub_items_changed",
        "docs_changed",
        "doc_task_ids_appended",
        "dev_stage_changes",
    ] {
        assert_eq!(preview[key], real[key], "{key}");
    }
    assert_eq!(real["sub_items_changed"], 1);
    assert_eq!(
        changes(&real),
        json!([{ "stable_id": "FR-001", "from": "not_started", "to": "implemented" }])
    );
    assert_eq!(p.sub_item("reqs", "FR-001")["task_ids"], json!([task]));
    assert_eq!(p.stage("reqs", "FR-001"), "implemented");
}

// ---- AC4: repair ----

#[test]
fn ac4_after_the_repair_lint_reports_no_drift() {
    let mut p = Project::with_drift_both_ways();

    let out = p.server.call(REPAIR, json!({}));

    assert_eq!(out["dry_run"], false);
    assert_eq!(changes(&out), both_ways_changes());
    assert_eq!(p.drifted_ids(), Vec::<String>::new());
    assert_eq!(p.stage("reqs", "FR-001"), "implemented");
    assert_eq!(p.stage("reqs", "FR-002"), "not_started");
    let again = p.server.call(REPAIR, json!({}));
    assert_eq!(changes(&again), json!([]));
}

/// Layer sync restores `task_ids` for a requirement that moved to another
/// document but does not recompute its `dev_stage`.
#[test]
fn a_requirement_moved_to_another_document_is_repaired() {
    let mut p = Project::new(&["FR-001"]);
    let reqs = p.save_requirements("first", &["FR-003"]);
    let task = p.linked_task("done", "FR-003");
    p.save_requirements("moved", &["FR-003"]);
    p.save_document(json!({ "doc_id": reqs }), "first", &["FR-004"]);
    assert_eq!(p.sub_item("moved", "FR-003")["task_ids"], json!([task]));
    assert_eq!(
        p.stage("moved", "FR-003"),
        "not_started",
        "precondition: stale"
    );
    assert_eq!(p.drifted_ids(), ["FR-003"]);

    let out = p.server.call(REPAIR, json!({}));

    assert_eq!(
        changes(&out),
        json!([{ "stable_id": "FR-003", "from": "not_started", "to": "implemented" }])
    );
    assert_eq!(p.stage("moved", "FR-003"), "implemented");
    assert_eq!(p.drifted_ids(), Vec::<String>::new());
}

/// A combined status and link call whose document write fails leaves the
/// retained link's requirement stale. Unix only: the failed write is produced
/// with directory permissions.
#[cfg(unix)]
#[test]
fn a_requirement_left_stale_by_a_failed_document_write_is_repaired() {
    use std::os::unix::fs::PermissionsExt;

    let mut p = Project::new(&["FR-001", "FR-002"]);
    let task = p.linked_task("todo", "FR-001");
    let docs = p.sandbox.handoff().join("docs");
    let writable = std::fs::metadata(&docs).unwrap().permissions();
    std::fs::set_permissions(&docs, std::fs::Permissions::from_mode(0o555)).unwrap();
    let error = p.server.err(
        "handoff_update_task",
        json!({ "task": {
            "id": task,
            "status": "done",
            "requirement_ids": ["FR-001", "FR-002"],
        }}),
    );
    std::fs::set_permissions(&docs, writable).unwrap();
    assert_eq!(
        p.stage("reqs", "FR-001"),
        "not_started",
        "precondition: stale after {error}"
    );
    assert_eq!(p.drifted_ids(), ["FR-001"]);

    p.server.call(REPAIR, json!({}));

    assert_eq!(p.stage("reqs", "FR-001"), "implemented");
    assert_eq!(p.drifted_ids(), Vec::<String>::new());
}
