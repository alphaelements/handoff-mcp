//! Real-binary E2E for the detection of tasks missing from the roadmap
//! (FR-RMAP-004, SPEC-RMAP-006): the lint rule `task_off_roadmap`,
//! `roadmap_health` of `load_context`, the warning when a session is closed,
//! and what the document and task tools say when tasks drop off the plan.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

const LINT: &str = "handoff_trace_lint";
const LOAD: &str = "handoff_load_context";
const SAVE: &str = "handoff_save_context";
const UPDATE: &str = "handoff_update_task";
const DOC_SAVE: &str = "handoff_doc_save";
const RULE: &str = "task_off_roadmap";
const IN_SESSION: &str = "Warning [ROADMAP_UNPLACED_IN_SESSION]";
const DETACHED: &str = "Warning [ROADMAP_DETACHED]";

/// Items of milestones `old` (released) are closed, all others open.
const CONFIG: &str = "[milestones.old]\nstatus = \"released\"\n";

const ITEM_1: &str = "## PL-A-1 Prepare\n\n- order: 1\n\nBody one.\n\n";
const ITEM_2: &str = "## PL-A-2 Build\n\n- order: 2\n\nBody two.\n\n";
const CLOSED_ITEM: &str = "## PL-A-3 Shipped\n\n- order: 3\n- milestone: old\n\nBody three.\n";

fn body(items: &[&str]) -> String {
    format!("# Plan\n\n{}", items.concat())
}

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    /// No plan, one requirement `FR-001`.
    fn without_plan(config: &str) -> Self {
        let sandbox = Sandbox::initialized(config);
        let mut server = sandbox.server();
        server.ok(
            DOC_SAVE,
            json!({ "slug": "req", "title": "Req", "doc_type": "spec", "layer": "requirement",
                    "body": "# Req\n\n## FR-001 Feature\n\nIt works.\n" }),
        );
        Self { sandbox, server }
    }

    /// The plan `alpha`: two open items and a closed one.
    fn new() -> Self {
        let mut p = Self::without_plan(CONFIG);
        p.plan("alpha", &body(&[ITEM_1, ITEM_2, CLOSED_ITEM]));
        p
    }

    fn doc_id(&mut self, slug: &str) -> String {
        let doc = self.server.call(
            "handoff_doc_get",
            json!({ "doc_id": slug, "format": "meta" }),
        );
        let id = doc["doc_id"].as_str().or(doc["id"].as_str());
        id.unwrap_or_else(|| panic!("no id in {doc}")).to_string()
    }

    /// Creates the plan document `slug`.
    fn plan(&mut self, slug: &str, body: &str) -> Value {
        self.server.call(
            DOC_SAVE,
            json!({ "slug": slug, "title": slug, "doc_type": "plan", "layer": "requirement",
                    "body": body }),
        )
    }

    /// Rewrites the plan document `slug`.
    fn resave(&mut self, slug: &str, body: &str) -> Value {
        let id = self.doc_id(slug);
        self.server
            .call(DOC_SAVE, json!({ "doc_id": id, "body": body }))
    }

    fn task(&mut self, id: &str, extra: Value) -> String {
        let mut args = json!({ "task": { "id": id, "title": format!("Task {id}") } });
        for (key, value) in extra.as_object().expect("object") {
            match key.as_str() {
                "parent_id" => args["parent_id"] = value.clone(),
                field => args["task"][field] = value.clone(),
            }
        }
        self.server.ok(UPDATE, args)
    }

    fn on(&mut self, id: &str, item: &str) -> String {
        self.task(id, json!({ "plan_items": [item] }))
    }

    fn update(&mut self, task: Value) -> String {
        self.server.ok(UPDATE, json!({ "task": task }))
    }

    fn move_to(&mut self, id: &str, parent: &str) -> String {
        self.server
            .ok(UPDATE, json!({ "task": { "id": id }, "move_to": parent }))
    }

    fn findings(&mut self) -> Vec<Value> {
        let got = self.server.call(LINT, json!({ "rules": [RULE] }));
        got["findings"].as_array().expect("findings").clone()
    }

    /// `(task id, reason)` of every finding.
    fn off(&mut self) -> Vec<(String, String)> {
        let text = |v: &Value| v.as_str().expect("text").to_string();
        self.findings()
            .iter()
            .map(|f| (text(&f["task_id"]), text(&f["reason"])))
            .collect()
    }

    fn load(&mut self) -> Value {
        self.server.call(LOAD, json!({}))
    }
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

