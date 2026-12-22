//! Real-binary E2E for `dev_stage` / `SubItem.task_ids` under several server
//! processes sharing one `.handoff/`, for requirements whose stable_id is
//! defined in more than one document, and for documents the repair cannot
//! read.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{snapshot, Sandbox, Server};

const REPAIR: &str = "handoff_doc_repair_task_ids";
const LINT: &str = "handoff_trace_lint";

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn new() -> Self {
        let sandbox = Sandbox::initialized("");
        let server = sandbox.server();
        Self { sandbox, server }
    }

    fn save_requirements(&mut self, slug: &str, item: &str) -> String {
        let saved = self.server.call(
            "handoff_doc_save",
            json!({ "slug": slug, "title": slug, "layer": "requirement",
                    "body": format!("# {slug}\n\n### {item} Item\n\nBody.\n") }),
        );
        saved["doc_id"].as_str().expect("doc_id").to_string()
    }

    fn task(&mut self, id: &str, status: &str, requirement: Option<&str>) {
        let mut task = json!({ "id": id, "title": id, "status": status,
                               "schedule": { "estimate_hours": 1.0 } });
        if let Some(r) = requirement {
            task["requirement_ids"] = json!([r]);
        }
        self.server
            .ok("handoff_update_task", json!({ "task": task }));
    }

    fn sub_item(&mut self, slug: &str) -> Value {
        let status = self.server.call(
            "handoff_doc_verify_status",
            json!({ "doc_id": slug, "include_items": true }),
        );
        status["items"]
            .as_array()
            .expect("items")
            .iter()
            .flat_map(|i| i["sub_items"].as_array().expect("sub_items"))
            .next()
            .unwrap_or_else(|| panic!("no sub_item in {status}"))
            .clone()
    }

    fn stage(&mut self, slug: &str) -> String {
        self.sub_item(slug)["dev_stage"]
            .as_str()
            .unwrap_or("not_started")
            .to_string()
    }

    fn drift(&mut self) -> Vec<Value> {
        self.server
            .call(LINT, json!({ "rules": ["dev_stage_drift"] }))["findings"]
            .as_array()
            .expect("findings")
            .clone()
    }

    fn task_file(&self, task_id: &str) -> PathBuf {
        let prefix = format!("{task_id}-");
        let dir = std::fs::read_dir(self.sandbox.handoff().join("tasks"))
            .expect("tasks dir")
            .map(|e| e.expect("entry").path())
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
            })
            .unwrap_or_else(|| panic!("no directory for task {task_id}"));
        std::fs::read_dir(dir)
            .expect("task dir")
            .map(|e| e.expect("entry").path())
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("_task."))
            })
            .expect("task file")
    }

    fn lock_file(&self) -> PathBuf {
        self.sandbox.handoff().join("docs.lock")
    }
}

