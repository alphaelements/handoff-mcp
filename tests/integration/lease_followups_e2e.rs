//! Real-binary E2E: a status changed by a claim, a reclaim or an expired lease
//! is followed up like one changed by an update.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    /// `FR-1`, implemented by the task `t1` in `status`.
    fn new(status: &str) -> Self {
        let sandbox = Sandbox::initialized("");
        let mut server = sandbox.server();
        server.ok(
            "handoff_doc_save",
            json!({ "slug": "reqs", "title": "Reqs", "layer": "requirement",
                    "body": "# Reqs\n\n### FR-1 Item\n\nBody.\n" }),
        );
        server.ok(
            "handoff_update_task",
            json!({ "task": { "id": "t1", "title": "One", "status": "todo",
                              "requirement_ids": ["FR-1"],
                              "schedule": { "estimate_hours": 1.0 } } }),
        );
        if status != "todo" {
            server.ok(
                "handoff_update_task",
                json!({ "task": { "id": "t1", "status": status } }),
            );
        }
        Self { sandbox, server }
    }

    fn claim(&self, ttl: &str) -> Value {
        let out = self.sandbox.cli(&[
            "task",
            "claim",
            "--task-id",
            "t1",
            "--agent-id",
            "worker",
            "--lease-ttl",
            ttl,
        ]);
        assert_eq!(out.code, 0, "{}", out.stdout);
        out.json()
    }

    /// The `{from, to}` of every recorded status change, oldest first.
    fn changes(&self) -> Vec<String> {
        std::fs::read_to_string(self.sandbox.handoff().join("events.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|e| e["event"] == "task.status_changed")
            .map(|e| e["detail"].as_str().unwrap().to_string())
            .collect()
    }

    fn dev_stage(&mut self) -> Value {
        let list = self.server.call("handoff_doc_req_list", json!({}));
        list["items"][0]["dev_stage"].clone()
    }

    fn board(&self) -> String {
        std::fs::read_to_string(self.sandbox.handoff().join("review_board.md")).unwrap_or_default()
    }
}

const STARTED: &str = r#"{"from":"todo","to":"in_progress"}"#;
const STOPPED: &str = r#"{"from":"in_progress","to":"todo"}"#;
const LEFT_REVIEW: &str = r#"{"from":"review","to":"todo"}"#;

#[test]
fn a_claim_records_its_status_change_and_a_stale_schedule() {
    let p = Project::new("todo");
    let claimed = p.claim("600");
    assert_eq!(p.changes(), [STARTED]);
    assert_eq!(claimed["schedule_stale"], true, "{claimed}");

    // Claiming a task that stays in its status changes nothing to follow up.
    let p = Project::new("in_progress");
    let claimed = p.claim("600");
    assert_eq!(p.changes(), [STARTED]);
    assert!(claimed["schedule_stale"].is_null(), "{claimed}");
}

#[test]
fn a_reclaim_records_its_status_change_and_clears_the_review_item() {
    let mut p = Project::new("review");
    assert!(p.board().contains("task_id: t1"));
    p.claim("600");

    let text = p
        .server
        .ok("handoff_reclaim_task", json!({ "task_id": "t1" }));

    assert!(text.contains("schedule_stale: true"), "{text}");
    assert_eq!(p.changes().last().unwrap(), LEFT_REVIEW);
    assert!(!p.board().contains("task_id: t1"), "{}", p.board());
    assert_eq!(p.dev_stage(), "not_started");
}

/// Every tool that clears an expired lease owes the follow-ups.
#[test]
fn an_expired_lease_is_followed_up_by_each_tool_that_clears_it() {
    for reader in ["list", "load", "claim", "release", "dashboard"] {
        let mut p = Project::new("todo");
        p.server.ok(
            "handoff_update_task",
            json!({ "task": { "id": "t2", "title": "Two" } }),
        );
        p.claim("0");
        assert_eq!(p.changes(), [STARTED], "{reader}");
        assert_eq!(p.dev_stage(), "in_progress", "{reader}");

        match reader {
            "list" => drop(p.server.ok("handoff_list_tasks", json!({}))),
            "load" => drop(p.server.ok("handoff_load_context", json!({}))),
            "claim" => drop(
                p.server
                    .ok("handoff_claim_task", json!({ "task_id": "t2" })),
            ),
            "release" => drop(
                p.server
                    .err("handoff_release_task", json!({ "task_id": "t2" })),
            ),
            _ => {
                let root = p
                    .sandbox
                    .project
                    .parent()
                    .unwrap()
                    .to_string_lossy()
                    .to_string();
                p.server
                    .ok("handoff_dashboard", json!({ "scan_dirs": [root] }));
            }
        }

        assert!(
            p.changes().contains(&STOPPED.to_string()),
            "{reader}: {:?}",
            p.changes()
        );
        assert_eq!(p.dev_stage(), "not_started", "{reader}");
    }
}

#[test]
fn an_expired_lease_takes_the_task_off_the_review_board() {
    let mut p = Project::new("review");
    p.claim("0");
    p.server.ok("handoff_list_tasks", json!({}));
    assert_eq!(p.changes().last().unwrap(), LEFT_REVIEW);
    assert!(!p.board().contains("task_id: t1"), "{}", p.board());
}

/// The lease is cleared before the unreadable task is met, and no later call
/// would come back to it.
#[test]
fn an_unreadable_task_does_not_lose_the_follow_ups_of_an_expired_lease() {
    for reader in [
        "handoff_list_tasks",
        "handoff_load_context",
        "handoff_claim_task",
    ] {
        for broken in ["t0-broken", "t3-broken"] {
            let mut p = Project::new("todo");
            p.server.ok(
                "handoff_update_task",
                json!({ "task": { "id": "t2", "title": "Two" } }),
            );
            p.claim("0");
            let dir = p.sandbox.handoff().join("tasks").join(broken);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("_task.todo.json"), "{ broken").unwrap();

            let _ = p.server.call_text(reader, json!({ "task_id": "t2" }));

            // The two readers stop at a broken task listed first; they have
            // then not cleared the lease either.
            let expired = std::fs::read_to_string(p.sandbox.handoff().join("events.jsonl"))
                .unwrap()
                .contains("task.expired");
            if reader == "handoff_claim_task" || broken == "t3-broken" {
                assert!(expired, "{reader} {broken}");
            }
            if expired {
                assert!(
                    p.changes().contains(&STOPPED.to_string()),
                    "{reader} {broken}"
                );
                assert_eq!(p.dev_stage(), "not_started", "{reader} {broken}");
            }
        }
    }
}

#[test]
fn a_held_documents_lock_delays_a_reader_only_briefly_and_is_reported() {
    let mut p = Project::new("todo");
    p.claim("0");
    let mut holder = p
        .sandbox
        .command()
        .args(["doc", "lock", "--hold", "--max-hold-ms", "60000"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let stdout = holder.stdout.take().unwrap();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(stdout), &mut line).unwrap();
    assert!(line.contains("locked"), "{line}");

    let started = std::time::Instant::now();
    let list = p.server.call("handoff_list_tasks", json!({}));
    let waited = started.elapsed();

    drop(holder.stdin.take());
    holder.wait().unwrap();
    assert!(waited.as_secs() < 15, "waited {waited:?}");
    let warning = list["warnings"][0].as_str().unwrap_or_default();
    assert!(warning.contains("after a lease expired"), "{list}");
}
