//! Real-binary E2E for the roadmap settings (FR-RMAP-019, SPEC-RMAP-010):
//! `handoff_roadmap(action: "configure")` / `roadmap configure`, the settings
//! in a plan document's frontmatter, and the config keys behind them.

use handoff_mcp::roadmap::settings::{Setting, SETTINGS};
use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

const TOOL: &str = "handoff_roadmap";
const BODY: &str =
    "# Plan\n\n### PL-001 First item\n\nBody one.\n\n### PL-002 Second item\n\nBody two.\n";

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn new(config_tail: &str) -> Self {
        let sandbox = Sandbox::initialized(config_tail);
        let mut server = sandbox.server();
        save_plan(&mut server, "plan-a");
        Self { sandbox, server }
    }

    fn configure(&mut self, args: Value) -> Value {
        self.server.call(TOOL, with_doc(args, "plan-a"))
    }

    fn refuse(&mut self, args: Value) -> String {
        self.server.err(TOOL, with_doc(args, "plan-a"))
    }

    fn file(&self, slug: &str) -> String {
        std::fs::read_to_string(
            self.sandbox
                .handoff()
                .join("docs")
                .join(format!("_doc.{slug}.md")),
        )
        .expect("document file")
    }

    fn frontmatter(&self, slug: &str) -> Value {
        let text = self.file(slug);
        let yaml = text
            .strip_prefix("---\n")
            .and_then(|rest| rest.split_once("\n---\n"))
            .expect("frontmatter")
            .0;
        serde_yaml::from_str(yaml).expect("yaml")
    }

    fn events(&self) -> Vec<Value> {
        std::fs::read_to_string(self.sandbox.handoff().join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).expect("event"))
            .filter(|e| e["event"] == "roadmap.configured")
            .collect()
    }
}

fn save_plan(server: &mut Server, slug: &str) {
    server.ok(
        "handoff_doc_save",
        json!({ "slug": slug, "title": slug, "doc_type": "plan", "layer": "requirement",
                "body": BODY.replace("PL-0", &format!("PL-{}-0", slug.to_uppercase())) }),
    );
}

fn with_doc(mut args: Value, doc: &str) -> Value {
    if args.get("action").is_none() {
        args["action"] = json!("configure");
    }
    if args.get("doc_id").is_none() {
        args["doc_id"] = json!(doc);
    }
    args
}

fn setting<'a>(response: &'a Value, name: &str) -> &'a Value {
    &response["settings"][name]
}

fn assert_setting(response: &Value, name: &str, value: Value, source: &str) {
    let got = setting(response, name);
    assert_eq!(got["value"], value, "{name}: {response}");
    assert_eq!(got["source"], source, "{name}: {response}");
}

