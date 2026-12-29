//! Arguments a tool does not declare are refused (FR-RMAP-024): through the
//! real binary, for every call the shipped texts show as an example, and
//! without refusing a call that handoff-vscode 0.18.4 makes.

use std::path::{Path, PathBuf};

use handoff_mcp::mcp::handlers::arg_check::check_arguments;
use handoff_mcp::mcp::tools::all_tool_definitions;
use serde_json::{json, Value};

use crate::support::call_examples::calls;
use crate::support::onboarding_e2e::{snapshot, Sandbox};

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn files_below(dir: &Path, extensions: &[&str], out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_below(&path, extensions, out);
        } else if path
            .extension()
            .is_some_and(|e| extensions.iter().any(|x| e == *x))
        {
            out.push(path);
        }
    }
}

/// What a Rust source file says to its users: its strings, without the tests
/// and the comments. Line numbers stay those of the file.
fn strings_of(source: &str) -> String {
    let code = source.split("#[cfg(test)]").next().unwrap_or_default();
    let mut text = String::new();
    let mut joined = 0;
    for line in code.lines() {
        let line = if line.trim_start().starts_with("//") {
            ""
        } else {
            line
        };
        let line = line
            .replace("\\\"", "\"")
            .replace("{{", "{")
            .replace("}}", "}")
            // What `format!` fills in.
            .replace("={}", "=...")
            .replace(": {}", ": ...");
        // A `\` at the end goes on with the next line, without its indent.
        let line = if joined > 0 { line.trim_start() } else { &line };
        match line.strip_suffix('\\') {
            Some(start) => {
                text.push_str(start);
                joined += 1;
            }
            None => {
                text.push_str(line);
                text.push_str(&"\n".repeat(joined + 1));
                joined = 0;
            }
        }
    }
    text
}

