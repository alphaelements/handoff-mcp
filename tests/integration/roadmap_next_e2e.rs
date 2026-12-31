//! Real-binary E2E for `handoff_roadmap(action: "next")` / `roadmap next`
//! (FR-RMAP-005, FR-RMAP-006, SPEC-RMAP-007, SPEC-RMAP-008): the scope it
//! answers for, where each task stands, that it only reads, and what the
//! session, the settings and an approval change.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{ids, snapshot, CliOutput, Sandbox, Server};

const TOOL: &str = "handoff_roadmap";
pub(crate) const SAVE: &str = "handoff_save_context";

fn plan_body(prefix: &str, rules: &str) -> String {
    format!(
        "# Plan {prefix}\n\n## Rules\n\n- section: rules\n\n{rules}\n\n## Stop\n\n\
         - section: stop\n\nStop on a conflict.\n\n\
         ## PL-{prefix}-1 Prepare\n\n- priority: P0\n- order: 1\n\nBody one.\n\n\
         ## PL-{prefix}-2 Build\n\n- priority: P1\n- order: 2\n\nBody two.\n"
    )
}

/// Creates or rewrites the plan document `slug`.
pub(crate) fn save_plan(server: &mut Server, slug: &str, prefix: &str, rules: &str) {
    let mut args = json!({ "slug": slug, "title": format!("Plan {prefix}"), "doc_type": "plan",
                           "layer": "requirement", "body": plan_body(prefix, rules) });
    if let Ok(text) = server.call_text(
        "handoff_doc_get",
        json!({ "doc_id": slug, "format": "meta" }),
    ) {
        let doc: Value = serde_json::from_str(&text).expect("document JSON");
        args["doc_id"] = json!(doc["id"].as_str().or(doc["doc_id"].as_str()));
    }
    server.ok("handoff_doc_save", args);
}

pub(crate) fn task(server: &mut Server, id: &str, items: &[&str], extra: Value) {
    let mut args = json!({ "task": { "id": id, "title": format!("Task {id}"),
                                     "plan_items": items } });
    for (key, value) in extra.as_object().expect("object") {
        // The parent is an argument of its own, not a field of the task.
        match key.as_str() {
            "parent_id" => args["parent_id"] = value.clone(),
            field => args["task"][field] = value.clone(),
        }
    }
    server.ok("handoff_update_task", args);
}

pub(crate) fn set(server: &mut Server, id: &str, status: &str) {
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": id, "status": status, "schedule": { "estimate_hours": 1 } } }),
    );
}

pub(crate) fn configure(server: &mut Server, doc: &str, settings: Value) {
    server.ok(
        TOOL,
        json!({ "action": "configure", "doc_id": doc, "confirmed": true, "settings": settings }),
    );
}

pub(crate) fn next(server: &mut Server, mut args: Value) -> Value {
    args["action"] = json!("next");
    server.call(TOOL, args)
}

fn refused(server: &mut Server, mut args: Value) -> String {
    args["action"] = json!("next");
    server.err(TOOL, args)
}

/// The session id in the text `save_context` answers with.
fn session_id(text: &str) -> String {
    text.lines()
        .find_map(|l| l.strip_prefix("Session ID: "))
        .unwrap_or_else(|| panic!("no session id in: {text}"))
        .to_string()
}

pub(crate) fn start(server: &mut Server, extra: Value) -> String {
    let mut args = json!({ "summary": "work", "session_status": "active" });
    for (key, value) in extra.as_object().expect("object") {
        args[key.as_str()] = value.clone();
    }
    session_id(&server.ok(SAVE, args))
}

pub(crate) fn close(server: &mut Server, id: &str) {
    server.ok(
        SAVE,
        json!({ "summary": "done for now", "close_session_id": id }),
    );
}

pub(crate) fn warnings(response: &Value) -> String {
    response["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .map(|w| w.as_str().expect("text"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn batch(response: &Value) -> Vec<&str> {
    ids(&response["tracks"]["main"]["batch"])
}

pub(crate) fn resume(response: &Value) -> Vec<&str> {
    ids(&response["tracks"]["main"]["resume"])
}

pub(crate) fn queued(response: &Value) -> Vec<&str> {
    response["tracks"]["main"]["queued"]["ids"]
        .as_array()
        .expect("queued ids")
        .iter()
        .map(|id| id.as_str().expect("id"))
        .collect()
}

pub(crate) fn unapproved(response: &Value) -> Vec<&str> {
    response["approval"]["unapproved_task_ids"]
        .as_array()
        .expect("unapproved")
        .iter()
        .map(|id| id.as_str().expect("id"))
        .collect()
}

/// The entry `id` of the list `name`.
pub(crate) fn listed<'a>(response: &'a Value, name: &str, id: &str) -> &'a Value {
    response[name]
        .as_array()
        .expect("list")
        .iter()
        .find(|e| e["id"] == json!(id))
        .unwrap_or_else(|| panic!("no {id} in {name}: {response}"))
}

/// A project with the plan `alpha` (`PL-A-1`, `PL-A-2`).
pub(crate) struct Project {
    pub(crate) sandbox: Sandbox,
    pub(crate) server: Server,
}

impl Project {
    pub(crate) fn new() -> Self {
        Self::with_config("")
    }

    fn with_config(config: &str) -> Self {
        let sandbox = Sandbox::ungated(config);
        let mut server = sandbox.server();
        save_plan(&mut server, "alpha", "A", "Keep tests first.");
        Self { sandbox, server }
    }

