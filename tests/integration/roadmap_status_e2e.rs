//! Real-binary E2E for `handoff_roadmap(action: "status")` / `roadmap status`
//! (FR-RMAP-007, SPEC-RMAP-009): the progress of each plan item and plan, the
//! sessions that worked on it, the tasks missing from the roadmap, and the
//! Markdown rendering of the same numbers.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot, CliOutput, Sandbox, Server};

const TOOL: &str = "handoff_roadmap";
const SAVE: &str = "handoff_save_context";

/// A plan of the items `(id, title, attribute lines)`, in this order.
fn body(items: &[(&str, &str, &str)]) -> String {
    let mut text = "# Plan\n".to_string();
    for (order, (id, title, attributes)) in items.iter().enumerate() {
        text.push_str(&format!(
            "\n## {id} {title}\n\n- order: {}\n{attributes}\nBody.\n",
            order + 1
        ));
    }
    text
}

fn save_plan(server: &mut Server, slug: &str, title: &str, items: &[(&str, &str, &str)]) {
    server.ok(
        "handoff_doc_save",
        json!({ "slug": slug, "title": title, "doc_type": "plan", "layer": "requirement",
                "body": body(items) }),
    );
}

fn task(server: &mut Server, id: &str, items: &[&str], extra: Value) {
    // A done leaf task needs an estimate: one hour unless a test says more.
    let mut args = json!({ "task": { "id": id, "title": format!("Task {id}"),
                                     "plan_items": items,
                                     "schedule": { "estimate_hours": 1 } } });
    for (key, value) in extra.as_object().expect("object") {
        match key.as_str() {
            "parent_id" => args["parent_id"] = value.clone(),
            field => args["task"][field] = value.clone(),
        }
    }
    server.ok("handoff_update_task", args);
}

fn set(server: &mut Server, id: &str, status: &str) {
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": id, "status": status } }),
    );
}

fn status(server: &mut Server, mut args: Value) -> Value {
    args["action"] = json!("status");
    server.call(TOOL, args)
}

fn next(server: &mut Server, mut args: Value) -> Value {
    args["action"] = json!("next");
    server.call(TOOL, args)
}

fn refused(server: &mut Server, mut args: Value) -> String {
    args["action"] = json!("status");
    server.err(TOOL, args)
}

fn start(server: &mut Server, summary: &str, extra: Value) -> String {
    let mut args = json!({ "summary": summary, "session_status": "active" });
    for (key, value) in extra.as_object().expect("object") {
        args[key.as_str()] = value.clone();
    }
    let text = server.ok(SAVE, args);
    text.lines()
        .find_map(|l| l.strip_prefix("Session ID: "))
        .unwrap_or_else(|| panic!("no session id in: {text}"))
        .to_string()
}

fn close(server: &mut Server, id: &str, summary: &str) {
    server.ok(SAVE, json!({ "summary": summary, "close_session_id": id }));
}

fn plan<'a>(response: &'a Value, slug: &str) -> &'a Value {
    response["plans"]
        .as_array()
        .unwrap_or_else(|| panic!("no plans: {response}"))
        .iter()
        .find(|p| p["slug"] == json!(slug))
        .unwrap_or_else(|| panic!("no plan {slug}: {response}"))
}

fn slugs(response: &Value) -> Vec<&str> {
    response["plans"]
        .as_array()
        .expect("plans")
        .iter()
        .map(|p| p["slug"].as_str().expect("slug"))
        .collect()
}

fn item<'a>(plan: &'a Value, id: &str) -> &'a Value {
    plan["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|i| i["id"] == json!(id))
        .unwrap_or_else(|| panic!("no item {id}: {plan}"))
}

fn counts(done: u32, in_progress: u32, review: u32, user: u32, todo: u32, blocked: u32) -> Value {
    json!({ "done": done, "in_progress": in_progress, "review": review, "user_action": user,
            "todo": todo, "blocked": blocked })
}

/// A project with automatic placement off, so that a task is where a test
/// puts it, and the plan `alpha` (`PL-A-1`, `PL-A-2`).
struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn new() -> Self {
        let mut project = Self::empty();
        save_plan(
            &mut project.server,
            "alpha",
            "Plan Alpha",
            &[("PL-A-1", "Prepare", ""), ("PL-A-2", "Build", "")],
        );
        project
    }

    fn empty() -> Self {
        let sandbox = Sandbox::initialized("[roadmap]\nauto_place = \"off\"\n");
        let server = sandbox.server();
        Self { sandbox, server }
    }

    fn cli(&self, args: &[&str]) -> CliOutput {
        let mut all = vec!["roadmap", "status"];
        all.extend_from_slice(args);
        self.sandbox.cli(&all)
    }

    fn markdown(&self, args: &[&str]) -> String {
        let mut all = vec!["--format", "markdown"];
        all.extend_from_slice(args);
        let out = self.cli(&all);
        assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
        out.stdout
    }
}

