//! Real-binary E2E for what a lock problem leaves visible: an unusable
//! `HANDOFF_DOCS_LOCK_TIMEOUT_MS`, and a summary file that
//! `handoff_doc_req_status` could not refresh.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

#[cfg(unix)]
use crate::support::onboarding_e2e::closed_pipe;
use crate::support::onboarding_e2e::{Sandbox, Server};

const TIMEOUT_VAR: &str = "HANDOFF_DOCS_LOCK_TIMEOUT_MS";

fn with_requirement() -> (Sandbox, Server) {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    server.ok(
        "handoff_doc_save",
        json!({ "slug": "reqs", "title": "Reqs", "layer": "requirement",
                "body": "# Reqs\n\n### FR-1 Item\n\nBody.\n" }),
    );
    (sandbox, server)
}

fn hold_lock(sandbox: &Sandbox) -> std::fs::File {
    let holder = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(sandbox.handoff().join("docs.lock"))
        .unwrap();
    fs2::FileExt::lock_exclusive(&holder).unwrap();
    holder
}

/// Feeds `input` to the command and returns everything it printed.
fn piped(mut command: Command, input: &str) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to start handoff-mcp");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// Two document writes over the real server with `timeout_var` as the setting.
fn two_writes(timeout_var: &str) -> (Vec<Value>, String) {
    let sandbox = Sandbox::initialized("");
    let project = sandbox.project.to_string_lossy().into_owned();
    let input: String = [1, 2]
        .iter()
        .map(|id| {
            let request = json!({
                "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": { "name": "handoff_doc_save", "arguments": {
                    "project_dir": project, "slug": format!("d{id}"), "title": "D",
                    "body": "# d\n",
                } },
            });
            format!("{request}\n")
        })
        .collect();
    let mut command = sandbox.command();
    command.env(TIMEOUT_VAR, timeout_var);

    let output = piped(command, &input);

    let responses = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("stdout is not the protocol ({e}): {line}"))
        })
        .collect();
    (
        responses,
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn an_unusable_timeout_is_reported_once_on_stderr_only() {
    let (responses, stderr) = two_writes("5s");

    assert_eq!(responses.len(), 2);
    for response in &responses {
        assert_ne!(response["result"]["isError"], json!(true), "{response}");
    }
    assert_eq!(stderr.matches(TIMEOUT_VAR).count(), 1, "{stderr}");
    for part in ["\"5s\"", "not a number", "20000"] {
        assert!(stderr.contains(part), "lacks {part:?}: {stderr}");
    }
}

#[test]
fn a_usable_or_empty_timeout_is_not_reported() {
    for value in ["200", "0", ""] {
        let (responses, stderr) = two_writes(value);

        assert_eq!(responses.len(), 2, "{value:?}");
        assert!(!stderr.contains(TIMEOUT_VAR), "{value:?}: {stderr}");
    }
}

#[test]
fn an_unusable_timeout_leaves_the_20_second_default_for_doc_lock() {
    let (sandbox, _server) = with_requirement();
    let holder = hold_lock(&sandbox);
    let mut command = sandbox.command();
    command
        .args(["doc", "lock", "--hold"])
        .env(TIMEOUT_VAR, "5s")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // Open until the command ends: closing it would end the wait.
    let mut child = command.spawn().expect("failed to start handoff-mcp");
    let stdin = child.stdin.take();
    let output = child.wait_with_output().unwrap();
    drop((stdin, holder));

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(output.stdout.is_empty());
    assert!(stderr.contains("timed out after 20.0s"), "{stderr}");
    assert_eq!(stderr.matches("not a number").count(), 1, "{stderr}");
}

#[cfg(unix)]
#[test]
fn the_timeout_warning_does_not_end_a_command_whose_stderr_is_closed() {
    let (sandbox, _server) = with_requirement();
    for args in [
        &["doc", "lock", "--hold"][..],
        &["doc", "save", "--slug", "d", "--title", "D", "--body", "x"],
    ] {
        let output = sandbox
            .command()
            .args(args)
            .env(TIMEOUT_VAR, "5s")
            .stdin(Stdio::null())
            .stderr(closed_pipe())
            .output()
            .expect("failed to run handoff-mcp");

        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

/// A client that stops reading the server's standard error must not lose the
/// server.
#[test]
fn the_timeout_warning_does_not_end_a_server_whose_stderr_is_closed() {
    let sandbox = Sandbox::initialized("");
    let mut child = sandbox
        .command()
        .env(TIMEOUT_VAR, "5s")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to start handoff-mcp");
    // Closed only after the start-up line, which is written before any request.
    let mut stderr = BufReader::new(child.stderr.take().expect("stderr"));
    let mut banner = String::new();
    stderr.read_line(&mut banner).unwrap();
    drop(stderr);
    let project = sandbox.project.to_string_lossy().into_owned();
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "handoff_doc_save", "arguments": {
            "project_dir": project, "slug": "d", "title": "D", "body": "# d\n",
        } },
    });
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(format!("{request}\n").as_bytes())
        .unwrap();

    let output = child.wait_with_output().unwrap();

    assert_eq!(output.status.code(), Some(0));
    let response: Value = serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
        .unwrap_or_else(|e| panic!("no response ({e})"));
    assert_ne!(response["result"]["isError"], json!(true), "{response}");
}

