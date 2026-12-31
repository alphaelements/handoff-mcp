//! SPEC-VFY-016 AC4: a `batched` session on a Rust, a TypeScript and a Python
//! sample. The workflow is the shipped one and `handoff-mcp verify` is the real
//! one; only the agents are fakes, and only the configuration of the project
//! tells the samples apart.
#![cfg(unix)]

use std::process::{Command, Stdio};

use serde_json::{json, Value};

use crate::support::onboarding_e2e::Sandbox;

const WORKFLOW: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/plugin-task-loop/workflows/session-execute.js"
);
const HARNESS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/integration/fixtures/verify_batched_harness.mjs"
);

/// A language: how its project is configured, what it starts with, and what
/// the two developers write.
struct Sample {
    tools: &'static [&'static str],
    commands: &'static str,
    /// Stubs, and a test that the change of developer A must not break.
    start: &'static [(&'static str, &'static str)],
    add: &'static [(&'static str, &'static str)],
    mul: &'static [(&'static str, &'static str)],
    /// Passes its own test and breaks the one that was there.
    broken_add: (&'static str, &'static str),
    targets: [&'static str; 2],
}

const CARGO: Sample = Sample {
    tools: &["node", "cargo"],
    commands: "typecheck = \"cargo check --offline\"\n\
               test = \"cargo test --offline\"\n\
               test_scoped = [\"cargo\", \"test\", \"--offline\", \"{target}\"]\n",
    start: &[
        (".gitignore", "/.handoff/\n/target/\n/Cargo.lock\n"),
        (
            "Cargo.toml",
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
        ),
        ("src/lib.rs", "pub mod add;\npub mod mul;\n"),
        ("src/add.rs", "pub fn add(_a: i32, _b: i32) -> i32 {\n    0\n}\n"),
        ("src/mul.rs", "pub fn mul(_a: i32, _b: i32) -> i32 {\n    0\n}\n"),
        (
            "tests/guard.rs",
            "#[test]\nfn nothing_added_to_nothing() {\n    assert_eq!(sample::add::add(0, 0), 0);\n}\n",
        ),
    ],
    add: &[(
        "src/add.rs",
        "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n#[cfg(test)]\nmod t {\n    #[test]\n    \
         fn adds() {\n        assert_eq!(super::add(2, 3), 5);\n    }\n}\n",
    )],
    mul: &[(
        "src/mul.rs",
        "pub fn mul(a: i32, b: i32) -> i32 {\n    a * b\n}\n\n#[cfg(test)]\nmod t {\n    #[test]\n    \
         fn multiplies() {\n        assert_eq!(super::mul(2, 3), 6);\n    }\n}\n",
    )],
    broken_add: (
        "src/add.rs",
        "pub fn add(a: i32, b: i32) -> i32 {\n    if a == 0 { 1 } else { a + b }\n}\n\n#[cfg(test)]\n\
         mod t {\n    #[test]\n    fn adds() {\n        assert_eq!(super::add(2, 3), 5);\n    }\n}\n",
    ),
    targets: ["add::", "mul::"],
};

const TYPESCRIPT: Sample = Sample {
    tools: &["node"],
    commands: "test = \"node --test test/*.test.ts\"\n\
               test_scoped = [\"node\", \"--test\", \"{targets}\"]\n",
    start: &[
        (".gitignore", "/.handoff/\n"),
        ("package.json", "{ \"type\": \"module\" }\n"),
        (
            "src/add.ts",
            "export function add(_a: number, _b: number): number {\n  return 0;\n}\n",
        ),
        (
            "src/mul.ts",
            "export function mul(_a: number, _b: number): number {\n  return 0;\n}\n",
        ),
        (
            "test/guard.test.ts",
            "import assert from 'node:assert/strict';\nimport { test } from 'node:test';\n\
             import { add } from '../src/add.ts';\n\
             test('nothing added to nothing', () => assert.equal(add(0, 0), 0));\n",
        ),
    ],
    add: &[
        (
            "src/add.ts",
            "export function add(a: number, b: number): number {\n  return a + b;\n}\n",
        ),
        (
            "test/add.test.ts",
            "import assert from 'node:assert/strict';\nimport { test } from 'node:test';\n\
             import { add } from '../src/add.ts';\ntest('adds', () => assert.equal(add(2, 3), 5));\n",
        ),
    ],
    mul: &[
        (
            "src/mul.ts",
            "export function mul(a: number, b: number): number {\n  return a * b;\n}\n",
        ),
        (
            "test/mul.test.ts",
            "import assert from 'node:assert/strict';\nimport { test } from 'node:test';\n\
             import { mul } from '../src/mul.ts';\ntest('multiplies', () => assert.equal(mul(2, 3), 6));\n",
        ),
    ],
    broken_add: (
        "src/add.ts",
        "export function add(a: number, b: number): number {\n  return a === 0 ? 1 : a + b;\n}\n",
    ),
    targets: ["test/add.test.ts", "test/mul.test.ts"],
};