#[test]
fn counts_follow_the_tasks_without_anyone_editing_the_document() {
    let mut p = Project::new();
    for id in ["t1", "t2", "t3", "t4", "t5", "t6", "t7"] {
        task(&mut p.server, id, &["PL-A-1"], json!({}));
    }
    let before = status(&mut p.server, json!({}));
    let alpha = plan(&before, "alpha");
    assert_eq!(alpha["state"], "active");
    assert_eq!(item(alpha, "PL-A-1")["counts"], counts(0, 0, 0, 0, 7, 0));

    set(&mut p.server, "t1", "done");
    set(&mut p.server, "t2", "in_progress");
    set(&mut p.server, "t3", "review");
    set(&mut p.server, "t4", "blocked");
    set(&mut p.server, "t6", "skipped");
    server_labels(&mut p.server, "t5", &["user-action"]);
    server_labels(&mut p.server, "t1", &["user-action"]);

    let got = status(&mut p.server, json!({}));
    let alpha = plan(&got, "alpha");
    // done stays done with user-action; skipped is not counted.
    let first = item(alpha, "PL-A-1");
    assert_eq!(first["counts"], counts(1, 1, 1, 1, 1, 1), "{first}");
    assert_eq!(first["title"], "Prepare");
    assert_eq!(first["order"], 1);
    assert_eq!(first["milestone"], Value::Null);
    assert_eq!(first["open"], true);
    assert_eq!(first["complete"], false);
    // PL-A-2 has no task and is not done by its stage.
    assert_eq!(item(alpha, "PL-A-2")["counts"], counts(0, 0, 0, 0, 0, 0));
    assert_eq!(alpha["item_progress"], json!({ "total": 2, "complete": 0 }));
}

fn server_labels(server: &mut Server, id: &str, labels: &[&str]) {
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": id, "labels": labels } }),
    );
}

#[test]
fn a_task_of_two_items_is_one_task_of_the_plan() {
    let mut p = Project::new();
    task(
        &mut p.server,
        "t1",
        &["PL-A-1", "PL-A-2"],
        json!({ "schedule": { "estimate_hours": 4 } }),
    );
    task(
        &mut p.server,
        "t2",
        &["PL-A-2"],
        json!({ "schedule": { "estimate_hours": 1.5 } }),
    );
    p.server
        .ok("handoff_log_time", json!({ "task_id": "t1", "hours": 2.5 }));
    set(&mut p.server, "t1", "done");

    let got = status(&mut p.server, json!({}));
    let alpha = plan(&got, "alpha");
    assert_eq!(item(alpha, "PL-A-1")["counts"], counts(1, 0, 0, 0, 0, 0));
    assert_eq!(item(alpha, "PL-A-2")["counts"], counts(1, 0, 0, 0, 1, 0));
    assert_eq!(item(alpha, "PL-A-1")["complete"], true);
    assert_eq!(
        alpha["task_progress"]["mainline"],
        json!({ "done": 1, "total": 2 })
    );
    assert_eq!(alpha["item_progress"], json!({ "total": 2, "complete": 1 }));
    assert_eq!(alpha["hours"], json!({ "estimate": 5.5, "actual": 2.5 }));
}

#[test]
fn found_issues_are_counted_apart_from_the_work_of_the_plan() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    task(
        &mut p.server,
        "t2",
        &["PL-A-1"],
        json!({ "labels": ["rework"] }),
    );
    set(&mut p.server, "t1", "done");
    let before = status(&mut p.server, json!({}));
    assert_eq!(
        plan(&before, "alpha")["task_progress"],
        json!({ "mainline": { "done": 1, "total": 2 }, "bug": { "done": 0, "total": 0 },
                "improvement": { "done": 0, "total": 0 } })
    );

    task(
        &mut p.server,
        "t3",
        &["PL-A-1"],
        json!({ "labels": ["bug"] }),
    );
    task(
        &mut p.server,
        "t4",
        &["PL-A-2"],
        json!({ "labels": ["bug"] }),
    );
    task(
        &mut p.server,
        "t5",
        &["PL-A-2"],
        json!({ "labels": ["review-followup"] }),
    );
    set(&mut p.server, "t4", "done");
    let got = status(&mut p.server, json!({}));
    assert_eq!(
        plan(&got, "alpha")["task_progress"],
        json!({ "mainline": { "done": 1, "total": 2 }, "bug": { "done": 1, "total": 2 },
                "improvement": { "done": 0, "total": 1 } })
    );
}

