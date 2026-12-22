//! Real-binary E2E for FR-V0512-016: `task claim` / `release` / `reclaim` from
//! the CLI, where every call is its own process and the identity is passed
//! with `--agent-id`.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot, CliOutput, Sandbox, Server};

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    /// A requirement `FR-1` implemented by the todo task `t1`.
    fn new() -> Self {
        let sandbox = Sandbox::initialized("");
        let mut server = sandbox.server();
        server.ok(
            "handoff_doc_save",
            json!({ "slug": "reqs", "title": "Reqs", "layer": "requirement",
                    "body": "# Reqs\n\n### FR-1 Item\n\nBody.\n" }),
        );
        server.ok(
            "handoff_update_task",
            json!({ "task": { "id": "t1", "title": "t1", "status": "todo",
                              "requirement_ids": ["FR-1"],
                              "schedule": { "estimate_hours": 1.0 } } }),
        );
        Self { sandbox, server }
    }

    fn cli(&self, args: &[&str]) -> CliOutput {
        self.sandbox.cli(args)
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.cli(args);
        assert_eq!(out.code, 0, "{args:?}: {}{}", out.stdout, out.stderr);
        out.stdout
    }

    /// The call fails with a message holding `needle`, and no task or document
    /// file changes.
    fn refused(&self, args: &[&str], needle: &str) {
        let before = self.state();
        let out = self.cli(args);
        assert_eq!(out.code, 1, "{args:?}: {}{}", out.stdout, out.stderr);
        let error = out.json()["error"].as_str().unwrap_or_default().to_string();
        assert!(error.contains(needle), "{args:?}: {error}");
        assert_eq!(self.state(), before, "{args:?} changed something");
    }

    /// Everything a claim operation may write: tasks, documents and events.
    fn state(&self) -> impl PartialEq + std::fmt::Debug {
        let handoff = self.sandbox.handoff();
        let mut tasks = snapshot(&handoff.join("tasks"));
        // The empty flock handle a refused claim may leave behind.
        tasks.retain(|(path, _)| path.file_name().is_some_and(|n| n != ".lock"));
        (
            tasks,
            snapshot(&handoff.join("docs")),
            std::fs::read_to_string(handoff.join("events.jsonl")).unwrap_or_default(),
        )
    }

    fn task(&mut self) -> Value {
        self.server
            .call("handoff_get_task", json!({ "task_id": "t1" }))
    }

    fn status(&mut self) -> String {
        self.task()["status"].as_str().expect("status").to_string()
    }

    /// The lock as stored in the task file (`Null` when there is none).
    fn lock(&self) -> Value {
        let tasks = self.sandbox.handoff().join("tasks");
        let (_, bytes) = snapshot(&tasks)
            .into_iter()
            .find(|(path, _)| {
                path.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("_task."))
            })
            .expect("a task file");
        serde_json::from_slice::<Value>(&bytes).expect("task json")["lock"].clone()
    }

    fn stage(&mut self) -> String {
        let status = self.server.call(
            "handoff_doc_verify_status",
            json!({ "doc_id": "reqs", "include_items": true }),
        );
        status["items"]
            .as_array()
            .expect("items")
            .iter()
            .flat_map(|i| i["sub_items"].as_array().expect("sub_items"))
            .next()
            .unwrap_or_else(|| panic!("no sub item in {status}"))["dev_stage"]
            .as_str()
            .unwrap_or("not_started")
            .to_string()
    }

    fn events(&self, event: &str) -> Vec<Value> {
        std::fs::read_to_string(self.sandbox.handoff().join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).expect("event"))
            .filter(|e| e["event"] == event)
            .collect()
    }
}

fn claim(agent: &str) -> [&str; 6] {
    ["task", "claim", "--task-id", "t1", "--agent-id", agent]
}

fn release(agent: &str) -> [&str; 6] {
    ["task", "release", "--task-id", "t1", "--agent-id", agent]
}

// -- AC1 / AC2 / AC5: claim and release by separate processes --

