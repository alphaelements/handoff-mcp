//! Real-binary E2E for the recommendation of a design decision on the review
//! board (FR-RMAP-016, FR-RMAP-017, SPEC-RMAP-014) and for how
//! `decision_mode` is chosen (FR-RMAP-015, SPEC-RMAP-010).

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

const ADD: &str = "handoff_review_add";
const LIST: &str = "handoff_review_list";
const READ: &str = "handoff_review_read";
const ROADMAP: &str = "handoff_roadmap";
const UPDATE_CONFIG: &str = "handoff_update_config";
const CHOICE_A: &str = "A: keep the rules longest";
const CHOICE_B: &str = "B: keep the current order";

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn new(config_tail: &str) -> Self {
        let sandbox = Sandbox::initialized(config_tail);
        let server = sandbox.server();
        Self { sandbox, server }
    }

    fn board_path(&self) -> std::path::PathBuf {
        self.sandbox.handoff().join("review_board.md")
    }

    /// The board text, `None` when there is no board.
    fn board(&self) -> Option<String> {
        std::fs::read_to_string(self.board_path()).ok()
    }

    fn write_board(&self, text: &str) {
        std::fs::write(self.board_path(), text).unwrap();
    }

    /// Ticks the choice line `choice` of the board, as a user would.
    fn tick(&self, choice: &str) {
        let text = self.board().expect("board");
        let line = format!("- [ ] {choice}\n");
        assert!(text.contains(&line), "{choice}: {text}");
        self.write_board(&text.replacen(&line, &format!("- [x] {choice}\n"), 1));
    }

    /// Adds a decision offering [`CHOICE_A`] and [`CHOICE_B`] with `extra`
    /// merged into the arguments; the new id.
    fn decision(&mut self, title: &str, extra: Value) -> String {
        let mut args = decision_args(title, &body(&[CHOICE_A, CHOICE_B]));
        merge(&mut args, extra);
        self.server.call(ADD, args)["id"]
            .as_str()
            .expect("id")
            .to_string()
    }

    fn read(&mut self, id: &str) -> Value {
        self.server.call(READ, json!({ "id": id }))
    }

    fn listed(&mut self, id: &str) -> Value {
        let list = self.server.call(LIST, json!({}));
        list["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|item| item["id"] == id)
            .unwrap_or_else(|| panic!("{id} not listed: {list}"))
            .clone()
    }

    fn review_board(&mut self) -> Value {
        self.server.call("handoff_load_context", json!({}))["review_board"].clone()
    }
}

fn body(choices: &[&str]) -> String {
    let lines: Vec<String> = choices.iter().map(|c| format!("- [ ] {c}")).collect();
    format!("Which one?\n\n{}", lines.join("\n"))
}

fn decision_args(title: &str, body: &str) -> Value {
    json!({ "title": title, "category": "Design", "item_type": "decision", "body": body })
}

fn merge(into: &mut Value, extra: Value) {
    for (key, value) in extra.as_object().expect("object") {
        into[key] = value.clone();
    }
}

fn provisional(recommended: &str) -> Value {
    json!({ "recommended": recommended, "provisional": true })
}

fn assert_recommendation(item: &Value, recommended: Value, provisional: bool, selected: Value) {
    assert_eq!(item["recommended"], recommended, "{item}");
    assert_eq!(item["provisional"], json!(provisional), "{item}");
    assert_eq!(item["recommended_selected"], selected, "{item}");
}

// ===========================================================================
// handoff_review_add: what is accepted and written
// ===========================================================================

#[test]
fn the_tool_declares_recommended_and_provisional() {
    let mut p = Project::new("");
    let schema = p.server.tool_definition(ADD)["inputSchema"].clone();
    assert_eq!(schema["properties"]["recommended"]["type"], "string");
    assert_eq!(schema["properties"]["provisional"]["type"], "boolean");
}

#[test]
fn a_short_recommendation_is_written_as_the_choice_it_names() {
    let mut p = Project::new("");
    let id = p.decision("Cut order", provisional("  A:  "));
    let text = p.board().unwrap();
    assert!(
        text.contains(&format!(
            "- item_type: decision\n- recommended: {CHOICE_A}\n- provisional: true\n"
        )),
        "{text}"
    );
    let item = p.read(&id);
    assert_recommendation(&item, json!(CHOICE_A), true, Value::Null);
    assert_eq!(item["status"], "pending");
}