#[test]
fn the_sessions_that_had_the_plan_in_scope_are_listed_newest_first() {
    let mut p = Project::new();
    save_plan(
        &mut p.server,
        "beta",
        "Plan Beta",
        &[("PL-B-1", "Other", "")],
    );
    for id in ["t1", "t2", "t3"] {
        task(&mut p.server, id, &["PL-A-1"], json!({}));
    }
    task(&mut p.server, "t9", &["PL-B-1"], json!({}));
    let alpha = json!([{ "doc_id": "alpha", "items": ["PL-A-1"] }]);

    let first = start(
        &mut p.server,
        "first",
        json!({ "plan_scope": alpha, "track": "main" }),
    );
    set(&mut p.server, "t1", "done");
    close(&mut p.server, &first, "first closed");
    let other = start(
        &mut p.server,
        "other plan",
        json!({ "plan_scope": [{ "doc_id": "beta" }] }),
    );
    close(&mut p.server, &other, "other closed");
    let second = start(&mut p.server, "second", json!({ "plan_scope": alpha }));
    set(&mut p.server, "t2", "done");
    set(&mut p.server, "t3", "in_progress");
    close(&mut p.server, &second, "second closed");
    let third = start(
        &mut p.server,
        "third",
        json!({ "plan_scope": [{ "doc_id": "alpha" }], "track": "bugs" }),
    );
    set(&mut p.server, "t3", "done");

    let got = status(&mut p.server, json!({ "all": true }));
    let sessions = plan(&got, "alpha")["sessions"]
        .as_array()
        .expect("sessions")
        .clone();
    let ids: Vec<&str> = sessions.iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [&third, &second, &first], "{got}");
    // A session that has not ended has no end date.
    assert_eq!(sessions[0]["ended_at"], Value::Null);
    assert_eq!(sessions[0]["summary"], "third");
    assert_eq!(sessions[0]["track"], "bugs");
    assert_eq!(sessions[0]["done_task_ids"], json!(["t3"]));
    assert!(sessions[1]["ended_at"].is_string());
    assert_eq!(sessions[1]["summary"], "second closed");
    assert_eq!(sessions[1]["track"], Value::Null);
    assert_eq!(sessions[1]["done_task_ids"], json!(["t2"]));
    assert_eq!(sessions[2]["track"], "main");
    assert_eq!(sessions[2]["done_task_ids"], json!(["t1"]));
    let of_beta = &plan(&got, "beta")["sessions"];
    assert_eq!(of_beta.as_array().expect("sessions").len(), 1);
    assert_eq!(of_beta[0]["id"], json!(other));
}