#[test]
fn claim_takes_the_task_for_the_given_agent() {
    let mut p = Project::new();

    let response: Value = serde_json::from_str(&p.ok(&claim("A"))).expect("claim JSON");

    assert_eq!(response["lock"]["agent_id"], "A", "{response}");
    assert_eq!(p.status(), "in_progress");
    assert_eq!(p.lock()["agent_id"], "A");
    assert_eq!(p.stage(), "in_progress");
    let events = p.events("task.claimed");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["agent_id"], "A");
}

#[test]
fn the_same_agent_releases_it_from_another_process() {
    let mut p = Project::new();
    p.ok(&claim("A"));

    let message = p.ok(&release("A"));

    assert!(message.contains("released successfully"), "{message}");
    assert_eq!(p.status(), "todo");
    assert!(p.lock().is_null(), "{}", p.lock());
    assert_eq!(p.stage(), "not_started");
    assert_eq!(p.events("task.released")[0]["agent_id"], "A");
}

#[test]
fn release_can_revert_to_done_and_records_the_reason() {
    let mut p = Project::new();
    p.ok(&claim("A"));

    let mut args = release("A").to_vec();
    args.extend(["--revert-status", "done", "--reason", "--finished"]);
    let message = p.ok(&args);

    assert!(message.contains("Reason: --finished"), "{message}");
    assert_eq!(p.status(), "done");
    assert_eq!(p.stage(), "implemented");
}

// -- AC3: who may release --

#[test]
fn another_agent_or_no_agent_cannot_release() {
    let p = Project::new();
    p.ok(&claim("A"));

    p.refused(&release("B"), "claimed by agent A");
    p.refused(&["task", "release", "--task-id", "t1"], "--agent-id");
}

#[test]
fn claim_without_a_usable_identity_is_refused() {
    let p = Project::new();

    p.refused(&["task", "claim", "--task-id", "t1"], "--agent-id");
    p.refused(
        &["task", "claim", "--task-id", "t1", "--agent-id"],
        "--agent-id",
    );
    p.refused(&claim(""), "--agent-id");
    p.refused(&claim("   "), "--agent-id");
    p.refused(
        &["task", "claim", "--task-id", "t1", "--agent-id="],
        "--agent-id",
    );
    p.refused(&claim("unknown"), "reserved");
    p.refused(&claim(" unknown "), "reserved");
}

#[test]
fn release_and_reclaim_reject_a_blank_or_reserved_identity() {
    let p = Project::new();
    p.ok(&claim("A"));

    for action in ["release", "reclaim"] {
        for (agent, needle) in [("", "--agent-id"), ("unknown", "reserved")] {
            p.refused(
                &["task", action, "--task-id", "t1", "--agent-id", agent],
                needle,
            );
        }
    }
}

#[test]
fn an_identity_that_looks_like_a_literal_stays_text() {
    for agent in ["42", "true", "a,b"] {
        let p = Project::new();
        p.ok(&claim(agent));
        assert_eq!(p.lock()["agent_id"], agent);
        p.ok(&release(agent));
        assert!(p.lock().is_null());
    }
}

// -- conflicts, lease length and expiry --

#[test]
fn a_live_claim_blocks_another_agent_and_an_expired_one_does_not() {
    let mut p = Project::new();
    p.ok(&claim("A"));
    p.refused(&claim("B"), "currently claimed by agent A");

    // A lease of zero seconds is over as soon as it is taken.
    p.ok(&release("A"));
    let mut args = claim("A").to_vec();
    args.extend(["--lease-ttl", "0"]);
    p.ok(&args);
    p.ok(&claim("B"));

    assert_eq!(p.lock()["agent_id"], "B");
    assert_eq!(p.status(), "in_progress");
    assert_eq!(p.events("task.expired").len(), 1);
}

#[test]
fn lease_length_and_session_are_recorded_on_the_lock() {
    let p = Project::new();
    let mut args = claim("A").to_vec();
    args.extend(["--lease-ttl", "90", "--session-id", "s-7"]);

    p.ok(&args);

    assert_eq!(p.lock()["lease_ttl_seconds"], 90);
    assert_eq!(p.lock()["session_id"], "s-7");
}

