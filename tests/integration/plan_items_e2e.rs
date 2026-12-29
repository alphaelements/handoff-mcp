//! Real-binary E2E of `plan_items` (SPEC-RMAP-004): a task's place on the
//! roadmap and its requirements are set separately.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    /// Two plans, two requirements, and `t1` linked to `links`.
    fn new(links: &[&str]) -> Self {
        let sandbox = Sandbox::initialized("");
        let mut server = sandbox.server();
        for (slug, kind, ids) in [
            ("plan", "plan", ["PL-001", "PL-002"]),
            ("reqs", "spec", ["FR-001", "FR-002"]),
            ("other-plan", "plan", ["PL-003", "PL-004"]),
        ] {
            let body: String = ids
                .iter()
                .map(|id| format!("\n## {id} Item\n\nBody.\n"))
                .collect();
            server.ok(
                "handoff_doc_save",
                json!({ "slug": slug, "title": slug, "doc_type": kind, "layer": "requirement",
                        "body": format!("# {slug}\n{body}") }),
            );
        }
        let mut p = Self { sandbox, server };
        p.update(json!({ "title": "One", "requirement_ids": links }));
        assert_eq!(p.links(), links);
        p
    }

    fn update(&mut self, mut task: Value) -> String {
        task["id"] = json!("t1");
        self.server
            .ok("handoff_update_task", json!({ "task": task }))
    }

    fn links(&mut self) -> Vec<String> {
        let task = self
            .server
            .call("handoff_get_task", json!({ "task_id": "t1" }));
        let mut ids: Vec<String> = task["task_links"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| l["link_type"] == "requirement")
            .map(|l| l["label"].as_str().unwrap().to_string())
            .collect();
        ids.sort();
        ids.sort_by_key(|id| !id.starts_with("PL-"));
        ids
    }

    fn stage(&mut self, id: &str) -> String {
        let list = self.server.call("handoff_doc_req_list", json!({}));
        let items = list["items"].as_array().unwrap();
        let item = items.iter().find(|i| i["stable_id"] == id).unwrap();
        item["dev_stage"].as_str().unwrap().to_string()
    }
}

#[test]
fn each_argument_replaces_its_own_kind_of_link() {
    let both: &[&str] = &["PL-001", "FR-001"];
    for (update, expected) in [
        // FR-RMAP-001 AC1, AC2, AC3, AC6, AC7
        (
            json!({ "requirement_ids": ["FR-002"] }),
            &["PL-001", "FR-002"][..],
        ),
        (json!({ "plan_items": ["PL-002"] }), &["PL-002", "FR-001"]),
        (json!({ "plan_items": [] }), &["FR-001"]),
        // SPEC-RMAP-021: plan items only leave the requirements alone.
        (
            json!({ "requirement_ids": ["PL-002"] }),
            &["PL-002", "FR-001"],
        ),
        (
            json!({ "requirement_ids": ["PL-002", "PL-003"] }),
            &["PL-002", "PL-003", "FR-001"],
        ),
        // SPEC-RMAP-021: a mixed list replaces each kind with its own ids,
        // and a part that cannot be linked costs that kind nothing.
        (
            json!({ "requirement_ids": ["PL-002", "FR-999"] }),
            &["PL-002", "FR-001"],
        ),
        (
            json!({ "requirement_ids": ["PL-002", "PL-999"] }),
            &["PL-002", "FR-001"],
        ),
        // SPEC-RMAP-022
        (
            json!({ "plan_items": ["PL-002"], "requirement_ids": ["PL-003"] }),
            &["PL-002", "FR-001"],
        ),
        (json!({ "requirement_ids": [] }), &["PL-001"]),
        (
            json!({ "requirement_ids": ["PL-002", "FR-002"] }),
            &["PL-002", "FR-002"],
        ),
        (json!({ "plan_items": [], "requirement_ids": [] }), &[]),
        (
            json!({ "plan_items": ["PL-001", "PL-003"] }),
            &["PL-001", "PL-003", "FR-001"],
        ),
        // SPEC-RMAP-004 AC1, AC2, AC4
        (json!({ "plan_items": ["PL-999"] }), both),
        (
            json!({ "plan_items": ["PL-002"], "requirement_ids": ["PL-003", "FR-002"] }),
            &["PL-002", "FR-002"],
        ),
        (json!({ "requirement_ids": ["FR-999"] }), both),
        // One id that can be linked is enough to replace the others.
        (
            json!({ "requirement_ids": ["FR-999", "FR-002"] }),
            &["PL-001", "FR-002"],
        ),
        (json!({ "plan_items": ["FR-002"] }), both),
        (json!({ "notes": "no links named" }), both),
    ] {
        let mut p = Project::new(both);
        let text = p.update(update.clone());
        assert_eq!(p.links(), expected, "{update}: {text}");
    }
}

