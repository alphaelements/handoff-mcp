//! Real-binary E2E: a status changed by a claim, a reclaim or an expired lease
//! is followed up like one changed by an update.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot as files_below, Sandbox, Server};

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

    fn stored(&self) -> (String, Value) {
        let dir = std::fs::read_dir(self.sandbox.handoff().join("tasks"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|d| {
                let name = d.file_name().unwrap().to_string_lossy().to_string();
                name.starts_with("t1-")
            })
            .unwrap();
        let file = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|f| f.to_string_lossy().ends_with(".json"))
            .unwrap();
        let name = file.file_name().unwrap().to_string_lossy().to_string();
        let status = name
            .trim_start_matches("_task.")
            .trim_end_matches(".json")
            .to_string();
        let data = std::fs::read_to_string(&file).unwrap();
        (status, serde_json::from_str(&data).unwrap())
    }

    fn status(&self) -> String {
        self.stored().0
    }

    fn lock(&self) -> Value {
        self.stored().1["lock"].clone()
    }

    fn events(&self, name: &str) -> usize {
        std::fs::read_to_string(self.sandbox.handoff().join("events.jsonl"))
            .unwrap()
            .lines()
            .filter(|l| serde_json::from_str::<Value>(l).unwrap()["event"] == name)
            .count()
    }

    fn open_session(&mut self) -> String {
        let text = self.server.ok(
            "handoff_save_context",
            json!({ "summary": "working", "session_status": "active" }),
        );
        session_id(&text)
    }

    fn board(&self) -> String {
        std::fs::read_to_string(self.sandbox.handoff().join("review_board.md")).unwrap_or_default()
    }
}

fn session_id(saved: &str) -> String {
    let line = saved
        .lines()
        .find_map(|l| l.strip_prefix("Session ID: "))
        .unwrap();
    line.to_string()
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

/// The dashboard shows the expired lease of another project and leaves every
/// file of that project alone; from there it clears it.
#[test]
fn the_dashboard_changes_nothing_in_another_project() {
    let mut other = Project::new("todo");
    other.claim("0");
    let caller = Project::new("todo");
    let root = other.sandbox.project.parent().unwrap().to_path_buf();
    // Milestones have the documents read, one of them in the old format.
    let config = other.sandbox.handoff().join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{text}\n[milestones.m1]\norder = 1\n")).unwrap();
    let docs = other.sandbox.handoff().join("docs");
    std::fs::write(docs.join("_doc.old.md"), "# Old\n\nBody.\n").unwrap();
    let old = json!({ "version": 2, "id": "doc-1", "slug": "old", "title": "Old", "doc_type": "spec",
                      "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z" });
    std::fs::write(docs.join("_doc.old.json"), old.to_string()).unwrap();
    let before = files_below(&other.sandbox.project);

    let mut server = caller.sandbox.server();
    let report = server.call("handoff_dashboard", json!({ "scan_dirs": [&root] }));
    assert_eq!(files_below(&other.sandbox.project), before);
    assert_eq!(report["projects"].as_array().unwrap().len(), 1, "{report}");
    let shown = &report["projects"][0];
    let warnings = shown["warnings"].to_string();
    assert!(warnings.contains("LEASE EXPIRED: task t1"), "{shown:#}");
    assert_eq!(shown["tasks"][0]["lease_remaining"], "expired");
    assert_eq!(shown["tasks"][0]["status"], "in_progress");
    assert_eq!(shown["milestones"][0]["name"], "m1");

    let own = other
        .server
        .call("handoff_dashboard", json!({ "scan_dirs": [&root] }));
    assert!(own.to_string().contains("LEASE EXPIRED: task t1"), "{own}");
    assert_eq!(other.status(), "todo");
    // An ordinary read there does rewrite it.
    other
        .server
        .ok("handoff_doc_get", json!({ "doc_id": "old" }));
    assert!(!docs.join("_doc.old.json").exists());
}

/// A lease protects work in progress. A task that was claimed while in review
/// keeps waiting for the user when the lease runs out.
#[test]
fn an_expired_lease_leaves_a_task_in_review_where_it_is() {
    let mut p = Project::new("review");
    p.claim("0");
    p.server.ok("handoff_list_tasks", json!({}));
    assert_eq!(p.status(), "review");
    assert!(p.lock().is_null());
    assert!(!p.changes().contains(&LEFT_REVIEW.to_string()));
    assert!(p.board().contains("task_id: t1"), "{}", p.board());
}

/// SPEC-RMAP-003 AC4: a task waiting for a review or an answer must not become
/// ready again because nobody renewed its claim.
#[test]
fn a_task_that_leaves_in_progress_gives_up_its_lease_and_keeps_its_status() {
    for status in ["review", "blocked", "skipped", "done", "todo"] {
        for bulk in [false, true] {
            let mut p = Project::new("todo");
            p.claim("1");
            if bulk {
                p.server.ok(
                    "handoff_bulk_update_tasks",
                    json!({ "updates": [{ "task_id": "t1", "status": status }] }),
                );
            } else {
                p.server.ok(
                    "handoff_update_task",
                    json!({ "task": { "id": "t1", "status": status } }),
                );
            }
            assert!(p.lock().is_null(), "{status} bulk={bulk}");
            assert_eq!(p.events("task.released"), 1, "{status} bulk={bulk}");

            std::thread::sleep(std::time::Duration::from_millis(1100));
            p.server.ok("handoff_list_tasks", json!({}));
            p.server.ok("handoff_load_context", json!({}));
            assert_eq!(p.status(), status, "bulk={bulk}");
            assert_eq!(p.events("task.expired"), 0, "{status} bulk={bulk}");
        }
    }
}

#[test]
fn an_update_that_keeps_the_task_in_progress_keeps_its_lease() {
    let mut p = Project::new("todo");
    p.claim("600");
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "notes": "half way", "status": "in_progress" } }),
    );
    assert_eq!(p.lock()["agent_id"], "worker");
    assert_eq!(p.events("task.released"), 0);
}