fn wait_for(path: &Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "{} never appeared",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The bulk update's done guard loads the corpus before the task writes; a
/// second server changes a linked task while they are still running.
#[test]
fn a_bulk_update_does_not_keep_a_value_another_server_made_stale() {
    const FILLERS: usize = 120;
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    p.save_requirements("filler", "FR-9");
    p.task("a", "todo", Some("FR-1"));
    p.task("b", "done", Some("FR-1"));
    for i in 0..FILLERS {
        p.task(&format!("f{i}"), "todo", Some("FR-9"));
    }
    let f0_done = p.task_file("f0").with_file_name("_task.done.json");

    let mut updates: Vec<Value> = (0..FILLERS)
        .map(|i| json!({ "task_id": format!("f{i}"), "status": "done" }))
        .collect();
    updates.push(json!({ "task_id": "a", "status": "in_progress" }));

    let mut a = p.sandbox.server();
    let mut b = p.sandbox.server();
    std::thread::scope(|s| {
        s.spawn(|| a.ok("handoff_bulk_update_tasks", json!({ "updates": updates })));
        wait_for(&f0_done);
        b.ok(
            "handoff_update_task",
            json!({ "task": { "id": "b", "status": "todo" } }),
        );
    });

    assert_eq!(p.stage("reqs"), "in_progress");
    assert_eq!(p.drift(), Vec::<Value>::new());
}

#[test]
fn links_added_by_several_servers_at_once_are_all_kept() {
    const SERVERS: usize = 4;
    for round in 0..5 {
        let mut p = Project::new();
        p.save_requirements("reqs", "FR-1");
        let ids: Vec<String> = (0..SERVERS).map(|i| format!("t{i}")).collect();
        for id in &ids {
            p.task(id, "todo", None);
        }
        let mut servers: Vec<Server> = ids.iter().map(|_| p.sandbox.server()).collect();
        std::thread::scope(|s| {
            for (server, id) in servers.iter_mut().zip(&ids) {
                s.spawn(move || {
                    server.ok(
                        "handoff_update_task",
                        json!({ "task": { "id": id, "requirement_ids": ["FR-1"] } }),
                    )
                });
            }
        });

        assert_eq!(p.sub_item("reqs")["task_ids"], json!(ids), "round {round}");
    }
}

#[test]
fn a_document_write_waits_for_the_holder_of_the_documents_lock() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    p.task("t0", "todo", None);
    let holder = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(p.lock_file())
        .unwrap();
    fs2::FileExt::lock_exclusive(&holder).unwrap();
    let mut other = p.sandbox.server();

    std::thread::scope(|s| {
        let link = s.spawn(|| {
            other.ok(
                "handoff_update_task",
                json!({ "task": { "id": "t0", "requirement_ids": ["FR-1"] } }),
            )
        });
        std::thread::sleep(Duration::from_millis(500));
        let finished_while_locked = link.is_finished();
        // What a killed holder leaves behind: the file, without the lock.
        drop(holder);
        link.join().unwrap();
        assert!(!finished_while_locked, "the link ignored the lock");
    });

    assert!(p.lock_file().exists());
    assert_eq!(p.sub_item("reqs")["task_ids"], json!(["t0"]));
}

#[test]
fn lint_and_dry_run_do_not_create_the_lock_file() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    p.task("t0", "done", Some("FR-1"));
    std::fs::remove_file(p.lock_file()).expect("a write leaves the lock file");

    p.server.call(LINT, json!({}));
    p.server.call(REPAIR, json!({ "dry_run": true }));

    assert!(!p.lock_file().exists());
}

// ---- duplicate stable_ids ----

/// `FR-1` defined in `reqs` (linked by task `t0`) and again in `copy`.
fn with_duplicate() -> (Project, String, String) {
    let mut p = Project::new();
    let reqs = p.save_requirements("reqs", "FR-1");
    p.task("t0", "todo", Some("FR-1"));
    let copy = p.save_requirements("copy", "FR-1");
    (p, reqs, copy)
}

#[test]
fn a_duplicated_requirement_is_derived_only_in_the_document_the_link_targets() {
    let (mut p, reqs, _copy) = with_duplicate();

    let out = p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t0", "status": "done" } }),
    );

    assert!(!out.contains("not recomputed"), "{out}");
    assert_eq!(p.stage("reqs"), "implemented");
    assert_eq!(p.stage("copy"), "not_started");
    assert_eq!(p.drift(), Vec::<Value>::new(), "doc {reqs}");
    let repair = p.server.call(REPAIR, json!({}));
    assert_eq!(repair["dev_stage_changes"], json!([]), "{repair}");
    assert_eq!(p.stage("copy"), "not_started");
    assert_eq!(p.sub_item("reqs")["task_ids"], json!(["t0"]));
    assert_eq!(p.sub_item("copy")["task_ids"], json!([]));
    let lint = p.server.call(LINT, json!({ "rules": ["task_ids_drift"] }));
    assert_eq!(lint["findings"], json!([]), "{lint}");
}