fn warnings(response: &Value) -> String {
    response["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_plan_without_settings_uses_the_built_in_defaults_and_writes_nothing() {
    let mut p = Project::new("");
    let before = p.file("plan-a");
    assert!(!before.contains("roadmap:"), "{before}");

    // FR-RMAP-019 AC7: nothing to read is not an error.
    let response = p.configure(json!({}));
    for (name, value) in [
        ("found_bugs", json!("parallel")),
        ("found_improvements", json!("ask")),
        ("track_mode", json!("alternate")),
        ("integration_branch", Value::Null),
        ("approval", json!("per_session")),
        ("decision_mode", json!("board")),
        ("profile", Value::Null),
    ] {
        assert_setting(&response, name, value, "default");
    }
    assert_eq!(warnings(&response), "", "{response}");
    assert_eq!(p.file("plan-a"), before);
    assert!(p.events().is_empty());
}

#[test]
fn configure_changes_only_the_named_settings() {
    let mut p = Project::new("");
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "title": "t1", "status": "todo",
                          "plan_items": ["PL-PLAN-A-001"],
                          "schedule": { "estimate_hours": 1.0 } } }),
    );
    p.configure(
        json!({ "settings": { "approval": "per_plan", "profile": "full" },
                        "confirmed": true }),
    );
    let before = p.file("plan-a");
    let body = |text: &str| text.split_once("\n---\n").unwrap().1.to_string();
    let fm_before = p.frontmatter("plan-a");

    // FR-RMAP-019 AC1.
    let response = p.configure(json!({ "settings": { "found_bugs": "first" } }));

    let fm = p.frontmatter("plan-a");
    assert_eq!(fm["roadmap"]["found_bugs"], json!({ "value": "first" }));
    assert_eq!(fm["roadmap"]["approval"], fm_before["roadmap"]["approval"]);
    assert_eq!(fm["roadmap"]["profile"], fm_before["roadmap"]["profile"]);
    assert_eq!(body(&p.file("plan-a")), body(&before));
    for key in ["content_hash", "verification", "task_ids", "source", "id"] {
        assert_eq!(fm[key], fm_before[key], "{key}");
    }
    let task = p
        .server
        .call("handoff_get_task", json!({ "task_id": "t1" }));
    assert!(task.to_string().contains("PL-PLAN-A-001"), "{task}");
    assert_eq!(response["changed"], json!(["found_bugs"]));
    assert_eq!(response["before"]["found_bugs"], Value::Null);
    assert_eq!(response["after"]["found_bugs"], json!({ "value": "first" }));
    assert_setting(&response, "found_bugs", json!("first"), "plan");
    assert_setting(&response, "approval", json!("per_plan"), "plan");
    assert_eq!(setting(&response, "approval")["confirmed"], true);
    assert_eq!(setting(&response, "found_bugs")["confirmed"], false);
}

#[test]
fn a_configure_keeps_the_stored_content_hash_of_a_hand_edited_body() {
    let mut p = Project::new("");
    let path = p.sandbox.handoff().join("docs/_doc.plan-a.md");
    let edited = format!("{}\nHand edit.\n", p.file("plan-a"));
    std::fs::write(&path, &edited).unwrap();
    let hash = p.frontmatter("plan-a")["content_hash"].clone();

    p.configure(json!({ "settings": { "found_bugs": "first" } }));

    assert_eq!(p.frontmatter("plan-a")["content_hash"], hash);
    assert!(p.file("plan-a").ends_with("\nHand edit.\n"));
}

#[test]
fn an_unconfirmed_change_drops_the_date_and_a_confirmed_one_stamps_it() {
    let mut p = Project::new("");
    // SPEC-RMAP-010 AC6: the setting gets the date, the plan stays unconfirmed.
    let response = p.configure(json!({ "settings": { "found_bugs": "after" }, "confirmed": true }));
    let fm = p.frontmatter("plan-a");
    assert!(
        fm["roadmap"]["found_bugs"]["confirmed_at"].is_string(),
        "{fm}"
    );
    assert!(fm["roadmap"].get("confirmed_at").is_none(), "{fm}");
    assert!(
        response["settings"].get("confirmed_at").is_none(),
        "{response}"
    );

    // The same value, unconfirmed: the date stays.
    p.configure(json!({ "settings": { "found_bugs": "after" } }));
    assert!(p.frontmatter("plan-a")["roadmap"]["found_bugs"]["confirmed_at"].is_string());

    // SPEC-RMAP-010 AC1: another value, unconfirmed: the date goes.
    p.configure(json!({ "settings": { "found_bugs": "first" } }));
    assert_eq!(
        p.frontmatter("plan-a")["roadmap"]["found_bugs"],
        json!({ "value": "first" })
    );

    // The same value, confirmed: the date is set.
    p.configure(json!({ "settings": { "found_bugs": "first" }, "confirmed": true }));
    assert!(p.frontmatter("plan-a")["roadmap"]["found_bugs"]["confirmed_at"].is_string());

    let response = p.configure(json!({ "questionnaire": true, "confirmed": true }));
    let fm = p.frontmatter("plan-a");
    assert!(fm["roadmap"]["confirmed_at"].is_string(), "{fm}");
    assert_eq!(
        response["settings"]["confirmed_at"],
        fm["roadmap"]["confirmed_at"]
    );
}

