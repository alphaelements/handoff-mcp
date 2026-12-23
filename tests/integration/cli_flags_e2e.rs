//! Real-binary E2E: the command line takes a flag as the tool declares it, or
//! refuses it and changes nothing.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot, Sandbox};

fn ok(sandbox: &Sandbox, args: &[&str]) -> String {
    let out = sandbox.cli(args);
    assert_eq!(out.code, 0, "{args:?}: {}{}", out.stdout, out.stderr);
    out.stdout
}

fn refused(sandbox: &Sandbox, args: &[&str], needle: &str) {
    let before = snapshot(&sandbox.handoff());
    let out = sandbox.cli(args);
    assert_ne!(out.code, 0, "{args:?}: {}", out.stdout);
    assert!(out.stdout.contains(needle), "{args:?}: {}", out.stdout);
    assert_eq!(snapshot(&sandbox.handoff()), before, "{args:?} wrote");
}

fn task(sandbox: &Sandbox, id: &str) -> Value {
    serde_json::from_str(&ok(sandbox, &["task", "get", "--task-id", id])).expect("task json")
}

/// `t1` and `t2`, `t2` with every list filled.
fn project() -> Sandbox {
    let sandbox = Sandbox::initialized("");
    ok(
        &sandbox,
        &["task", "update", "--id", "t1", "--title", "One"],
    );
    let full = json!({
        "id": "t2", "title": "Two", "labels": ["a", "b"], "links": ["l1", "l2"],
        "scope_paths": ["src/", "tests/"], "dependencies": ["t1"],
        "done_criteria": [{ "item": "works", "checked": true }],
        "schedule": { "milestone": "m1", "due_date": "2026-01-02" }
    });
    ok(&sandbox, &["task", "update", "--task", &full.to_string()]);
    sandbox
}

#[test]
fn one_value_replaces_a_task_list_with_that_value() {
    let sandbox = project();
    for (flag, key, value) in [
        ("--labels", "labels", "z"),
        ("--links", "links", "l9"),
        ("--scope-paths", "scope_paths", "lib/"),
        ("--dependencies", "dependencies", "t1"),
    ] {
        ok(&sandbox, &["task", "update", "--id", "t2", flag, value]);
        assert_eq!(task(&sandbox, "t2")[key], json!([value]), "{flag}");
    }
    ok(
        &sandbox,
        &["task", "update", "--id", "t2", "--scope-paths", "a/,b/"],
    );
    assert_eq!(task(&sandbox, "t2")["scope_paths"], json!(["a/", "b/"]));
}

#[test]
fn a_task_list_of_another_shape_is_refused_over_mcp() {
    let sandbox = project();
    let mut server = sandbox.server();
    let before = snapshot(&sandbox.handoff().join("tasks"));
    for key in [
        "labels",
        "links",
        "scope_paths",
        "dependencies",
        "requirement_ids",
        "done_criteria",
    ] {
        for value in [json!(null), json!("z"), json!([1]), json!({ "a": 1 })] {
            for task in [
                json!({ "id": "t2", key: value }),
                json!({ "title": "New", key: value }),
            ] {
                let error = server.err("handoff_update_task", json!({ "task": task }));
                assert!(error.contains(&format!("'task.{key}' must be")), "{error}");
            }
        }
    }
    let error = server.err(
        "handoff_update_task",
        json!({ "task": { "id": "t2", "done_criteria": [{ "item": "a", "checked": "yes" }] } }),
    );
    assert!(error.contains("done_criteria"), "{error}");
    let mut after = snapshot(&sandbox.handoff().join("tasks"));
    after.retain(|(path, _)| path.file_name().is_some_and(|n| n != ".lock"));
    let mut before = before;
    before.retain(|(path, _)| path.file_name().is_some_and(|n| n != ".lock"));
    assert_eq!(after, before);
}

