//! SPEC-VFY-021 and SPEC-VFY-022: the time the checks of a session take, and
//! the other mode as a suggestion, with the real program.
#![cfg(unix)]

use serde_json::{json, Value};

use crate::support::onboarding_e2e::Sandbox;

fn ok(sandbox: &Sandbox, args: &[&str]) -> Value {
    let output = sandbox.cli(&[&["verify"], args].concat());
    assert_eq!(
        output.code, 0,
        "{args:?}: {}{}",
        output.stdout, output.stderr
    );
    output.json()
}

fn project(commands: &str) -> Sandbox {
    let sandbox = Sandbox::initialized(&format!("[commands]\n{commands}"));
    sandbox.git(&["init", "-q", "."]);
    sandbox.write("a", "a");
    sandbox
}

/// A session whose checks ran for `check` of `elapsed` seconds, written as the
/// program would have after `end`: the time itself cannot be hurried.
fn stored(sandbox: &Sandbox, sessions: &[(&str, &str, u64, u64)]) {
    let path = sandbox.handoff().join("verify/sessions.jsonl");
    let mut lines = String::new();
    let mut settings = std::collections::HashMap::new();
    for mode in ["per_developer", "batched"] {
        let _ = std::fs::remove_file(&path);
        ok(sandbox, &["session", "start", "--name", "probe"]);
        let end = ["session", "end", "--name", "probe", "--mode", mode];
        settings.insert(mode, ok(sandbox, &end));
    }
    for (name, mode, check, elapsed) in sessions {
        let mut line = settings[mode].clone();
        line["name"] = json!(name);
        line["check_ms"] = json!(check * 1000);
        line["elapsed_ms"] = json!(elapsed * 1000);
        line["usable"] = json!(true);
        line["problems"] = json!([]);
        lines += &format!("{line}\n");
    }
    std::fs::write(path, lines).unwrap();
}

fn suggestion(sandbox: &Sandbox, args: &[&str]) -> Value {
    ok(sandbox, &[&["plan"], args].concat())["suggestion"].clone()
}

const SLOW: &[(&str, &str, u64, u64)] = &[
    ("s1", "per_developer", 60, 100),
    ("s2", "per_developer", 40, 100),
    ("s3", "per_developer", 80, 100),
];

#[test]
fn spec_vfy_021_ac1_a_session_sums_up_its_runs() {
    let sandbox = project("test = \"sleep 0.2\"\nlint = \"false\"\n");
    ok(&sandbox, &["run", "test"]);
    let started = ok(&sandbox, &["session", "start", "--name", "s1"]);
    ok(&sandbox, &["run", "test"]);
    // The first start stays.
    assert_eq!(ok(&sandbox, &["session", "start", "--name", "s1"]), started);
    ok(&sandbox, &["run", "test"]);
    assert_eq!(sandbox.cli(&["verify", "run", "lint"]).code, 1);

    let args = [
        "session", "end", "--name", "s1", "--mode", "batched", "--rework", "2",
    ];
    let end = ok(&sandbox, &args);
    assert_eq!(end["mode"], "batched");
    assert_eq!(end["rework"], 2);
    assert_eq!(end["commands"]["test"]["runs"], 2, "{end:#}");
    assert_eq!(end["commands"]["lint"]["runs"], 1);
    let number = |value: &Value| value.as_u64().unwrap();
    assert!(number(&end["commands"]["test"]["duration_ms"]) >= 400);
    assert!(number(&end["check_ms"]) >= 400);
    assert!(
        number(&end["elapsed_ms"]) >= number(&end["check_ms"]),
        "{end:#}"
    );
    assert_eq!(end["usable"], true, "{end:#}");

    // The first end stays, whatever ran since.
    ok(&sandbox, &["run", "test"]);
    assert_eq!(ok(&sandbox, &args), end);
}

fn ended(sandbox: &Sandbox, name: &str, more: &[&str]) -> Value {
    let args = ["session", "end", "--name", name, "--mode", "per_developer"];
    ok(sandbox, &[&args[..], more].concat())
}

#[test]
fn what_cannot_be_compared_is_measured_and_no_ground() {
    let sandbox = project("test = \"true\"\n");
    let start = |name: &str| ok(&sandbox, &["session", "start", "--name", name]);
    start("alone");
    ok(&sandbox, &["run", "test"]);
    let alone = ended(&sandbox, "alone", &["--not-comparable", "one developer"]);
    assert_eq!(alone["problems"], json!(["one developer"]), "{alone:#}");
    assert_eq!(alone["usable"], false);
    assert_eq!(alone["rework"], Value::Null);
    assert_eq!(alone["commands"]["test"]["runs"], 1);

    // AC5, also when the later one ends first.
    start("first");
    start("second");
    ok(&sandbox, &["run", "test"]);
    assert_eq!(ended(&sandbox, "second", &[])["usable"], true);
    assert_eq!(ended(&sandbox, "first", &[])["usable"], false);
    assert_eq!(ended(&sandbox, "second", &[])["usable"], false);

    start("changed");
    ok(&sandbox, &["run", "test"]);
    let path = sandbox.handoff().join("config.toml");
    let config = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, config.replace("\"true\"", "\"true && true\"")).unwrap();
    let problems = ended(&sandbox, "changed", &[])["problems"].to_string();
    assert!(problems.contains("defined anew"), "{problems}");
}

