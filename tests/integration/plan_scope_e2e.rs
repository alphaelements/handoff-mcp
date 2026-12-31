//! Real-binary E2E for the roadmap record of a session (FR-RMAP-009,
//! SPEC-RMAP-012): `plan_scope`, approvals and `track` in
//! `handoff_save_context`, `roadmap_resume` in `handoff_load_context`, what
//! fork, merge, adopt and resume keep, and the session a task change records
//! (SPEC-RMAP-003).

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot, Sandbox, Server};

const SAVE: &str = "handoff_save_context";
const LOAD: &str = "handoff_load_context";

fn plan_body(prefix: &str, rules: &str) -> String {
    format!(
        "# Plan {prefix}\n\n## Rules\n\n- section: rules\n\n{rules}\n\n## Stop\n\n\
         - section: stop\n\nStop on a conflict.\n\n\
         ### PL-{prefix}-1 First\n\nBody one.\n\n### PL-{prefix}-2 Second\n\nBody two.\n"
    )
}

/// The id of the document `slug`, when there is one.
fn find_doc_id(server: &mut Server, slug: &str) -> Option<String> {
    let text = server
        .call_text(
            "handoff_doc_get",
            json!({ "doc_id": slug, "format": "meta" }),
        )
        .ok()?;
    let doc: Value = serde_json::from_str(&text).expect("document JSON");
    Some(
        doc["id"]
            .as_str()
            .or_else(|| doc["doc_id"].as_str())
            .unwrap_or_else(|| panic!("no id in {text}"))
            .to_string(),
    )
}

/// Creates or rewrites the plan document `slug`.
fn save_doc(server: &mut Server, slug: &str, title: &str, body: &str) {
    let mut args = json!({ "slug": slug, "title": title, "doc_type": "plan",
                           "layer": "requirement", "body": body });
    if let Some(id) = find_doc_id(server, slug) {
        args["doc_id"] = json!(id);
    }
    server.ok("handoff_doc_save", args);
}

fn save_plan(server: &mut Server, slug: &str, prefix: &str, rules: &str) {
    save_doc(
        server,
        slug,
        &format!("Plan {prefix}"),
        &plan_body(prefix, rules),
    );
}

/// The session id in the text `save_context` answers with.
fn session_id(text: &str) -> String {
    text.lines()
        .find_map(|l| l.strip_prefix("Session ID: "))
        .unwrap_or_else(|| panic!("no session id in: {text}"))
        .to_string()
}

fn start(server: &mut Server, extra: Value) -> String {
    let mut args = json!({ "summary": "work", "session_status": "active" });
    for (key, value) in extra.as_object().expect("object") {
        args[key] = value.clone();
    }
    session_id(&server.ok(SAVE, args))
}

fn save(server: &mut Server, extra: Value) -> String {
    let mut args = json!({ "summary": "work", "session_status": "active" });
    for (key, value) in extra.as_object().expect("object") {
        args[key] = value.clone();
    }
    server.ok(SAVE, args)
}

fn close(server: &mut Server, id: &str) {
    server.ok(
        SAVE,
        json!({ "summary": "done for now", "close_session_id": id }),
    );
}

fn add_task(server: &mut Server, id: &str, items: &[&str], labels: &[&str]) {
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": id, "title": format!("Task {id}"), "plan_items": items,
                          "labels": labels } }),
    );
}

fn set_labels(server: &mut Server, id: &str, labels: &[&str]) {
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": id, "labels": labels } }),
    );
}

fn finish(server: &mut Server, id: &str) {
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": id, "status": "done", "schedule": { "estimate_hours": 1 } } }),
    );
}

fn per_plan(server: &mut Server, doc: &str) {
    server.ok(
        "handoff_roadmap",
        json!({ "action": "configure", "doc_id": doc, "confirmed": true,
                "settings": { "approval": "per_plan" } }),
    );
}

/// Plan `alpha` (`PL-A-1`, `PL-A-2`) and plan `beta`, each with tasks.
struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn new() -> Self {
        let sandbox = Sandbox::ungated("");
        let mut server = sandbox.server();
        save_plan(&mut server, "alpha", "A", "Keep tests first.");
        save_plan(&mut server, "beta", "B", "Keep it small.");
        add_task(&mut server, "t1", &["PL-A-1"], &[]);
        add_task(&mut server, "t2", &["PL-A-2"], &["triage"]);
        add_task(&mut server, "t3", &["PL-B-1"], &[]);
        Self { sandbox, server }
    }

    /// A project whose plan `alpha` is approved per plan and whose session
    /// records an approval of it.
    fn approved() -> (Self, String) {
        let mut p = Self::new();
        per_plan(&mut p.server, "alpha");
        let id = start(
            &mut p.server,
            json!({ "plan_scope": [{ "doc_id": "alpha" }], "plan_approval": "record" }),
        );
        (p, id)
    }

    fn doc_id(&mut self, slug: &str) -> String {
        find_doc_id(&mut self.server, slug).expect("doc")
    }

    fn session(&self, id: &str) -> Value {
        let dir = self.sandbox.handoff().join("sessions");
        std::fs::read_dir(&dir)
            .expect("sessions")
            .filter_map(|e| {
                let text = std::fs::read_to_string(e.ok()?.path()).ok()?;
                serde_json::from_str::<Value>(&text).ok()
            })
            .find(|s| s["id"] == json!(id))
            .unwrap_or_else(|| panic!("no session {id}"))
    }

    fn record(&self, id: &str) -> Value {
        self.session(id)["roadmap"].clone()
    }

    fn events(&self, name: &str) -> Vec<Value> {
        std::fs::read_to_string(self.sandbox.handoff().join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).expect("event"))
            .filter(|e| e["event"] == name)
            .collect()
    }

    /// The actions of the `roadmap.approved` events.
    fn approvals(&self) -> Vec<String> {
        self.events("roadmap.approved")
            .iter()
            .map(|e| {
                let detail: Value =
                    serde_json::from_str(e["detail"].as_str().expect("detail")).expect("json");
                detail["action"].as_str().expect("action").to_string()
            })
            .collect()
    }

    /// Makes the frontmatter of the document `slug` unparsable. Returns its
    /// file and the text to repair it with.
    fn break_doc(&self, slug: &str) -> (std::path::PathBuf, String) {
        let docs = self.sandbox.handoff().join("docs");
        let file = docs.join(format!("_doc.{slug}.md"));
        let text = std::fs::read_to_string(&file).expect("document");
        let broken = text.replacen("---\n", "---\n: : :\n", 1);
        assert_ne!(broken, text);
        std::fs::write(&file, broken).expect("break the document");
        (file, text)
    }

    /// `roadmap_resume` as a session that only asks sees it.
    fn resume(&mut self) -> Value {
        self.server.call(LOAD, json!({}))["roadmap_resume"].clone()
    }
}

