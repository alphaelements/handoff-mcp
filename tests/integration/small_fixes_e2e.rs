//! Contracts of v0.53.0 that belong to no larger feature, checked on the real
//! binary: command line output and exit codes, and tools that ignored what
//! they were told or what was recorded before.

use std::io::Read;
use std::path::Path;
use std::process::Stdio;

use serde_json::{json, Value};
use tempfile::TempDir;

use crate::support::binary::handoff_mcp;

struct Output {
    code: i32,
    stdout: String,
}

impl Output {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| panic!("{e}: {}", self.stdout))
    }
}

fn run_in(dir: &Path, args: &[&str]) -> Output {
    let output = handoff_mcp().current_dir(dir).args(args).output().unwrap();
    Output {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
    }
}

fn ok(dir: &Path, args: &[&str]) -> Output {
    let output = run_in(dir, args);
    assert_eq!(output.code, 0, "{args:?}: {}", output.stdout);
    output
}

fn init(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    ok(dir, &["init", "--project-name", name]);
}

fn project() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    init(dir.path(), "demo");
    dir
}

/// A reader that stops early (`| head`) is no failure of the command.
#[test]
fn a_closed_standard_output_keeps_the_exit_code() {
    let dir = project();
    let commands: [&[&str]; 5] = [
        &["--help"],
        &["task", "--help"],
        &["metrics"],
        &["config", "get"],
        // Its own exit code survives as well.
        &["task", "get", "--task-id", "none"],
    ];
    for args in commands {
        let mut child = handoff_mcp()
            .current_dir(dir.path())
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let mut stderr = String::new();
        let mut pipe = child.stderr.take().unwrap();
        pipe.read_to_string(&mut stderr).unwrap();
        let expected = i32::from(args.contains(&"none"));
        assert_eq!(child.wait().unwrap().code(), Some(expected), "{args:?}");
        assert_eq!(stderr, "", "{args:?}");
    }
}

#[test]
fn a_bulk_update_with_a_refused_entry_exits_with_1() {
    let dir = project();
    ok(dir.path(), &["task", "update", "--title", "One"]);
    let bulk = |updates: Value| {
        let updates = updates.to_string();
        run_in(dir.path(), &["task", "bulk-update", "--updates", &updates])
    };
    let good = json!({ "task_id": "t1", "priority": "low" });
    assert_eq!(bulk(json!([good])).code, 0);

    let mixed = bulk(json!([good, { "task_id": "t99", "priority": "low" }]));
    assert_eq!(mixed.code, 1);
    // The answer is still the whole one: the good entry was applied.
    assert_eq!(mixed.json()["applied"], 1);
    assert_eq!(mixed.json()["errors"][0]["task_id"], "t99");
}

#[test]
fn doc_save_takes_a_slug_as_doc_id() {
    let dir = project();
    let save = |args: &[&str]| ok(dir.path(), &[&["doc", "save"], args].concat()).json();
    let created = save(&["--slug", "guide", "--title", "Guide", "--body", "# Guide"]);
    let updated = save(&["--doc-id", "guide", "--body", "# Guide\n\nNew."]);
    assert_eq!(updated["doc_id"], created["doc_id"]);
    assert_eq!(updated["slug"], "guide");
    let appended = save(&["--doc-id", "guide", "--append-body", "## More"]);
    assert_eq!(appended["doc_id"], created["doc_id"]);
    let read = ok(dir.path(), &["doc", "get", "--doc-id", "guide"]).json();
    assert_eq!(read["body"], "# Guide\n\nNew.\n\n## More");

    let missing = run_in(
        dir.path(),
        &["doc", "save", "--doc-id", "none", "--body", "x"],
    );
    assert_eq!(missing.code, 1);
}

/// The warnings at the end of a session are about the session, not about the
/// last call.
#[test]
fn closing_a_session_counts_what_was_recorded_during_it() {
    let dir = project();
    let save = |status: &str| {
        let args = [
            "session",
            "save",
            "--summary",
            "s",
            "--session-status",
            status,
        ];
        ok(dir.path(), &args).stdout
    };
    assert!(!save("active").contains("No decisions recorded"));
    let update = |flag: &str, value: Value| {
        ok(dir.path(), &["session", "update", flag, &value.to_string()]);
    };
    update("--add-decision", json!({ "decision": "Use TOML" }));
    update(
        "--add-handoff-note",
        json!({ "note": "Go on", "category": "suggestion" }),
    );
    let closed = save("closed");
    for gone in ["No decisions recorded", "No 'suggestion'"] {
        assert!(!closed.contains(gone), "{closed}");
    }
    assert!(closed.contains("No context_pointers"), "{closed}");
}

