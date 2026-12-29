//! Review Board auto-sync (FR-RB-001, FR-RB-002) through the real
//! `handoff-mcp` binary over stdio JSON-RPC: `handoff_update_task` moving a
//! task into `review` adds a board item, moving it out resolves it.

use crate::support::images::put_png;
use crate::support::onboarding_e2e as support;

use serde_json::json;
use support::{Sandbox, Server};

fn project() -> (Sandbox, Server) {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    server.ok(
        "handoff_update_config",
        json!({ "updates": { "settings.require_estimate_hours": false } }),
    );
    (sandbox, server)
}

fn task(server: &mut Server, patch: serde_json::Value) -> String {
    server.ok(
        "handoff_update_task",
        json!({ "task": patch, "force": true }),
    )
}

fn board(sandbox: &Sandbox) -> String {
    std::fs::read_to_string(sandbox.handoff().join("review_board.md")).unwrap_or_default()
}

fn decisions(sandbox: &Sandbox) -> String {
    std::fs::read_to_string(sandbox.handoff().join("review_board_decisions.md")).unwrap_or_default()
}

fn create_task(server: &mut Server) {
    task(
        server,
        json!({
            "id": "t1",
            "title": "Ship the thing",
            "status": "in_progress",
            "done_criteria": [
                { "item": "first check", "checked": false },
                { "item": "second check", "checked": false },
                { "item": "already verified", "checked": true },
            ],
        }),
    );
}

#[test]
fn review_creates_the_board_with_one_item_carrying_task_id_and_criteria() {
    let (sandbox, mut server) = project();
    create_task(&mut server);
    assert!(!sandbox.handoff().join("review_board.md").exists());

    let reply = task(&mut server, json!({ "id": "t1", "status": "review" }));
    assert!(
        !reply.contains("review_board"),
        "success is silent: {reply}"
    );

    let text = board(&sandbox);
    assert!(text.contains("## Task Review"), "{text}");
    assert!(
        text.contains("### Ship the thing <!-- rb-id: R-001 -->"),
        "{text}"
    );
    assert!(text.contains("- task_id: t1"));
    assert!(text.contains("- [ ] first check") && text.contains("- [ ] second check"));
    assert!(text.contains("- [x] already verified"), "{text}");

    // The tools the user and the VSCode extension use see the same item.
    let list = server.call("handoff_review_list", json!({}));
    assert_eq!(list["items"][0]["id"], "R-001", "{list}");
    assert_eq!(list["items"][0]["category"], "Task Review", "{list}");
}

#[test]
fn repeated_review_updates_never_duplicate_the_item() {
    let (sandbox, mut server) = project();
    create_task(&mut server);
    task(&mut server, json!({ "id": "t1", "status": "review" }));
    task(&mut server, json!({ "id": "t1", "status": "review" }));
    task(
        &mut server,
        json!({ "id": "t1", "title": "Renamed", "status": "review" }),
    );
    assert_eq!(board(&sandbox).matches("task_id: t1").count(), 1);
}

#[test]
fn review_to_done_resolves_as_approved() {
    let (sandbox, mut server) = project();
    create_task(&mut server);
    task(&mut server, json!({ "id": "t1", "status": "review" }));
    let all_checked = json!([
        { "item": "first check", "checked": true },
        { "item": "second check", "checked": true },
    ]);
    let reply = task(
        &mut server,
        json!({ "id": "t1", "status": "done", "done_criteria": all_checked }),
    );
    assert!(
        !reply.contains("review_board"),
        "success is silent: {reply}"
    );
    assert!(!board(&sandbox).contains("task_id: t1"));
    let dec = decisions(&sandbox);
    assert!(
        dec.contains("original_id: R-001") && dec.contains("resolution: approved"),
        "{dec}"
    );
}

#[test]
fn review_back_to_in_progress_resolves_as_rework_and_a_new_review_adds_a_new_item() {
    let (sandbox, mut server) = project();
    create_task(&mut server);
    task(&mut server, json!({ "id": "t1", "status": "review" }));
    task(&mut server, json!({ "id": "t1", "status": "in_progress" }));
    assert!(decisions(&sandbox).contains("resolution: rework"));
    assert!(!board(&sandbox).contains("task_id: t1"));

    task(&mut server, json!({ "id": "t1", "status": "review" }));
    assert!(board(&sandbox).contains("### Ship the thing <!-- rb-id: R-002 -->"));
}