/// SPEC-RMAP-003 AC5: the next session can go on with the task at once.
#[test]
fn closing_a_session_ends_its_claims_and_leaves_the_tasks_in_progress() {
    let mut p = Project::new("todo");
    let session = p.open_session();
    // Without `session_id` the claim belongs to the caller's session.
    let claimed = p
        .server
        .call("handoff_claim_task", json!({ "task_id": "t1" }));
    assert_eq!(claimed["lock"]["session_id"], session, "{claimed}");
    assert!(claimed["warnings"].is_null(), "{claimed}");

    let text = p.server.ok(
        "handoff_save_context",
        json!({ "summary": "stopped half way" }),
    );

    assert!(text.contains("t1"), "{text}");
    assert_eq!(p.status(), "in_progress");
    assert!(p.lock().is_null());
    assert_eq!(p.events("task.released"), 1);

    p.open_session();
    p.claim("600");
    assert_eq!(p.lock()["agent_id"], "worker");
}

#[test]
fn closing_a_session_leaves_the_claims_of_others() {
    let mut p = Project::new("todo");
    p.open_session();
    p.claim("600");
    let text = p
        .server
        .ok("handoff_save_context", json!({ "summary": "done here" }));
    assert!(!text.contains("claim"), "{text}");
    assert_eq!(p.lock()["agent_id"], "worker");
}

/// A session can be closed by a program that does not know about leases (an
/// older binary, the VSCode extension): its claims are over all the same.
#[test]
fn a_claim_whose_session_was_closed_elsewhere_can_be_taken_over() {
    let mut p = Project::new("todo");
    let session = p.open_session();
    p.server
        .ok("handoff_claim_task", json!({ "task_id": "t1" }));
    let dir = p.sandbox.handoff().join("sessions");
    let file = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|f| std::fs::read_to_string(f).unwrap().contains(&session))
        .unwrap();
    let closed = file.to_string_lossy().replace(".active.", ".closed.");
    std::fs::rename(&file, closed).unwrap();

    p.claim("600");
    assert_eq!(p.lock()["agent_id"], "worker");
    assert_eq!(p.status(), "in_progress");
}