#[test]
fn the_next_session_learns_the_plan_it_was_working_on() {
    let mut p = Project::new();
    let alpha = p.doc_id("alpha");
    let first = start(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha" }] }),
    );
    assert_eq!(
        p.record(&first),
        json!({ "scope": [{ "doc_id": alpha, "items": [] }] })
    );
    close(&mut p.server, &first);

    // Another agent, later.
    let mut later = p.sandbox.server();
    let loaded = later.call(LOAD, json!({}));
    assert_eq!(
        loaded["roadmap_resume"],
        json!({
            "scope": [{ "doc_id": alpha, "slug": "alpha", "title": "Plan A", "items": [] }],
            "remaining": 2,
            "approval_valid": false,
            "hint": "handoff_roadmap(action: \"next\")",
        }),
        "{loaded}"
    );
    let second = start(&mut later, json!({}));
    assert_eq!(p.record(&second), p.record(&first));
    // Its own session says the same on the next load.
    assert_eq!(
        later.call(LOAD, json!({}))["roadmap_resume"]["remaining"],
        2
    );
}

#[test]
fn a_finished_scope_is_neither_offered_nor_inherited() {
    let mut p = Project::new();
    let first = start(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha" }] }),
    );
    finish(&mut p.server, "t1");
    finish(&mut p.server, "t2");
    assert_eq!(p.resume(), Value::Null);
    close(&mut p.server, &first);
    assert_eq!(p.resume(), Value::Null);
    let second = start(&mut p.server, json!({}));
    assert_eq!(p.record(&second), Value::Null);
}

/// Whether work is left in an unreadable plan is unknown, so a session opened
/// meanwhile must not lose the scope: it is there again once the document is
/// repaired.
#[test]
fn a_scope_is_taken_over_while_its_plan_cannot_be_read() {
    let (mut p, first) = Project::approved();
    let before = p.record(&first);
    close(&mut p.server, &first);
    let (file, text) = p.break_doc("alpha");

    let saved = save(&mut p.server, json!({}));
    assert!(saved.contains("could not be read: alpha"), "{saved}");
    let second = session_id(&saved);

    std::fs::write(&file, text).expect("repair the plan");
    let after = p.record(&second);
    assert_eq!(after["scope"], before["scope"], "{after}");
    assert_eq!(after["approval"], before["approval"], "{after}");
    let resume = p.resume();
    assert_eq!(resume["scope"][0]["slug"], "alpha", "{resume}");
    assert_eq!(resume["approval_valid"], true, "{resume}");
}

/// An unreadable document outside the scope leaves nothing unknown about it.
#[test]
fn a_finished_scope_is_not_inherited_beside_another_unreadable_plan() {
    let mut p = Project::new();
    let first = start(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha" }] }),
    );
    finish(&mut p.server, "t1");
    finish(&mut p.server, "t2");
    close(&mut p.server, &first);
    p.break_doc("beta");
    let second = start(&mut p.server, json!({}));
    assert_eq!(p.record(&second), Value::Null);
}

#[test]
fn a_scope_that_names_nothing_saves_nothing() {
    let mut p = Project::new();
    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "note", "title": "Note", "doc_type": "note", "body": "# Note\n" }),
    );
    let id = start(&mut p.server, json!({}));
    let before = snapshot(&p.sandbox.handoff().join("sessions"));
    for (scope, expected) in [
        (json!([{ "doc_id": "gamma" }]), "gamma"),
        (json!([{ "doc_id": "note" }]), "plan"),
        (
            json!([{ "doc_id": "alpha", "items": ["PL-B-1"] }]),
            "PL-B-1",
        ),
        (
            json!([{ "doc_id": "alpha" }, { "doc_id": "beta", "items": ["PL-9"] }]),
            "PL-9",
        ),
        // A misspelled key would otherwise widen the entry to the whole plan.
        (json!([{ "doc_id": "alpha", "item": ["PL-A-1"] }]), "item"),
        (json!([{ "items": ["PL-A-1"] }]), "doc_id"),
        (json!("alpha"), "plan_scope"),
    ] {
        for status in ["active", "closed"] {
            let error = p.server.err(
                SAVE,
                json!({ "summary": "s", "session_status": status, "plan_scope": scope }),
            );
            assert!(error.contains(expected), "{scope}: {error}");
        }
    }
    for (args, expected) in [
        (json!({ "track": "side" }), "track"),
        (json!({ "plan_approval": "yes" }), "plan_approval"),
        (json!({ "plan_approval_add": "t1" }), "plan_approval_add"),
        (json!({ "plan_scope": [], "pause_active": true }), "pause"),
        (json!({ "track": "main", "pause_only": true }), "pause"),
        (json!({ "track": "main", "pause_session_id": id }), "pause"),
    ] {
        let mut args = args;
        args["summary"] = json!("s");
        let error = p.server.err(SAVE, args.clone());
        assert!(error.contains(expected), "{args}: {error}");
    }
    assert_eq!(snapshot(&p.sandbox.handoff().join("sessions")), before);
}

