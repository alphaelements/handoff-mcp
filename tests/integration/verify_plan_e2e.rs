//! `handoff-mcp verify plan` with the real binary: the settings of
//! `[commands.verification]` and what `session-execute` gets (SPEC-VFY-011).

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot, Sandbox, Server};

fn plan(sandbox: &Sandbox, args: &[&str]) -> Value {
    let output = sandbox.cli(&[&["verify", "plan"], args].concat());
    assert_eq!(output.code, 0, "{}{}", output.stdout, output.stderr);
    output.json()
}

fn refused(sandbox: &Sandbox, args: &[&str]) -> String {
    let output = sandbox.cli(&[&["verify", "plan"], args].concat());
    assert_eq!(output.code, 2, "{args:?}: {}", output.stdout);
    output.json()["error"].as_str().unwrap().to_string()
}

fn setting(value: impl Into<Value>, source: &str) -> Value {
    json!({ "value": value.into(), "source": source })
}

fn settings(report: &Value) -> [Value; 2] {
    ["mode", "red"].map(|key| report[key].clone())
}

fn warnings_of(report: &Value) -> Vec<String> {
    report["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_string())
        .collect()
}

/// Creates a task and returns its id.
fn task(server: &mut Server, title: &str, fields: Value) -> String {
    let mut task = fields;
    task["title"] = json!(title);
    task["status"] = json!("todo");
    let reply = server.ok("handoff_update_task", json!({ "task": task }));
    let listed = server.call("handoff_list_tasks", json!({}));
    let id = listed["task_tree"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["title"] == title)
        .unwrap_or_else(|| panic!("{title} was not created: {reply}"))["id"]
        .as_str()
        .unwrap()
        .to_string();
    id
}

fn set_impl_refs(server: &mut Server, item: &str, paths: &[&str]) {
    let refs: Vec<Value> = paths.iter().map(|p| json!({ "path": p })).collect();
    let reply = server.call(
        "handoff_trace_update",
        json!({ "ops": [{ "op": "set", "item": item, "impl_refs": refs }] }),
    );
    assert!(reply.get("failed").is_none(), "{reply}");
}

fn save_layer(server: &mut Server, slug: &str, layer: &str, body: &str) {
    server.ok(
        "handoff_doc_save",
        json!({ "slug": slug, "title": slug, "layer": layer, "body": body }),
    );
}

// SPEC-VFY-011 AC1
#[test]
fn without_settings_every_value_is_the_default() {
    let sandbox = Sandbox::initialized("[commands]\ntest = \"true\"\nlint = \"true\"\n");
    let report = plan(&sandbox, &[]);
    assert_eq!(report["cli"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        settings(&report),
        [
            setting("per_developer", "default"),
            setting("always", "default"),
        ]
    );
    // typecheck and test_scoped are reported by their own definition: what
    // runs in their place is for `verify run` to say.
    assert_eq!(
        report["commands"],
        json!({ "format": false, "typecheck": false, "lint": true,
                "test_scoped": false, "test": true })
    );
    assert_eq!(report["tasks"], json!({}));
    assert_eq!(report["warnings"], json!([]));
}

// SPEC-VFY-011 AC2
#[test]
fn an_argument_goes_before_the_configuration() {
    let sandbox = Sandbox::initialized("[commands.verification]\nmode = \"batched\"\n");
    let report = plan(&sandbox, &[]);
    assert_eq!(
        settings(&report),
        [
            setting("batched", "config"),
            // The default follows the mode asked for.
            setting("bugfix_only", "default"),
        ]
    );
    let report = plan(&sandbox, &["--mode", "per_developer", "--red=bugfix_only"]);
    assert_eq!(
        settings(&report),
        [
            setting("per_developer", "argument"),
            setting("bugfix_only", "argument"),
        ]
    );
    let report = plan(&sandbox, &["--mode", "per_developer"]);
    assert_eq!(report["red"], setting("always", "default"));

    let sandbox = Sandbox::initialized("[commands.verification]\nred = \"always\"\n");
    let report = plan(&sandbox, &["--mode", "batched"]);
    assert_eq!(report["red"], setting("always", "config"));
}

// SPEC-VFY-011 AC6, AC7
#[test]
fn a_plan_has_a_number_of_its_own_and_the_definitions_records_carry() {
    let sandbox = Sandbox::initialized("[commands]\ntest = \"true\"\nlint = \"true\"\n");
    let first = plan(&sandbox, &[]);
    let defined = first["definitions"].as_object().unwrap();
    assert_eq!(defined.keys().collect::<Vec<_>>(), ["lint", "test"]);
    let record = sandbox.cli(&["verify", "run", "test"]).json();
    assert_eq!(first["definitions"]["test"], record["definition"]);

    let mut server = sandbox.server();
    server.ok(
        "handoff_update_config",
        json!({ "updates": { "commands.test": "exit 0" } }),
    );
    let second = plan(&sandbox, &[]);
    assert_ne!(first["run_id"], second["run_id"]);
    assert_ne!(first["definitions"]["test"], second["definitions"]["test"]);
    assert_eq!(first["definitions"]["lint"], second["definitions"]["lint"]);
}

// SPEC-VFY-011 AC3
#[test]
fn a_wrong_value_names_the_ones_that_can_be_used() {
    let sandbox = Sandbox::initialized("");
    let modes = ["per_developer", "batched"];
    let reds = ["always", "bugfix_only"];
    for (args, names) in [
        (["--mode", "parallel"], &modes[..]),
        (["--red", "never"], &reds[..]),
    ] {
        let error = refused(&sandbox, &args);
        for name in names {
            assert!(error.contains(name), "{args:?}: {error}");
        }
    }
    for (config, names) in [
        ("mode = \"parallel\"", &modes[..]),
        ("mode = 1", &modes[..]),
        ("red = \"never\"", &reds[..]),
    ] {
        let sandbox = Sandbox::initialized(&format!("[commands.verification]\n{config}\n"));
        let error = refused(&sandbox, &[]);
        for name in names {
            assert!(error.contains(name), "{config}: {error}");
        }
    }
    // A value of another kind that 0.53 let the project use under the name.
    let sandbox = Sandbox::initialized("[commands]\nverification = \"make check\"\n");
    let error = refused(&sandbox, &[]);
    assert!(error.contains("[commands.verification]"), "{error}");

    let error = refused(&Sandbox::initialized(""), &["--task", "t99"]);
    assert!(error.contains("t99"), "{error}");
    refused(&Sandbox::initialized(""), &["test"]);
    refused(&Sandbox::empty(), &[]);
}

#[test]
fn a_command_is_true_only_when_verify_run_would_accept_it() {
    let sandbox = Sandbox::initialized(
        "[commands]\nformat = \"true\"\ntypecheck = \" \"\ntest = \"true\"\n\
         test_scoped = \"t {target}\"\n",
    );
    let report = plan(&sandbox, &[]);
    assert_eq!(
        report["commands"],
        json!({ "format": true, "typecheck": false, "lint": false,
                "test_scoped": false, "test": true })
    );
    let warnings = warnings_of(&report);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("test_scoped"), "{warnings:?}");

    // Every command is refused while the variables are wrong; say it once.
    let sandbox =
        Sandbox::initialized("[commands]\ntest = \"true\"\nlint = \"true\"\nenv = { A = 1 }\n");
    let report = plan(&sandbox, &[]);
    assert_eq!(report["commands"]["test"], false);
    assert_eq!(report["commands"]["lint"], false);
    let warnings = warnings_of(&report);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("commands.env"), "{warnings:?}");

    let sandbox = Sandbox::initialized(
        "[commands]\ntypecheck = \"true\"\ntest_scoped = [\"t\", \"{targets}\"]\n\
         [commands.verification]\nfast = true\n",
    );
    let report = plan(&sandbox, &[]);
    assert_eq!(report["commands"]["typecheck"], true);
    assert_eq!(report["commands"]["test_scoped"], true);
    let warnings = warnings_of(&report);
    assert!(warnings[0].contains("fast"), "{warnings:?}");
}