/// SPEC-RMAP-003 AC6: a claim must hold from the start, also when the caller
/// passes the id of a session that has ended.
#[test]
fn a_claim_for_a_closed_session_still_excludes_others() {
    let mut p = Project::new("todo");
    let closed = p.open_session();
    p.server
        .ok("handoff_save_context", json!({ "summary": "over" }));

    let claimed = p.server.call(
        "handoff_claim_task",
        json!({ "task_id": "t1", "session_id": closed }),
    );
    assert_eq!(claimed["lock"]["session_id"], "unknown", "{claimed}");
    let warning = claimed["warnings"][0]["message"].as_str().unwrap();
    assert!(warning.contains("CLAIM_SESSION_CLOSED"), "{warning}");

    let out = p
        .sandbox
        .cli(&["task", "claim", "--task-id", "t1", "--agent-id", "worker"]);
    assert_ne!(out.code, 0, "{}", out.stdout);
}

/// SPEC-RMAP-003 AC1: two worktrees served by one process share the agent id.
#[test]
fn a_claim_belongs_to_the_session_of_the_calling_worktree() {
    let mut p = Project::new("todo");
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t2", "title": "Two" } }),
    );
    p.sandbox.git(&["init", "-q"]);
    p.sandbox
        .git(&["commit", "-q", "--allow-empty", "-m", "start"]);
    let other = p.sandbox.project.parent().unwrap().join("wt2");
    p.sandbox
        .git(&["worktree", "add", "-q", other.to_str().unwrap()]);
    let here = p.open_session();
    // `Server::call` always names its own project, so ask directly.
    let mut call_there = |tool: &str, mut arguments: Value| {
        arguments["project_dir"] = json!(other);
        let request = json!({ "name": tool, "arguments": arguments });
        let response = p.server.request("tools/call", request);
        assert!(response["result"]["isError"] != true, "{response}");
        let text = &response["result"]["content"][0]["text"];
        text.as_str().unwrap().to_string()
    };
    let there = session_id(&call_there(
        "handoff_save_context",
        json!({ "summary": "other", "session_status": "active" }),
    ));
    let second = call_there("handoff_claim_task", json!({ "task_id": "t2" }));
    let second: Value = serde_json::from_str(&second).unwrap();
    assert_ne!(here, there);

    let first = p
        .server
        .call("handoff_claim_task", json!({ "task_id": "t1" }));
    assert_eq!(first["lock"]["session_id"], here, "{first}");
    assert_eq!(second["lock"]["session_id"], there, "{second}");
}

/// SPEC-RMAP-003 AC2 (claim side): nobody can tell which session is meant.
#[test]
fn a_claim_with_two_sessions_open_here_names_them_and_records_neither() {
    let mut p = Project::new("todo");
    let first = p.open_session();
    let dir = p.sandbox.handoff().join("sessions");
    let file = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|f| f.to_string_lossy().ends_with(".active.json"))
        .unwrap();
    let copy = std::fs::read_to_string(&file)
        .unwrap()
        .replace(&first, "s-20200101-000000-000001");
    std::fs::write(dir.join("20200101-000000-twin.active.json"), copy).unwrap();

    let claimed = p
        .server
        .call("handoff_claim_task", json!({ "task_id": "t1" }));
    assert_eq!(claimed["lock"]["session_id"], "unknown", "{claimed}");
    let warning = claimed["warnings"][0]["message"].as_str().unwrap();
    assert!(warning.contains("ROADMAP_SESSION_AMBIGUOUS"), "{warning}");
    assert!(warning.contains(&first), "{warning}");
}

/// Merging closes the source session, but its work goes on in the target.
#[test]
fn merging_sessions_moves_the_claims_to_the_merged_session() {
    let mut p = Project::new("todo");
    let source = p.open_session();
    p.server
        .ok("handoff_claim_task", json!({ "task_id": "t1" }));
    let forked = p.server.ok(
        "handoff_fork_session",
        json!({ "source_session_id": source, "summary": "fork" }),
    );
    let target = forked
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .find(|w| w.starts_with("s-") && *w != source)
        .unwrap()
        .to_string();

    let text = p.server.ok(
        "handoff_merge_sessions",
        json!({ "source_session_ids": [source, target], "target_session_id": target }),
    );

    assert!(text.contains("Moved the claim on t1"), "{text}");
    assert_eq!(p.lock()["session_id"], target);
    let out = p
        .sandbox
        .cli(&["task", "claim", "--task-id", "t1", "--agent-id", "worker"]);
    assert_ne!(out.code, 0, "{}", out.stdout);
}

