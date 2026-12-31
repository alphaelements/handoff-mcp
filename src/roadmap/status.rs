//! The progress of the plans (SPEC-RMAP-009). Pure: it counts what an already
//! built [`Roadmap`] says, so that `handoff_roadmap status` and every other
//! tool that reports progress show the same numbers.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, FixedOffset};
use serde::Serialize;
use serde_json::Value;

use super::health::off_roadmap_tasks;
use super::next::USER_ACTION_LABEL;
use super::selector::{ScopePart, ScopeRef};
use super::{Roadmap, TaskKind};
use crate::storage::tasks::TaskIndex;

/// Sessions listed per plan, the newest ones.
pub const SESSIONS_PER_PLAN: usize = 10;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    pub done: usize,
    pub total: usize,
}

/// Counted tasks by kind. The progress of the plan itself is `mainline`
/// (rework included), so issues found on the way do not lower it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct TaskProgress {
    pub mainline: Tally,
    pub bug: Tally,
    pub improvement: Tally,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ItemProgress {
    pub total: usize,
    pub complete: usize,
}

/// The progress of one plan in short.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanSummary {
    pub doc_id: String,
    pub slug: String,
    pub title: String,
    pub state: &'static str,
    pub item_progress: ItemProgress,
    pub task_progress: TaskProgress,
}

/// Where the counted tasks of an item stand. Each is in exactly one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub done: usize,
    pub in_progress: usize,
    pub review: usize,
    /// Unfinished and labelled `user-action`, whatever the status.
    pub user_action: usize,
    pub todo: usize,
    /// Blocked, and any status that is none of the above.
    pub blocked: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemStatus {
    pub id: String,
    pub title: String,
    pub order: Option<u32>,
    pub milestone: Option<String>,
    pub open: bool,
    pub complete: bool,
    pub counts: Counts,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<String>,
    /// Of these, what nobody has made a task for yet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// Unfinished tasks for what it covers that are not on it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outside_tasks: Vec<super::OutsideTask>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Hours {
    pub estimate: f64,
    pub actual: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanStatus {
    #[serde(flatten)]
    pub summary: PlanSummary,
    pub hours: Hours,
    pub items: Vec<ItemStatus>,
}

/// The unfinished tasks no open item holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct OffRoadmapSummary {
    pub count: usize,
    pub task_ids: Vec<String>,
}

/// What a session is listed by.
#[derive(Debug, Clone)]
pub struct SessionFacts {
    pub id: String,
    /// `None` for a session that has not ended.
    pub ended_at: Option<String>,
    /// What "newest" goes by.
    pub age: Option<DateTime<FixedOffset>>,
    pub summary: String,
    pub track: Option<String>,
    /// The plan scope it recorded.
    pub scope: Vec<ScopeRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionRow {
    pub id: String,
    pub ended_at: Option<String>,
    pub summary: String,
    pub track: Option<String>,
    pub done_task_ids: Vec<String>,
}

/// The tasks of a tree by id, for what [`Roadmap`] does not keep of them.
pub fn tasks_by_id(tree: &[TaskIndex]) -> HashMap<&str, &TaskIndex> {
    fn add<'a>(tree: &'a [TaskIndex], out: &mut HashMap<&'a str, &'a TaskIndex>) {
        for task in tree {
            out.insert(&task.id, task);
            add(&task.children, out);
        }
    }
    let mut out = HashMap::new();
    add(tree, &mut out);
    out
}

/// The counted tasks of any of `items`, each once.
fn counted(roadmap: &Roadmap, items: &BTreeSet<usize>) -> BTreeSet<usize> {
    items
        .iter()
        .flat_map(|&i| &roadmap.items[i].tasks)
        .copied()
        .collect()
}