    /// `alpha` approved per plan, a session that records an approval of it.
    pub(crate) fn approved(build: impl FnOnce(&mut Server)) -> (Self, String) {
        let mut p = Self::new();
        build(&mut p.server);
        configure(&mut p.server, "alpha", json!({ "approval": "per_plan" }));
        let id = start(
            &mut p.server,
            json!({ "plan_scope": [{ "doc_id": "alpha" }], "plan_approval": "record" }),
        );
        (p, id)
    }

    pub(crate) fn cli(&self, args: &[&str]) -> CliOutput {
        let mut all = vec!["roadmap", "next"];
        all.extend_from_slice(args);
        self.sandbox.cli(&all)
    }

    /// The file of the task `id`.
    pub(crate) fn task_file(&self, id: &str) -> std::path::PathBuf {
        let tasks = self.sandbox.handoff().join("tasks");
        let dir = std::fs::read_dir(&tasks)
            .expect("tasks")
            .map(|e| e.expect("entry").path())
            .find(|p| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                name.starts_with(&format!("{id}-"))
            })
            .unwrap_or_else(|| panic!("no directory of {id}"));
        std::fs::read_dir(dir)
            .expect("task dir")
            .map(|e| e.expect("entry").path())
            // A claim leaves an empty lock file beside it, and the order in which
            // a directory is read differs between file systems.
            .find(|p| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                name.starts_with("_task.") && name.ends_with(".json")
            })
            .expect("task file")
    }

    pub(crate) fn edit_task(&self, id: &str, edit: impl FnOnce(&mut Value)) {
        let path = self.task_file(id);
        let mut data: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
        edit(&mut data);
        std::fs::write(path, data.to_string()).expect("write");
    }

    pub(crate) fn edit_session(&self, id: &str, edit: impl FnOnce(&mut Value)) {
        let dir = self.sandbox.handoff().join("sessions");
        for entry in std::fs::read_dir(dir).expect("sessions") {
            let path = entry.expect("entry").path();
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(mut data) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if data["id"] == json!(id) {
                edit(&mut data);
                std::fs::write(path, data.to_string()).expect("write");
                return;
            }
        }
        panic!("no session {id}");
    }
}

fn lease(session: &str, expires: &str) -> Value {
    json!({ "agent_id": "someone", "session_id": session, "claimed_at": "2026-01-01T00:00:00Z",
            "lease_expires_at": expires, "lease_ttl_seconds": 60 })
}

const LATER: &str = "2999-01-01T00:00:00Z";
const EARLIER: &str = "2000-01-01T00:00:00Z";

#[test]
fn mcp_and_cli_give_the_same_answer() {
    let mut p = Project::new();
    task(
        &mut p.server,
        "t1",
        &["PL-A-1"],
        json!({ "priority": "high" }),
    );
    task(&mut p.server, "t2", &["PL-A-1"], json!({}));
    task(&mut p.server, "t3", &["PL-A-2"], json!({}));
    task(
        &mut p.server,
        "t4",
        &["PL-A-2"],
        json!({ "labels": ["bug"] }),
    );

    let got = next(&mut p.server, json!({}));
    assert_eq!(got["state"], "ready");
    assert_eq!(got["resolved_by"], "only_plan");
    assert_eq!(got["scope"][0]["slug"], "alpha");
    assert_eq!(got["scope"][0]["items"], json!([]));
    assert_eq!(batch(&got), ["t1", "t2"]);
    assert_eq!(queued(&got), ["t3"]);
    let first = &got["tracks"]["main"]["batch"][0];
    assert_eq!(first["item"], "PL-A-1");
    assert_eq!(first["kind"], "mainline");
    assert_eq!(first["priority"], "high");
    assert_eq!(
        got["remaining"],
        json!({ "total": 4, "mainline": 3, "bug": 1, "improvement": 0 })
    );
    assert_eq!(got["guidance"][0]["rules"], "Keep tests first.");
    assert_eq!(got["guidance"][0]["stop"], "Stop on a conflict.");
    assert_eq!(got["approval"]["valid"], false);
    assert_eq!(got["settings"][0]["found_bugs"]["value"], "parallel");
    assert_eq!(got["tracks"]["bugs"]["batch"][0]["id"], "t4", "{got}");

    for (args, cli) in [
        (json!({}), vec![]),
        (
            json!({ "selector": "PL-A-2", "limit": 1 }),
            vec!["--selector", "PL-A-2", "--limit", "1"],
        ),
        (
            json!({ "overrides": { "found_bugs": "first", "profile": null } }),
            vec![
                "--override",
                "found_bugs=first",
                "--override",
                "profile=null",
            ],
        ),
    ] {
        let mcp = next(&mut p.server, args.clone());
        let out = p.cli(&cli);
        assert_eq!(out.code, 0, "{args}: {}{}", out.stdout, out.stderr);
        assert_eq!(out.json(), mcp, "{args}");
    }
    let overridden = next(
        &mut p.server,
        json!({ "overrides": { "found_bugs": "first" } }),
    );
    assert_eq!(batch(&overridden), ["t4"]);
    assert_eq!(
        overridden["settings"][0]["found_bugs"]["source"],
        "overrides"
    );

    // A session named by the caller answers the same from both sides.
    let session = start(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha" }] }),
    );
    let mcp = next(&mut p.server, json!({ "session_id": session }));
    let out = p.cli(&["--session-id", &session]);
    assert_eq!(out.json(), mcp);
    assert_eq!(mcp["resolved_by"], "session");
}