#[test]
fn an_unknown_flag_is_refused_on_reading_and_writing_commands() {
    let sandbox = project();
    ok(
        &sandbox,
        &[
            "doc", "save", "--slug", "d", "--title", "D", "--body", "# D",
        ],
    );
    for args in [
        &["task", "update", "--id", "t2", "--lables", "z"][..],
        &["task", "list", "--status", "todo"],
        &["task", "bulk-update", "--task-ids", "t1"],
        &["doc", "delete", "--doc-id", "d", "--dry-run"],
        &["doc", "save", "--doc-id", "d", "--tag", "x"],
        &["memory", "save", "--text", "x", "--tag", "y"],
        &["session", "save", "--summry", "x"],
        &["config", "update", "--update", "{}"],
        &["milestone", "remove", "--id", "m1"],
        &["trace", "update", "--ops", "[]", "--dryrun"],
    ] {
        refused(&sandbox, args, "Unknown flag");
    }
    let lint = sandbox.cli(&["trace", "lint", "--rule", "orphan"]);
    assert_eq!(lint.code, 2, "a usage error is no verdict: {}", lint.stdout);
}

#[test]
fn task_id_updates_the_task_and_never_creates_one() {
    let sandbox = project();
    ok(
        &sandbox,
        &["task", "update", "--task-id", "t1", "--title", "Renamed"],
    );
    assert_eq!(task(&sandbox, "t1")["title"], "Renamed");
    let list: Value = serde_json::from_str(&ok(&sandbox, &["task", "list"])).unwrap();
    assert_eq!(list["task_summary"]["total"], 2, "{list}");
    refused(
        &sandbox,
        &["task", "update", "--task-id", "t9", "--status", "todo"],
        "t9",
    );
}

/// `a,b` was turned into a list and `true` into a boolean, which the tool then
/// ignored: the document was saved without its body.
#[test]
fn text_reaches_the_document_as_it_was_typed() {
    let sandbox = Sandbox::initialized("");
    for (slug, body) in [("a", "a,b"), ("b", "true"), ("c", "42"), ("d", "[1]")] {
        ok(
            &sandbox,
            &[
                "doc", "save", "--slug", slug, "--title", "D", "--body", body,
            ],
        );
        let doc = ok(&sandbox, &["doc", "get", "--doc-id", slug]);
        let doc: Value = serde_json::from_str(&doc).unwrap();
        assert_eq!(doc["body"].as_str().map(str::trim), Some(body), "{doc}");
    }
}

#[test]
fn an_empty_milestone_or_date_clears_it() {
    let sandbox = project();
    ok(
        &sandbox,
        &[
            "task",
            "update",
            "--id",
            "t2",
            "--milestone",
            "",
            "--due-date=",
        ],
    );
    let schedule = &task(&sandbox, "t2")["schedule"];
    assert!(schedule["milestone"].is_null(), "{schedule}");
    assert!(schedule["due_date"].is_null(), "{schedule}");

    ok(
        &sandbox,
        &["task", "update", "--id", "t2", "--milestone", "m2"],
    );
    ok(
        &sandbox,
        &[
            "task",
            "bulk-update",
            "--updates",
            r#"[{"id":"t2","schedule":{"milestone":""}}]"#,
        ],
    );
    assert!(task(&sandbox, "t2")["schedule"]["milestone"].is_null());
}

#[test]
fn a_parent_id_inside_the_task_is_refused_instead_of_ignored() {
    let sandbox = project();
    refused(
        &sandbox,
        &[
            "task",
            "update",
            "--task",
            r#"{"title":"Child","parent_id":"t1"}"#,
        ],
        "parent_id",
    );
    ok(
        &sandbox,
        &["task", "update", "--title", "Child", "--parent-id", "t1"],
    );
    assert_eq!(task(&sandbox, "t1.1")["title"], "Child");
}