#[test]
fn an_exact_choice_wins_over_the_choices_it_starts() {
    let mut p = Project::new("");
    let mut args = decision_args("T", &body(&["Plan", "Plan B"]));
    args["recommended"] = json!("Plan");
    let id = p.server.call(ADD, args)["id"].as_str().unwrap().to_string();
    let item = p.read(&id);
    assert_recommendation(&item, json!("Plan"), false, Value::Null);
    assert!(!p.board().unwrap().contains("- provisional:"));
}

#[test]
fn a_rejected_recommendation_writes_nothing() {
    let mut p = Project::new("");
    let choices = body(&["案 A: one", "案 AB: two"]);
    let ticked = "Which?\n\n- [x] A\n- [ ] B";
    let fenced = "Which?\n\n```\n- [ ] C: in code\n```\n\n- [ ] A\n- [ ] B";
    let cases: Vec<(Value, &str)> = vec![
        // SPEC-RMAP-014 AC1: two choices start with it.
        (
            json!({ "body": choices, "recommended": "案 A" }),
            "more than one",
        ),
        (
            json!({ "body": choices, "recommended": "案 C" }),
            "no choice",
        ),
        (
            json!({ "body": body(&["Same", "Same"]), "recommended": "Same" }),
            "more than one",
        ),
        // The confirmation box is not a choice, nor is a line in a code block.
        (
            json!({ "body": "Which?", "recommended": "確認済み" }),
            "no choice",
        ),
        (json!({ "body": fenced, "recommended": "C:" }), "no choice"),
        // FR-RMAP-016 AC5.
        (
            json!({ "body": body(&["A", "B"]), "provisional": true }),
            "requires 'recommended'",
        ),
        (
            json!({ "body": body(&["A", "B"]), "recommended": "  ", "provisional": true }),
            "requires 'recommended'",
        ),
        // FR-RMAP-016 AC8.
        (
            json!({ "body": ticked, "recommended": "B", "provisional": true }),
            "ticked",
        ),
        (
            json!({ "body": body(&["A", "B"]), "recommended": "Z", "provisional": true }),
            "no choice",
        ),
        // Only for a decision.
        (
            json!({ "body": body(&["A"]), "recommended": "A", "item_type": "confirmation" }),
            "decision",
        ),
        (
            json!({ "body": body(&["A"]), "recommended": "A", "item_type": null }),
            "decision",
        ),
        (
            json!({ "body": body(&["A"]), "provisional": true, "item_type": "action" }),
            "decision",
        ),
        (
            json!({ "body": body(&["A"]), "recommended": "A\nB" }),
            "single line",
        ),
        (
            json!({ "body": body(&["A"]), "recommended": "A", "provisional": "true" }),
            "boolean",
        ),
    ];
    for (extra, needle) in cases {
        let mut args = decision_args("T", "");
        merge(&mut args, extra.clone());
        let error = p.server.err(ADD, args);
        assert!(error.contains(needle), "{extra}: {error}");
        assert_eq!(p.board(), None, "{extra}");
    }
}

#[test]
fn a_recommendation_without_provisional_may_have_a_ticked_choice() {
    let mut p = Project::new("");
    let mut args = decision_args("T", "Which?\n\n- [x] A\n- [ ] B");
    args["recommended"] = json!("B");
    let id = p.server.call(ADD, args)["id"].as_str().unwrap().to_string();
    assert_recommendation(&p.read(&id), json!("B"), false, json!(false));
}