#[test]
fn a_name_of_several_scopes_lists_candidates_and_exits_3() {
    let mut p = Project::new();
    save_plan(&mut p.server, "beta", "B", "Small steps.");
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    task(&mut p.server, "t2", &["PL-A-2"], json!({}));
    set(&mut p.server, "t2", "done");

    for args in [json!({ "selector": "P0" }), json!({})] {
        let got = next(&mut p.server, args.clone());
        assert_eq!(got["ambiguous"], true, "{args}");
        assert!(got.get("state").is_none() && got.get("tracks").is_none());
        let candidates = got["candidates"].as_array().expect("candidates");
        assert_eq!(candidates.len(), 2, "{got}");
        assert_eq!(candidates[0]["slug"], "alpha");
        assert_eq!(candidates[0]["title"], "Plan A");
        assert_eq!(candidates[0]["remaining"], 1);
        assert!(candidates[0]["last_progress_at"].is_string(), "{got}");
        assert_eq!(candidates[1]["remaining"], 0);
        assert!(candidates[1]["last_progress_at"].is_null(), "{got}");
    }
    let out = p.cli(&["--selector", "P0"]);
    assert_eq!(out.code, 3, "{}{}", out.stdout, out.stderr);
    assert_eq!(out.json()["ambiguous"], true);
    assert_eq!(p.cli(&["--selector", "alpha"]).code, 0);
}

#[test]
fn wrong_arguments_are_errors_that_say_what_exists() {
    let mut p = Project::new();
    let error = refused(&mut p.server, json!({ "selector": "nothing" }));
    assert!(error.contains("alpha (Plan A)"), "{error}");
    let out = p.cli(&["--selector", "nothing"]);
    assert_eq!(out.code, 1, "{}", out.stdout);
    for (args, expected) in [
        (json!({ "limit": 0 }), "'limit'"),
        (json!({ "limit": 21 }), "'limit'"),
        (json!({ "selector": "  " }), "'selector'"),
        (json!({ "session_id": "s-none" }), "not an active session"),
        (
            json!({ "overrides": { "found_bugs": "soon" } }),
            "found_bugs",
        ),
        (json!({ "overrides": { "speed": "fast" } }), "speed"),
    ] {
        let error = refused(&mut p.server, args.clone());
        assert!(error.contains(expected), "{args}: {error}");
    }
    assert_eq!(p.cli(&["--limit", "99"]).code, 1);

    // A project without a plan has nothing to continue.
    let sandbox = Sandbox::ungated("");
    let out = sandbox.cli(&["roadmap", "next"]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    assert_eq!(out.json()["state"], "no_plan");
    assert_eq!(out.json()["scope"], json!([]));
}

/// SPEC-RMAP-008 AC4: nothing is written, and an expired lease stays.
#[test]
fn next_writes_nothing() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    set(&mut p.server, "t1", "in_progress");
    task(&mut p.server, "t2", &["PL-A-1"], json!({}));
    p.edit_task("t1", |t| t["lock"] = lease("unknown", EARLIER));
    start(&mut p.server, json!({}));

    let before = snapshot(&p.sandbox.handoff());
    let got = next(&mut p.server, json!({}));
    assert_eq!(resume(&got), ["t1"]);
    assert_eq!(batch(&got), ["t2"]);
    assert_eq!(p.cli(&[]).code, 0);
    assert!(before == snapshot(&p.sandbox.handoff()), "a file changed");
}

/// FR-RMAP-006 AC2 to AC4, AC6, SPEC-RMAP-008 AC1, AC5, AC6, AC8, AC11.
#[test]
fn every_task_shows_where_it_stands() {
    let mut p = Project::new();
    save_plan(&mut p.server, "beta", "B", "Small steps.");
    task(
        &mut p.server,
        "t1",
        &["PL-A-1"],
        json!({ "labels": ["user-action"] }),
    );
    set(&mut p.server, "t1", "review");
    task(
        &mut p.server,
        "t2",
        &["PL-A-1"],
        json!({ "dependencies": ["t9", "t77"] }),
    );
    task(&mut p.server, "t9", &["PL-B-1"], json!({}));
    task(
        &mut p.server,
        "t3",
        &["PL-A-1"],
        json!({ "dependencies": ["t4"] }),
    );
    task(&mut p.server, "t4", &["PL-A-1"], json!({}));
    // Data of an older version can hold a cycle; writing one is refused now.
    p.edit_task("t4", |t| t["dependencies"] = json!(["t3"]));
    // Only the parent is linked: its subtasks are the work.
    task(&mut p.server, "t5", &["PL-A-1"], json!({}));
    task(&mut p.server, "t5.1", &[], json!({ "parent_id": "t5" }));
    task(
        &mut p.server,
        "t5.2",
        &[],
        json!({ "parent_id": "t5", "labels": ["no-roadmap"] }),
    );
    // A parent whose subtasks are all finished.
    task(&mut p.server, "t6", &[], json!({}));
    task(&mut p.server, "t6.1", &[], json!({ "parent_id": "t6" }));
    set(&mut p.server, "t6.1", "done");
    task(
        &mut p.server,
        "t7",
        &["PL-A-2"],
        json!({ "dependencies": ["t6"] }),
    );
    for i in 10..17 {
        task(&mut p.server, &format!("t{i}"), &["PL-A-2"], json!({}));
    }

    let got = next(&mut p.server, json!({ "selector": "alpha" }));
    assert_eq!(listed(&got, "waiting", "t1")["reason"], "review");
    assert_eq!(got["waiting"].as_array().unwrap().len(), 1);
    let t2 = listed(&got, "blocked", "t2");
    assert_eq!(t2["reason"], "dependency");
    assert_eq!(
        t2["dependencies"],
        json!([{ "id": "t9", "status": "todo" }, { "id": "t77", "missing": true }])
    );
    assert_eq!(listed(&got, "blocked", "t3")["reason"], "dependency");
    assert_eq!(listed(&got, "blocked", "t4")["reason"], "dependency");
    assert_eq!(
        listed(&got, "blocked", "t7")["dependencies"][0]["children_done"],
        true
    );
    assert_eq!(batch(&got), ["t5.1"]);
    // Seven tasks of the second item wait for their turn.
    assert_eq!(got["tracks"]["main"]["queued"]["count"], 7);

    set(&mut p.server, "t5.1", "done");
    let got = next(&mut p.server, json!({ "selector": "alpha" }));
    assert_eq!(batch(&got), ["t10", "t11", "t12", "t13", "t14"]);
    assert_eq!(got["tracks"]["main"]["queued"]["count"], 2);
}