/// The `roadmap_detached` of a document tool's answer.
fn detached(response: &Value) -> Option<Vec<&str>> {
    response.get("roadmap_detached").map(ids_of)
}

fn ids_of(list: &Value) -> Vec<&str> {
    list.as_array()
        .expect("list")
        .iter()
        .map(|v| v.as_str().expect("id"))
        .collect()
}

/// The line of a text answer that starts with `code`.
fn line<'a>(text: &'a str, code: &str) -> Option<&'a str> {
    text.lines().find(|l| l.starts_with(code))
}

fn session_id(text: &str) -> String {
    text.lines()
        .find_map(|l| l.strip_prefix("Session ID: "))
        .unwrap_or_else(|| panic!("no session id in: {text}"))
        .to_string()
}

/// An active session of an agent of its own.
fn start(server: &mut Server) -> String {
    server.ok(LOAD, json!({}));
    session_id(&server.ok(
        SAVE,
        json!({ "summary": "work", "session_status": "active" }),
    ))
}

fn close(server: &mut Server, id: &str) -> String {
    server.ok(SAVE, json!({ "summary": "done", "close_session_id": id }))
}

// ---- lint ----

#[test]
fn lint_reports_each_missing_task_with_why_and_what_to_do() {
    let mut p = Project::new();
    p.plan("beta", "# Beta\n\n## PL-B-1 Extra\n\n- order: 1\n\nBody.\n");
    p.task("t1", json!({ "requirement_ids": ["FR-001"] }));
    p.on("t2", "PL-A-3");
    p.on("t3", "PL-B-1");
    p.on("t4", "PL-A-1");
    // Kept off the plan on purpose, or only running a test.
    p.task("t5", json!({ "labels": ["no-roadmap"] }));
    p.task(
        "t6",
        json!({ "requirement_ids": ["FR-001"], "requirement_roles": { "FR-001": "executes" } }),
    );
    // The parent has no link of its own, its child does.
    p.task("t7", json!({}));
    p.task(
        "t7.1",
        json!({ "parent_id": "t7", "plan_items": ["PL-A-2"] }),
    );
    let beta = p.doc_id("beta");
    p.server.ok("handoff_doc_delete", json!({ "doc_id": beta }));

    assert_eq!(
        p.off(),
        pairs(&[
            ("t1", "unlinked"),
            ("t2", "closed_item"),
            ("t3", "dangling"),
        ])
    );
    let findings = p.findings();
    for f in &findings {
        assert_eq!(f["rule"], RULE);
        assert_eq!(f["severity"], "warning");
        let id = f["task_id"].as_str().expect("task_id");
        assert_eq!(f["task"], id);
        assert_eq!(f["title"], format!("Task {id}"));
        assert!(f["message"].as_str().expect("message").contains(id), "{f}");
        let action = f["suggested_action"].as_str().expect("action");
        assert!(action.contains("plan_items"), "{f}");
    }
}

#[test]
fn the_severity_of_the_rule_is_set_in_the_config() {
    for (severity, expected) in [("error", Some("error")), ("off", None)] {
        let mut p = Project::new();
        p.sandbox
            .append_config(&format!("[trace.lint.rules]\n{RULE} = \"{severity}\"\n"));
        p.task("t1", json!({}));
        let findings = p.findings();
        let got: Vec<&Value> = findings.iter().map(|f| &f["severity"]).collect();
        let expected: Vec<Value> = expected.into_iter().map(Value::from).collect();
        assert_eq!(got, expected.iter().collect::<Vec<_>>(), "{severity}");
    }
}

// ---- load_context ----

#[test]
fn load_context_counts_the_missing_tasks_and_names_five() {
    let mut p = Project::new();
    for n in [1, 2, 3, 4, 5, 6, 10, 11] {
        p.task(&format!("t{n}"), json!({}));
    }
    let health = p.load()["roadmap_health"].clone();
    assert_eq!(
        health,
        json!({ "off_roadmap_count": 8, "task_ids": ["t1", "t2", "t3", "t4", "t5"],
                "triage_count": 0 })
    );
}