#[test]
fn an_item_without_the_new_arguments_is_written_as_before() {
    let mut p = Project::new("");
    let id = p.decision("Plain", json!({ "priority": "low" }));
    let text = p.board().unwrap();
    assert!(
        text.contains("- item_type: decision\n- priority: low\n- date: "),
        "{text}"
    );
    assert!(!text.contains("recommended") && !text.contains("provisional"));
    assert_recommendation(&p.read(&id), Value::Null, false, Value::Null);
    assert_recommendation(&p.listed(&id), Value::Null, false, Value::Null);

    p.tick(CHOICE_A);
    let item = p.read(&id);
    assert_eq!(item["status"], "answered");
    assert_recommendation(&item, Value::Null, false, Value::Null);

    // load_context adds nothing to an entry without a recommendation.
    let other = p.decision("Still open", json!({}));
    let board = p.review_board();
    assert_eq!(board["provisional_pending_count"], 0, "{board}");
    let entry = &board["answered_items"][0];
    assert_eq!(entry["id"], id.as_str(), "{board} {other}");
    for key in ["recommended", "provisional", "recommended_selected"] {
        assert!(entry.get(key).is_none(), "{key}: {entry}");
    }
}

// ===========================================================================
// Reading the answer
// ===========================================================================

#[test]
fn recommended_selected_is_true_only_when_the_recommendation_alone_is_ticked() {
    let mut p = Project::new("");
    for (ticks, expected) in [
        (vec![CHOICE_A], json!(true)),
        (vec![CHOICE_B], json!(false)),
        (vec![CHOICE_A, CHOICE_B], json!(false)),
    ] {
        let _ = std::fs::remove_file(p.board_path());
        let id = p.decision("T", provisional("A:"));
        for choice in &ticks {
            p.tick(choice);
        }
        // FR-RMAP-016 AC9: list, read and load_context all say so.
        let read = p.read(&id);
        assert_eq!(read["status"], "answered", "{read}");
        assert_recommendation(&read, json!(CHOICE_A), true, expected.clone());
        assert_recommendation(&p.listed(&id), json!(CHOICE_A), true, expected.clone());
        p.decision("Still open", json!({}));
        let board = p.review_board();
        let entry = &board["answered_items"][0];
        assert_eq!(entry["id"], id.as_str(), "{board}");
        assert_recommendation(entry, json!(CHOICE_A), true, expected);
    }
}

#[test]
fn a_recommendation_no_longer_among_the_choices_is_neither_way() {
    let mut p = Project::new("");
    let id = p.decision("T", provisional("A:"));
    p.tick(CHOICE_B);
    p.write_board(&p.board().unwrap().replace(
        &format!("- recommended: {CHOICE_A}"),
        "- recommended: C: gone",
    ));
    assert_recommendation(&p.read(&id), json!("C: gone"), true, Value::Null);
}

#[test]
fn load_context_counts_the_unanswered_provisional_items() {
    let mut p = Project::new("");
    let first = p.decision("One", provisional("A:"));
    p.decision("Two", provisional("B:"));
    p.decision("Not provisional", json!({ "recommended": "A:" }));
    // SPEC-RMAP-014 AC3.
    let board = p.review_board();
    assert_eq!(board["provisional_pending_count"], 2, "{board}");
    assert_eq!(board["pending_count"], 3, "{board}");

    p.tick(CHOICE_A);
    assert_eq!(p.read(&first)["status"], "answered");
    assert_eq!(p.review_board()["provisional_pending_count"], 1);
}

#[test]
fn without_a_confirmation_box_the_last_choice_stays_a_choice() {
    let mut p = Project::new("");
    let id = p.decision("T", provisional("B:"));
    p.tick(CHOICE_B);
    p.write_board(&p.board().unwrap().replace("- [ ] 確認済み\n\n", ""));

    let item = p.read(&id);
    assert_eq!(item["checkbox_checked"], false, "{item}");
    assert!(
        item["body"].as_str().unwrap().contains(CHOICE_B),
        "the choice is part of the body: {item}"
    );
    assert_recommendation(&item, json!(CHOICE_B), true, json!(true));

    // Ticking the confirmation box adds one and leaves the choice alone.
    let hash = item["content_hash"].clone();
    p.server.call(
        "handoff_review_update",
        json!({ "id": id, "expected_hash": hash, "updates": { "checkbox_checked": true } }),
    );
    let text = p.board().unwrap();
    assert!(text.contains("- [x] 確認済み\nメモ:"), "{text}");
    assert!(text.contains(&format!("- [x] {CHOICE_B}\n")), "{text}");
}