const PYTHON: Sample = Sample {
    tools: &["node", "python3"],
    commands: "lint = \"python3 -B -c 'import ast, pathlib; [ast.parse(p.read_text()) for p in pathlib.Path().rglob(\\\"*.py\\\")]'\"\n\
               test = \"python3 -B -m unittest discover -s tests -t .\"\n\
               test_scoped = [\"python3\", \"-B\", \"-m\", \"unittest\", \"{targets}\"]\n",
    start: &[
        (".gitignore", "/.handoff/\n__pycache__/\n"),
        ("add.py", "def add(a, b):\n    return 0\n"),
        ("mul.py", "def mul(a, b):\n    return 0\n"),
        ("tests/__init__.py", ""),
        (
            "tests/test_guard.py",
            "import unittest\nfrom add import add\n\n\nclass Guard(unittest.TestCase):\n    \
             def test_nothing_added_to_nothing(self):\n        self.assertEqual(add(0, 0), 0)\n",
        ),
    ],
    add: &[
        ("add.py", "def add(a, b):\n    return a + b\n"),
        (
            "tests/test_add.py",
            "import unittest\nfrom add import add\n\n\nclass Add(unittest.TestCase):\n    \
             def test_adds(self):\n        self.assertEqual(add(2, 3), 5)\n",
        ),
    ],
    mul: &[
        ("mul.py", "def mul(a, b):\n    return a * b\n"),
        (
            "tests/test_mul.py",
            "import unittest\nfrom mul import mul\n\n\nclass Mul(unittest.TestCase):\n    \
             def test_multiplies(self):\n        self.assertEqual(mul(2, 3), 6)\n",
        ),
    ],
    broken_add: (
        "add.py",
        "def add(a, b):\n    return 1 if a == 0 else a + b\n",
    ),
    targets: ["tests.test_add", "tests.test_mul"],
};

/// What a session left behind.
struct Session {
    result: Value,
    calls: Vec<String>,
    targets: Value,
    records: Vec<Value>,
}

impl Session {
    fn record(&self, id: &Value) -> &Value {
        self.records
            .iter()
            .find(|record| record["id"] == *id)
            .unwrap_or_else(|| panic!("no record {id} in {:?}", self.records))
    }
}

