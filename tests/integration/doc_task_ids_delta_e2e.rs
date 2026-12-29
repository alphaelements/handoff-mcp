//! Real-binary E2E for FR-V0512-015: `add_task_ids` / `remove_task_ids` of
//! `handoff_doc_save`, over stdio JSON-RPC and through the CLI, including
//! concurrent processes. Also covers the replacing list arguments next to
//! them (`task_ids`, `tags`, `scope_paths`), which must never read a value of
//! the wrong shape as an empty list.

use std::process::{Child, Stdio};

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot, Sandbox, Server};

const SAVE: &str = "handoff_doc_save";

struct Project {
    sandbox: Sandbox,
    server: Server,
    doc_id: String,
}

impl Project {
    /// Tasks `t1`..`t<tasks>` and one document `spec` linked to nothing.
    fn new(tasks: usize) -> Self {
        let sandbox = Sandbox::initialized("");
        let mut server = sandbox.server();
        for _ in 0..tasks {
            server.ok(
                "handoff_update_task",
                json!({ "task": { "title": "Task", "schedule": { "estimate_hours": 1.0 } } }),
            );
        }
        let saved = server.call(
            SAVE,
            json!({ "slug": "spec", "title": "Spec", "doc_type": "note", "tags": ["keep"],
                    "scope_paths": ["src/"], "split_level": 3,
                    "body": "# Spec\n\n## Part\n\ntext\n" }),
        );
        let doc_id = saved["doc_id"].as_str().expect("doc_id").to_string();
        Self {
            sandbox,
            server,
            doc_id,
        }
    }

    fn save(&mut self, mut fields: Value) -> Value {
        fields["doc_id"] = json!(self.doc_id);
        self.server.call(SAVE, fields)
    }

    fn save_error(&mut self, mut fields: Value) -> String {
        fields["doc_id"] = json!(self.doc_id);
        self.server.err(SAVE, fields)
    }

