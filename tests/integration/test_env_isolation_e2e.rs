//! The servers under test must not inherit the coding session of the
//! developer who runs the tests: the server names itself after it, so a test
//! would pass or fail depending on where it was started.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::support::binary::{PROJECT_DIR_ENV, SESSION_ID_ENV};
use crate::support::isolated;
use crate::support::onboarding_e2e::Sandbox;

#[test]
fn a_server_under_test_does_not_take_the_developers_session_id() {
    const DEVELOPER: &str = "developer-session";
    isolated::run(
        module_path!(),
        "a_server_under_test_does_not_take_the_developers_session_id",
        || {
            for name in SESSION_ID_ENV {
                std::env::set_var(name, DEVELOPER);
            }
            let sandbox = Sandbox::initialized("");
            let loaded = sandbox.server().call("handoff_load_context", json!({}));
            let agent = loaded["agent_id"].as_str().expect("agent_id");
            assert_ne!(agent, DEVELOPER);
        },
    );
}

/// Without this a call that names no project would read and write the project
/// the developer works in.
#[test]
fn a_server_under_test_does_not_use_the_developers_project() {
    isolated::run(
        module_path!(),
        "a_server_under_test_does_not_use_the_developers_project",
        || {
            let developers = tempfile::tempdir().unwrap();
            std::env::set_var(PROJECT_DIR_ENV, developers.path());
            let project = tempfile::tempdir().unwrap();
            let output = crate::support::binary::handoff_mcp()
                .args(["init", "--project-name", "under-test"])
                .current_dir(project.path())
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(project.path().join(".handoff").is_dir());
            assert!(!developers.path().join(".handoff").exists());
        },
    );
}

/// The list the helper removes is every variable the server reads for its id.
#[test]
fn every_variable_that_names_the_server_is_removed() {
    let read = std::cell::RefCell::new(Vec::new());
    handoff_mcp::storage::agents::resolve_agent_id(
        &|name| {
            read.borrow_mut().push(name.to_string());
            None
        },
        chrono::Utc::now(),
    );
    assert_eq!(read.into_inner(), SESSION_ID_ENV);
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).expect("test directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            files.extend(rust_files(&path));
        } else if path.extension().is_some_and(|x| x == "rs") {
            files.push(path);
        }
    }
    files
}

/// A test starts the server, or a script that does, through
/// `support::binary`. `Command::new` is left to the programs listed here.
#[test]
fn only_the_shared_helper_starts_the_binary() {
    const START: &str = concat!("Command::", "new(");
    const OTHER_PROGRAMS: &[&str] = &[
        "\"",
        "std::env::current_exe()",
        "exe)",
        "typst)",
        "&path)",
        "tool)",
        "mmdc)",
        // The shell that runs the git steps of the documents (track_merge_e2e).
        "shell)",
    ];
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/integration");
    let helper = tests.join("support").join("binary.rs");
    let mut direct = Vec::new();
    for file in rust_files(&tests).into_iter().filter(|f| *f != helper) {
        let text = std::fs::read_to_string(&file).expect("test source");
        for (at, _) in text.match_indices(START) {
            let argument = text[at + START.len()..].trim_start();
            if !OTHER_PROGRAMS.iter().any(|p| argument.starts_with(p)) {
                let line = text[..at].lines().count();
                direct.push(format!("{}:{line}", file.display()));
            }
        }
    }
    direct.sort();
    assert!(
        direct.is_empty(),
        "start the binary with `support::binary`, not `{START}..)`:\n{}",
        direct.join("\n")
    );
}