/// The progress of the items of `part`.
pub fn plan_summary(roadmap: &Roadmap, part: &ScopePart) -> PlanSummary {
    let plan = &roadmap.plans[part.plan];
    let items = roadmap.part_items(part);
    let mut task_progress = TaskProgress::default();
    for task in counted(roadmap, &items)
        .into_iter()
        .map(|t| &roadmap.tasks[t])
    {
        let tally = match task.kind {
            TaskKind::Mainline | TaskKind::Rework => &mut task_progress.mainline,
            TaskKind::Bug => &mut task_progress.bug,
            TaskKind::Improvement => &mut task_progress.improvement,
        };
        tally.total += 1;
        tally.done += usize::from(task.is_done());
    }
    PlanSummary {
        doc_id: plan.doc_id.clone(),
        slug: plan.slug.clone(),
        title: plan.title.clone(),
        state: roadmap.state_of(items.iter().copied()).as_str(),
        item_progress: ItemProgress {
            total: items.len(),
            complete: items.iter().filter(|&&i| roadmap.items[i].complete).count(),
        },
        task_progress,
    }
}

fn counts_of(roadmap: &Roadmap, item: usize, tasks: &HashMap<&str, &TaskIndex>) -> Counts {
    let mut counts = Counts::default();
    for task in roadmap.items[item].tasks.iter().map(|&t| &roadmap.tasks[t]) {
        let waits_for_user = tasks
            .get(task.id.as_str())
            .is_some_and(|t| t.labels.iter().any(|l| l == USER_ACTION_LABEL));
        let place = if task.is_done() {
            &mut counts.done
        } else if waits_for_user {
            &mut counts.user_action
        } else {
            match task.status.as_str() {
                "todo" => &mut counts.todo,
                "in_progress" => &mut counts.in_progress,
                "review" => &mut counts.review,
                _ => &mut counts.blocked,
            }
        };
        *place += 1;
    }
    counts
}

/// Hours are added as logged, so the sum is rounded to what was written.
fn rounded(hours: f64) -> f64 {
    (hours * 100.0).round() / 100.0
}

/// The progress of the items of `part`, item by item in the order of the plan.
pub fn plan_status(
    roadmap: &Roadmap,
    part: &ScopePart,
    tasks: &HashMap<&str, &TaskIndex>,
) -> PlanStatus {
    let items = roadmap.part_items(part);
    let mut hours = Hours::default();
    for schedule in counted(roadmap, &items)
        .into_iter()
        .filter_map(|t| tasks.get(roadmap.tasks[t].id.as_str()))
        .filter_map(|task| task.schedule.as_ref())
    {
        hours.estimate += schedule.estimate_hours.unwrap_or_default();
        hours.actual += schedule.actual_hours.unwrap_or_default();
    }
    hours.estimate = rounded(hours.estimate);
    hours.actual = rounded(hours.actual);

    let mut ordered: Vec<usize> = items.into_iter().collect();
    ordered.sort_by_key(|&i| {
        let order = roadmap.items[i].order;
        (order.is_none(), order, i)
    });
    let items = ordered
        .into_iter()
        .map(|i| {
            let item = &roadmap.items[i];
            ItemStatus {
                id: item.id.clone(),
                title: item.title.clone(),
                order: item.order,
                milestone: item.milestone.clone(),
                open: item.open,
                complete: item.complete,
                counts: counts_of(roadmap, i, tasks),
                covers: item.covers.clone(),
                missing: item.missing.clone(),
                outside_tasks: item.outside_tasks.clone(),
            }
        })
        .collect();
    PlanStatus {
        summary: plan_summary(roadmap, part),
        hours,
        items,
    }
}

/// The tasks missing from the roadmap, without those whose file cannot be read:
/// what they link to is not known.
pub fn off_roadmap(roadmap: &Roadmap, unreadable: &[String]) -> OffRoadmapSummary {
    let task_ids: Vec<String> = off_roadmap_tasks(roadmap)
        .into_iter()
        .filter(|(task, _)| !unreadable.contains(&task.id))
        .map(|(task, _)| task.id.clone())
        .collect();
    OffRoadmapSummary {
        count: task_ids.len(),
        task_ids,
    }
}

/// Whether the scope recorded by a session takes in the plan at `plan`.
pub fn works_on(roadmap: &Roadmap, scope: &[ScopeRef], plan: usize) -> bool {
    roadmap
        .recorded_scope(scope)
        .iter()
        .any(|part| part.plan == plan)
}

