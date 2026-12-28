//! Real-binary E2E for the two tracks of `handoff_roadmap(action: "next")`,
//! the plan's own work and the bugs (FR-RMAP-006, FR-RMAP-021, SPEC-RMAP-002,
//! SPEC-RMAP-008, SPEC-RMAP-017), the track it suggests, the Review Board
//! with `awaiting-merge`, and the counts by kind of `status` (FR-RMAP-007).

use serde_json::{json, Value};

use crate::roadmap_next_e2e::{
    batch, close, configure, listed, next, queued, resume, set, start, task, unapproved, warnings,
    Project, SAVE,
};
use crate::support::onboarding_e2e::{ids, Server};

fn bugs_batch(response: &Value) -> Vec<&str> {
    ids(&response["tracks"]["bugs"]["batch"])
}

fn bugs_queued(response: &Value) -> Vec<&str> {
    response["tracks"]["bugs"]["queued"]["ids"]
        .as_array()
        .unwrap_or_else(|| panic!("no bugs track: {response}"))
        .iter()
        .map(|id| id.as_str().expect("id"))
        .collect()
}

fn labelled(server: &mut Server, id: &str, items: &[&str], labels: &[&str]) {
    task(server, id, items, json!({ "labels": labels }));
}

fn relabel(server: &mut Server, id: &str, labels: &[&str]) {
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": id, "labels": labels } }),
    );
}

/// FR-RMAP-006 AC13 and AC18: a found bug runs beside the plan's work, and
/// `mainline` keeps a bug on the main track.
#[test]
fn bugs_run_beside_the_work_of_the_plan() {
    let mut p = Project::new();
    labelled(
        &mut p.server,
        "t1",
        &["PL-A-1"],
        &["bug", "found-during-loop"],
    );
    task(&mut p.server, "t2", &["PL-A-2"], json!({}));

    let got = next(&mut p.server, json!({}));
    assert_eq!(got["state"], "ready", "{got}");
    assert_eq!(batch(&got), ["t2"]);
    assert_eq!(bugs_batch(&got), ["t1"]);
    assert_eq!(got["tracks"]["bugs"]["batch"][0]["kind"], "bug");
    assert_eq!(got["tracks"]["bugs"]["batch"][0]["item"], "PL-A-1");
    assert!(
        !warnings(&got).contains("ROADMAP_BUGS_TRACK_PENDING"),
        "{got}"
    );

    labelled(&mut p.server, "t3", &["PL-A-2"], &["bug"]);
    labelled(&mut p.server, "t4", &["PL-A-2"], &["bug", "mainline"]);
    let got = next(&mut p.server, json!({}));
    assert_eq!(batch(&got), ["t2", "t4"], "{got}");
    assert_eq!(bugs_batch(&got), ["t1", "t3"]);

    // The CLI gives the same answer, tracks included.
    let out = p.cli(&[]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    assert_eq!(out.json(), got);
}

/// FR-RMAP-006 AC11 and AC17: an improvement is sorted out first, and goes to
/// the bugs track once the user takes `triage` off.
#[test]
fn a_sorted_out_improvement_goes_to_the_bugs_track() {
    let mut p = Project::new();
    labelled(
        &mut p.server,
        "t1",
        &["PL-A-1"],
        &["found-during-loop", "triage"],
    );
    task(&mut p.server, "t2", &["PL-A-2"], json!({}));
    let got = next(&mut p.server, json!({}));
    assert_eq!(listed(&got, "discovered", "t1")["kind"], "improvement");
    assert_eq!(batch(&got), ["t2"]);
    assert!(bugs_batch(&got).is_empty(), "{got}");

    relabel(&mut p.server, "t1", &["found-during-loop"]);
    let got = next(&mut p.server, json!({}));
    assert_eq!(batch(&got), ["t2"], "{got}");
    assert_eq!(bugs_batch(&got), ["t1"]);
    assert_eq!(got["discovered"], json!([]));
}

/// FR-RMAP-006 AC14 and AC15: the bugs track starts with what the plan's work
/// depends on, and goes on while the whole of `main` waits.
#[test]
fn the_bugs_track_starts_with_what_holds_the_plan_up() {
    let mut p = Project::new();
    labelled(&mut p.server, "t1", &["PL-A-1"], &["bug"]);
    task(
        &mut p.server,
        "t2",
        &["PL-A-2"],
        json!({ "labels": ["bug"], "priority": "low" }),
    );
    task(
        &mut p.server,
        "t3",
        &["PL-A-1"],
        json!({ "labels": ["bug"], "priority": "high" }),
    );
    task(
        &mut p.server,
        "t4",
        &["PL-A-1"],
        json!({ "dependencies": ["t2"] }),
    );
    let got = next(&mut p.server, json!({ "limit": 2 }));
    assert_eq!(bugs_batch(&got), ["t2", "t3"], "{got}");
    assert_eq!(bugs_queued(&got), ["t1"]);
    assert_eq!(got["tracks"]["bugs"]["queued"]["count"], 1);
    assert!(batch(&got).is_empty());
    assert_eq!(listed(&got, "blocked", "t4")["reason"], "dependency");
    assert_eq!(got["state"], "ready");

    set(&mut p.server, "t4", "review");
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["state"], "ready", "{got}");
    // A task in review is unfinished, so what it depends on still leads.
    assert_eq!(bugs_batch(&got), ["t2", "t3", "t1"]);
    assert!(batch(&got).is_empty() && resume(&got).is_empty());
    assert_eq!(listed(&got, "waiting", "t4")["reason"], "review");

    set(&mut p.server, "t3", "in_progress");
    let got = next(&mut p.server, json!({}));
    assert_eq!(ids(&got["tracks"]["bugs"]["resume"]), ["t3"], "{got}");
    assert!(resume(&got).is_empty());
}