#[test]
fn the_answer_says_what_was_kept_ignored_or_not_linked() {
    for (update, expected) in [
        (
            json!({ "requirement_ids": ["FR-002"] }),
            "Info [PLAN_LINKS_KEPT]: PL-001",
        ),
        (
            json!({ "requirement_ids": [] }),
            "(use plan_items to change them)",
        ),
        (
            json!({ "plan_items": ["FR-002"] }),
            "Warning [NOT_A_PLAN_ITEM]: FR-002",
        ),
        (
            json!({ "plan_items": ["FR-002"] }),
            "so the task keeps PL-001",
        ),
        (
            json!({ "plan_items": ["PL-999"] }),
            "Could not resolve requirement stable_id(s): PL-999",
        ),
        (json!({ "plan_items": ["PL-999"] }), "Warning [LINKS_KEPT]"),
        (
            json!({ "requirement_ids": ["FR-999"] }),
            "the task keeps FR-001",
        ),
        (
            json!({ "plan_items": ["PL-002"], "requirement_ids": ["PL-003"] }),
            "PL-003 in requirement_ids ignored",
        ),
    ] {
        let mut p = Project::new(&["PL-001", "FR-001"]);
        let text = p.update(update.clone());
        assert!(text.contains(expected), "{update}: {text}");
    }

    // Nothing to say when only what was asked for happened.
    let mut p = Project::new(&["FR-001"]);
    for update in [
        json!({ "requirement_ids": ["FR-002"] }),
        json!({ "plan_items": ["PL-001"] }),
        json!({ "plan_items": ["PL-002"], "requirement_ids": ["PL-002", "FR-001"] }),
    ] {
        let text = p.update(update.clone());
        assert!(!text.contains("Warning"), "{update}: {text}");
        assert!(
            !text.contains("KEPT") && !text.contains("ignored"),
            "{update}: {text}"
        );
    }
}

/// SPEC-RMAP-021 AC1, AC3; SPEC-RMAP-022
#[test]
fn the_answer_says_how_plan_ids_in_requirement_ids_were_handled() {
    let kept = "Info [REQUIREMENT_LINKS_KEPT]:";
    let split = "Info [REQUIREMENT_IDS_SPLIT]:";
    for (update, expected, absent) in [
        (
            json!({ "requirement_ids": ["PL-002"] }),
            &[kept, "PL-002", "FR-001", "plan_items"][..],
            &[split, "PLAN_LINKS_KEPT", "Warning"][..],
        ),
        (
            json!({ "requirement_ids": ["PL-002", "FR-002"] }),
            &[split, "PL-002 as plan items", "FR-002 as requirements"],
            &[kept, "PLAN_LINKS_KEPT", "Warning"],
        ),
        (
            json!({ "plan_items": ["PL-002"], "requirement_ids": ["PL-003"] }),
            &[kept, "PL-003 in requirement_ids ignored"],
            &[split, "PLAN_LINKS_KEPT"],
        ),
        // Neither line when no plan item is named in requirement_ids.
        (
            json!({ "requirement_ids": ["FR-002"] }),
            &["PLAN_LINKS_KEPT"],
            &[kept, split],
        ),
        (
            json!({ "requirement_ids": [] }),
            &["PLAN_LINKS_KEPT"],
            &[kept, split],
        ),
    ] {
        let mut p = Project::new(&["PL-001", "FR-001"]);
        let text = p.update(update.clone());
        for part in expected {
            assert!(text.contains(part), "{update}: no {part:?} in {text}");
        }
        for part in absent {
            assert!(!text.contains(part), "{update}: {part:?} in {text}");
        }
    }
}

