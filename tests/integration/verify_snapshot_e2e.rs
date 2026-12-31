//! `handoff-mcp verify snapshot` and `verify changes` with the real binary:
//! what a role changed and did not report (FR-V0540-012 AC9, SPEC-VFY-018).
#![cfg(unix)]

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot as files_below, Sandbox};

const COMMANDS: &str = "[commands]\n\
    format = \"for f in *.txt; do sed 's/ *$//' $f > out/t && cat out/t > $f; done\"\n\
    test = \"true\"\nlint = \"true\"\n";

/// A project that is a repository of its own.
fn project() -> Sandbox {
    let sandbox = Sandbox::initialized(COMMANDS);
    for name in ["a.txt", "b.txt", "c.txt"] {
        sandbox.write(name, "text\n");
    }
    sandbox.write("out/.keep", "");
    sandbox.write(".gitignore", "/out/\n/.handoff/\n");
    sandbox.git(&["init", "-q", "."]);
    commit(&sandbox);
    sandbox
}

fn commit(sandbox: &Sandbox) {
    sandbox.git(&["add", "-A"]);
    sandbox.git(&["commit", "-q", "-m", "x"]);
}

fn verify(sandbox: &Sandbox, args: &[&str]) -> Value {
    let output = sandbox.cli(&[&["verify"], args].concat());
    assert_eq!(
        output.code, 0,
        "{args:?}: {}{}",
        output.stdout, output.stderr
    );
    output.json()
}

fn refused(sandbox: &Sandbox, args: &[&str]) -> String {
    let output = sandbox.cli(&[&["verify"], args].concat());
    assert_eq!(output.code, 2, "{args:?}: {}", output.stdout);
    output.json()["error"].as_str().unwrap().to_string()
}

fn take(sandbox: &Sandbox, name: &str) -> Value {
    verify(sandbox, &["snapshot", "--name", name])
}

fn changes(sandbox: &Sandbox, name: &str) -> Value {
    verify(sandbox, &["changes", "--since", name])
}

/// `key` of every changed file, by path.
fn each(report: &Value, key: &str) -> Value {
    let changed = report["changed"].as_array().unwrap();
    assert_eq!(report["changed_count"], changed.len());
    changed
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap().to_string(),
                file[key].clone(),
            )
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

// SPEC-VFY-018 AC1, AC6
#[test]
fn added_modified_and_deleted_files_are_listed_and_nothing_else() {
    let sandbox = project();
    sandbox.write("new_before.txt", "made by a developer\n");
    let taken = take(&sandbox, "s1");
    assert_eq!(taken["existing"], false);
    assert_eq!(taken["files"], 5);
    assert_eq!(changes(&sandbox, "s1")["changed"], json!([]));

    sandbox.write("new.txt", "x\n");
    sandbox.write("a.txt", "other\n");
    std::fs::remove_file(sandbox.project.join("b.txt")).unwrap();
    sandbox.write("c.txt", "changed\n");
    sandbox.write("c.txt", "text\n");
    let report = changes(&sandbox, "s1");
    assert_eq!(
        each(&report, "kind"),
        json!({ "a.txt": "modified", "b.txt": "deleted", "new.txt": "added" })
    );
    assert_eq!(
        each(&report, "at_start"),
        json!({ "a.txt": true, "b.txt": true, "new.txt": false })
    );
    let hashes = each(&report, "hash");
    assert!(hashes["a.txt"].is_string() && hashes["b.txt"].is_null());

    // A commit alone changes nothing.
    commit(&sandbox);
    let after = changes(&sandbox, "s1");
    assert_eq!(each(&after, "kind"), each(&report, "kind"));
}

// SPEC-VFY-018 AC2
#[test]
fn the_first_snapshot_of_a_name_stays() {
    let sandbox = project();
    let first = take(&sandbox, "s1");
    sandbox.write("a.txt", "hidden\n");
    let second = take(&sandbox, "s1");
    assert_eq!(second["existing"], true);
    assert_eq!(second["taken_at"], first["taken_at"]);
    assert_eq!(
        each(&changes(&sandbox, "s1"), "kind"),
        json!({ "a.txt": "modified" })
    );
}