/// FR-RMAP-021 AC6 and AC7: `first` puts bugs behind rework and before the
/// plan's work, `after` behind all of it unless that work depends on them.
/// With neither kind on the bugs track there is none.
#[test]
fn first_and_after_keep_the_bugs_on_the_main_track() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    labelled(&mut p.server, "t2", &["PL-A-2"], &["rework"]);
    labelled(&mut p.server, "t3", &["PL-A-2"], &["bug"]);
    configure(
        &mut p.server,
        "alpha",
        json!({ "found_bugs": "first", "found_improvements": "first" }),
    );
    let got = next(&mut p.server, json!({}));
    assert!(got["tracks"].get("bugs").is_none(), "{got}");
    assert!(got.get("suggested_track").is_none(), "{got}");
    assert_eq!(batch(&got), ["t2"]);
    assert_eq!(queued(&got), ["t3", "t1"]);
    set(&mut p.server, "t2", "done");
    let got = next(&mut p.server, json!({}));
    assert_eq!(batch(&got), ["t3"], "{got}");
    assert_eq!(queued(&got), ["t1"]);

    configure(
        &mut p.server,
        "alpha",
        json!({ "found_bugs": "after", "found_improvements": "after" }),
    );
    labelled(&mut p.server, "t4", &["PL-A-2"], &["bug"]);
    task(
        &mut p.server,
        "t5",
        &["PL-A-1"],
        json!({ "dependencies": ["t4"] }),
    );
    let got = next(&mut p.server, json!({}));
    assert!(got["tracks"].get("bugs").is_none(), "{got}");
    // The bug the plan needs comes first; the other one waits at the back.
    assert_eq!(batch(&got), ["t4"]);
    assert_eq!(queued(&got), ["t1", "t3"]);
}