/// SPEC-RMAP-021 AC1: the same on the other ways of writing a task.
#[test]
fn plan_ids_only_cost_no_requirement_on_any_way_of_writing() {
    let mut p = Project::new(&["FR-001"]);
    // Together with a status change, which takes another path.
    let text = p.update(json!({ "requirement_ids": ["PL-001"], "status": "review",
                                "schedule": { "estimate_hours": 1.0 } }));
    assert_eq!(p.links(), ["PL-001", "FR-001"], "{text}");
    assert_eq!(p.stage("FR-001"), "implemented");
    assert_eq!(p.stage("PL-001"), "implemented");

    let run = p.sandbox.cli(&[
        "task",
        "update",
        "--id",
        "t1",
        "--requirement-ids",
        "PL-002",
    ]);
    assert_eq!(run.code, 0);
    assert_eq!(p.links(), ["PL-002", "FR-001"]);

    // A new task, with no id and with one.
    for id in [None, Some("t7")] {
        let mut task = json!({ "title": "New", "requirement_ids": ["PL-001"] });
        if let Some(id) = id {
            task["id"] = json!(id);
        }
        let text = p.server.ok("handoff_update_task", json!({ "task": task }));
        assert!(text.contains("Info [REQUIREMENT_LINKS_KEPT]:"), "{text}");
    }

    // A bulk update takes no links, and an import only those of new tasks:
    // neither costs a stored task its requirement.
    let bulk = p.server.call_text(
        "handoff_bulk_update_tasks",
        json!({ "updates": [{ "task_id": "t1", "requirement_ids": ["PL-001"] }] }),
    );
    // Refused for that update, or as a whole call by the argument check.
    let refusal = bulk.unwrap_or_else(|e| e);
    assert!(refusal.contains("requirement_ids"), "{refusal}");
    let error = p.server.err(
        "handoff_import_context",
        json!({ "source": { "description": "d" },
                "tasks": [{ "title": "In", "requirement_ids": ["PL-001"] }] }),
    );
    assert!(error.contains("requirement_ids"), "{error}");
    p.server.ok(
        "handoff_import_context",
        json!({ "source": { "description": "d" },
                "tasks": [{ "title": "In", "plan_items": ["PL-001"],
                            "schedule": { "estimate_hours": 1.0 } }] }),
    );
    assert_eq!(p.links(), ["PL-002", "FR-001"]);
}

/// `handoff_trace_tasks` links a plan item it is asked for by name, and has
/// nothing to say about an argument its caller did not write.
#[test]
fn a_task_generated_for_a_plan_item_gets_no_note_about_requirement_ids() {
    let mut p = Project::new(&[]);
    let made = p.server.call(
        "handoff_trace_tasks",
        json!({ "mode": "apply", "items": ["PL-002", "FR-001"], "estimate_hours": 1 }),
    );
    let text = made.to_string();
    assert!(!text.contains("REQUIREMENT_LINKS_KEPT"), "{text}");
    for created in made["created"].as_array().unwrap() {
        let task = p
            .server
            .call("handoff_get_task", json!({ "task_id": created["task_id"] }));
        let links = task["task_links"].as_array().unwrap();
        let labels: Vec<_> = links.iter().map(|l| l["label"].clone()).collect();
        assert_eq!(labels, [created["item"].clone()], "{made}");
    }
    assert_eq!(made["created"].as_array().unwrap().len(), 2, "{made}");
}

/// SPEC-RMAP-021 AC5
#[test]
fn the_hint_for_a_new_item_names_the_argument_of_its_kind() {
    let mut p = Project::new(&[]);
    for (kind, id, argument, other) in [
        ("plan", "PL-005", "plan_items", "requirement_ids"),
        ("spec", "FR-005", "requirement_ids", "plan_items"),
    ] {
        let saved = p.server.call(
            "handoff_doc_save",
            json!({ "slug": format!("new-{kind}"), "title": id, "doc_type": kind,
                    "layer": "requirement",
                    "body": format!("# New\n\n## {id} Item\n\nBody.\n") }),
        );
        let warnings = saved["warnings"].as_array().unwrap();
        let hint = warnings
            .iter()
            .find(|w| w["code"] == "NEW_REQUIREMENT_DETECTED")
            .and_then(|w| w["fix_hint"].as_str())
            .unwrap_or_else(|| panic!("no hint: {saved}"));
        assert!(hint.contains(&format!("{argument}: [\"{id}\"]")), "{hint}");
        assert!(!hint.contains(other), "{hint}");
    }
}

/// FR-RMAP-001 AC5
#[test]
fn moving_a_task_to_another_plan_item_recomputes_both() {
    let mut p = Project::new(&["PL-001", "FR-001"]);
    // An item keeps its stage when no task is left, so each has another one.
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "title": "Later", "plan_items": ["PL-001", "PL-002"] } }),
    );
    p.update(json!({ "status": "in_progress", "schedule": { "estimate_hours": 1.0 } }));
    assert_eq!(p.stage("PL-001"), "in_progress");

    p.update(json!({ "plan_items": ["PL-002"] }));
    assert_eq!(p.stage("PL-002"), "in_progress");
    assert_eq!(p.stage("PL-001"), "not_started");
    assert_eq!(p.stage("FR-001"), "in_progress");

    // Together with a status change, which takes another path.
    p.update(json!({ "plan_items": ["PL-003"], "status": "review" }));
    assert_eq!(p.links(), ["PL-003", "FR-001"]);
    assert_eq!(p.stage("PL-003"), "implemented");
    assert_eq!(p.stage("PL-002"), "not_started");
}