#[test]
fn several_plans_stay_in_the_order_they_were_saved() {
    let mut p = Project::new();
    let (alpha, beta) = (p.doc_id("alpha"), p.doc_id("beta"));
    let first = start(
        &mut p.server,
        json!({ "plan_scope": [
            { "doc_id": beta, "items": ["PL-B-1"] },
            { "doc_id": "alpha", "items": ["PL-A-2"] },
            { "doc_id": "beta", "items": ["PL-B-2"] },
        ], "track": "bugs" }),
    );
    close(&mut p.server, &first);
    let resume = p.resume();
    assert_eq!(
        resume["scope"],
        json!([
            { "doc_id": beta, "slug": "beta", "title": "Plan B", "items": ["PL-B-1", "PL-B-2"] },
            { "doc_id": alpha, "slug": "alpha", "title": "Plan A", "items": ["PL-A-2"] },
        ])
    );
    assert_eq!(resume["remaining"], 2);
    assert_eq!(resume["track"], "bugs");
    // The track is what that session did: the next one does not take it over.
    let second = start(&mut p.server, json!({}));
    assert_eq!(p.record(&second).get("track"), None);
    // Until it has one of its own, the resume names that of the one before.
    assert_eq!(p.resume()["track"], "bugs");
    save(&mut p.server, json!({ "track": "main" }));
    assert_eq!(p.resume()["track"], "main");
}

#[test]
fn an_approval_records_the_open_work_and_is_kept_as_it_was() {
    let (mut p, first) = Project::approved();
    let alpha = p.doc_id("alpha");
    let record = p.record(&first);
    let approval = &record["approval"];
    // t2 waits to be sorted out, t3 is not in the scope.
    assert_eq!(approval["task_ids"], json!(["t1"]), "{record}");
    assert_eq!(approval["item_ids"], json!([]));
    assert!(approval["approved_at"].is_string());
    assert!(approval["hashes"][&alpha].is_string(), "{record}");
    assert_eq!(p.resume()["approval_valid"], true);
    assert_eq!(p.approvals(), ["record"]);
    assert_eq!(
        p.events("roadmap.approved")[0]["session_id"],
        first.as_str()
    );

    close(&mut p.server, &first);
    let second = start(&mut p.server, json!({}));
    assert_eq!(p.record(&second), record);
    // Saving the same scope again takes neither a new time nor new tasks.
    add_task(&mut p.server, "t4", &["PL-A-1"], &[]);
    save(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha" }] }),
    );
    assert_eq!(p.record(&second), record);
    // Only a new approval does.
    save(&mut p.server, json!({ "plan_approval": "record" }));
    assert_eq!(
        p.record(&second)["approval"]["task_ids"],
        json!(["t1", "t4"])
    );
    save(&mut p.server, json!({ "plan_approval": "clear" }));
    assert_eq!(p.record(&second).get("approval"), None);
    assert_eq!(p.resume()["approval_valid"], false);
    assert_eq!(p.approvals(), ["record", "record", "clear"]);
}

/// SPEC-RMAP-012 AC10, for a task of the plan's own work: `triage` holds
/// nothing back there, but it was never approved.
#[test]
fn removing_triage_after_the_approval_does_not_approve_the_task() {
    let (mut p, _) = Project::approved();
    set_labels(&mut p.server, "t2", &[]);
    let next = p
        .server
        .call("handoff_roadmap", json!({ "action": "next" }));
    assert_eq!(next["approval"]["valid"], true, "{next}");
    assert_eq!(
        next["approval"]["unapproved_task_ids"],
        json!(["t2"]),
        "{next}"
    );
}

#[test]
fn growing_the_scope_clears_the_approval_and_shrinking_it_does_not() {
    let (mut p, id) = Project::approved();
    let output = save(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha", "items": ["PL-A-1"] }] }),
    );
    assert!(p.record(&id)["approval"].is_object(), "{output}");
    assert_eq!(p.resume()["approval_valid"], true);

    let output = save(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha" }] }),
    );
    assert_eq!(p.record(&id).get("approval"), None, "{output}");
    assert!(output.contains("approval"), "{output}");
    assert_eq!(p.approvals(), ["record", "scope_changed"]);

    let output = save(&mut p.server, json!({ "plan_scope": [] }));
    assert_eq!(p.record(&id), Value::Null, "{output}");
    assert_eq!(p.resume(), Value::Null);
}

#[test]
fn removing_the_scope_is_not_reported_as_widening_it() {
    let (mut p, id) = Project::approved();
    let output = save(&mut p.server, json!({ "plan_scope": [] }));
    assert_eq!(p.record(&id), Value::Null, "{output}");
    assert!(
        output.contains("The approval was cleared: the plan scope was removed."),
        "{output}"
    );
    assert!(!output.contains("wider"), "{output}");
}

#[test]
fn an_approval_that_cannot_hold_says_why() {
    // `alpha` keeps the default `approval=per_session`.
    let mut p = Project::new();
    let output = save(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha" }], "plan_approval": "record" }),
    );
    let id = session_id(&output);
    assert!(p.record(&id)["approval"].is_object(), "{output}");
    assert!(output.contains("approval=per_plan: alpha"), "{output}");

    per_plan(&mut p.server, "alpha");
    let output = save(&mut p.server, json!({ "plan_approval": "record" }));
    assert!(!output.contains("approval=per_plan"), "{output}");
}

#[test]
fn an_approval_is_not_recorded_while_the_config_cannot_be_read() {
    let (mut p, id) = Project::approved();
    let record = p.record(&id);
    p.sandbox.append_config("[roadmap.defaults\n");
    let output = save(&mut p.server, json!({ "plan_approval": "record" }));
    assert!(
        output.contains("Warning: no approval was recorded") && output.contains("config.toml"),
        "{output}"
    );
    assert!(!output.contains("Approval recorded"), "{output}");
    let output = save(&mut p.server, json!({ "plan_approval_add": ["t1"] }));
    assert!(
        output.contains("NO_VALID_APPROVAL") && output.contains("config.toml"),
        "{output}"
    );
    assert_eq!(p.record(&id), record);
    assert_eq!(p.approvals(), ["record"]);
}

