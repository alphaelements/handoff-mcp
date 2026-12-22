//! Real-binary E2E for the v0.51.2 `dev_stage` requirements: spawns the
//! `handoff-mcp` binary over stdio JSON-RPC against a throwaway project and
//! checks that every MCP path that changes a requirement link, a link role or
//! a task status leaves `dev_stage` at the value derived from the linked
//! `implements` tasks (FR-V0512-001/002/003).

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{json, Value};

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

fn binary() -> PathBuf {
    let mut path = std::env::current_exe()
        .expect("current_exe")
        .parent()
        .expect("parent")
        .parent()
        .expect("parent")
        .to_path_buf();
    path.push("handoff-mcp");
    path
}

/// A running server bound to its own throwaway project.
struct Project {
    child: Child,
    stdin: std::process::ChildStdin,
    lines: Receiver<String>,
    next_id: u64,
    dir: PathBuf,
    doc_id: String,
    _tmp: tempfile::TempDir,
}

impl Project {
    /// A project with one requirement-layer document holding `items`.
    fn new(items: &[&str]) -> Self {
        let tmp = tempfile::tempdir().expect("temp dir");
        let dir = tmp.path().join("proj");
        std::fs::create_dir_all(&dir).unwrap();

        let mut child = Command::new(binary())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn handoff-mcp server");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        let mut project = Project {
            child,
            stdin,
            lines,
            next_id: 1,
            dir,
            doc_id: String::new(),
            _tmp: tmp,
        };
        project.call("handoff_init", json!({ "project_name": "dev-stage-e2e" }));