/// A project whose requirement items name what implements and tests them.
fn traced() -> (Sandbox, String, String, String) {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    save_layer(
        &mut server,
        "req",
        "requirement",
        "# R\n\n## REQ-001 Parse\n\n- test: tests/parse.rs::reads\n\nParses.\n\n\
         ## REQ-002 Print\n\n- test: tests/print.rs::writes\n\nPrints.\n",
    );
    save_layer(
        &mut server,
        "accept",
        "acceptance",
        "# A\n\n## AT-001 Parse check\n\n- verifies: REQ-001\n- test: tests/accept.rs::parses\n\
         - test: tests/parse.rs::reads\n\nCheck.\n\n\
         ## AT-002 Print check\n\n- verifies: REQ-002\n- test: tests/accept.rs::prints\n\nCheck.\n",
    );
    set_impl_refs(&mut server, "REQ-001", &["./src/parse/lexer.rs"]);
    set_impl_refs(&mut server, "REQ-002", &["src/print"]);
    // Within the scope.
    let within = task(
        &mut server,
        "within",
        json!({ "scope_paths": ["src/parse/"], "labels": ["bug"] }),
    );
    // Contains the scope.
    let containing = task(
        &mut server,
        "containing",
        json!({ "scope_paths": ["src/print/page.rs", "src/parsers"] }),
    );
    let none = task(&mut server, "none", json!({ "labels": ["bugfix"] }));
    drop(server);
    (sandbox, within, containing, none)
}