#[test]
fn a_changed_rule_or_setting_ends_the_approval_and_a_new_date_does_not() {
    let (mut p, _) = Project::approved();
    // Confirming the same value again only changes the date.
    per_plan(&mut p.server, "alpha");
    assert_eq!(p.resume()["approval_valid"], true);
    // So does editing a text that is neither a rule nor a stop condition.
    let body = plan_body("A", "Keep tests first.").replace("Body one.", "Body 1.");
    save_doc(&mut p.server, "alpha", "Plan A", &body);
    assert_eq!(p.resume()["approval_valid"], true);

    save_plan(&mut p.server, "alpha", "A", "Keep tests last.");
    assert_eq!(p.resume()["approval_valid"], false);
    save_plan(&mut p.server, "alpha", "A", "Keep tests first.");
    assert_eq!(p.resume()["approval_valid"], true);

    p.sandbox
        .append_config("[roadmap.defaults]\nfound_improvements = \"after\"\n");
    assert_eq!(p.resume()["approval_valid"], false);
}

#[test]
fn a_task_can_be_added_to_a_valid_approval_only() {
    let (mut p, id) = Project::approved();
    add_task(&mut p.server, "t4", &["PL-A-1"], &["bug"]);
    let output = save(
        &mut p.server,
        json!({ "plan_approval_add": ["t4", "t4", "t1", "t3", "t99"] }),
    );
    assert_eq!(
        p.record(&id)["approval"]["task_ids"],
        json!(["t1", "t4"]),
        "{output}"
    );
    // t3 is outside the scope and t99 does not exist.
    for expected in ["t3", "t99", "Warning [APPROVAL_TASK_IGNORED]"] {
        assert!(output.contains(expected), "{output}");
    }
    assert_eq!(p.approvals(), ["record", "add"]);

    save_plan(&mut p.server, "alpha", "A", "Changed.");
    let output = save(&mut p.server, json!({ "plan_approval_add": ["t2"] }));
    assert!(output.contains("Warning [NO_VALID_APPROVAL]"), "{output}");
    assert!(output.contains("Session saved"), "{output}");
    assert_eq!(p.record(&id)["approval"]["task_ids"], json!(["t1", "t4"]));
}

#[test]
fn an_approval_without_a_scope_is_not_recorded() {
    let mut p = Project::new();
    let output = save(&mut p.server, json!({ "plan_approval": "record" }));
    assert!(output.contains("Warning [NO_PLAN_SCOPE]"), "{output}");
    let id = session_id(&output);
    assert_eq!(p.record(&id), Value::Null);
    assert!(p.events("roadmap.approved").is_empty());
}

#[test]
fn a_session_without_the_record_or_with_a_broken_one_has_no_scope() {
    let mut p = Project::new();
    // What a version before the roadmap writes: no key at all.
    let first = start(&mut p.server, json!({}));
    close(&mut p.server, &first);
    let loaded = p.server.call(LOAD, json!({}));
    assert_eq!(loaded.get("roadmap_resume"), None, "{loaded}");
    let second = start(&mut p.server, json!({}));
    assert_eq!(p.record(&second), Value::Null);

    // A hand-edited record is reported and ignored, and nothing fails.
    let dir = p.sandbox.handoff().join("sessions");
    let path = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.to_string_lossy().ends_with(".active.json"))
        .unwrap();
    let mut session: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    session["roadmap"] = json!("alpha");
    std::fs::write(&path, session.to_string()).unwrap();
    let loaded = p.server.call(LOAD, json!({}));
    assert_eq!(loaded.get("roadmap_resume"), None, "{loaded}");
    assert!(
        loaded["warnings"].to_string().contains("roadmap"),
        "{loaded}"
    );
    save(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "beta" }] }),
    );
    assert!(p.record(&second)["scope"].is_array());
}

#[test]
fn items_that_disappear_are_left_out_with_a_warning() {
    let mut p = Project::new();
    let alpha = p.doc_id("alpha");
    let first = start(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha", "items": ["PL-A-1", "PL-A-2"] }] }),
    );
    close(&mut p.server, &first);
    let without_two = plan_body("A", "r").replace("### PL-A-2 Second\n\nBody two.\n", "");
    save_doc(&mut p.server, "alpha", "Plan A", &without_two);
    let loaded = p.server.call(LOAD, json!({}));
    assert_eq!(
        loaded["roadmap_resume"]["scope"][0]["items"],
        json!(["PL-A-1"]),
        "{loaded}"
    );
    assert!(
        loaded["warnings"].to_string().contains("PL-A-2"),
        "{loaded}"
    );

    p.server
        .ok("handoff_doc_delete", json!({ "doc_id": alpha }));
    let loaded = p.server.call(LOAD, json!({}));
    assert_eq!(loaded.get("roadmap_resume"), None, "{loaded}");
    assert!(loaded["warnings"].to_string().contains(&alpha), "{loaded}");
}

#[test]
fn a_large_scope_keeps_the_resume_small() {
    let sandbox = Sandbox::ungated("");
    let mut server = sandbox.server();
    let mut scope = Vec::new();
    for plan in 0..8 {
        let items: String = (0..30)
            .map(|i| format!("### PL-L{plan}-{i} Item\n\nx\n\n"))
            .collect();
        server.ok(
            "handoff_doc_save",
            json!({ "slug": format!("long-plan-{plan}"), "doc_type": "plan",
                    "title": "長い題名の計画".repeat(20), "layer": "requirement", "body": items }),
        );
        let named: Vec<String> = (0..29).map(|i| format!("PL-L{plan}-{i}")).collect();
        scope.push(json!({ "doc_id": format!("long-plan-{plan}"), "items": named }));
    }
    let first = start(&mut server, json!({ "plan_scope": scope }));
    close(&mut server, &first);
    let resume = server.call(LOAD, json!({}))["roadmap_resume"].clone();
    let pretty = serde_json::to_string_pretty(&resume).unwrap();
    assert!(pretty.len() <= 1024, "{} bytes: {pretty}", pretty.len());
    assert_eq!(resume["scope_total"], 8, "{resume}");
    assert_eq!(resume["scope"][0]["items_total"], 29, "{resume}");
    assert_eq!(resume["remaining"], 0);
}