#[test]
fn load_context_counts_the_tasks_waiting_to_be_sorted_out() {
    let mut p = Project::new();
    p.task("t1", json!({ "plan_items": ["PL-A-1"] }));
    assert_eq!(p.load().get("roadmap_health"), None, "nothing to tell");
    for id in ["t2", "t3"] {
        p.task(
            id,
            json!({ "plan_items": ["PL-A-1"], "labels": ["review-followup", "triage"] }),
        );
    }
    // Bugs are not asked about by default; the label still holds this one.
    p.task(
        "t4",
        json!({ "plan_items": ["PL-A-1"], "labels": ["bug", "triage"] }),
    );
    // The plan's own work is never sorted out.
    p.task(
        "t5",
        json!({ "plan_items": ["PL-A-1"], "labels": ["mainline", "triage"] }),
    );
    let health = p.load()["roadmap_health"].clone();
    assert_eq!(health["off_roadmap_count"], 0, "{health}");
    assert_eq!(health["triage_count"], 3, "{health}");
    assert_eq!(ids_of(&health["task_ids"]), Vec::<&str>::new());
}

/// NFR-RMAP-001: the two roadmap keys add at most 1 KB together. The length
/// of the plan titles is swept, so that at some lengths `roadmap_resume` alone
/// would fit in 1 KB at a more detailed listing than it does next to
/// `roadmap_health`, whatever the other bytes of the response are.
#[test]
fn roadmap_health_and_resume_share_the_size_budget() {
    let slugs = ["alpha", "bravo", "delta", "gamma"];
    let mut p = Project::without_plan(CONFIG);
    let mut scope = Vec::new();
    for (plan, slug) in slugs.iter().enumerate() {
        let items = [format!("PL-{plan}-1"), format!("PL-{plan}-2")];
        let body: String = items
            .iter()
            .enumerate()
            .map(|(n, id)| format!("## {id} Item\n\n- order: {n}\n\nB.\n\n"))
            .collect();
        p.plan(slug, &format!("# Plan\n\n{body}"));
        scope.push(json!({ "doc_id": slug, "items": items }));
    }
    for n in 1..=8 {
        p.task(&format!("t{n}"), json!({}));
    }
    p.server.ok(LOAD, json!({}));
    p.server.ok(
        SAVE,
        json!({ "summary": "work", "session_status": "active", "plan_scope": scope }),
    );
    for title_len in (1..=60).step_by(8) {
        for slug in slugs {
            let id = p.doc_id(slug);
            p.server.ok(
                DOC_SAVE,
                json!({ "doc_id": id, "title": "x".repeat(title_len) }),
            );
        }
        let loaded = p.load();
        let added: usize = ["roadmap_resume", "roadmap_health"]
            .into_iter()
            .map(|key| {
                assert!(loaded.get(key).is_some(), "{key}: {loaded}");
                format!("{:#}", json!({ key: loaded[key] })).len()
            })
            .sum();
        assert!(
            added <= 1024,
            "{added} bytes with titles of {title_len}: {loaded}"
        );
    }
}

// ---- unreadable plan documents ----

/// Makes the frontmatter of the document `slug` unparsable.
fn break_frontmatter(p: &Project, slug: &str) {
    let file = p
        .sandbox
        .handoff()
        .join("docs")
        .join(format!("_doc.{slug}.md"));
    let text = std::fs::read_to_string(&file).expect("document");
    let broken = text.replacen("---\n", "---\n: : :\n", 1);
    assert_ne!(broken, text);
    std::fs::write(&file, broken).expect("write");
}

