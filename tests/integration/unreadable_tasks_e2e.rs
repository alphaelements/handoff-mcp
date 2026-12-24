//! Real-binary E2E for FR-V0512-012: a task directory or task file that cannot
//! be read must not stop the recompute of unrelated requirements, and must
//! never move a requirement it may belong to.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

#[cfg(unix)]
use crate::support::onboarding_e2e::closed_pipe;
use crate::support::onboarding_e2e::{Sandbox, Server};

const UPDATE: &str = "handoff_update_task";
const REPAIR: &str = "handoff_doc_repair_task_ids";
#[cfg(unix)]
const LINT: &str = "handoff_trace_lint";

/// Enough top-level tasks for the scan to walk them on several threads.
#[cfg(unix)]
const PARALLEL_SCAN_TASKS: usize = 20;

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    /// Requirements `FR-1`..`FR-3` and no tasks.
    fn new() -> Self {
        let sandbox = Sandbox::initialized("");
        let mut server = sandbox.server();
        server.ok(
            "handoff_doc_save",
            json!({ "slug": "reqs", "title": "Reqs", "layer": "requirement",
                    "body": "# Reqs\n\n### FR-1 One\n\nBody.\n\n### FR-2 Two\n\nBody.\n\n\
                             ### FR-3 Three\n\nBody.\n" }),
        );
        Self { sandbox, server }
    }

    fn task(&mut self, id: &str, requirement: Option<&str>) {
        let mut task = json!({ "id": id, "title": id, "status": "todo",
                               "schedule": { "estimate_hours": 1.0 } });
        if let Some(r) = requirement {
            task["requirement_ids"] = json!([r]);
        }
        self.server.ok(UPDATE, json!({ "task": task }));
    }

    fn set_status(&mut self, id: &str, status: &str) -> String {
        self.server
            .ok(UPDATE, json!({ "task": { "id": id, "status": status } }))
    }

    #[cfg(unix)]
    fn move_under(&mut self, id: &str, parent: &str) {
        self.server
            .ok(UPDATE, json!({ "task": { "id": id }, "move_to": parent }));
    }

    fn sub_item(&mut self, stable_id: &str) -> Value {
        let status = self.server.call(
            "handoff_doc_verify_status",
            json!({ "doc_id": "reqs", "include_items": true }),
        );
        status["items"]
            .as_array()
            .expect("items")
            .iter()
            .flat_map(|i| i["sub_items"].as_array().expect("sub_items"))
            .find(|s| s["stable_id"] == stable_id)
            .unwrap_or_else(|| panic!("no sub item {stable_id} in {status}"))
            .clone()
    }

    fn stage(&mut self, stable_id: &str) -> String {
        self.sub_item(stable_id)["dev_stage"]
            .as_str()
            .unwrap_or("not_started")
            .to_string()
    }

    #[cfg(unix)]
    fn task_ids(&mut self, stable_id: &str) -> Value {
        self.sub_item(stable_id)["task_ids"].clone()
    }

    fn task_dir(&self, id: &str) -> PathBuf {
        fn find(dir: &Path, prefix: &str) -> Option<PathBuf> {
            for entry in std::fs::read_dir(dir).ok()? {
                let path = entry.ok()?.path();
                if !path.is_dir() {
                    continue;
                }
                if path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(prefix))
                {
                    return Some(path);
                }
                if let Some(found) = find(&path, prefix) {
                    return Some(found);
                }
            }
            None
        }
        find(&self.sandbox.handoff().join("tasks"), &format!("{id}-"))
            .unwrap_or_else(|| panic!("no directory for task {id}"))
    }

    fn task_file(&self, id: &str) -> PathBuf {
        std::fs::read_dir(self.task_dir(id))
            .expect("task dir")
            .map(|e| e.expect("entry").path())
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("_task."))
            })
            .expect("task file")
    }

    /// Changes a status without handoff-mcp, so `dev_stage` drifts.
    fn rename_status(&self, id: &str, status: &str) {
        let file = self.task_file(id);
        std::fs::rename(&file, file.with_file_name(format!("_task.{status}.json"))).unwrap();
    }
}