#[test]
fn a_fork_copies_the_scope_only() {
    let (mut p, source) = Project::approved();
    save(&mut p.server, json!({ "track": "main" }));
    let output = p.server.ok(
        "handoff_fork_session",
        json!({ "source_session_id": source, "summary": "side work" }),
    );
    let fork = session_id(&output);
    assert_eq!(
        p.record(&fork),
        json!({ "scope": p.record(&source)["scope"] })
    );
}

#[test]
fn a_merge_unites_the_scopes_and_drops_the_approval() {
    let (mut p, target) = Project::approved();
    let (alpha, beta) = (p.doc_id("alpha"), p.doc_id("beta"));
    save(&mut p.server, json!({ "track": "main" }));
    let forked = p.server.ok(
        "handoff_fork_session",
        json!({ "source_session_id": target, "summary": "side work" }),
    );
    let source = session_id(&forked);
    save(
        &mut p.server,
        json!({ "session_id": source,
                "plan_scope": [{ "doc_id": "beta", "items": ["PL-B-1"] }] }),
    );
    p.server.ok(
        "handoff_merge_sessions",
        json!({ "source_session_ids": [target, source], "target_session_id": target }),
    );
    assert_eq!(
        p.record(&target),
        json!({ "scope": [{ "doc_id": alpha, "items": [] },
                          { "doc_id": beta, "items": ["PL-B-1"] }],
                "track": "main" })
    );
    assert_eq!(p.approvals().last().map(String::as_str), Some("merge"));
}

#[test]
fn adopting_and_resuming_keep_the_whole_record() {
    let (mut p, id) = Project::approved();
    save(&mut p.server, json!({ "track": "both" }));
    let record = p.record(&id);

    // A restart: the same session, another agent.
    let mut after_restart = p.sandbox.server();
    let loaded = after_restart.call(LOAD, json!({ "session_id": id, "adopt": true }));
    assert_eq!(p.record(&id), record);
    assert_eq!(loaded["roadmap_resume"]["approval_valid"], true, "{loaded}");
    assert_eq!(loaded["roadmap_resume"]["track"], "both");

    after_restart.ok(
        SAVE,
        json!({ "summary": "s", "pause_only": true, "pause_session_id": id }),
    );
    let loaded = after_restart.call(LOAD, json!({ "session_id": id }));
    assert_eq!(p.record(&id), record);
    assert_eq!(loaded["roadmap_resume"]["approval_valid"], true, "{loaded}");
}

#[test]
fn another_agents_session_keeps_its_record() {
    let (mut p, id) = Project::approved();
    let record = p.record(&id);
    let mut other = p.sandbox.server();
    let output = other.ok(
        SAVE,
        json!({ "summary": "note", "session_status": "active", "session_id": id,
                "plan_scope": [{ "doc_id": "beta" }] }),
    );
    assert!(
        output.contains("Warning [PLAN_SCOPE_NOT_OWNED]"),
        "{output}"
    );
    assert_eq!(p.record(&id), record);

    // Two agents, two plans: neither changes the other's.
    let mine = start(&mut other, json!({ "plan_scope": [{ "doc_id": "beta" }] }));
    assert_eq!(p.record(&id), record);
    assert_eq!(p.record(&mine)["scope"][0]["doc_id"], p.doc_id("beta"));
}

/// The stored file of task `id`, wherever it sits below `dir`.
fn task_json(dir: &std::path::Path, id: &str) -> Value {
    fn find(dir: &std::path::Path, id: &str) -> Option<Value> {
        for entry in std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == id || name.starts_with(&format!("{id}-")) {
                let file = std::fs::read_dir(&path)
                    .ok()?
                    .filter_map(|e| e.ok())
                    .find(|e| e.file_name().to_string_lossy().ends_with(".json"))?;
                let text = std::fs::read_to_string(file.path()).ok()?;
                return serde_json::from_str(&text).ok();
            }
            if let Some(found) = find(&path, id) {
                return Some(found);
            }
        }
        None
    }
    find(dir, id).unwrap_or_else(|| panic!("no task {id}"))
}

#[test]
fn task_changes_record_the_session_of_the_caller() {
    let mut p = Project::new();
    let created_by = |p: &mut Project, id: &str| {
        let tasks = p.sandbox.handoff().join("tasks");
        task_json(&tasks, id)["created_by_session"].clone()
    };
    // No session yet: nothing is written.
    assert_eq!(created_by(&mut p, "t1"), Value::Null);

    let id = start(&mut p.server, json!({}));
    add_task(&mut p.server, "t4", &["PL-A-1"], &[]);
    let made = p.server.ok(
        "handoff_update_task",
        json!({ "task": { "title": "No id given" } }),
    );
    assert_eq!(created_by(&mut p, "t4"), id.as_str(), "{made}");
    assert_eq!(created_by(&mut p, "t5"), id.as_str(), "{made}");
    p.server.ok(
        "handoff_import_context",
        json!({ "source": {"description": "d", "format": "text"}, "skip_session_close": true,
                "tasks": [{ "title": "Imported", "children": [{ "title": "Child" }] }] }),
    );
    for task in ["t6", "t6.1"] {
        assert_eq!(created_by(&mut p, task), id.as_str(), "{task}");
    }

    // A review item escalated into a task, and tasks generated from
    // requirements.
    let item: Value = serde_json::from_str(&p.server.ok(
        "handoff_review_add",
        json!({ "title": "Needs the user", "category": "decision" }),
    ))
    .expect("review_add JSON");
    let resolved: Value = serde_json::from_str(&p.server.ok(
        "handoff_review_resolve",
        json!({ "id": item["id"], "decision": "User has to do it", "escalate": true }),
    ))
    .expect("review_resolve JSON");
    let escalated = resolved["escalated_task_id"].as_str().expect("task id");
    assert_eq!(created_by(&mut p, escalated), id.as_str(), "{resolved}");

    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "reqs", "title": "Reqs", "layer": "requirement",
                "body": "# Reqs\n\n### REQ-001 Lock\n\nThe account locks.\n" }),
    );
    let generated = p.server.call(
        "handoff_trace_tasks",
        json!({ "mode": "apply", "allow_bulk": true, "estimate_hours": 1,
                "plan_item": "PL-A-1", "items": ["REQ-001"] }),
    );
    let task = generated["created"][0]["task_id"]
        .as_str()
        .unwrap_or_else(|| panic!("nothing generated: {generated}"));
    assert_eq!(created_by(&mut p, task), id.as_str(), "{generated}");

    // Every way a status changes names the session.
    finish(&mut p.server, "t4");
    p.server
        .ok("handoff_claim_task", json!({ "task_id": "t1" }));
    p.server
        .ok("handoff_release_task", json!({ "task_id": "t1" }));
    p.server.ok(
        "handoff_bulk_update_tasks",
        json!({ "updates": [{ "task_id": "t3", "status": "blocked" }] }),
    );
    p.server
        .ok("handoff_claim_task", json!({ "task_id": "t2" }));
    p.server.ok(
        "handoff_reclaim_task",
        json!({ "task_id": "t2", "reason": "test" }),
    );
    let events = p.events("task.status_changed");
    // done, claim, release, bulk blocked, claim, reclaim.
    assert_eq!(events.len(), 6, "{events:?}");
    for event in &events {
        assert_eq!(event["session_id"], id.as_str(), "{event}");
    }
}