#[test]
fn null_means_none_and_reset_returns_to_the_next_source() {
    let mut p = Project::new(
        "[roadmap.defaults]\nintegration_branch = \"dev\"\ntrack_mode = \"worktree\"\n",
    );
    let response = p.configure(json!({ "settings": { "integration_branch": null } }));
    assert_setting(&response, "integration_branch", Value::Null, "plan");
    assert_eq!(
        p.frontmatter("plan-a")["roadmap"]["integration_branch"],
        json!({ "value": null })
    );

    let response = p.configure(json!({ "reset": ["integration_branch"] }));
    assert_setting(&response, "integration_branch", json!("dev"), "config");
    // Nothing is left, so the key is gone.
    assert!(p.frontmatter("plan-a").get("roadmap").is_none());
    assert_eq!(response["changed"], json!(["integration_branch"]));
}

#[test]
fn an_unknown_name_or_value_is_refused_and_nothing_changes() {
    let mut p = Project::new("");
    let before = p.file("plan-a");
    // FR-RMAP-019 AC3.
    let cases = [
        (
            json!({ "settings": { "found_bug": "first" } }),
            "found_bugs",
        ),
        (json!({ "settings": { "found_bugs": "frist" } }), "parallel"),
        (json!({ "settings": { "found_bugs": null } }), "parallel"),
        (json!({ "settings": { "found_bugs": 3 } }), "parallel"),
        (
            json!({ "settings": { "integration_branch": "-x" } }),
            "branch",
        ),
        (json!({ "settings": { "profile": "elite" } }), "confirmed"),
        (json!({ "reset": ["nope"] }), "found_bugs"),
        (
            json!({ "settings": { "found_bugs": "first" }, "reset": ["found_bugs"] }),
            "both",
        ),
        (json!({ "questionnaire": true }), "confirmed"),
        (
            json!({ "settings": { "found_bugs": "first", "approval": "never" } }),
            "per_session",
        ),
    ];
    for (args, needle) in cases {
        let error = p.refuse(args.clone());
        assert!(error.contains(needle), "{args}: {error}");
        assert_eq!(p.file("plan-a"), before, "{args}");
    }
    assert!(p.events().is_empty());

    let error = p.refuse(json!({ "action": "bogus" }));
    assert!(error.contains("configure"), "{error}");
}

#[test]
fn elite_is_saved_when_the_user_named_it() {
    let mut p = Project::new("");
    let response = p.configure(json!({ "settings": { "profile": "elite" }, "confirmed": true }));
    assert_setting(&response, "profile", json!("elite"), "plan");
}

#[test]
fn only_a_plan_document_can_be_configured() {
    let mut p = Project::new("");
    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "notes", "title": "Notes", "doc_type": "note", "body": "# N\n" }),
    );
    let before = p.file("notes");
    let error = p.server.err(
        TOOL,
        json!({ "action": "configure", "doc_id": "notes",
                "settings": { "found_bugs": "first" } }),
    );
    assert!(error.contains("plan"), "{error}");
    assert_eq!(p.file("notes"), before);

    let error = p.server.err(
        TOOL,
        json!({ "action": "configure", "doc_id": "missing", "settings": {} }),
    );
    assert!(error.contains("missing"), "{error}");
}

#[test]
fn a_document_can_be_named_by_its_id() {
    let mut p = Project::new("");
    let id = p.frontmatter("plan-a")["id"].clone();
    let response = p.configure(json!({ "doc_id": id, "settings": { "found_bugs": "ask" } }));
    assert_eq!(response["slug"], "plan-a");
}