/// The `track` of the newest session that worked on an item of `parts`, to
/// alternate the tracks with. A session that is still open and has recorded
/// none has done no side yet, so it is passed over.
pub fn last_track<'a>(
    roadmap: &Roadmap,
    parts: &[ScopePart],
    sessions: &'a [SessionFacts],
) -> Option<&'a str> {
    let items: BTreeSet<usize> = parts.iter().flat_map(|p| roadmap.part_items(p)).collect();
    sessions
        .iter()
        .filter(|s| s.track.is_some() || s.ended_at.is_some())
        .filter(|s| {
            roadmap
                .recorded_scope(&s.scope)
                .iter()
                .any(|part| !roadmap.part_items(part).is_disjoint(&items))
        })
        .max_by(|a, b| (a.age, &a.id).cmp(&(b.age, &b.id)))
        .and_then(|s| s.track.as_deref())
}

/// The newest sessions that had the plan in their scope. `done` is, per session
/// id, the tasks it set to done.
pub fn plan_sessions(
    roadmap: &Roadmap,
    plan: usize,
    sessions: &[SessionFacts],
    done: &HashMap<String, Vec<String>>,
) -> Vec<SessionRow> {
    let mut working: Vec<&SessionFacts> = sessions
        .iter()
        .filter(|s| works_on(roadmap, &s.scope, plan))
        .collect();
    working.sort_by(|a, b| (b.age, &b.id).cmp(&(a.age, &a.id)));
    working
        .into_iter()
        .take(SESSIONS_PER_PLAN)
        .map(|s| SessionRow {
            id: s.id.clone(),
            ended_at: s.ended_at.clone(),
            summary: s.summary.clone(),
            track: s.track.clone(),
            done_task_ids: done.get(&s.id).cloned().unwrap_or_default(),
        })
        .collect()
}

/// A value of the response as a line of text: empty for an absent one.
fn text_of(value: &Value) -> String {
    let text = match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(list) => return list.iter().map(text_of).collect::<Vec<_>>().join(", "),
        // `9.0` hours read as `9`.
        Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), |f| f.to_string()),
        other => other.to_string(),
    };
    text.replace(['\r', '\n'], " ")
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn table(out: &mut Vec<String>, headings: &[&str], rows: impl Iterator<Item = Vec<String>>) {
    out.push(format!("| {} |", headings.join(" | ")));
    out.push(format!("|{}", " --- |".repeat(headings.len())));
    for row in rows {
        let cells: Vec<String> = row.iter().map(|c| c.replace('|', "\\|")).collect();
        out.push(format!("| {} |", cells.join(" | ")));
    }
}

const COUNT_KEYS: [&str; 6] = [
    "done",
    "in_progress",
    "review",
    "user_action",
    "todo",
    "blocked",
];