#[test]
fn the_command_line_takes_the_same_arguments() {
    let mut p = Project::new();
    per_plan(&mut p.server, "alpha");
    let saved = p.sandbox.cli(&[
        "session",
        "save",
        "--summary",
        "cli",
        "--session-status",
        "active",
        "--plan-scope",
        r#"[{"doc_id":"alpha","items":["PL-A-1"]}]"#,
        "--plan-approval",
        "record",
        "--track",
        "main",
    ]);
    assert_eq!(saved.code, 0, "{}{}", saved.stdout, saved.stderr);
    let id = session_id(&saved.stdout);
    let record = p.record(&id);
    assert_eq!(record["approval"]["task_ids"], json!(["t1"]), "{record}");
    assert_eq!(record["track"], "main");

    let mut server = p.sandbox.server();
    add_task(&mut server, "t4", &["PL-A-1"], &["bug"]);
    let added = p.sandbox.cli(&[
        "session",
        "save",
        "--summary",
        "cli",
        "--session-status",
        "active",
        "--plan-approval-add",
        "t4",
    ]);
    assert_eq!(added.code, 0, "{}{}", added.stdout, added.stderr);
    assert_eq!(
        p.record(&id)["approval"]["task_ids"],
        json!(["t1", "t4"]),
        "{}",
        added.stdout
    );
    let record = p.record(&id);

    // An empty variable must not clear the scope.
    let refused = p.sandbox.cli(&[
        "session",
        "save",
        "--summary",
        "cli",
        "--session-status",
        "active",
        "--plan-scope",
        "",
    ]);
    assert_ne!(refused.code, 0, "{}", refused.stdout);
    assert_eq!(p.record(&id), record);
}

/// The id of the one session stored with `status`.
fn session_with_status(p: &Project, status: &str) -> String {
    let suffix = format!(".{status}.json");
    let mut found: Vec<String> = std::fs::read_dir(p.sandbox.handoff().join("sessions"))
        .expect("sessions")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(&suffix))
        .map(|e| {
            let text = std::fs::read_to_string(e.path()).expect("session");
            let session: Value = serde_json::from_str(&text).expect("session JSON");
            session["id"].as_str().expect("id").to_string()
        })
        .collect();
    assert_eq!(found.len(), 1, "{status}: {found:?}");
    found.remove(0)
}

fn import(server: &mut Server, extra: Value) -> String {
    let mut args = json!({ "source": { "description": "old notes", "format": "markdown" } });
    for (key, value) in extra.as_object().expect("object") {
        args[key] = value.clone();
    }
    server.ok("handoff_import_context", args)
}

#[test]
fn an_import_that_replaces_the_session_keeps_its_plan() {
    for extra in [
        json!({ "raw_notes": "from the old tracker" }),
        json!({ "session": { "summary": "imported work" } }),
    ] {
        let (mut p, first) = Project::approved();
        let record = p.record(&first);
        import(&mut p.server, extra.clone());
        let imported = session_with_status(&p, "open");
        assert_eq!(p.record(&imported), record, "{extra}");
        let resume = p.resume();
        assert_eq!(resume["approval_valid"], true, "{extra}: {resume}");
        assert_eq!(resume["remaining"], 2, "{extra}: {resume}");
    }
}

#[test]
fn an_import_that_closes_nothing_takes_over_what_it_continues() {
    let (mut p, first) = Project::approved();
    let record = p.record(&first);
    close(&mut p.server, &first);
    import(
        &mut p.server,
        json!({ "raw_notes": "n", "skip_session_close": true }),
    );
    let imported = session_with_status(&p, "open");
    assert_eq!(p.session(&imported)["continues"], json!([first]));
    assert_eq!(p.record(&imported), record);
}

/// Two approved lines of work, neither continuing the other, both closed.
fn two_approved_heads() -> Project {
    let mut p = Project::new();
    per_plan(&mut p.server, "alpha");
    let mut other = p.sandbox.server();
    let args = json!({ "continues": [], "plan_scope": [{ "doc_id": "alpha" }],
                       "plan_approval": "record" });
    let mut first_args = args.clone();
    first_args["summary"] = json!("first line");
    let first = start(&mut p.server, first_args);
    let mut second_args = args;
    second_args["summary"] = json!("second line");
    let second = start(&mut other, second_args);
    close(&mut p.server, &first);
    close(&mut other, &second);
    p
}