#[test]
fn drift_and_repair_of_a_duplicated_requirement_name_the_document() {
    let (mut p, reqs, _copy) = with_duplicate();
    let todo = p.task_file("t0");
    std::fs::rename(&todo, todo.with_file_name("_task.done.json")).unwrap();

    let drift = p.drift();
    assert_eq!(drift.len(), 1, "{drift:?}");
    assert_eq!(drift[0]["doc"], "reqs");

    let preview = p.server.call(REPAIR, json!({ "dry_run": true }));
    assert_eq!(
        preview["dev_stage_changes"],
        json!([{ "doc_id": reqs, "stable_id": "FR-1",
                 "from": "not_started", "to": "implemented" }])
    );
    p.server.call(REPAIR, json!({}));
    assert_eq!(p.stage("reqs"), "implemented");
    assert_eq!(p.stage("copy"), "not_started");
}

#[test]
fn a_link_targeting_none_of_the_duplicates_is_left_alone_and_reported() {
    let (mut p, _reqs, _copy) = with_duplicate();
    let file = p.task_file("t0");
    let mut task: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    task["task_links"][0]["target"] = json!("doc-gone");
    std::fs::write(&file, task.to_string()).unwrap();

    let out = p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t0", "status": "done" } }),
    );

    assert!(
        out.contains("dev_stage of FR-1 was not recomputed"),
        "{out}"
    );
    assert_eq!(p.stage("reqs"), "not_started");
    assert_eq!(p.stage("copy"), "not_started");
    assert_eq!(p.drift(), Vec::<Value>::new());
    let repair = p.server.call(REPAIR, json!({}));
    assert_eq!(repair["dev_stage_changes"], json!([]), "{repair}");
    assert_eq!(repair["sub_items_changed"], 0, "{repair}");
}

/// The unfinished task implements the other document's `FR-1`, so it must not
/// hold back the suggestion for the plan's.
#[test]
fn plan_update_needed_counts_only_tasks_linked_to_the_plans_own_item() {
    let mut p = Project::new();
    p.server.call(
        "handoff_doc_save",
        json!({ "slug": "plan", "title": "plan", "doc_type": "plan",
                "layer": "basic_spec",
                "body": "# plan\n\n### FR-1 Item\n\nBody.\n" }),
    );
    p.task("planned", "todo", Some("FR-1"));
    let reqs = p.save_requirements("reqs", "FR-1");
    p.task("other", "todo", None);
    let read = |file: &Path| serde_json::from_str::<Value>(&std::fs::read_to_string(file).unwrap());
    let mut link = read(&p.task_file("planned")).unwrap()["task_links"][0].clone();
    link["target"] = json!(reqs);
    let file = p.task_file("other");
    let mut other = read(&file).unwrap();
    other["task_links"] = json!([link]);
    std::fs::write(&file, other.to_string()).unwrap();

    let out = p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "planned", "status": "done" } }),
    );

    assert_eq!(p.stage("plan"), "implemented");
    assert!(out.contains("plan_update_needed: "), "{out}");
}

/// A unique stable_id is matched whatever the link targets: a moved item keeps
/// working.
#[test]
fn a_unique_requirement_ignores_the_link_target() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    p.task("t0", "todo", Some("FR-1"));
    let file = p.task_file("t0");
    let text = std::fs::read_to_string(&file).unwrap();
    let mut task: Value = serde_json::from_str(&text).unwrap();
    task["task_links"][0]["target"] = json!("doc-gone");
    std::fs::write(&file, task.to_string()).unwrap();

    p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t0", "status": "done" } }),
    );

    assert_eq!(p.stage("reqs"), "implemented");
}

// ---- unreadable documents ----

#[test]
fn repair_and_its_preview_warn_about_unreadable_documents() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    std::fs::write(
        p.sandbox.handoff().join("docs/_doc.broken.md"),
        "---\nid: doc-broken\ntitle: [\n---\nbody\n",
    )
    .unwrap();

    for dry_run in [true, false] {
        let out = p.server.call(REPAIR, json!({ "dry_run": dry_run }));
        let warnings = out["warnings"].as_array().expect("warnings");
        assert_eq!(warnings.len(), 1, "{out}");
        assert!(warnings[0].as_str().unwrap().contains("broken"), "{out}");
    }
}

