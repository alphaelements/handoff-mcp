//! What the server says before anything is planned (FR-RMAP-022,
//! SPEC-RMAP-019): the instructions sent at `initialize`, and the `next_step`
//! of a `next` that has no plan to answer from. The calls a `next_step` shows
//! are run as written.

use serde_json::{json, Value};

use crate::support::call_examples::{calls, Call};
use crate::support::onboarding_e2e::{Sandbox, Server};

const ROADMAP: &str = "handoff_roadmap";

fn project() -> (Sandbox, Server) {
    let sandbox = Sandbox::initialized("");
    let server = sandbox.server();
    (sandbox, server)
}

fn next(server: &mut Server) -> Value {
    server.call(ROADMAP, json!({ "action": "next" }))
}

fn new_task(server: &mut Server, id: &str) {
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": id, "title": format!("Task {id}") } }),
    );
}

/// The `next_step` of an answer that must be `no_plan`.
fn next_step(response: &Value) -> String {
    assert_eq!(response["state"], "no_plan", "{response}");
    response["next_step"]
        .as_str()
        .unwrap_or_else(|| panic!("no next_step: {response}"))
        .to_string()
}

fn arguments(call: &Call) -> Value {
    call.arguments
        .clone()
        .unwrap_or_else(|e| panic!("{}: {e}", call.tool))
}

/// Runs every call `text` shows, as written.
fn run_all(server: &mut Server, text: &str) -> Vec<String> {
    let found = calls(text);
    assert!(!found.is_empty(), "no call in: {text}");
    found
        .iter()
        .map(|call| {
            server.ok(&call.tool, arguments(call));
            call.tool.clone()
        })
        .collect()
}

#[test]
fn instructions_fit_and_show_where_things_are_filed() {
    let (_sandbox, mut server) = project();
    let response = server.request("initialize", json!({}));
    let text = response["result"]["instructions"]
        .as_str()
        .expect("instructions");

    assert!(text.chars().count() <= 2048, "{}", text.chars().count());
    for part in [
        "handoff_review_add",
        "item_type decision, confirmation, information or action",
        "A question is a board item, not a task.",
        "doc_type=\"plan\", layer=\"requirement\"",
        "plan_items",
        "handoff_roadmap(action=\"next\")",
        "project_dir",
        "Do not edit files in .handoff/ yourself.",
        "review_board.md",
    ] {
        assert!(text.contains(part), "missing {part:?}");
    }
    assert!(!text.contains("requiring user confirmation"), "{text}");
}

#[test]
fn without_a_plan_the_next_step_carried_out_literally_leads_to_ready() {
    let (sandbox, mut server) = project();
    new_task(&mut server, "t1");

    let step = next_step(&next(&mut server));
    assert!(
        step.starts_with("No plan is stored in this project."),
        "{step}"
    );
    let cli = sandbox.cli(&["roadmap", "next"]);
    assert_eq!(cli.json()["next_step"], step.as_str(), "{}", cli.stdout);

    let step = step.replace("<task id>", "t1");
    let run = run_all(&mut server, &step);
    assert_eq!(
        run,
        ["handoff_doc_save", "handoff_update_task", ROADMAP],
        "{step}"
    );

    let answer = next(&mut server);
    assert_eq!(answer["state"], "ready", "{answer}");
    assert_eq!(answer["tracks"]["main"]["batch"][0]["id"], "t1", "{answer}");
    assert!(answer.get("next_step").is_none(), "{answer}");
}

/// A document that is no plan may hold the slug and the first item ids.
#[test]
fn the_shown_slug_and_ids_are_ones_nothing_else_uses() {
    let (_sandbox, mut server) = project();
    new_task(&mut server, "t1");
    server.ok(
        "handoff_doc_save",
        json!({ "slug": "roadmap", "title": "Notes", "doc_type": "spec", "layer": "requirement",
                "body": "# Notes\n\n## PL-001 Taken\n- order: 1\n" }),
    );

    let step = next_step(&next(&mut server)).replace("<task id>", "t1");
    run_all(&mut server, &step);

    assert_eq!(next(&mut server)["state"], "ready", "{step}");
}

/// Saves a plan document and returns its id.
fn save_plan(server: &mut Server, slug: &str, layer: Option<&str>, body: &str) -> String {
    let mut args = json!({ "slug": slug, "title": slug, "doc_type": "plan", "body": body });
    if let Some(layer) = layer {
        args["layer"] = json!(layer);
    }
    let saved = server.call("handoff_doc_save", args);
    saved["doc_id"].as_str().expect("doc_id").to_string()
}