#[test]
fn doc_list_keeps_the_documents_of_one_layer() {
    let sandbox = Sandbox::initialized("");
    for (slug, layer) in [("r", "requirement"), ("s", "basic_spec")] {
        let body = "# Doc\n";
        ok(
            &sandbox,
            &[
                "doc", "save", "--slug", slug, "--title", slug, "--layer", layer, "--body", body,
            ],
        );
    }
    let list = ok(&sandbox, &["doc", "list", "--layer", "basic_spec"]);
    let list: Value = serde_json::from_str(&list).unwrap();
    let slugs: Vec<&Value> = list["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| &d["slug"])
        .collect();
    assert_eq!(slugs, ["s"]);
}

#[cfg(unix)]
#[test]
fn trace_tree_as_text_keeps_its_exit_code_without_a_standard_error() {
    use crate::support::onboarding_e2e::closed_pipe;

    let sandbox = Sandbox::initialized("");
    ok(
        &sandbox,
        &[
            "doc",
            "save",
            "--slug",
            "r",
            "--title",
            "R",
            "--layer",
            "requirement",
            "--body",
            "# R\n\n### REQ-001 One\n\nText.\n",
        ],
    );
    let broken = sandbox.handoff().join("docs/_doc.broken.md");
    std::fs::write(broken, "---\nid: [\n---\n# X\n").unwrap();
    let args = ["trace", "tree", "--format", "text"];
    let normal = sandbox.cli(&args);
    assert!(normal.stderr.contains("warning"), "{}", normal.stderr);
    let output = sandbox
        .command()
        .args(args)
        .stderr(closed_pipe())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(normal.code));
    assert_eq!(String::from_utf8_lossy(&output.stdout), normal.stdout);
}

/// Each of these answered with success and lost a part of what was asked.
#[test]
fn a_task_update_does_all_of_what_it_was_asked_or_nothing() {
    let sandbox = project();
    let mut server = sandbox.server();
    let before = snapshot(&sandbox.handoff().join("tasks"));
    for (arguments, needle) in [
        (
            json!({ "task": { "task_id": "t1", "title": "x" } }),
            "task_id",
        ),
        (json!({ "task": { "id": 5, "title": "x" } }), "task.id"),
        (json!({ "task": { "id": "t1", "lables": ["q"] } }), "lables"),
        (
            json!({ "task": { "id": "t1", "status": 5 } }),
            "task.status",
        ),
        (json!({ "task": { "id": "t1", "title": " " } }), "title"),
        (
            json!({ "task": { "id": "t1", "schedule": { "estimate_hours": "3" } } }),
            "task.schedule.estimate_hours",
        ),
        (json!({ "task": { "id": "t1" }, "parent_id": "t2" }), "t2"),
        (json!({ "task": { "id": "t1" }, "parent_id": "t9" }), "t9"),
        (
            json!({ "task": { "id": "t1", "status": "blocked" }, "move_to": "t2" }),
            "status",
        ),
        (
            json!({ "task": { "title": "x" }, "move_to": "t2" }),
            "task.id",
        ),
    ] {
        let error = server.err("handoff_update_task", arguments);
        assert!(error.contains(needle), "{needle}: {error}");
    }
    let import = |task: Value| {
        json!({
            "source": { "description": "x" }, "skip_session_close": true,
            "tasks": [{ "title": "ok" }, task],
        })
    };
    for (task, needle) in [
        (json!({ "title": "X", "labels": "a" }), "tasks[1].labels"),
        (json!({ "title": "X", "lables": ["a"] }), "tasks[1].lables"),
        (
            json!({ "title": "X", "schedule": { "estimate_hours": "3" } }),
            "estimate_hours",
        ),
        (
            json!({ "title": "X", "children": { "title": "c" } }),
            "tasks[1].children",
        ),
        (
            json!({ "title": "X", "children": [{ "title": "c", "notes": 5 }] }),
            "tasks[1].children[0].notes",
        ),
        (
            json!({ "title": "X", "done_criteria": [{ "checked": true }] }),
            "'item'",
        ),
        (json!({ "title": "  " }), "title"),
        (json!({ "notes": "x" }), "title"),
    ] {
        let error = server.err("handoff_import_context", import(task));
        assert!(error.contains(needle), "{needle}: {error}");
    }
    assert_eq!(snapshot(&sandbox.handoff().join("tasks")), before);

    // Null is "not given", in an import too.
    let nulls = json!({ "title": "Nulls", "labels": null, "done_criteria": null, "order": 1 });
    server.ok("handoff_import_context", import(nulls));

    // The parent a task has may be repeated, and a move alone still works.
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1" }, "move_to": "t2", "parent_id": null }),
    );
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "title": "Moved" }, "parent_id": "t2" }),
    );
    assert_eq!(task(&sandbox, "t1")["title"], "Moved");
    refused(
        &sandbox,
        &[
            "doc",
            "save",
            "--slug",
            "x",
            "--title",
            "X",
            "--body",
            "a",
            "--body-file",
            "b",
        ],
        "cannot be combined",
    );
}