#[test]
fn only_the_ten_newest_sessions_of_a_plan_are_listed() {
    let mut p = Project::new();
    let mut ids = Vec::new();
    for n in 0..12 {
        let id = start(
            &mut p.server,
            &format!("session {n}"),
            json!({ "plan_scope": [{ "doc_id": "alpha" }] }),
        );
        close(&mut p.server, &id, &format!("closed {n}"));
        ids.push(id);
    }
    let got = status(&mut p.server, json!({}));
    let listed: Vec<&str> = plan(&got, "alpha")["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    let newest: Vec<&str> = ids.iter().rev().take(10).map(String::as_str).collect();
    assert_eq!(listed, newest);
}

/// Two active plans, a completed one, one whose milestone is released, and two
/// tasks on none of them.
fn four_plans() -> Project {
    let mut p = Project::new();
    p.server
        .ok("handoff_add_milestone", json!({ "name": "v0" }));
    p.server.ok(
        "handoff_update_milestone",
        json!({ "name": "v0", "status": "released" }),
    );
    save_plan(
        &mut p.server,
        "beta",
        "Plan Beta",
        &[("PL-B-1", "Other", "")],
    );
    save_plan(
        &mut p.server,
        "gamma",
        "Plan Gamma",
        &[("PL-C-1", "Done", "")],
    );
    save_plan(
        &mut p.server,
        "delta",
        "Plan Delta",
        &[("PL-D-1", "Shipped", "- milestone: v0\n")],
    );
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    task(&mut p.server, "t2", &["PL-B-1"], json!({}));
    task(&mut p.server, "t3", &["PL-C-1"], json!({}));
    set(&mut p.server, "t3", "done");
    task(&mut p.server, "t4", &["PL-D-1"], json!({}));
    task(&mut p.server, "t5", &[], json!({}));
    p
}

#[test]
fn all_lists_every_plan_with_its_state_and_the_missing_tasks_once() {
    let mut p = four_plans();

    let got = status(&mut p.server, json!({ "all": true }));
    assert_eq!(slugs(&got), ["alpha", "beta", "delta", "gamma"], "{got}");
    assert_eq!(plan(&got, "alpha")["state"], "active");
    assert_eq!(plan(&got, "beta")["state"], "active");
    assert_eq!(plan(&got, "gamma")["state"], "complete");
    assert_eq!(plan(&got, "delta")["state"], "closed");
    assert_eq!(item(plan(&got, "delta"), "PL-D-1")["open"], false);
    assert_eq!(item(plan(&got, "delta"), "PL-D-1")["milestone"], "v0");
    assert_eq!(
        got["off_roadmap"],
        json!({ "count": 2, "task_ids": ["t4", "t5"] })
    );
    assert!(plan(&got, "alpha").get("off_roadmap").is_none());

    // Without all and without a session, two active plans are a question.
    let ambiguous = status(&mut p.server, json!({}));
    assert_eq!(ambiguous["ambiguous"], true, "{ambiguous}");
    assert!(ambiguous.get("plans").is_none());
    let out = p.cli(&[]);
    assert_eq!(out.code, 3, "{}", out.stdout);
    assert_eq!(out.json(), ambiguous);
    let out = p.cli(&["--format", "markdown"]);
    assert_eq!(out.code, 3, "{}", out.stdout);
    assert!(
        out.stdout.contains("| alpha | Plan Alpha |"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("| beta | Plan Beta |"),
        "{}",
        out.stdout
    );
    assert_eq!(p.cli(&["--all"]).code, 0);
}

#[test]
fn a_selector_limits_the_answer_to_its_scope() {
    let mut p = four_plans();

    let got = status(&mut p.server, json!({ "selector": "PL-A-2" }));
    assert_eq!(slugs(&got), ["alpha"]);
    let alpha = plan(&got, "alpha");
    assert_eq!(alpha["items"].as_array().expect("items").len(), 1);
    assert_eq!(alpha["item_progress"], json!({ "total": 1, "complete": 0 }));
    assert_eq!(
        alpha["task_progress"]["mainline"],
        json!({ "done": 0, "total": 0 })
    );
    assert_eq!(got["off_roadmap"]["count"], 2, "{got}");

    // A whole completed plan can be asked for.
    let got = status(&mut p.server, json!({ "selector": "gamma" }));
    assert_eq!(slugs(&got), ["gamma"]);
    assert_eq!(plan(&got, "gamma")["state"], "complete");

    let error = refused(&mut p.server, json!({ "selector": "nothing" }));
    assert!(error.contains("nothing is named 'nothing'"), "{error}");
}

#[test]
fn all_and_selector_together_are_refused() {
    let mut p = Project::new();
    let error = refused(&mut p.server, json!({ "all": true, "selector": "alpha" }));
    assert!(error.contains("'all' and 'selector'"), "{error}");
    let out = p.cli(&["--all", "--selector", "alpha"]);
    assert_eq!(out.code, 1);
    assert!(
        out.stdout.contains("'all' and 'selector'"),
        "{}",
        out.stdout
    );
}

#[test]
fn a_project_without_a_plan_answers_no_plan() {
    let mut p = Project::empty();
    task(&mut p.server, "t1", &[], json!({}));
    for args in [json!({}), json!({ "all": true })] {
        let got = status(&mut p.server, args);
        assert_eq!(got["plans"], json!([]));
        assert_eq!(got["off_roadmap"], json!({ "count": 0, "task_ids": [] }));
    }
    assert_eq!(status(&mut p.server, json!({}))["state"], "no_plan");
    let text = p.markdown(&["--all"]);
    assert!(text.contains("No plan to report on"), "{text}");
}

#[test]
fn a_new_child_of_a_done_parent_leaves_its_item_unfinished() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    set(&mut p.server, "t1", "done");
    let before = status(&mut p.server, json!({}));
    assert_eq!(item(plan(&before, "alpha"), "PL-A-1")["complete"], true);

    task(&mut p.server, "t1.1", &[], json!({ "parent_id": "t1" }));
    let got = status(&mut p.server, json!({}));
    let first = item(plan(&got, "alpha"), "PL-A-1");
    assert_eq!(first["complete"], false, "{got}");
    assert_eq!(first["counts"], counts(0, 0, 0, 0, 1, 0));
    let work = next(&mut p.server, json!({ "selector": "PL-A-1" }));
    assert_eq!(work["state"], "ready", "{work}");
    assert_eq!(work["tracks"]["main"]["batch"][0]["id"], "t1.1");
}

#[test]
fn the_cli_gives_the_same_json_and_markdown_shows_the_same_numbers() {
    let mut p = Project::new();
    for id in ["t1", "t2", "t3"] {
        task(
            &mut p.server,
            id,
            &["PL-A-1"],
            json!({ "schedule": { "estimate_hours": 3 } }),
        );
    }
    task(
        &mut p.server,
        "t4",
        &["PL-A-2"],
        json!({ "labels": ["bug"] }),
    );
    task(&mut p.server, "t5", &[], json!({}));
    let session = start(
        &mut p.server,
        "a | b\nc",
        json!({ "plan_scope": [{ "doc_id": "alpha" }] }),
    );
    set(&mut p.server, "t1", "done");
    set(&mut p.server, "t2", "review");

    for (args, cli) in [
        (json!({}), vec![]),
        (json!({ "all": true }), vec!["--all"]),
        (json!({ "all": true }), vec!["--all", "--format", "json"]),
        (
            json!({ "selector": "PL-A-1" }),
            vec!["--selector", "PL-A-1"],
        ),
        (
            json!({ "session_id": session }),
            vec!["--session-id", &session],
        ),
    ] {
        let mcp = status(&mut p.server, args.clone());
        let out = p.cli(&cli);
        assert_eq!(out.code, 0, "{args}: {}{}", out.stdout, out.stderr);
        assert_eq!(out.json(), mcp, "{args}");
    }

    let text = p.markdown(&["--all"]);
    for line in [
        "## Plan Alpha (alpha): active",
        "Items: 0 of 2 complete",
        "Tasks: mainline 1/3, bug 0/1, improvement 0/0",
        "Hours: estimate 10, actual 0",
        "| PL-A-1 | Prepare |  | no | 1 | 0 | 1 | 0 | 1 | 0 |",
        "| PL-A-2 | Build |  | no | 0 | 0 | 0 | 0 | 1 | 0 |",
        "1 unfinished task(s): t5",
        "a \\| b c",
    ] {
        assert!(text.contains(line), "missing {line:?} in:\n{text}");
    }
    assert!(text.contains(&session), "{text}");
}

#[test]
fn a_bad_format_is_refused() {
    let p = Project::new();
    let out = p.cli(&["--format", "xml"]);
    assert_eq!(out.code, 1);
    assert!(out.stdout.contains("--format"), "{}", out.stdout);
    let out = p.sandbox.cli(&["roadmap", "next", "--format", "markdown"]);
    assert_eq!(out.code, 1, "{}", out.stdout);
}

#[test]
fn status_writes_nothing_and_names_what_it_cannot_read() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    task(&mut p.server, "t2", &["PL-A-1"], json!({}));
    set(&mut p.server, "t1", "done");
    let tasks = p.sandbox.handoff().join("tasks");
    let dir = std::fs::read_dir(&tasks)
        .expect("tasks")
        .map(|e| e.expect("entry").path())
        .find(|d| d.file_name().unwrap().to_string_lossy().starts_with("t2-"))
        .expect("t2");
    for entry in std::fs::read_dir(&dir).expect("t2 dir") {
        std::fs::write(entry.expect("entry").path(), "not json").expect("break");
    }
    let before = snapshot(&p.sandbox.handoff());

    let got = status(&mut p.server, json!({}));
    let warnings = got["warnings"].to_string();
    assert!(warnings.contains("task t2 cannot be read"), "{got}");
    assert_eq!(got["off_roadmap"]["count"], 0, "{got}");
    assert_eq!(p.cli(&["--format", "markdown"]).code, 0);
    assert_eq!(snapshot(&p.sandbox.handoff()), before);
}
