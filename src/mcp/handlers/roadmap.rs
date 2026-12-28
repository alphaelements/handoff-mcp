//! `handoff_roadmap`: the tool of the roadmap. Each value of `action` is one
//! entry of [`ACTIONS`].
//!
//! `configure` (SPEC-RMAP-010) changes the settings a plan document holds in
//! its frontmatter. The dispatch layer holds the document lock around it
//! (see `rewrites_documents`).

use std::path::Path;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};

use super::HandlerContext;
use crate::roadmap::settings::{
    apply, parse_assignments, resolve, Assignments, Change, ConfigSettings, PlanSettings, Setting,
    ELITE_PROFILE,
};
use crate::roadmap::PLAN_DOC_TYPE;
use crate::storage::config::read_config_lenient;
use crate::storage::docs::{
    find_doc_by_id_fresh, list_doc_slugs, read_doc, write_doc_roadmap, DocMetadata,
};
use crate::storage::events::{append_event, EventRecord, EVENT_ROADMAP_CONFIGURED};
use crate::storage::session_target::{caller_session, Caller, CallerSession};
use crate::storage::sessions::read_session_entries;

/// Code of the warning about a `confirmed` that had nothing to date.
const NOTHING_TO_CONFIRM_WARNING: &str = "ROADMAP_NOTHING_TO_CONFIRM";

type Action = fn(&HandlerContext, &Value) -> Result<String>;

const ACTIONS: &[(&str, Action)] = &[("configure", configure)];

pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let known = || {
        let names: Vec<&str> = ACTIONS.iter().map(|(name, _)| *name).collect();
        names.join(", ")
    };
    let Some(action) = arguments.get("action").and_then(Value::as_str) else {
        bail!("'action' is required: one of {}", known());
    };
    let (_, run) = ACTIONS
        .iter()
        .find(|(name, _)| *name == action)
        .ok_or_else(|| anyhow!("unknown action '{action}': expected one of {}", known()))?;
    run(ctx, arguments)
}

/// The settings of `config.toml`, and what is wrong with them. A file that
/// cannot be read counts as such, not as empty.
fn config_settings(handoff_dir: &Path) -> (ConfigSettings, Vec<String>) {
    match read_config_lenient(handoff_dir) {
        (Some(config), _) => (ConfigSettings::of(&config), config.roadmap_problems()),
        (None, Some(warning)) => (ConfigSettings::unreadable(), vec![warning]),
        (None, None) => (ConfigSettings::default(), Vec::new()),
    }
}

/// The plan document whose slug or id is `name`.
fn plan_document(handoff_dir: &Path, name: &str) -> Result<DocMetadata> {
    // Only a listed slug is turned into a path.
    let id = if list_doc_slugs(handoff_dir)?.iter().any(|s| s == name) {
        read_doc(handoff_dir, name)?.map(|doc| doc.id)
    } else {
        Some(name.to_string())
    };
    let doc = match id {
        Some(id) => find_doc_by_id_fresh(handoff_dir, &id)?,
        None => None,
    };
    let doc = doc.ok_or_else(|| anyhow!("document '{name}' was not found"))?;
    if doc.doc_type != PLAN_DOC_TYPE {
        bail!(
            "'{name}' is a {} document: roadmap settings belong to a plan document \
             (doc_type \"{PLAN_DOC_TYPE}\")",
            doc.doc_type
        );
    }
    Ok(doc)
}

fn flag(arguments: &Value, key: &str) -> Result<bool> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(other) => bail!("'{key}' must be a boolean, got {other}"),
    }
}

fn parse_change(arguments: &Value) -> Result<Change> {
    let set = match arguments.get("settings") {
        None | Some(Value::Null) => Assignments::new(),
        Some(Value::Object(given)) => parse_assignments(given).map_err(|e| anyhow!(e))?,
        Some(other) => bail!("'settings' must be an object of {{name: value}}, got {other}"),
    };
    let reset = match arguments.get("reset") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(names)) => names
            .iter()
            .map(|name| {
                let name = name
                    .as_str()
                    .ok_or_else(|| anyhow!("'reset' must be a list of setting names"))?;
                Setting::from_name(name).map_err(|e| anyhow!(e))
            })
            .collect::<Result<Vec<_>>>()?,
        Some(other) => bail!("'reset' must be a list of setting names, got {other}"),
    };
    if let Some(both) = reset.iter().find(|s| set.contains_key(s)) {
        bail!("{} is in both 'settings' and 'reset'", both.name());
    }
    let change = Change {
        set,
        reset,
        confirmed: flag(arguments, "confirmed")?,
        questionnaire: flag(arguments, "questionnaire")?,
    };
    if change.questionnaire && !change.confirmed {
        bail!("'questionnaire' says the user answered, so it needs 'confirmed': true");
    }
    let elite = change
        .set
        .get(&Setting::Profile)
        .is_some_and(|p| p.as_deref() == Some(ELITE_PROFILE));
    if elite && !change.confirmed {
        bail!("profile elite needs 'confirmed': true: set it only when the user asked for elite");
    }
    Ok(change)
}

