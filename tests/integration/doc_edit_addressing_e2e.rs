//! Real-binary E2E: an edit of a document reaches exactly the section or item
//! it names.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot, Sandbox, Server};

const VERIFY: &str = "handoff_doc_verify";
const BODY: &str = "# Doc\n\n## A\n\nalpha\n\n## B\n\nbeta\n\n## C\n\ngamma\n";

fn project() -> (Sandbox, Server) {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    server.ok(
        "handoff_doc_save",
        json!({ "slug": "d", "title": "D", "body": BODY }),
    );
    (sandbox, server)
}

fn body(server: &mut Server) -> String {
    let doc = server.call("handoff_doc_get", json!({ "doc_id": "d" }));
    doc["body"].as_str().expect("body").to_string()
}

fn headings(server: &mut Server) -> Vec<String> {
    let doc = server.call("handoff_doc_get", json!({ "doc_id": "d" }));
    doc["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .map(|s| s["heading"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[test]
fn a_section_written_without_a_final_line_break_leaves_the_next_heading_alone() {
    let (sandbox, mut server) = project();
    let before = headings(&mut server);
    let seq = before.iter().position(|h| h.contains('A')).unwrap();

    server.ok(
        "handoff_doc_update_section",
        json!({ "doc_id": "d", "seq": seq, "new_content": "## A\n\nnew" }),
    );
    assert_eq!(body(&mut server), BODY.replace("alpha", "new"));
    assert_eq!(headings(&mut server), before);

    // What `--new-content "$(cat file)"` passes, on the following section.
    let out = sandbox.cli(&[
        "doc",
        "update-section",
        "--doc-id",
        "d",
        "--seq",
        &(seq + 1).to_string(),
        "--new-content",
        "## B\n\nsecond",
    ]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let expected = BODY.replace("alpha", "new").replace("beta", "second");
    assert_eq!(body(&mut server), expected);
    assert_eq!(headings(&mut server), before);

    // A final line break given by the caller is kept as it is.
    server.ok(
        "handoff_doc_update_section",
        json!({ "doc_id": "d", "seq": seq, "new_content": "## A\n\nnew\n" }),
    );
    assert_eq!(body(&mut server), expected.replace("new\n\n", "new\n"));
}

#[test]
fn crlf_line_breaks_are_put_back_as_they_were() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let text = BODY.replace('\n', "\r\n");
    server.ok(
        "handoff_doc_save",
        json!({ "slug": "d", "title": "D", "body": text }),
    );
    let seq = headings(&mut server)
        .iter()
        .position(|h| h.contains('A'))
        .unwrap();
    server.ok(
        "handoff_doc_update_section",
        json!({ "doc_id": "d", "seq": seq, "new_content": "## A\r\n\r\nnew" }),
    );
    assert_eq!(body(&mut server), text.replace("alpha", "new"));
}

/// A mistyped item number used to be read as "no item", which verified or
/// skipped the whole section.
#[test]
fn a_sub_item_address_of_the_wrong_type_changes_nothing() {
    let (sandbox, mut server) = project();
    server.ok(VERIFY, json!({ "doc_id": "d", "action": "generate" }));
    server.ok(
        VERIFY,
        json!({ "doc_id": "d", "action": "add_item", "fragment_seq": 1, "description": "x" }),
    );
    let before = snapshot(&sandbox.handoff().join("docs"));

    for action in [
        "check",
        "uncheck",
        "skip",
        "set_dev_stage",
        "set_priority",
        "set_refs",
    ] {
        for (key, value) in [
            ("sub_item_index", json!("abc")),
            ("sub_item_index", json!(-1)),
            ("sub_item_index", json!(1.5)),
            ("sub_item_index", json!([0])),
            ("sub_item_id", json!(true)),
            ("sub_item_id", json!(1)),
        ] {
            let mut arguments = json!({
                "doc_id": "d", "action": action, "fragment_seq": 1,
                "dev_stage": "tested", "priority": "P1", "impl_refs": [{ "path": "a.rs" }],
            });
            arguments[key] = value;
            let error = server.err(VERIFY, arguments);
            assert!(error.contains(key), "{action} {key}: {error}");
        }
    }
    let error = server.err(
        VERIFY,
        json!({ "doc_id": "d", "action": "add_item", "fragment_seq": "1", "label": "x" }),
    );
    assert!(error.contains("fragment_seq"), "{error}");
    for args in [["--sub-item-index", "abc"], ["--fragment-seq", "one"]] {
        let command = ["doc", "verify", "--doc-id", "d", "--action", "check"];
        let out = sandbox.cli(&[&command[..], &args].concat());
        assert_ne!(out.code, 0, "{args:?}: {}", out.stdout);
    }
    let bare = [
        "doc",
        "verify",
        "--doc-id",
        "d",
        "--action",
        "check",
        "--fragment-seq",
        "1",
        "--sub-item-id",
    ];
    assert_ne!(sandbox.cli(&bare).code, 0);
    assert_eq!(snapshot(&sandbox.handoff().join("docs")), before);

    // The right address still reaches the one item.
    server.ok(
        VERIFY,
        json!({ "doc_id": "d", "action": "check", "fragment_seq": 1, "sub_item_index": 0 }),
    );
    let status = server.call(
        "handoff_doc_verify_status",
        json!({ "doc_id": "d", "include_items": true }),
    );
    let item = status["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["fragment_seq"] == 1)
        .unwrap();
    assert_eq!(item["status"], "pending", "{item}");
    assert_eq!(item["sub_items"][0]["status"], "verified", "{item}");
}

#[test]
fn a_null_list_on_the_command_line_does_not_unlink_the_tasks() {
    let (sandbox, mut server) = project();
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "title": "t" } }),
    );
    let doc_id = server.call("handoff_doc_get", json!({ "doc_id": "d" }))["id"].clone();
    server.ok(
        "handoff_doc_save",
        json!({ "doc_id": doc_id, "task_ids": ["t1"] }),
    );
    let doc_id = doc_id.as_str().unwrap();
    let out = sandbox.cli(&["doc", "save", "--doc-id", doc_id, "--task-ids", "null"]);
    assert!(out.stdout.contains("needs a list"), "{}", out.stdout);
    let doc: Value = server.call("handoff_doc_get", json!({ "doc_id": "d" }));
    assert_eq!(doc["task_ids"], json!(["t1"]));
}

#[test]
fn text_put_before_the_first_heading_leaves_that_heading_alone() {
    let (_sandbox, mut server) = project();
    let before = headings(&mut server);
    server.ok(
        "handoff_doc_update_section",
        json!({ "doc_id": "d", "seq": 0, "new_content": "preface" }),
    );
    assert_eq!(body(&mut server), format!("preface\n\n{BODY}"));
    assert_eq!(headings(&mut server), before);
}

#[test]
fn check_all_refuses_an_address_instead_of_verifying_everything() {
    let (sandbox, mut server) = project();
    server.ok(VERIFY, json!({ "doc_id": "d", "action": "generate" }));
    let before = snapshot(&sandbox.handoff().join("docs"));
    for key in ["fragment_seq", "sub_item_index"] {
        let error = server.err(
            VERIFY,
            json!({ "doc_id": "d", "action": "check_all", key: 0 }),
        );
        assert!(error.contains(key), "{error}");
    }
    assert_eq!(snapshot(&sandbox.handoff().join("docs")), before);
}