/// SPEC-RMAP-004 AC3
#[test]
fn a_link_to_a_plan_item_that_is_gone_can_be_removed() {
    let mut p = Project::new(&["PL-001", "FR-001"]);
    // Written behind the server's back, so the task keeps its link.
    let docs = p.sandbox.handoff().join("docs");
    let file = std::fs::read_dir(&docs)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|f| f.file_name().unwrap().to_string_lossy() == "_doc.plan.md")
        .unwrap();
    std::fs::remove_file(file).unwrap();
    assert_eq!(p.links(), ["PL-001", "FR-001"]);

    p.update(json!({ "requirement_ids": ["FR-002"] }));
    assert_eq!(p.links(), ["PL-001", "FR-002"]);
    p.update(json!({ "requirement_ids": ["PL-001"] }));
    assert_eq!(p.links(), ["PL-001", "FR-002"]);
    p.update(json!({ "plan_items": [] }));
    assert_eq!(p.links(), ["FR-002"]);
}

#[test]
fn a_new_task_takes_both_arguments_with_or_without_an_id() {
    let mut p = Project::new(&[]);
    for id in [None, Some("t7")] {
        let mut task = json!({ "title": "New", "plan_items": ["PL-001"],
                               "requirement_ids": ["FR-001"] });
        if let Some(id) = id {
            task["id"] = json!(id);
        }
        let text = p.server.ok("handoff_update_task", json!({ "task": task }));
        let created = text.split([' ', ':']).nth(2).unwrap().to_string();
        let stored = p
            .server
            .call("handoff_get_task", json!({ "task_id": created }));
        let links = stored["task_links"].as_array().unwrap();
        let mut labels: Vec<_> = links.iter().map(|l| l["label"].clone()).collect();
        labels.sort_by_key(|l| l.to_string());
        assert_eq!(labels, ["FR-001", "PL-001"], "{text}");
        assert!(links.iter().all(|l| l["role"] == "implements"), "{stored}");
    }
}

#[test]
fn the_command_line_takes_plan_items_and_refuses_an_empty_value() {
    let mut p = Project::new(&["PL-001", "FR-001"]);
    let run = |p: &Project, value: &str| {
        p.sandbox
            .cli(&["task", "update", "--id", "t1", "--plan-items", value])
    };
    assert_eq!(run(&p, "PL-002,PL-003").code, 0);
    assert_eq!(p.links(), ["PL-002", "PL-003", "FR-001"]);
    // A shell variable that expanded to nothing.
    assert_ne!(run(&p, "").code, 0);
    assert_eq!(p.links(), ["PL-002", "PL-003", "FR-001"]);
    assert_eq!(run(&p, "[]").code, 0);
    assert_eq!(p.links(), ["FR-001"]);
}

#[test]
fn plan_items_of_another_shape_are_refused_and_change_nothing() {
    let mut p = Project::new(&["PL-001"]);
    for value in [json!("PL-002"), json!([1]), json!(null)] {
        let error = p.server.err(
            "handoff_update_task",
            json!({ "task": { "id": "t1", "plan_items": value } }),
        );
        assert!(error.contains("plan_items"), "{error}");
        assert_eq!(p.links(), ["PL-001"]);
    }
}

/// An id that is refused because its document cannot be read is not linked
/// either, so it replaces nothing.
#[test]
fn an_id_refused_for_an_unreadable_document_does_not_cost_the_old_links() {
    let mut p = Project::new(&["PL-001", "FR-001"]);
    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t9", "title": "Nine", "plan_items": ["PL-003"] } }),
    );
    // Another copy of PL-003 is readable; the one t9 links to is not.
    let file = p.sandbox.handoff().join("docs/_doc.other-plan.md");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replacen("---\n", "---\n: [broken\n", 1)).unwrap();
    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "copy", "title": "copy", "doc_type": "plan", "layer": "requirement",
                "body": "# copy\n\n## PL-003 Item\n\nBody.\n" }),
    );

    let text = p.update(json!({ "plan_items": ["PL-003"] }));
    assert_eq!(p.links(), ["PL-001", "FR-001"], "{text}");
    assert!(text.contains("LINKS_KEPT"), "{text}");
}

