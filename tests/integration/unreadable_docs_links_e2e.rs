//! Real-binary E2E: a document or task that cannot be read must not redirect a
//! requirement link to another document's copy, drop a link without a word, or
//! leave one written on one side only.

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot, Sandbox, Server};

const SAVE: &str = "handoff_doc_save";
const DELETE: &str = "handoff_doc_delete";
const UPDATE: &str = "handoff_update_task";
const REPAIR: &str = "handoff_doc_repair_task_ids";
const LINT: &str = "handoff_trace_lint";

/// What names a requirement left as it is because of an unread document.
#[cfg(unix)]
const UNREAD: &str = "missing or unreadable";

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn empty() -> Self {
        let sandbox = Sandbox::initialized("");
        let server = sandbox.server();
        Self { sandbox, server }
    }

    /// `FR-1` defined in the documents `aa` and `bb`; the done task `t1` links
    /// `bb`'s copy, which is up to date with it.
    #[cfg(unix)]
    fn with_two_copies() -> Self {
        let mut p = Self::empty();
        p.doc("aa", &["FR-1"]);
        p.doc("bb", &["FR-1"]);
        p.task("t1", "done");
        p.link_by_hand("t1", "bb", "FR-1");
        p.server.ok(REPAIR, json!({}));
        assert_eq!(p.sub("bb", "FR-1")["dev_stage"], "implemented");
        p
    }

    /// A new server, which has read nothing yet: an unchanged file that has
    /// since lost its permissions could be served from a running server's cache.
    fn restart(&mut self) {
        self.server = self.sandbox.server();
    }

    /// Makes the document `slug` unreadable.
    #[cfg(unix)]
    fn hide(&mut self, slug: &str) -> Mode {
        let mode = Mode::unreadable(self.doc_file(slug));
        self.restart();
        mode
    }

    fn body(ids: &[&str]) -> String {
        let mut body = "# Doc\n".to_string();
        for id in ids {
            body.push_str(&format!("\n### {id} Item\n\nBody.\n"));
        }
        body
    }

    fn doc(&mut self, slug: &str, ids: &[&str]) -> Value {
        self.server.call(
            SAVE,
            json!({ "slug": slug, "title": slug, "layer": "requirement",
                    "body": Self::body(ids) }),
        )
    }

    fn doc_id(&mut self, slug: &str) -> String {
        let list = self
            .server
            .call("handoff_doc_list", json!({ "slug": slug }));
        list["documents"][0]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("no document {slug}: {list}"))
            .to_string()
    }

    fn resave(&mut self, slug: &str, ids: &[&str]) -> Value {
        let doc_id = self.doc_id(slug);
        self.server
            .call(SAVE, json!({ "doc_id": doc_id, "body": Self::body(ids) }))
    }

    fn task(&mut self, id: &str, status: &str) {
        self.server.ok(
            UPDATE,
            json!({ "task": { "id": id, "title": id, "status": status,
                              "schedule": { "estimate_hours": 1.0 } } }),
        );
    }

    /// Writes a requirement link into the task file, to the copy in `slug`.
    fn link_by_hand(&mut self, task: &str, slug: &str, requirement: &str) {
        let target = self.doc_id(slug);
        let file = self.task_file(task);
        let mut data: Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).expect("task json");
        let link = json!({ "target": target, "link_type": "requirement",
                           "label": requirement, "role": "implements" });
        match data["task_links"].as_array_mut() {
            Some(links) => links.push(link),
            None => data["task_links"] = json!([link]),
        }
        std::fs::write(file, serde_json::to_vec_pretty(&data).unwrap()).unwrap();
    }

    fn task_dir(&self, id: &str) -> PathBuf {
        std::fs::read_dir(self.sandbox.handoff().join("tasks"))
            .expect("tasks")
            .map(|e| e.expect("entry").path())
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(&format!("{id}-")))
            })
            .unwrap_or_else(|| panic!("no directory for task {id}"))
    }

    #[cfg(unix)]
    fn has_task(&self, id: &str) -> bool {
        std::fs::read_dir(self.sandbox.handoff().join("tasks"))
            .expect("tasks")
            .any(|e| {
                let name = e.expect("entry").file_name();
                name.to_string_lossy().starts_with(&format!("{id}-"))
            })
    }

    fn task_file(&self, id: &str) -> PathBuf {
        std::fs::read_dir(self.task_dir(id))
            .expect("task dir")
            .map(|e| e.expect("entry").path())
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("_task."))
            })
            .expect("task file")
    }

    fn stored_task(&self, id: &str) -> Value {
        serde_json::from_slice(&std::fs::read(self.task_file(id)).unwrap()).expect("task json")
    }

    /// The targets of the task's links of `kind`.
    fn links(&self, id: &str, kind: &str) -> Vec<String> {
        self.stored_task(id)["task_links"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| l["link_type"] == kind)
            .map(|l| l["target"].as_str().expect("target").to_string())
            .collect()
    }

    fn doc_file(&self, slug: &str) -> PathBuf {
        self.sandbox
            .handoff()
            .join("docs")
            .join(format!("_doc.{slug}.md"))
    }

    fn doc_bytes(&self, slug: &str) -> Vec<u8> {
        std::fs::read(self.doc_file(slug)).unwrap()
    }

    #[cfg(unix)]
    fn sub(&mut self, slug: &str, stable_id: &str) -> Value {
        let status = self.server.call(
            "handoff_doc_verify_status",
            json!({ "doc_id": slug, "include_items": true }),
        );
        status["items"]
            .as_array()
            .expect("items")
            .iter()
            .flat_map(|i| i["sub_items"].as_array().expect("sub_items"))
            .find(|s| s["stable_id"] == stable_id)
            .unwrap_or_else(|| panic!("no sub item {stable_id} in {status}"))
            .clone()
    }

    /// The `task_ids` stored on the document `slug`.
    fn task_ids_of(&mut self, slug: &str) -> Value {
        let doc_id = self.doc_id(slug);
        self.server
            .call("handoff_doc_get", json!({ "doc_id": doc_id }))["task_ids"]
            .clone()
    }

    /// Every task and document file, without the empty flock handles.
    fn files(&self) -> impl PartialEq + std::fmt::Debug {
        let handoff = self.sandbox.handoff();
        let mut tasks = snapshot(&handoff.join("tasks"));
        tasks.retain(|(path, _)| path.file_name().is_some_and(|n| n != ".lock"));
        let docs: Vec<_> = snapshot(&handoff.join("docs"))
            .into_iter()
            .filter(|(path, _)| {
                path.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("_doc."))
            })
            .collect();
        (tasks, docs)
    }
}