#[test]
fn body_and_link_updates_and_frontmatter_repair_keep_the_settings() {
    let mut p = Project::new("");
    p.configure(
        json!({ "settings": { "found_bugs": "first" }, "confirmed": true,
                        "questionnaire": true }),
    );
    let roadmap = p.frontmatter("plan-a")["roadmap"].clone();
    let kept = |p: &Project, after: &str| {
        assert_eq!(p.frontmatter("plan-a")["roadmap"], roadmap, "after {after}");
    };

    // FR-RMAP-019 AC2.
    let id = p.frontmatter("plan-a")["id"].clone();
    let body = BODY
        .replace("PL-0", "PL-PLAN-A-0")
        .replace("Body one.", "New one.");
    p.server.ok(
        "handoff_doc_save",
        json!({ "doc_id": id, "slug": "plan-a", "title": "plan-a", "body": body }),
    );
    kept(&p, "doc_save");

    let section = p.server.call(
        "handoff_doc_get",
        json!({ "doc_id": "plan-a", "format": "section", "seq": 1 }),
    );
    p.server.ok(
        "handoff_doc_update_section",
        json!({ "doc_id": "plan-a", "seq": 1, "expected_hash": section["content_hash"],
                "new_content": section["body"].as_str().expect("section body")
                    .replace("Body two.", "New two.") }),
    );
    assert!(p.file("plan-a").contains("New two."));
    kept(&p, "update_section");

    // FR-RMAP-019 AC10: a task link rewrites the document.
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "title": "t1", "status": "todo",
                          "plan_items": ["PL-PLAN-A-001"],
                          "schedule": { "estimate_hours": 1.0 } } }),
    );
    let verification = p.frontmatter("plan-a")["verification"].to_string();
    assert!(verification.contains("\"t1\""), "{verification}");
    kept(&p, "a task link");

    // SPEC-RMAP-010 AC5: repair a tab-indented frontmatter.
    let path = p.sandbox.handoff().join("docs/_doc.plan-a.md");
    let broken = p
        .file("plan-a")
        .replacen("\n  found_bugs:", "\n\tfound_bugs:", 1);
    std::fs::write(&path, broken).unwrap();
    let repaired = p.server.call(
        "handoff_doc_repair_frontmatter",
        json!({ "dry_run": false }),
    );
    assert_eq!(
        repaired["repaired"].as_array().map(Vec::len),
        Some(1),
        "{repaired}"
    );
    kept(&p, "repair_frontmatter");
}

#[test]
fn config_defaults_apply_with_their_source_and_the_plan_wins() {
    let mut p = Project::new(
        "[roadmap.defaults]\ntrack_mode = \"worktree\"\napproval = \"per_plan\"\n\
         [session_loop]\ndecision_mode = \"ask\"\nprofile = \"express\"\n",
    );
    save_plan(&mut p.server, "plan-b");
    // FR-RMAP-019 AC4, SPEC-RMAP-010 AC2.
    let response = p.configure(json!({}));
    assert_setting(&response, "track_mode", json!("worktree"), "config");
    assert_setting(&response, "approval", json!("per_session"), "default");
    assert_setting(&response, "decision_mode", json!("ask"), "config");
    assert_setting(&response, "profile", json!("express"), "config");

    // An unconfirmed `board` does not loosen the config's `ask`; `per_plan`
    // does not apply until the user confirmed it (FR-RMAP-019 AC6).
    let response = p.configure(json!({ "settings": {
        "decision_mode": "board", "approval": "per_plan", "found_bugs": "after" } }));
    assert_setting(&response, "decision_mode", json!("ask"), "config");
    assert_setting(&response, "approval", json!("per_session"), "default");
    assert_setting(&response, "found_bugs", json!("after"), "plan");

    // FR-RMAP-019 AC5: the other plan is untouched.
    let other = p.server.call(
        TOOL,
        json!({ "action": "configure", "doc_id": "plan-b",
                "settings": { "found_bugs": "first" } }),
    );
    assert_setting(&other, "found_bugs", json!("first"), "plan");
    assert_setting(
        &p.configure(json!({})),
        "found_bugs",
        json!("after"),
        "plan",
    );
}