#[test]
fn a_manual_resolve_is_kept_when_the_task_leaves_review() {
    let (sandbox, mut server) = project();
    create_task(&mut server);
    task(&mut server, json!({ "id": "t1", "status": "review" }));
    server.ok(
        "handoff_review_resolve",
        json!({ "id": "R-001", "decision": "Manual verdict: looks fine" }),
    );
    let before = decisions(&sandbox);
    let reply = task(&mut server, json!({ "id": "t1", "status": "in_progress" }));
    assert!(!reply.contains("review_board"), "{reply}");
    assert_eq!(decisions(&sandbox), before);
    assert!(!before.contains("resolution: rework"));
}

fn item_body(text: &str) -> &str {
    text.split("- task_id: t1").nth(1).unwrap_or_default()
}

#[test]
fn review_item_body_is_rich_with_notes_criteria_requirements_and_files() {
    let (sandbox, mut server) = project();
    server.ok(
        "handoff_doc_save",
        json!({
            "slug": "reqs-rich",
            "title": "Requirements",
            "layer": "requirement",
            "body": "# Requirements\n\n### REQ-900 Something important\n\nBody.\n",
        }),
    );
    let notes: Vec<String> = (1..=25).map(|n| format!("note line {n}")).collect();
    task(
        &mut server,
        json!({
            "id": "t1",
            "title": "Ship the thing",
            "status": "in_progress",
            "notes": notes.join("\n"),
            "scope_paths": ["src/a.rs", "tests/b.rs"],
            "requirement_ids": ["REQ-900"],
            "done_criteria": [
                { "item": "first check", "checked": false },
                { "item": "already verified", "checked": true },
            ],
        }),
    );
    task(&mut server, json!({ "id": "t1", "status": "review" }));

    let text = board(&sandbox);
    let body = item_body(&text);
    assert!(body.contains("Task t1: Ship the thing"), "{text}");
    assert!(body.contains("> note line 1\n"), "{text}");
    assert!(body.contains("> note line 20\n"), "{text}");
    assert!(!body.contains("note line 21"), "truncated: {text}");
    assert!(body.contains("> ..."), "{text}");
    assert!(body.contains("- [ ] first check"), "{text}");
    assert!(body.contains("- [x] already verified"), "{text}");
    assert!(body.contains("- REQ-900: Something important"), "{text}");
    assert!(
        body.contains("- `src/a.rs`") && body.contains("- `tests/b.rs`"),
        "{text}"
    );
    assert!(
        !text.contains("moved to review"),
        "the old one-line body must be gone: {text}"
    );

    // The tools the user and the extension use still parse the board.
    let list = server.call("handoff_review_list", json!({}));
    assert_eq!(list["items"][0]["title"], "Ship the thing", "{list}");
}

#[test]
fn a_task_with_nothing_but_a_title_still_gets_a_multi_line_body() {
    let (sandbox, mut server) = project();
    task(
        &mut server,
        json!({ "id": "t1", "title": "Bare", "status": "in_progress" }),
    );
    task(&mut server, json!({ "id": "t1", "status": "review" }));
    let text = board(&sandbox);
    let body = item_body(&text);
    assert!(body.contains("Task t1: Bare"), "{text}");
    assert!(body.contains("**Done criteria**"), "{text}");
    assert!(!text.contains("moved to review"), "{text}");
}

#[test]
fn requirement_links_applied_by_the_review_call_itself_are_listed() {
    let (sandbox, mut server) = project();
    server.ok(
        "handoff_doc_save",
        json!({
            "slug": "reqs-same-call",
            "title": "Requirements",
            "layer": "requirement",
            "body": "# Requirements\n\n### REQ-901 Linked in the same call\n\nBody.\n",
        }),
    );
    task(
        &mut server,
        json!({ "id": "t1", "title": "Bare", "status": "in_progress" }),
    );
    task(
        &mut server,
        json!({ "id": "t1", "status": "review", "requirement_ids": ["REQ-901"] }),
    );
    let text = board(&sandbox);
    assert!(
        item_body(&text).contains("- REQ-901: Linked in the same call"),
        "{text}"
    );
}