/// The session the event belongs to: the one named, else the caller's own.
fn event_session(ctx: &HandlerContext, arguments: &Value) -> Result<Option<String>> {
    if let Some(given) = arguments.get("session_id").and_then(Value::as_str) {
        return Ok(Some(given.to_string()));
    }
    let entries = read_session_entries(&ctx.handoff_dir.join("sessions"))?;
    let worktree = ctx.project_dir.to_string_lossy();
    let caller = Caller {
        agent_id: ctx.agent_id.as_deref(),
        worktree: &worktree,
    };
    Ok(match caller_session(&entries, &caller) {
        CallerSession::One(id) => Some(id),
        CallerSession::None | CallerSession::Ambiguous(_) => None,
    })
}

fn configure(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let change = parse_change(arguments)?;
    let name = arguments
        .get("doc_id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("'doc_id' is required: the id or slug of a plan document"))?;
    let doc = plan_document(&ctx.handoff_dir, name)?;

    let now = chrono::Utc::now().to_rfc3339();
    let applied = apply(doc.roadmap.as_ref(), &change, &now).map_err(|e| anyhow!(e))?;
    let mut warnings = Vec::new();
    if !applied.changes.is_empty() {
        write_doc_roadmap(&ctx.handoff_dir, &doc.slug, applied.after.clone(), &now)?;
        let detail = json!({
            "doc_id": doc.id,
            "slug": doc.slug,
            "confirmed": change.confirmed,
            "questionnaire": change.questionnaire,
            "changes": applied
                .changes
                .iter()
                .map(|(key, before, after)| {
                    (key.clone(), json!({ "before": before, "after": after }))
                })
                .collect::<Map<String, Value>>(),
        });
        // The settings are written; losing the audit line must not report the
        // change as failed, so it is only warned about.
        let recorded = event_session(ctx, arguments).and_then(|session_id| {
            append_event(
                &ctx.handoff_dir,
                EventRecord {
                    ts: now.clone(),
                    event: EVENT_ROADMAP_CONFIGURED.to_string(),
                    task_id: None,
                    agent_id: ctx.agent_id.clone(),
                    session_id,
                    detail: Some(detail.to_string()),
                },
            )
        });
        if let Err(e) = recorded {
            warnings.push(format!("the change was saved but not recorded: {e:#}"));
        }
    }

    // Only a named value and the answered questionnaire are dated.
    if change.confirmed && change.set.is_empty() && !change.questionnaire {
        warnings.push(format!(
            "Warning [{NOTHING_TO_CONFIRM_WARNING}]: there was no value to confirm: name the \
             values in `settings`, or pass `questionnaire` when the user answered the questions \
             about the whole plan"
        ));
    }

    let plan = PlanSettings::parse(applied.after.as_ref());
    let (config, config_warnings) = config_settings(&ctx.handoff_dir);
    let resolved = resolve(&doc.slug, &plan, &config, &Assignments::new());
    warnings.extend(config_warnings);
    warnings.extend(resolved.warnings.clone());

    let changed: Vec<&str> = applied.changes.iter().map(|(k, ..)| k.as_str()).collect();
    let stored = |value: Option<&Value>| value.cloned().unwrap_or_else(|| json!({}));
    Ok(serde_json::to_string_pretty(&json!({
        "doc_id": doc.id,
        "slug": doc.slug,
        "title": doc.title,
        "changed": changed,
        "before": stored(doc.roadmap.as_ref()),
        "after": stored(applied.after.as_ref()),
        "settings": resolved.to_json(&doc.id, plan.confirmed_at.as_deref()),
        "warnings": warnings,
    }))?)
}