/// A closed session protects nothing, so the claim ends instead of moving.
#[test]
fn merging_into_a_closed_session_ends_the_claims() {
    let mut p = Project::new("todo");
    let closed = p.open_session();
    p.server.ok(
        "handoff_save_context",
        json!({ "session_id": closed, "summary": "s", "session_status": "closed" }),
    );
    let source = p.open_session();
    p.server
        .ok("handoff_claim_task", json!({ "task_id": "t1" }));

    let text = p.server.ok(
        "handoff_merge_sessions",
        json!({ "source_session_ids": [source, closed], "target_session_id": closed }),
    );

    assert!(text.contains("Ended the claim on t1"), "{text}");
    assert!(p.lock().is_null(), "{}", p.lock());
}

#[test]
fn an_update_that_ends_the_claim_of_another_agent_says_so() {
    for bulk in [false, true] {
        let mut p = Project::new("todo");
        p.claim("600");
        let text = if bulk {
            p.server.ok(
                "handoff_bulk_update_tasks",
                json!({ "updates": [{ "task_id": "t1", "status": "blocked" }] }),
            )
        } else {
            p.server.ok(
                "handoff_update_task",
                json!({ "task": { "id": "t1", "status": "blocked" } }),
            )
        };
        assert!(text.contains("claimed by agent worker"), "{bulk}: {text}");
        assert!(text.contains("ended that claim"), "{bulk}: {text}");
    }
}

#[test]
fn a_claim_takes_the_first_part_of_a_session_id_and_reports_unreadable_sessions() {
    let mut p = Project::new("todo");
    let session = p.open_session();
    let claimed = p.server.call(
        "handoff_claim_task",
        json!({ "task_id": "t1", "session_id": &session[..session.len() - 2] }),
    );
    assert_eq!(claimed["lock"]["session_id"], session, "{claimed}");

    let mut p = Project::new("todo");
    let sessions = p.sandbox.handoff().join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(sessions.join("x.paused.json"), "{ broken").unwrap();
    let claimed = p
        .server
        .call("handoff_claim_task", json!({ "task_id": "t1" }));
    let warning = claimed["warnings"][0]["message"].as_str().unwrap();
    assert!(warning.contains("CLAIM_SESSION_UNKNOWN"), "{warning}");
}

/// Two processes write the same task: whoever comes second starts from what
/// the first one wrote, so neither a status nor a claim comes undone.
#[test]
fn writers_in_two_processes_never_leave_two_status_files() {
    let mut p = Project::new("todo");
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "done_criteria": [{ "item": "a" }] } }),
    );
    let files = |p: &Project| {
        let dir = std::fs::read_dir(p.sandbox.handoff().join("tasks"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|d| {
                let name = d.file_name().unwrap().to_string_lossy().to_string();
                name.starts_with("t1-")
            })
            .unwrap();
        std::fs::read_dir(dir)
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with("_task.")
            })
            .count()
    };
    let updates = r#"[{"task_id":"t1","status":"review"}]"#;
    let rivals: [&[&str]; 2] = [
        &["task", "bulk-update", "--updates", updates],
        &[
            "task",
            "check",
            "--task-id",
            "t1",
            "--criterion-index",
            "0",
            "--checked",
            "true",
        ],
    ];
    for round in 0..24 {
        p.server.ok(
            "handoff_update_task",
            json!({ "task": { "id": "t1", "status": "todo" } }),
        );
        let mut children: Vec<_> = rivals
            .iter()
            .chain([&["task", "claim", "--task-id", "t1", "--agent-id", "w"][..]].iter())
            .map(|args| {
                let mut command = p.sandbox.command();
                command.args(*args);
                command.stdout(std::process::Stdio::null());
                command.stderr(std::process::Stdio::null());
                command.spawn().unwrap()
            })
            .collect();
        for child in &mut children {
            child.wait().unwrap();
        }
        assert_eq!(files(&p), 1, "round {round}");
    }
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

            let arguments = if reader == "handoff_claim_task" {
                json!({ "task_id": "t2" })
            } else {
                json!({})
            };
            let _ = p.server.call_text(reader, arguments);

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
        .args(["doc", "lock", "--hold", "--max-hold-ms", "600000"])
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
    assert!(waited.as_secs() < 60, "waited {waited:?}");
    let warning = list["warnings"][0].as_str().unwrap_or_default();
    assert!(warning.contains("after a lease expired"), "{list}");
}