#[test]
fn vrt_evidence_of_a_linked_requirement_sets_the_expected_and_actual_images() {
    let (sandbox, mut server) = project();
    server.ok(
        "handoff_doc_save",
        json!({
            "slug": "reqs-vrt",
            "title": "Requirements",
            "layer": "requirement",
            "body": "# Requirements\n\n### REQ-902 Looks right\n\nBody.\n",
        }),
    );
    task(
        &mut server,
        json!({
            "id": "t1",
            "title": "Visual",
            "status": "in_progress",
            "requirement_ids": ["REQ-902"],
        }),
    );
    let created = server.call(
        "handoff_trace_test_run",
        json!({ "action": "create", "scope": { "items": ["REQ-902"] } }),
    );
    let run = created["test_run_id"].as_str().expect("test_run_id");
    server.ok(
        "handoff_trace_test_run",
        json!({
            "action": "record_check",
            "test_run_id": run,
            "item_id": "REQ-902",
            "result": "pass",
            "evidence": [{
                "path": "vrt/actual.png",
                "type": "vrt-actual",
                "vrt": {
                    "baseline_path": "vrt/golden.png",
                    "actual_path": "vrt/actual.png",
                    "diff_path": "vrt/diff.png",
                    "similarity_pct": 99.5,
                    "threshold": 98
                }
            }],
        }),
    );
    // The evidence names its images from the project directory; the diff was
    // never written.
    let project = sandbox.handoff().parent().unwrap().to_path_buf();
    put_png(&project, "vrt/golden.png");
    put_png(&project, "vrt/actual.png");
    let reply = task(&mut server, json!({ "id": "t1", "status": "review" }));
    assert!(
        reply.contains("Warning: review board:") && reply.contains("vrt/diff.png"),
        "{reply}"
    );
    let shown = server.call("handoff_get_task", json!({ "task_id": "t1" }));
    assert_eq!(shown["status"], "review", "{shown}");

    // A later run replaces the pictures; the item keeps the ones under review.
    let golden = std::fs::read(project.join("vrt/golden.png")).unwrap();
    std::fs::remove_dir_all(project.join("vrt")).unwrap();
    let list = server.call("handoff_review_list", json!({}));
    let item = &list["items"][0];
    let stored = |key: &str| {
        let path = item[key]
            .as_str()
            .unwrap_or_else(|| panic!("{key}: {item}"));
        std::fs::read(sandbox.handoff().join(path)).unwrap()
    };
    assert_eq!(stored("expected_image"), golden);
    assert_ne!(stored("actual_image"), golden);
    assert!(item["diff_image"].is_null(), "{item}");
    assert_eq!(item["similarity_pct"], 99.5);
}

#[test]
fn pre_checked_task_criteria_are_never_archived_as_user_choices() {
    let (sandbox, mut server) = project();
    create_task(&mut server);
    task(&mut server, json!({ "id": "t1", "status": "review" }));
    assert!(board(&sandbox).contains("- [x] already verified"));

    let all_checked = json!([
        { "item": "first check", "checked": true },
        { "item": "second check", "checked": true },
        { "item": "already verified", "checked": true },
    ]);
    task(
        &mut server,
        json!({ "id": "t1", "status": "done", "done_criteria": all_checked }),
    );
    let archive = decisions(&sandbox);
    assert!(archive.contains("task_id: t1"), "{archive}");
    assert!(!archive.contains("Selected choices"), "{archive}");
    assert!(!archive.contains("already verified"), "{archive}");
}

/// The CLI's `task bulk-update` follows the board like `task update`.
#[test]
fn a_bulk_update_adds_and_resolves_board_items() {
    let (sandbox, mut server) = project();
    create_task(&mut server);
    let bulk = |status: &str| {
        let updates = json!([{ "task_id": "t1", "status": status }]).to_string();
        let out = sandbox.cli(&["task", "bulk-update", "--updates", &updates]);
        assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
        out.json()
    };

    let reply = bulk("review");
    assert_eq!(reply["applied"], 1, "{reply}");
    assert!(board(&sandbox).contains("- task_id: t1"), "{reply}");

    let reply = bulk("in_progress");
    assert_eq!(reply["applied"], 1, "{reply}");
    assert!(!board(&sandbox).contains("- task_id: t1"));
    assert!(decisions(&sandbox).contains("resolution: rework"));
}