#[test]
fn a_ticked_list_of_a_confirmation_item_does_not_answer_it() {
    let mut p = Project::new("");
    p.write_board(
        "## C\n\n### T <!-- rb-id: R-001 -->\n- item_type: confirmation\n\n- [x] looked at it\n\n\
         メモ:\n",
    );
    // SPEC-RMAP-014 AC2.
    let item = p.read("R-001");
    assert_eq!(item["status"], "pending", "{item}");
    assert_eq!(item["checkbox_checked"], false, "{item}");
}

// ===========================================================================
// handoff_release_check
// ===========================================================================

fn release_check(p: &mut Project) -> Value {
    p.server
        .call("handoff_release_check", json!({ "milestone": "v1" }))
}

#[test]
fn release_check_names_the_unanswered_provisional_decisions_without_judging_them() {
    let mut p = Project::new("[milestones.v1]\n");
    let before = release_check(&mut p);
    assert!(before.get("pending_decisions").is_none(), "{before}");
    assert!(before.get("warnings").is_none(), "{before}");

    p.decision("Ask me later", provisional("A:"));
    let mut with_task = provisional("A:");
    with_task["task_id"] = json!("t7");
    p.decision("And me", with_task);
    p.decision("Not provisional", json!({ "recommended": "A:" }));

    let report = release_check(&mut p);
    assert_eq!(
        report["pending_decisions"],
        json!([
            { "id": "R-001", "title": "Ask me later", "task_id": null },
            { "id": "R-002", "title": "And me", "task_id": "t7" },
        ])
    );
    assert_eq!(report["ok"], before["ok"]);
    assert_eq!(report["items"], before["items"]);
    let warning = report["warnings"][0].as_str().expect("warning");
    for needle in ["2 ", "R-001", "Ask me later", "R-002", "And me"] {
        assert!(warning.contains(needle), "{needle}: {warning}");
    }

    // Answered items are not listed any more.
    p.tick(CHOICE_A);
    p.tick(CHOICE_A);
    let report = release_check(&mut p);
    assert!(report.get("pending_decisions").is_none(), "{report}");
}

#[test]
fn release_check_says_when_the_board_cannot_be_read() {
    let mut p = Project::new("[milestones.v1]\n");
    std::fs::create_dir(p.board_path()).unwrap();
    let report = release_check(&mut p);
    let warning = report["warnings"][0].as_str().expect("warning");
    assert!(warning.contains("review_board.md"), "{warning}");
    assert!(report.get("pending_decisions").is_none(), "{report}");
}

// ===========================================================================
// decision_mode (FR-RMAP-015)
// ===========================================================================

fn plan(p: &mut Project) {
    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "alpha", "title": "Plan", "doc_type": "plan", "layer": "requirement",
                "body": "# Plan\n\n## PL-A-1 Build\n\n- priority: P1\n- order: 1\n\nBody.\n" }),
    );
}

/// `decision_mode` of the only plan as `next` resolves it: (value, source).
fn mode(p: &mut Project, overrides: Value) -> (String, String) {
    let mut args = json!({ "action": "next" });
    if !overrides.is_null() {
        args["overrides"] = overrides;
    }
    let got = p.server.call(ROADMAP, args);
    let setting = &got["settings"][0]["decision_mode"];
    (
        setting["value"].as_str().expect("value").to_string(),
        setting["source"].as_str().expect("source").to_string(),
    )
}

fn expect(value: &str, source: &str) -> (String, String) {
    (value.to_string(), source.to_string())
}

#[test]
fn ac3_the_run_argument_ask_wins_over_an_unset_or_board_config() {
    for tail in ["", "[session_loop]\ndecision_mode = \"board\"\n"] {
        let mut p = Project::new(tail);
        plan(&mut p);
        assert_eq!(mode(&mut p, Value::Null).0, "board", "{tail}");
        assert_eq!(
            mode(&mut p, json!({ "decision_mode": "ask" })),
            expect("ask", "overrides")
        );
    }
}