/// Follows the text for a plan document that cannot be used: reads it, saves it
/// again as shown and puts the task on its step.
fn repair(server: &mut Server, step: &str, body: &str) {
    let found = calls(step);
    let tools: Vec<&str> = found.iter().map(|c| c.tool.as_str()).collect();
    assert_eq!(
        tools,
        ["handoff_doc_get", "handoff_doc_save", "handoff_update_task"],
        "{step}"
    );
    server.ok("handoff_doc_get", arguments(&found[0]));
    let mut save = arguments(&found[1]);
    assert_eq!(save["layer"], "requirement", "{step}");
    // The body is the one part the reader writes.
    save["body"] = json!(body);
    server.ok("handoff_doc_save", save);
    let mut link = arguments(&found[2]);
    link["task"]["id"] = json!("t1");
    server.ok("handoff_update_task", link);
}

#[test]
fn a_plan_document_without_a_layer_is_named_and_can_be_repaired() {
    let (_sandbox, mut server) = project();
    new_task(&mut server, "t1");
    let id = save_plan(&mut server, "launch", None, "# Launch\n\nShip it.\n");

    let step = next_step(&next(&mut server));
    assert!(
        step.starts_with(
            "Plan document \"launch\" has no plan items, so it is not used: no `layer`."
        ),
        "{step}"
    );
    assert!(step.contains(&format!("doc_id=\"{id}\"")), "{step}");

    repair(
        &mut server,
        &step,
        "# Launch\n\n## PL-001 Ship\n- order: 1\n",
    );
    assert_eq!(next(&mut server)["state"], "ready");
}

#[test]
fn a_plan_document_without_plan_headings_says_so() {
    let (_sandbox, mut server) = project();
    new_task(&mut server, "t1");
    save_plan(
        &mut server,
        "launch",
        Some("requirement"),
        "# Launch\n\nShip it.\n",
    );

    let step = next_step(&next(&mut server));
    assert!(step.contains("no \"## PL-001 <title>\" headings"), "{step}");
    repair(
        &mut server,
        &step,
        "# Launch\n\n## PL-001 Ship\n- order: 1\n",
    );
    assert_eq!(next(&mut server)["state"], "ready");
}

/// Two plans that carry the same item id both lose it.
#[test]
fn item_ids_used_twice_are_named_as_the_reason() {
    let (_sandbox, mut server) = project();
    new_task(&mut server, "t1");
    let body = "# P\n\n## PL-001 Ship\n- order: 1\n";
    save_plan(&mut server, "first", Some("requirement"), body);
    save_plan(&mut server, "second", Some("requirement"), body);

    let step = next_step(&next(&mut server));
    assert!(
        step.contains("its item ids (PL-001) are also used by another item"),
        "{step}"
    );
}

const ONE_STEP: &str = "# P\n\n## PL-001 Ship\n- order: 1\n";

fn finished_plan(server: &mut Server) {
    new_task(server, "t1");
    save_plan(server, "done-plan", Some("requirement"), ONE_STEP);
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "plan_items": ["PL-001"] } }),
    );
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "status": "done",
                          "schedule": { "estimate_hours": 1 } } }),
    );
}

#[test]
fn with_every_plan_finished_a_new_plan_is_not_urged() {
    let (_sandbox, mut server) = project();
    finished_plan(&mut server);

    let step = next_step(&next(&mut server));
    assert!(
        step.starts_with("Every stored plan is finished or closed: done-plan."),
        "{step}"
    );
    assert!(step.contains("`selector`"), "{step}");
    assert!(
        step.contains("when the user wants more work planned"),
        "{step}"
    );
    assert!(!step.contains("No plan is stored"), "{step}");

    // Naming it looks at it.
    let named = server.call(
        ROADMAP,
        json!({ "action": "next", "selector": "done-plan" }),
    );
    assert_eq!(named["state"], "complete", "{named}");
    assert!(named.get("next_step").is_none(), "{named}");
}

/// The plan the user has just saved must not go unmentioned because an older
/// one is finished.
#[test]
fn a_finished_plan_and_an_unusable_one_are_both_named() {
    let (_sandbox, mut server) = project();
    finished_plan(&mut server);
    save_plan(&mut server, "launch", None, "# Launch\n");

    let step = next_step(&next(&mut server));
    assert!(step.contains("finished or closed: done-plan."), "{step}");
    assert!(step.contains("\"launch\""), "{step}");
    assert!(step.contains("no `layer`"), "{step}");
}