/// FR-RMAP-006 AC5, AC7, AC9, AC10, SPEC-RMAP-008 AC9.
#[test]
fn the_order_of_the_work_follows_items_rework_and_sorting_out() {
    let mut p = Project::new();
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["state"], "ready");
    assert_eq!(ids(&got["unlinked_items"]), ["PL-A-1", "PL-A-2"]);
    assert_eq!(got["unlinked_items"][0]["before_batch"], true);

    task(
        &mut p.server,
        "t1",
        &["PL-A-1"],
        json!({ "labels": ["found-during-loop", "triage"] }),
    );
    task(&mut p.server, "t2", &["PL-A-2"], json!({}));
    let got = next(&mut p.server, json!({}));
    assert_eq!(batch(&got), ["t2"]);
    assert_eq!(got["discovered"][0]["id"], "t1");
    assert_eq!(got["discovered"][0]["kind"], "improvement");

    task(&mut p.server, "t3", &["PL-A-1"], json!({}));
    task(
        &mut p.server,
        "t4",
        &["PL-A-2"],
        json!({ "labels": ["rework"] }),
    );
    let got = next(&mut p.server, json!({}));
    assert_eq!(batch(&got), ["t4"]);
    assert_eq!(queued(&got), ["t3", "t2"]);

    for id in ["t1", "t2", "t3", "t4"] {
        set(&mut p.server, id, "done");
    }
    for selector in ["alpha", "P0"] {
        let got = next(&mut p.server, json!({ "selector": selector }));
        assert_eq!(got["state"], "complete", "{selector}: {got}");
        assert!(batch(&got).is_empty() && resume(&got).is_empty(), "{got}");
    }
}

/// FR-RMAP-006 AC12, AC16, AC17, SPEC-RMAP-008 AC2, AC3, SPEC-RMAP-003 AC2
/// and AC3.
#[test]
fn leases_and_other_sessions_decide_who_goes_on() {
    let mut p = Project::new();
    for i in 1..=5 {
        task(&mut p.server, &format!("t{i}"), &["PL-A-1"], json!({}));
    }
    // Another session of this agent works on t1 without a lease.
    let other = start(&mut p.server, json!({ "related_task_ids": ["t1", "t2"] }));
    p.edit_session(&other, |s| s["agent_id"] = json!("agent-somebody-else"));
    set(&mut p.server, "t1", "in_progress");
    let mine = start(&mut p.server, json!({}));
    for id in ["t3", "t4", "t5"] {
        set(&mut p.server, id, "in_progress");
    }
    p.edit_task("t3", |t| t["lock"] = lease(&mine, LATER));
    p.edit_task("t4", |t| t["lock"] = lease(&other, LATER));
    p.edit_task("t5", |t| t["lock"] = lease("unknown", LATER));
    set(&mut p.server, "t2", "in_progress");

    let got = next(&mut p.server, json!({}));
    assert_eq!(resume(&got), ["t3"], "{got}");
    for id in ["t1", "t2"] {
        let entry = listed(&got, "waiting", id);
        assert_eq!(entry["reason"], "other_session");
        assert_eq!(entry["session_id"], other.as_str());
    }
    let leased = listed(&got, "waiting", "t4");
    assert_eq!(leased["reason"], "leased");
    assert_eq!(leased["session_id"], other.as_str());
    assert_eq!(leased["agent_id"], "someone");
    assert_eq!(leased["lease_expires_at"], LATER);
    assert_eq!(listed(&got, "waiting", "t5")["reason"], "leased");

    // Two days without an update: its tasks are free again, and named.
    p.edit_session(&other, |s| {
        s["ended_at"] = json!((chrono::Utc::now() - chrono::Duration::hours(48)).to_rfc3339());
    });
    let got = next(&mut p.server, json!({}));
    assert_eq!(resume(&got), ["t1", "t2", "t3"], "{got}");
    assert_eq!(
        got["tracks"]["main"]["resume"][0]["previous_session_id"],
        other.as_str()
    );

    // Two of the caller's own sessions: no lease counts as its own.
    let mut agent = Value::Null;
    p.edit_session(&mine, |s| agent = s["agent_id"].clone());
    p.edit_session(&other, |s| s["agent_id"] = agent);
    let got = next(&mut p.server, json!({}));
    assert!(
        warnings(&got).contains("ROADMAP_SESSION_AMBIGUOUS"),
        "{got}"
    );
    assert_eq!(listed(&got, "waiting", "t3")["reason"], "leased");
    let got = next(&mut p.server, json!({ "session_id": mine }));
    assert!(resume(&got).contains(&"t3"), "{got}");
}