fn render_plan(out: &mut Vec<String>, plan: &Value) {
    out.push(String::new());
    out.push(format!(
        "## {} ({}): {}",
        text_of(&plan["title"]),
        text_of(&plan["slug"]),
        text_of(&plan["state"])
    ));
    out.push(String::new());
    let items = &plan["item_progress"];
    out.push(format!(
        "Items: {} of {} complete",
        text_of(&items["complete"]),
        text_of(&items["total"])
    ));
    let tasks: Vec<String> = ["mainline", "bug", "improvement"]
        .iter()
        .map(|kind| {
            let tally = &plan["task_progress"][kind];
            format!(
                "{kind} {}/{}",
                text_of(&tally["done"]),
                text_of(&tally["total"])
            )
        })
        .collect();
    out.push(format!("Tasks: {}", tasks.join(", ")));
    out.push(format!(
        "Hours: estimate {}, actual {}",
        text_of(&plan["hours"]["estimate"]),
        text_of(&plan["hours"]["actual"])
    ));
    let settings: Vec<String> = plan["settings"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, setting)| {
            let value = setting.get("value")?;
            let value = match value {
                Value::Null => "null".to_string(),
                other => text_of(other),
            };
            Some(format!("{name}={value}"))
        })
        .collect();
    out.push(format!("Settings: {}", settings.join(", ")));

    out.push(String::new());
    let mut headings = vec!["Item", "Title", "Milestone", "Complete"];
    headings.extend(COUNT_KEYS);
    table(
        out,
        &headings,
        list(&plan["items"]).iter().map(|item| {
            let mut milestone = text_of(&item["milestone"]);
            if item["open"] == Value::Bool(false) {
                milestone.push_str(" (closed)");
            }
            let complete = if item["complete"] == Value::Bool(true) {
                "yes"
            } else {
                "no"
            };
            let mut row = vec![
                text_of(&item["id"]),
                text_of(&item["title"]),
                milestone,
                complete.to_string(),
            ];
            row.extend(COUNT_KEYS.iter().map(|key| text_of(&item["counts"][key])));
            row
        }),
    );

    if !list(&plan["sessions"]).is_empty() {
        out.push(String::new());
        table(
            out,
            &["Session", "Ended", "Track", "Done tasks", "Summary"],
            list(&plan["sessions"]).iter().map(|session| {
                ["id", "ended_at", "track", "done_task_ids", "summary"]
                    .iter()
                    .map(|key| text_of(&session[key]))
                    .collect()
            }),
        );
    }
}