/// SPEC-RBFIX-001 (R-036): how a task got into `review` makes no difference.
/// A task created straight there is filed like one that was moved, except when
/// it only waits to be merged.
#[test]
fn a_task_created_in_review_gets_a_board_item() {
    let (sandbox, mut server) = project();
    server.ok(
        "handoff_doc_save",
        json!({
            "slug": "reqs-created",
            "title": "Requirements",
            "layer": "requirement",
            "body": "# Requirements\n\n### REQ-902 Linked at creation\n\nBody.\n",
        }),
    );
    // With an id the caller chose, then with one the server assigns.
    task(
        &mut server,
        json!({
            "id": "t1",
            "title": "Chosen id",
            "status": "review",
            "requirement_ids": ["REQ-902"],
            "done_criteria": [{ "item": "look at it", "checked": false }],
        }),
    );
    task(
        &mut server,
        json!({ "title": "Assigned id", "status": "review" }),
    );
    task(
        &mut server,
        json!({ "id": "t3", "title": "Merge wait", "status": "review",
                "labels": ["awaiting-merge"] }),
    );
    task(
        &mut server,
        json!({ "id": "t4", "title": "Not yet", "status": "todo" }),
    );

    let text = board(&sandbox);
    assert_eq!(text.matches("- task_id: ").count(), 2, "{text}");
    assert!(text.contains("### Chosen id"), "{text}");
    assert!(text.contains("### Assigned id"), "{text}");
    assert!(text.contains("- [ ] look at it"), "{text}");
    assert!(text.contains("- REQ-902: Linked at creation"), "{text}");

    // Its item follows the later changes like any other.
    task(
        &mut server,
        json!({ "id": "t1", "status": "done",
                              "done_criteria": [{ "item": "look at it", "checked": true }] }),
    );
    assert!(!board(&sandbox).contains("- task_id: t1\n"));
    assert!(decisions(&sandbox).contains("resolution: approved"));
}

#[test]
fn an_imported_task_in_review_gets_a_board_item() {
    let (sandbox, mut server) = project();
    let reply = server.ok(
        "handoff_import_context",
        json!({
            "source": { "description": "review import" },
            "tasks": [
                { "title": "Imported review", "status": "review",
                  "done_criteria": [{ "item": "check the import", "checked": false }] },
                { "title": "Imported parent", "status": "in_progress", "children": [
                    { "title": "Imported child", "status": "review" },
                    { "title": "Imported merge wait", "status": "review",
                      "labels": ["awaiting-merge"] },
                ] },
                { "title": "Imported todo", "status": "todo" },
            ],
        }),
    );
    assert!(
        !reply.contains("review board"),
        "success is silent: {reply}"
    );

    let text = board(&sandbox);
    assert_eq!(text.matches("- task_id: ").count(), 2, "{text}");
    assert!(text.contains("### Imported review"), "{text}");
    assert!(text.contains("### Imported child"), "{text}");
    assert!(text.contains("- [ ] check the import"), "{text}");
}

/// A board that cannot be written does not undo the creation.
#[test]
fn a_board_failure_on_creation_is_a_warning() {
    let (sandbox, mut server) = project();
    std::fs::create_dir(sandbox.handoff().join("review_board.md")).expect("blocker");
    let reply = task(
        &mut server,
        json!({ "id": "t1", "title": "Made anyway", "status": "review" }),
    );
    assert!(
        reply.contains("Warning: review board auto-sync failed"),
        "{reply}"
    );
    let reply = server.ok(
        "handoff_import_context",
        json!({
            "source": { "description": "review import" },
            "tasks": [{ "title": "Imported anyway", "status": "review" }],
        }),
    );
    assert!(
        reply.contains("Warning: review board auto-sync failed"),
        "{reply}"
    );
    assert!(reply.contains("Tasks created: 1"), "{reply}");
}

/// A plan item says when the work is done, not what it has to meet.
#[test]
fn plan_items_are_not_listed_as_requirements() {
    let (sandbox, mut server) = project();
    for (slug, doc_type, id) in [("reqs", "spec", "REQ-903"), ("plan", "plan", "PL-903")] {
        server.ok(
            "handoff_doc_save",
            json!({ "slug": slug, "title": slug, "doc_type": doc_type, "layer": "requirement",
                "body": format!("# D\n\n## {id} About {slug}\n- order: 1\n") }),
        );
    }
    task(
        &mut server,
        json!({ "id": "t1", "title": "T", "status": "in_progress",
            "requirement_ids": ["REQ-903"], "plan_items": ["PL-903"] }),
    );
    task(&mut server, json!({ "id": "t1", "status": "review" }));
    let text = board(&sandbox);
    assert!(text.contains("- REQ-903: About reqs"), "{text}");
    assert!(!text.contains("PL-903"), "{text}");
}