#[test]
fn a_setting_without_effect_is_warned_about() {
    let mut p = Project::new("");
    p.configure(json!({ "settings": { "found_bugs": "first", "found_improvements": "after" } }));
    // FR-RMAP-019 AC8.
    let response = p.configure(json!({ "settings": { "track_mode": "worktree" } }));
    assert_setting(&response, "track_mode", json!("worktree"), "plan");
    let text = warnings(&response);
    assert!(
        text.contains("ROADMAP_SETTING_UNUSED") && text.contains("track_mode"),
        "{text}"
    );
}

#[test]
fn a_hand_written_bad_value_is_ignored_or_made_safe() {
    let mut p = Project::new("");
    p.configure(
        json!({ "settings": { "decision_mode": "board", "found_bugs": "first" },
                        "confirmed": true }),
    );
    let path = p.sandbox.handoff().join("docs/_doc.plan-a.md");
    let bad = p
        .file("plan-a")
        .replace("value: board", "value: bord")
        .replace("value: first", "value: frist");
    std::fs::write(&path, bad).unwrap();

    // SPEC-RMAP-010 AC4.
    let response = p.configure(json!({}));
    assert_setting(&response, "decision_mode", json!("ask"), "plan");
    assert_setting(&response, "found_bugs", json!("parallel"), "default");
    let text = warnings(&response);
    assert!(text.contains("bord") && text.contains("frist"), "{text}");
}

#[test]
fn an_unreadable_config_falls_back_to_the_safe_side() {
    let mut p = Project::new("");
    p.configure(
        json!({ "settings": { "decision_mode": "board", "approval": "per_plan" },
                        "confirmed": true }),
    );
    p.sandbox.append_config("this is not toml [");
    let response = p.configure(json!({}));
    assert_eq!(setting(&response, "decision_mode")["value"], "ask");
    assert_eq!(setting(&response, "approval")["value"], "per_session");
    assert!(warnings(&response).contains("config.toml"), "{response}");
}

/// `configure` reads the document and writes it back: both are done under the
/// document lock, so another writer cannot get in between.
#[test]
fn configure_gives_up_without_writing_while_the_documents_lock_is_held() {
    let p = Project::new("");
    let before = p.file("plan-a");
    let holder = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(p.sandbox.handoff().join("docs.lock"))
        .unwrap();
    fs2::FileExt::lock_exclusive(&holder).unwrap();
    let mut command = p.sandbox.command();
    command.env("HANDOFF_DOCS_LOCK_TIMEOUT_MS", "200");
    let mut server = Server::start(command, &p.sandbox.project);
    let args = json!({ "settings": { "found_bugs": "first" } });

    let error = server.err(TOOL, with_doc(args.clone(), "plan-a"));

    assert!(error.contains("docs.lock"), "{error}");
    assert_eq!(p.file("plan-a"), before);
    assert!(p.events().is_empty());
    drop(holder);
    server.ok(TOOL, with_doc(args, "plan-a"));
    assert_ne!(p.file("plan-a"), before);
}

#[test]
fn confirmed_with_no_value_to_confirm_is_warned_about() {
    const CODE: &str = "ROADMAP_NOTHING_TO_CONFIRM";
    let mut p = Project::new("");
    let before = p.file("plan-a");

    for args in [
        json!({ "confirmed": true }),
        json!({ "confirmed": true, "settings": {} }),
    ] {
        let response = p.configure(args.clone());
        assert!(warnings(&response).contains(CODE), "{args}: {response}");
        assert_eq!(response["changed"], json!([]), "{args}");
        assert_eq!(p.file("plan-a"), before, "{args}");
    }
    assert!(p.events().is_empty());

    // Something is dated: the plan itself, or a named value.
    for args in [
        json!({ "confirmed": true, "questionnaire": true }),
        json!({ "confirmed": true, "settings": { "found_bugs": "first" } }),
        json!({}),
    ] {
        let response = p.configure(args.clone());
        assert_eq!(warnings(&response), "", "{args}: {response}");
    }

    // A reset names no value the user could have confirmed.
    let response = p.configure(json!({ "confirmed": true, "reset": ["found_bugs"] }));
    assert_eq!(response["changed"], json!(["found_bugs"]));
    assert!(warnings(&response).contains(CODE), "{response}");
}