/// A directory nobody can read until this is dropped.
#[cfg(unix)]
struct Hidden(PathBuf);

#[cfg(unix)]
impl Hidden {
    fn new(dir: PathBuf) -> Self {
        set_mode(&dir, 0o000);
        let hidden = Self(dir);
        assert!(
            std::fs::read_dir(&hidden.0).is_err(),
            "chmod 000 does not hide {} from this user (root?): run the tests as an \
             unprivileged user",
            hidden.0.display()
        );
        hidden
    }
}

#[cfg(unix)]
impl Drop for Hidden {
    fn drop(&mut self) {
        set_mode(&self.0, 0o755);
    }
}

#[cfg(unix)]
fn set_mode(dir: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// `t1` implements `FR-1`, `t2` (the one to be hidden) and `t3` implement
/// `FR-2`.
#[cfg(unix)]
fn three_tasks() -> Project {
    let mut p = Project::new();
    p.task("t1", Some("FR-1"));
    p.task("t2", Some("FR-2"));
    p.task("t3", Some("FR-2"));
    p
}

// -- AC1: unrelated requirements are still recomputed --

#[cfg(unix)]
#[test]
fn an_unrelated_status_change_still_updates_its_requirement() {
    let mut p = three_tasks();
    let hidden = Hidden::new(p.task_dir("t2"));

    let out = p.set_status("t1", "done");

    assert!(!out.contains("propagation failed"), "{out}");
    assert!(!out.contains("of FR-1 was not recomputed"), "{out}");
    assert!(
        out.contains("t2-t2"),
        "the hidden directory is named: {out}"
    );
    assert_eq!(p.stage("FR-1"), "implemented");
    drop(hidden);
}

#[cfg(unix)]
#[test]
fn bulk_update_claim_and_the_parallel_scan_survive_a_hidden_directory() {
    let mut p = three_tasks();
    for i in 0..PARALLEL_SCAN_TASKS {
        p.task(&format!("f{i}"), None);
    }
    p.task("t4", Some("FR-3"));
    let hidden = Hidden::new(p.task_dir("t2"));

    let out = p.server.ok(
        "handoff_bulk_update_tasks",
        json!({ "updates": [ { "task_id": "t1", "status": "done" } ] }),
    );
    assert!(out.contains("t2-t2"), "{out}");
    assert_eq!(p.stage("FR-1"), "implemented");

    let claim = p
        .sandbox
        .cli(&["task", "claim", "--task-id", "t4", "--agent-id", "A"]);
    assert_eq!(claim.code, 0, "{}{}", claim.stdout, claim.stderr);
    assert_eq!(p.stage("FR-3"), "in_progress");
    drop(hidden);
}

/// A moved task is not under the path its id implies, so finding it walks the
/// whole tree, hidden directory included.
#[cfg(unix)]
#[test]
fn a_moved_task_is_still_found_beside_a_hidden_directory() {
    let mut p = three_tasks();
    p.task("t4", Some("FR-3"));
    p.move_under("t4", "t3");
    let hidden = Hidden::new(p.task_dir("t2"));
    // A fresh process: no cached location of `t4`.
    let mut server = p.sandbox.server();

    let out = server.ok(UPDATE, json!({ "task": { "id": "t4", "status": "done" } }));

    assert!(!out.contains("propagation failed"), "{out}");
    assert_eq!(p.stage("FR-3"), "implemented");
    drop(hidden);
}

#[cfg(unix)]
#[test]
fn a_task_that_may_be_hidden_is_not_reported_as_missing() {
    let mut p = three_tasks();
    p.task("t4", None);
    p.move_under("t4", "t2");
    let hidden = Hidden::new(p.task_dir("t2"));
    let mut server = p.sandbox.server();

    let error = server.err("handoff_get_task", json!({ "task_id": "t4" }));

    assert!(error.contains("t2-t2"), "{error}");
    drop(hidden);
}

// -- AC2: a requirement that may belong to a hidden task keeps its value --

#[cfg(unix)]
#[test]
fn a_requirement_of_a_hidden_task_keeps_its_value_and_says_why() {
    let mut p = three_tasks();
    let hidden = Hidden::new(p.task_dir("t2"));

    let out = p.set_status("t3", "done");

    assert!(out.contains("of FR-2 was not recomputed"), "{out}");
    assert!(out.contains("t2-t2"), "{out}");
    assert_eq!(p.stage("FR-2"), "not_started");
    drop(hidden);
}

/// `t9` moved under `t2`: its id says nothing about where it is.
#[cfg(unix)]
#[test]
fn a_hidden_subtask_with_an_unrelated_id_is_not_left_out_of_the_derivation() {
    let mut p = three_tasks();
    p.task("t9", Some("FR-3"));
    p.task("t4", Some("FR-3"));
    p.move_under("t9", "t2");
    let hidden = Hidden::new(p.task_dir("t2"));

    let out = p.set_status("t4", "done");

    assert!(out.contains("of FR-3 was not recomputed"), "{out}");
    assert!(out.contains("t9"), "{out}");
    assert_eq!(p.stage("FR-3"), "not_started");
    drop(hidden);
}

/// Both requirements drift by a hand edit; only the one that cannot involve
/// the hidden task may be repaired.
#[cfg(unix)]
fn drifted_with_hidden_t2() -> (Project, Hidden) {
    let p = three_tasks();
    p.rename_status("t1", "done");
    p.rename_status("t3", "done");
    let hidden = Hidden::new(p.task_dir("t2"));
    (p, hidden)
}

#[cfg(unix)]
fn assert_only_fr1_changes(p: &mut Project, response: &Value) {
    let changes = response["dev_stage_changes"].as_array().expect("changes");
    assert_eq!(changes.len(), 1, "{response}");
    assert_eq!(changes[0]["stable_id"], "FR-1", "{response}");
    let warnings = response["warnings"].to_string();
    assert!(
        warnings.contains("of FR-2 was not recomputed"),
        "{warnings}"
    );
    assert!(warnings.contains("t2-t2"), "{warnings}");
    assert_eq!(p.stage("FR-2"), "not_started");
    assert_eq!(p.task_ids("FR-2"), json!(["t2", "t3"]));
}

#[cfg(unix)]
#[test]
fn the_full_repair_keeps_what_a_hidden_task_may_belong_to() {
    let (mut p, hidden) = drifted_with_hidden_t2();

    let preview = p.server.call(REPAIR, json!({ "dry_run": true }));
    assert_only_fr1_changes(&mut p, &preview);
    assert_eq!(p.stage("FR-1"), "not_started", "a preview writes nothing");

    let repaired = p.server.call(REPAIR, json!({}));
    assert_only_fr1_changes(&mut p, &repaired);
    assert_eq!(p.stage("FR-1"), "implemented");
    drop(hidden);

    // Readable again: the next repair finishes the job.
    let after = p.server.call(REPAIR, json!({}));
    assert_eq!(after["warnings"], json!([]), "{after}");
    assert_eq!(p.stage("FR-2"), "in_progress");
}

#[cfg(unix)]
#[test]
fn the_targeted_repair_keeps_what_a_hidden_task_may_belong_to() {
    let (mut p, hidden) = drifted_with_hidden_t2();

    let preview = p
        .server
        .call(REPAIR, json!({ "task_id": ["t1", "t3"], "dry_run": true }));
    assert_only_fr1_changes(&mut p, &preview);

    let repaired = p.server.call(REPAIR, json!({ "task_id": ["t1", "t3"] }));
    assert_only_fr1_changes(&mut p, &repaired);
    assert_eq!(p.stage("FR-1"), "implemented");
    drop(hidden);
}

/// A task the requirement lists but no longer links is still removed, and the
/// hidden one is kept.
#[cfg(unix)]
#[test]
fn the_full_repair_never_drops_a_hidden_task_id() {
    let mut p = three_tasks();
    let file = p.task_file("t3");
    let mut task: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    task["task_links"] = json!([]);
    std::fs::write(&file, task.to_string()).unwrap();
    let hidden = Hidden::new(p.task_dir("t2"));

    p.server.call(REPAIR, json!({}));

    assert_eq!(p.task_ids("FR-2"), json!(["t2"]));
    drop(hidden);
}

#[cfg(unix)]
#[test]
fn the_drift_lint_reports_only_what_it_can_be_sure_of() {
    let (mut p, hidden) = drifted_with_hidden_t2();

    let lint = p.server.call(LINT, json!({ "rules": ["dev_stage_drift"] }));

    let findings = lint["findings"].as_array().expect("findings");
    assert_eq!(findings.len(), 1, "{lint}");
    assert_eq!(findings[0]["item"], "FR-1", "{lint}");
    let warnings = lint["warnings"].to_string();
    assert!(warnings.contains("of FR-2 was not checked"), "{warnings}");
    assert!(warnings.contains("t2-t2"), "{warnings}");

    assert_eq!(
        lint["exit_code"], 2,
        "an incomplete check is no pass: {lint}"
    );

    // Every other rule needs the whole task set and still refuses, also when
    // it is asked for together with this one.
    for arguments in [
        json!({}),
        json!({ "rules": ["dev_stage_drift", "code_drift"] }),
    ] {
        let error = p.server.err(LINT, arguments);
        assert!(error.contains("t2-t2"), "{error}");
    }
    drop(hidden);
}

/// Nothing to report about a requirement nobody could check is not a pass: the
/// command a CI gate runs exits 2 and says why, in either format.
#[test]
fn the_drift_lint_fails_when_something_could_not_be_checked() {
    const ARGS: [&str; 6] = [
        "trace",
        "lint",
        "--rules",
        "dev_stage_drift",
        "--fail-on",
        "warning",
    ];
    let mut p = Project::new();
    p.task("t1", Some("FR-1"));
    let clean = p.sandbox.cli(&ARGS);
    assert_eq!(clean.code, 0, "{}{}", clean.stdout, clean.stderr);
    p.rename_status("t1", "done");
    let drifted = p.sandbox.cli(&ARGS);
    assert_eq!(drifted.code, 1, "{}{}", drifted.stdout, drifted.stderr);

    let broken = p.task_file("t1");
    std::fs::write(&broken, "{ broken").unwrap();

    let json_run = p.sandbox.cli(&ARGS);
    assert_eq!(json_run.code, 2, "{}{}", json_run.stdout, json_run.stderr);
    let report: Value = serde_json::from_str(&json_run.stdout).expect("json report");
    assert_eq!(report["findings"], json!([]), "{report}");
    let warnings = report["warnings"].to_string();
    assert!(warnings.contains("of FR-1 was not checked"), "{warnings}");

    let text_run = p.sandbox.cli(&[&ARGS[..], &["--format", "text"]].concat());
    assert_eq!(text_run.code, 2, "{}{}", text_run.stdout, text_run.stderr);
    assert_eq!(text_run.stdout, "", "stdout holds findings only");
    for needle in ["of FR-1 was not checked", "_task.done.json", "exit_code 2"] {
        assert!(text_run.stderr.contains(needle), "{}", text_run.stderr);
    }
}

/// The warnings of a text run go to standard error, which may be closed.
#[cfg(unix)]
#[test]
fn the_text_lint_keeps_its_exit_code_when_stderr_is_closed() {
    let mut p = Project::new();
    p.task("t1", Some("FR-1"));
    std::fs::write(p.task_file("t1"), "{ broken").unwrap();

    let mut command = p.sandbox.command();
    command.args(["trace", "lint", "--rules", "dev_stage_drift"]);
    command.args(["--format", "text"]);
    let status = command
        .stdout(std::process::Stdio::null())
        .stderr(closed_pipe())
        .status()
        .expect("run");

    assert_eq!(status.code(), Some(2));
}

// -- AC3: a corrupt task file is named --

#[test]
fn a_corrupt_task_file_is_named_when_something_is_recomputed() {
    let mut p = Project::new();
    p.task("t1", Some("FR-1"));
    p.task("t2", None);
    let broken = p.task_file("t2");
    std::fs::write(&broken, "{ broken").unwrap();

    let out = p.set_status("t1", "done");

    assert!(out.contains(broken.to_str().unwrap()), "{out}");
    assert_eq!(p.stage("FR-1"), "implemented");
    // A task created and linked in one call is read, not taken for hidden.
    p.task("t3", Some("FR-1"));
    assert_eq!(p.stage("FR-1"), "in_progress");
    p.set_status("t3", "done");

    let repair = p.server.call(REPAIR, json!({}));
    let warnings = repair["warnings"].as_array().expect("warnings");
    assert!(
        warnings.iter().filter_map(Value::as_str).any(|warning| {
            crate::support::paths::with_slashes(warning).contains("t2-t2/_task.todo.json")
        }),
        "{repair}"
    );
}

// -- AC4: a state file renamed while another process scans --

#[test]
fn a_scan_never_misses_a_task_another_process_is_renaming() {
    const FLIPS: usize = 60;
    let mut p = Project::new();
    p.task("t1", Some("FR-1"));
    let mut writer = p.sandbox.server();

    std::thread::scope(|s| {
        let flips = s.spawn(move || {
            for i in 0..FLIPS {
                let status = if i % 2 == 0 { "in_progress" } else { "todo" };
                writer.ok(UPDATE, json!({ "task": { "id": "t1", "status": status } }));
            }
        });
        while !flips.is_finished() {
            let preview = p.server.call(REPAIR, json!({ "dry_run": true }));
            assert_eq!(preview["warnings"], json!([]), "{preview}");
            assert_eq!(preview["sub_items_changed"], 0, "{preview}");
        }
        flips.join().unwrap();
    });
}

// -- AC4: release and reclaim when the documents lock is held --

#[test]
fn release_and_reclaim_report_a_documents_lock_timeout() {
    for (action, needs_agent) in [("release", true), ("reclaim", false)] {
        let mut p = Project::new();
        p.task("t1", Some("FR-1"));
        let claim = p
            .sandbox
            .cli(&["task", "claim", "--task-id", "t1", "--agent-id", "A"]);
        assert_eq!(claim.code, 0, "{}", claim.stdout);
        let holder = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(p.sandbox.handoff().join("docs.lock"))
            .unwrap();
        fs2::FileExt::lock_exclusive(&holder).unwrap();

        let mut command = p.sandbox.command();
        command.env("HANDOFF_DOCS_LOCK_TIMEOUT_MS", "100");
        command.args(["task", action, "--task-id", "t1"]);
        if needs_agent {
            command.args(["--agent-id", "A"]);
        }
        let out = Sandbox::output(&mut command);

        assert_eq!(out.code, 0, "{action}: {}{}", out.stdout, out.stderr);
        for needle in ["successfully", "propagation failed", "timed out"] {
            assert!(out.stdout.contains(needle), "{action}: {}", out.stdout);
        }
        assert!(p.task_file("t1").ends_with("_task.todo.json"), "{action}");
        assert_eq!(p.stage("FR-1"), "in_progress", "{action}: left stale");

        drop(holder);
        p.server.call(REPAIR, json!({}));
        assert_eq!(p.stage("FR-1"), "not_started", "{action}");
    }
}