/// FR-RMAP-021 AC5 and AC9: a bug waiting for its merge holds the work up with
/// that reason, and lets it through once merged.
#[test]
fn a_bug_waiting_for_its_merge_holds_the_work_up_until_merged() {
    let mut p = Project::new();
    labelled(&mut p.server, "t1", &["PL-A-1"], &["bug"]);
    task(
        &mut p.server,
        "t2",
        &["PL-A-1"],
        json!({ "dependencies": ["t1"] }),
    );
    task(&mut p.server, "t3", &["PL-A-2"], json!({}));
    set(&mut p.server, "t3", "done");
    server_review_awaiting_merge(&mut p.server, "t1", &["bug"]);

    let got = next(&mut p.server, json!({}));
    assert_eq!(got["state"], "merge_needed", "{got}");
    assert_eq!(got["merge_recommended"], true);
    assert_eq!(listed(&got, "waiting", "t1")["reason"], "merge");
    let blocked = listed(&got, "blocked", "t2");
    assert_eq!(blocked["reason"], "dependency");
    assert_eq!(blocked["dependencies"][0]["awaiting_merge"], true);
    assert!(batch(&got).is_empty() && bugs_batch(&got).is_empty());

    relabel(&mut p.server, "t1", &["bug"]);
    set(&mut p.server, "t1", "done");
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["state"], "ready", "{got}");
    assert_eq!(batch(&got), ["t2"]);
    assert_eq!(got["merge_recommended"], false);
}

/// The way a worktree closes a task: status and label in one call.
fn server_review_awaiting_merge(server: &mut Server, id: &str, labels: &[&str]) {
    let mut all = labels.to_vec();
    all.push("awaiting-merge");
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": id, "status": "review", "labels": all,
                          "schedule": { "estimate_hours": 1 } } }),
    );
}

/// FR-RMAP-021 AC10: a task waiting for its merge gets no review item; one
/// that waits for the user does.
#[test]
fn a_task_awaiting_merge_is_not_put_on_the_review_board() {
    let mut p = Project::new();
    labelled(&mut p.server, "t1", &["PL-A-1"], &["bug"]);
    task(&mut p.server, "t2", &["PL-A-1"], json!({}));
    set(&mut p.server, "t1", "in_progress");
    server_review_awaiting_merge(&mut p.server, "t1", &["bug"]);
    let board = p.sandbox.handoff().join("review_board.md");
    let text = std::fs::read_to_string(&board).unwrap_or_default();
    assert!(!text.contains("task_id: t1"), "{text}");

    // Merged: nothing to resolve either.
    set(&mut p.server, "t1", "done");
    let decisions = p.sandbox.handoff().join("review_board_decisions.md");
    let text = std::fs::read_to_string(decisions).unwrap_or_default();
    assert!(!text.contains("task t1:"), "{text}");

    set(&mut p.server, "t2", "review");
    let text = std::fs::read_to_string(&board).expect("board");
    assert!(text.contains("task_id: t2"), "{text}");
}

/// FR-RMAP-021 AC10 on the other path of SPEC-RMAP-017: the label is added to
/// a task that already waits for review, so its pending item goes.
#[test]
fn a_task_in_review_that_starts_to_await_merge_leaves_the_review_board() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    set(&mut p.server, "t1", "review");
    let board = p.sandbox.handoff().join("review_board.md");
    let decisions = p.sandbox.handoff().join("review_board_decisions.md");
    let items = || {
        let text = std::fs::read_to_string(&board).expect("board");
        text.matches("task_id: t1").count()
    };
    let superseded = || {
        let text = std::fs::read_to_string(&decisions).unwrap_or_default();
        text.matches("resolution: superseded (task t1:").count()
    };
    assert_eq!(items(), 1);

    relabel(&mut p.server, "t1", &["awaiting-merge"]);
    assert_eq!((items(), superseded()), (0, 1));

    // Without the label it waits for the user again.
    relabel(&mut p.server, "t1", &[]);
    assert_eq!((items(), superseded()), (1, 1));

    // Any other label leaves the item alone.
    relabel(&mut p.server, "t1", &["ux"]);
    assert_eq!((items(), superseded()), (1, 1));
}

