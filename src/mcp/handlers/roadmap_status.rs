//! `handoff_roadmap(action="status")` (SPEC-RMAP-009): the progress of the
//! plans. It only reads. The counting is [`crate::roadmap::status`]; this
//! module chooses the plans and gathers the sessions that worked on them.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{bail, Result};
use serde_json::{json, Value};

use super::roadmap::{
    caller_scope, candidate_json, flag, no_match, optional_text, record_of, Loaded,
};
use super::session_roadmap::Project;
use super::HandlerContext;
use crate::roadmap::approval::SessionRoadmap;
use crate::roadmap::selector::{NoMatch, Resolution, ScopePart};
use crate::roadmap::settings::{resolve, Assignments, PlanSettings};
use crate::roadmap::status::{
    off_roadmap, plan_sessions, plan_status, tasks_by_id, works_on, SessionFacts, SESSIONS_PER_PLAN,
};
use crate::roadmap::Roadmap;
use crate::storage::events::{read_events, EventFilters, EVENT_TASK_STATUS_CHANGED};
use crate::storage::sessions::{
    closed_sessions_with_roadmap, read_session_entries, session_age, SessionData, SessionEntry,
};

/// The arguments of `status`.
struct StatusArgs<'a> {
    selector: Option<&'a str>,
    session_id: Option<&'a str>,
    all: bool,
}

impl<'a> StatusArgs<'a> {
    fn parse(arguments: &'a Value) -> Result<Self> {
        let args = Self {
            selector: optional_text(arguments, "selector")?,
            session_id: optional_text(arguments, "session_id")?,
            all: flag(arguments, "all")?,
        };
        if args.all && args.selector.is_some() {
            bail!("'all' and 'selector' cannot be used together");
        }
        Ok(args)
    }
}

/// Every plan of the project, whole.
fn every_plan(roadmap: &Roadmap) -> Vec<ScopePart> {
    (0..roadmap.plans.len())
        .map(|plan| ScopePart { plan, items: None })
        .collect()
}

/// What a session is listed by. An unreadable record puts it on no plan.
fn facts(data: &SessionData, ended: bool, record: SessionRoadmap) -> SessionFacts {
    SessionFacts {
        id: data.id.clone().unwrap_or_default(),
        // Every save dates a session, so only a closed one has an end.
        ended_at: data.ended_at.clone().filter(|_| ended),
        age: session_age(data),
        summary: data.summary.clone(),
        scope: record.refs(),
        track: record.track,
    }
}

/// The sessions that had one of `parts` in their scope: every unfinished one,
/// and of the closed ones enough for the newest of each plan.
pub(super) fn sessions_of(
    sessions_dir: &Path,
    entries: &[SessionEntry],
    roadmap: &Roadmap,
    parts: &[ScopePart],
    warnings: &mut Vec<String>,
) -> Result<Vec<SessionFacts>> {
    let mut out: Vec<SessionFacts> = entries
        .iter()
        .map(|entry| {
            let id = entry.data.id.as_deref().unwrap_or_default();
            facts(&entry.data, false, record_of(entries, id, warnings))
        })
        .collect();
    let mut wanted: BTreeMap<usize, usize> = parts
        .iter()
        .map(|part| (part.plan, SESSIONS_PER_PLAN))
        .collect();
    // Newest first, so reading stops once every plan has its share.
    let mut closed = closed_sessions_with_roadmap(sessions_dir)?;
    while !wanted.is_empty() {
        let Some(read) = closed.next() else {
            break;
        };
        let data = match read {
            Ok(data) => data,
            Err(skipped) => {
                warnings.push(skipped.warning());
                continue;
            }
        };
        let record = match SessionRoadmap::parse(data.roadmap.as_ref()) {
            Ok(record) => record,
            Err(e) => {
                warnings.push(format!(
                    "Warning: the roadmap record of session {} cannot be read and is ignored: {e}",
                    data.id.as_deref().unwrap_or_default()
                ));
                continue;
            }
        };
        let session = facts(&data, true, record);
        let mut listed = false;
        wanted.retain(|&plan, left| {
            if works_on(roadmap, &session.scope, plan) {
                listed = true;
                *left -= 1;
            }
            *left > 0
        });
        if listed {
            out.push(session);
        }
    }
    Ok(out)
}