/// The directory of the task `id`.
fn task_dir(p: &Project, id: &str) -> std::path::PathBuf {
    handoff_mcp::storage::tasks::find_task_dir(&p.sandbox.handoff().join("tasks"), id).unwrap()
}

/// The task `id` as stored: its status and content.
fn task(p: &Project, id: &str) -> (String, handoff_mcp::storage::tasks::TaskData) {
    let (data, status) = handoff_mcp::storage::tasks::read_task(&task_dir(p, id))
        .unwrap()
        .unwrap();
    (status, data)
}

fn link_labels(p: &Project, id: &str) -> Vec<String> {
    let (_, data) = task(p, id);
    let mut labels: Vec<String> = data
        .task_links
        .iter()
        .filter_map(|l| l.label.clone())
        .collect();
    labels.sort();
    labels
}

fn status_files(p: &Project, id: &str) -> usize {
    std::fs::read_dir(task_dir(p, id))
        .unwrap()
        .filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with("_task.")
        })
        .count()
}

/// The link of a document to a task is written by the process that saves the
/// document. While another process holds the task (a claim being written), that
/// write has to wait, or it brings back what the claim has replaced.
#[test]
fn a_link_change_from_the_document_side_waits_for_the_writer_of_the_task() {
    let without_fr2 = "# Reqs\n\n### FR-1 Item\n\nBody.\n";
    let unlink = r#"[{"op":"unlink","item":"FR-2","task":"t1"}]"#;
    let cases: [(&str, &[&str]); 3] = [
        ("save without the item", &["FR-1"]),
        ("unlink", &["FR-1"]),
        ("link the document", &["FR-1", "FR-2", "Reqs"]),
    ];
    for (case, expected) in cases {
        let mut p = Project::new("todo");
        let doc_id = task(&p, "t1").1.task_links[0].target.clone();
        p.server.ok(
            "handoff_doc_save",
            json!({ "doc_id": doc_id,
                    "body": format!("{without_fr2}\n### FR-2 Other\n\nBody.\n") }),
        );
        let args: &[&str] = match case {
            "save without the item" => &["doc", "save", "--doc-id", &doc_id, "--body", without_fr2],
            "unlink" => &["trace", "update", "--ops", unlink],
            _ => &["doc", "save", "--doc-id", &doc_id, "--task-ids", "t1"],
        };
        p.server.ok(
            "handoff_update_task",
            json!({ "task": { "id": "t1", "requirement_ids": ["FR-1", "FR-2"] } }),
        );
        assert_eq!(link_labels(&p, "t1"), ["FR-1", "FR-2"]);

        let dir = task_dir(&p, "t1");
        let held = handoff_mcp::storage::tasks::lock_task(&dir).unwrap();
        let docs = p.sandbox.handoff().join("docs");
        let before = crate::support::onboarding_e2e::snapshot(&docs);
        let mut command = p.sandbox.command();
        command.args(args);
        command.stdout(std::process::Stdio::null());
        command.stderr(std::process::Stdio::null());
        let mut writer = command.spawn().unwrap();

        // Give the writer time to reach the task: until the documents are
        // written, or for long enough where the task comes first.
        let started = std::time::Instant::now();
        while started.elapsed().as_secs() < 3
            && crate::support::onboarding_e2e::snapshot(&docs) == before
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(
            link_labels(&p, "t1"),
            ["FR-1", "FR-2"],
            "{args:?} wrote a task another process holds"
        );
        assert!(writer.try_wait().unwrap().is_none(), "{args:?}");

        // What the holder writes meanwhile: a claim.
        let (status, mut data) = task(&p, "t1");
        let now = chrono::Utc::now();
        data.lock = Some(handoff_mcp::storage::tasks::TaskLock {
            agent_id: "worker".to_string(),
            session_id: "unknown".to_string(),
            claimed_at: now.to_rfc3339(),
            lease_expires_at: (now + chrono::Duration::minutes(10)).to_rfc3339(),
            lease_ttl_seconds: 600,
        });
        data.updated_at = Some(now.to_rfc3339());
        handoff_mcp::storage::tasks::write_task_transition(&dir, &status, "in_progress", &data)
            .unwrap();
        drop(held);

        assert!(writer.wait().unwrap().success(), "{args:?}");
        let (status, data) = task(&p, "t1");
        assert_eq!(status, "in_progress", "{args:?}");
        assert_eq!(data.lock.unwrap().agent_id, "worker", "{args:?}");
        assert_eq!(link_labels(&p, "t1"), expected, "{args:?}");
        assert_eq!(status_files(&p, "t1"), 1, "{args:?}");
    }
}