/// SPEC-RMAP-003 AC5 and SPEC-RMAP-007: a closed session gives up its claim,
/// and a caller without a session goes on with the recorded scope.
#[test]
fn the_next_session_goes_on_where_the_last_one_stopped() {
    let mut p = Project::new();
    save_plan(&mut p.server, "beta", "B", "Small steps.");
    task(&mut p.server, "t1", &["PL-B-1"], json!({}));
    task(&mut p.server, "t2", &["PL-B-2"], json!({}));
    let session = start(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "beta" }] }),
    );
    set(&mut p.server, "t1", "in_progress");
    p.edit_task("t1", |t| t["lock"] = lease(&session, LATER));
    close(&mut p.server, &session);

    let before = snapshot(&p.sandbox.handoff());
    let got = next(&mut p.server, json!({}));
    assert!(before == snapshot(&p.sandbox.handoff()), "a file changed");
    assert_eq!(got["resolved_by"], "previous_session", "{got}");
    assert_eq!(got["scope"][0]["slug"], "beta");
    assert_eq!(resume(&got), ["t1"]);
    // A caller without an identity has no past.
    let out = p.cli(&[]);
    assert_eq!(out.code, 3, "{}", out.stdout);

    // The recorded items that are gone are named.
    let session = start(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "beta", "items": ["PL-B-1", "PL-B-2"] }] }),
    );
    p.edit_session(&session, |s| {
        s["roadmap"]["scope"][0]["items"] = json!(["PL-B-1", "PL-B-9"]);
    });
    let got = next(&mut p.server, json!({}));
    assert!(warnings(&got).contains("PL-B-9"), "{got}");
    assert_eq!(got["scope"][0]["items"], json!(["PL-B-1"]));
}

/// SPEC-RMAP-008 AC7 and the unreadable plan.
#[test]
fn what_cannot_be_read_is_named_and_never_reads_as_complete() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    task(&mut p.server, "t2", &["PL-A-2"], json!({}));
    set(&mut p.server, "t1", "done");
    set(&mut p.server, "t2", "done");
    let path = p.task_file("t2");
    std::fs::write(path, "{ not json").expect("write");
    let got = next(&mut p.server, json!({ "selector": "alpha" }));
    assert_eq!(got["state"], "blocked", "{got}");
    assert_eq!(listed(&got, "blocked", "t2")["reason"], "unreadable");
    assert!(warnings(&got).contains("task t2"), "{got}");

    std::fs::write(
        p.sandbox.handoff().join("docs").join("_doc.broken.md"),
        "---\n: : :\n---\nbody\n",
    )
    .expect("write");
    let got = next(&mut p.server, json!({ "selector": "alpha" }));
    assert!(warnings(&got).contains("'broken'"), "{got}");
}

/// SPEC-RMAP-008 AC7: an id with a hyphen cannot be cut out of the directory
/// name, so it is taken from what refers to the task.
#[test]
fn an_unreadable_task_with_a_hyphen_in_its_id_is_named_by_its_id() {
    let mut p = Project::new();
    task(&mut p.server, "t-urb", &["PL-A-1"], json!({}));
    task(&mut p.server, "t-epic", &["PL-A-1"], json!({}));
    task(
        &mut p.server,
        "t-epic.1",
        &["PL-A-1"],
        json!({ "parent_id": "t-epic" }),
    );
    task(&mut p.server, "t-alone", &["PL-A-1"], json!({}));
    task(
        &mut p.server,
        "t2",
        &["PL-A-1"],
        json!({ "dependencies": ["t-urb"] }),
    );
    for id in ["t-urb", "t-epic", "t-alone"] {
        std::fs::write(p.task_file(id), "{ not json").expect("write");
    }

    let got = next(&mut p.server, json!({ "selector": "alpha" }));
    // Referred to as a dependency, and as the parent of a subtask.
    for id in ["t-urb", "t-epic"] {
        assert_eq!(listed(&got, "blocked", id)["reason"], "unreadable");
        assert!(
            warnings(&got).contains(&format!("task {id} cannot")),
            "{got}"
        );
    }
    let dependency = &listed(&got, "blocked", "t2")["dependencies"][0];
    assert_eq!(dependency["id"], "t-urb", "{got}");
    assert_eq!(dependency["status"], "unreadable", "{got}");
    // Nothing refers to the third: its directory is named as it is.
    let whole = "t-alone-task-t-alone";
    assert_eq!(listed(&got, "blocked", whole)["reason"], "unreadable");
}

/// SPEC-RMAP-003 AC5: a lease left behind by a closed session holds nothing.
#[test]
fn a_lease_left_by_a_closed_session_does_not_hold_its_task() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    let session = start(&mut p.server, json!({}));
    set(&mut p.server, "t1", "in_progress");
    close(&mut p.server, &session);

    // Closing releases the claims, so the leftover is written afterwards.
    p.edit_task("t1", |t| t["lock"] = lease("s-somebody", LATER));
    let got = next(&mut p.server, json!({ "selector": "alpha" }));
    assert_eq!(listed(&got, "waiting", "t1")["reason"], "leased");

    p.edit_task("t1", |t| t["lock"] = lease(&session, LATER));
    let got = next(&mut p.server, json!({ "selector": "alpha" }));
    assert_eq!(resume(&got), ["t1"], "{got}");
}

/// SPEC-RMAP-008 AC10.
#[test]
fn a_blocked_task_names_its_open_review_item() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    set(&mut p.server, "t1", "blocked");
    p.server.ok(
        "handoff_review_add",
        json!({ "title": "Which one", "category": "design", "body": "?", "task_id": "t1" }),
    );
    let got = next(&mut p.server, json!({}));
    let t1 = listed(&got, "blocked", "t1");
    assert_eq!(t1["reason"], "status");
    assert_eq!(t1["review_ids"], json!(["R-001"]), "{got}");
}