/// Per session id, the tasks it set to done, each once.
fn done_by_session(handoff_dir: &Path) -> Result<HashMap<String, Vec<String>>> {
    let events = read_events(
        handoff_dir,
        &EventFilters {
            event_type: Some(EVENT_TASK_STATUS_CHANGED.to_string()),
            limit: Some(usize::MAX),
            ..EventFilters::default()
        },
    )?;
    let mut done: HashMap<String, Vec<String>> = HashMap::new();
    for event in events {
        let (Some(session), Some(task), Some(detail)) =
            (event.session_id, event.task_id, event.detail)
        else {
            continue;
        };
        // A line whose detail is no status change tells nothing about one.
        let to_done = serde_json::from_str::<Value>(&detail).is_ok_and(|d| d["to"] == "done");
        if to_done {
            let tasks = done.entry(session).or_default();
            if !tasks.contains(&task) {
                tasks.push(task);
            }
        }
    }
    Ok(done)
}

pub(super) fn status(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let args = StatusArgs::parse(arguments)?;
    let handoff = ctx.handoff_dir.as_path();
    let mut warnings = Vec::new();

    let Loaded {
        docs,
        unreadable,
        config,
        config_warning,
        tasks,
    } = Loaded::read(handoff, &mut warnings)?;
    let mut project = Project::build(
        handoff,
        docs,
        config.as_ref(),
        config_warning,
        Some(&tasks.tree),
    )?;
    warnings.extend(project.doubt_unread_covers(&unreadable));
    let sessions_dir = handoff.join("sessions");
    let entries = read_session_entries(&sessions_dir)?;

    // Every plan is asked for without regard to who asks.
    let (parts, project) = if args.all && args.session_id.is_none() {
        (every_plan(project.roadmap()), project)
    } else {
        let (who, project) = caller_scope(ctx, args.session_id, &entries, project, &mut warnings)?;
        let roadmap = project.roadmap();
        let parts = if args.all {
            every_plan(roadmap)
        } else {
            let resolution = roadmap
                .resolve(args.selector, &who.recorded)
                .map_err(|NoMatch| no_match(roadmap, args.selector.unwrap_or_default()))?;
            match resolution {
                Resolution::Scope { parts, .. } => parts,
                Resolution::Ambiguous(candidates) => {
                    let candidates: Vec<Value> = candidates
                        .iter()
                        .map(|part| candidate_json(roadmap, &tasks, part))
                        .collect();
                    return Ok(serde_json::to_string_pretty(&json!({
                        "ambiguous": true,
                        "candidates": candidates,
                        "warnings": warnings,
                    }))?);
                }
                Resolution::NoPlan => Vec::new(),
            }
        };
        (parts, project)
    };
    let roadmap = project.roadmap();

    let (sessions, done) = if parts.is_empty() {
        Default::default()
    } else {
        (
            sessions_of(&sessions_dir, &entries, roadmap, &parts, &mut warnings)?,
            done_by_session(handoff)?,
        )
    };
    let by_id = tasks_by_id(project.tree());
    let mut plans = Vec::with_capacity(parts.len());
    for part in &parts {
        let mut plan = serde_json::to_value(plan_status(roadmap, part, &by_id))?;
        if let Some(doc) = project.doc(part.plan) {
            let settings = PlanSettings::parse(doc.roadmap.as_ref());
            let resolved = resolve(
                &doc.slug,
                &settings,
                project.settings(),
                &Assignments::new(),
            );
            warnings.extend(resolved.warnings.iter().cloned());
            plan["settings"] = resolved.to_json(&doc.id, settings.confirmed_at.as_deref());
        }
        plan["sessions"] =
            serde_json::to_value(plan_sessions(roadmap, part.plan, &sessions, &done))?;
        plans.push(plan);
    }

    let unreadable: Vec<String> = tasks.unreadable.iter().map(|(id, _)| id.clone()).collect();
    let mut response = json!({
        "plans": plans,
        "off_roadmap": off_roadmap(roadmap, &unreadable),
        "warnings": warnings,
    });
    if parts.is_empty() {
        response["state"] = json!("no_plan");
    }
    Ok(serde_json::to_string_pretty(&response)?)
}
