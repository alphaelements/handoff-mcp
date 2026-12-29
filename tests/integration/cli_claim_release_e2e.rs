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
    p.refused(&args, "'revert_status' must be one of todo, ");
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

    let error = server.err(
        "handoff_claim_task",
        json!({ "task_id": "t1", "agent_id": "spoofed" }),
    );
    assert!(error.contains("unknown argument(s): agent_id"), "{error}");
    server.ok("handoff_claim_task", json!({ "task_id": "t1" }));
    assert_eq!(p.lock()["agent_id"], "server-1");

    p.ok(&["task", "reclaim", "--task-id", "t1"]);
    p.ok(&claim("A"));
    let error = server.err("handoff_release_task", json!({ "task_id": "t1" }));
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

// -- releasing a task nobody holds --

const NOT_LOCKED: &str = "is not locked";

#[test]
fn releasing_a_finished_task_whose_claim_is_gone_is_refused() {
    let mut p = Project::new();
    p.ok(&claim("A"));
    p.ok(&["task", "update", "--id", "t1", "--status", "done"]);
    assert!(p.lock().is_null(), "done drops the claim: {}", p.lock());
    let completed_at = p.task()["completed_at"].clone();
    assert!(completed_at.is_string(), "{completed_at}");

    p.refused(&release("A"), NOT_LOCKED);

    assert_eq!(p.status(), "done");
    assert_eq!(p.task()["completed_at"], completed_at);
    assert_eq!(p.stage(), "implemented");
}

#[test]
fn releasing_a_task_that_was_never_claimed_is_refused_for_any_id_and_over_mcp() {
    let mut p = Project::new();
    p.ok(&["task", "update", "--id", "t1", "--status", "blocked"]);

    p.refused(&release("A"), NOT_LOCKED);
    let before = p.state();
    let error = p
        .server
        .err("handoff_release_task", json!({ "task_id": "t1" }));

    assert!(error.contains(NOT_LOCKED), "{error}");
    // What may have happened, and how to change the status without a claim.
    assert!(error.contains("expired"), "{error}");
    assert!(error.contains("handoff_update_task"), "{error}");
    assert_eq!(p.state(), before);
}

#[test]
fn the_owner_of_a_lapsed_lease_has_nothing_left_to_release() {
    let p = Project::new();
    let mut args = claim("A").to_vec();
    args.extend(["--lease-ttl", "0"]);
    p.ok(&args);

    let out = p.cli(&release("A"));

    assert_eq!(out.code, 1, "{}{}", out.stdout, out.stderr);
    assert!(out.stdout.contains(NOT_LOCKED), "{}", out.stdout);
    assert!(p.events("task.released").is_empty());
}

// -- the owner's lease is renewed from the command line --

/// Moves the stored lease expiry to `seconds` from now, so that a renewal is
/// visible without waiting.
fn expire_in(p: &Project, seconds: i64) -> String {
    let dir = p.sandbox.handoff().join("tasks");
    let (path, bytes) = snapshot(&dir)
        .into_iter()
        .find(|(path, _)| {
            path.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("_task."))
        })
        .expect("a task file");
    let mut task: Value = serde_json::from_slice(&bytes).expect("task json");
    let expiry = (chrono::Utc::now() + chrono::Duration::seconds(seconds)).to_rfc3339();
    task["lock"]["lease_expires_at"] = json!(expiry);
    std::fs::write(path, serde_json::to_vec_pretty(&task).unwrap()).unwrap();
    expiry
}

fn seconds_left(p: &Project) -> i64 {
    let lock = p.lock();
    let expiry = lock["lease_expires_at"].as_str().expect("lease expiry");
    (chrono::DateTime::parse_from_rfc3339(expiry)
        .expect("RFC 3339")
        .with_timezone(&chrono::Utc)
        - chrono::Utc::now())
    .num_seconds()
}

const NOTE: [&str; 6] = ["task", "update", "--id", "t1", "--notes", "working"];

#[test]
fn an_update_by_the_owner_renews_the_lease() {
    let p = Project::new();
    p.ok(&claim("A"));
    expire_in(&p, 600);

    let mut args = NOTE.to_vec();
    args.extend(["--agent-id", " A "]);
    let message = p.ok(&args);

    assert!(!message.contains("Advisory"), "{message}");
    // The claim's own 30-minute lease, counted again from the update.
    assert!(seconds_left(&p) > 1200, "{}", p.lock());
}

#[test]
fn an_update_by_another_agent_warns_and_renews_nothing() {
    let p = Project::new();
    p.ok(&claim("A"));
    let expiry = expire_in(&p, 600);

    let mut args = NOTE.to_vec();
    args.extend(["--agent-id", "B"]);
    let message = p.ok(&args);

    assert!(
        message.contains("Advisory: Task t1 is claimed by agent A"),
        "{message}"
    );
    assert_eq!(p.lock()["lease_expires_at"], expiry.as_str());
}

