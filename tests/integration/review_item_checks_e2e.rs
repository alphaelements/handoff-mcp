//! What `handoff_review_add` rejects and warns about, the examples in its
//! description (FR-RMAP-024), and the warning for a checked criterion that an
//! update drops. Runs the real binary over MCP.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

fn project() -> (Sandbox, Server) {
    let sandbox = Sandbox::initialized("");
    let server = sandbox.server();
    (sandbox, server)
}

fn add(server: &mut Server, extra: Value) -> Value {
    let mut args = json!({ "title": "T", "category": "設計判断" });
    args.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    server.call("handoff_review_add", args)
}

fn warnings(reply: &Value) -> Vec<String> {
    serde_json::from_value(reply["warnings"].clone()).unwrap()
}

const CHOICES: &str = "Which?\n\n- [ ] A\n- [ ] B";

/// The four examples are in the description word for word, and each is accepted
/// without a warning.
#[test]
fn the_examples_of_the_description_are_filed_without_a_warning() {
    let (_sandbox, mut server) = project();
    let tool = server.tool_definition("handoff_review_add");
    let description = tool["inputSchema"]["properties"]["item_type"]["description"]
        .as_str()
        .unwrap();
    let examples = [
        (
            "decision",
            "Which format do we store settings in?\n\n- [ ] Option A: JSON - no new dependency\n\
             - [ ] Option B: TOML - allows comments",
        ),
        (
            "confirmation",
            "Open /login and compare it with the images. Correct: same fields, nothing overlaps.",
        ),
        (
            "action",
            "1. Create a deploy key in the console.\n2. Write its id after メモ:.",
        ),
        ("information", "The API limit is now 100 requests/min."),
    ];
    for (item_type, body) in examples {
        // As JSON writes it, which is how the description quotes it.
        let quoted = serde_json::to_string(body).unwrap();
        assert!(
            description.contains(&format!("body {quoted}")),
            "{item_type}: {description}"
        );
        let mut args = json!({ "item_type": item_type, "body": body });
        if item_type == "decision" {
            args["recommended"] = json!("Option A");
            args["provisional"] = json!(true);
        }
        let reply = add(&mut server, args);
        assert_eq!(warnings(&reply), Vec::<String>::new(), "{item_type}");
        let item = server.call("handoff_review_read", json!({ "id": reply["id"] }));
        assert_eq!(item["status"], "pending", "{item}");
    }
}

#[test]
fn a_decision_with_a_ticked_choice_is_rejected_in_every_form() {
    let (sandbox, mut server) = project();
    for ticked in ["- [x] A", "* [X] A", "1. [x] A", "- [ ] A\n  - [x] A1"] {
        let error = server.err(
            "handoff_review_add",
            json!({ "title": "T", "category": "設計判断", "item_type": "decision",
                "body": format!("Which?\n\n{ticked}\n- [ ] B"), "recommended": "B" }),
        );
        assert!(
            error.contains("ticked choice") && error.contains("recommended"),
            "{ticked}: {error}"
        );
    }
    assert!(!sandbox.handoff().join("review_board.md").exists());
    // Elsewhere a ticked line is a list of what was done.
    let reply = add(
        &mut server,
        json!({ "item_type": "confirmation", "body": "- [x] built" }),
    );
    assert_eq!(warnings(&reply), Vec::<String>::new());
}

#[test]
fn an_item_that_looks_wrong_is_filed_with_a_warning() {
    let (_sandbox, mut server) = project();
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "title": "Known" } }),
    );
    let saved = server.call(
        "handoff_doc_save",
        json!({ "slug": "known", "title": "K", "body": "# K\n" }),
    );
    let cases = [
        (
            json!({ "item_type": "decision", "body": "Which?" }),
            Some("offers 0 choice"),
        ),
        (
            json!({ "item_type": "decision", "body": "Which?\n\n- [ ] A" }),
            Some("offers 1 choice"),
        ),
        (json!({ "item_type": "decision", "body": CHOICES }), None),
        (
            json!({ "task_id": "t9" }),
            Some("task_id 't9' names no task"),
        ),
        (json!({ "task_id": "t1" }), None),
        (
            json!({ "doc_id": "nowhere" }),
            Some("doc_id 'nowhere' names no document"),
        ),
        (json!({ "doc_id": "known" }), None),
        (json!({ "doc_id": saved["doc_id"] }), None),
        (
            json!({ "similarity_pct": 0.97, "threshold": 99 }),
            Some("different units"),
        ),
        (
            json!({ "similarity_pct": 97.5, "threshold": 0.99 }),
            Some("different units"),
        ),
        (json!({ "similarity_pct": 97.5, "threshold": 99 }), None),
        (json!({ "similarity_pct": 0, "threshold": 99 }), None),
    ];
    for (args, expected) in cases {
        let found = warnings(&add(&mut server, args.clone()));
        match expected {
            Some(part) => {
                assert!(
                    found.len() == 1 && found[0].contains(part),
                    "{args}: {found:?}"
                );
            }
            None => assert_eq!(found, Vec::<String>::new(), "{args}"),
        }
    }
}

#[test]
fn a_replaced_list_that_loses_a_checked_criterion_is_a_warning() {
    let (_sandbox, mut server) = project();
    let mut update = |task: Value| server.ok("handoff_update_task", json!({ "task": task }));
    let code = "CHECKED_CRITERION_LOST";
    let both = json!([{ "item": "a", "checked": true }, { "item": "b" }]);
    update(json!({ "id": "t1", "title": "T", "done_criteria": both }));
    for (criteria, warned) in [
        (
            json!([{ "item": "a", "checked": true }, { "item": "b", "checked": true }]),
            false,
        ),
        (
            json!([{ "item": "a", "checked": false }, { "item": "b", "checked": true }]),
            false,
        ),
        (json!([{ "item": "a" }, { "item": "c" }]), true),
        (json!([{ "item": "a" }]), false),
    ] {
        let reply = update(json!({ "id": "t1", "done_criteria": criteria }));
        assert_eq!(reply.contains(code), warned, "{criteria}: {reply}");
    }
}