/// A server that calls itself `agent`.
fn server_as(p: &Project, agent: &str) -> Server {
    let mut command = p.sandbox.command();
    command.env("CLAUDE_CODE_SESSION_ID", agent);
    Server::start(command, &p.sandbox.project)
}

/// The claimed tasks on the record of `agent`.
fn claimed_by(p: &Project, agent: &str) -> Vec<String> {
    handoff_mcp::storage::agents::read_agent(&p.sandbox.handoff(), agent)
        .unwrap()
        .map(|record| record.claimed_tasks)
        .unwrap_or_default()
}

/// The new owner of a session goes on with its work: it renews and releases the
/// claims the previous owner made through that session. A claim another worker
/// made under the same session stays that worker's.
#[test]
fn taking_over_a_session_hands_its_claims_to_the_new_owner() {
    for paused in [false, true] {
        let p = Project::new("todo");
        let mut first = server_as(&p, "agent-a");
        first.ok("handoff_load_context", json!({}));
        let session = session_id(&first.ok(
            "handoff_save_context",
            json!({ "summary": "working", "session_status": "active" }),
        ));
        first.ok(
            "handoff_claim_task",
            json!({ "task_id": "t1", "lease_ttl": 600 }),
        );
        first.ok(
            "handoff_update_task",
            json!({ "task": { "id": "t2", "title": "Two" } }),
        );
        let out = p.sandbox.cli(&[
            "task",
            "claim",
            "--task-id",
            "t2",
            "--agent-id",
            "worker",
            "--session-id",
            &session,
        ]);
        assert_eq!(out.code, 0, "{}", out.stdout);
        if paused {
            first.ok(
                "handoff_save_context",
                json!({ "summary": "break",
                        "pause_session_id": session }),
            );
            assert_eq!(task(&p, "t1").1.lock.unwrap().agent_id, "agent-a");
        }
        drop(first);

        let mut second = server_as(&p, "agent-b");
        let loaded = second.call(
            "handoff_load_context",
            json!({ "session_id": session, "adopt": true }),
        );
        assert_eq!(loaded["claimed_tasks"], json!(["t1"]), "{paused}: {loaded}");

        let lock = task(&p, "t1").1.lock.unwrap();
        assert_eq!(lock.agent_id, "agent-b", "{paused}");
        assert_eq!(lock.session_id, session, "{paused}");
        assert_eq!(
            task(&p, "t2").1.lock.unwrap().agent_id,
            "worker",
            "{paused}"
        );
        assert_eq!(claimed_by(&p, "agent-a"), Vec::<String>::new(), "{paused}");
        assert_eq!(claimed_by(&p, "agent-b"), ["t1"], "{paused}");

        second.ok(
            "handoff_update_task",
            json!({ "task": { "id": "t1", "notes": "on it" } }),
        );
        let renewed = task(&p, "t1").1.lock.unwrap();
        assert!(
            renewed.lease_expires_at > lock.lease_expires_at,
            "{paused}: {renewed:?}"
        );
        second.ok("handoff_release_task", json!({ "task_id": "t1" }));
        assert!(task(&p, "t1").1.lock.is_none(), "{paused}");
        assert_eq!(claimed_by(&p, "agent-b"), Vec::<String>::new(), "{paused}");
    }
}