#[test]
fn the_tool_schema_lists_every_setting_with_the_values_configure_accepts() {
    let mut p = Project::new("");
    let tool = p.server.tool_definition(TOOL);
    let listed = &tool["inputSchema"]["properties"]["settings"]["properties"];
    let listed = listed.as_object().expect("properties of `settings`");

    let mut names: Vec<&str> = listed.keys().map(String::as_str).collect();
    names.sort_unstable();
    let mut settings = SETTINGS.map(Setting::name);
    settings.sort_unstable();
    assert_eq!(names, settings);

    for (name, values) in [
        ("found_bugs", json!(["parallel", "first", "after", "ask"])),
        (
            "found_improvements",
            json!(["ask", "parallel", "first", "after"]),
        ),
        ("track_mode", json!(["alternate", "agents", "worktree"])),
        ("approval", json!(["per_session", "per_plan"])),
        ("decision_mode", json!(["board", "ask"])),
        (
            "profile",
            json!(["express", "standard", "full", "elite", null]),
        ),
    ] {
        assert_eq!(listed[name]["enum"], values, "{name}");
        for value in values.as_array().unwrap() {
            let response = p.configure(json!({ "settings": { name: value }, "confirmed": true }));
            assert_setting(&response, name, value.clone(), "plan");
        }
    }
    let branch = &listed["integration_branch"];
    assert_eq!(branch["type"], json!(["string", "null"]), "{branch}");
    assert!(branch.get("enum").is_none(), "{branch}");
    assert!(branch["description"].is_string(), "{branch}");
}

#[test]
fn every_change_is_recorded_as_an_event() {
    let mut p = Project::new("");
    p.server.ok(
        "handoff_save_context",
        json!({ "summary": "s", "session_status": "active" }),
    );
    p.configure(json!({ "settings": { "found_bugs": "first" }, "confirmed": true }));
    p.configure(json!({ "settings": { "found_bugs": "after" }, "session_id": "s-given" }));
    // A call that changes nothing records nothing.
    p.configure(json!({ "settings": { "found_bugs": "after" } }));

    let events = p.events();
    assert_eq!(events.len(), 2, "{events:?}");
    let detail: Value = serde_json::from_str(events[1]["detail"].as_str().unwrap()).unwrap();
    assert_eq!(detail["slug"], "plan-a");
    assert_eq!(detail["confirmed"], false);
    assert_eq!(detail["changes"]["found_bugs"]["before"]["value"], "first");
    assert_eq!(detail["changes"]["found_bugs"]["after"]["value"], "after");
    assert_eq!(events[1]["session_id"], "s-given");
    let first: Value = serde_json::from_str(events[0]["detail"].as_str().unwrap()).unwrap();
    assert_eq!(first["confirmed"], true);
    assert!(events[0]["session_id"].is_string(), "{events:?}");
}

