//! FR-RB-003: `handoff_load_context` `review_board` falls back to the count of
//! `review`-status tasks when there is no `review_board.md`, through the real
//! JSON-RPC dispatch.

use serde_json::{json, Value};

fn call(name: &str, arguments: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });
    let out =
        handoff_mcp::mcp::protocol::process_line(&req.to_string()).expect("should return response");
    let resp: Value = serde_json::from_str(&out).expect("response should be valid JSON");
    assert!(
        !resp["result"]["isError"].as_bool().unwrap_or(false) && resp.get("error").is_none(),
        "unexpected error: {resp}"
    );
    resp
}

fn payload(resp: &Value) -> Value {
    serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn project() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_string_lossy().to_string();
    call(
        "handoff_init",
        json!({ "project_dir": path, "project_name": "rbfallback" }),
    );
    (dir, path)
}

fn add_task(path: &str, status: &str) {
    call(
        "handoff_update_task",
        json!({
            "project_dir": path,
            "task": { "title": "t", "status": status, "schedule": { "estimate_hours": 1.0 } }
        }),
    );
}

fn review_board(path: &str) -> Value {
    payload(&call(
        "handoff_load_context",
        json!({ "project_dir": path }),
    ))["review_board"]
        .clone()
}

#[test]
fn no_board_and_review_tasks_returns_the_fallback_count() {
    let (_d, path) = project();
    add_task(&path, "review");
    add_task(&path, "review");
    add_task(&path, "todo");
    // As a project from before the board was kept: creating the tasks filed
    // their items.
    std::fs::remove_file(std::path::Path::new(&path).join(".handoff/review_board.md"))
        .expect("filed on creation");
    let rb = review_board(&path);
    assert_eq!(rb["pending_review_tasks_count"], 2);
    assert_eq!(rb["source"], "task_fallback");
    assert!(rb["note"].as_str().unwrap().contains("review_board.md"));
}

#[test]
fn existing_board_keeps_the_normal_summary() {
    let (_d, path) = project();
    add_task(&path, "review");
    std::fs::write(
        std::path::Path::new(&path).join(".handoff/review_board.md"),
        "### A <!-- rb-id: R-001 -->\n- [ ] 確認済み\nメモ:\n",
    )
    .unwrap();
    let rb = review_board(&path);
    assert_eq!(rb["pending_count"], 1);
    assert!(rb.get("source").is_none(), "{rb}");
}

#[test]
fn no_board_and_no_review_tasks_is_null() {
    let (_d, path) = project();
    add_task(&path, "todo");
    assert!(review_board(&path).is_null());
}

/// FR-RB-104 / NFR-RB-101: the default (compact) `review_board` carries the
/// selected choices, memo and links of at most 3 answered items, under 2 KB,
/// and `task_tree: "full"` lists them all.
#[test]
fn answered_items_carry_choices_and_memo_and_stay_small_when_compact() {
    let (_d, path) = project();
    let mut board = String::from("## C\n");
    for i in 1..=50 {
        // A ticked choice answers a `decision` item, so the 40 unanswered
        // items have none.
        let (memo, mark) = if i <= 10 {
            ("あ".repeat(300), "x")
        } else {
            (String::new(), " ")
        };
        board.push_str(&format!(
            "### Item {i} <!-- rb-id: R-{i:03} -->\n- item_type: decision\n- task_id: t{i}\n\n- [{mark}] Option A\n- [ ] Option B\n\n- [ ] 確認済み\n\nメモ: {memo}\n"
        ));
    }
    let board_path = std::path::Path::new(&path).join(".handoff/review_board.md");
    std::fs::write(&board_path, &board).unwrap();

    let rb = review_board(&path);
    assert_eq!(rb["pending_count"], 40);
    assert_eq!(rb["answered_count"], 10);
    let items = rb["answered_items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["id"], "R-001");
    assert_eq!(items[0]["item_type"], "decision");
    assert_eq!(items[0]["task_id"], "t1");
    assert!(items[0]["doc_id"].is_null());
    assert!(serde_json::to_string(&rb).unwrap().len() < 2048);
    assert_eq!(std::fs::read_to_string(&board_path).unwrap(), board);

    let full = payload(&call(
        "handoff_load_context",
        json!({ "project_dir": path, "task_tree": "full" }),
    ));
    let items = full["review_board"]["answered_items"].as_array().unwrap();
    assert_eq!(items.len(), 10);
    assert_eq!(items[0]["selected"], json!(["Option A"]));
    assert_eq!(items[0]["memo"].as_str().unwrap().chars().count(), 300);
}