/// Takes permissions away until dropped.
#[cfg(unix)]
struct Mode {
    path: PathBuf,
    before: std::fs::Permissions,
}

#[cfg(unix)]
impl Mode {
    fn set(path: PathBuf, mode: u32) -> Self {
        use std::os::unix::fs::PermissionsExt;

        let before = std::fs::metadata(&path).unwrap().permissions();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        Self { path, before }
    }

    /// Nobody can read the file.
    fn unreadable(path: PathBuf) -> Self {
        let mode = Self::set(path, 0o000);
        assert!(
            std::fs::read(&mode.path).is_err(),
            "chmod 000 does not hide {} from this user (root?): run the tests as an \
             unprivileged user",
            mode.path.display()
        );
        mode
    }

    /// Nothing can be created or renamed in the directory.
    fn read_only_dir(path: PathBuf) -> Self {
        let mode = Self::set(path, 0o555);
        let probe = mode.path.join("probe");
        assert!(
            std::fs::write(&probe, b"").is_err(),
            "chmod 555 does not protect {} from this user (root?): run the tests as an \
             unprivileged user",
            mode.path.display()
        );
        mode
    }
}

#[cfg(unix)]
impl Drop for Mode {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.path, self.before.clone());
    }
}

fn warnings(response: &Value) -> String {
    response["warnings"]
        .as_array()
        .map(|list| {
            list.iter()
                .map(|w| w.as_str().map_or_else(|| w.to_string(), String::from))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn assert_mentions(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "lacks {part:?}: {text}");
    }
}

#[cfg(unix)]
fn rules(response: &Value) -> Vec<&str> {
    response["findings"]
        .as_array()
        .expect("findings")
        .iter()
        .map(|f| f["rule"].as_str().expect("rule"))
        .collect()
}

// -- an unreadable document must not redirect a link to another copy --

#[cfg(unix)]
#[test]
fn full_repair_leaves_the_other_copy_alone() {
    for dry_run in [true, false] {
        let mut p = Project::with_two_copies();
        let hidden = p.hide("bb");
        let before = p.doc_bytes("aa");

        let response = p.server.call(REPAIR, json!({ "dry_run": dry_run }));

        assert_eq!(p.doc_bytes("aa"), before, "{response}");
        assert_eq!(response["dev_stage_changes"], json!([]), "{response}");
        assert_eq!(response["sub_items_changed"], 0, "{response}");
        assert_eq!(response["docs_changed"], 0, "{response}");
        assert_mentions(&warnings(&response), &["FR-1", "\"aa\"", UNREAD]);
        drop(hidden);
    }
}

#[cfg(unix)]
#[test]
fn the_drift_lint_gives_no_verdict_on_the_other_copy() {
    let mut p = Project::with_two_copies();
    let _hidden = p.hide("bb");

    for arguments in [
        json!({ "rules": ["dev_stage_drift", "task_ids_drift"] }),
        json!({}),
    ] {
        let response = p.server.call(LINT, arguments);

        let found = rules(&response);
        assert!(!found.contains(&"dev_stage_drift"), "{response}");
        assert!(!found.contains(&"task_ids_drift"), "{response}");
        assert_eq!(response["exit_code"], 2, "{response}");
        assert_mentions(&warnings(&response), &["FR-1", UNREAD, "incomplete"]);
    }
}

#[cfg(unix)]
#[test]
fn an_unreadable_document_makes_a_narrowed_lint_incomplete_but_not_silent() {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.doc("bb", &["FR-2"]);
    p.task("t1", "done");
    p.link_by_hand("t1", "aa", "FR-1");
    let _hidden = p.hide("bb");

    let response = p.server.call(LINT, json!({ "rules": ["dev_stage_drift"] }));

    // What could be read is still answered; what is in "bb" was not checked.
    assert_eq!(rules(&response), ["dev_stage_drift"], "{response}");
    assert_eq!(response["exit_code"], 2, "{response}");
    assert_mentions(&warnings(&response), &["bb", "incomplete"]);
    let repaired = p.server.call(REPAIR, json!({}));
    assert_eq!(
        p.sub("aa", "FR-1")["dev_stage"],
        "implemented",
        "{repaired}"
    );
}

#[cfg(unix)]
#[test]
fn the_report_self_repair_leaves_the_other_copy_alone() {
    let mut p = Project::with_two_copies();
    // A task change, so that the self-repair rescans.
    p.task("t2", "todo");
    let _hidden = p.hide("bb");
    let before = p.doc_bytes("aa");

    for _ in 0..2 {
        let response = p.server.call("handoff_trace_report", json!({}));

        assert_eq!(p.doc_bytes("aa"), before, "{response}");
        assert_mentions(&warnings(&response), &["FR-1", "\"aa\"", UNREAD]);
    }
}

#[cfg(unix)]
#[test]
fn a_newly_defined_copy_does_not_take_over_the_tasks_of_the_unread_one() {
    let mut p = Project::with_two_copies();
    let _hidden = p.hide("bb");

    let response = p.doc("cc", &["FR-1"]);

    let task_ids = p.sub("cc", "FR-1")["task_ids"].clone();
    assert!(
        task_ids.as_array().is_none_or(Vec::is_empty),
        "{task_ids} {response}"
    );
    assert_mentions(&warnings(&response), &["FR-1", UNREAD]);
}

#[cfg(unix)]
#[test]
fn plan_update_needed_does_not_judge_the_other_copy() {
    let mut p = Project::empty();
    let body = Project::body(&["FR-1"]);
    for slug in ["aa", "bb"] {
        p.server.ok(
            SAVE,
            json!({ "slug": slug, "title": slug, "doc_type": "plan", "layer": "requirement",
                    "body": body }),
        );
    }
    p.task("t1", "done");
    p.link_by_hand("t1", "bb", "FR-1");
    p.task("t2", "todo");
    p.link_by_hand("t2", "aa", "FR-1");
    let _hidden = p.hide("bb");

    let message = p
        .server
        .ok(UPDATE, json!({ "task": { "id": "t2", "status": "done" } }));

    assert!(!message.contains("plan_update_needed: ["), "{message}");
    assert_mentions(&message, &["FR-1", UNREAD]);
}

// -- saving, unlinking and deleting keep links that may be the unread one's --

#[cfg(unix)]
#[test]
fn removing_a_requirement_keeps_the_link_into_an_unread_document() {
    let mut p = Project::with_two_copies();
    p.task("t2", "todo");
    p.link_by_hand("t2", "aa", "FR-1");
    let bb = p.doc_id("bb");
    let _hidden = p.hide("bb");

    let response = p.resave("aa", &["FR-9"]);

    assert_eq!(p.links("t1", "requirement"), [bb], "{response}");
    assert_eq!(p.links("t2", "requirement"), Vec::<String>::new());
    assert_mentions(&warnings(&response), &["FR-1", "t1", "bb", UNREAD]);
}

/// Saves `aa` without `FR-3`, which `t3` links, while `broken` cannot be read.
fn remove_fr3_with_unreadable_task(p: &mut Project) -> Value {
    let response = p.resave("aa", &["FR-1"]);
    assert_eq!(
        p.links("t3", "requirement"),
        Vec::<String>::new(),
        "{response}"
    );
    assert_mentions(
        &warnings(&response),
        &[
            "could not read a task",
            "broken",
            "FR-3",
            "that link is still there",
        ],
    );
    response
}

fn with_fr3_and_a_bystander() -> Project {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1", "FR-3"]);
    p.task("t3", "todo");
    p.link_by_hand("t3", "aa", "FR-3");
    p.task("broken", "todo");
    p
}

#[test]
fn a_corrupt_unrelated_task_does_not_stop_the_unlinking() {
    let mut p = with_fr3_and_a_bystander();
    std::fs::write(p.task_file("broken"), b"{ not json").unwrap();
    p.restart();

    remove_fr3_with_unreadable_task(&mut p);
}

#[cfg(unix)]
#[test]
fn an_unreadable_unrelated_task_directory_does_not_stop_the_unlinking() {
    let mut p = with_fr3_and_a_bystander();
    let dir = p.task_dir("broken");
    let _hidden = Mode::set(dir.clone(), 0o000);
    assert!(
        std::fs::read_dir(&dir).is_err(),
        "run as an unprivileged user"
    );

    remove_fr3_with_unreadable_task(&mut p);
}

// -- document task links are written on both sides or not at all --

fn with_two_tasks() -> Project {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.task("t1", "todo");
    p.task("t2", "todo");
    p
}

#[cfg(unix)]
#[test]
fn a_task_that_cannot_be_written_stops_the_save_before_anything_is_written() {
    for blocked in ["unreadable file", "read-only directory"] {
        for argument in ["add_task_ids", "task_ids"] {
            let mut p = with_two_tasks();
            let doc_id = p.doc_id("aa");
            let _mode = match blocked {
                "unreadable file" => Mode::unreadable(p.task_file("t2")),
                _ => Mode::read_only_dir(p.task_dir("t2")),
            };
            p.restart();
            let before = p.doc_bytes("aa");

            let mut arguments =
                json!({ "doc_id": doc_id, "body": Project::body(&["FR-1", "FR-2"]) });
            arguments[argument] = json!(["t1", "t2"]);
            let error = p.server.err(SAVE, arguments);

            assert_mentions(&error, &["t2", "nothing was changed"]);
            assert_eq!(p.doc_bytes("aa"), before, "{blocked} {argument}: {error}");
            assert_eq!(p.links("t1", "doc"), Vec::<String>::new());
        }
    }
}

#[cfg(unix)]
#[test]
fn a_task_that_cannot_be_written_stops_an_unlink_before_anything_is_written() {
    let mut p = with_two_tasks();
    let doc_id = p.doc_id("aa");
    p.server.ok(
        SAVE,
        json!({ "doc_id": doc_id, "add_task_ids": ["t1", "t2"] }),
    );
    let _mode = Mode::read_only_dir(p.task_dir("t2"));
    let before = p.files();

    let error = p.server.err(
        SAVE,
        json!({ "doc_id": doc_id, "remove_task_ids": ["t1", "t2"] }),
    );

    assert_mentions(&error, &["t2", "nothing was changed"]);
    assert_eq!(p.files(), before);
}

#[cfg(unix)]
#[test]
fn a_document_that_cannot_be_written_leaves_the_tasks_alone() {
    let mut p = with_two_tasks();
    let doc_id = p.doc_id("aa");
    let _mode = Mode::read_only_dir(p.sandbox.handoff().join("docs"));
    let before = p.files();

    let error = p
        .server
        .err(SAVE, json!({ "doc_id": doc_id, "add_task_ids": ["t1"] }));

    assert_mentions(&error, &["nothing was changed"]);
    assert_eq!(p.files(), before);
}

#[cfg(unix)]
#[test]
fn deleting_a_document_unlinks_every_task_it_can_and_names_the_rest() {
    let mut p = with_two_tasks();
    let doc_id = p.doc_id("aa");
    p.server.ok(
        SAVE,
        json!({ "doc_id": doc_id, "add_task_ids": ["t1", "t2"] }),
    );
    let _mode = Mode::unreadable(p.task_file("t1"));
    p.restart();

    let response = p.server.call(DELETE, json!({ "doc_id": doc_id }));

    assert_eq!(response["deleted"], true);
    assert_eq!(p.links("t2", "doc"), Vec::<String>::new(), "{response}");
    assert_mentions(&warnings(&response), &["t1"]);
}

// -- unlinking a requirement of a task whose document cannot be read --

#[cfg(unix)]
#[test]
fn a_link_into_an_unread_document_is_not_removed_and_the_rest_of_the_update_applies() {
    for status in [None, Some("review")] {
        let mut p = Project::with_two_copies();
        let bb = p.doc_id("bb");
        let _hidden = p.hide("bb");
        let before = p.doc_bytes("aa");

        let mut task = json!({ "id": "t1", "title": "renamed", "requirement_ids": [] });
        if let Some(status) = status {
            task["status"] = json!(status);
        }
        let message = p.server.ok(UPDATE, json!({ "task": task }));

        assert_eq!(p.links("t1", "requirement"), [bb], "{message}");
        assert_eq!(p.stored_task("t1")["title"], "renamed");
        assert_eq!(p.doc_bytes("aa"), before);
        assert_mentions(&message, &["FR-1", "not unlinked", "bb"]);
    }
}

#[cfg(unix)]
#[test]
fn trace_update_does_not_report_a_refused_unlink_as_applied() {
    let mut p = Project::with_two_copies();
    let bb = p.doc_id("bb");
    let _hidden = p.hide("bb");

    let response = p.server.call(
        "handoff_trace_update",
        json!({ "ops": [{ "op": "unlink", "item": "FR-1", "task": "t1" }] }),
    );

    assert_eq!(p.links("t1", "requirement"), [bb], "{response}");
    assert_eq!(response["applied"], json!([]), "{response}");
    assert_mentions(&warnings(&response), &["FR-1", "not unlinked", "bb"]);
}

#[cfg(unix)]
#[test]
fn a_link_into_a_readable_document_is_still_removed() {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.doc("bb", &["FR-2"]);
    p.task("t1", "todo");
    p.link_by_hand("t1", "aa", "FR-1");
    let _hidden = p.hide("bb");

    p.server.ok(
        UPDATE,
        json!({ "task": { "id": "t1", "requirement_ids": [] } }),
    );

    assert_eq!(p.links("t1", "requirement"), Vec::<String>::new());
}

// -- a task file with a status this binary does not know --

/// `FR-1` implemented by the done task `t1`, whose file then gets the status
/// `wip`.
fn with_unknown_status() -> Project {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.task("t1", "done");
    p.link_by_hand("t1", "aa", "FR-1");
    p.server.ok(REPAIR, json!({}));
    let file = p.task_file("t1");
    std::fs::rename(&file, file.with_file_name("_task.wip.json")).unwrap();
    p
}

#[test]
fn a_task_with_an_unknown_status_is_unreadable_not_absent() {
    let mut p = with_unknown_status();
    let before = p.doc_bytes("aa");

    let repaired = p.server.call(REPAIR, json!({}));

    assert_eq!(p.doc_bytes("aa"), before, "{repaired}");
    assert_mentions(&warnings(&repaired), &["_task.wip.json", "status"]);
    let lint = p.server.call(LINT, json!({ "rules": ["dev_stage_drift"] }));
    assert_eq!(lint["exit_code"], 2, "{lint}");
}

#[test]
fn ordinary_extra_files_in_a_task_directory_are_not_reported() {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.task("t1", "todo");
    for name in [
        "notes.md",
        "data.json",
        "_task.json",
        "_task.todo.json.bak",
        "._task.todo.json.tmp.1.0",
        // Beside the task file, another name is not the task.
        "_task.backup.json",
    ] {
        std::fs::write(p.task_dir("t1").join(name), b"x").unwrap();
    }
    // A directory holding no task file at all.
    std::fs::create_dir(p.task_dir("t1").join("assets")).unwrap();
    std::fs::write(p.task_dir("t1").join("assets").join("a.json"), b"{}").unwrap();

    let repaired = p.server.call(REPAIR, json!({}));

    assert_eq!(repaired["warnings"], json!([]), "{repaired}");
}

// -- a failed task write says what was already changed --

#[cfg(unix)]
#[test]
fn a_failed_task_write_says_the_document_changed_and_a_retry_finishes_it() {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.task("t1", "done");
    let link = json!({ "ops": [{ "op": "link", "item": "FR-1", "task": "t1" }] });

    let mode = Mode::read_only_dir(p.task_dir("t1"));
    let response = p.server.call_text("handoff_trace_update", link.clone());
    drop(mode);

    let text = response.unwrap_or_else(|e| e);
    assert_mentions(
        &text,
        &["documents were updated", "retry", "repair_task_ids"],
    );
    assert_eq!(p.sub("aa", "FR-1")["task_ids"], json!(["t1"]));

    p.server.ok("handoff_trace_update", link);
    assert_eq!(p.links("t1", "requirement"), [p.doc_id("aa")]);
    assert_eq!(p.sub("aa", "FR-1")["dev_stage"], "implemented");
}

// -- a new link must not go to the only copy that happens to be readable --

/// Two copies of `FR-1` with `t1` on `bb`'s, the todo task `t2`, and `bb`
/// unreadable.
#[cfg(unix)]
fn with_the_linked_copy_unread() -> (Project, String, Mode) {
    let mut p = Project::with_two_copies();
    p.task("t2", "todo");
    let bb = p.doc_id("bb");
    let hidden = p.hide("bb");
    (p, bb, hidden)
}

#[cfg(unix)]
#[test]
fn linking_again_does_not_move_a_link_off_the_unread_document() {
    let (mut p, bb, _hidden) = with_the_linked_copy_unread();
    let before = p.doc_bytes("aa");

    let response = p.server.call(
        "handoff_trace_update",
        json!({ "ops": [{ "op": "link", "item": "FR-1", "task": "t1" }] }),
    );

    assert_eq!(p.links("t1", "requirement"), [bb], "{response}");
    assert_eq!(p.doc_bytes("aa"), before, "{response}");
    assert_eq!(response["applied"], json!([]), "{response}");
    assert_mentions(
        &warnings(&response),
        &["FR-1", "not linked", "t1", "bb", UNREAD],
    );
}

#[cfg(unix)]
#[test]
fn a_new_link_is_refused_while_another_task_links_the_requirement_in_an_unread_document() {
    let (mut p, _bb, _hidden) = with_the_linked_copy_unread();
    let before = p.doc_bytes("aa");

    let linked = p.server.call(
        "handoff_trace_update",
        json!({ "ops": [{ "op": "link", "item": "FR-1", "task": "t2" }] }),
    );
    let updated = p.server.ok(
        UPDATE,
        json!({ "task": { "id": "t2", "title": "renamed", "requirement_ids": ["FR-1"] } }),
    );
    let created = p.server.ok(
        UPDATE,
        json!({ "task": { "id": "t3", "title": "t3", "requirement_ids": ["FR-1"] } }),
    );

    assert_eq!(linked["applied"], json!([]), "{linked}");
    assert_mentions(
        &warnings(&linked),
        &["FR-1", "not linked", "t2", "bb", UNREAD],
    );
    for message in [&updated, &created] {
        assert_mentions(message, &["FR-1", "not linked", "bb", UNREAD]);
    }
    assert_eq!(p.stored_task("t2")["title"], "renamed");
    for task in ["t2", "t3"] {
        assert_eq!(p.links(task, "requirement"), Vec::<String>::new());
    }
    assert_eq!(p.doc_bytes("aa"), before);
}

#[cfg(unix)]
#[test]
fn a_refused_link_does_not_satisfy_the_guards_that_run_before_it() {
    let (mut p, _bb, _hidden) = with_the_linked_copy_unread();
    p.sandbox
        .append_config("[trace]\norphan_guard = \"block\"\n");
    let before = (p.doc_bytes("aa"), p.stored_task("t2"));

    let error = p.server.err(
        UPDATE,
        json!({ "task": { "id": "t2", "status": "done", "requirement_ids": ["FR-1"] } }),
    );
    let created = p.server.err(
        UPDATE,
        json!({ "task": { "id": "t3", "title": "t3", "status": "done",
                          "requirement_ids": ["FR-1"],
                          "schedule": { "estimate_hours": 1.0 } } }),
    );

    for message in [&error, &created] {
        assert_mentions(message, &["orphan_guard"]);
    }
    assert_eq!((p.doc_bytes("aa"), p.stored_task("t2")), before);
    assert!(!p.has_task("t3"), "{created}");
}

#[cfg(unix)]
#[test]
fn a_new_link_nothing_contradicts_is_made_and_says_it_could_not_be_checked() {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.doc("bb", &["FR-7"]);
    p.task("t1", "todo");
    let _hidden = p.hide("bb");

    let response = p.server.call(
        "handoff_trace_update",
        json!({ "ops": [{ "op": "link", "item": "FR-1", "task": "t1" }] }),
    );

    assert_eq!(p.links("t1", "requirement"), [p.doc_id("aa")], "{response}");
    assert_eq!(response["applied"].as_array().map(Vec::len), Some(1));
    assert_mentions(
        &warnings(&response),
        &["FR-1", "bb", "could not be checked"],
    );
}

// -- a task with an unknown status is not absent for a lookup by id --

/// Gives the file of `t2` the status `wip`.
fn hide_t2_behind_an_unknown_status(p: &mut Project) {
    let file = p.task_file("t2");
    std::fs::rename(&file, file.with_file_name("_task.wip.json")).unwrap();
    p.restart();
}

/// `t1` and `t2` linked to `aa`, then `t2`'s file gets an unknown status.
fn with_a_linked_task_of_unknown_status() -> Project {
    let mut p = with_two_tasks();
    let doc_id = p.doc_id("aa");
    p.server.ok(
        SAVE,
        json!({ "doc_id": doc_id, "add_task_ids": ["t1", "t2"] }),
    );
    hide_t2_behind_an_unknown_status(&mut p);
    p
}

#[test]
fn document_links_are_not_half_written_for_a_task_of_unknown_status() {
    let mut unlinked = with_two_tasks();
    hide_t2_behind_an_unknown_status(&mut unlinked);
    let linked = with_a_linked_task_of_unknown_status();

    for (mut p, key) in [(unlinked, "add_task_ids"), (linked, "remove_task_ids")] {
        let doc_id = p.doc_id("aa");
        let before = p.files();

        let error = p
            .server
            .err(SAVE, json!({ "doc_id": doc_id, key: ["t1", "t2"] }));

        assert_mentions(&error, &["t2", "_task.wip.json", "nothing was changed"]);
        assert_eq!(p.files(), before, "{key}");
    }
}

#[test]
fn deleting_a_document_names_the_task_of_unknown_status_it_could_not_unlink() {
    let mut p = with_a_linked_task_of_unknown_status();
    let doc_id = p.doc_id("aa");

    let response = p.server.call(DELETE, json!({ "doc_id": doc_id }));

    assert_eq!(p.links("t1", "doc"), Vec::<String>::new(), "{response}");
    assert_mentions(&warnings(&response), &["t2", "_task.wip.json"]);
}

#[test]
fn updating_a_task_of_unknown_status_does_not_create_a_second_one() {
    let mut p = with_a_linked_task_of_unknown_status();
    let before = p.files();

    let error = p.server.err(
        UPDATE,
        json!({ "task": { "id": "t2", "title": "again", "status": "todo" } }),
    );

    assert_mentions(&error, &["_task.wip.json", "status"]);
    assert_eq!(p.files(), before);
}

#[test]
fn a_parent_of_a_child_with_unknown_status_cannot_be_finished() {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.task("t1", "todo");
    p.server.ok(
        UPDATE,
        json!({ "parent_id": "t1", "task": { "title": "child" } }),
    );
    let child = std::fs::read_dir(p.task_dir("t1"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|path| path.is_dir())
        .expect("child directory");
    std::fs::rename(child.join("_task.todo.json"), child.join("_task.wip.json")).unwrap();
    p.restart();
    let claim = ["task", "claim", "--task-id", "t1", "--agent-id", "A"];
    assert_eq!(p.sandbox.cli(&claim).code, 0);
    let before = p.files();

    for args in [
        &["task", "update", "--id", "t1", "--status", "done"][..],
        &[
            "task",
            "release",
            "--task-id",
            "t1",
            "--agent-id",
            "A",
            "--revert-status",
            "done",
        ],
        &["task", "update", "--id", "t1", "--status", "skipped"],
    ] {
        let out = p.sandbox.cli(args);
        assert_eq!(out.code, 1, "{args:?}: {}{}", out.stdout, out.stderr);
        assert_mentions(&out.stdout, &["_task.wip.json", "unknown status"]);
    }
    assert_eq!(p.files(), before);
}

// -- a task write that fails after the checks before it --

/// Makes the next writes of the task file of `id` by the running server fail,
/// while the directory stays writable: a directory sits wherever the server
/// would create its temporary file.
fn block_task_writes(p: &Project, id: &str) {
    let file = p.task_file(id);
    let name = file.file_name().unwrap().to_string_lossy().to_string();
    for seq in 0..1000 {
        let tmp = format!(".{name}.tmp.{}.{seq}", p.server.pid());
        std::fs::create_dir(p.task_dir(id).join(tmp)).unwrap();
    }
}

#[test]
fn a_task_whose_link_write_fails_is_reported_and_not_listed() {
    let mut p = with_two_tasks();
    let doc_id = p.doc_id("aa");
    block_task_writes(&p, "t1");

    let response = p.server.call(
        SAVE,
        json!({ "doc_id": doc_id, "add_task_ids": ["t1", "t2"] }),
    );

    assert_mentions(
        &warnings(&response),
        &["could not update the document link of task t1"],
    );
    assert_eq!(p.links("t1", "doc"), Vec::<String>::new());
    assert_eq!(p.task_ids_of("aa"), json!(["t2"]), "{response}");
}

#[test]
fn a_task_whose_unlink_write_fails_stays_listed() {
    let mut p = with_two_tasks();
    let doc_id = p.doc_id("aa");
    p.server.ok(
        SAVE,
        json!({ "doc_id": doc_id, "add_task_ids": ["t1", "t2"] }),
    );
    p.restart();
    block_task_writes(&p, "t1");

    let response = p.server.call(
        SAVE,
        json!({ "doc_id": doc_id, "remove_task_ids": ["t1", "t2"] }),
    );

    assert_mentions(
        &warnings(&response),
        &["could not update the document link of task t1"],
    );
    assert_eq!(p.links("t1", "doc"), [doc_id], "{response}");
    assert_eq!(p.task_ids_of("aa"), json!(["t1"]), "{response}");
}

// -- the guards judge the link change that is actually written --

/// `FR-1` defined in `aa` and `bb`; the in-progress task `t1` links `aa`'s
/// copy.
#[cfg(unix)]
fn with_two_copies_linked_to_aa() -> Project {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.doc("bb", &["FR-1"]);
    p.task("t1", "in_progress");
    p.link_by_hand("t1", "aa", "FR-1");
    p
}

#[cfg(unix)]
fn review_without_requirements() -> Value {
    json!({ "task": { "id": "t1", "status": "review", "requirement_ids": [] } })
}

#[cfg(unix)]
#[test]
fn a_removal_that_would_be_refused_does_not_get_past_the_done_guard() {
    // `aa` unreadable, then both copies readable (the id is ambiguous and is
    // not unlinked either).
    for hide in [true, false] {
        let mut p = with_two_copies_linked_to_aa();
        p.sandbox.append_config("[trace]\ndone_guard = \"block\"\n");
        let _hidden = hide.then(|| p.hide("aa"));
        let before = (p.stored_task("t1"), p.doc_bytes("bb"));

        let kept = p.server.err(
            UPDATE,
            json!({ "task": { "id": "t1", "status": "review" } }),
        );
        let removing = p.server.err(UPDATE, review_without_requirements());

        for message in [&kept, &removing] {
            assert_mentions(message, &["done_guard"]);
        }
        assert_eq!(
            (p.stored_task("t1"), p.doc_bytes("bb")),
            before,
            "hide={hide}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_removal_that_is_refused_does_not_make_the_task_an_orphan() {
    let mut p = with_two_copies_linked_to_aa();
    p.sandbox
        .append_config("[trace]\norphan_guard = \"block\"\ndone_guard = \"off\"\n");
    let aa = p.doc_id("aa");
    let _hidden = p.hide("aa");

    let response = p.server.ok(UPDATE, review_without_requirements());

    assert_mentions(&response, &["[review]", "FR-1", "not unlinked", "aa"]);
    assert_eq!(p.links("t1", "requirement"), [aa]);
}

#[cfg(unix)]
#[test]
fn a_link_that_would_be_refused_has_no_blockers_for_the_done_guard() {
    let mut p = with_two_copies_linked_to_aa();
    p.task("t3", "in_progress");
    p.sandbox.append_config("[trace]\ndone_guard = \"block\"\n");
    let _hidden = p.hide("aa");

    let created = p.server.ok(
        UPDATE,
        json!({ "task": { "id": "t2", "title": "t2", "status": "done",
                          "requirement_ids": ["FR-1"],
                          "schedule": { "estimate_hours": 1.0 } } }),
    );
    let upserted = p.server.ok(
        UPDATE,
        json!({ "task": { "title": "auto", "status": "done", "requirement_ids": ["FR-1"],
                          "schedule": { "estimate_hours": 1.0 } } }),
    );
    let moved = p.server.ok(
        UPDATE,
        json!({ "task": { "id": "t3", "status": "done", "requirement_ids": ["FR-1"] } }),
    );

    for message in [&created, &upserted, &moved] {
        assert_mentions(message, &["[done]", "FR-1", "not linked", "aa"]);
    }
    for task in ["t2", "t3"] {
        assert_eq!(p.links(task, "requirement"), Vec::<String>::new());
    }
}

// -- an id the task already links to the readable copy is not a new link --

#[cfg(unix)]
#[test]
fn a_role_change_on_an_existing_link_is_not_refused() {
    let mut p = with_two_copies_linked_to_aa();
    p.task("t2", "todo");
    p.link_by_hand("t2", "bb", "FR-1");
    let (aa, bb) = (p.doc_id("aa"), p.doc_id("bb"));
    let _hidden = p.hide("aa");
    let role = |p: &Project, id: &str| p.stored_task(id)["task_links"][0]["role"].clone();

    // `t2` links the readable copy; `t1` the unread one.
    for (task, target) in [("t2", &bb), ("t1", &aa)] {
        let response = p.server.call(
            "handoff_trace_update",
            json!({ "ops": [{ "op": "link", "item": "FR-1", "task": task,
                              "role": "executes" }] }),
        );

        assert_eq!(
            response["applied"].as_array().map(Vec::len),
            Some(1),
            "{response}"
        );
        assert_eq!(role(&p, task), "executes", "{response}");
        assert_eq!(
            p.links(task, "requirement"),
            std::slice::from_ref(target),
            "{response}"
        );

        p.server.ok(
            UPDATE,
            json!({ "task": { "id": task, "requirement_ids": ["FR-1"],
                              "requirement_roles": { "FR-1": "implements" } } }),
        );
        assert_eq!(role(&p, task), "implements");
    }
}

// -- an import does not leave a link on one side only --

const IMPORT: &str = "handoff_doc_import";

fn import_arguments(task_ids: &[&str]) -> Value {
    json!({
        "analyzed": { "auto_resolved": [
            { "file": "one.md", "title": "one", "body": "# one\n" },
            { "file": "two.md", "title": "two", "body": "# two\n" },
        ], "proposed_tree": { "dir/": { "children": ["one.md", "two.md"] } } },
        "task_ids": task_ids,
    })
}

fn slugs(p: &mut Project) -> Vec<String> {
    p.server.call("handoff_doc_list", json!({}))["documents"]
        .as_array()
        .expect("documents")
        .iter()
        .map(|d| d["slug"].as_str().expect("slug").to_string())
        .collect()
}

#[test]
fn an_import_naming_a_task_that_cannot_be_read_writes_nothing() {
    let mut p = Project::empty();
    p.task("t2", "todo");
    p.task("t3", "todo");
    std::fs::write(p.task_file("t3"), b"{ not json").unwrap();
    let before = p.stored_task("t2");

    let error = p.server.err(IMPORT, import_arguments(&["t2", "t3"]));

    assert_mentions(&error, &["t3", "nothing was changed"]);
    assert_eq!(p.stored_task("t2"), before);
    assert_eq!(slugs(&mut p), Vec::<String>::new());
}

#[test]
fn an_import_lists_only_the_tasks_it_linked() {
    let mut p = Project::empty();
    p.task("t2", "todo");

    let response = p.server.call(IMPORT, import_arguments(&["t2", "t9"]));

    assert_mentions(&warnings(&response), &["t9"]);
    let slugs = slugs(&mut p);
    assert_eq!(slugs.len(), 3, "{slugs:?}");
    for slug in &slugs {
        assert_eq!(p.task_ids_of(slug), json!(["t2"]), "{slug}");
    }
    assert_eq!(p.links("t2", "doc").len(), 3);
}

#[test]
fn adding_a_listed_task_again_writes_its_missing_link() {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.task("t3", "todo");
    let doc_id = p.doc_id("aa");
    p.server
        .ok(SAVE, json!({ "doc_id": doc_id, "add_task_ids": ["t3"] }));
    let mut task = p.stored_task("t3");
    task["task_links"] = json!([]);
    std::fs::write(p.task_file("t3"), serde_json::to_vec_pretty(&task).unwrap()).unwrap();

    p.server
        .ok(SAVE, json!({ "doc_id": doc_id, "add_task_ids": ["t3"] }));

    assert_eq!(p.links("t3", "doc"), [doc_id]);
    assert_eq!(p.task_ids_of("aa"), json!(["t3"]));
}

// -- a save that keeps a link says what has to happen first --

#[cfg(unix)]
#[test]
fn removing_a_requirement_whose_link_is_kept_says_to_make_the_document_readable() {
    let mut p = with_two_copies_linked_to_aa();
    let doc_id = p.doc_id("bb");
    let aa = p.doc_id("aa");
    let _hidden = p.hide("aa");

    let response = p.server.call(
        SAVE,
        json!({ "doc_id": doc_id, "body": Project::body(&["FR-2"]) }),
    );

    assert_eq!(p.links("t1", "requirement"), [aa]);
    let text = response.to_string();
    assert_mentions(&text, &["REQUIREMENT_REMOVED", "readable", "aa"]);
    assert!(
        !text.contains("Use handoff_update_task(requirement_ids=[...]) to clean up"),
        "{text}"
    );
    assert!(!text.contains("until you remove it via"), "{text}");
}

#[cfg(unix)]
#[test]
fn a_preview_names_the_link_the_real_call_refuses() {
    let mut p = Project::with_two_copies();
    p.task("t2", "todo");
    p.doc("cc", &["FR-3"]);
    let before = p.files();
    let hidden = p.hide("bb");
    let ops = json!([
        { "op": "link", "item": "FR-1", "task": "t2" },
        { "op": "link", "item": "FR-3", "task": "t2" },
        { "op": "unlink", "item": "FR-1", "task": "t1" },
    ]);
    let refused = json!([
        { "op_index": 0, "op": "link", "task_id": "t2", "item": "FR-1" },
        { "op_index": 2, "op": "unlink", "task_id": "t1", "item": "FR-1" },
    ]);

    for flag in ["dry_run", "propose"] {
        let preview = p
            .server
            .call("handoff_trace_update", json!({ "ops": ops, flag: true }));
        assert_eq!(preview["refused"], refused, "{flag}: {preview}");
        assert_mentions(&warnings(&preview), &["FR-1", UNREAD]);
    }
    drop(hidden);
    assert!(p.files() == before, "a preview writes nothing");
    let _hidden = p.hide("bb");

    let real = p.server.call("handoff_trace_update", json!({ "ops": ops }));
    assert_eq!(real["refused"], refused, "{real}");
    assert_eq!(real["applied"].as_array().map(Vec::len), Some(1), "{real}");
}

#[cfg(unix)]
#[test]
fn a_refused_op_of_a_delta_stays_pending_and_applies_later() {
    let delta = "handoff_trace_delta";
    let mut p = Project::with_two_copies();
    p.task("t2", "todo");
    p.doc("cc", &["FR-3"]);
    let hidden = p.hide("bb");
    let created = p.server.call(
        delta,
        json!({ "action": "create", "ops": [
            { "op": "unlink", "item": "FR-1", "task": "t1" },
            { "op": "link", "item": "FR-3", "task": "t2" },
        ] }),
    );

    let applied = p.server.call(
        delta,
        json!({ "action": "apply", "delta_id": created["delta_id"] }),
    );
    assert_eq!(
        applied["applied"].as_array().map(Vec::len),
        Some(1),
        "{applied}"
    );
    assert_eq!(applied["refused"][0]["op_index"], 0, "{applied}");
    assert_eq!(applied["applied"][0]["op_index"], 1, "{applied}");
    let rest = applied["remainder_delta_id"].clone();
    assert!(rest.is_string(), "{applied}");

    // Still refused: the delta itself stays, nothing is marked as done.
    let again = p
        .server
        .call(delta, json!({ "action": "apply", "delta_id": rest }));
    assert_eq!(again["applied"], json!([]), "{again}");
    assert_eq!(again["remainder_delta_id"], rest, "{again}");
    let listed = p.server.call(delta, json!({ "action": "list" }));
    assert_eq!(
        listed["deltas"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );
    assert_eq!(p.links("t1", "requirement").len(), 1);

    drop(hidden);
    p.restart();
    // Two readable documents define FR-1 now; one is left to mean.
    p.server.ok(DELETE, json!({ "doc_id": "aa" }));
    let last = p.server.call(
        delta,
        json!({ "action": "apply", "delta_id": rest, "force": true }),
    );
    assert_eq!(last["applied"].as_array().map(Vec::len), Some(1), "{last}");
    assert!(last["remainder_delta_id"].is_null(), "{last}");
    assert!(p.links("t1", "requirement").is_empty());
}

#[test]
fn a_narrowed_lint_over_an_unparsable_document_has_no_verdict() {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    std::fs::write(p.doc_file("broken"), "---\nid: [\n---\n# X\n").unwrap();
    for (rules, code) in [
        ("dev_stage_drift", 2),
        ("orphan", 2),
        ("frontmatter_invalid", 1),
        ("orphan,frontmatter_invalid", 1),
    ] {
        let out = p
            .sandbox
            .cli(&["trace", "lint", "--rules", rules, "--fail-on", "warning"]);
        assert_eq!(out.code, code, "{rules}: {}", out.stdout);
    }

    // The same with --changed-only, once a file has changed.
    p.sandbox.git(&["init", "-q"]);
    p.sandbox.write("a.rs", "one");
    p.sandbox.git(&["add", "a.rs"]);
    p.sandbox.git(&["commit", "-qm", "x"]);
    let changed_only = |rules: &[&str]| {
        let args = [&["trace", "lint", "--changed-only"], rules].concat();
        p.sandbox.cli(&args).code
    };
    assert_eq!(changed_only(&[]), 0, "nothing to lint");
    p.sandbox.write("a.rs", "two");
    assert_eq!(changed_only(&[]), 2);
    assert_eq!(
        changed_only(&["--rules", "code_drift,frontmatter_invalid"]),
        1
    );
    // A rule switched off in the config reports nothing, asked for or not.
    p.sandbox
        .append_config("[trace.lint.rules]\nfrontmatter_invalid = \"off\"\n");
    let off = p
        .sandbox
        .cli(&["trace", "lint", "--rules", "orphan,frontmatter_invalid"]);
    assert_eq!(off.code, 2, "{}", off.stdout);
}

#[cfg(unix)]
#[test]
fn the_requirement_status_answers_when_its_summary_cannot_be_written() {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    let summary = p.sandbox.handoff().join("docs/_requirements_summary.json");
    std::fs::remove_file(&summary).unwrap();
    let _read_only = Mode::set(p.sandbox.handoff().join("docs"), 0o555);
    p.restart();

    let status = p.server.call("handoff_doc_req_status", json!({}));

    assert_eq!(status["total"], 1, "{status}");
    assert_eq!(status["warnings"][0]["code"], "DIAG-R003", "{status}");
    assert!(!summary.exists());
}

/// Two readable documents define `FR-1`: which one is meant cannot be told.
#[test]
fn a_link_to_an_ambiguous_id_is_refused_everywhere_and_stays_pending() {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.doc("bb", &["FR-1"]);
    p.doc("cc", &["FR-3"]);
    p.task("t1", "todo");
    let ops = json!([
        { "op": "link", "item": "FR-3", "task": "t1" },
        { "op": "link", "item": "FR-1", "task": "t1" },
    ]);
    let refused = json!([{ "op_index": 1, "op": "link", "task_id": "t1", "item": "FR-1" }]);

    let preview = p.server.call(
        "handoff_trace_update",
        json!({ "ops": ops, "dry_run": true }),
    );
    assert_eq!(preview["refused"], refused, "{preview}");
    let delta = p.server.call(
        "handoff_trace_delta",
        json!({ "action": "create", "ops": ops }),
    );
    assert_eq!(delta["refused"], refused, "{delta}");

    let applied = p.server.call(
        "handoff_trace_delta",
        json!({ "action": "apply", "delta_id": delta["delta_id"] }),
    );
    assert_eq!(applied["refused"], refused, "{applied}");
    assert!(applied["remainder_delta_id"].is_string(), "{applied}");
    let ambiguous = warnings(&applied).matches("ambiguous").count();
    assert_eq!(ambiguous, 1, "{applied}");
    assert_eq!(p.links("t1", "requirement").len(), 1);
}

/// A task that links one copy keeps it when the ID becomes ambiguous.
#[test]
fn a_link_the_task_has_already_is_not_refused_as_ambiguous() {
    let mut p = Project::empty();
    p.doc("aa", &["FR-1"]);
    p.task("t1", "todo");
    p.server.ok(
        UPDATE,
        json!({ "task": { "id": "t1", "requirement_ids": ["FR-1"] } }),
    );
    p.doc("bb", &["FR-1"]);
    let before = p.links("t1", "requirement");

    for role in [json!(null), json!("executes")] {
        let op = json!({ "op": "link", "item": "FR-1", "task": "t1", "role": role });
        let out = p
            .server
            .call("handoff_trace_update", json!({ "ops": [op] }));
        assert!(out["refused"].is_null(), "{out}");
        assert!(!warnings(&out).contains("not linked"), "{out}");
    }
    assert_eq!(p.links("t1", "requirement"), before);
    assert_eq!(p.stored_task("t1")["task_links"][0]["role"], "executes");
}