/// The warnings of `load_context` that name unreadable plan documents.
fn unread_warnings(loaded: &Value) -> Vec<&str> {
    loaded["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|w| w.contains("could not be read"))
        .collect()
}

/// "Nothing is missing" must be told apart from "could not check".
#[test]
fn an_unreadable_plan_document_is_named_by_load_and_close() {
    // The only plan, and one plan of two.
    for second_plan in [false, true] {
        let mut p = Project::new();
        if second_plan {
            p.plan("beta", "# Plan\n\n## PL-B-1 Other\n\n- order: 1\n\nB.\n");
        }
        assert_eq!(unread_warnings(&p.load()), Vec::<&str>::new());
        let session = start(&mut p.server);
        p.task("t1", json!({}));
        break_frontmatter(&p, "alpha");

        let loaded = p.load();
        let warnings = unread_warnings(&loaded);
        assert_eq!(warnings.len(), 1, "{loaded}");
        assert!(warnings[0].contains("alpha"), "{loaded}");
        assert!(!warnings[0].contains("beta"), "{loaded}");
        assert_eq!(loaded.get("roadmap_health").is_some(), second_plan);
        // Not "the project has no plan document": it may have one.
        assert_eq!(loaded.get("migration_hint"), None, "{loaded}");

        let text = close(&mut p.server, &session);
        let warning = text
            .lines()
            .find(|l| l.contains("could not be read"))
            .unwrap_or_else(|| panic!("{text}"));
        assert!(warning.contains("alpha"), "{text}");
        assert_eq!(line(&text, IN_SESSION).is_some(), second_plan, "{text}");
    }
}

/// A broken document that cannot be a plan says nothing about the roadmap.
#[test]
fn an_unreadable_document_of_another_type_is_not_a_roadmap_warning() {
    let mut p = Project::new();
    let session = start(&mut p.server);
    break_frontmatter(&p, "req");
    let loaded = p.load();
    assert_eq!(unread_warnings(&loaded), Vec::<&str>::new(), "{loaded}");
    let text = close(&mut p.server, &session);
    assert!(!text.contains("could not be read"), "{text}");
}

// ---- save_context ----

#[test]
fn closing_a_session_names_the_missing_tasks_it_created() {
    let mut p = Project::new();
    let mine = start(&mut p.server);
    let mut other = p.sandbox.server();
    let theirs = start(&mut other);
    assert_ne!(mine, theirs);

    p.task("t1", json!({}));
    p.on("t2", "PL-A-1");
    other.ok(
        UPDATE,
        json!({ "task": { "id": "t3", "title": "Task t3" } }),
    );
    // Without a session: the CLI has no agent id.
    let cli = p
        .sandbox
        .cli(&["task", "create", "--title", "from the shell"]);
    assert_eq!(cli.code, 0, "{}", cli.stderr);
    p.on("t5", "PL-A-3");

    let text = close(&mut p.server, &mine);
    let warning = line(&text, IN_SESSION).unwrap_or_else(|| panic!("{text}"));
    for (id, named) in [
        ("t1", true),
        ("t2", false),
        ("t3", false),
        ("t4", false),
        ("t5", true),
    ] {
        let found = warning
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| w == id);
        assert_eq!(found, named, "{id}: {warning}");
    }
    assert!(text.contains(&format!("Session ID: {mine}")), "{text}");
    assert!(text.contains("Closed 1 previous session(s)"), "{text}");

    let text = close(&mut other, &theirs);
    let warning = line(&text, IN_SESSION).unwrap_or_else(|| panic!("{text}"));
    assert!(
        warning.contains("t3") && !warning.contains("t1"),
        "{warning}"
    );

    // The lint reports them all, whoever created them.
    let off: Vec<String> = p.off().into_iter().map(|(id, _)| id).collect();
    assert_eq!(off, ["t1", "t3", "t4", "t5"]);
}

/// SPEC-RMAP-006: the three reports need an active plan; `alpha` has only a
/// closed item here, then no plan exists at all. What was put off is told of
/// while there is any plan (FR-RMAP-011).
#[test]
fn nothing_is_reported_without_an_active_plan() {
    for plan in [Some(body(&[CLOSED_ITEM])), None] {
        let mut p = Project::without_plan(CONFIG);
        if let Some(plan) = &plan {
            p.plan("alpha", plan);
        }
        let session = start(&mut p.server);
        p.task("t1", json!({}));
        p.task("t2", json!({ "labels": ["review-followup", "triage"] }));

        if plan.is_some() {
            assert_eq!(p.off(), pairs(&[("t2", "unlinked")]));
            assert_eq!(p.load()["roadmap_health"]["off_roadmap_count"], 1);
        } else {
            assert_eq!(p.findings(), Vec::<Value>::new());
            assert_eq!(p.load().get("roadmap_health"), None);
        }
        let text = close(&mut p.server, &session);
        let named = line(&text, IN_SESSION).unwrap_or_default();
        assert_eq!(named.contains("t2"), plan.is_some(), "{text}");
        assert!(!named.contains("t1"), "{text}");
    }
}