#[test]
fn batched_is_not_suggested_where_it_cannot_run() {
    let sandbox = project("test = \"true\"\n");
    stored(&sandbox, SLOW);
    assert_eq!(suggestion(&sandbox, &[])["mode"], "batched");
    std::fs::remove_dir_all(sandbox.project.join(".git")).unwrap();
    assert_eq!(suggestion(&sandbox, &[]), Value::Null);
}

#[test]
fn spec_vfy_021_ac4_wrong_calls_write_nothing() {
    let sandbox = project("test = \"true\"\n");
    for args in [
        &["end", "--name", "s1", "--mode", "batched"][..],
        &["end", "--name", "s1"],
        &["end", "--name", "s1", "--mode", "other"],
        &["start"],
        &["start", "--name", "../x"],
        &["start", "--name", "s1", "--mode", "batched"],
        &["stop"],
        &[],
    ] {
        let output = sandbox.cli(&[&["verify", "session"], args].concat());
        assert_eq!(output.code, 2, "{args:?}: {}", output.stdout);
    }
    assert!(!sandbox.handoff().join("verify/sessions.jsonl").exists());
}

#[test]
fn spec_vfy_022_ac1_ac3_the_other_mode_is_suggested_with_numbers() {
    let sandbox = project("test = \"true\"\n");
    assert_eq!(suggestion(&sandbox, &[]), Value::Null);
    stored(&sandbox, SLOW);
    let config = std::fs::read(sandbox.handoff().join("config.toml")).unwrap();

    let found = suggestion(&sandbox, &[]);
    assert_eq!(found["mode"], "batched", "{found:#}");
    assert_eq!(found["check_share"], 0.6);
    assert_eq!(found["sessions"], json!(["s3", "s2", "s1"]));
    assert_eq!(found["check_ms"], 180_000);
    assert_eq!(found["elapsed_ms"], 300_000);
    let reason = found["reason"].as_str().unwrap();
    assert!(
        reason.contains("60%") && reason.contains("cost"),
        "{reason}"
    );
    assert_eq!(
        std::fs::read(sandbox.handoff().join("config.toml")).unwrap(),
        config
    );
    // AC6
    let given = suggestion(&sandbox, &["--mode", "per_developer"]);
    assert_eq!(given, Value::Null);
}

#[test]
fn spec_vfy_022_ac2_ac5_too_little_to_go_on_suggests_nothing() {
    for sessions in [
        &SLOW[..2],
        &[
            ("s1", "per_developer", 50, 100),
            ("s2", "per_developer", 50, 100),
            ("s3", "per_developer", 50, 100),
        ],
        &[
            SLOW[0],
            SLOW[1],
            SLOW[2],
            ("b1", "batched", 60, 100),
            ("b2", "batched", 60, 100),
            ("b3", "batched", 60, 100),
        ],
    ] {
        let sandbox = project("test = \"true\"\n");
        stored(&sandbox, sessions);
        assert_eq!(suggestion(&sandbox, &[]), Value::Null, "{sessions:?}");
    }
}

#[test]
fn spec_vfy_022_ac4_a_declined_suggestion_stays_away_until_the_settings_change() {
    let sandbox = project("test = \"true\"\n");
    stored(&sandbox, SLOW);
    let declined = ok(&sandbox, &["session", "decline"]);
    assert_eq!(declined["declined"], "batched");
    assert_eq!(suggestion(&sandbox, &[]), Value::Null);

    let path = sandbox.handoff().join("config.toml");
    let config = std::fs::read_to_string(&path).unwrap();
    let changed = config.replace("test = \"true\"", "test = \"true && true\"");
    std::fs::write(path, changed).unwrap();
    // The old times say nothing about the new command.
    assert_eq!(suggestion(&sandbox, &[]), Value::Null);
    stored(&sandbox, SLOW);
    assert_eq!(suggestion(&sandbox, &[])["mode"], "batched");
}

/// The change `/session-loop` makes when the user agrees.
#[test]
fn an_accepted_suggestion_changes_the_mode_and_no_command() {
    let sandbox = project("test = \"true\"\n");
    stored(&sandbox, SLOW);
    sandbox.server().ok(
        "handoff_update_config",
        json!({ "updates": { "commands.verification.mode": "batched" } }),
    );
    let plan = ok(&sandbox, &["plan"]);
    assert_eq!(
        plan["mode"],
        json!({ "value": "batched", "source": "config" })
    );
    assert_eq!(plan["commands"]["test"], true, "{plan:#}");
    assert_eq!(plan["suggestion"], Value::Null);
}

/// From the other side: `batched` as configured.
#[test]
fn a_batched_project_is_shown_the_default_mode() {
    let sandbox = project("test = \"true\"\n[commands.verification]\nmode = \"batched\"\n");
    let batched: Vec<_> = SLOW.iter().map(|s| (s.0, "batched", s.2, s.3)).collect();
    stored(&sandbox, &batched);
    assert_eq!(suggestion(&sandbox, &[])["mode"], "per_developer");
}
