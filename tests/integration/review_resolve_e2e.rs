//! `handoff_review_resolve` (RBD-001, RBD-002, SPEC-RBD-001..009) through the
//! real JSON-RPC dispatch, together with the other review tools.

use crate::support::images::put_png;
use serde_json::{json, Value};
use tempfile::TempDir;

fn call(name: &str, arguments: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });
    let out =
        handoff_mcp::mcp::protocol::process_line(&req.to_string()).expect("should return response");
    serde_json::from_str(&out).expect("response should be valid JSON")
}

fn is_error(resp: &Value) -> bool {
    resp["result"]["isError"].as_bool().unwrap_or(false) || resp.get("error").is_some()
}

fn text(resp: &Value) -> String {
    resp["result"]["content"][0]["text"]
        .as_str()
        .expect("expected text content")
        .to_string()
}

fn json_of(resp: &Value) -> Value {
    assert!(!is_error(resp), "unexpected error: {}", text(resp));
    serde_json::from_str(&text(resp)).expect("expected JSON text")
}

struct Project {
    dir: TempDir,
    path: String,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().to_string();
        let init = call(
            "handoff_init",
            json!({ "project_dir": path, "project_name": "review-resolve" }),
        );
        assert!(!is_error(&init), "{}", text(&init));
        Self { dir, path }
    }

    fn file(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join(".handoff").join(name)
    }

    fn call(&self, name: &str, mut args: Value) -> Value {
        args["project_dir"] = json!(self.path);
        call(name, args)
    }

    fn add(&self, title: &str, category: &str) -> String {
        let r = self.call(
            "handoff_review_add",
            json!({ "title": title, "category": category }),
        );
        json_of(&r)["id"].as_str().unwrap().to_string()
    }

    fn resolve(&self, id: &str, decision: &str) -> Value {
        self.call(
            "handoff_review_resolve",
            json!({ "id": id, "decision": decision }),
        )
    }
}

#[test]
fn resolve_moves_the_item_and_every_other_tool_agrees() {
    let p = Project::new();
    let r1 = p.add("Choose layout", "設計判断");
    let r2 = p.add("Keep me", "設計判断");

    let out = json_of(&p.resolve(&r1, "Use two columns"));
    assert_eq!(out["id"], "R-001");

    let dec = std::fs::read_to_string(p.file("review_board_decisions.md")).unwrap();
    assert!(dec.starts_with("# Decisions\n"), "{dec}");
    assert!(dec.contains("### Choose layout <!-- rb-id: R-001 -->"));
    assert!(dec.contains("- original_id: R-001"));
    assert!(dec.contains("Use two columns"));

    // read: not found; list: one item left.
    assert!(is_error(
        &p.call("handoff_review_read", json!({ "id": r1 }))
    ));
    let list = json_of(&p.call("handoff_review_list", json!({})));
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], r2.as_str());
    assert_eq!(list["summary"]["total"], 1);

    // The resolved id is never reused.
    assert_eq!(p.add("New", "設計判断"), "R-003");
}

#[test]
fn rejected_calls_change_neither_file() {
    let p = Project::new();
    let id = p.add("A", "X");
    let before = std::fs::read(p.file("review_board.md")).unwrap();
    for args in [
        json!({ "id": "R-404", "decision": "x" }),
        json!({ "id": id }),
        json!({ "decision": "x" }),
        json!({ "id": id, "decision": "   " }),
    ] {
        assert!(
            is_error(&p.call("handoff_review_resolve", args.clone())),
            "{args}"
        );
    }
    assert_eq!(std::fs::read(p.file("review_board.md")).unwrap(), before);
    assert!(!p.file("review_board_decisions.md").exists());
}

#[test]
fn other_review_tools_never_create_the_decisions_file() {
    let p = Project::new();
    p.call("handoff_review_init", json!({}));
    p.add("A", "X");
    p.call("handoff_review_list", json!({}));
    p.call("handoff_load_context", json!({}));
    assert!(!p.file("review_board_decisions.md").exists());
}