        let body = items
            .iter()
            .map(|id| format!("### {id} Item {id}\n\nBody.\n\n"))
            .collect::<String>();
        let saved = project.call(
            "handoff_doc_save",
            json!({
                "slug": "reqs",
                "title": "Requirements",
                "body": format!("# Requirements\n\n{body}"),
                "layer": "requirement",
            }),
        );
        project.doc_id = saved["doc_id"].as_str().expect("doc_id").to_string();
        project
    }

    /// Calls a tool (with this project's `project_dir`) and returns its parsed
    /// response — `Value::String` for a plain confirmation message.
    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let resp = self.send(name, arguments);
        assert!(
            !resp["result"]["isError"].as_bool().unwrap_or(false),
            "{name} failed: {resp}"
        );
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
    }

    /// Calls a tool and returns the raw JSON-RPC response, errors included.
    fn send(&mut self, name: &str, mut arguments: Value) -> Value {
        arguments["project_dir"] = json!(self.dir.to_string_lossy());
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        });
        writeln!(self.stdin, "{req}").expect("write to server stdin");
        self.stdin.flush().expect("flush server stdin");

        let line = self
            .lines
            .recv_timeout(RESPONSE_TIMEOUT)
            .unwrap_or_else(|e| panic!("no response for {name}: {e}"));
        let resp: Value = serde_json::from_str(&line).expect("valid JSON-RPC response");
        assert_eq!(resp["id"], id, "response id must match request id");
        resp
    }

    /// Runs `handoff_update_task` on `task_id` while the documents cannot be
    /// written, and asserts that the call reports the failure.
    #[cfg(unix)]
    fn update_with_unwritable_docs(&mut self, task_id: &str, mut patch: Value) {
        use std::os::unix::fs::PermissionsExt;

        let docs = self.dir.join(".handoff/docs");
        let writable = std::fs::metadata(&docs).unwrap().permissions();
        std::fs::set_permissions(&docs, std::fs::Permissions::from_mode(0o555)).unwrap();
        patch["id"] = json!(task_id);
        let resp = self.send("handoff_update_task", json!({ "task": patch }));
        std::fs::set_permissions(&docs, writable).unwrap();

        assert!(
            resp["result"]["isError"].as_bool().unwrap_or(false),
            "the document write must fail: {resp}"
        );
    }

    /// Creates a task from `fields` (title and estimate are filled in).
    fn task(&mut self, mut fields: Value) -> String {
        if fields.get("title").is_none() {
            fields["title"] = json!("Task");
        }
        fields["schedule"] = json!({ "estimate_hours": 1.0 });
        let created = self.call("handoff_update_task", json!({ "task": fields }));
        let text = created.as_str().expect("create message");
        text.strip_prefix("Created task ")
            .and_then(|rest| rest.split(':').next())
            .unwrap_or_else(|| panic!("no task id in: {text}"))
            .to_string()
    }

    /// A task created in `status` and linked to `requirement` (role
    /// `implements`) in the same call.
    fn linked_task(&mut self, status: &str, requirement: &str) -> String {
        self.task(json!({ "status": status, "requirement_ids": [requirement] }))
    }

    fn update(&mut self, task_id: &str, mut patch: Value) -> Value {
        patch["id"] = json!(task_id);
        self.call("handoff_update_task", json!({ "task": patch }))
    }

    fn trace_ops(&mut self, ops: Value) {
        let out = self.call("handoff_trace_update", json!({ "ops": ops }));
        assert!(out.get("failed").is_none(), "trace_update failed: {out}");
    }

    fn set_stage(&mut self, requirement: &str, stage: &str) {
        self.trace_ops(json!([{ "op": "set", "item": requirement, "dev_stage": stage }]));
    }

    fn stage(&mut self, requirement: &str) -> String {
        let doc_id = self.doc_id.clone();
        let status = self.call(
            "handoff_doc_verify_status",
            json!({ "doc_id": doc_id, "include_items": true }),
        );
        status["items"]
            .as_array()
            .expect("items")
            .iter()
            .flat_map(|i| i["sub_items"].as_array().expect("sub_items"))
            .find(|s| s["stable_id"] == requirement)
            .unwrap_or_else(|| panic!("{requirement} not found in {status}"))["dev_stage"]
            .as_str()
            .unwrap_or("not_started")
            .to_string()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---- FR-V0512-003 ----

/// S4: a `todo` verification task does not hold the requirement back.
#[test]
fn s4_executes_task_is_not_counted() {
    let mut p = Project::new(&["FR-001"]);
    p.task(json!({
        "status": "todo",
        "requirement_ids": ["FR-001"],
        "requirement_roles": { "FR-001": "executes" },
    }));
    let implementer = p.linked_task("todo", "FR-001");

    p.update(&implementer, json!({ "status": "done" }));

    assert_eq!(p.stage("FR-001"), "implemented");
}

#[test]
fn mixed_done_and_todo_is_in_progress_and_all_unstarted_is_not_started() {
    let mut p = Project::new(&["FR-001"]);
    let first = p.linked_task("done", "FR-001");
    p.linked_task("todo", "FR-001");
    assert_eq!(p.stage("FR-001"), "in_progress");

    p.update(&first, json!({ "status": "todo" }));
    assert_eq!(p.stage("FR-001"), "not_started");
}

// ---- FR-V0512-001: link and role changes ----

/// S1 / AC1: unlinking the unfinished task leaves only finished work.
#[test]
fn s1_unlinking_the_todo_task_by_requirement_ids_recomputes() {
    let mut p = Project::new(&["FR-001"]);
    p.linked_task("done", "FR-001");
    let todo = p.linked_task("todo", "FR-001");
    assert_eq!(p.stage("FR-001"), "in_progress");

    p.update(&todo, json!({ "requirement_ids": [] }));

    assert_eq!(p.stage("FR-001"), "implemented");
}

/// S2 / AC2: linking a finished task with `requirement_ids` alone.
#[test]
fn s2_linking_a_done_task_by_requirement_ids_recomputes() {
    let mut p = Project::new(&["FR-001"]);
    let done = p.task(json!({ "status": "done" }));
    assert_eq!(p.stage("FR-001"), "not_started");

    p.update(&done, json!({ "requirement_ids": ["FR-001"] }));

    assert_eq!(p.stage("FR-001"), "implemented");
}

#[test]
fn swapping_requirement_ids_recomputes_both_sides() {
    let mut p = Project::new(&["FR-001", "FR-002"]);
    let todo = p.linked_task("todo", "FR-001");
    p.linked_task("done", "FR-001");
    let done = p.linked_task("done", "FR-002");
    p.update(&done, json!({ "status": "in_progress" }));

    p.update(&todo, json!({ "requirement_ids": ["FR-002"] }));

    assert_eq!(p.stage("FR-001"), "implemented", "removed side");
    assert_eq!(p.stage("FR-002"), "in_progress", "added side");
}

/// AC4: `tested` is manual and survives both link directions.
#[test]
fn tested_is_not_changed_by_linking_or_unlinking() {
    let mut p = Project::new(&["FR-001"]);
    p.set_stage("FR-001", "tested");

    let todo = p.linked_task("todo", "FR-001");
    assert_eq!(p.stage("FR-001"), "tested");
    p.update(&todo, json!({ "requirement_ids": [] }));
    assert_eq!(p.stage("FR-001"), "tested");
}

/// AC5: with no `implements` task left the recorded value stands.
#[test]
fn unlinking_the_only_task_keeps_the_value() {
    let mut p = Project::new(&["FR-001"]);
    let done = p.linked_task("done", "FR-001");
    assert_eq!(p.stage("FR-001"), "implemented");

    p.update(&done, json!({ "requirement_ids": [] }));

    assert_eq!(p.stage("FR-001"), "implemented");
}

/// AC6: a new `todo` task reopens an implemented requirement.
#[test]
fn linking_a_todo_task_reopens_an_implemented_requirement() {
    let mut p = Project::new(&["FR-001"]);
    p.linked_task("done", "FR-001");
    let todo = p.task(json!({ "status": "todo" }));
    assert_eq!(p.stage("FR-001"), "implemented");

    p.update(&todo, json!({ "requirement_ids": ["FR-001"] }));

    assert_eq!(p.stage("FR-001"), "in_progress");
}

#[test]
fn creating_a_linked_todo_task_reopens_an_implemented_requirement() {
    let mut p = Project::new(&["FR-001"]);
    p.linked_task("done", "FR-001");

    p.linked_task("todo", "FR-001");

    assert_eq!(p.stage("FR-001"), "in_progress");
}

#[test]
fn upsert_creating_a_linked_task_recomputes() {
    let mut p = Project::new(&["FR-001"]);
    p.call(
        "handoff_update_task",
        json!({ "task": {
            "id": "t-chosen",
            "title": "Chosen id",
            "status": "done",
            "schedule": { "estimate_hours": 1.0 },
            "requirement_ids": ["FR-001"],
        }}),
    );

    assert_eq!(p.stage("FR-001"), "implemented");
}

/// AC7: a role change alone moves the value.
#[test]
fn changing_the_todo_tasks_role_to_executes_recomputes() {
    let mut p = Project::new(&["FR-001"]);
    p.linked_task("done", "FR-001");
    let todo = p.linked_task("todo", "FR-001");

    assert_eq!(p.stage("FR-001"), "in_progress", "precondition");

    p.update(
        &todo,
        json!({
            "requirement_ids": ["FR-001"],
            "requirement_roles": { "FR-001": "executes" },
        }),
    );

    assert_eq!(p.stage("FR-001"), "implemented");
}

#[test]
fn changing_the_role_together_with_the_status_recomputes() {
    let mut p = Project::new(&["FR-001"]);
    p.linked_task("done", "FR-001");
    let todo = p.linked_task("todo", "FR-001");

    assert_eq!(p.stage("FR-001"), "in_progress", "precondition");

    p.update(
        &todo,
        json!({
            "status": "in_progress",
            "requirement_ids": ["FR-001"],
            "requirement_roles": { "FR-001": "executes" },
        }),
    );

    assert_eq!(p.stage("FR-001"), "implemented");
}

#[test]
fn unlinking_together_with_a_status_change_recomputes_the_removed_item() {
    let mut p = Project::new(&["FR-001"]);
    p.linked_task("done", "FR-001");
    let todo = p.linked_task("todo", "FR-001");

    assert_eq!(p.stage("FR-001"), "in_progress", "precondition");

    p.update(
        &todo,
        json!({ "status": "in_progress", "requirement_ids": [] }),
    );

    assert_eq!(p.stage("FR-001"), "implemented");
}

#[test]
fn trace_update_unlink_recomputes() {
    let mut p = Project::new(&["FR-001"]);
    p.linked_task("done", "FR-001");
    let todo = p.linked_task("todo", "FR-001");

    assert_eq!(p.stage("FR-001"), "in_progress", "precondition");

    p.trace_ops(json!([{ "op": "unlink", "item": "FR-001", "task": todo }]));

    assert_eq!(p.stage("FR-001"), "implemented");
}

#[test]
fn trace_update_link_and_role_change_recompute() {
    let mut p = Project::new(&["FR-001"]);
    let done = p.task(json!({ "status": "done" }));
    p.trace_ops(json!([{ "op": "link", "item": "FR-001", "task": done }]));
    assert_eq!(p.stage("FR-001"), "implemented");

    let todo = p.task(json!({ "status": "todo" }));
    p.trace_ops(json!([{ "op": "link", "item": "FR-001", "task": todo }]));
    assert_eq!(p.stage("FR-001"), "in_progress");

    p.trace_ops(json!([{ "op": "link", "item": "FR-001", "task": todo, "role": "executes" }]));
    assert_eq!(p.stage("FR-001"), "implemented");
}

/// AC8: an explicit `set` in the same call wins over the derivation.
#[test]
fn trace_update_explicit_dev_stage_wins_over_the_unlink_recompute() {
    let mut p = Project::new(&["FR-001"]);
    p.linked_task("done", "FR-001");
    let todo = p.linked_task("todo", "FR-001");

    assert_eq!(p.stage("FR-001"), "in_progress", "precondition");

    p.trace_ops(json!([
        { "op": "set", "item": "FR-001", "dev_stage": "not_started" },
        { "op": "unlink", "item": "FR-001", "task": todo },
    ]));

    assert_eq!(p.stage("FR-001"), "not_started");
}

#[test]
fn applying_a_trace_delta_recomputes() {
    let mut p = Project::new(&["FR-001"]);
    p.linked_task("done", "FR-001");
    let todo = p.linked_task("todo", "FR-001");
    let delta = p.call(
        "handoff_trace_delta",
        json!({
            "action": "create",
            "ops": [{ "op": "unlink", "item": "FR-001", "task": todo }],
        }),
    );
    assert_eq!(
        p.stage("FR-001"),
        "in_progress",
        "a proposal writes nothing"
    );

    p.call(
        "handoff_trace_delta",
        json!({ "action": "apply", "delta_id": delta["delta_id"] }),
    );

    assert_eq!(p.stage("FR-001"), "implemented");
}

#[test]
fn trace_tasks_generated_task_recomputes() {
    let mut p = Project::new(&["FR-001"]);
    p.set_stage("FR-001", "implemented");

    let out = p.call(
        "handoff_trace_tasks",
        json!({ "items": ["FR-001"], "mode": "apply", "estimate_hours": 1.0 }),
    );

    assert_eq!(
        p.stage("FR-001"),
        "not_started",
        "the only implements task is todo: {out}"
    );
}

#[test]
fn a_status_change_with_an_added_link_recomputes_the_kept_link_too() {
    let mut p = Project::new(&["FR-001", "FR-002"]);
    let task = p.linked_task("todo", "FR-001");

    p.update(
        &task,
        json!({ "status": "done", "requirement_ids": ["FR-001", "FR-002"] }),
    );

    assert_eq!(p.stage("FR-001"), "implemented", "kept link");
    assert_eq!(p.stage("FR-002"), "implemented", "added link");
}

#[test]
fn a_status_change_with_a_removed_link_recomputes_the_kept_link_too() {
    let mut p = Project::new(&["FR-001", "FR-002"]);
    let task = p.task(json!({ "status": "todo", "requirement_ids": ["FR-001", "FR-002"] }));

    p.update(
        &task,
        json!({ "status": "done", "requirement_ids": ["FR-001"] }),
    );

    assert_eq!(p.stage("FR-001"), "implemented", "kept link");
}

// ---- retry after a failed document write ----

/// The task side is only written once the documents are: repeating the call
/// that failed must link both sides, not report success over half a link.
#[cfg(unix)]
#[test]
fn a_link_that_failed_to_write_is_repaired_by_repeating_the_call() {
    let mut p = Project::new(&["FR-001"]);
    let done = p.task(json!({ "status": "done" }));

    p.update_with_unwritable_docs(&done, json!({ "requirement_ids": ["FR-001"] }));
    p.update(&done, json!({ "requirement_ids": ["FR-001"] }));

    assert_eq!(p.stage("FR-001"), "implemented");
    // The document side knows the task: later status changes still count it.
    p.update(&done, json!({ "status": "in_progress" }));
    assert_eq!(p.stage("FR-001"), "in_progress");
}

#[cfg(unix)]
#[test]
fn an_unlink_that_failed_to_write_is_repaired_by_repeating_the_call() {
    let mut p = Project::new(&["FR-001"]);
    p.linked_task("done", "FR-001");
    let todo = p.linked_task("todo", "FR-001");

    p.update_with_unwritable_docs(&todo, json!({ "requirement_ids": [] }));
    p.update(&todo, json!({ "requirement_ids": [] }));

    assert_eq!(p.stage("FR-001"), "implemented");
}

#[cfg(unix)]
#[test]
fn a_role_change_that_failed_to_write_is_repaired_by_repeating_the_call() {
    let mut p = Project::new(&["FR-001"]);
    p.linked_task("done", "FR-001");
    let todo = p.linked_task("todo", "FR-001");
    let patch = json!({
        "requirement_ids": ["FR-001"],
        "requirement_roles": { "FR-001": "executes" },
    });

    p.update_with_unwritable_docs(&todo, patch.clone());
    p.update(&todo, patch);

    assert_eq!(p.stage("FR-001"), "implemented");
}

// ---- FR-V0512-002: every status-changing tool ----

/// S3 / AC1.
#[test]
fn s3_bulk_update_to_done_recomputes() {
    let mut p = Project::new(&["FR-001"]);
    let task = p.linked_task("todo", "FR-001");

    p.call(
        "handoff_bulk_update_tasks",
        json!({ "updates": [{ "task_id": task, "status": "done" }] }),
    );

    assert_eq!(p.stage("FR-001"), "implemented");
}

/// AC2: tasks sharing a requirement, all finished by one call; a rejected
/// entry does not stop the others from being reflected.
#[test]
fn bulk_update_of_co_linked_tasks_recomputes_once_for_all() {
    let mut p = Project::new(&["FR-001", "FR-002"]);
    let a = p.linked_task("todo", "FR-001");
    let b = p.linked_task("todo", "FR-001");
    let c = p.linked_task("todo", "FR-002");

    let out = p.call(
        "handoff_bulk_update_tasks",
        json!({ "updates": [
            { "task_id": a, "status": "done" },
            { "task_id": "t-missing", "status": "done" },
            { "task_id": b, "status": "done" },
            { "task_id": c, "status": "in_progress" },
        ] }),
    );

    assert_eq!(out["applied"], 3, "{out}");
    assert_eq!(p.stage("FR-001"), "implemented");
    assert_eq!(p.stage("FR-002"), "in_progress");
}

/// AC3 / AC4: claim, then release.
#[test]
fn claim_and_release_recompute() {
    let mut p = Project::new(&["FR-001"]);
    p.call("handoff_load_context", json!({}));
    let task = p.linked_task("todo", "FR-001");

    p.call("handoff_claim_task", json!({ "task_id": task }));
    assert_eq!(p.stage("FR-001"), "in_progress");

    p.call("handoff_release_task", json!({ "task_id": task }));
    assert_eq!(p.stage("FR-001"), "not_started");
}

#[test]
fn release_to_done_recomputes() {
    let mut p = Project::new(&["FR-001"]);
    p.call("handoff_load_context", json!({}));
    let task = p.linked_task("todo", "FR-001");
    p.call("handoff_claim_task", json!({ "task_id": task }));

    p.call(
        "handoff_release_task",
        json!({ "task_id": task, "revert_status": "done" }),
    );

    assert_eq!(p.stage("FR-001"), "implemented");
}

/// AC4: reclaim; the value comes from all implements tasks, not just the
/// reclaimed one.
#[test]
fn reclaim_recomputes_from_every_implements_task() {
    let mut p = Project::new(&["FR-001", "FR-002"]);
    p.call("handoff_load_context", json!({}));
    p.linked_task("done", "FR-001");
    let shared = p.linked_task("todo", "FR-001");
    let alone = p.linked_task("todo", "FR-002");
    p.call("handoff_claim_task", json!({ "task_id": shared }));
    p.call("handoff_claim_task", json!({ "task_id": alone }));
    assert_eq!(p.stage("FR-002"), "in_progress");

    p.call("handoff_reclaim_task", json!({ "task_id": shared }));
    p.call("handoff_reclaim_task", json!({ "task_id": alone }));

    assert_eq!(p.stage("FR-001"), "in_progress");
    assert_eq!(p.stage("FR-002"), "not_started");
}

/// Claiming a verification task says nothing about the requirement.
#[test]
fn claiming_an_executes_task_keeps_the_value() {
    let mut p = Project::new(&["FR-001"]);
    p.call("handoff_load_context", json!({}));
    let verifier = p.task(json!({
        "status": "todo",
        "requirement_ids": ["FR-001"],
        "requirement_roles": { "FR-001": "executes" },
    }));
    p.set_stage("FR-001", "implemented");

    p.call("handoff_claim_task", json!({ "task_id": verifier }));

    assert_eq!(p.stage("FR-001"), "implemented");
}
