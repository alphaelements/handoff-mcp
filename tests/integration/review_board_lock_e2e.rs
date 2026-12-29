//! Real-binary E2E for `handoff-mcp review lock --hold`: a program that writes
//! `review_board.md` itself keeps handoff-mcp from writing it at the same time.
//! What it shares with `doc lock` is covered by `doc_lock_hold_e2e`.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::support::onboarding_e2e::Sandbox;

/// Longer than anything a loaded machine should need; only a hang reaches it.
const PATIENCE: Duration = Duration::from_secs(60);

/// Starts the command and waits until it says that it holds the lock.
fn hold(sandbox: &Sandbox, extra: &[&str]) -> Child {
    let mut child = sandbox
        .command()
        .args(["review", "lock", "--hold"])
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let said: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
    let path = sandbox.handoff().join("review_board.lock");
    assert_eq!(
        said,
        json!({ "locked": true, "path": path.to_str().unwrap() })
    );
    child
}

/// Waits for the command to end; its exit code and standard error.
fn end(mut child: Child) -> (Option<i32>, String) {
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(start.elapsed() < PATIENCE, "the command did not exit");
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut stderr = String::new();
    let mut stream = child.stderr.take().unwrap();
    stream.read_to_string(&mut stderr).unwrap();
    (status.code(), stderr)
}

#[test]
fn an_item_added_meanwhile_waits_and_nothing_is_lost() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let item = |title: &str| json!({ "title": title, "category": "その他" });
    server.ok("handoff_review_add", item("First"));
    let board = sandbox.handoff().join("review_board.md");

    let mut holder = hold(&sandbox, &["--max-hold-ms", "60000"]);
    // What an editor does: read, change, write.
    let text = std::fs::read_to_string(&board).unwrap();
    std::thread::scope(|s| {
        let add = s.spawn(|| server.ok("handoff_review_add", item("Second")));
        std::thread::sleep(Duration::from_millis(500));
        assert!(!add.is_finished(), "the add ignored the lock");
        std::fs::write(&board, text.replace("メモ:", "メモ: from the editor")).unwrap();
        drop(holder.stdin.take());
        add.join().unwrap();
    });
    assert_eq!(end(holder), (Some(0), String::new()));

    let text = std::fs::read_to_string(&board).unwrap();
    for part in ["### First", "メモ: from the editor", "### Second"] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn a_holder_that_forgets_to_let_go_loses_the_lock() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let holder = hold(&sandbox, &["--max-hold-ms", "300"]);
    server.ok(
        "handoff_review_add",
        json!({ "title": "A", "category": "その他" }),
    );
    let (code, stderr) = end(holder);
    assert_eq!(code, Some(3), "{stderr}");
    assert!(stderr.contains("review_board.lock"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn a_replaced_lock_file_is_reported() {
    let sandbox = Sandbox::initialized("");
    let mut holder = hold(&sandbox, &["--max-hold-ms", "60000"]);
    std::fs::remove_file(sandbox.handoff().join("review_board.lock")).unwrap();
    drop(holder.stdin.take());
    let (code, stderr) = end(holder);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains("replaced"), "{stderr}");
}

#[test]
fn a_waiter_whose_caller_left_gives_up() {
    let sandbox = Sandbox::initialized("");
    let mut holder = hold(&sandbox, &["--max-hold-ms", "60000"]);
    // `cli` gives the command no standard input.
    let start = Instant::now();
    let waiter = sandbox.cli(&["review", "lock", "--hold"]);
    assert_eq!((waiter.code, waiter.stdout.as_str()), (1, ""));
    assert!(waiter.stderr.contains("closed stdin"), "{}", waiter.stderr);
    assert!(start.elapsed() < Duration::from_secs(5));
    drop(holder.stdin.take());
    assert_eq!(end(holder).0, Some(0));
}

#[test]
fn the_help_and_the_usage_error_name_this_lock() {
    let sandbox = Sandbox::initialized("");
    let help = sandbox.cli(&["review", "lock", "--help"]);
    assert_eq!(help.code, 0);
    for part in ["review lock --hold", "review_board.lock", "default 3000"] {
        assert!(help.stdout.contains(part), "{part}: {}", help.stdout);
    }
    let wrong = sandbox.cli(&["review", "lock"]);
    assert_eq!(wrong.code, 1);
    assert!(wrong
        .stderr
        .contains("review lock does nothing without --hold"));
    let group = sandbox.cli(&["review", "--help"]);
    assert!(group.stdout.contains("--max-hold-ms"), "{}", group.stdout);
}