    fn task_ids(&mut self) -> Vec<String> {
        let doc = self.server.call(
            "handoff_doc_get",
            json!({ "doc_id": self.doc_id, "format": "meta" }),
        );
        doc["task_ids"]
            .as_array()
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| id.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether the task side of the link to the document exists.
    fn task_links_doc(&mut self, task_id: &str) -> bool {
        let task = self
            .server
            .call("handoff_get_task", json!({ "task_id": task_id }));
        task["task_links"]
            .as_array()
            .unwrap_or_else(|| panic!("no task_links in {task}"))
            .iter()
            .any(|l| l["link_type"] == "doc" && l["target"] == json!(self.doc_id))
    }

    fn file(&self) -> String {
        std::fs::read_to_string(self.sandbox.handoff().join("docs").join("_doc.spec.md"))
            .expect("document file")
    }

    fn spawn_add(&self, task_id: &str) -> Child {
        self.sandbox
            .command()
            .args([
                "doc",
                "save",
                "--doc-id",
                &self.doc_id,
                "--add-task-ids",
                task_id,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn doc save")
    }
}

// -- AC1 / AC2 --

#[test]
fn add_and_remove_change_one_id_and_the_task_side_link() {
    let mut p = Project::new(2);
    p.save(json!({ "task_ids": ["t1"] }));

    let out = p.save(json!({ "add_task_ids": ["t2"] }));
    assert_eq!(out["task_ids"], json!(["t1", "t2"]), "{out}");
    assert_eq!(out["warnings"], json!([]), "{out}");
    assert_eq!(p.task_ids(), ["t1", "t2"]);
    assert!(p.task_links_doc("t1"));
    assert!(p.task_links_doc("t2"));

    let out = p.save(json!({ "remove_task_ids": ["t1"] }));
    assert_eq!(out["task_ids"], json!(["t2"]), "{out}");
    assert_eq!(p.task_ids(), ["t2"]);
    assert!(!p.task_links_doc("t1"));
    assert!(p.task_links_doc("t2"));

    // Both in one call.
    p.save(json!({ "add_task_ids": ["t1"], "remove_task_ids": ["t2"] }));
    assert_eq!(p.task_ids(), ["t1"]);
    assert!(p.task_links_doc("t1"));
    assert!(!p.task_links_doc("t2"));
}

#[test]
fn a_delta_leaves_the_body_and_the_other_metadata_alone() {
    let mut p = Project::new(1);
    // A byte-order mark is document metadata too.
    p.save(json!({ "body": "\u{feff}# Spec\r\n\r\n## Part\r\n\r\ntext\r\n" }));
    let before = p.file();
    assert!(before.contains("has_bom: true"), "{before}");

    p.save(json!({ "add_task_ids": ["t1"] }));

    let after = p.file();
    let unrelated = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|l| {
                !l.starts_with("updated_at:")
                    && !l.starts_with("task_ids:")
                    && *l != "- t1"
                    && !l.is_empty()
            })
            .map(String::from)
            .collect()
    };
    assert_eq!(unrelated(&before), unrelated(&after));
    let body = |text: &str| {
        text.split_once("\n---\n")
            .expect("frontmatter")
            .1
            .to_string()
    };
    assert_eq!(body(&before), body(&after));
}

#[test]
fn a_delta_can_accompany_a_metadata_change() {
    let mut p = Project::new(1);
    p.save(json!({ "add_task_ids": ["t1"], "title": "Renamed" }));
    assert_eq!(p.task_ids(), ["t1"]);
    assert!(p.file().contains("title: Renamed"));
}

// -- AC3: concurrent processes --

#[test]
fn processes_that_add_different_ids_at_the_same_time_all_survive() {
    const TASKS: usize = 9;
    let mut p = Project::new(TASKS);
    p.save(json!({ "task_ids": ["t1"] }));

    // Held by the test so that every process is running before any of them
    // can read the document.
    let holder = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(p.sandbox.handoff().join("docs.lock"))
        .expect("open lock file");
    fs2::FileExt::lock_exclusive(&holder).expect("lock");
    let children: Vec<Child> = (2..=TASKS).map(|n| p.spawn_add(&format!("t{n}"))).collect();
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(p.task_ids(), ["t1"], "no writer may pass the lock");
    fs2::FileExt::unlock(&holder).expect("unlock");

    for child in children {
        let out = child.wait_with_output().expect("wait");
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let mut ids = p.task_ids();
    ids.sort();
    let expected: Vec<String> = (1..=TASKS).map(|n| format!("t{n}")).collect();
    assert_eq!(ids, expected);
    for id in &expected {
        assert!(p.task_links_doc(id), "no link on {id}");
    }
}

#[test]
fn a_running_server_adds_to_what_another_process_wrote() {
    let mut p = Project::new(3);
    p.save(json!({ "add_task_ids": ["t1"] }));
    assert_eq!(p.task_ids(), ["t1"]);
    let out = p
        .sandbox
        .cli(&["doc", "save", "--doc-id", &p.doc_id, "--add-task-ids", "t2"]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    p.save(json!({ "add_task_ids": ["t3"] }));
    assert_eq!(p.task_ids(), ["t1", "t2", "t3"]);
}

// -- AC4 and argument errors --

#[test]
fn contradicting_or_malformed_arguments_are_rejected_and_write_nothing() {
    let mut p = Project::new(2);
    p.save(json!({ "task_ids": ["t1"] }));
    let before = snapshot(&p.sandbox.handoff());

    for (arguments, expected) in [
        (
            json!({ "task_ids": ["t2"], "add_task_ids": ["t2"] }),
            "cannot be combined",
        ),
        (
            json!({ "task_ids": ["t1"], "remove_task_ids": ["t1"] }),
            "cannot be combined",
        ),
        (
            json!({ "task_ids": [], "add_task_ids": [], "body": "# Other\n" }),
            "cannot be combined",
        ),
        (
            json!({ "add_task_ids": ["t2"], "remove_task_ids": ["t2"], "title": "No" }),
            "both",
        ),
        (
            json!({ "add_task_ids": "t2" }),
            "must be an array of strings",
        ),
        (
            json!({ "add_task_ids": [2] }),
            "must be an array of strings",
        ),
        (json!({ "add_task_ids": [""] }), "array of task id strings"),
        (
            json!({ "remove_task_ids": null }),
            "array of task id strings",
        ),
    ] {
        let error = p.save_error(arguments.clone());
        assert!(error.contains(expected), "{arguments}: {error}");
    }

    assert_eq!(before, snapshot(&p.sandbox.handoff()));
}

// -- AC5 --

#[test]
fn adding_a_present_id_or_removing_an_absent_one_writes_nothing() {
    let mut p = Project::new(2);
    p.save(json!({ "task_ids": ["t1"] }));
    let before = snapshot(&p.sandbox.handoff());

    for arguments in [
        json!({ "add_task_ids": ["t1"] }),
        json!({ "remove_task_ids": ["t2", "t999"] }),
        json!({ "add_task_ids": [], "remove_task_ids": [] }),
    ] {
        let out = p.save(arguments);
        assert_eq!(out["task_ids"], json!(["t1"]), "{out}");
        assert_eq!(out["warnings"], json!([]), "{out}");
        assert_eq!(out["schedule_stale"], false, "{out}");
    }

    assert_eq!(before, snapshot(&p.sandbox.handoff()));
}

#[test]
fn an_unknown_task_is_reported_and_left_out_like_task_ids() {
    let mut p = Project::new(1);
    let out = p.save(json!({ "add_task_ids": ["t999", "t1", "t1"] }));
    assert_eq!(out["task_ids"], json!(["t1"]), "{out}");
    assert!(
        out["warnings"].to_string().contains("t999"),
        "the unresolved id must be named: {out}"
    );
    assert_eq!(p.task_ids(), ["t1"]);
}

// -- CLI --

#[test]
fn cli_accepts_a_single_id_and_a_comma_list() {
    let mut p = Project::new(3);
    let doc_id = p.doc_id.clone();
    let save = |p: &Project, flag: &str, value: &str| {
        let out = p
            .sandbox
            .cli(&["doc", "save", "--doc-id", &doc_id, flag, value]);
        assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
        out.json()
    };

    let out = save(&p, "--add-task-ids", "t1");
    assert_eq!(out["task_ids"], json!(["t1"]), "{out}");
    let out = save(&p, "--add-task-ids", "t2,t3");
    assert_eq!(out["task_ids"], json!(["t1", "t2", "t3"]), "{out}");
    let out = save(&p, "--remove-task-ids", "t2");
    assert_eq!(out["task_ids"], json!(["t1", "t3"]), "{out}");
    let out = save(&p, "--remove-task-ids", "t1, t3");
    assert_eq!(out["task_ids"], json!([]), "{out}");
    assert_eq!(p.task_ids(), Vec::<String>::new());
    assert!(!p.task_links_doc("t1"));
}

#[test]
fn the_tool_schema_declares_both_arguments() {
    let mut p = Project::new(0);
    let definition = p.server.tool_definition(SAVE);
    for name in ["add_task_ids", "remove_task_ids"] {
        assert_eq!(
            definition["inputSchema"]["properties"][name]["type"], "array",
            "{definition}"
        );
    }
}

// -- The replacing list arguments --

/// The stored `tags`, `scope_paths` and `task_ids` of the document.
fn lists(p: &mut Project) -> Value {
    let doc = p.server.call(
        "handoff_doc_get",
        json!({ "doc_id": p.doc_id, "format": "meta" }),
    );
    let list = |key: &str| match &doc[key] {
        Value::Null => json!([]),
        value => value.clone(),
    };
    json!({ "tags": list("tags"), "scope_paths": list("scope_paths"),
            "task_ids": list("task_ids") })
}

#[test]
fn cli_reads_one_value_of_a_replacing_list_flag_as_a_one_element_list() {
    let mut p = Project::new(2);
    p.save(json!({ "task_ids": ["t1", "t2"] }));
    let doc_id = p.doc_id.clone();
    let save = |p: &Project, flag: &str, value: &str| {
        let out = p
            .sandbox
            .cli(&["doc", "save", "--doc-id", &doc_id, flag, value]);
        assert_eq!(out.code, 0, "{flag} {value}: {}{}", out.stdout, out.stderr);
    };

    save(&p, "--task-ids", "t1");
    assert_eq!(p.task_ids(), ["t1"]);
    assert!(p.task_links_doc("t1"), "the named task must stay linked");
    assert!(!p.task_links_doc("t2"));

    save(&p, "--tags", "z");
    save(&p, "--scope-paths", "lib/");
    assert_eq!(
        lists(&mut p),
        json!({ "tags": ["z"], "scope_paths": ["lib/"], "task_ids": ["t1"] })
    );

    save(&p, "--task-ids", "t1,t2");
    save(&p, "--tags", "a, b");
    save(&p, "--scope-paths", "src/,lib/");
    assert_eq!(
        lists(&mut p),
        json!({ "tags": ["a", "b"], "scope_paths": ["src/", "lib/"], "task_ids": ["t1", "t2"] })
    );

    // An explicit empty array clears on purpose.
    save(&p, "--task-ids", "[]");
    save(&p, "--tags", "[]");
    save(&p, "--scope-paths", "[]");
    assert_eq!(
        lists(&mut p),
        json!({ "tags": [], "scope_paths": [], "task_ids": [] })
    );
    assert!(!p.task_links_doc("t1"));
}

#[test]
fn cli_rejects_a_blank_value_of_a_replacing_list_flag_and_writes_nothing() {
    let mut p = Project::new(1);
    p.save(json!({ "task_ids": ["t1"] }));
    let before = snapshot(&p.sandbox.handoff());

    for flag in ["--task-ids", "--tags", "--scope-paths"] {
        for value in ["", " , "] {
            let out = p
                .sandbox
                .cli(&["doc", "save", "--doc-id", &p.doc_id, flag, value]);
            assert_ne!(out.code, 0, "{flag} {value:?}: {}", out.stdout);
            let text = format!("{}{}", out.stdout, out.stderr);
            assert!(text.contains(flag) && text.contains("[]"), "{text}");
        }
    }

    assert_eq!(before, snapshot(&p.sandbox.handoff()));
}

#[test]
fn a_replacing_list_argument_that_is_not_an_array_of_strings_writes_nothing() {
    let mut p = Project::new(1);
    p.save(json!({ "task_ids": ["t1"] }));
    let before = snapshot(&p.sandbox.handoff());

    for key in ["task_ids", "tags", "scope_paths"] {
        for value in [json!(null), json!("t1"), json!([1]), json!({ "a": "b" })] {
            let mut arguments = json!({ "title": "No" });
            arguments[key] = value.clone();
            let error = p.save_error(arguments);
            assert!(
                error.contains(&format!("'{key}' must be an array")),
                "{key}={value}: {error}"
            );
            // A new document is not left behind either.
            let mut arguments = json!({ "slug": "other", "title": "Other", "body": "# O\n" });
            arguments[key] = value;
            p.server.err(SAVE, arguments);
        }
    }
    p.save_error(json!({ "task_ids": [""] }));
    let out = p
        .sandbox
        .cli(&["doc", "save", "--doc-id", &p.doc_id, "--tags", "{\"a\":1}"]);
    assert_ne!(out.code, 0, "{}", out.stdout);

    assert_eq!(before, snapshot(&p.sandbox.handoff()));
}

#[test]
fn cli_keeps_a_single_tag_on_the_other_tools_that_take_a_list() {
    let p = Project::new(0);
    let out = p.sandbox.cli(&[
        "memory",
        "save",
        "--text",
        "one tag rule",
        "--kind",
        "rule",
        "--tags",
        "solo",
        "--scope-paths",
        "src/",
    ]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    // Query results omit tags and scope paths, so read the stored entry.
    let stored: String = snapshot(&p.sandbox.handoff().join("memory"))
        .iter()
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .collect();
    assert!(stored.contains("solo"), "{stored}");
    assert!(stored.contains("src/"), "{stored}");

    // A one-value filter filters instead of being ignored.
    let out = p.sandbox.cli(&["doc", "list", "--tags", "absent"]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    assert!(!out.stdout.contains(&p.doc_id), "{}", out.stdout);
    let out = p.sandbox.cli(&["doc", "list", "--tags", "keep"]);
    assert!(out.stdout.contains(&p.doc_id), "{}", out.stdout);
}