/// SPEC-RMAP-008 AC12 to AC15.
#[test]
fn an_approval_limits_the_work_to_what_it_covers() {
    let (mut p, _) = Project::approved(|server| {
        for i in 6..=8 {
            task(server, &format!("t{i}"), &["PL-A-2"], json!({}));
        }
    });
    // Found after the approval and to be asked about: not covered.
    for i in 1..=5 {
        task(
            &mut p.server,
            &format!("t{i}"),
            &["PL-A-1"],
            json!({ "labels": ["found-during-loop"] }),
        );
    }
    let got = next(
        &mut p.server,
        json!({ "overrides": { "found_improvements": "first" } }),
    );
    assert_eq!(got["approval"]["valid"], true, "{got}");
    assert_eq!(batch(&got), ["t6", "t7", "t8"]);
    assert_eq!(unapproved(&got), ["t1", "t2", "t3", "t4", "t5"]);
    assert!(got["approval"]["approved_at"].is_string());

    // An improvement left in progress is not resumed.
    set(&mut p.server, "t1", "in_progress");
    let got = next(&mut p.server, json!({}));
    assert!(resume(&got).is_empty(), "{got}");
    assert!(unapproved(&got).contains(&"t1"));
    // Improvements asked about run beside the plan's work.
    assert_eq!(got["tracks"]["bugs"]["queued"]["ids"][0], "t1", "{got}");

    for i in 6..=8 {
        set(&mut p.server, &format!("t{i}"), "done");
    }
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["state"], "approval_needed", "{got}");

    // A bug to merge comes before asking.
    task(
        &mut p.server,
        "t9",
        &["PL-A-1"],
        json!({ "labels": ["bug", "awaiting-merge"] }),
    );
    set(&mut p.server, "t9", "review");
    task(
        &mut p.server,
        "t10",
        &["PL-A-1"],
        json!({ "dependencies": ["t9"] }),
    );
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["state"], "merge_needed", "{got}");
    assert_eq!(got["merge_recommended"], true);
    assert_eq!(listed(&got, "waiting", "t9")["reason"], "merge");
    assert_eq!(
        listed(&got, "blocked", "t10")["dependencies"][0]["awaiting_merge"],
        true
    );

    // Asking every time sets the approval aside for this run.
    let got = next(
        &mut p.server,
        json!({ "overrides": { "approval": "per_session" } }),
    );
    assert_eq!(got["approval"]["valid"], false, "{got}");
    assert!(unapproved(&got).is_empty());
}

/// SPEC-RMAP-012 AC1, AC2, AC3, AC7, AC10: what an approval covers, through
/// `next`.
#[test]
fn an_approval_covers_splits_and_holds_while_the_terms_do() {
    let (mut p, session) = Project::approved(|server| {
        task(server, "t1", &["PL-A-1"], json!({}));
        task(
            server,
            "t2",
            &["PL-A-1"],
            json!({ "labels": ["found-during-loop", "triage"] }),
        );
    });
    // A split of an approved task is covered; work found on the way is not.
    task(&mut p.server, "t1.1", &[], json!({ "parent_id": "t1" }));
    task(
        &mut p.server,
        "t1.2",
        &[],
        json!({ "parent_id": "t1", "origin_task_id": "t1" }),
    );
    // To be asked about, filed after the approval.
    task(
        &mut p.server,
        "t3",
        &["PL-A-1"],
        json!({ "labels": ["review-followup"] }),
    );
    let got = next(&mut p.server, json!({ "limit": 20 }));
    assert_eq!(got["approval"]["valid"], true, "{got}");
    assert_eq!(batch(&got), ["t1.1"], "{got}");
    assert_eq!(unapproved(&got), ["t1.2", "t3"], "{got}");

    // The label of a task that had it at the approval does not matter.
    p.edit_task("t2", |t| t["labels"] = json!(["found-during-loop"]));
    assert!(unapproved(&next(&mut p.server, json!({}))).contains(&"t2"));

    p.server.ok(
        SAVE,
        json!({ "summary": "work", "session_status": "active", "session_id": session,
                "plan_approval_add": ["t3"] }),
    );
    let got = next(&mut p.server, json!({}));
    assert!(!unapproved(&got).contains(&"t3"), "{got}");

    // A new date alone keeps it.
    configure(&mut p.server, "alpha", json!({ "approval": "per_plan" }));
    assert_eq!(next(&mut p.server, json!({}))["approval"]["valid"], true);
    save_plan(&mut p.server, "alpha", "A", "Keep tests last.");
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["approval"]["valid"], false, "{got}");
    assert!(unapproved(&got).is_empty());
}

/// SPEC-RMAP-012 AC4, AC6, AC8, AC9.
#[test]
fn an_approval_does_not_stretch_to_other_plans_or_other_terms() {
    let (mut p, session) = Project::approved(|server| {
        save_plan(server, "beta", "B", "Small steps.");
        task(server, "t1", &["PL-A-1"], json!({}));
        task(server, "t2", &["PL-B-1"], json!({}));
    });
    let got = next(&mut p.server, json!({ "selector": "beta" }));
    assert_eq!(got["approval"]["valid"], false, "{got}");

    p.sandbox
        .append_config("[roadmap.defaults]\nfound_improvements = \"after\"\n");
    assert_eq!(next(&mut p.server, json!({}))["approval"]["valid"], false);

    // A wider scope drops the approval.
    p.server.ok(
        SAVE,
        json!({ "summary": "work", "session_status": "active", "session_id": session,
                "plan_scope": [{ "doc_id": "alpha" }, { "doc_id": "beta" }] }),
    );
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["approval"]["valid"], false);
    assert!(got["approval"].get("approved_at").is_none(), "{got}");

    // Once the scope is finished, the next session takes nothing over.
    p.server.ok(
        SAVE,
        json!({ "summary": "work", "session_status": "active", "session_id": session,
                "plan_scope": [{ "doc_id": "beta" }] }),
    );
    set(&mut p.server, "t2", "done");
    task(&mut p.server, "t3", &["PL-B-2"], json!({}));
    set(&mut p.server, "t3", "done");
    close(&mut p.server, &session);
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["resolved_by"], "only_plan", "{got}");
    assert_eq!(got["scope"][0]["slug"], "alpha");
}