// ---- two files sharing a document id ----

/// Copies `docs/_doc.<slug>.md` next to itself, keeping the document id.
fn copy_document(p: &Project, slug: &str) {
    let docs = p.sandbox.handoff().join("docs");
    std::fs::copy(
        docs.join(format!("_doc.{slug}.md")),
        docs.join(format!("_doc.{slug}-copy.md")),
    )
    .unwrap();
}

#[test]
fn a_copied_document_file_does_not_stop_propagation() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    p.task("t0", "todo", Some("FR-1"));
    p.server.ok(
        "handoff_doc_save",
        json!({ "slug": "note", "title": "Note", "doc_type": "note", "body": "# n\n" }),
    );
    copy_document(&p, "note");

    let out = p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t0", "status": "done" } }),
    );

    assert!(!out.contains("propagation failed"), "{out}");
    assert_eq!(p.stage("reqs"), "implemented");
}

#[test]
fn a_copied_requirements_file_keeps_the_done_guard_warning() {
    let mut p = Project::new();
    p.sandbox.append_config("[trace]\ndone_guard = \"warn\"\n");
    p.save_requirements("reqs", "FR-1");
    p.task("t0", "todo", Some("FR-1"));
    copy_document(&p, "reqs");

    let out = p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t0", "status": "done" } }),
    );

    assert!(!out.contains("propagation failed"), "{out}");
    assert!(out.contains("done_guard"), "{out}");
}

// ---- a .handoff/ that cannot be written ----

#[cfg(unix)]
fn set_writable(dir: &Path, writable: bool) {
    use std::os::unix::fs::PermissionsExt;

    let mode = std::fs::metadata(dir).unwrap().permissions().mode();
    let mode = if writable {
        mode | 0o200
    } else {
        mode & !0o222
    };
    if writable {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    if dir.is_dir() {
        for entry in std::fs::read_dir(dir).unwrap() {
            set_writable(&entry.unwrap().path(), writable);
        }
    }
    if !writable {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn trace_report_and_slice_answer_on_a_read_only_handoff_dir() {
    for keep_lock_file in [false, true] {
        let mut p = Project::new();
        p.save_requirements("reqs", "FR-1");
        p.task("t0", "todo", Some("FR-1"));
        p.server.call("handoff_trace_report", json!({}));
        if !keep_lock_file {
            std::fs::remove_file(p.lock_file()).unwrap();
        }
        set_writable(&p.sandbox.handoff(), false);

        let slice = p
            .server
            .call_text("handoff_trace_slice", json!({ "item": "FR-1" }));
        let report = p.server.call_text("handoff_trace_report", json!({}));
        set_writable(&p.sandbox.handoff(), true);

        assert!(slice.is_ok(), "lock file {keep_lock_file}: {slice:?}");
        assert!(report.is_ok(), "lock file {keep_lock_file}: {report:?}");
    }
}

/// Holds the documents lock while `call` runs on another server; returns
/// whether the call finished before the lock was released.
fn finishes_while_locked(p: &Project, tool: &str, arguments: Value) -> bool {
    let holder = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(p.lock_file())
        .unwrap();
    fs2::FileExt::lock_exclusive(&holder).unwrap();
    let mut other = p.sandbox.server();
    std::thread::scope(|s| {
        let call = s.spawn(|| other.ok(tool, arguments));
        let start = Instant::now();
        while !call.is_finished() && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let finished = call.is_finished();
        drop(holder);
        call.join().unwrap();
        finished
    })
}

#[test]
fn trace_reads_with_nothing_to_write_do_not_wait_for_the_lock() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    p.task("t0", "todo", Some("FR-1"));
    p.server.call("handoff_trace_report", json!({}));

    let slice = json!({ "item": "FR-1" });
    assert!(finishes_while_locked(&p, "handoff_trace_slice", slice));
    assert!(finishes_while_locked(&p, "handoff_trace_report", json!({})));
}

#[test]
fn req_status_writes_its_summary_under_the_lock() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");

    assert!(!finishes_while_locked(
        &p,
        "handoff_doc_req_status",
        json!({})
    ));
}

// ---- membership comes from the task side ----

/// Removes `task_id` from the document's stored `task_ids` by hand.
fn drop_task_id(p: &Project, slug: &str, task_id: &str) {
    let path = p.sandbox.handoff().join(format!("docs/_doc.{slug}.md"));
    let text = std::fs::read_to_string(&path).unwrap();
    let edited: String = text
        .lines()
        .filter(|line| line.trim() != format!("- {task_id}"))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_ne!(edited, text, "{task_id} was not listed");
    std::fs::write(path, edited).unwrap();
}

#[test]
fn a_task_id_deleted_by_hand_does_not_change_what_propagation_derives() {
    for bulk in [false, true] {
        let mut p = Project::new();
        p.save_requirements("reqs", "FR-1");
        p.task("t1", "todo", Some("FR-1"));
        p.task("t2", "todo", Some("FR-1"));
        drop_task_id(&p, "reqs", "t2");

        if bulk {
            p.server.call(
                "handoff_bulk_update_tasks",
                json!({ "updates": [{ "task_id": "t1", "status": "done" }] }),
            );
        } else {
            p.task("t1", "done", None);
        }

        assert_eq!(p.stage("reqs"), "in_progress", "bulk {bulk}");
        assert_eq!(p.drift(), Vec::<Value>::new(), "bulk {bulk}");
    }
}

/// The task that changes is itself missing from `task_ids`, and links the
/// requirement together with a status change.
#[test]
fn an_unlisted_task_counts_for_its_own_status_and_link_changes() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    p.task("t1", "todo", Some("FR-1"));
    p.task("t2", "todo", None);
    drop_task_id(&p, "reqs", "t1");

    p.task("t1", "done", None);
    assert_eq!(p.stage("reqs"), "implemented");

    p.task("t2", "todo", Some("FR-1"));
    assert_eq!(p.stage("reqs"), "in_progress");
    assert_eq!(p.drift(), Vec::<Value>::new());
}