#[test]
fn the_cli_configures_a_plan() {
    let p = Project::new("[session_loop]\nprofile = \"full\"\n");
    let out = p.sandbox.cli(&[
        "roadmap",
        "configure",
        "--doc-id",
        "plan-a",
        "--set",
        "found_bugs=first",
        "--set=profile=null",
        "--confirmed",
        "--questionnaire",
    ]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    let response = out.json();
    assert_setting(&response, "found_bugs", json!("first"), "plan");
    assert_setting(&response, "profile", Value::Null, "plan");
    assert!(
        response["settings"]["confirmed_at"].is_string(),
        "{response}"
    );

    let out = p.sandbox.cli(&[
        "roadmap",
        "configure",
        "--doc-id",
        "plan-a",
        "--reset",
        "profile",
        "--reset",
        "found_bugs",
    ]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    let response = out.json();
    assert_setting(&response, "profile", json!("full"), "config");
    assert_setting(&response, "found_bugs", json!("parallel"), "default");

    for bad in [
        &["--set", "found_bugs"][..],
        &["--set", "found_bugs=first", "--set", "found_bugs=after"],
    ] {
        let mut args = vec!["roadmap", "configure", "--doc-id", "plan-a"];
        args.extend_from_slice(bad);
        let out = p.sandbox.cli(&args);
        assert_eq!(out.code, 1, "{bad:?}: {}{}", out.stdout, out.stderr);
    }
}

#[test]
fn update_config_is_strict_and_merges_tables_per_key() {
    let mut p = Project::new("");
    let update = |p: &mut Project, updates: Value| {
        p.server
            .call_text("handoff_update_config", json!({ "updates": updates }))
    };
    update(&mut p, json!({ "session_loop.profile": "full" })).unwrap();
    update(
        &mut p,
        json!({ "session_loop": { "decision_mode": "ask" } }),
    )
    .unwrap();
    update(&mut p, json!({ "roadmap": { "auto_place": "off" } })).unwrap();
    update(
        &mut p,
        json!({ "roadmap.defaults": { "track_mode": "worktree" } }),
    )
    .unwrap();
    update(
        &mut p,
        json!({ "roadmap": { "defaults": { "found_bugs": "first" } } }),
    )
    .unwrap();
    let config = p.server.call("handoff_get_config", json!({}));
    assert_eq!(
        config["session_loop"],
        json!({ "profile": "full", "decision_mode": "ask" })
    );
    assert_eq!(
        config["roadmap"],
        json!({ "auto_place": "off",
                "defaults": { "track_mode": "worktree", "found_bugs": "first" } })
    );

    let path = p.sandbox.handoff().join("config.toml");
    let before = std::fs::read_to_string(&path).unwrap();
    // FR-RMAP-019 AC9.
    for (updates, needle) in [
        (
            json!({ "roadmap.defaults.decision_mode": "ask" }),
            "[session_loop]",
        ),
        (
            json!({ "roadmap": { "defaults": { "profile": "full" } } }),
            "[session_loop]",
        ),
        (
            json!({ "roadmap.defaults.found_bugs": "later" }),
            "parallel",
        ),
        (json!({ "roadmap.auto_place": "yes" }), "suggest"),
        (json!({ "roadmap.defaults.typo": "x" }), "typo"),
        (json!({ "roadmap.typo": "x" }), "typo"),
        (json!({ "session_loop.decision_mode": "never" }), "board"),
        (
            json!({ "session_loop": { "decision_mode": "never" } }),
            "board",
        ),
    ] {
        let error = update(&mut p, updates.clone()).expect_err("rejected");
        assert!(error.contains(needle), "{updates}: {error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "{updates}");
    }

    // `null` unsets, and a typed write keeps the sections.
    update(&mut p, json!({ "roadmap.defaults.found_bugs": null })).unwrap();
    update(&mut p, json!({ "settings.done_task_limit": 7 })).unwrap();
    let response = p.configure(json!({}));
    assert_setting(&response, "found_bugs", json!("parallel"), "default");
    assert_setting(&response, "track_mode", json!("worktree"), "config");
    assert_setting(&response, "decision_mode", json!("ask"), "config");
    assert_eq!(warnings(&response), "", "{response}");
}

#[test]
fn a_bad_config_value_leaves_the_config_readable_and_is_warned_about() {
    let mut p = Project::new(
        "[roadmap]\nauto_place = 3\n[roadmap.defaults]\ndecision_mode = \"ask\"\n\
         track_mode = \"sideways\"\n",
    );
    let response = p.configure(json!({}));
    assert_setting(&response, "track_mode", json!("alternate"), "default");
    let text = warnings(&response);
    for needle in ["auto_place", "[session_loop]", "sideways"] {
        assert!(text.contains(needle), "{needle}: {text}");
    }

    let report = p.server.call(
        "handoff_doctor",
        json!({ "checks": ["handoff_initialized"] }),
    );
    assert_eq!(report["ready"], true, "{report}");
    let text = report["warnings"].to_string();
    for needle in ["auto_place", "[session_loop]", "sideways"] {
        assert!(text.contains(needle), "{needle}: {text}");
    }
}