/// ST-SPEC-RMAP-010-2, -3 and -4, judged by `next`.
#[test]
fn the_settings_of_each_plan_are_reported_on_the_safe_side() {
    let mut p = Project::with_config("[roadmap.defaults]\napproval = \"per_plan\"\n");
    let got = next(&mut p.server, json!({}));
    assert_eq!(
        got["settings"][0]["approval"]["value"], "per_session",
        "{got}"
    );

    save_plan(&mut p.server, "beta", "B", "Small steps.");
    configure(&mut p.server, "alpha", json!({ "track_mode": "worktree" }));
    configure(&mut p.server, "beta", json!({ "track_mode": "agents" }));
    let got = next(
        &mut p.server,
        json!({ "selector": "P0", "session_id": null }),
    );
    assert_eq!(got["ambiguous"], true);
    let session = start(
        &mut p.server,
        json!({ "plan_scope": [{ "doc_id": "alpha" }, { "doc_id": "beta" }] }),
    );
    let got = next(&mut p.server, json!({ "session_id": session }));
    assert_eq!(
        got["settings"][0]["track_mode"]["value"], "worktree",
        "{got}"
    );
    assert_eq!(got["settings"][1]["track_mode"]["value"], "agents");
    assert!(got["settings"][0]["doc_id"] != got["settings"][1]["doc_id"]);

    let file = p.sandbox.handoff().join("docs").join("_doc.alpha.md");
    let text = std::fs::read_to_string(&file).expect("plan");
    let edited = text.replacen(
        "roadmap:\n",
        "roadmap:\n  decision_mode: { value: bord }\n",
        1,
    );
    assert_ne!(edited, text);
    std::fs::write(&file, edited).expect("write");
    let got = next(&mut p.server, json!({ "selector": "alpha" }));
    assert_eq!(got["settings"][0]["decision_mode"]["value"], "ask", "{got}");
    assert!(warnings(&got).contains("decision_mode"), "{got}");
}

/// FR-RMAP-006 AC16 and AC17: the same agent in another worktree is somebody
/// else, and a bug to sort out that the plan's work needs says so.
#[test]
fn a_lease_of_another_worktree_waits_and_a_needed_bug_is_discovered() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    task(
        &mut p.server,
        "t2",
        &["PL-A-1"],
        json!({ "labels": ["bug", "triage"] }),
    );
    task(
        &mut p.server,
        "t3",
        &["PL-A-1"],
        json!({ "dependencies": ["t2"] }),
    );

    p.sandbox.write(".gitignore", "/.handoff/\n");
    p.sandbox.git(&["init", "-q", "-b", "main"]);
    p.sandbox.git(&["add", ".gitignore"]);
    p.sandbox.git(&["commit", "-q", "-m", "base"]);
    let other = p.sandbox.project.parent().expect("parent").join("wt");
    p.sandbox.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "side",
        other.to_str().expect("utf-8"),
    ]);

    let primary = p.server.project.clone();
    let mine = start(&mut p.server, json!({}));
    p.server.project = other;
    let theirs = start(&mut p.server, json!({}));
    assert_ne!(mine, theirs);
    p.server
        .ok("handoff_claim_task", json!({ "task_id": "t1" }));
    set(&mut p.server, "t1", "in_progress");
    let in_worktree = next(&mut p.server, json!({}));
    assert_eq!(resume(&in_worktree), ["t1"], "{in_worktree}");

    p.server.project = primary;
    // Bugs are run beside the plan by default; the label holds this one anyway.
    let got = next(&mut p.server, json!({}));
    let t1 = listed(&got, "waiting", "t1");
    assert_eq!(t1["reason"], "leased", "{got}");
    assert_eq!(t1["session_id"], theirs.as_str());
    assert!(resume(&got).is_empty());
    assert_eq!(listed(&got, "discovered", "t2")["blocks"], json!(["t3"]));
    assert_eq!(listed(&got, "blocked", "t3")["reason"], "dependency");
}

/// A plan with one item per parallel lane.
const LANES_BODY: &str = "# Lanes\n\n## PL-L-1 Lane A\n\n- order: 1\n\n\
                          ## PL-L-2 Lane B\n\n- order: 2\n\n## PL-L-3 Lane C\n\n- order: 3\n";

const LANES: [&str; 3] = ["PL-L-1", "PL-L-2", "PL-L-3"];

fn save_lanes(server: &mut Server) {
    server.ok(
        "handoff_doc_save",
        json!({ "slug": "lanes", "title": "Lanes", "doc_type": "plan",
                "layer": "requirement", "body": LANES_BODY }),
    );
}

/// The entry `next` offers first: of `main`, else of the bugs track.
fn first_offered(response: &Value) -> Option<&Value> {
    ["main", "bugs"].iter().find_map(|track| {
        ["resume", "batch"]
            .iter()
            .find_map(|list| response["tracks"][track][list].get(0))
    })
}

/// Every head of `all` is what `next` answers for its item alone.
fn assert_heads_match_each_item(server: &mut Server, all: &Value) {
    for head in all["item_heads"].as_array().expect("item_heads") {
        let item = head["item"].as_str().expect("item");
        let alone = next(server, json!({ "selector": item }));
        let offered = first_offered(&alone);
        assert_eq!(
            head.get("task_id"),
            offered.map(|e| &e["id"]),
            "{item}: {all} {alone}"
        );
        assert_eq!(
            head.get("task_title"),
            offered.map(|e| &e["title"]),
            "{item}"
        );
        assert_eq!(head["state"], alone["state"], "{item}: {alone}");
        assert_eq!(head["remaining"], alone["remaining"]["total"], "{item}");
        assert!(alone.get("item_heads").is_none(), "one item: {alone}");
    }
}