// SPEC-VFY-011 AC4
#[test]
fn a_task_gets_the_tests_of_what_is_implemented_in_its_scope() {
    let (sandbox, within, containing, none) = traced();
    let report = plan(
        &sandbox,
        &["--task", &within, "--task", &containing, "--task", &none],
    );
    assert_eq!(
        report["tasks"][&within],
        json!({ "bug": true, "affected_tests_total": 2,
                "affected_tests": ["tests/accept.rs::parses", "tests/parse.rs::reads"] })
    );
    assert_eq!(
        report["tasks"][&containing],
        json!({ "bug": false, "affected_tests_total": 2,
                "affected_tests": ["tests/accept.rs::prints", "tests/print.rs::writes"] })
    );
    assert_eq!(
        report["tasks"][&none],
        json!({ "bug": false, "affected_tests_total": 0, "affected_tests": [] })
    );
}

#[test]
fn the_list_of_affected_tests_is_cut_at_fifty() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let lines: String = (0..60)
        .map(|i| format!("- test: tests/t.rs::t{i:02}\n"))
        .collect();
    save_layer(
        &mut server,
        "req",
        "requirement",
        &format!("# R\n\n## REQ-001 Many\n\n{lines}\nText.\n"),
    );
    set_impl_refs(&mut server, "REQ-001", &["src/a.rs"]);
    let id = task(&mut server, "all", json!({ "scope_paths": ["."] }));
    drop(server);
    let report = plan(&sandbox, &["--task", &id]);
    let tests = report["tasks"][&id]["affected_tests"].as_array().unwrap();
    assert_eq!(tests.len(), 50);
    assert_eq!(report["tasks"][&id]["affected_tests_total"], 60);
}

// SPEC-VFY-011 AC5
#[test]
fn nothing_in_the_project_changes() {
    let (sandbox, within, containing, none) = traced();
    sandbox.append_config("[commands]\ntest = \"echo ran > ran.txt\"\n");
    // Edited by hand since it was saved: the edit counts, and is not stored.
    let doc = sandbox.handoff().join("docs/_doc.req.md");
    let text = std::fs::read_to_string(&doc).unwrap();
    let edited = text.replace("tests/parse.rs::reads", "tests/parse.rs::reads_more");
    assert_ne!(text, edited);
    std::fs::write(&doc, edited).unwrap();

    let before = snapshot(&sandbox.project);
    let report = plan(
        &sandbox,
        &["--task", &within, "--task", &containing, "--task", &none],
    );
    let tests = &report["tasks"][&within]["affected_tests"];
    assert!(
        tests
            .as_array()
            .unwrap()
            .contains(&json!("tests/parse.rs::reads_more")),
        "{tests}"
    );
    refused(&sandbox, &["--mode", "x"]);
    assert_eq!(snapshot(&sandbox.project), before);
}

