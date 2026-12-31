//! `handoff-mcp verify run` and `verify status` with the real binary
//! (FR-V0540-002, FR-V0540-012, SPEC-VFY-001 to SPEC-VFY-005).
#![cfg(unix)]

use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{CliOutput, Sandbox};

/// Prints its arguments, one per line.
const SHOW: &str = "#!/bin/sh\nfor a in \"$@\"; do echo \"[$a]\"; done\n";

/// A project in a git repository, with `[commands]` as given.
fn project(commands: &str) -> Sandbox {
    use std::os::unix::fs::PermissionsExt;

    let sandbox = Sandbox::initialized(commands);
    sandbox.write("show.sh", SHOW);
    let show = sandbox.project.join("show.sh");
    std::fs::set_permissions(show, std::fs::Permissions::from_mode(0o755)).unwrap();
    sandbox.write("src/a.txt", "a\n");
    sandbox.write(".gitignore", "/out/\n/.handoff/\n");
    sandbox.git(&["init", "-q", "."]);
    commit(&sandbox);
    sandbox
}

fn commit(sandbox: &Sandbox) {
    sandbox.git(&["add", "-A"]);
    sandbox.git(&["commit", "-q", "-m", "x"]);
}

fn status(sandbox: &Sandbox, names: &[&str]) -> (Value, i32) {
    let output = sandbox.cli(&[&["verify", "status"], names].concat());
    (output.json(), output.code)
}