/// `t` is a prefix of the unreadable task's directory name, `t-x-t-x`.
#[test]
fn an_unreadable_task_with_a_similar_id_does_not_stop_propagation() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    p.task("t", "todo", Some("FR-1"));
    p.task("t-x", "todo", None);
    std::fs::write(p.task_file("t-x"), "{ broken").unwrap();

    let out = p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t", "status": "done" } }),
    );

    assert!(!out.contains("not recomputed"), "{out}");
    assert_eq!(p.stage("reqs"), "implemented");
}

#[test]
fn an_unreadable_linked_task_still_stops_propagation() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    p.task("t", "todo", Some("FR-1"));
    p.task("t-x", "todo", Some("FR-1"));
    std::fs::write(p.task_file("t-x"), "{ broken").unwrap();

    let out = p.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t", "status": "done" } }),
    );

    assert!(out.contains("not recomputed"), "{out}");
    assert_eq!(p.stage("reqs"), "not_started");
}

// ---- bounded wait for the lock ----

/// Holds the documents lock of `p` until dropped.
fn hold_lock(p: &Project) -> std::fs::File {
    let holder = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(p.lock_file())
        .unwrap();
    fs2::FileExt::lock_exclusive(&holder).unwrap();
    holder
}

fn impatient_server(p: &Project) -> Server {
    let mut command = p.sandbox.command();
    command.env("HANDOFF_DOCS_LOCK_TIMEOUT_MS", "200");
    Server::start(command, &p.sandbox.project)
}

fn assert_names_the_lock(text: &str, p: &Project) {
    for part in [
        "timed out",
        p.lock_file().to_str().unwrap(),
        "HANDOFF_DOCS_LOCK_TIMEOUT_MS",
    ] {
        assert!(text.contains(part), "lacks {part:?}: {text}");
    }
}