#[test]
fn every_example_call_in_the_shipped_texts_is_accepted() {
    let mut files = vec![repo().join("README.md")];
    files_below(&repo().join("src"), &["rs"], &mut files);
    for dir in ["skills", "plugin-task-loop", "plugins", "templates"] {
        files_below(&repo().join(dir), &["md", "js", "mjs"], &mut files);
    }
    files.retain(|f| !f.to_string_lossy().ends_with(".test.js"));

    let known: Vec<String> = all_tool_definitions().into_iter().map(|t| t.name).collect();
    let (mut judged, mut unread, mut wrong) = (0, Vec::new(), Vec::new());
    for file in files {
        let mut text = std::fs::read_to_string(&file).unwrap();
        if file.extension().is_some_and(|e| e == "rs") {
            text = strings_of(&text);
        }
        let name = file.strip_prefix(repo()).unwrap().display().to_string();
        for call in calls(&text) {
            if !known.contains(&call.tool) {
                continue;
            }
            let at = format!("{name}:{}: {}", call.line, call.tool);
            match call.arguments {
                Ok(arguments) => {
                    judged += 1;
                    if let Err(e) = check_arguments(&call.tool, &arguments) {
                        wrong.push(format!("{at}: {e}\n    read as {arguments}"));
                    }
                }
                Err(why) => unread.push(format!("{at}: {why}")),
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    assert!(judged > 300, "only {judged} calls were found");
    // A text that only names a few arguments in passing is no example, but
    // the reader must not lose track of most of them.
    assert!(
        unread.len() * 10 < judged,
        "{} of {judged} not read:\n{}",
        unread.len(),
        unread.join("\n")
    );
}

#[test]
fn a_refused_call_writes_nothing_and_says_what_is_wrong() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let before = snapshot(&sandbox.project.join(".handoff"));
    for (tool, arguments, expected) in [
        (
            "handoff_save_context",
            json!({ "summary": "s", "decisions": "use JSON" }),
            "'decisions' must be an array of objects",
        ),
        (
            "handoff_list_tasks",
            json!({ "status_filter": ["done"] }),
            "'status_filter' must be one of todo, ",
        ),
        (
            "handoff_update_task",
            json!({ "requirement_ids": ["REQ-1"] }),
            "Put 'requirement_ids' inside 'task'.",
        ),
        (
            "handoff_memory_save",
            json!({ "text": "x", "kind": "rule", "scope_paths": "src" }),
            "'scope_paths' must be an array of strings",
        ),
        (
            "handoff_update_config",
            json!({ "updates": { "nosuch.key": 1 } }),
            "unknown configuration key 'nosuch.key'",
        ),
        (
            "handoff_update_config",
            json!({ "updates": { "settings.done_task_limit": 5, "trace.profil": "full" } }),
            "Did you mean 'trace.profile'?",
        ),
    ] {
        let error = server.err(tool, arguments);
        assert!(error.contains(expected), "{error}");
    }
    assert_eq!(snapshot(&sandbox.project.join(".handoff")), before);

    // The command line goes through the same check for what is in a JSON flag.
    let run = sandbox.cli(&["task", "update", "--task", r#"{"titel":"x"}"#]);
    assert_ne!(run.code, 0);
    let said = format!("{}{}", run.stdout, run.stderr);
    assert!(said.contains("Did you mean 'title'"), "{said}");
}

/// A key that an older version wrote does not keep the file from being read.
#[test]
fn a_stray_configuration_key_in_the_file_is_still_read() {
    let sandbox = Sandbox::initialized("\n[nosuch]\nkey = 1\n");
    let mut server = sandbox.server();
    server.ok("handoff_load_context", json!({}));
    server.ok(
        "handoff_update_config",
        json!({ "updates": { "settings.done_task_limit": 5 } }),
    );
}

/// Every form of command that handoff-vscode 0.18.4 builds (`mcpCli.ts`). The
/// ids do not exist, so most are refused for that: what counts is that none is
/// refused for its arguments.
#[test]
fn the_commands_of_the_vscode_extension_keep_their_arguments() {
    let sandbox = Sandbox::initialized("");
    let evidence = json!({ "path": "a.png", "type": "screenshot", "caption": "c",
        "vrt": { "tool": "pixelmatch", "similarity_pct": 99.5, "threshold": 99,
                 "baseline_path": "b.png", "actual_path": "a.png", "diff_path": "d.png",
                 "viewport": "1280x800" } });
    let one = evidence.to_string();
    let list = json!([evidence]).to_string();
    let upsert = json!([{ "op": "upsert_item", "doc": "d", "id": "REQ-1", "title": "t",
        "statement": "s", "attrs": { "priority": "P1", "order": 2, "refines": ["REQ-0"] } }])
    .to_string();
    let scope = json!({ "layers": ["requirement"], "items": ["REQ-1"], "from": "2026-01-01",
        "to": "2026-01-31", "assignee": "a", "milestone": "v1", "statuses": ["pass"] })
    .to_string();
    let commands: Vec<Vec<&str>> = vec![
        vec![
            "task",
            "update",
            "--task",
            r#"{"id":"t1","requirement_ids":["REQ-1"]}"#,
        ],
        vec![
            "task",
            "update",
            "--title=-x",
            "--priority=high",
            "--assignee=a",
            "--parent-id=t1",
        ],
        vec!["trace", "report"],
        vec![
            "trace",
            "record",
            "--results",
            r#"[{"item":"REQ-1","result":"pass","note":"n","evidence":["a.png"]}]"#,
            "--task-id",
            "t1",
            "--executor-kind",
            "human",
            "--executor-id",
            "me",
            "--commit",
            "abc",
        ],
        vec![
            "trace",
            "slice",
            "--task-id",
            "t1",
            "--direction",
            "both",
            "--depth",
            "2",
            "--max-items",
            "5",
            "--expand",
            r#"["REQ-1"]"#,
        ],
        vec!["trace", "slice", "--item", "REQ-1"],
        vec!["trace", "propose", "--title", "t", "--parent", "REQ-1"],
        vec!["trace", "update", "--ops", &upsert],
        vec![
            "trace",
            "update",
            "--ops",
            r#"[{"op":"set_layer_status","layer":"requirement","status":"approved"}]"#,
            "--executor-kind",
            "human",
        ],
        vec!["trace", "history", "--item", "REQ-1", "--limit", "20"],
        vec![
            "trace",
            "suspect",
            "--action",
            "clear",
            "--targets",
            r#"[{"kind":"link","item":"A","upstream":"B"}]"#,
            "--reason",
            "r",
            "--executor-kind",
            "human",
        ],
        vec!["trace", "lint", "--rules", "dev_stage_drift"],
        vec!["doc", "repair-task-ids", "--task-id", "t1,t2"],
        vec!["doc", "repair-task-ids", "--dry-run"],
        vec![
            "report",
            "list",
            "--report-type",
            "weekly",
            "--status",
            "draft",
        ],
        vec![
            "report",
            "get",
            "--report-id",
            "r1",
            "--format",
            "pdf",
            "--output-dir",
            "out",
        ],
        vec![
            "report",
            "generate",
            "--report-type",
            "verification",
            "--scope",
            &scope,
            "--sections",
            r#"[{"type":"metrics","title":"t"}]"#,
            "--data",
            r#"{"any":{"x":1}}"#,
        ],
        vec![
            "report",
            "submit",
            "--report-id",
            "r1",
            "--reviewer=me",
            "--comment=fine",
        ],
        vec![
            "doc",
            "export",
            "--doc-id",
            "d",
            "--format",
            "pdf",
            "--template",
            "t",
            "--output-dir",
            "out",
            "--include-toc",
            "true",
            "--cover-version",
            "1",
            "--cover-status",
            "draft",
            "--cover-organization",
            "o",
            "--enrich",
            "false",
        ],
        vec![
            "doc",
            "export",
            "--doc-ids",
            "a,b",
            "--bundle",
            "true",
            "--bundle-title",
            "b",
        ],
        vec![
            "trace",
            "test-run",
            "--action",
            "create",
            "--label=l",
            "--scope",
            r#"{"layers":["acceptance"]}"#,
        ],
        vec![
            "trace",
            "test-run",
            "--action",
            "record_check",
            "--test-run-id",
            "x",
            "--item-id",
            "AT-1",
            "--result",
            "pass",
            "--note=n",
            "--verified-by",
            "me",
            "--evidence",
            &list,
        ],
        vec![
            "trace",
            "test-run",
            "--action",
            "add_evidence",
            "--test-run-id",
            "x",
            "--item-id",
            "AT-1",
            "--evidence",
            &one,
        ],
        vec![
            "trace",
            "test-run",
            "--action",
            "set_status",
            "--test-run-id",
            "x",
            "--status",
            "approved",
            "--approved-by",
            "me",
        ],
        vec![
            "doc",
            "export",
            "--scope",
            r#"{"layer":"requirement","milestone":"v1"}"#,
            "--format",
            "pdf",
        ],
        vec!["report", "approve", "--report-id", "r1", "--reviewer=me"],
        vec!["report", "reject", "--report-id", "r1", "--comment=no"],
        vec![
            "report",
            "generate",
            "--report-type",
            "weekly",
            "--format",
            "pdf",
            "--output-dir",
            "out",
        ],
        vec!["doc", "lock"],
        vec!["doc", "lock", "--hold"],
        vec!["metrics"],
    ];
    let project = sandbox.project.to_str().unwrap().to_string();
    for command in commands {
        let mut args = command.clone();
        args.extend(["--project-dir", &project]);
        let run = sandbox.cli(&args);
        let said = format!("{}{}", run.stdout, run.stderr);
        for refusal in [
            "unknown argument",
            "Unknown flag",
            "' must be ",
            "needs a value",
        ] {
            assert!(!said.contains(refusal), "{command:?}: {said}");
        }
    }
}

/// The schema is what the check goes by, so an object without a description of
/// its fields is one whose fields nobody judges. New ones are decided on here.
#[test]
fn the_objects_that_take_any_field_are_known() {
    fn walk(schema: &Value, path: &str, out: &mut Vec<String>) {
        if schema["type"] == "object"
            && schema.get("properties").is_none()
            && !schema["additionalProperties"].is_object()
        {
            out.push(path.to_string());
        }
        for (key, child) in schema["properties"].as_object().into_iter().flatten() {
            walk(child, &format!("{path}.{key}"), out);
        }
        if schema["items"].is_object() {
            walk(&schema["items"], &format!("{path}[]"), out);
        }
    }
    let mut free = Vec::new();
    for tool in all_tool_definitions() {
        walk(&tool.input_schema, &tool.name, &mut free);
    }
    free.sort();
    assert_eq!(
        free,
        [
            "handoff_doc_import.analyzed",
            "handoff_import_context.session.environment",
            "handoff_refer.context",
            "handoff_report.data",
            "handoff_save_context.environment",
            "handoff_trace_delta.ops[]",
            "handoff_trace_suspect.evidence",
            "handoff_trace_suspect.scope",
            "handoff_trace_suspect.targets[]",
            "handoff_trace_update.ops[]",
            "handoff_update_config.updates",
        ]
    );
}