/// `(state, reasons)` of the only command in a status.
fn state(report: &Value) -> (String, Vec<String>) {
    let command = &report["commands"][0];
    (
        command["state"].as_str().unwrap().to_string(),
        command["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap().to_string())
            .collect(),
    )
}

fn records(sandbox: &Sandbox) -> Vec<Value> {
    std::fs::read_to_string(sandbox.handoff().join("verify/runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn error_of(output: &CliOutput) -> String {
    assert_eq!(output.code, 2, "{}", output.stdout);
    output.json()["error"].as_str().unwrap().to_string()
}

// FR-V0540-012 AC1
#[test]
fn a_run_is_reported_and_recorded() {
    let sandbox =
        project("[commands]\ntest = \"echo out; echo err >&2; exit 4\"\nlint = \"true\"\n");
    let output = sandbox.cli(&["verify", "run", "test"]);
    assert_eq!(output.code, 1);
    let record = output.json();
    assert_eq!(record["command"], "test");
    assert_eq!(record["command_line"], "echo out; echo err >&2; exit 4");
    assert_eq!(record["status"], "failed");
    assert_eq!(record["exit_code"], 4);
    assert_eq!(record["output_tail"], "out\nerr");
    assert_eq!(record["targets"], json!([]));
    assert_eq!(record["tree"].as_str().unwrap().len(), 40);
    assert_eq!(record["warnings"], json!([]));
    assert_eq!(record["tree_changed_during_run"], false);
    let time =
        |key: &str| chrono::DateTime::parse_from_rfc3339(record[key].as_str().unwrap()).unwrap();
    assert!(time("started_at") <= time("finished_at"));
    assert!(record["duration_ms"].is_u64());
    assert!(output.stderr.contains("running test"), "{}", output.stderr);

    assert_eq!(sandbox.cli(&["verify", "run", "lint"]).code, 0);
    let recorded = records(&sandbox);
    assert_eq!(recorded.len(), 2);
    // The file keeps the list of changed files, the answer their number.
    let mut kept = recorded[0].clone();
    // An empty list is left out.
    assert!(kept.get("changed_files").is_none(), "{kept}");
    kept["changed_files_count"] = json!(0);
    assert_eq!(kept, record);
}

// FR-V0540-002 AC1, AC4
#[test]
fn targets_reach_the_scoped_test_as_single_arguments() {
    let sandbox = project(
        "[commands]\ntest = \"exit 9\"\ntest_scoped = [\"./show.sh\", \"-q\", \"{targets}\"]\n",
    );
    let odd = "a b; touch pwned $(touch pwned) `touch pwned` 'x' \"y\" *";
    let output = sandbox.cli(&[
        "verify",
        "run",
        "test_scoped",
        "--target",
        odd,
        "--target",
        "日本 語",
    ]);
    assert_eq!(output.code, 0, "{}", output.stdout);
    let record = output.json();
    assert_eq!(record["output_tail"], format!("[-q]\n[{odd}]\n[日本 語]"));
    assert_eq!(record["targets"], json!([odd, "日本 語"]));
    assert_eq!(record["substituted_for"], Value::Null);
    assert!(!sandbox.project.join("pwned").exists());

    let error = error_of(&sandbox.cli(&["verify", "run", "test_scoped", "--target=--config=x"]));
    assert!(error.contains("starts with '-'"), "{error}");
    error_of(&sandbox.cli(&["verify", "run", "test_scoped"]));
    assert_eq!(records(&sandbox).len(), 1, "a refused run leaves no record");
}

#[test]
fn one_failing_target_does_not_keep_the_others_from_running() {
    let sandbox = project(
        "[commands]\ntest_scoped = [\"sh\", \"-c\", \"echo ran >> out/log; test $1 != bad\", \"sh\", \"{target}\"]\n",
    );
    std::fs::create_dir(sandbox.project.join("out")).unwrap();
    let output = sandbox.cli(&[
        "verify",
        "run",
        "test_scoped",
        "--target",
        "a",
        "--target",
        "bad",
        "--target",
        "c",
    ]);
    assert_eq!(output.code, 1);
    let record = output.json();
    assert_eq!(record["exit_code"], 1);
    assert_eq!(record["output_tail"], "== bad\n");
    let log = std::fs::read_to_string(sandbox.project.join("out/log")).unwrap();
    assert_eq!(log.lines().count(), 3);
    assert_eq!(records(&sandbox).len(), 1);
}

// FR-V0540-002 AC3
#[test]
fn without_a_scoped_test_the_whole_one_runs_and_counts_as_such() {
    let sandbox = project("[commands]\ntest = \"true\"\n");
    let output = sandbox.cli(&["verify", "run", "test_scoped", "--target", "a"]);
    let record = output.json();
    assert_eq!(record["command"], "test");
    assert_eq!(record["substituted_for"], "test_scoped");
    let (report, code) = status(&sandbox, &["test"]);
    assert_eq!((report["ok"].clone(), code), (json!(true), 0));
}

// FR-V0540-002 AC2
#[test]
fn saving_a_wrong_scoped_test_warns() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let mut save = |updates: Value| {
        let answer = server.request(
            "tools/call",
            json!({ "name": "handoff_update_config",
                    "arguments": { "project_dir": sandbox.project, "updates": updates } }),
        );
        answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let reply = save(json!({ "commands.test_scoped": ["npm", "test"] }));
    assert!(reply.contains("Warning [INVALID_TEST_SCOPED]"), "{reply}");
    let reply = save(json!({ "commands.test_scoped": "npm test {target}" }));
    assert!(reply.contains("Warning [INVALID_TEST_SCOPED]"), "{reply}");
    let reply =
        save(json!({ "commands.test_scoped": ["npm", "test", "{target}"], "commands.env.A": "1" }));
    assert!(!reply.contains("Warning"), "{reply}");
    let config = std::fs::read_to_string(sandbox.handoff().join("config.toml")).unwrap();
    assert!(
        config.contains("{target}") && config.contains("A = \"1\""),
        "{config}"
    );
}

// SPEC-VFY-002 AC2
#[test]
fn variables_are_passed_and_only_their_names_are_kept() {
    let sandbox = project(
        "[commands]\ntest = \"test \\\"$A0_SECRET\\\" = hunter2\"\n\n[commands.env]\nA0_SECRET = \"hunter2\"\n",
    );
    let output = sandbox.cli(&["verify", "run", "test"]);
    assert_eq!(output.code, 0, "{}", output.stdout);
    let record = output.json();
    assert_eq!(record["env"], json!(["A0_SECRET"]));
    let mut kept = record.clone();
    kept["command_line"] = Value::Null;
    assert!(!kept.to_string().contains("hunter2"));
    assert!(
        !output.stderr.contains("\"A0_SECRET\":"),
        "{}",
        output.stderr
    );
}

// FR-V0540-012 AC5
#[test]
fn a_run_that_takes_too_long_is_stopped_with_its_children() {
    // The child outlives the shell and writes only after the run is over. A
    // loaded machine may not have started it yet when the time is up; then a
    // new project gets more time.
    let attempt = |seconds: u64| {
        let sandbox = project(
            "[commands]\ntest = \"(touch out/began; while test ! -e out/go; do sleep 0.1; done; touch out/alive) & sleep 600\"\n",
        );
        std::fs::create_dir(sandbox.project.join("out")).unwrap();
        let start = Instant::now();
        let deadline = SystemTime::now() + Duration::from_secs(seconds);
        let output = sandbox.cli(&["verify", "run", "test", "--timeout", &seconds.to_string()]);
        assert!(start.elapsed() < crate::support::wait::ANSWER);
        sandbox.write("out/go", "");
        std::fs::metadata(sandbox.project.join("out/began"))
            .is_ok_and(|m| m.modified().unwrap() < deadline)
            .then_some((sandbox, output))
    };
    let (sandbox, output) = [1, 10, 60]
        .into_iter()
        .find_map(attempt)
        .expect("the child did not start within a minute");
    assert_eq!(output.code, 3, "{}", output.stdout);
    let record = output.json();
    assert_eq!(record["status"], "timed_out");
    assert_eq!(record["exit_code"], Value::Null);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!sandbox.project.join("out/alive").exists());
    let (report, code) = status(&sandbox, &["test"]);
    assert_eq!(state(&report).0, "fresh");
    assert_eq!((report["ok"].clone(), code), (json!(false), 1));
}

#[test]
fn a_program_that_does_not_exist_is_an_error_not_a_failure() {
    let sandbox =
        project("[commands]\ntest_scoped = [\"handoff-no-such-program\", \"{targets}\"]\n");
    let output = sandbox.cli(&["verify", "run", "test_scoped", "--target", "a"]);
    assert_eq!(output.code, 2, "{}", output.stdout);
    assert_eq!(output.json()["status"], "error");
}

// FR-V0540-012 AC3
#[test]
fn a_record_is_stale_once_the_files_change_and_not_after_a_commit() {
    let sandbox = project("[commands]\ntest = \"true\"\n");
    sandbox.write("src/a.txt", "edited\n");
    sandbox.write("src/new.txt", "new\n");
    assert_eq!(sandbox.cli(&["verify", "run", "test"]).code, 0);
    let (report, code) = status(&sandbox, &[]);
    assert_eq!((state(&report).0.as_str(), code), ("fresh", 0));
    assert_eq!(report["ok"], true);

    commit(&sandbox);
    sandbox.write("out/ignored", "x");
    sandbox.write(".handoff/other", "x");
    assert_eq!(
        status(&sandbox, &[]).1,
        0,
        "a commit and ignored files do not count"
    );

    sandbox.write("src/new.txt", "changed\n");
    let (report, code) = status(&sandbox, &["test"]);
    assert_eq!(code, 1);
    assert_eq!(
        state(&report),
        ("stale".into(), vec!["tree_changed".into()])
    );

    sandbox.write("src/new.txt", "new\n");
    assert_eq!(status(&sandbox, &["test"]).1, 0, "the same content again");
    sandbox.write("src/untracked.txt", "x\n");
    assert_eq!(status(&sandbox, &["test"]).1, 1);
}

// FR-V0540-012 AC8
#[test]
fn a_record_is_stale_once_the_command_or_a_variable_changes() {
    let sandbox = project("[commands]\ntest = \"true\"\n\n[commands.env]\nA = \"1\"\n");
    let config = sandbox.handoff().join("config.toml");
    let first = std::fs::read_to_string(&config).unwrap();
    sandbox.cli(&["verify", "run", "test"]);
    assert_eq!(status(&sandbox, &["test"]).1, 0);
    for (from, to) in [
        ("test = \"true\"", "test = \"true \""),
        ("A = \"1\"", "A = \"2\""),
        ("test = \"true\"", ""),
    ] {
        std::fs::write(&config, first.replace(from, to)).unwrap();
        let (report, code) = status(&sandbox, &["test"]);
        assert_eq!(code, 1);
        assert_eq!(
            state(&report),
            ("stale".into(), vec!["command_changed".into()])
        );
    }
    std::fs::write(&config, first).unwrap();
    assert_eq!(status(&sandbox, &["test"]).1, 0);
}

// SPEC-VFY-005 AC2
#[test]
fn a_run_during_which_a_file_changed_does_not_hold() {
    let sandbox = project("[commands]\nformat = \"echo formatted > src/a.txt\"\n");
    let output = sandbox.cli(&["verify", "run", "format"]);
    assert_eq!(output.code, 0);
    assert_eq!(output.json()["tree_changed_during_run"], true);
    let (report, _) = status(&sandbox, &["format"]);
    let (now, reasons) = state(&report);
    assert_eq!(now, "stale");
    assert!(reasons.contains(&"changed_during_run".to_string()));
    // Nothing left to format.
    sandbox.cli(&["verify", "run", "format"]);
    assert_eq!(status(&sandbox, &["format"]).1, 0);
}

// SPEC-VFY-002 AC1, SPEC-VFY-005 AC1
#[test]
fn a_worktree_is_checked_itself_and_has_records_of_its_own() {
    let sandbox = project(
        "[commands]\ntest = \"grep -q good src/a.txt && test -z \\\"$CLAUDE_PROJECT_DIR\\\"\"\n",
    );
    sandbox.write("src/a.txt", "good\n");
    commit(&sandbox);
    let worktree = sandbox.project.parent().unwrap().join("wt");
    sandbox.git(&[
        "worktree",
        "add",
        "-q",
        worktree.to_str().unwrap(),
        "-b",
        "wt",
    ]);
    let there = |args: &[&str]| {
        Sandbox::output(
            sandbox
                .command()
                .current_dir(&worktree)
                // As an agent in a worktree has it.
                .env("CLAUDE_PROJECT_DIR", &sandbox.project)
                .args(args),
        )
    };
    assert_eq!(sandbox.cli(&["verify", "run", "test"]).code, 0);
    let missing = there(&["verify", "status", "test"]);
    assert_eq!(
        state(&missing.json()).0,
        "missing",
        "the content is the same"
    );
    assert_eq!(missing.code, 1);

    assert_eq!(there(&["verify", "run", "test"]).code, 0);
    std::fs::write(worktree.join("src/a.txt"), "broken\n").unwrap();
    let run = there(&["verify", "run", "test"]);
    assert_eq!(run.code, 1, "the files of the worktree were tested");
    assert_eq!(run.json()["worktree"], json!(worktree));
    assert_eq!(
        status(&sandbox, &["test"]).1,
        0,
        "the other record still holds"
    );
}

#[test]
fn without_a_repository_a_run_works_and_its_record_proves_nothing() {
    let sandbox = Sandbox::initialized("[commands]\ntest = \"true\"\n");
    let output = sandbox.cli(&["verify", "run", "test"]);
    assert_eq!(output.code, 0);
    let record = output.json();
    assert_eq!(record["tree"], Value::Null);
    assert_eq!(record["tree_changed_during_run"], false);
    assert_eq!(record["warnings"].as_array().unwrap().len(), 1);
    let (report, code) = status(&sandbox, &["test"]);
    assert_eq!((state(&report).0.as_str(), code), ("unknown", 1));
}

#[test]
fn nothing_to_show_is_not_ok() {
    let sandbox = project("[commands]\ntest = \"true\"\n");
    let (report, code) = status(&sandbox, &[]);
    assert_eq!((report["ok"].clone(), code), (json!(false), 1));
    assert_eq!(report["commands"], json!([]));
}

#[test]
fn a_failure_of_one_target_counts_until_it_is_repeated() {
    let sandbox = project("[commands]\ntest_scoped = [\"grep\", \"-q\", \"a\", \"{targets}\"]\n");
    sandbox.write("src/b.txt", "b\n");
    let run = |target: &str| {
        sandbox
            .cli(&["verify", "run", "test_scoped", "--target", target])
            .code
    };
    assert_eq!(run("src/b.txt"), 1);
    // A pass of another command does not make up for it.
    let config = sandbox.handoff().join("config.toml");
    let first = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, first.replace("\"grep\"", "\"echo\"")).unwrap();
    assert_eq!(run("src/b.txt"), 0);
    std::fs::write(&config, first).unwrap();
    assert_eq!(run("src/a.txt"), 0);
    let (report, code) = status(&sandbox, &["test_scoped"]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        report["commands"][0]["record"]["targets"],
        json!(["src/b.txt"])
    );
    sandbox.write("src/b.txt", "a\n");
    assert_eq!(run("src/a.txt"), 0);
    assert_eq!(run("src/b.txt"), 0);
    assert_eq!(status(&sandbox, &["test_scoped"]).1, 0);
}

#[test]
fn an_interrupted_run_stops_its_command_and_replaces_the_older_pass() {
    let sandbox =
        project("[commands]\ntest = \"test ! -e out/slow || { touch out/began; while test ! -e out/go; do sleep 0.1; done; touch out/alive; }\"\n");
    std::fs::create_dir(sandbox.project.join("out")).unwrap();
    assert_eq!(sandbox.cli(&["verify", "run", "test"]).code, 0);
    assert_eq!(status(&sandbox, &["test"]).1, 0);
    sandbox.write("out/slow", "");
    let mut child = sandbox
        .command()
        .args(["verify", "run", "test"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait_for(&sandbox.project.join("out/began"));
    // Only this process, as an agent does that gives up on it.
    let killed = std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(child.wait().unwrap().signal(), Some(15));
    sandbox.write("out/go", "");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!sandbox.project.join("out/alive").exists());
    let (report, code) = status(&sandbox, &["test"]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(report["commands"][0]["status"], "running");
}

fn wait_for(path: &std::path::Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(
            start.elapsed() < crate::support::wait::ANSWER,
            "{} never appeared",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Starts `verify run test` in a process group of its own and sends it SIGINT
/// once `wait` returns, as Ctrl-C does. Returns the signal that ended handoff-mcp.
fn interrupt(sandbox: &Sandbox, wait: impl FnOnce()) -> Option<i32> {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let mut child = sandbox
        .command()
        .args(["verify", "run", "test"])
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait();
    let killed = std::process::Command::new("sh")
        .args(["-c", &format!("kill -INT -{}", child.id())])
        .status()
        .unwrap();
    assert!(killed.success());
    child.wait().unwrap().signal()
}

#[test]
fn a_command_that_ends_well_when_interrupted_has_not_passed() {
    let sandbox = project(
        "[commands]\ntest = \"trap 'exit 0' INT TERM; touch out/began; sleep 600 & wait; exit 1\"\n",
    );
    std::fs::create_dir(sandbox.project.join("out")).unwrap();
    let began = sandbox.project.join("out/began");
    assert_eq!(interrupt(&sandbox, || wait_for(&began)), Some(2));
    assert!(sandbox.project.join("out/began").exists());
    let (report, code) = status(&sandbox, &["test"]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(report["commands"][0]["status"], "running");
}

#[test]
fn a_signal_before_the_command_starts_keeps_it_from_starting() {
    let sandbox = project("[commands]\ntest = \"touch out/began\"\n");
    std::fs::create_dir(sandbox.project.join("out")).unwrap();
    // Takes a while to read, but no space.
    let large = std::fs::File::create(sandbox.project.join("large")).unwrap();
    large.set_len(64 << 30).unwrap();
    let start = Instant::now();
    assert_eq!(
        interrupt(&sandbox, || std::thread::sleep(Duration::from_millis(500))),
        Some(2)
    );
    assert!(
        start.elapsed() < Duration::from_secs(60),
        "{:?}",
        start.elapsed()
    );
    assert!(!sandbox.project.join("out/began").exists());
}

#[test]
fn nothing_runs_when_it_cannot_be_recorded() {
    let sandbox = project("[commands]\ntest = \"touch out-ran\"\n");
    sandbox.write(".handoff/verify", "a file in the way");
    let error = error_of(&sandbox.cli(&["verify", "run", "test"]));
    assert!(error.contains("nothing was run"), "{error}");
    assert!(!sandbox.project.join("out-ran").exists());
}

#[test]
fn a_project_its_repository_ignores_is_never_fresh() {
    let sandbox = project("[commands]\ntest = \"true\"\n");
    sandbox.write("inner/a", "a");
    sandbox.write(".gitignore", "*\n");
    let inner = sandbox.project.join("inner");
    let inside = |args: &[&str]| Sandbox::output(sandbox.command().current_dir(&inner).args(args));
    std::fs::create_dir(inner.join(".handoff")).unwrap();
    std::fs::copy(
        sandbox.handoff().join("config.toml"),
        inner.join(".handoff/config.toml"),
    )
    .unwrap();
    assert_eq!(inside(&["verify", "run", "test"]).code, 0);
    let report = inside(&["verify", "status", "test"]);
    assert_eq!(report.code, 1);
    assert_eq!(state(&report.json()).0, "unknown");
}

// SPEC-VFY-005 AC3
#[test]
fn runs_that_end_together_are_all_recorded() {
    let sandbox = project("[commands]\ntest = \"true\"\n");
    let children: Vec<_> = (0..6)
        .map(|_| {
            sandbox
                .command()
                .args(["verify", "run", "test"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    assert_eq!(records(&sandbox).len(), 6);
}

#[test]
fn a_mistake_is_an_error_and_runs_nothing() {
    let sandbox = project("[commands]\ntest = \"touch out-ran\"\n");
    for (args, part) in [
        (vec!["verify"], "say what to do"),
        (vec!["verify", "test"], "unknown action"),
        (vec!["verify", "run"], "name the command"),
        (
            vec!["verify", "run", "build"],
            "`[commands] build` is not defined (defined: test)",
        ),
        (
            vec!["verify", "run", "test", "--target", "a"],
            "only `test_scoped` takes targets",
        ),
        (
            vec!["verify", "run", "test", "--tiemout", "5"],
            "unknown argument",
        ),
        (
            vec!["verify", "run", "test", "--project-dir", "/no/such/dir"],
            "Invalid project path",
        ),
    ] {
        let error = error_of(&sandbox.cli(&args));
        assert!(error.contains(part), "{args:?}: {error}");
    }
    assert!(!sandbox.project.join("out-ran").exists());
    let help = sandbox.cli(&["verify", "--help"]);
    assert_eq!(help.code, 0);
    assert!(help.stdout.contains("verify status"), "{}", help.stdout);
}
