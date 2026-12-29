//! The sample boards shared with the VS Code extension
//! (`tests/fixtures/review-board/`): both have to read and write them alike.
//! `<name>.expected.json` is what the tools say about `<name>.board.md`;
//! `writes.expected.json` is the outcome of each write in `cases.json`.
//!
//! After a deliberate change of the rules, write the expected files anew with
//! `UPDATE_REVIEW_BOARD_SAMPLES=1` and hand them to the extension.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

fn samples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/review-board")
}

fn check(name: &str, actual: &Value) {
    let path = samples().join(name);
    if std::env::var_os("UPDATE_REVIEW_BOARD_SAMPLES").is_some() {
        let text = format!("{}\n", serde_json::to_string_pretty(actual).unwrap());
        std::fs::write(path, text).unwrap();
        return;
    }
    let expected: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(*actual, expected, "{name}");
}

fn board_file(sandbox: &Sandbox) -> PathBuf {
    sandbox.handoff().join("review_board.md")
}

fn put_board(sandbox: &Sandbox, name: &str) {
    std::fs::copy(samples().join(name), board_file(sandbox)).unwrap();
}

#[test]
fn every_sample_board_is_read_as_expected() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let mut boards = 0;
    for entry in std::fs::read_dir(samples()).unwrap() {
        let file = entry.unwrap().file_name().into_string().unwrap();
        let Some(name) = file.strip_suffix(".board.md") else {
            continue;
        };
        boards += 1;
        put_board(&sandbox, &file);
        let list = server.call("handoff_review_list", json!({}));
        let count = list["items"].as_array().unwrap().len();
        let items: Vec<Value> = (0..count)
            .map(|seq| {
                let mut item = server.call("handoff_review_read", json!({ "seq": seq }));
                item.as_object_mut().unwrap().remove("warnings");
                item
            })
            .collect();
        check(
            &format!("{name}.expected.json"),
            &json!({ "list": list, "items": items }),
        );
    }
    assert_eq!(boards, 9);
}

/// The outcome of one write: the board afterwards, the archive of a resolve
/// and the refusal, if any.
fn write(server: &mut Server, sandbox: &Sandbox, case: &Value) -> Value {
    let id = &case["id"];
    let (tool, args) = if case["resolve"].is_string() {
        (
            "handoff_review_resolve",
            json!({ "id": id, "decision": case["resolve"] }),
        )
    } else {
        // An id that is on the board twice cannot be read either.
        let read = server.call_text("handoff_review_read", json!({ "id": id }));
        match read {
            Err(refused) => return json!({ "refused": refused }),
            Ok(text) => {
                let item: Value = serde_json::from_str(&text).unwrap();
                (
                    "handoff_review_update",
                    json!({ "id": id, "expected_hash": item["content_hash"],
                        "updates": case["updates"] }),
                )
            }
        }
    };
    let mut outcome = Map::new();
    match server.call_text(tool, args) {
        Err(refused) => {
            outcome.insert("refused".into(), json!(refused));
        }
        Ok(_) if tool == "handoff_review_resolve" => {
            let file = sandbox.handoff().join("review_board_decisions.md");
            let text = std::fs::read_to_string(&file).unwrap();
            std::fs::remove_file(file).unwrap();
            let today = text
                .lines()
                .find_map(|l| l.strip_prefix("- date: "))
                .unwrap()
                .to_string();
            let text = text.replacen(&format!("- date: {today}"), "- date: <date>", 1);
            outcome.insert("decisions".into(), json!(text));
        }
        Ok(_) => {}
    }
    Value::Object(outcome)
}

#[test]
fn every_sample_write_has_the_expected_outcome() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let cases: Vec<Value> =
        serde_json::from_slice(&std::fs::read(samples().join("cases.json")).unwrap()).unwrap();
    let mut outcomes = Map::new();
    for case in &cases {
        put_board(&sandbox, case["board"].as_str().unwrap());
        let mut outcome = write(&mut server, &sandbox, case);
        outcome["board"] = json!(std::fs::read_to_string(board_file(&sandbox)).unwrap());
        outcomes.insert(case["name"].as_str().unwrap().to_string(), outcome);
    }
    check("writes.expected.json", &Value::Object(outcomes));
}