/// The next session: it takes over the scope, does the suggested track, and
/// records it when it closes.
fn session_takes(p: &mut Project, extra: Value) -> String {
    let session = start(&mut p.server, extra);
    let got = next(&mut p.server, json!({ "session_id": session }));
    let track = got["suggested_track"]
        .as_str()
        .unwrap_or_else(|| panic!("no suggestion: {got}"))
        .to_string();
    p.server.ok(
        SAVE,
        json!({ "summary": "did one side", "session_status": "active",
                "session_id": session, "track": track }),
    );
    close(&mut p.server, &session);
    track
}

/// FR-RMAP-021 `alternate`, AC1: sessions that carry nothing over in their
/// context go from one track to the other.
#[test]
fn the_suggested_track_alternates_from_session_to_session() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    labelled(&mut p.server, "t2", &["PL-A-1"], &["bug"]);
    assert_eq!(next(&mut p.server, json!({}))["suggested_track"], "main");

    let tracks = [
        session_takes(&mut p, json!({ "plan_scope": [{ "doc_id": "alpha" }] })),
        session_takes(&mut p, json!({})),
        session_takes(&mut p, json!({})),
        session_takes(&mut p, json!({})),
    ];
    assert_eq!(tracks, ["main", "bugs", "main", "bugs"]);

    // A session that has taken no track yet says nothing: the last closed one
    // still counts.
    let session = start(&mut p.server, json!({}));
    let got = next(&mut p.server, json!({ "session_id": session }));
    assert_eq!(got["suggested_track"], "main", "{got}");
    // The same without saying who asks.
    assert_eq!(p.cli(&[]).json()["suggested_track"], "main");

    // Nothing to do on the side whose turn it is: go on with the other one.
    set(&mut p.server, "t1", "done");
    let got = next(&mut p.server, json!({ "session_id": session }));
    assert_eq!(got["suggested_track"], "bugs", "{got}");
}

/// With an approval, each track offers only what it covers.
#[test]
fn an_approval_holds_on_the_bugs_track_too() {
    let (mut p, _) = Project::approved(|server| {
        task(server, "t1", &["PL-A-1"], json!({}));
    });
    // An improvement found later is not covered; a bug is (`parallel`).
    labelled(&mut p.server, "t2", &["PL-A-1"], &["found-during-loop"]);
    labelled(&mut p.server, "t3", &["PL-A-1"], &["bug"]);
    let got = next(&mut p.server, json!({}));
    assert_eq!(got["approval"]["valid"], true, "{got}");
    assert_eq!(batch(&got), ["t1"]);
    assert_eq!(bugs_batch(&got), ["t3"]);
    assert_eq!(bugs_queued(&got), ["t2"]);
    assert_eq!(unapproved(&got), ["t2"]);
}

/// FR-RMAP-007 AC7: the counts of the plan's work, of bugs and of
/// improvements are apart, and found issues do not move the first.
#[test]
fn status_counts_found_issues_apart_from_the_work_of_the_plan() {
    let mut p = Project::new();
    task(&mut p.server, "t1", &["PL-A-1"], json!({}));
    task(&mut p.server, "t2", &["PL-A-2"], json!({}));
    set(&mut p.server, "t1", "done");
    let status = |server: &mut Server| {
        server.call(
            "handoff_roadmap",
            json!({ "action": "status", "all": true }),
        )["plans"][0]["task_progress"]
            .clone()
    };
    assert_eq!(
        status(&mut p.server)["mainline"],
        json!({ "done": 1, "total": 2 })
    );

    labelled(&mut p.server, "t3", &["PL-A-1"], &["bug"]);
    labelled(&mut p.server, "t4", &["PL-A-2"], &["found-during-loop"]);
    labelled(&mut p.server, "t5", &["PL-A-2"], &["review-followup"]);
    assert_eq!(
        status(&mut p.server),
        json!({
            "mainline": { "done": 1, "total": 2 },
            "bug": { "done": 0, "total": 1 },
            "improvement": { "done": 0, "total": 2 },
        })
    );
    let out = p
        .sandbox
        .cli(&["roadmap", "status", "--all", "--format", "markdown"]);
    assert!(
        out.stdout
            .contains("Tasks: mainline 1/2, bug 0/1, improvement 0/2"),
        "{}",
        out.stdout
    );
}