#[test]
fn an_update_without_an_agent_id_leaves_the_lease_alone() {
    let p = Project::new();
    p.ok(&claim("A"));
    let expiry = expire_in(&p, 600);

    let message = p.ok(&NOTE);

    assert!(!message.contains("Advisory"), "{message}");
    assert_eq!(p.lock()["lease_expires_at"], expiry.as_str());
}

#[test]
fn an_update_with_a_blank_or_reserved_agent_id_is_refused() {
    let p = Project::new();
    p.ok(&claim("A"));

    for (agent, needle) in [
        ("", "--agent-id"),
        ("  ", "--agent-id"),
        ("unknown", "reserved"),
    ] {
        let mut args = NOTE.to_vec();
        args.extend(["--agent-id", agent]);
        p.refused(&args, needle);
    }
    let mut args = NOTE.to_vec();
    args.push("--agent-id");
    p.refused(&args, "--agent-id");
}

#[test]
fn an_mcp_update_takes_no_identity_from_its_arguments() {
    let mut p = Project::new();
    p.ok(&claim("A"));
    let expiry = expire_in(&p, 600);

    for arguments in [
        json!({ "agent_id": "A", "task": { "id": "t1", "notes": "n" } }),
        json!({ "task": { "id": "t1", "notes": "n", "agent_id": "A" } }),
    ] {
        let error = p.server.err("handoff_update_task", arguments);
        assert!(error.contains("agent_id"), "{error}");
    }
    let message = p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "notes": "n" } }),
    );

    assert_eq!(p.lock()["lease_expires_at"], expiry.as_str(), "{message}");
}

// -- release into review / done passes the guards of an update --

/// `FR-1` as in [`Project::new`], with an acceptance item nobody has run, and
/// three in-progress tasks claimed by `A`: `orphan` (no requirement link),
/// `linked` (implements `FR-1`) and `bare` (no estimate).
fn guarded_project(config: &str) -> Project {
    let mut p = Project::new();
    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "at", "title": "Acceptance", "layer": "acceptance",
                "body": "# Acceptance\n\n### AT-1 Confirms it\n\n- verifies: FR-1\n- method: manual\n\nBody.\n" }),
    );
    for (id, links, schedule) in [
        ("orphan", json!([]), json!({ "estimate_hours": 1.0 })),
        ("linked", json!(["FR-1"]), json!({ "estimate_hours": 1.0 })),
        ("bare", json!(["FR-1"]), json!({})),
    ] {
        p.server.ok(
            "handoff_update_task",
            json!({ "task": { "id": id, "title": id, "status": "todo",
                              "requirement_ids": links, "schedule": schedule } }),
        );
        p.ok(&["task", "claim", "--task-id", id, "--agent-id", "A"]);
    }
    p.sandbox.append_config(config);
    p
}

fn release_to<'a>(task: &'a str, status: &'a str) -> [&'a str; 8] {
    [
        "task",
        "release",
        "--task-id",
        task,
        "--agent-id",
        "A",
        "--revert-status",
        status,
    ]
}

fn update_to<'a>(task: &'a str, status: &'a str) -> [&'a str; 6] {
    ["task", "update", "--id", task, "--status", status]
}

fn task_of(p: &mut Project, id: &str) -> Value {
    p.server.call("handoff_get_task", json!({ "task_id": id }))
}

#[test]
fn a_blocking_orphan_guard_stops_a_release_into_review_or_done() {
    let p = guarded_project("[trace]\norphan_guard = \"block\"\n");

    for status in ["review", "done"] {
        p.refused(&update_to("orphan", status), "orphan_guard");
        p.refused(&release_to("orphan", status), "orphan_guard");
    }
}

#[test]
fn a_warning_orphan_guard_releases_and_says_so() {
    let mut p = guarded_project("[trace]\norphan_guard = \"warn\"\n");

    let message = p.ok(&release_to("orphan", "done"));

    assert!(message.contains("ORPHAN_TASK"), "{message}");
    assert_eq!(task_of(&mut p, "orphan")["status"], "done");
}

#[test]
fn a_blocking_done_guard_stops_a_release_over_the_cli_and_mcp() {
    let p = guarded_project("[trace]\ndone_guard = \"block\"\norphan_guard = \"off\"\n");

    for status in ["review", "done"] {
        p.refused(&update_to("linked", status), "done_guard: task linked");
        p.refused(&release_to("linked", status), "done_guard: task linked");
    }
}

#[test]
fn a_blocked_release_over_mcp_changes_nothing() {
    let mut p = guarded_project("[trace]\ndone_guard = \"block\"\norphan_guard = \"off\"\n");
    p.ok(&["task", "reclaim", "--task-id", "linked"]);
    p.server
        .ok("handoff_claim_task", json!({ "task_id": "linked" }));
    let before = p.state();

    let error = p.server.err(
        "handoff_release_task",
        json!({ "task_id": "linked", "revert_status": "done" }),
    );

    assert!(error.contains("done_guard: task linked"), "{error}");
    assert_eq!(p.state(), before);
}