#[test]
fn a_bad_lease_length_or_revert_status_is_refused() {
    let p = Project::new();
    for ttl in ["abc", "-5", "1.5", ""] {
        let mut args = claim("A").to_vec();
        args.extend(["--lease-ttl", ttl]);
        p.refused(&args, "--lease-ttl");
    }
    let mut args = claim("A").to_vec();
    args.push("--lease-ttl");
    p.refused(&args, "--lease-ttl");
    let mut args = claim("A").to_vec();
    args.extend(["--lease-ttl", "9000000000000000000"]);
    p.refused(&args, "lease_ttl");

    p.ok(&claim("A"));
    let mut args = release("A").to_vec();
    args.extend(["--revert-status", "finished"]);
    p.refused(&args, "Invalid status");
    let mut args = release("A").to_vec();
    args.push("--revert-status");
    p.refused(&args, "--revert-status");
}

// -- AC4 / AC5: reclaim is the MCP reclaim --

/// The task and the requirement after a claim by `A` and a reclaim.
fn after_reclaim(reclaim: impl FnOnce(&mut Project) -> String) -> (String, String, String, Value) {
    let mut p = Project::new();
    p.ok(&claim("A"));
    assert_eq!(p.stage(), "in_progress");
    let message = reclaim(&mut p);
    let (status, stage, lock) = (p.status(), p.stage(), p.lock());
    (message, status, stage, lock)
}

#[test]
fn reclaim_from_the_cli_matches_the_mcp_reclaim() {
    let cli =
        after_reclaim(|p| p.ok(&["task", "reclaim", "--task-id", "t1", "--reason", "crashed"]));
    let mcp = after_reclaim(|p| {
        p.server.ok(
            "handoff_reclaim_task",
            json!({ "task_id": "t1", "reason": "crashed" }),
        )
    });

    assert_eq!(cli.0.trim_end(), mcp.0.trim_end());
    assert_eq!((&cli.1, &cli.2, &cli.3), (&mcp.1, &mcp.2, &mcp.3));
    assert_eq!((cli.1.as_str(), cli.2.as_str()), ("todo", "not_started"));
    assert!(cli.3.is_null(), "{}", cli.3);
}

#[test]
fn reclaim_records_who_asked_when_an_agent_is_given() {
    let p = Project::new();
    p.ok(&claim("A"));

    p.ok(&["task", "reclaim", "--task-id", "t1", "--agent-id", "boss"]);

    assert_eq!(p.events("task.reclaimed")[0]["agent_id"], "boss");
    p.refused(&["task", "reclaim", "--task-id", "t1"], "not locked");
}

// -- the identity over MCP is the server's own --

#[test]
fn an_mcp_caller_cannot_pass_an_identity() {
    let p = Project::new();
    let mut command = p.sandbox.command();
    command.env("CLAUDE_CODE_SESSION_ID", "server-1");
    let mut server = Server::start(command, &p.sandbox.project);

    server.ok(
        "handoff_claim_task",
        json!({ "task_id": "t1", "agent_id": "spoofed" }),
    );
    assert_eq!(p.lock()["agent_id"], "server-1");

    p.ok(&["task", "reclaim", "--task-id", "t1"]);
    p.ok(&claim("A"));
    let error = server.err(
        "handoff_release_task",
        json!({ "task_id": "t1", "agent_id": "A" }),
    );
    assert!(
        error.contains("claimed by agent A, not server-1"),
        "{error}"
    );
    assert_eq!(p.lock()["agent_id"], "A");

    for tool in [
        "handoff_claim_task",
        "handoff_release_task",
        "handoff_reclaim_task",
    ] {
        let schema = server.tool_definition(tool);
        assert!(
            schema["inputSchema"]["properties"]
                .get("agent_id")
                .is_none(),
            "{tool} must not advertise an identity: {schema}"
        );
    }
}

#[test]
fn the_task_help_lists_the_three_actions() {
    let sandbox = Sandbox::empty();
    let help = sandbox.cli(&["task", "--help"]);
    assert_eq!(help.code, 0, "{}", help.stderr);
    for needle in ["claim", "release", "reclaim", "--agent-id"] {
        assert!(help.stdout.contains(needle), "{needle}: {}", help.stdout);
    }
}