// SPEC-VFY-018 AC3, AC4, AC11
#[test]
fn what_only_a_command_changed_is_told_apart_and_runs_are_counted() {
    let sandbox = project();
    sandbox.write("a.txt", "text  \n");
    sandbox.write("b.txt", "text  \n");
    verify(&sandbox, &["run", "lint"]);
    take(&sandbox, "s1");
    let record = verify(&sandbox, &["run", "format"]);
    assert_eq!(record["changed_files_count"], 2);
    assert!(record.get("changed_files").is_none(), "{record}");
    sandbox.write("b.txt", "by hand\n");
    verify(&sandbox, &["run", "test"]);
    verify(&sandbox, &["run", "test"]);

    let report = changes(&sandbox, "s1");
    assert_eq!(
        each(&report, "during_runs_only"),
        json!({ "a.txt": true, "b.txt": false })
    );
    assert_eq!(
        each(&report, "run_commands"),
        json!({ "a.txt": ["format"], "b.txt": ["format"] })
    );
    assert_eq!(report["runs"], json!({ "format": 1, "test": 2 }));
    assert_eq!(report["runs_complete"], true);

    let status = verify(&sandbox, &["status", "test"]);
    let record = &status["commands"][0]["record"];
    assert_eq!(record["changed_files_count"], 0);
    assert!(record.get("changed_files").is_none(), "{record}");
}

// SPEC-VFY-018 AC5, AC7
#[test]
fn a_snapshot_that_cannot_be_used_is_an_error_and_a_bad_name_writes_nothing() {
    let sandbox = project();
    let error = refused(&sandbox, &["changes", "--since", "none"]);
    assert!(error.contains("no snapshot 'none'"), "{error}");
    let before = files_below(sandbox.project.parent().unwrap());
    for name in ["../x", "a/b", ".x", ""] {
        refused(&sandbox, &["snapshot", "--name", name]);
        refused(&sandbox, &["changes", "--since", name]);
    }
    assert_eq!(files_below(sandbox.project.parent().unwrap()), before);

    // Another worktree holds other work, although it shares `.handoff`.
    take(&sandbox, "s1");
    let other = sandbox.project.parent().unwrap().join("other");
    let other = other.to_str().unwrap();
    sandbox.git(&["worktree", "add", "-q", other]);
    std::os::unix::fs::symlink(
        sandbox.handoff(),
        std::path::Path::new(other).join(".handoff"),
    )
    .unwrap();
    for action in [["changes", "--since"], ["snapshot", "--name"]] {
        let error = refused(
            &sandbox,
            &[action[0], action[1], "s1", "--project-dir", other],
        );
        assert!(error.contains("was taken in"), "{error}");
    }
}

// SPEC-VFY-018 AC8
#[test]
fn only_the_oldest_snapshot_goes() {
    let sandbox = project();
    for number in 0..21 {
        take(&sandbox, &format!("s{number}"));
    }
    refused(&sandbox, &["changes", "--since", "s0"]);
    changes(&sandbox, "s1");
    changes(&sandbox, "s20");
}

// SPEC-VFY-018 AC10
#[test]
fn paths_are_relative_to_the_top_of_the_repository() {
    let sandbox = Sandbox::initialized(COMMANDS);
    sandbox.write("a.txt", "text\n");
    sandbox.write(".gitignore", "/.handoff/\n");
    let top = sandbox.project.parent().unwrap().to_path_buf();
    let name = sandbox.project.file_name().unwrap().to_str().unwrap();
    std::fs::write(top.join("outside.txt"), "x").unwrap();
    let dir = top.to_str().unwrap();
    sandbox.git(&["-C", dir, "init", "-q", "."]);
    sandbox.git(&["-C", dir, "add", "outside.txt", name]);
    sandbox.git(&["-C", dir, "commit", "-q", "-m", "x"]);
    take(&sandbox, "s1");
    sandbox.write("a.txt", "other\n");
    std::fs::write(top.join("outside.txt"), "y").unwrap();
    let report = changes(&sandbox, "s1");
    assert_eq!(report["project_prefix"], name);
    let mut expected = json!({ "outside.txt": true });
    expected[format!("{name}/a.txt")] = json!(true);
    assert_eq!(each(&report, "at_start"), expected);
}