#[test]
fn ac5_an_unknown_value_is_rejected_naming_the_valid_ones() {
    let mut p = Project::new("");
    plan(&mut p);
    let path = p.sandbox.handoff().join("config.toml");
    let before = std::fs::read_to_string(&path).unwrap();
    let saved = p.server.err(
        UPDATE_CONFIG,
        json!({ "updates": { "session_loop.decision_mode": "later" } }),
    );
    let given = p.server.err(
        ROADMAP,
        json!({ "action": "next", "overrides": { "decision_mode": "later" } }),
    );
    for error in [saved, given] {
        assert!(error.contains("board") && error.contains("ask"), "{error}");
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn ac8_updating_another_session_loop_key_keeps_decision_mode() {
    let mut p = Project::new("[session_loop]\ndecision_mode = \"ask\"\n");
    p.server.ok(
        UPDATE_CONFIG,
        json!({ "updates": { "session_loop": { "profile": "full" } } }),
    );
    let config = p.server.call("handoff_get_config", json!({}));
    assert_eq!(
        config["session_loop"],
        json!({ "decision_mode": "ask", "profile": "full" })
    );
}

#[test]
fn ac11_board_of_a_plan_loosens_a_config_ask_only_once_confirmed() {
    let mut p = Project::new("[session_loop]\ndecision_mode = \"ask\"\n");
    plan(&mut p);
    let configure = |p: &mut Project, confirmed: bool| {
        p.server.ok(
            ROADMAP,
            json!({ "action": "configure", "doc_id": "alpha", "confirmed": confirmed,
                    "settings": { "decision_mode": "board" } }),
        );
    };
    configure(&mut p, false);
    assert_eq!(mode(&mut p, Value::Null), expect("ask", "config"));
    configure(&mut p, true);
    assert_eq!(mode(&mut p, Value::Null), expect("board", "plan"));
}

// ===========================================================================
// The items design-decisions.js renders from a developer's report
// ===========================================================================

/// The cases `plugin-task-loop/workflows/lib/design-decisions.test.js` holds the
/// renderer to: `args` is what it gives for `handoff_review_add`.
const RENDERED_ITEMS: &str = include_str!("../fixtures/design_decisions/review_items.json");

fn rendered_items() -> Vec<Value> {
    let cases: Value = serde_json::from_str(RENDERED_ITEMS).expect("fixture JSON");
    cases.as_array().expect("array of cases").clone()
}

#[test]
fn a_rendered_item_is_accepted_and_its_marked_choice_is_the_recommendation() {
    for case in rendered_items() {
        let name = case["name"].as_str().expect("name");
        let args = case["args"].clone();
        let recommended = args["recommended"].as_str().expect("recommended");
        let provisional = args["provisional"].as_bool().unwrap_or(false);
        let mut p = Project::new("");

        let id = p.server.call(ADD, args.clone())["id"]
            .as_str()
            .expect("id")
            .to_string();

        let item = p.read(&id);
        assert_recommendation(&item, json!(recommended), provisional, Value::Null);
        assert_eq!(item["status"], "pending", "{name}: {item}");
        assert_eq!(item["task_id"], args["task_id"], "{name}: {item}");
        let body = args["body"].as_str().expect("body");
        assert!(
            item["body"].as_str().expect("body").contains(body),
            "{name}: {item}"
        );
        let listed = p.server.call(LIST, json!({}));
        assert_eq!(listed["summary"]["total"], 1, "{name}: {listed}");

        p.tick(recommended);
        assert_eq!(p.read(&id)["recommended_selected"], json!(true), "{name}");
    }
}

#[test]
fn a_rendered_item_is_accepted_without_recommended_and_provisional() {
    // What a manager sends to a server that knows neither argument.
    for case in rendered_items() {
        let name = case["name"].as_str().expect("name");
        let mut args = case["args"].clone();
        let recommended = args["recommended"]
            .as_str()
            .expect("recommended")
            .to_string();
        let fields = args.as_object_mut().expect("object");
        fields.remove("recommended");
        fields.remove("provisional");
        let mut p = Project::new("");

        let id = p.server.call(ADD, args)["id"]
            .as_str()
            .expect("id")
            .to_string();

        assert_recommendation(&p.read(&id), Value::Null, false, Value::Null);
        p.tick(&recommended);
        assert_eq!(p.read(&id)["status"], "answered", "{name}");
    }
}