#[test]
fn concurrent_resolves_of_one_id_leave_one_entry() {
    let p = Project::new();
    let id = p.add("A", "X");
    let results: Vec<Value> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..4).map(|_| s.spawn(|| p.resolve(&id, "ok"))).collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(results.iter().filter(|r| !is_error(r)).count(), 1);
    let dec = std::fs::read_to_string(p.file("review_board_decisions.md")).unwrap();
    assert_eq!(dec.matches("original_id: R-001").count(), 1);
}

#[test]
fn the_tool_is_listed_with_id_and_decision_required() {
    let resp: Value = serde_json::from_str(
        &handoff_mcp::mcp::protocol::process_line(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string(),
        )
        .unwrap(),
    )
    .unwrap();
    let tool = resp["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "handoff_review_resolve")
        .expect("handoff_review_resolve must be listed");
    assert_eq!(tool["inputSchema"]["required"], json!(["id", "decision"]));
}

// --- FR-RB-102: item_type through the real dispatch ---------------------

#[test]
fn every_item_type_is_stored_and_read_back_by_list_and_read() {
    let p = Project::new();
    let bodies = [
        (
            "decision",
            "Which one?\n\n- [ ] **A** fast\n- [ ] **B** safe",
        ),
        ("confirmation", "Looks right?"),
        ("information", "FYI the build is green."),
        ("action", "Please run the migration."),
    ];
    let mut ids = Vec::new();
    for (ty, body) in bodies {
        let mut args = json!({
            "title": format!("{ty} item"), "category": "設計判断",
            "item_type": ty, "body": body,
        });
        if ty == "confirmation" {
            put_png(&p.file("review_board_assets"), "shot.png");
            args["image_paths"] = json!(["review_board_assets/shot.png"]);
        }
        ids.push((
            ty,
            json_of(&p.call("handoff_review_add", args))["id"]
                .as_str()
                .unwrap()
                .to_string(),
        ));
    }

    let board = std::fs::read_to_string(p.file("review_board.md")).unwrap();
    assert!(board.contains("- item_type: decision\n"), "{board}");
    assert!(board.contains("- [ ] **A** fast"), "{board}");
    assert!(board.contains("![shot.png](review_board_assets/shot.png)"));

    let list = json_of(&p.call("handoff_review_list", json!({})));
    for (ty, id) in &ids {
        let listed = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id.as_str())
            .unwrap();
        assert_eq!(listed["item_type"], *ty);
        let read = json_of(&p.call("handoff_review_read", json!({ "id": id })));
        assert_eq!(read["item_type"], *ty, "{read}");
    }
}

#[test]
fn an_unknown_item_type_is_rejected_and_nothing_is_written() {
    let p = Project::new();
    p.call("handoff_review_init", json!({}));
    let before = std::fs::read(p.file("review_board.md")).unwrap();
    let r = p.call(
        "handoff_review_add",
        json!({ "title": "A", "category": "X", "item_type": "poll" }),
    );
    assert!(is_error(&r));
    assert!(text(&r).contains("item_type"), "{}", text(&r));
    assert_eq!(std::fs::read(p.file("review_board.md")).unwrap(), before);
}

#[test]
fn an_item_without_item_type_lists_it_as_null() {
    let p = Project::new();
    p.add("Plain", "X");
    let list = json_of(&p.call("handoff_review_list", json!({})));
    assert_eq!(list["items"][0]["item_type"], Value::Null);
}