/// `program` with the environment of the sandbox, which `handoff-mcp verify`
/// inherits from the harness, and with the build output kept inside it.
fn tool_in(sandbox: &Sandbox, program: &str) -> Command {
    let mut command = crate::support::binary::command(program);
    for (name, value) in sandbox.command().get_envs() {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    command
        .current_dir(&sandbox.project)
        // Set by whoever runs these tests.
        .env_remove("CARGO_TARGET_DIR")
        .env("CARGO_HOME", sandbox.base().join("cargo-home"));
    command
}

/// What goes wrong in a session.
#[derive(Default)]
struct Trouble {
    break_the_suite: bool,
    /// The tester repairs that; whether it reports the file.
    repair: Option<bool>,
    /// A file changed behind everybody's back, after the comparison.
    late: bool,
    /// The definition of `test`, replaced after the comparison.
    redefine: bool,
    /// The tester reports that it changed what a test expects.
    test_change: bool,
}

/// Runs a `batched` session with two developers on `sample`; `None` when a
/// tool is missing.
fn session(sample: &Sample, trouble: Trouble) -> Option<Session> {
    let sandbox = Sandbox::initialized(&format!(
        "[commands]\n{}\n[commands.verification]\nmode = \"batched\"\n",
        sample.commands
    ));
    // Asked as the sample will run them: with the home of the sandbox.
    for tool in sample.tools {
        let answers = tool_in(&sandbox, tool)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|output| output.status.success());
        if !answers {
            eprintln!("SKIPPED: `{tool} --version` does not work here");
            return None;
        }
    }
    for (name, text) in sample.start {
        sandbox.write(name, text);
    }
    sandbox.git(&["init", "-q", "."]);
    sandbox.git(&["add", "-A"]);
    sandbox.git(&["commit", "-q", "-m", "start"]);
    let mut server = sandbox.server();
    for title in ["add", "mul"] {
        server.ok("handoff_update_task", json!({ "task": { "title": title } }));
    }
    drop(server);

    let plan = sandbox.cli(&["verify", "plan", "--task", "t1", "--task", "t2"]);
    assert_eq!(plan.code, 0, "{}", plan.stdout);
    let mut add: serde_json::Map<String, Value> = sample
        .add
        .iter()
        .map(|(name, text)| (name.to_string(), json!(text)))
        .collect();
    if trouble.break_the_suite {
        let (name, text) = sample.broken_add;
        add.insert(name.to_string(), json!(text));
    }
    let mul: serde_json::Map<String, Value> = sample
        .mul
        .iter()
        .map(|(name, text)| (name.to_string(), json!(text)))
        .collect();
    let job = sandbox.base().join("job.json");
    let (path, right) = sample.add[0];
    let mut text = json!({
        "workflow": WORKFLOW,
        "handoff": env!("CARGO_BIN_EXE_handoff-mcp"),
        "project": sandbox.project,
        "verification": plan.json(),
        "max_rounds": 1,
        "developers": {
            "A": { "task": "t1", "files": add, "targets": [sample.targets[0]] },
            "B": { "task": "t2", "files": mul, "targets": [sample.targets[1]] },
        },
    });
    if let Some(declare) = trouble.repair {
        text["repair"] = json!({ path: right });
        text["declare"] = json!(declare);
    }
    if trouble.late {
        text["late"] = json!({ path: format!("{right}\n") });
    }
    if trouble.redefine {
        let config = std::fs::read_to_string(sandbox.handoff().join("config.toml")).unwrap();
        let weak = config.replace("test = \"node --test", "test = \"true || node --test");
        assert_ne!(weak, config);
        text["late"] = json!({ ".handoff/config.toml": weak });
    }
    if trouble.test_change {
        text["test_changes"] =
            json!([{ "file": "test/add.test.ts", "change": "5 to 6", "reason": "wrong" }]);
    }
    std::fs::write(&job, text.to_string()).unwrap();

    let mut node = tool_in(&sandbox, "node");
    let output = Sandbox::output(node.arg(HARNESS).arg(&job));
    assert_eq!(output.code, 0, "{}{}", output.stdout, output.stderr);
    let report = output.json();
    let records = std::fs::read_to_string(sandbox.handoff().join("verify/runs.jsonl"))
        .expect("the runs are recorded")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    Some(Session {
        result: report["result"].clone(),
        calls: serde_json::from_value(report["calls"].clone()).unwrap(),
        targets: report["targets"].clone(),
        records,
    })
}

fn completes(sample: &Sample) {
    let Some(session) = session(sample, Trouble::default()) else {
        return;
    };
    let result = &session.result;
    assert_eq!(result["passed"], true, "{result:#}\n{:?}", session.records);
    assert_eq!(result["verification"]["mode"], "batched");
    assert_eq!(result["verification"]["source"], "config");
    assert_eq!(result["final_check"]["ok"], true, "{result:#}");
    assert_eq!(result["verification"]["state"], "verified", "{result:#}");
    assert_eq!(result["verification"]["undeclared_changes"], json!([]));
    assert_eq!(session.targets, json!(sample.targets));
    let launched: Vec<&str> = session
        .calls
        .iter()
        .map(String::as_str)
        .filter(|label| !label.starts_with("spec-") && !label.starts_with("closer"))
        .collect();
    assert_eq!(
        launched,
        ["dev:A", "dev:B", "tester", "change-check", "final-check"]
    );
    let whole = session.record(&result["final_check"]["record_id"]);
    assert_eq!(whole["command"], "test");
    assert_eq!(whole["status"], "passed", "{whole}");
    for record in &session.records {
        assert_eq!(record["status"], "passed", "{record}");
    }
    let scoped = session
        .records
        .iter()
        .find(|record| record["command"] == "test_scoped")
        .expect("the affected tests ran");
    assert_eq!(scoped["targets"], json!(sample.targets));
    let whole_runs = session.records.iter().filter(|r| r["command"] == "test");
    assert_eq!(
        whole_runs.count(),
        1,
        "the final check finds the record fresh"
    );
}