fn head_tasks(response: &Value) -> Vec<(&str, &str)> {
    response["item_heads"]
        .as_array()
        .unwrap_or_else(|| panic!("no item_heads: {response}"))
        .iter()
        .map(|h| {
            (
                h["item"].as_str().expect("item"),
                h["task_id"].as_str().unwrap_or("-"),
            )
        })
        .collect()
}

/// SPEC-RMAP-008 AC16: asked only to go on, with one item per lane, the next
/// work of every lane is named, though the batch holds one lane alone.
#[test]
fn every_lane_of_a_plan_names_its_next_work() {
    let sandbox = Sandbox::ungated("");
    let mut server = sandbox.server();
    save_lanes(&mut server);
    task(&mut server, "a1", &[LANES[0]], json!({ "order": 1 }));
    task(&mut server, "a2", &[LANES[0]], json!({ "order": 2 }));
    task(&mut server, "b1", &[LANES[1]], json!({ "order": 2 }));
    task(&mut server, "b2", &[LANES[1]], json!({ "order": 1 }));
    task(&mut server, "c1", &[LANES[2]], json!({ "labels": ["bug"] }));
    start(
        &mut server,
        json!({ "plan_scope": [{ "doc_id": "lanes" }] }),
    );

    let all = next(&mut server, json!({}));
    assert_eq!(batch(&all), ["a1", "a2"], "{all}");
    assert_eq!(queued(&all), ["b2", "b1"], "{all}");
    assert_eq!(
        head_tasks(&all),
        [(LANES[0], "a1"), (LANES[1], "b2"), (LANES[2], "c1")],
        "{all}"
    );
    assert_eq!(all["item_heads"][1]["title"], "Lane B");
    assert_eq!(all["item_heads"][1]["doc_id"], all["scope"][0]["doc_id"]);
    assert!(all.get("item_heads_total").is_none(), "{all}");
    assert_heads_match_each_item(&mut server, &all);

    // A lane that cannot go on says why instead of naming a task.
    set(&mut server, "c1", "blocked");
    let all = next(&mut server, json!({}));
    assert!(all["item_heads"][2].get("task_id").is_none(), "{all}");
    assert_eq!(all["item_heads"][2]["state"], "blocked", "{all}");
    assert_heads_match_each_item(&mut server, &all);

    // With one lane left open there is nothing a batch would hide.
    for id in ["a1", "a2", "b1", "b2"] {
        set(&mut server, id, "done");
    }
    let all = next(&mut server, json!({}));
    assert!(all.get("item_heads").is_none(), "{all}");
}

/// SPEC-RMAP-008: the head of an item is judged with the approval that holds
/// for that item alone, also beside a plan that is asked about every time.
#[test]
fn the_head_of_an_item_keeps_to_the_approval_of_its_plan() {
    let sandbox = Sandbox::ungated("");
    let mut server = sandbox.server();
    save_lanes(&mut server);
    save_plan(&mut server, "beta", "B", "Small steps.");
    configure(&mut server, "lanes", json!({ "approval": "per_plan" }));
    task(&mut server, "a1", &[LANES[0]], json!({}));
    task(&mut server, "b1", &[LANES[1]], json!({}));
    task(&mut server, "x1", &["PL-B-1"], json!({}));
    start(
        &mut server,
        json!({ "plan_scope": [{ "doc_id": "lanes" }, { "doc_id": "beta" }],
                "plan_approval": "record" }),
    );
    // Asked about and found after the approval: not covered.
    task(
        &mut server,
        "a2",
        &[LANES[0]],
        json!({ "labels": ["found-during-loop", "mainline"], "origin_task_id": "a1",
                "order": 1 }),
    );
    task(
        &mut server,
        "c1",
        &[LANES[2]],
        json!({ "labels": ["review-followup"] }),
    );

    let all = next(&mut server, json!({}));
    let heads = head_tasks(&all);
    assert_eq!(heads[0], (LANES[0], "a1"), "{all}");
    assert_eq!(heads[2], (LANES[2], "-"), "{all}");
    assert_eq!(all["item_heads"][2]["state"], "approval_needed", "{all}");
    assert_heads_match_each_item(&mut server, &all);
}

/// SPEC-PLN-003: tasks made when an item is started are within the approval of
/// its plan, although some of its work had tasks when it was approved.
#[test]
fn an_approval_covers_the_tasks_made_for_missing_requirements() {
    let (mut p, _) = Project::approved(|server| {
        server.ok(
            "handoff_doc_save",
            json!({ "slug": "reqs", "title": "R", "layer": "requirement",
                    "body": "# R\n\n## FR-001 A\n\na\n\n## FR-002 B\n\nb\n" }),
        );
        server.ok(
            "handoff_trace_update",
            json!({ "ops": [{ "op": "upsert_item", "doc": "alpha", "id": "PL-A-1",
                              "attrs": { "covers": "FR-001, FR-002" } }] }),
        );
        task(
            server,
            "t1",
            &["PL-A-1"],
            json!({ "requirement_ids": ["FR-001"] }),
        );
    });
    task(
        &mut p.server,
        "t2",
        &["PL-A-1"],
        json!({ "requirement_ids": ["FR-002"] }),
    );
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["approval"]["valid"], true, "{got}");
    assert_eq!(batch(&got), ["t1", "t2"], "{got}");
    assert!(unapproved(&got).is_empty(), "{got}");
}