#[test]
fn item_type_is_in_the_add_tool_schema_as_an_enum() {
    let resp: Value = serde_json::from_str(
        &handoff_mcp::mcp::protocol::process_line(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string(),
        )
        .unwrap(),
    )
    .unwrap();
    let tool = resp["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "handoff_review_add")
        .unwrap();
    assert_eq!(
        tool["inputSchema"]["properties"]["item_type"]["enum"],
        json!(["decision", "confirmation", "information", "action"])
    );
}

// --- FR-RB-103: decision archive enhancements ---------------------------

#[test]
fn resolving_a_decision_item_archives_links_choices_and_memo_and_returns_a_decision() {
    let p = Project::new();
    let id = json_of(&p.call(
        "handoff_review_add",
        json!({
            "title": "Pick store", "category": "設計判断", "item_type": "decision",
            "task_id": "t-9", "doc_id": "doc-4",
            "body": "Which store?\n\n- [ ] **A** files\n- [ ] **B** sqlite\n- [ ] **C** both",
        }),
    ))["id"]
        .as_str()
        .unwrap()
        .to_string();

    // The user ticks B and writes a memo, by hand in the board file.
    let board = std::fs::read_to_string(p.file("review_board.md")).unwrap();
    let board = board
        .replace("- [ ] **B** sqlite", "- [x] **B** sqlite")
        .replace("メモ:\n", "メモ: B because of queries\n");
    std::fs::write(p.file("review_board.md"), board).unwrap();

    let out = json_of(&p.resolve(&id, "Use sqlite"));
    assert_eq!(out["task_id"], "t-9");
    assert_eq!(out["doc_id"], "doc-4");
    assert_eq!(out["memo"], "B because of queries");
    assert_eq!(out["selected_choices"], json!(["**B** sqlite"]));
    assert_eq!(
        out["decision"],
        json!({
            "decision": "Resolved R-001: Pick store \u{2014} Use sqlite",
            "confidence": "confirmed",
            "reason": "User resolved via review board",
        })
    );

    let dec = std::fs::read_to_string(p.file("review_board_decisions.md")).unwrap();
    for needle in [
        "### Pick store <!-- rb-id: R-001 -->\n",
        "\n- item_type: decision\n",
        "\n- task_id: t-9\n",
        "\n- doc_id: doc-4\n",
        "\n- original_id: R-001\n",
        "\nUse sqlite\n",
        "\n- [x] **B** sqlite\n",
        "\n> B because of queries\n",
    ] {
        assert!(dec.contains(needle), "missing {needle:?} in:\n{dec}");
    }
    assert!(!dec.contains("**A** files"), "unselected choices stay out");

    // Removed from the board, and the returned decision feeds save_context.
    assert!(is_error(
        &p.call("handoff_review_read", json!({ "id": id }))
    ));
    let saved = p.call(
        "handoff_save_context",
        json!({ "summary": "s", "decisions": [out["decision"].clone()] }),
    );
    assert!(!is_error(&saved), "{}", text(&saved));
}

// --- NFR-RB-102: one-action escalation to a user-action task -------------

#[test]
fn escalate_creates_a_user_action_task_through_the_real_dispatch() {
    let p = Project::new();
    let id = json_of(&p.call(
        "handoff_review_add",
        json!({
            "title": "Run the migration", "category": "実装確認",
            "item_type": "action", "priority": "high",
            "body": "Please run the production migration.",
        }),
    ))["id"]
        .as_str()
        .unwrap()
        .to_string();

    let out = json_of(&p.call(
        "handoff_review_resolve",
        json!({ "id": id, "decision": "Needs prod access", "escalate": true }),
    ));
    let tid = out["escalated_task_id"].as_str().unwrap().to_string();
    assert_eq!(out["id"], id.as_str());

    // The item left the board.
    assert!(is_error(
        &p.call("handoff_review_read", json!({ "id": id }))
    ));
    // The archive names the task, and the id stays reserved.
    let dec = std::fs::read_to_string(p.file("review_board_decisions.md")).unwrap();
    assert!(
        dec.contains(&format!("Escalated to user-action task {tid}")),
        "{dec}"
    );
    assert_eq!(p.add("Next", "実装確認"), "R-002");

    // The task is readable through the normal task tools.
    let tasks = json_of(&p.call("handoff_list_tasks", json!({})));
    assert!(tasks.to_string().contains(&tid), "{tasks}");
    let task = p.call("handoff_get_task", json!({ "task_id": tid }));
    let task_text = text(&task);
    assert!(
        task_text.contains("Please run the production migration."),
        "{task_text}"
    );
    assert!(task_text.contains("Needs prod access"), "{task_text}");
    assert!(task_text.contains("user-action"), "{task_text}");

    // The returned decision goes to save_context once, without duplication.
    p.call(
        "handoff_save_context",
        json!({ "summary": "s", "session_status": "active", "decisions": [out["decision"].clone()] }),
    );
    p.call(
        "handoff_save_context",
        json!({ "summary": "s", "session_status": "active", "decisions": [out["decision"].clone()] }),
    );
    let ctx = json_of(&p.call("handoff_load_context", json!({})));
    let count = ctx
        .to_string()
        .matches(&format!("Escalated to user-action task {tid}"))
        .count();
    assert!(count >= 1, "{ctx}");
}