#[test]
fn an_id_defined_twice_is_reported_as_ambiguous_and_replaces_nothing() {
    for (kind, id) in [("plan", "PL-003"), ("spec", "PL-004")] {
        let mut p = Project::new(&["PL-001", "FR-001"]);
        p.server.ok(
            "handoff_doc_save",
            json!({ "slug": "twin", "title": "twin", "doc_type": kind, "layer": "requirement",
                    "body": format!("# twin\n\n## {id} Item\n\nBody.\n") }),
        );
        let text = p.update(json!({ "plan_items": [id] }));
        assert_eq!(p.links(), ["PL-001", "FR-001"], "{kind}: {text}");
        assert!(text.contains("ambiguous"), "{kind}: {text}");
        assert!(!text.contains("NOT_A_PLAN_ITEM"), "{kind}: {text}");
    }
}

#[test]
fn roles_and_repeated_ids_work_with_plan_items() {
    let mut p = Project::new(&["FR-001"]);
    p.update(json!({ "plan_items": ["PL-002", "PL-002"],
                     "requirement_roles": { "PL-002": "executes" } }));
    assert_eq!(p.links(), ["PL-002", "FR-001"]);
    let task = p
        .server
        .call("handoff_get_task", json!({ "task_id": "t1" }));
    let links = task["task_links"].as_array().unwrap();
    let role = |id: &str| links.iter().find(|l| l["label"] == id).unwrap()["role"].clone();
    assert_eq!(role("PL-002"), "executes");
    assert_eq!(role("FR-001"), "implements");
}

/// The guard judges the links as the call leaves them.
#[test]
fn a_blocking_orphan_guard_sees_the_links_after_the_change() {
    let mut p = Project::new(&["PL-001", "FR-001"]);
    p.sandbox
        .append_config("[trace]\norphan_guard = \"block\"\n");
    let task = json!({ "id": "t1", "status": "review", "plan_items": [], "requirement_ids": [],
                       "schedule": { "estimate_hours": 1.0 } });
    p.server.err("handoff_update_task", json!({ "task": task }));
    assert_eq!(p.links(), ["PL-001", "FR-001"]);
}

/// The plan orders two items, and `handoff_auto_schedule` ranks the tasks by
/// them without writing an `order` into any task, so nothing of the old item is
/// left on a task that moves. An `order` given to a task stays.
#[test]
fn auto_schedule_follows_the_item_a_task_is_on_and_writes_no_order() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    server.ok(
        "handoff_doc_save",
        json!({ "slug": "plan", "title": "plan", "doc_type": "plan", "layer": "requirement",
                "body": "# plan\n\n## PL-001 First\n\n- order: 1\n\nBody.\n\n\
                         ## PL-002 Second\n\n- order: 2\n\nBody.\n" }),
    );
    for task in [
        json!({ "id": "t1", "title": "One", "plan_items": ["PL-002"] }),
        json!({ "id": "t2", "title": "Two", "plan_items": ["PL-001"] }),
        json!({ "id": "t3", "title": "By hand", "plan_items": ["PL-001"], "order": 7 }),
    ] {
        server.ok("handoff_update_task", json!({ "task": task }));
    }
    let schedule = |server: &mut Server| {
        server.ok(
            "handoff_auto_schedule",
            json!({ "dry_run": false, "start_date": "2030-01-07" }),
        );
        ["t1", "t2", "t3"].map(|id| {
            let task = server.call("handoff_get_task", json!({ "task_id": id }));
            let start = task["schedule"]["start_date"].as_str().unwrap().to_string();
            (start, task["order"].clone())
        })
    };

    let [(one, one_order), (two, two_order), (by_hand, hand_order)] = schedule(&mut server);
    assert!(
        two < one && one < by_hand,
        "PL-001, PL-002, 7: {two} {one} {by_hand}"
    );
    assert_eq!(
        [one_order, two_order, hand_order],
        [json!(null), json!(null), json!(7)]
    );

    for (id, item) in [("t1", "PL-001"), ("t2", "PL-002"), ("t3", "PL-002")] {
        server.ok(
            "handoff_update_task",
            json!({ "task": { "id": id, "plan_items": [item] } }),
        );
    }
    let [(one, one_order), (two, two_order), (by_hand, hand_order)] = schedule(&mut server);
    assert!(
        one < two && two < by_hand,
        "PL-001, PL-002, 7: {one} {two} {by_hand}"
    );
    assert_eq!(
        [one_order, two_order, hand_order],
        [json!(null), json!(null), json!(7)]
    );
}