/// The `DIAG-R003` entry of a `doc_req_status` answer.
fn skipped_refresh(status: &Value) -> Option<&Value> {
    status["warnings"]
        .as_array()?
        .iter()
        .find(|warning| warning["code"] == json!("DIAG-R003"))
}

#[test]
fn req_status_reports_a_skipped_refresh_after_a_short_wait() {
    let (sandbox, mut server) = with_requirement();
    let summary = sandbox.handoff().join("docs/_requirements_summary.json");
    std::fs::remove_file(&summary).expect("a write leaves the summary");
    let holder = hold_lock(&sandbox);

    let status = server.call("handoff_doc_req_status", json!({}));
    drop(holder);

    assert_eq!(status["total"], 1, "{status}");
    assert!(!summary.exists());
    let warning = skipped_refresh(&status).unwrap_or_else(|| panic!("{status}"));
    assert_eq!(warning["severity"], "warning");
    let message = warning["message"].as_str().unwrap();
    for part in [
        "_requirements_summary.json",
        "not refreshed",
        "held",
        "5.0s",
    ] {
        assert!(message.contains(part), "lacks {part:?}: {message}");
    }
}

#[test]
fn req_status_waits_no_longer_than_a_shorter_configured_timeout() {
    let (sandbox, _server) = with_requirement();
    let mut command = sandbox.command();
    command.env(TIMEOUT_VAR, "200");
    let mut server = Server::start(command, &sandbox.project);
    let holder = hold_lock(&sandbox);

    let status = server.call("handoff_doc_req_status", json!({}));
    drop(holder);

    let warning = skipped_refresh(&status).unwrap_or_else(|| panic!("{status}"));
    let message = warning["message"].as_str().unwrap();
    assert!(message.contains("0.2s"), "{message}");
}

#[test]
fn req_status_does_not_call_another_failure_a_held_lock() {
    let (sandbox, mut server) = with_requirement();
    let lock = sandbox.handoff().join("docs.lock");
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();

    let status = server.call("handoff_doc_req_status", json!({}));

    assert_eq!(status["total"], 1, "{status}");
    let warning = skipped_refresh(&status).unwrap_or_else(|| panic!("{status}"));
    let message = warning["message"].as_str().unwrap();
    for part in ["not refreshed", "Failed to open lock file"] {
        assert!(message.contains(part), "lacks {part:?}: {message}");
    }
    assert!(!message.contains("held"), "{message}");
}

#[test]
fn req_status_that_refreshes_the_summary_says_nothing() {
    let (sandbox, mut server) = with_requirement();
    let summary = sandbox.handoff().join("docs/_requirements_summary.json");
    std::fs::remove_file(&summary).unwrap();

    let status = server.call("handoff_doc_req_status", json!({}));

    assert!(skipped_refresh(&status).is_none(), "{status}");
    assert!(summary.exists());
}