/// A `status` response as tables to read.
pub fn render_markdown(response: &Value) -> String {
    let mut out = vec!["# Roadmap status".to_string()];
    if response["ambiguous"] == Value::Bool(true) {
        out.push(String::new());
        out.push("Several scopes are meant: choose one.".to_string());
        out.push(String::new());
        table(
            &mut out,
            &["Plan", "Title", "Items", "Remaining", "Last progress"],
            list(&response["candidates"]).iter().map(|candidate| {
                ["slug", "title", "items", "remaining", "last_progress_at"]
                    .iter()
                    .map(|key| text_of(&candidate[key]))
                    .collect()
            }),
        );
    } else {
        if list(&response["plans"]).is_empty() {
            out.push(String::new());
            out.push("No plan to report on.".to_string());
        }
        for plan in list(&response["plans"]) {
            render_plan(&mut out, plan);
        }
        let off = &response["off_roadmap"];
        if !list(&off["task_ids"]).is_empty() {
            out.push(String::new());
            out.push("## Off the roadmap".to_string());
            out.push(String::new());
            out.push(format!(
                "{} unfinished task(s): {}",
                text_of(&off["count"]),
                text_of(&off["task_ids"])
            ));
        }
    }
    if !list(&response["warnings"]).is_empty() {
        out.push(String::new());
        out.push("## Warnings".to_string());
        out.push(String::new());
        out.extend(
            list(&response["warnings"])
                .iter()
                .map(|warning| format!("- {}", text_of(warning))),
        );
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::fixture::*;
    use super::*;

    fn whole(plan: usize) -> ScopePart {
        ScopePart { plan, items: None }
    }

    fn part(plan: usize, items: &[usize]) -> ScopePart {
        ScopePart {
            plan,
            items: Some(items.iter().copied().collect::<BTreeSet<_>>()),
        }
    }

    fn docs() -> Vec<crate::storage::docs::DocMetadata> {
        vec![
            plan(
                "a",
                "Plan A",
                &[
                    "PL-002 Second | order=2",
                    "PL-001 First | order=1",
                    "PL-003 Last",
                    "PL-004 Old | milestone=old",
                ],
            ),
            plan("b", "Plan B", &["PL-010 Other"]),
        ]
    }

    const TREE: &str = "
t1 done PL-001 est=0.1
t2 in_progress PL-001 est=0.2
t3 review PL-001 #user-action
t4 todo PL-001 PL-002 #bug est=4
t5 blocked PL-001
t6 skipped PL-001 est=8
t7 done PL-002 #user-action
t8 todo PL-002 #review-followup
t9 todo PL-002 #rework
t10 unreadable PL-002
t11 todo
t12 todo PL-010
t2b review PL-002";

    fn status_of(part: &ScopePart) -> PlanStatus {
        let tree = tasks(TREE);
        let roadmap = roadmap(&docs(), &[("old", "released")], TREE);
        plan_status(&roadmap, part, &tasks_by_id(&tree))
    }

    #[test]
    fn each_counted_task_of_an_item_is_counted_once_in_one_place() {
        let status = status_of(&whole(0));
        let ids: Vec<&str> = status.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["PL-001", "PL-002", "PL-003", "PL-004"]);
        let first = &status.items[0].counts;
        let expected = Counts {
            done: 1,
            in_progress: 1,
            review: 0,
            user_action: 1,
            todo: 1,
            blocked: 1,
        };
        assert_eq!(*first, expected);
        let second = &status.items[1].counts;
        let expected = Counts {
            done: 1,
            in_progress: 0,
            review: 1,
            user_action: 0,
            todo: 3,
            blocked: 1,
        };
        assert_eq!(*second, expected);
        assert!(!status.items[3].open);
        assert_eq!(status.items[3].milestone.as_deref(), Some("old"));
    }

    #[test]
    fn a_task_of_two_items_counts_once_in_the_plan() {
        let status = status_of(&whole(0));
        let progress = status.summary.task_progress;
        // t1 t2 t3 t5 t7 t9 t10 t2b; t4 is the bug, t8 the improvement.
        assert_eq!(progress.mainline, Tally { done: 2, total: 8 });
        assert_eq!(progress.bug, Tally { done: 0, total: 1 });
        assert_eq!(progress.improvement, Tally { done: 0, total: 1 });
        // 0.1 + 0.2 + 4; the skipped task is not counted.
        assert_eq!(status.hours.estimate, 4.3);
        assert_eq!(status.hours.actual, 0.0);
        assert_eq!(status.summary.state, "active");
        assert_eq!(
            status.summary.item_progress,
            ItemProgress {
                total: 4,
                complete: 0
            }
        );
    }

    #[test]
    fn a_part_of_a_plan_counts_its_items_only() {
        let status = status_of(&part(0, &[3]));
        assert_eq!(status.items.len(), 1);
        assert_eq!(status.summary.state, "closed");
        assert_eq!(status.summary.task_progress, TaskProgress::default());
        assert_eq!(status.summary.item_progress.total, 1);
        assert_eq!(status.summary.slug, "a");
        assert_eq!(status.summary.doc_id, "d-a");
        assert_eq!(status.summary.title, "Plan A");
    }

    #[test]
    fn the_missing_tasks_leave_out_the_unreadable_ones() {
        let roadmap = roadmap(&docs(), &[("old", "released")], "t1 todo\nt2 unreadable");
        let got = off_roadmap(&roadmap, &["t2".to_string()]);
        assert_eq!(got.count, 1);
        assert_eq!(got.task_ids, ["t1"]);
    }

    fn session(id: &str, age: &str, docs: &[&str]) -> SessionFacts {
        SessionFacts {
            id: id.to_string(),
            ended_at: Some(age.to_string()),
            age: DateTime::parse_from_rfc3339(age).ok(),
            summary: id.to_string(),
            track: None,
            scope: docs
                .iter()
                .map(|doc| ScopeRef {
                    doc: doc.to_string(),
                    items: Vec::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn the_newest_sessions_of_the_plan_are_listed_with_what_they_finished() {
        let roadmap = roadmap(&docs(), &[], "");
        let mut sessions: Vec<SessionFacts> = (1..=12)
            .map(|n| {
                session(
                    &format!("s{n}"),
                    &format!("2026-01-{n:02}T00:00:00Z"),
                    &["d-a"],
                )
            })
            .collect();
        sessions.push(session("other", "2026-02-01T00:00:00Z", &["d-b"]));
        sessions.push(session("none", "2026-02-02T00:00:00Z", &[]));
        let done = HashMap::from([("s12".to_string(), vec!["t1".to_string()])]);

        let rows = plan_sessions(&roadmap, 0, &sessions, &done);

        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            ["s12", "s11", "s10", "s9", "s8", "s7", "s6", "s5", "s4", "s3"]
        );
        assert_eq!(rows[0].done_task_ids, ["t1"]);
        assert!(rows[1].done_task_ids.is_empty());
        assert!(works_on(&roadmap, &sessions[12].scope, 1));
        assert!(!works_on(&roadmap, &sessions[12].scope, 0));
    }

    #[test]
    fn the_last_track_is_that_of_the_newest_session_on_the_same_items() {
        let roadmap = roadmap(&docs(), &[], "");
        let on = |id: &str, day: u32, track: Option<&str>, doc: &str| SessionFacts {
            track: track.map(str::to_string),
            ..session(id, &format!("2026-01-{day:02}T00:00:00Z"), &[doc])
        };
        let last = |parts: &[ScopePart], sessions: &[SessionFacts]| {
            last_track(&roadmap, parts, sessions).map(str::to_string)
        };
        let both = [whole(0)];
        assert_eq!(last(&both, &[]), None);
        let mut sessions = vec![
            on("s2", 2, Some("bugs"), "d-a"),
            on("s1", 1, Some("main"), "d-a"),
            on("other", 9, Some("main"), "d-b"),
        ];
        assert_eq!(last(&both, &sessions).as_deref(), Some("bugs"));
        assert_eq!(last(&[whole(1)], &sessions).as_deref(), Some("main"));

        // One that has ended without a track did no side in particular.
        sessions.push(on("s3", 3, None, "d-a"));
        assert_eq!(last(&both, &sessions), None);
        // One that is still open and has not taken a track says nothing yet.
        sessions.last_mut().unwrap().ended_at = None;
        assert_eq!(last(&both, &sessions).as_deref(), Some("bugs"));
        sessions.last_mut().unwrap().track = Some("main".to_string());
        assert_eq!(last(&both, &sessions).as_deref(), Some("main"));

        // Items that do not overlap do not count.
        let mut part_session = on("s4", 4, Some("main"), "d-a");
        part_session.scope[0].items = vec!["PL-003".to_string()];
        sessions.truncate(2);
        sessions.push(part_session);
        assert_eq!(last(&[part(0, &[0])], &sessions).as_deref(), Some("bugs"));
        assert_eq!(last(&both, &sessions).as_deref(), Some("main"));
    }

    #[test]
    fn markdown_keeps_text_inside_its_cell() {
        let text = render_markdown(&json!({
            "plans": [{
                "slug": "a", "title": "A\nB", "state": "active",
                "item_progress": { "total": 1, "complete": 0 },
                "task_progress": { "mainline": { "done": 0, "total": 0 },
                    "bug": { "done": 0, "total": 0 }, "improvement": { "done": 0, "total": 0 } },
                "hours": { "estimate": 1.5, "actual": 0.0 },
                "settings": { "found_bugs": { "value": "parallel" } },
                "items": [{ "id": "PL-1", "title": "x | y", "milestone": "v0", "open": false,
                    "complete": false, "counts": { "done": 0, "in_progress": 0, "review": 0,
                    "user_action": 0, "todo": 0, "blocked": 0 } }],
                "sessions": []
            }],
            "off_roadmap": { "count": 0, "task_ids": [] },
            "warnings": ["Warning: a\nb"]
        }));
        assert!(text.contains("## A B (a): active"), "{text}");
        assert!(text.contains("| x \\| y | v0 (closed) |"), "{text}");
        assert!(text.contains("Hours: estimate 1.5, actual 0"), "{text}");
        assert!(text.contains("Settings: found_bugs=parallel"), "{text}");
        assert!(text.contains("- Warning: a b"), "{text}");
        assert!(!text.contains("unfinished task(s)"), "{text}");
    }

    #[test]
    fn markdown_lists_the_candidates_of_an_ambiguous_name() {
        let text = render_markdown(&json!({
            "ambiguous": true,
            "candidates": [{ "slug": "a", "title": "A", "items": ["PL-1", "PL-2"],
                             "remaining": 3, "last_progress_at": null }],
            "warnings": []
        }));
        assert!(text.contains("| a | A | PL-1, PL-2 | 3 |  |"), "{text}");
    }
}