#[test]
fn a_guessed_predecessor_hands_on_the_scope_and_not_the_approval() {
    let mut p = two_approved_heads();
    let alpha = p.doc_id("alpha");
    let alpha_scope = json!([{ "doc_id": alpha, "items": [] }]);
    let mut third = p.sandbox.server();
    let output = save(&mut third, json!({}));
    assert!(output.contains("continues_uncertain: true"), "{output}");
    assert!(
        output.contains("the approval of the previous session was not taken over"),
        "{output}"
    );
    let record = p.record(&session_id(&output));
    assert_eq!(record["scope"], alpha_scope, "{output}");
    assert_eq!(record.get("approval"), None, "{output}");
}

#[test]
fn an_ambiguous_predecessor_shows_the_plan_the_next_save_takes_over() {
    let mut p = two_approved_heads();
    let alpha = p.doc_id("alpha");
    let mut third = p.sandbox.server();
    let loaded = third.call(LOAD, json!({}));
    assert_eq!(loaded["ambiguous"], true, "{loaded}");
    let resume = &loaded["roadmap_resume"];
    assert_eq!(resume["scope"][0]["doc_id"], alpha, "{loaded}");
    assert_eq!(resume["remaining"], 2, "{loaded}");
    // The save does not take the approval over on a guess.
    assert_eq!(resume["approval_valid"], false, "{loaded}");
    let record = p.record(&session_id(&save(&mut third, json!({}))));
    assert_eq!(record["scope"][0]["doc_id"], alpha, "{record}");
    assert_eq!(record.get("approval"), None, "{record}");
}

#[test]
fn an_import_after_a_guessed_predecessor_does_not_take_the_approval() {
    let p = two_approved_heads();
    let mut third = p.sandbox.server();
    let output = import(&mut third, json!({ "raw_notes": "n" }));
    assert!(output.contains("continues_uncertain"), "{output}");
    assert!(
        output.contains("the approval of the previous session was not taken over"),
        "{output}"
    );
    let record = p.record(&session_with_status(&p, "open"));
    assert!(record["scope"].is_array(), "{record}");
    assert_eq!(record.get("approval"), None, "{record}");
}

#[test]
fn the_branch_of_the_first_approval_is_kept_while_it_is_inherited() {
    let mut p = Project::new();
    p.sandbox.git(&["init", "-q", "-b", "main"]);
    p.sandbox
        .git(&["commit", "-q", "--allow-empty", "-m", "start"]);
    per_plan(&mut p.server, "alpha");
    let first = start(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha", "items": ["PL-A-1"] }],
                "plan_approval": "record" }),
    );
    assert_eq!(p.record(&first)["approval"]["base_branch"], "main");
    close(&mut p.server, &first);

    p.sandbox.git(&["checkout", "-q", "-b", "work"]);
    let second = start(&mut p.server, json!({}));
    save(&mut p.server, json!({ "plan_approval": "record" }));
    assert_eq!(p.record(&second)["approval"]["base_branch"], "main");
    // Widening and approving again in one call.
    save(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha" }], "plan_approval": "record" }),
    );
    let approval = p.record(&second)["approval"].clone();
    assert_eq!(approval["base_branch"], "main", "{approval}");
    assert_eq!(approval["task_ids"], json!(["t1"]), "{approval}");
}

#[test]
fn a_linked_worktree_is_told_the_plan_it_will_take_over() {
    let mut p = Project::new();
    p.sandbox.git(&["init", "-q", "-b", "main"]);
    p.sandbox
        .git(&["commit", "-q", "--allow-empty", "-m", "start"]);
    per_plan(&mut p.server, "alpha");
    // The primary's active session continues nothing.
    let primary = start(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha" }], "plan_approval": "record" }),
    );
    let worktree = p.sandbox.project.with_file_name("linked");
    p.sandbox.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "linked",
        worktree.to_str().expect("path"),
    ]);
    // The same agent, working in the linked worktree from here on.
    p.server.project =
        handoff_mcp::storage::paths::canonicalize(&worktree).expect("canonical worktree");
    let loaded = p.server.call(LOAD, json!({}));
    assert_eq!(loaded.get("session_id"), None, "{loaded}");
    assert_eq!(loaded["roadmap_resume"]["approval_valid"], true, "{loaded}");
    let output = save(&mut p.server, json!({ "summary": "in the worktree" }));
    assert_ne!(session_id(&output), primary, "{output}");
    assert_eq!(
        p.record(&session_id(&output)),
        p.record(&primary),
        "{output}"
    );
}

/// An import that leaves the caller's session open beside the new one hands on
/// the scope of that session. The approval stays with the session it was given
/// to, and the new one continues what it would have continued anyway.
#[test]
fn an_import_beside_the_active_session_takes_its_scope_and_not_its_approval() {
    for extra in [
        json!({ "raw_notes": "from the old tracker", "skip_session_close": true }),
        json!({ "session": { "summary": "imported work" }, "skip_session_close": true }),
    ] {
        let (mut p, first) = Project::approved();
        let alpha = p.doc_id("alpha");
        let output = import(&mut p.server, extra.clone());
        assert!(
            output.contains("the approval of the active session was not taken over"),
            "{extra}: {output}"
        );
        let imported = session_with_status(&p, "open");
        let scope = json!({ "scope": [{ "doc_id": alpha, "items": [] }] });
        assert_eq!(p.record(&imported), scope, "{extra}");
        assert_eq!(p.session(&imported)["continues"], json!([]), "{extra}");
        assert_eq!(p.record(&first)["approval"]["task_ids"], json!(["t1"]));

        close(&mut p.server, &first);
        let loaded = p.server.call(LOAD, json!({}));
        assert_eq!(loaded["session_id"], imported, "{extra}: {loaded}");
        let resume = &loaded["roadmap_resume"];
        assert_eq!(resume["scope"][0]["doc_id"], alpha, "{extra}: {loaded}");
        assert_eq!(resume["approval_valid"], false, "{extra}: {loaded}");
    }
}