/// A lease that has run out is nobody's to take over: the load that adopts the
/// session clears it, and must not list the task as claimed.
#[test]
fn taking_over_a_session_does_not_take_a_claim_that_has_run_out() {
    let p = Project::new("todo");
    let mut first = server_as(&p, "agent-a");
    first.ok("handoff_load_context", json!({}));
    let session = session_id(&first.ok(
        "handoff_save_context",
        json!({ "summary": "working", "session_status": "active" }),
    ));
    first.ok(
        "handoff_claim_task",
        json!({ "task_id": "t1", "lease_ttl": 0 }),
    );
    drop(first);

    let mut second = server_as(&p, "agent-b");
    let loaded = second.call(
        "handoff_load_context",
        json!({ "session_id": session, "adopt": true }),
    );

    assert_eq!(loaded["claimed_tasks"], json!([]), "{loaded}");
    let (status, data) = task(&p, "t1");
    assert_eq!(status, "todo");
    assert!(data.lock.is_none(), "{:?}", data.lock);
    assert_eq!(claimed_by(&p, "agent-a"), Vec::<String>::new());
    assert_eq!(claimed_by(&p, "agent-b"), Vec::<String>::new());
}

#[test]
fn a_forced_merge_hands_the_claims_to_the_owner_of_the_merged_session() {
    let p = Project::new("todo");
    let mut first = server_as(&p, "agent-a");
    let mut second = server_as(&p, "agent-b");
    let open = |server: &mut Server| {
        server.ok("handoff_load_context", json!({}));
        session_id(&server.ok(
            "handoff_save_context",
            json!({ "summary": "working", "session_status": "active" }),
        ))
    };
    let theirs = open(&mut first);
    first.ok("handoff_claim_task", json!({ "task_id": "t1" }));
    let mine = open(&mut second);

    second.ok(
        "handoff_merge_sessions",
        json!({ "source_session_ids": [theirs, mine], "target_session_id": mine,
                "force_other_owner": true, "reason": "the other window is gone" }),
    );

    let lock = task(&p, "t1").1.lock.unwrap();
    assert_eq!(lock.agent_id, "agent-b");
    assert_eq!(lock.session_id, mine);
    assert_eq!(claimed_by(&p, "agent-a"), Vec::<String>::new());
    assert_eq!(claimed_by(&p, "agent-b"), ["t1"]);
    second.ok("handoff_release_task", json!({ "task_id": "t1" }));
}

/// A short id that fits several open sessions names none of them, and the first
/// part of a closed session's id is as closed as the whole id.
#[test]
fn a_short_session_id_that_names_no_single_open_session_is_warned_about() {
    let claim = |p: &mut Project, given: &str, code: &str| {
        let claimed = p.server.call(
            "handoff_claim_task",
            json!({ "task_id": "t1", "session_id": given }),
        );
        assert_eq!(claimed["lock"]["session_id"], "unknown", "{claimed}");
        let warning = claimed["warnings"][0]["message"]
            .as_str()
            .unwrap_or_default();
        assert!(warning.contains(code), "{claimed}");
        warning.to_string()
    };

    let mut p = Project::new("todo");
    let first = p.open_session();
    let dir = p.sandbox.handoff().join("sessions");
    let file = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|f| f.to_string_lossy().ends_with(".active.json"))
        .unwrap();
    let twin = "s-20200101-000000-000001";
    let copy = std::fs::read_to_string(&file)
        .unwrap()
        .replace(&first, twin);
    std::fs::write(dir.join("20200101-000000-twin.active.json"), copy).unwrap();
    let warning = claim(&mut p, "s-20", "ROADMAP_SESSION_AMBIGUOUS");
    assert!(
        warning.contains(&first) && warning.contains(twin),
        "{warning}"
    );

    let mut p = Project::new("todo");
    let closed = p.open_session();
    p.server
        .ok("handoff_save_context", json!({ "summary": "over" }));
    claim(&mut p, &closed[..closed.len() - 2], "CLAIM_SESSION_CLOSED");
}