// ---- documents ----

#[test]
fn a_document_change_names_the_tasks_that_drop_off_the_plan() {
    let mut p = Project::new();
    p.on("t1", "PL-A-1");
    p.task("t1.1", json!({ "parent_id": "t1" }));
    p.on("t2", "PL-A-2");
    p.task("t3", json!({ "plan_items": ["PL-A-1", "PL-A-2"] }));
    p.on("t4", "PL-A-2");
    p.update(json!({ "id": "t4", "status": "skipped" }));

    let same = p.resave("alpha", &body(&[ITEM_1, ITEM_2, CLOSED_ITEM]));
    assert_eq!(detached(&same), None, "{same}");

    // The item is removed from the text: its tasks lose it, the save happens.
    let got = p.resave("alpha", &body(&[ITEM_2, CLOSED_ITEM]));
    assert_eq!(detached(&got), Some(vec!["t1.1"]), "{got}");
    assert_eq!(p.off(), pairs(&[("t1.1", "unlinked")]));

    // A milestone that closes the item.
    let closed = ITEM_2.replace("- order: 2\n", "- order: 2\n- milestone: old\n");
    let got = p.resave("alpha", &body(&[ITEM_1, &closed, CLOSED_ITEM]));
    assert_eq!(detached(&got), Some(vec!["t2", "t3"]), "{got}");
}