// SPEC-VFY-015: comparing with a later moment than the snapshot
#[test]
fn a_command_after_an_edit_by_hand_says_what_it_started_from() {
    let sandbox = project();
    take(&sandbox, "s1");
    sandbox.write("a.txt", "by hand  \n");
    let by_hand = each(&changes(&sandbox, "s1"), "hash");
    verify(&sandbox, &["run", "format"]);
    let report = changes(&sandbox, "s1");
    assert_eq!(each(&report, "during_runs_only"), json!({ "a.txt": false }));
    let origins = each(&report, "run_origins");
    assert_eq!(origins["a.txt"], json!([by_hand["a.txt"]]));
}

#[test]
fn the_definitions_of_the_checks_are_those_of_verify_plan() {
    let sandbox = project();
    take(&sandbox, "s1");
    let plan = verify(&sandbox, &["plan"]);
    assert_eq!(plan["snapshots"], true);
    assert_eq!(changes(&sandbox, "s1")["definitions"], plan["definitions"]);
    let config = sandbox.handoff().join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        text.replace("lint = \"true\"", "lint = \"exit 0\""),
    )
    .unwrap();
    let now = changes(&sandbox, "s1");
    assert_ne!(now["definitions"]["lint"], plan["definitions"]["lint"]);
    assert_eq!(now["definitions"]["test"], plan["definitions"]["test"]);
    assert_eq!(now["redefined"], json!([]));

    // A run under another definition stays visible when that is put back.
    verify(&sandbox, &["run", "lint"]);
    std::fs::write(&config, text).unwrap();
    assert_eq!(changes(&sandbox, "s1")["redefined"], json!(["lint"]));
}

#[test]
fn what_a_command_put_back_is_told_from_what_somebody_did() {
    let sandbox = project();
    take(&sandbox, "s1");
    sandbox.write("a.txt", "text  \n");
    let by_hand = each(&changes(&sandbox, "s1"), "hash");
    verify(&sandbox, &["run", "format"]);
    let report = changes(&sandbox, "s1");
    assert_eq!(report["changed"], json!([]));
    assert_eq!(
        report["restored"],
        json!([{ "path": "a.txt", "run_origins": [by_hand["a.txt"]] }])
    );
}

#[test]
fn a_project_git_does_not_list_has_no_snapshots() {
    let sandbox = Sandbox::initialized(COMMANDS);
    let plan = verify(&sandbox, &["plan", "--mode", "batched"]);
    assert_eq!(plan["snapshots"], false);
    let warnings = plan["warnings"].to_string();
    assert!(warnings.contains("`batched` cannot be used here"), "{plan}");
    let quiet = verify(&sandbox, &["plan"]);
    assert!(!quiet["warnings"].to_string().contains("cannot be used"));
    refused(&sandbox, &["snapshot", "--name", "s1"]);
}

/// Other systems refuse such names.
#[cfg(target_os = "linux")]
#[test]
fn names_that_are_no_text_stay_apart() {
    use std::os::unix::ffi::OsStrExt;
    let sandbox = project();
    let file = |byte: u8| {
        let name = [b'x', byte];
        sandbox.project.join(std::ffi::OsStr::from_bytes(&name))
    };
    // Looks like the name of the next one as it is written.
    sandbox.write("x\\xff", "one");
    std::fs::write(file(0xff), "one").unwrap();
    std::fs::write(file(0xfe), "one").unwrap();
    commit(&sandbox);
    assert_eq!(take(&sandbox, "s1")["files"], 7);
    std::fs::write(file(0xfe), "two").unwrap();
    let report = changes(&sandbox, "s1");
    assert_eq!(each(&report, "at_start"), json!({ "x\\xfe": true }));
}