fn status_file(p: &Project, task_id: &str) -> String {
    p.task_file(task_id)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

#[test]
fn a_call_that_writes_documents_gives_up_before_writing_anything() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    p.task("t0", "todo", None);
    let mut server = impatient_server(&p);
    let holder = hold_lock(&p);
    let before = snapshot(&p.sandbox.handoff());

    let new_task = json!({ "id": "t9", "title": "t9", "status": "done",
                           "schedule": { "estimate_hours": 1.0 }, "requirement_ids": ["FR-1"] });
    for (tool, arguments) in [
        (
            "handoff_update_task",
            json!({ "task": { "id": "t0", "status": "done", "requirement_ids": ["FR-1"] } }),
        ),
        ("handoff_update_task", json!({ "task": new_task })),
        (
            "handoff_doc_save",
            json!({ "slug": "n", "title": "N", "body": "# n\n" }),
        ),
        (REPAIR, json!({})),
    ] {
        let error = server.err(tool, arguments);
        assert_names_the_lock(&error, &p);
    }

    assert!(
        snapshot(&p.sandbox.handoff()) == before,
        "something was written"
    );
    drop(holder);
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t0", "status": "done", "requirement_ids": ["FR-1"] } }),
    );
    assert_eq!(p.stage("reqs"), "implemented");
}

/// A status change is saved; only the recompute that follows it is skipped,
/// and the answer says so.
#[test]
fn a_status_change_is_kept_and_reported_when_propagation_times_out() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    p.task("t0", "todo", Some("FR-1"));
    p.task("t1", "todo", Some("FR-1"));
    p.task("t2", "todo", Some("FR-1"));
    let mut server = impatient_server(&p);
    let holder = hold_lock(&p);

    let update = server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t0", "status": "done" } }),
    );
    let bulk = server.ok(
        "handoff_bulk_update_tasks",
        json!({ "updates": [{ "task_id": "t1", "status": "done" }] }),
    );
    let claim = server.ok(
        "handoff_claim_task",
        json!({ "task_id": "t2", "session_id": "s" }),
    );
    drop(holder);

    for answer in [&update, &bulk, &claim] {
        for part in ["dev_stage propagation failed", "docs.lock", REPAIR] {
            assert!(answer.contains(part), "lacks {part:?}: {answer}");
        }
    }
    assert_eq!(status_file(&p, "t0"), "_task.done.json");
    assert_eq!(status_file(&p, "t1"), "_task.done.json");
    assert_eq!(status_file(&p, "t2"), "_task.in_progress.json");
    assert_eq!(p.stage("reqs"), "not_started");
    p.server.call(REPAIR, json!({}));
    assert_eq!(p.stage("reqs"), "in_progress");
}

/// The guard only reads, so a stuck lock must not hide its warning. Roles
/// without `requirement_ids` change no link, so they do not need the lock.
#[test]
fn the_done_guard_still_warns_when_propagation_times_out() {
    let mut p = Project::new();
    p.sandbox.append_config("[trace]\ndone_guard = \"warn\"\n");
    p.save_requirements("reqs", "FR-1");
    p.task("t0", "todo", Some("FR-1"));
    let mut server = impatient_server(&p);
    let holder = hold_lock(&p);

    let out = server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t0", "status": "done",
                          "requirement_roles": { "FR-1": "implements" } } }),
    );
    drop(holder);

    assert!(out.contains("dev_stage propagation failed"), "{out}");
    assert!(out.contains("done_guard: task t0"), "{out}");
    assert!(!out.contains("retry"), "{out}");
    assert_eq!(status_file(&p, "t0"), "_task.done.json");
}

#[test]
fn req_status_answers_without_the_summary_cache_when_the_lock_is_stuck() {
    let mut p = Project::new();
    p.save_requirements("reqs", "FR-1");
    let mut server = impatient_server(&p);
    let holder = hold_lock(&p);

    let status = server.call("handoff_doc_req_status", json!({}));

    drop(holder);
    assert_eq!(status["total"], 1, "{status}");
}