#[test]
fn the_settings_are_checked_when_they_are_saved_and_are_no_command() {
    let sandbox = Sandbox::initialized("[commands]\ntest = \"true\"\n");
    let mut server = sandbox.server();
    let mut save =
        |updates: Value| server.ok("handoff_update_config", json!({ "updates": updates }));
    let reply = save(json!({ "commands.verification.mode": "fast" }));
    assert!(reply.contains("INVALID_VERIFICATION"), "{reply}");
    let reply = save(json!({ "commands.verification.mode": "batched",
                             "commands.verification.batchsize": 2 }));
    assert!(reply.contains("INVALID_VERIFICATION"), "{reply}");
    assert!(reply.contains("batchsize"), "{reply}");
    let reply = save(json!({ "commands.verification.batchsize": "",
                             "commands.verification.red": "always" }));
    assert!(!reply.contains("INVALID_VERIFICATION"), "{reply}");
    drop(server);
    let report = plan(&sandbox, &[]);
    assert_eq!(report["mode"], setting("batched", "config"));
    assert_eq!(report["red"], setting("always", "config"));

    let output = sandbox.cli(&["verify", "run", "verification"]);
    assert_eq!(output.code, 2, "{}", output.stdout);
    let error = output.json()["error"].as_str().unwrap().to_string();
    assert!(error.contains("is not a command"), "{error}");
    let output = sandbox.cli(&["verify", "run", "deploy"]);
    let error = output.json()["error"].as_str().unwrap().to_string();
    assert!(error.contains("(defined: test)"), "{error}");
}

// SPEC-VFY-011: wrong values and unknown keys are warned about when saved.
#[test]
fn every_fault_of_the_settings_is_warned_about_at_once() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let reply = server.ok(
        "handoff_update_config",
        json!({ "updates": { "commands.verification.mode": "batchd",
                             "commands.verification.other": 0,
                             "commands.verification.red": "never",
                             "commands.verification.nope": 1 } }),
    );
    for key in ["mode", "other", "red", "nope"] {
        let named = format!("[commands.verification] {key}`");
        assert!(reply.contains(&named), "{key}: {reply}");
    }
}

// A criterion of a requirement may be implemented on its own.
#[test]
fn what_verifies_an_implemented_criterion_is_affected() {
    // The criterion itself, or the requirement it belongs to.
    for implemented in ["REQ-001#AC1", "REQ-001"] {
        let sandbox = Sandbox::initialized("[trace]\nprofile = \"minimal\"\n");
        let mut server = sandbox.server();
        save_layer(
            &mut server,
            "req",
            "requirement",
            "# R\n\n## REQ-001 Parse\n\nParses.\n\nAcceptance Criteria:\n- AC1: it parses\n",
        );
        save_layer(
        &mut server,
        "accept",
        "acceptance",
        "# A\n\n## AT-001 Parse check\n\n- verifies: REQ-001#AC1\n- test: tests/ac.rs::first\n\n\
         Check.\n",
    );
        set_impl_refs(&mut server, implemented, &["src/parse.rs"]);
        let id = task(
            &mut server,
            "parse",
            json!({ "scope_paths": ["src/parse.rs"] }),
        );
        drop(server);
        let report = plan(&sandbox, &["--task", &id]);
        assert_eq!(
            report["tasks"][&id]["affected_tests"],
            json!(["tests/ac.rs::first"]),
            "{implemented}"
        );
    }
}

#[test]
fn a_document_that_cannot_be_read_is_warned_about() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let id = task(&mut server, "scoped", json!({ "scope_paths": ["src"] }));
    drop(server);
    sandbox.write(".handoff/docs/_doc.broken.md", "---\nid: [\n---\n");
    let report = plan(&sandbox, &["--task", &id]);
    let warnings = warnings_of(&report);
    assert!(
        warnings
            .iter()
            .any(|w| w.starts_with("unreadable document")),
        "{warnings:?}"
    );
}

#[test]
fn a_linked_worktree_also_checks_its_own_variables() {
    let sandbox =
        Sandbox::initialized("[commands]\ntest = \"true\"\n[commands.worktree_env]\nA = 1\n");
    sandbox.write(".gitignore", "/.handoff\n/linked/\n");
    sandbox.git(&["init", "-q", "."]);
    sandbox.git(&["add", "-A"]);
    sandbox.git(&["commit", "-q", "-m", "x"]);
    sandbox.git(&["worktree", "add", "-q", "linked", "-b", "other"]);

    assert_eq!(plan(&sandbox, &[])["commands"]["test"], true);
    let linked = sandbox.project.join("linked");
    let report = plan(&sandbox, &["--project-dir", linked.to_str().unwrap()]);
    assert_eq!(report["commands"]["test"], false, "{report}");
    let warnings = warnings_of(&report);
    assert!(
        warnings[0].contains("commands.worktree_env"),
        "{warnings:?}"
    );
}