#[test]
fn the_dashboard_scans_the_directories_of_the_config() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    init(&home, "home");
    let elsewhere = dir.path().join("elsewhere");
    init(&elsewhere.join("shown"), "shown");
    init(&elsewhere.join("skipped"), "skipped");
    let updates = json!({
        "dashboard.scan_dirs": [elsewhere.to_str().unwrap()],
        "dashboard.exclude_patterns": ["skipped"],
    });
    ok(
        &home,
        &["config", "update", "--updates", &updates.to_string()],
    );
    let names = |output: &Output| -> Vec<String> {
        let answer = output.json();
        let projects = answer["projects"].as_array().unwrap();
        projects
            .iter()
            .map(|p| p["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(names(&ok(&home, &["dashboard"])), ["shown"]);

    // The argument still wins.
    let other = dir.path().join("other");
    init(&other.join("third"), "third");
    let dirs = json!([other.to_str().unwrap()]).to_string();
    let given = ok(&home, &["dashboard", "--scan-dirs", &dirs]);
    assert_eq!(names(&given), ["third"]);
}

/// An item with English labels is read, answered and changed like one with the
/// Japanese labels, and keeps its language.
#[test]
fn a_board_item_with_english_labels_works() {
    let dir = project();
    let board = dir.path().join(".handoff/review_board.md");
    let call = |tool: &str, mut arguments: Value| -> Value {
        arguments["project_dir"] = json!(dir.path());
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        });
        let answer = handoff_mcp::mcp::protocol::process_line(&request.to_string()).unwrap();
        let answer: Value = serde_json::from_str(&answer).unwrap();
        let text = answer["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text}"))
    };
    std::fs::write(
        &board,
        "## Decisions\n\n### Format? <!-- rb-id: R-001 -->\n- item_type: decision\n\n\
         - [x] A\n- [ ] B\n\n- [x] Confirmed\n\nMemo: go with A\n\n\
         ### 形式は？ <!-- rb-id: R-002 -->\n- item_type: decision\n\n\
         - [ ] A\n- [ ] B\n\n- [ ] 確認済み\n\nメモ:\n",
    )
    .unwrap();

    let read = |id: &str| call("handoff_review_read", json!({ "id": id }));
    let english = read("R-001");
    assert_eq!(english["status"], "answered");
    assert_eq!(english["checkbox_checked"], true);
    assert_eq!(english["memo"], "go with A");
    assert_eq!(english["body"].as_str().unwrap().trim(), "- [x] A\n- [ ] B");
    assert_eq!(read("R-002")["status"], "pending");

    for id in ["R-001", "R-002"] {
        let hash = read(id)["content_hash"].clone();
        call(
            "handoff_review_update",
            json!({ "id": id, "expected_hash": hash,
                    "updates": { "checkbox_checked": false, "memo": "later" } }),
        );
    }
    let text = std::fs::read_to_string(&board).unwrap();
    assert!(text.contains("- [ ] Confirmed\n\nMemo: later\n"), "{text}");
    assert!(text.contains("- [ ] 確認済み\n\nメモ: later\n"), "{text}");

    let resolved = call(
        "handoff_review_resolve",
        json!({ "id": "R-001", "decision": "A" }),
    );
    assert_eq!(resolved["selected_choices"], json!(["A"]));
    assert_eq!(resolved["memo"], "later");
}