/// The work beside which something is imported decides the scope, not the
/// closed session the import happens to continue.
#[test]
fn an_import_beside_an_active_session_without_a_scope_has_none() {
    let (mut p, first) = Project::approved();
    close(&mut p.server, &first);
    let second = start(&mut p.server, json!({ "plan_scope": [] }));
    assert_eq!(p.record(&second), Value::Null);
    import(
        &mut p.server,
        json!({ "raw_notes": "n", "skip_session_close": true }),
    );
    let imported = session_with_status(&p, "open");
    assert_eq!(p.record(&imported), Value::Null);
}

/// A linked worktree of the project, on a branch of its own.
fn linked_worktree(p: &Project) -> String {
    p.sandbox.git(&["init", "-q", "-b", "main"]);
    p.sandbox
        .git(&["commit", "-q", "--allow-empty", "-m", "start"]);
    let worktree = p.sandbox.project.with_file_name("linked");
    p.sandbox.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "linked",
        worktree.to_str().expect("path"),
    ]);
    handoff_mcp::storage::paths::canonicalize(&worktree)
        .expect("canonical worktree")
        .to_string_lossy()
        .into_owned()
}

/// Creating a session and closing it in one call records what creating it
/// active and closing it later does: a session of the worktree under the
/// primary's one, with the plan `load_context` showed there.
#[test]
fn a_save_that_closes_at_once_in_a_linked_worktree_hangs_off_the_primary_session() {
    for predecessor in [false, true] {
        let mut p = Project::new();
        let worktree = linked_worktree(&p);
        per_plan(&mut p.server, "alpha");
        let earlier = predecessor.then(|| {
            let id = start(&mut p.server, json!({}));
            close(&mut p.server, &id);
            id
        });
        let primary = start(
            &mut p.server,
            json!({ "plan_scope": [{ "doc_id": "alpha" }], "plan_approval": "record" }),
        );
        if let Some(earlier) = &earlier {
            assert_eq!(p.session(&primary)["continues"], json!([earlier]));
        }

        let loaded = p.server.call(LOAD, json!({ "project_dir": worktree }));
        assert_eq!(loaded["roadmap_resume"]["approval_valid"], true, "{loaded}");
        let output = p.server.ok(
            SAVE,
            json!({ "summary": "in the worktree", "project_dir": worktree }),
        );
        let child = p.session(&session_id(&output));
        assert_eq!(child["scope"], "worktree", "{child}");
        assert_eq!(child["parent_session_id"], primary, "{child}");
        assert_eq!(child["continues"], json!([primary]), "{child}");
        assert_eq!(child["roadmap"], p.record(&primary), "{child}");

        // It does not take the place of the primary's line.
        close(&mut p.server, &primary);
        let next = p.server.call(LOAD, json!({}));
        assert_eq!(next["previous_session"]["id"], primary, "{next}");
    }
}

/// What can be imported into a linked worktree with no active session of the
/// caller: notes or a session, closing or keeping what is open.
fn session_imports() -> [Value; 4] {
    [
        json!({ "raw_notes": "from the old tracker" }),
        json!({ "session": { "summary": "imported work" } }),
        json!({ "raw_notes": "n", "skip_session_close": true }),
        json!({ "session": { "summary": "imported work" }, "skip_session_close": true }),
    ]
}

/// The imported session is one of the worktree under the primary's active one,
/// with the plan `load_context` showed there, as one `save_context` creates.
#[test]
fn an_import_in_a_linked_worktree_hangs_off_the_primary_session() {
    for predecessor in [false, true] {
        for mut extra in session_imports() {
            let mut p = Project::new();
            let worktree = linked_worktree(&p);
            per_plan(&mut p.server, "alpha");
            if predecessor {
                let id = start(&mut p.server, json!({}));
                close(&mut p.server, &id);
            }
            let primary = start(
                &mut p.server,
                json!({ "plan_scope": [{ "doc_id": "alpha" }], "plan_approval": "record" }),
            );
            let loaded = p.server.call(LOAD, json!({ "project_dir": worktree }));
            assert_eq!(loaded["roadmap_resume"]["approval_valid"], true, "{loaded}");

            extra["project_dir"] = json!(worktree);
            import(&mut p.server, extra.clone());

            let child = p.session(&session_with_status(&p, "open"));
            let what = format!("predecessor={predecessor} {extra}: {child}");
            assert_eq!(child["scope"], "worktree", "{what}");
            assert_eq!(child["parent_session_id"], primary, "{what}");
            assert_eq!(child["continues"], json!([primary]), "{what}");
            assert_eq!(child["roadmap"], p.record(&primary), "{what}");
        }
    }
}

/// An active session of the caller in the worktree stays what an import goes
/// on from, whatever the primary is doing.
#[test]
fn an_import_in_a_worktree_with_its_own_session_goes_on_from_that() {
    for keep in [false, true] {
        let mut p = Project::new();
        let worktree = linked_worktree(&p);
        start(
            &mut p.server,
            json!({ "plan_scope": [{ "doc_id": "alpha" }] }),
        );
        let own = start(
            &mut p.server,
            json!({ "project_dir": worktree, "plan_scope": [{ "doc_id": "beta" }] }),
        );
        let record = p.record(&own);

        import(
            &mut p.server,
            json!({ "raw_notes": "n", "project_dir": worktree, "skip_session_close": keep }),
        );

        let imported = p.session(&session_with_status(&p, "open"));
        assert_eq!(imported.get("parent_session_id"), None, "{imported}");
        assert_eq!(imported["roadmap"], record, "keep={keep}: {imported}");
        if !keep {
            assert_eq!(imported["continues"], json!([own]), "{imported}");
        }
    }
}

#[test]
fn an_explicit_project_dir_reaches_that_directory() {
    let mut p = Project::new();
    let elsewhere = p.sandbox.project.with_file_name("elsewhere");
    std::fs::create_dir(&elsewhere).expect("dir");
    let loaded = p
        .server
        .call(LOAD, json!({ "project_dir": elsewhere.to_string_lossy() }));
    assert_eq!(loaded["status"], "not_initialized", "{loaded}");
}