fn fails_with_the_suite(sample: &Sample) {
    let broken = Trouble {
        break_the_suite: true,
        ..Trouble::default()
    };
    let Some(session) = session(sample, broken) else {
        return;
    };
    let result = &session.result;
    assert_eq!(result["passed"], false, "{result:#}\n{:?}", session.records);
    assert_ne!(result["final_check"]["ok"], true, "{result:#}");
    let status_of = |command: &str| {
        session
            .records
            .iter()
            .filter(|record| record["command"] == command)
            .map(|record| record["status"].clone())
            .next_back()
    };
    // The affected tests pass; the whole suite is what shows the damage.
    assert_eq!(status_of("test_scoped"), Some(json!("passed")));
    assert_eq!(status_of("test"), Some(json!("failed")));
}

#[test]
fn a_cargo_project_completes_a_batched_session() {
    completes(&CARGO);
}

#[test]
fn a_typescript_project_completes_a_batched_session() {
    completes(&TYPESCRIPT);
}

#[test]
fn a_python_project_completes_a_batched_session() {
    completes(&PYTHON);
}

#[test]
fn a_batched_session_does_not_pass_while_the_suite_fails() {
    fails_with_the_suite(&PYTHON);
}

#[test]
fn the_tester_fixes_the_suite_and_an_unreported_fix_is_reviewed() {
    for declare in [true, false] {
        let Some(session) = session(
            &TYPESCRIPT,
            Trouble {
                break_the_suite: true,
                repair: Some(declare),
                ..Trouble::default()
            },
        ) else {
            return;
        };
        let result = &session.result;
        assert_eq!(result["passed"], true, "{result:#}");
        assert_eq!(result["verification"]["fix_count"], 1);
        assert_eq!(result["verification"]["state"], "verified");
        let undeclared = if declare {
            json!([])
        } else {
            json!(["src/add.ts"])
        };
        assert_eq!(result["verification"]["undeclared_changes"], undeclared);
        // The profile has no review: only what nobody reported asks for one.
        let reviewed = session.calls.iter().any(|label| label == "reviewer");
        assert_eq!(reviewed, !declare);
        let developers = session.calls.iter().filter(|l| l.starts_with("dev:"));
        assert_eq!(developers.count(), 2, "{:?}", session.calls);
    }
}

#[test]
fn a_change_after_the_comparison_that_nobody_reported_fails_the_session() {
    let Some(session) = session(
        &TYPESCRIPT,
        Trouble {
            late: true,
            ..Trouble::default()
        },
    ) else {
        return;
    };
    let result = &session.result;
    assert_eq!(result["passed"], false, "{result:#}");
    let reason = result["final_check"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("nobody reported it: src/add.ts"),
        "{reason}"
    );
}

#[test]
fn a_test_command_replaced_during_the_session_does_not_pass_it() {
    let trouble = Trouble {
        redefine: true,
        ..Trouble::default()
    };
    let Some(session) = session(&TYPESCRIPT, trouble) else {
        return;
    };
    let result = &session.result;
    // The new command passes, which is why its record must not count.
    assert_eq!(session.records.last().unwrap()["status"], "passed");
    assert_eq!(result["passed"], false, "{result:#}");
    let reason = result["final_check"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("not what they were when the session started"),
        "{reason}"
    );
}

#[test]
fn a_reported_change_of_what_a_test_expects_is_reviewed() {
    let trouble = Trouble {
        test_change: true,
        ..Trouble::default()
    };
    let Some(session) = session(&TYPESCRIPT, trouble) else {
        return;
    };
    assert!(session.calls.iter().any(|label| label == "reviewer"));
    let trigger = session.result["verification"]["review_trigger"].to_string();
    assert!(trigger.contains("test/add.test.ts"), "{trigger}");
}