/// English words in the text of an item whose Japanese labels were deleted by
/// hand are text: an update keeps them and every choice.
#[test]
fn english_words_in_the_text_of_an_item_survive_an_update() {
    for text in [
        "Q\n\nMemo: background text\n\n- [ ] A\n- [ ] B\n",
        "Q\n- [x] Confirmed\nMemo: background\n- [ ] A\n\n- [ ] 確認済み\n",
        "Pick one\n\n- [x] Confirmed\n- [ ] Rejected\n\nメモ:\n",
    ] {
        let dir = project();
        let board = dir.path().join(".handoff/review_board.md");
        let item = format!("## C\n\n### T <!-- rb-id: R-001 -->\n- item_type: decision\n\n{text}");
        std::fs::write(&board, item).unwrap();
        let call = |tool: &str, mut arguments: Value| -> Value {
            arguments["project_dir"] = json!(dir.path());
            arguments["id"] = json!("R-001");
            let request = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": tool, "arguments": arguments },
            });
            let answer = handoff_mcp::mcp::protocol::process_line(&request.to_string()).unwrap();
            let answer: Value = serde_json::from_str(&answer).unwrap();
            let text = answer["result"]["content"][0]["text"].as_str().unwrap();
            serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text}"))
        };
        let hash = call("handoff_review_read", json!({}))["content_hash"].clone();
        call(
            "handoff_review_update",
            json!({ "expected_hash": hash, "updates": { "memo": "later" } }),
        );
        let after = std::fs::read_to_string(&board).unwrap();
        assert!(after.contains("メモ: later"), "{after}");
        for line in text.lines().filter(|line| !line.starts_with("メモ")) {
            assert!(after.contains(line), "{line:?} is gone from {after}");
        }
    }
}

/// A path is relative to the project for the tool and to the current directory
/// for the shell; the answer names the file either way.
#[test]
fn doc_reassemble_says_where_it_wrote() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    init(&project, "demo");
    ok(
        &project,
        &[
            "doc", "save", "--slug", "d", "--title", "D", "--body", "# D",
        ],
    );
    let pd = project.to_str().unwrap();
    let args = ["doc", "reassemble", "--project-dir", pd, "--doc-id", "d"];
    let shell = ok(
        dir.path(),
        &[&args[..], &["--output-path", "out.md"]].concat(),
    )
    .json();
    let written = Path::new(shell["output_path"].as_str().unwrap());
    assert!(written.is_absolute());
    assert_eq!(std::fs::read_to_string(written).unwrap(), "# D");
    assert!(dir.path().join("out.md").exists());

    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "handoff_doc_reassemble", "arguments": {
            "project_dir": pd, "doc_id": "d", "output_path": "tool.md" } },
    });
    handoff_mcp::mcp::protocol::process_line(&request.to_string()).unwrap();
    assert!(project.join("tool.md").exists());
}

#[test]
fn evidence_that_leads_nowhere_is_recorded_with_a_warning() {
    let dir = project();
    std::fs::write(dir.path().join("shot.png"), "x").unwrap();
    let body = "# R\n\n### REQ-1 Login\n\nA user can log in.\n";
    let args = [
        "doc",
        "save",
        "--slug",
        "r",
        "--title",
        "R",
        "--layer",
        "requirement",
    ];
    ok(dir.path(), &[&args[..], &["--body", body]].concat());
    let record = |evidence: Value| -> Vec<Value> {
        let results = json!([{ "item": "REQ-1", "result": "pass", "evidence": evidence }]);
        let args = ["trace", "record", "--results", &results.to_string()];
        let answer = ok(dir.path(), &args).json();
        assert_eq!(answer["recorded"], 1);
        answer["warnings"].as_array().unwrap().clone()
    };
    assert_eq!(record(json!(["shot.png", "tests::login passed"])).len(), 0);
    let warnings = record(json!(["none.png", "../x.png"]));
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings[0].as_str().unwrap().contains("none.png"));
}

/// Clients cut long descriptions and search only their beginning, so each
/// begins with what the tool is for, in words that need no internal document.
#[test]
fn long_tool_descriptions_begin_in_plain_words() {
    for tool in handoff_mcp::mcp::tools::all_tool_definitions() {
        if tool.description.len() <= 2048 {
            continue;
        }
        let opening: String = tool.description.chars().take(120).collect();
        assert!(
            opening.contains(". ") || opening.contains(": "),
            "{opening}"
        );
        for internal in ["FR-", "SPEC-", "NFR-", "(E6", "wiki/", "REQ-"] {
            assert!(
                !opening.contains(internal),
                "{}: {internal} in {opening}",
                tool.name
            );
        }
    }
}

/// The first save of a layer document reads nothing back half-written, which
/// would be told on stderr.
#[test]
fn the_first_save_of_a_document_is_silent() {
    let dir = project();
    let body = "# R\n\n### REQ-001 T\n\nx\n";
    let args = [
        "doc",
        "save",
        "--slug",
        "r",
        "--title",
        "R",
        "--layer",
        "requirement",
    ];
    let output = handoff_mcp()
        .current_dir(dir.path())
        .args(args)
        .args(["--body", body])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}