#[test]
fn editing_a_section_or_deleting_a_plan_names_the_tasks_too() {
    let mut p = Project::new();
    p.on("t1", "PL-A-1");
    p.on("t2", "PL-A-2");
    let toc = p.server.call(
        "handoff_doc_get",
        json!({ "doc_id": "alpha", "format": "meta" }),
    );
    let seq = toc["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .find(|s| s["heading"].as_str().is_some_and(|h| h.contains("PL-A-1")))
        .unwrap_or_else(|| panic!("no section: {toc}"))["seq"]
        .clone();
    let got = p.server.call(
        "handoff_doc_update_section",
        json!({ "doc_id": "alpha", "seq": seq, "new_content": "## Prepare\n\nNo id.\n" }),
    );
    assert_eq!(detached(&got), Some(vec!["t1"]), "{got}");

    let id = p.doc_id("alpha");
    let got = p.server.call("handoff_doc_delete", json!({ "doc_id": id }));
    assert_eq!(detached(&got), Some(vec!["t2"]), "{got}");
}

/// The detached messages need no active plan: removing the last open item is
/// exactly what leaves none.
#[test]
fn losing_the_last_plan_is_still_reported() {
    let mut p = Project::without_plan(CONFIG);
    p.plan("alpha", &body(&[ITEM_1]));
    p.on("t1", "PL-A-1");
    let got = p.resave("alpha", "# Plan\n\nNothing planned.\n");
    assert_eq!(detached(&got), Some(vec!["t1"]), "{got}");
}

/// The change is made either way; the config error itself is told only once.
#[test]
fn an_unreadable_config_is_said_without_failing_the_save() {
    let mut p = Project::new();
    p.on("t1", "PL-A-1");
    p.sandbox.append_config("this is = = not toml [\n");
    let got = p.resave("alpha", &body(&[ITEM_2]));
    let warnings = got["warnings"].to_string();
    assert_eq!(detached(&got), None, "{got}");
    assert!(
        warnings.contains("could not check which tasks left the roadmap"),
        "{warnings}"
    );
    assert_eq!(
        warnings.matches("could not be loaded").count(),
        1,
        "{warnings}"
    );
}

/// Without a plan there is nothing to leave, whatever state the config is in.
#[test]
fn an_unreadable_config_is_not_mentioned_without_a_plan() {
    let mut p = Project::without_plan(CONFIG);
    p.task("t1", json!({}));
    p.sandbox.append_config("this is = = not toml [\n");
    let text = p.update(json!({ "id": "t1", "requirement_ids": ["FR-001"] }));
    assert!(!text.contains("roadmap"), "{text}");
}

// ---- update_task ----

#[test]
fn moving_a_task_off_the_plan_warns() {
    let mut p = Project::new();
    p.on("t1", "PL-A-1");
    p.on("t2", "PL-A-2");
    p.task("t3", json!({}));
    p.task("t1.1", json!({ "parent_id": "t1" }));
    p.task(
        "t1.2",
        json!({ "parent_id": "t1", "plan_items": ["PL-A-1"] }),
    );

    // Another planned parent, or links of its own: still on the plan.
    let text = p.move_to("t1.1", "t2");
    assert_eq!(line(&text, DETACHED), None, "{text}");
    let text = p.move_to("t1.2", "t3");
    assert_eq!(line(&text, DETACHED), None, "{text}");

    let text = p.move_to("t1.1", "t3");
    let warning = line(&text, DETACHED).unwrap_or_else(|| panic!("{text}"));
    assert!(warning.contains("t1.1"), "{warning}");
}

#[test]
fn changing_links_off_the_plan_warns_unless_plan_items_is_emptied() {
    let mut p = Project::new();
    p.task("t1", json!({ "plan_items": ["PL-A-1"] }));
    p.task("t1.1", json!({ "parent_id": "t1" }));

    for quiet in [
        json!({ "id": "t1", "requirement_ids": ["FR-001"] }),
        json!({ "id": "t1", "plan_items": ["PL-A-2"] }),
        json!({ "id": "t1", "title": "renamed" }),
    ] {
        let text = p.update(quiet.clone());
        assert_eq!(line(&text, DETACHED), None, "{quiet}: {text}");
    }
    for loud in [
        json!({ "id": "t1", "plan_items": ["PL-A-3"] }),
        json!({ "id": "t1", "requirement_ids": ["PL-A-3"] }),
    ] {
        p.update(json!({ "id": "t1", "plan_items": ["PL-A-2"] }));
        let text = p.update(loud.clone());
        let warning = line(&text, DETACHED).unwrap_or_else(|| panic!("{loud}: {text}"));
        assert!(warning.contains("t1.1"), "{warning}");
    }
    p.update(json!({ "id": "t1", "plan_items": ["PL-A-2"] }));
    let text = p.update(json!({ "id": "t1", "plan_items": [] }));
    assert_eq!(line(&text, DETACHED), None, "{text}");
    assert_eq!(p.off(), pairs(&[("t1.1", "unlinked")]));
}

// ---- put-off issues (FR-RMAP-011) ----

const PUT_OFF: &str = "Warning [ROADMAP_PUT_OFF_OFF_PLAN]";
/// What no put-off task is advised to do.
const DROP_ADVICE: &str = "label it \"no-roadmap\"";

/// Creates the put-off bug `id`, on `item` when one is given.
fn put_off(p: &mut Project, id: &str, item: Option<&str>, more_labels: &[&str]) {
    let mut labels = vec!["bug", "triage"];
    labels.extend(more_labels);
    let mut task = json!({ "labels": labels });
    if let Some(item) = item {
        task["plan_items"] = json!([item]);
    }
    p.task(id, task);
}

fn finish(p: &mut Project, id: &str, item: &str) {
    p.on(id, item);
    p.update(json!({ "id": id, "status": "done", "schedule": { "estimate_hours": 1 } }));
}

fn next_of(p: &mut Project, selector: &str) -> Value {
    p.server.call(
        "handoff_roadmap",
        json!({ "action": "next", "selector": selector }),
    )
}

/// `(task id, off_roadmap)` of the `discovered` of a `next` answer.
fn discovered(next: &Value) -> Vec<(String, String)> {
    next["discovered"]
        .as_array()
        .unwrap_or_else(|| panic!("no discovered in {next}"))
        .iter()
        .map(|d| {
            let text = |key: &str| d[key].as_str().unwrap_or_default().to_string();
            (text("id"), text("off_roadmap"))
        })
        .collect()
}

#[test]
fn a_put_off_task_on_no_plan_item_is_told_of_by_lint_load_and_every_close() {
    let mut p = Project::new();
    put_off(&mut p, "t1", None, &[]);
    put_off(&mut p, "t2", Some("PL-A-1"), &["no-roadmap"]);
    p.task("t3", json!({}));

    assert_eq!(
        p.off(),
        pairs(&[("t1", "unlinked"), ("t2", "no_roadmap"), ("t3", "unlinked"),])
    );
    for finding in &p.findings()[..2] {
        let action = finding["suggested_action"].as_str().expect("action");
        assert!(!action.contains(DROP_ADVICE), "{finding}");
        assert!(action.contains("skipped"), "{finding}");
    }
    let loaded = p.load();
    assert_eq!(loaded["roadmap_health"]["off_roadmap_count"], 3, "{loaded}");
    assert_eq!(loaded["roadmap_health"]["triage_count"], 2, "{loaded}");

    // A session that created none of them names the put-off ones all the same.
    let session = start(&mut p.server);
    let closed = close(&mut p.server, &session);
    let warning = line(&closed, PUT_OFF).unwrap_or_else(|| panic!("no warning: {closed}"));
    assert!(warning.contains("t1, t2"), "{warning}");
    assert!(!warning.contains("t3"), "{warning}");
    assert!(line(&closed, IN_SESSION).is_none(), "{closed}");
}

#[test]
fn a_put_off_task_the_closed_session_created_is_named_once() {
    let mut p = Project::new();
    let session = start(&mut p.server);
    put_off(&mut p, "t1", None, &[]);
    put_off(&mut p, "t2", Some("PL-A-1"), &["no-roadmap"]);
    let closed = close(&mut p.server, &session);

    let in_session = line(&closed, IN_SESSION).unwrap_or_else(|| panic!("no warning: {closed}"));
    assert!(in_session.contains("t1"), "{in_session}");
    // What `no-roadmap` keeps off is not told to take `no-roadmap`.
    assert!(!in_session.contains("t2"), "{in_session}");
    let put_off_line = line(&closed, PUT_OFF).unwrap_or_else(|| panic!("no warning: {closed}"));
    assert!(put_off_line.contains("t2"), "{put_off_line}");
    assert!(!put_off_line.contains("t1"), "{put_off_line}");
}

#[test]
fn finishing_the_last_plan_does_not_silence_a_put_off_task() {
    let mut p = Project::without_plan(CONFIG);
    p.plan("alpha", &body(&[ITEM_1]));
    finish(&mut p, "t1", "PL-A-1");
    put_off(&mut p, "t2", None, &[]);
    p.task("t3", json!({}));

    assert_eq!(p.off(), pairs(&[("t2", "unlinked")]));
    let loaded = p.load();
    assert_eq!(loaded["roadmap_health"]["off_roadmap_count"], 1, "{loaded}");
    assert_eq!(loaded["roadmap_health"]["triage_count"], 1, "{loaded}");
    let next = next_of(&mut p, "alpha");
    assert_eq!(next["state"], "discovered", "{next}");
    assert_eq!(discovered(&next), pairs(&[("t2", "unlinked")]), "{next}");
}

#[test]
fn next_discovers_the_put_off_issues_of_closed_items_and_closed_plans() {
    let mut p = Project::new();
    p.plan(
        "beta",
        "# Beta\n\n## PL-B-1 Old\n\n- order: 1\n- milestone: old\n\nBody.\n",
    );
    finish(&mut p, "t1", "PL-A-1");
    finish(&mut p, "t2", "PL-A-2");
    put_off(&mut p, "t3", Some("PL-A-3"), &[]);
    put_off(&mut p, "t4", Some("PL-B-1"), &[]);

    for selector in ["alpha", "beta", "PL-A-1"] {
        let next = next_of(&mut p, selector);
        assert_eq!(next["state"], "discovered", "{selector}: {next}");
        assert_eq!(
            discovered(&next),
            pairs(&[("t3", "closed_item"), ("t4", "closed_item")]),
            "{selector}: {next}"
        );
    }
    // Dropping is the only way out without doing them.
    for id in ["t3", "t4"] {
        p.update(json!({ "id": id, "status": "skipped" }));
    }
    let next = next_of(&mut p, "alpha");
    assert_eq!(next["state"], "complete", "{next}");
    assert_eq!(discovered(&next), pairs(&[]), "{next}");
}