#[test]
fn a_warning_done_guard_releases_and_lists_the_blockers() {
    for status in ["review", "done"] {
        let p = guarded_project("[trace]\norphan_guard = \"off\"\n");

        let message = p.ok(&release_to("linked", status));

        assert!(message.contains("released successfully"), "{message}");
        assert!(message.contains("done_guard: task linked"), "{message}");
    }
}

#[test]
fn a_release_into_done_records_the_completion_time() {
    let mut p = guarded_project("");

    p.ok(&release_to("linked", "review"));
    p.ok(&release_to("orphan", "done"));

    assert!(task_of(&mut p, "linked")["completed_at"].is_null());
    let done = task_of(&mut p, "orphan");
    assert_eq!(done["completed_at"], done["updated_at"], "{done}");
}

#[test]
fn a_release_into_review_or_done_needs_an_estimate() {
    let p = guarded_project("");

    for status in ["review", "done"] {
        p.refused(&release_to("bare", status), "requires an effort estimate");
    }
    // Giving the task back needs none.
    p.ok(&release_to("bare", "todo"));
}

#[test]
fn a_release_into_done_needs_checked_criteria_and_finished_children() {
    let mut p = Project::new();
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "done_criteria": [{ "item": "it works" }] } }),
    );
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "p", "title": "p" } }),
    );
    p.server.ok(
        "handoff_update_task",
        json!({ "parent_id": "p", "task": { "id": "p.1", "title": "child" } }),
    );
    p.ok(&claim("A"));
    p.ok(&["task", "claim", "--task-id", "p", "--agent-id", "A"]);

    p.refused(
        &release("A")
            .iter()
            .copied()
            .chain(["--revert-status", "done"])
            .collect::<Vec<_>>(),
        "is not checked",
    );
    p.refused(&release_to("p", "done"), "p.1");
    p.refused(&release_to("p", "skipped"), "p.1");
    assert!(p.events("task.released").is_empty());
}

/// The claim is dropped by the same update that finishes the task, so a
/// rejected update must not report the claim as released.
#[test]
fn an_update_to_done_that_is_rejected_records_no_release() {
    let p = guarded_project("");

    p.refused(&update_to("bare", "done"), "requires an effort estimate");
}

// -- what follows a status change is the same after a release as after an update --

fn review_board(p: &Project) -> String {
    std::fs::read_to_string(p.sandbox.handoff().join("review_board.md")).unwrap_or_default()
}

#[test]
fn a_release_into_review_or_done_is_followed_up_like_an_update() {
    for status in ["review", "done"] {
        let p = guarded_project("[trace]\norphan_guard = \"off\"\ndone_guard = \"off\"\n");

        let message = p.ok(&release_to("linked", status));

        assert!(message.contains("schedule_stale: true"), "{message}");
        let changed = p.events("task.status_changed");
        let changed = changed.last().expect("no task.status_changed");
        assert_eq!(changed["task_id"], "linked", "{changed}");
        assert_eq!(changed["agent_id"], "A", "{changed}");
        let detail: Value = serde_json::from_str(changed["detail"].as_str().unwrap()).unwrap();
        assert_eq!(detail, json!({ "from": "in_progress", "to": status }));
        assert_eq!(review_board(&p).contains("linked"), status == "review");
    }
}

#[test]
fn a_release_out_of_review_takes_the_item_off_the_review_board() {
    let p = guarded_project("[trace]\norphan_guard = \"off\"\ndone_guard = \"off\"\n");
    p.ok(&update_to("linked", "review"));
    assert!(review_board(&p).contains("linked"), "{}", review_board(&p));
    // Entering review ended the claim; this one is made to take it out again.
    p.ok(&["task", "claim", "--task-id", "linked", "--agent-id", "A"]);

    p.ok(&release_to("linked", "todo"));

    assert!(!review_board(&p).contains("linked"), "{}", review_board(&p));
}

#[test]
fn a_release_into_done_reports_the_plan_that_needs_an_update() {
    let mut p = Project::new();
    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "plan", "title": "Plan", "doc_type": "plan", "layer": "basic_spec",
                "body": "# Plan\n\n### SPEC-1 Item\n\nBody.\n" }),
    );
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "planned", "title": "planned", "status": "todo",
                          "requirement_ids": ["SPEC-1"],
                          "schedule": { "estimate_hours": 1.0 } } }),
    );
    p.ok(&["task", "claim", "--task-id", "planned", "--agent-id", "A"]);

    let message = p.ok(&release_to("planned", "done"));

    assert!(message.contains("plan_update_needed: "), "{message}");
}
