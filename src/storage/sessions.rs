use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::roadmap::approval::{union, Approval, SessionRoadmap};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionData {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dirty_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blockers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checklist: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoff_notes: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_pointers: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_task_ids: Vec<String>,
    /// Identity of the agent that owns this session (t250.1, spec §4.1
    /// FR-2.1). Populated from `HandlerContext::agent_id` when the session
    /// is saved active; `None` for sessions predating this field or saved
    /// outside an agent-identified call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Ownership format version (v0.47.3). Present only on sessions whose
    /// `agent_id` was written by a build that keeps `agent_id` stable for the
    /// life of an MCP process. A session without it carries an `agent_id`
    /// from the older per-call generator, which says nothing about who owns
    /// the session, so it is treated as having no owner (see
    /// `session_target::effective_owner`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_v: Option<u32>,
    /// The resolved `project_dir` this session was saved from (the worktree
    /// checkout path, or the primary repo path for a non-worktree session).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::storage::paths::deserialize_worktree"
    )]
    pub worktree: Option<String>,
    /// `"primary" | "worktree" | "ephemeral"`, auto-detected from the git
    /// worktree relationship of `worktree` — never accepted as a caller
    /// parameter. `None` for sessions predating this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Lineage format version (v0.47.3). Present only on sessions created by a
    /// build that records `continues`; its absence marks old data, which the
    /// lineage rules treat as one chronological lineage (see
    /// `storage::lineage`). Never added to an existing session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage_v: Option<u32>,
    /// Ids of the sessions this one continues. `Some(vec![])` (serialized as
    /// `[]`) is a deliberate new lineage origin; `None` is old data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continues: Option<Vec<String>>,
    /// `true` removes a closed session from the head set (written by hand;
    /// no tool sets it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage_end: Option<bool>,
    /// Which checkout the session was saved from, comparable across machines
    /// (`main` for the primary checkout, the `.git/worktrees/<name>` name for a
    /// linked worktree). The absolute `worktree` path differs between a Mac host
    /// and a container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_key: Option<String>,
    /// Plan scope, approval and track
    /// ([`crate::roadmap::approval::SessionRoadmap`]). Kept as raw JSON, so a
    /// hand-edited value cannot make the session unreadable. Absent when
    /// there is nothing to record. In an update, `Some(Null)` removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roadmap: Option<Value>,
}

impl SessionData {
    /// The ids in `continues`, empty for old data.
    pub fn continues_ids(&self) -> &[String] {
        self.continues.as_deref().unwrap_or_default()
    }
}

pub fn generate_session_id() -> String {
    let now = chrono::Utc::now();
    format!("s-{}", now.format("%Y%m%d-%H%M%S-%6f"))
}

pub fn generate_session_filename(summary: &str, timestamp: &str) -> String {
    let slug = summary_to_slug(summary);
    format!("{timestamp}-{slug}")
}

fn summary_to_slug(summary: &str) -> String {
    let mut slug = String::new();
    for c in summary.chars().take(40) {
        if matches!(c, '\u{0300}'..='\u{036F}' | '\u{3099}'..='\u{309A}') {
            // Combining marks (NFD voiced/accent marks) stay attached to the
            // preceding kept character; one with nothing to attach to is dropped.
            if slug.chars().last().is_some_and(|p| p != '-') {
                slug.push(c);
            }
        } else if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !c.is_ascii() && c.is_alphanumeric() {
            // Letters/digits of any script stay; non-ASCII symbols,
            // punctuation, spaces and emoji become separators.
            slug.push(c);
        } else {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_string();
    let mut result = String::new();
    let mut prev_dash = false;
    for c in slug.chars() {
        if c == '-' {
            if !prev_dash {
                result.push(c);
            }
            prev_dash = true;
        } else {
            result.push(c);
            prev_dash = false;
        }
    }
    if result.is_empty() {
        "session".to_string()
    } else {
        result
    }
}

fn extract_timestamp_from_id(id: &str) -> Option<String> {
    // "s-20260704-003557-792065" → "20260704-003557"
    let rest = id.strip_prefix("s-")?;
    if rest.len() >= 15 {
        Some(rest[..15].to_string())
    } else {
        None
    }
}

fn compact_timestamp(data: &SessionData) -> String {
    data.ended_at
        .as_deref()
        .map(|ts| {
            let compact = ts
                .replace(['-', ':'], "")
                .replace('T', "-")
                .replace('Z', "");
            if compact.len() >= 15 {
                compact[..15].to_string()
            } else {
                compact
            }
        })
        .or_else(|| data.id.as_deref().and_then(extract_timestamp_from_id))
        .unwrap_or_else(|| "00000000-000000".to_string())
}

fn synthesize_id_from_filename(filename: &str) -> String {
    // Old format: YYYYMMDD-HHMMSS-slug.status.json
    // Extract timestamp part and create s-YYYYMMDD-HHMMSS-000000
    let base = filename
        .rsplit_once('.')
        .and_then(|(rest, _)| rest.rsplit_once('.'))
        .map(|(rest, _)| rest)
        .unwrap_or(filename);

    if base.len() >= 15 {
        let ts = &base[..15]; // YYYYMMDD-HHMMSS
        format!("s-{ts}-000000")
    } else {
        format!("s-{base}-000000")
    }
}

pub(crate) fn ids_match(candidate: &str, query: &str) -> bool {
    candidate == query || candidate.starts_with(query) || query.starts_with(candidate)
}

pub fn write_open_session(sessions_dir: &Path, data: &SessionData) -> Result<PathBuf> {
    write_session_with_status(sessions_dir, data, "open")
}

/// The file name, without status, for a session with this content. It holds the
/// time in seconds and the summary, so several sessions can ask for the same.
fn session_base_name(data: &SessionData) -> String {
    generate_session_filename(&data.summary, &compact_timestamp(data))
}

/// `{base}.{status}.json`, with a number added while another session has that
/// base in any status. `current` is the session's own file when it is being
/// renamed.
fn free_session_path(
    sessions_dir: &Path,
    base: &str,
    status: &str,
    current: Option<&Path>,
) -> PathBuf {
    let mut name = base.to_string();
    let mut number = 1;
    while SESSION_STATUSES.iter().any(|s| {
        let path = sessions_dir.join(format!("{name}.{s}.json"));
        Some(path.as_path()) != current && path.exists()
    }) {
        number += 1;
        // `_` sorts after the `.` of the unnumbered name: later means newer.
        name = format!("{base}_{number}");
    }
    sessions_dir.join(format!("{name}.{status}.json"))
}

/// Read and parse one session file, synthesizing an id for old files that
/// carry none.
fn read_session_file(path: &Path, name: &str) -> Result<SessionData> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read session: {}", path.display()))?;
    let mut data: SessionData = serde_json::from_str(&content)
        .with_context(|| format!("Failed to parse session: {}", path.display()))?;
    if data.id.is_none() {
        data.id = Some(synthesize_id_from_filename(name));
    }
    Ok(data)
}

pub fn read_sessions_by_status(sessions_dir: &Path, status: &str) -> Result<Vec<SessionData>> {
    let mut sessions = Vec::new();
    let suffix = format!(".{status}.json");

    if !sessions_dir.exists() {
        return Ok(sessions);
    }

    let mut entries: Vec<_> = std::fs::read_dir(sessions_dir)?
        .filter_map(|e| e.ok())
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(&suffix) {
            sessions.push(read_session_file(&entry.path(), &name)?);
        }
    }

    Ok(sessions)
}

/// A session file a lenient reader could not use, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedSession {
    pub file: String,
    pub reason: String,
}

impl SkippedSession {
    /// The warning line a handler shows for this file.
    pub fn warning(&self) -> String {
        format!(
            "Warning: skipped unreadable session file {} ({}); fix or remove it.",
            self.file, self.reason
        )
    }
}

/// Sessions read leniently: the files that could not be read or parsed are
/// listed in `skipped` instead of failing the whole read.
#[derive(Debug, Default)]
pub struct SessionRead {
    pub sessions: Vec<SessionData>,
    pub skipped: Vec<SkippedSession>,
}

/// Read the named files of `sessions_dir`, collecting the unusable ones. Used
/// for closed sessions, which only feed lineage: one file with a git conflict
/// marker must not stop a save or a `load_context`.
fn read_named_leniently<'a>(
    sessions_dir: &Path,
    names: impl IntoIterator<Item = &'a String>,
) -> SessionRead {
    let mut read = SessionRead::default();
    for name in names {
        match read_session_file(&sessions_dir.join(name), name) {
            Ok(data) => read.sessions.push(data),
            Err(e) => read.skipped.push(SkippedSession {
                file: name.clone(),
                reason: format!("{e:#}"),
            }),
        }
    }
    read
}

/// [`read_sessions_by_status`] that skips unusable files and reports them.
pub fn read_sessions_by_status_lenient(sessions_dir: &Path, status: &str) -> Result<SessionRead> {
    if !sessions_dir.exists() {
        return Ok(SessionRead::default());
    }
    let suffix = format!(".{status}.json");
    let mut names: Vec<String> = std::fs::read_dir(sessions_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(&suffix))
        .collect();
    names.sort_unstable();
    Ok(read_named_leniently(sessions_dir, &names))
}

pub fn read_open_sessions(sessions_dir: &Path) -> Result<Vec<SessionData>> {
    read_sessions_by_status(sessions_dir, "open")
}

pub fn read_active_sessions(sessions_dir: &Path) -> Result<Vec<SessionData>> {
    read_sessions_by_status(sessions_dir, "active")
}

/// Find the id of an active session tagged `scope: "primary"` in
/// `sessions_dir` (t250.1 — auto-parenting: a worktree session's
/// `parent_session_id` is set to the primary session that is active when the
/// worktree session starts, or left `None` if there is none).
/// `sessions_dir` here is always the shared `.handoff/` dir — the same
/// physical directory a worktree session resolves to via `resolve_handoff_dir`
/// — so this is a plain scan, not a cross-worktree lookup.
///
/// Only the caller's own primary session (`agent_id`) or an ownerless one
/// qualifies, in that order; another agent's primary session is never adopted
/// as a parent, because the new session would then be attributed to work it is
/// not part of. Within a tier the most recently started one wins.
pub fn find_active_primary_session_id(
    sessions_dir: &Path,
    agent_id: Option<&str>,
) -> Result<Option<String>> {
    let primaries: Vec<SessionData> = read_active_sessions(sessions_dir)?
        .into_iter()
        .filter(|s| s.scope.as_deref() == Some("primary"))
        .collect();
    let newest = |want_own: bool| -> Option<String> {
        primaries
            .iter()
            .filter(|s| {
                let owner = crate::storage::session_target::effective_owner(s);
                if want_own {
                    agent_id.is_some() && owner == agent_id
                } else {
                    owner.is_none()
                }
            })
            .filter_map(|s| s.id.clone())
            .next_back()
    };
    Ok(newest(true).or_else(|| newest(false)))
}

/// Append `decision` to active session(s). When `target_session_id` is Some,
/// only the matching session is updated; otherwise all active sessions are updated.
pub fn append_decision_to_active_sessions(
    sessions_dir: &Path,
    decision: serde_json::Value,
    target_session_id: Option<&str>,
) -> Result<usize> {
    let suffix = ".active.json";
    if !sessions_dir.exists() {
        return Ok(0);
    }

    let mut count = 0;
    for entry in std::fs::read_dir(sessions_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(suffix) {
            continue;
        }
        let path = entry.path();
        let content = std::fs::read_to_string(&path)
            .with_context(|| format!("Failed to read session: {}", path.display()))?;
        let mut data: SessionData = serde_json::from_str(&content)
            .with_context(|| format!("Failed to parse session: {}", path.display()))?;

        if let Some(tid) = target_session_id {
            let file_id = data.id.as_deref().unwrap_or("");
            if !ids_match(file_id, tid) {
                continue;
            }
        }

        data.decisions.push(decision.clone());
        let updated = serde_json::to_string_pretty(&data).context("Failed to serialize session")?;
        crate::storage::atomic_write(&path, updated.as_bytes())
            .with_context(|| format!("Failed to write session: {}", path.display()))?;
        count += 1;
    }
    Ok(count)
}

fn transition_sessions(sessions_dir: &Path, from: &str, to: &str) -> Result<Vec<PathBuf>> {
    let mut transitioned = Vec::new();
    let from_suffix = format!(".{from}.json");

    if !sessions_dir.exists() {
        return Ok(transitioned);
    }

    for entry in std::fs::read_dir(sessions_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(&from_suffix) {
            transitioned.push(transition_session_file(&entry.path(), to)?);
        }
    }

    Ok(transitioned)
}

fn transition_session_by_id(
    sessions_dir: &Path,
    session_id: &str,
    from: &str,
    to: &str,
) -> Result<Option<PathBuf>> {
    let from_suffix = format!(".{from}.json");

    if !sessions_dir.exists() {
        return Ok(None);
    }

    let mut matches: Vec<(PathBuf, String, String)> = Vec::new();

    for entry in std::fs::read_dir(sessions_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(&from_suffix) {
            continue;
        }

        let content = std::fs::read_to_string(entry.path())
            .with_context(|| format!("Failed to read session: {}", entry.path().display()))?;
        let data: SessionData = serde_json::from_str(&content)
            .with_context(|| format!("Failed to parse session: {}", entry.path().display()))?;

        let file_id = data.id.as_deref().unwrap_or("").to_string();
        let resolved_id = if file_id.is_empty() {
            synthesize_id_from_filename(&name)
        } else {
            file_id
        };

        if ids_match(&resolved_id, session_id) {
            matches.push((entry.path(), name, resolved_id));
        }
    }

    if matches.len() > 1 {
        let candidates: Vec<&str> = matches.iter().map(|(_, _, id)| id.as_str()).collect();
        anyhow::bail!(
            "Ambiguous session_id '{}': matched {} sessions ({}). Provide a more specific ID.",
            session_id,
            matches.len(),
            candidates.join(", ")
        );
    }

    if let Some((path, _, _)) = matches.into_iter().next() {
        return transition_session_file(&path, to).map(Some);
    }

    Ok(None)
}

pub fn activate_open_sessions(sessions_dir: &Path) -> Result<Vec<PathBuf>> {
    transition_sessions(sessions_dir, "open", "active")
}

pub fn activate_session_by_id(sessions_dir: &Path, session_id: &str) -> Result<Option<PathBuf>> {
    transition_session_by_id(sessions_dir, session_id, "open", "active")
}

pub fn close_active_sessions(sessions_dir: &Path) -> Result<Vec<PathBuf>> {
    transition_sessions(sessions_dir, "active", "closed")
}

pub fn close_open_sessions(sessions_dir: &Path) -> Result<Vec<PathBuf>> {
    transition_sessions(sessions_dir, "open", "closed")
}

pub fn close_session_by_id(sessions_dir: &Path, session_id: &str) -> Result<Option<PathBuf>> {
    // Try active first, then open, then paused
    if let Some(path) = transition_session_by_id(sessions_dir, session_id, "active", "closed")? {
        return Ok(Some(path));
    }
    if let Some(path) = transition_session_by_id(sessions_dir, session_id, "open", "closed")? {
        return Ok(Some(path));
    }
    transition_session_by_id(sessions_dir, session_id, "paused", "closed")
}

pub fn pause_active_sessions(sessions_dir: &Path) -> Result<Vec<PathBuf>> {
    transition_sessions(sessions_dir, "active", "paused")
}

pub fn pause_session_by_id(sessions_dir: &Path, session_id: &str) -> Result<Option<PathBuf>> {
    if let Some(path) = transition_session_by_id(sessions_dir, session_id, "active", "paused")? {
        return Ok(Some(path));
    }
    transition_session_by_id(sessions_dir, session_id, "open", "paused")
}

pub fn resume_paused_session_by_id(
    sessions_dir: &Path,
    session_id: &str,
) -> Result<Option<PathBuf>> {
    transition_session_by_id(sessions_dir, session_id, "paused", "active")
}

pub fn read_paused_sessions(sessions_dir: &Path) -> Result<Vec<SessionData>> {
    read_sessions_by_status(sessions_dir, "paused")
}

pub fn close_paused_sessions(sessions_dir: &Path) -> Result<Vec<PathBuf>> {
    transition_sessions(sessions_dir, "paused", "closed")
}

/// The newest closed session by [`session_age`] (the order pruning uses). A
/// session without `ended_at` is placed by the time in its id rather than
/// treated as the oldest.
pub fn read_latest_closed_session(sessions_dir: &Path) -> Result<Option<SessionData>> {
    let sessions = read_sessions_by_status(sessions_dir, "closed")?;
    Ok(sessions
        .into_iter()
        .max_by_key(|s| (session_age(s), s.id.clone())))
}

/// How many closed sessions [`read_recent_closed_sessions`] reads at most.
pub const RECENT_CLOSED_MAX: usize = 100;

/// The newest `limit` closed sessions, newest file first.
///
/// File names start with the `ended_at` second, so name order is age order to
/// within a second, and only the files that are read are parsed: with
/// retention unlimited (v0.47.3) the closed set grows without bound while
/// `load_context` only ever needs the recent lineage. A file that cannot be
/// read or parsed is skipped and reported in [`SessionRead::skipped`].
pub fn read_recent_closed_sessions(sessions_dir: &Path, limit: usize) -> Result<SessionRead> {
    if !sessions_dir.exists() {
        return Ok(SessionRead::default());
    }
    let mut names: Vec<String> = std::fs::read_dir(sessions_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".closed.json"))
        .collect();
    names.sort_unstable_by(|a, b| b.cmp(a));
    names.truncate(limit);
    Ok(read_named_leniently(sessions_dir, &names))
}

/// The closed sessions that carry a `roadmap` record, newest file first, each
/// read only when asked for: retention is unlimited, and a caller that needs
/// the newest few stops early. A file that cannot be read or parsed is given
/// as a [`SkippedSession`].
pub fn closed_sessions_with_roadmap(
    sessions_dir: &Path,
) -> Result<impl Iterator<Item = std::result::Result<SessionData, SkippedSession>> + '_> {
    let mut names: Vec<String> = match std::fs::read_dir(sessions_dir) {
        Ok(entries) => entries
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".closed.json"))
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            return Err(e)
                .with_context(|| format!("Failed to read session dir: {}", sessions_dir.display()))
        }
    };
    names.sort_unstable_by(|a, b| b.cmp(a));
    Ok(names.into_iter().filter_map(move |name| {
        let path = sessions_dir.join(&name);
        // Parsing every closed session is slow, and only some have a record.
        // A file that cannot be read goes on, to be reported.
        let without_record =
            std::fs::read_to_string(&path).is_ok_and(|content| !content.contains("\"roadmap\""));
        if without_record {
            return None;
        }
        Some(read_session_file(&path, &name).map_err(|e| SkippedSession {
            file: name,
            reason: format!("{e:#}"),
        }))
    }))
}

/// When a session last ended: the parsed `ended_at`, else the time embedded in
/// its id (a session closed by id keeps whatever `ended_at` it had, possibly
/// none). `None` sorts as the oldest. Pruning and head detection share this so
/// "newest" means the same thing in both.
pub fn session_age(data: &SessionData) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    data.ended_at
        .as_deref()
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
        .or_else(|| data.id.as_deref().and_then(timestamp_from_id))
}

/// How [`update_session_at`] combines the update with what the session holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMode {
    /// The writer owns the session (or it has no owner): provided fields
    /// replace the stored ones.
    Replace,
    /// The writer is not the owner: nothing the owner recorded is replaced.
    /// List fields gain the entries the session does not have yet, the owner's
    /// summary and checkout state are kept.
    MergeForeign,
}

/// Same checklist item (by text) or same value.
fn same_entry(a: &Value, b: &Value) -> bool {
    match (a.get("item"), b.get("item")) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

fn append_missing<T: Clone>(into: &mut Vec<T>, from: &[T], same: impl Fn(&T, &T) -> bool) {
    for item in from {
        if !into.iter().any(|existing| same(existing, item)) {
            into.push(item.clone());
        }
    }
}

fn apply_session_updates(
    data: &mut SessionData,
    updates: &SessionData,
    provided_keys: Option<&Value>,
    mode: WriteMode,
) {
    data.ended_at = updates.ended_at.clone();
    match mode {
        WriteMode::Replace => apply_replacing(data, updates, provided_keys),
        WriteMode::MergeForeign => apply_merging(data, updates),
    }
    // Auto-detected, not caller-provided (t250.1): only overwrite when the
    // update actually carries a value, so a `session_status` other than
    // "active" — which leaves these `None` in `handoff_updates` — doesn't
    // erase scope/agent_id/worktree/parent_session_id on close.
    //
    // Ownership travels as a unit and is only (re)written when the session
    // has no trustworthy owner or the writer already is the owner: an update
    // that reaches another agent's session (an explicit id, `force_other_owner`)
    // must not move it to the writer (FR-V0473-008 AC3).
    let may_claim = match crate::storage::session_target::effective_owner(data) {
        None => true,
        Some(owner) => updates.agent_id.as_deref() == Some(owner),
    };
    if may_claim {
        if updates.scope.is_some() {
            data.scope = updates.scope.clone();
        }
        if updates.agent_id.is_some() {
            data.agent_id = updates.agent_id.clone();
            data.owner_v = Some(crate::storage::session_target::OWNER_V);
        }
        if updates.worktree.is_some() {
            data.worktree = updates.worktree.clone();
        }
        if updates.parent_session_id.is_some() {
            data.parent_session_id = updates.parent_session_id.clone();
        }
    }
}

fn apply_replacing(data: &mut SessionData, updates: &SessionData, provided_keys: Option<&Value>) {
    data.summary = updates.summary.clone();
    data.branch = updates.branch.clone();
    data.commit = updates.commit.clone();
    data.dirty_files = updates.dirty_files.clone();

    let was_provided = |key: &str| provided_keys.and_then(|v| v.get(key)).is_some();

    if was_provided("decisions") {
        data.decisions = updates.decisions.clone();
    }
    if was_provided("blockers") {
        data.blockers = updates.blockers.clone();
    }
    if was_provided("checklist") {
        data.checklist = updates.checklist.clone();
    }
    if was_provided("handoff_notes") {
        data.handoff_notes = updates.handoff_notes.clone();
    }
    if was_provided("references") {
        data.references = updates.references.clone();
    }
    if was_provided("context_pointers") {
        data.context_pointers = updates.context_pointers.clone();
    }
    if updates.environment.is_some() {
        data.environment = updates.environment.clone();
    }
    if updates.timeline.is_some() {
        data.timeline = updates.timeline.clone();
    }
    if updates.label.is_some() {
        data.label = updates.label.clone();
    }
    if was_provided("related_task_ids") && !updates.related_task_ids.is_empty() {
        data.related_task_ids = updates.related_task_ids.clone();
    }
    if let Some(roadmap) = &updates.roadmap {
        data.roadmap = (!roadmap.is_null()).then(|| roadmap.clone());
    }
}

fn apply_merging(data: &mut SessionData, updates: &SessionData) {
    append_missing(&mut data.decisions, &updates.decisions, |a, b| a == b);
    append_missing(&mut data.blockers, &updates.blockers, |a, b| a == b);
    append_missing(&mut data.checklist, &updates.checklist, same_entry);
    append_missing(&mut data.handoff_notes, &updates.handoff_notes, |a, b| {
        a == b
    });
    append_missing(&mut data.references, &updates.references, |a, b| a == b);
    append_missing(
        &mut data.context_pointers,
        &updates.context_pointers,
        |a, b| a == b,
    );
    append_missing(
        &mut data.related_task_ids,
        &updates.related_task_ids,
        |a, b| a == b,
    );
    if data.environment.is_none() {
        data.environment = updates.environment.clone();
    }
    if data.timeline.is_none() {
        data.timeline = updates.timeline.clone();
    }
    if data.label.is_none() {
        data.label = updates.label.clone();
    }
}

/// An unfinished (`active` / `open` / `paused`) session together with the
/// file it lives in. This is what the ownership rules in
/// [`crate::storage::session_target`] operate on: the status is not part of
/// [`SessionData`], it is the file-name suffix.
#[derive(Debug, Clone)]
pub struct SessionEntry {
    pub data: SessionData,
    pub status: String,
    pub path: PathBuf,
}

const UNFINISHED_STATUSES: [&str; 3] = ["active", "open", "paused"];

/// Every status a session file name can end with.
const SESSION_STATUSES: [&str; 4] = ["active", "open", "paused", "closed"];

/// Every active, open and paused session, oldest file name first.
pub fn read_session_entries(sessions_dir: &Path) -> Result<Vec<SessionEntry>> {
    let mut entries = Vec::new();
    if !sessions_dir.exists() {
        return Ok(entries);
    }
    let mut files: Vec<_> = std::fs::read_dir(sessions_dir)?
        .filter_map(|e| e.ok())
        .collect();
    files.sort_by_key(|e| e.file_name());
    for file in files {
        let name = file.file_name().to_string_lossy().to_string();
        let Some(status) = UNFINISHED_STATUSES
            .iter()
            .find(|s| name.ends_with(&format!(".{s}.json")))
        else {
            continue;
        };
        let path = file.path();
        let content = std::fs::read_to_string(&path)
            .with_context(|| format!("Failed to read session: {}", path.display()))?;
        let mut data: SessionData = serde_json::from_str(&content)
            .with_context(|| format!("Failed to parse session: {}", path.display()))?;
        if data.id.is_none() {
            data.id = Some(synthesize_id_from_filename(&name));
        }
        entries.push(SessionEntry {
            data,
            status: (*status).to_string(),
            path,
        });
    }
    Ok(entries)
}

/// Rename a session file to another status (`foo.active.json` ->
/// `foo.paused.json`) and return the new path.
pub fn transition_session_file(path: &Path, to: &str) -> Result<PathBuf> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow::anyhow!("Invalid session path: {}", path.display()))?;
    let base = name
        .strip_suffix(".json")
        .and_then(|rest| rest.rsplit_once('.'))
        .map(|(base, _)| base)
        .ok_or_else(|| anyhow::anyhow!("Not a session file name: {name}"))?;
    let dir = path.parent().unwrap_or(Path::new(""));
    let new_path = free_session_path(dir, base, to, Some(path));
    std::fs::rename(path, &new_path).with_context(|| {
        format!(
            "Failed to transition session file {} -> {}",
            path.display(),
            new_path.display()
        )
    })?;
    Ok(new_path)
}

/// What a caller saw when it chose the session it is about to write: the id and
/// the owner it was classified against (see
/// [`crate::storage::session_target`]). A write re-reads the session under the
/// sessions lock and refuses when the owner is no longer this one, so a
/// decision made on a stale read can never act on a session that changed hands
/// in the meantime (e.g. adopted by another agent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenSession {
    pub id: String,
    pub owner: Option<String>,
}

impl SeenSession {
    pub fn of(entry: &SessionEntry) -> Self {
        SeenSession {
            id: entry.data.id.clone().unwrap_or_default(),
            owner: crate::storage::session_target::effective_owner(&entry.data).map(String::from),
        }
    }
}

/// Why a checked session write did not happen. Nothing was written.
#[derive(Debug, thiserror::Error)]
pub enum SessionWriteError {
    /// The session is no longer unfinished (closed or removed by someone else).
    #[error("Session '{id}' is no longer available: it was closed or removed by another process.")]
    Gone { id: String },
    /// The session changed owner after the caller read it.
    #[error(
        "Session '{id}' changed owner while it was being written (now owned by {}).",
        owner.as_deref().unwrap_or("nobody")
    )]
    OwnerChanged { id: String, owner: Option<String> },
}

/// An exclusive hold on the sessions lock (`agents/_sessions.lock`), shared by
/// every path that rewrites or renames an unfinished session file. The lock is
/// not reentrant: code that already holds it must call the `*_locked` helpers.
struct SessionsLock(std::fs::File);

impl Drop for SessionsLock {
    fn drop(&mut self) {
        // The OS releases the lock when the handle closes right after; an
        // explicit unlock failing changes nothing.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

fn lock_sessions(sessions_dir: &Path) -> Result<SessionsLock> {
    use fs2::FileExt;

    let handoff = sessions_dir.parent().unwrap_or(sessions_dir);
    let lock_dir = handoff.join("agents");
    std::fs::create_dir_all(&lock_dir)
        .with_context(|| format!("Failed to create lock dir: {}", lock_dir.display()))?;
    crate::storage::gitignore::ensure_gitignore_entries(
        handoff,
        &[
            crate::storage::gitignore::AGENTS_DIR,
            crate::storage::gitignore::LOCK_FILES,
        ],
    )?;
    let lock_path = lock_dir.join("_sessions.lock");
    let file = crate::storage::open_lock_file(&lock_path)
        .with_context(|| format!("Failed to open lock file: {}", lock_path.display()))?;
    file.lock_exclusive()
        .context("Failed to lock the sessions directory")?;
    Ok(SessionsLock(file))
}

/// Under the sessions lock: re-read the session `seen` names, check that its
/// owner is still the one the caller saw, and run `write` on the fresh entry.
/// Errors with [`SessionWriteError`] (nothing written) otherwise.
fn with_checked_session<T>(
    sessions_dir: &Path,
    seen: &SeenSession,
    write: impl FnOnce(&SessionEntry) -> Result<T>,
) -> Result<T> {
    let _lock = lock_sessions(sessions_dir)?;
    let entry = read_session_entries(sessions_dir)?
        .into_iter()
        .find(|e| e.data.id.as_deref() == Some(seen.id.as_str()))
        .ok_or_else(|| SessionWriteError::Gone {
            id: seen.id.clone(),
        })?;
    let current = crate::storage::session_target::effective_owner(&entry.data);
    if current != seen.owner.as_deref() {
        return Err(SessionWriteError::OwnerChanged {
            id: seen.id.clone(),
            owner: current.map(String::from),
        }
        .into());
    }
    write(&entry)
}

/// Rename the session `seen` names to another status, provided it still has
/// the owner `seen` recorded (see [`SeenSession`]).
pub fn transition_session_checked(
    sessions_dir: &Path,
    seen: &SeenSession,
    to: &str,
) -> Result<PathBuf> {
    with_checked_session(sessions_dir, seen, |entry| {
        transition_session_file(&entry.path, to)
    })
}

/// Apply `updates` to the session `seen` names and optionally move it to
/// another status, returning the final path. Works on any unfinished status,
/// so a `close_session_id` of a paused session records its summary too. The
/// session is re-read and its owner re-checked under the sessions lock (see
/// [`SeenSession`]).
pub fn update_session_at(
    sessions_dir: &Path,
    seen: &SeenSession,
    updates: &SessionData,
    provided_keys: Option<&Value>,
    transition_to: Option<&str>,
    mode: WriteMode,
) -> Result<PathBuf> {
    with_checked_session(sessions_dir, seen, |entry| {
        let path = &entry.path;
        let mut data = entry.data.clone();
        apply_session_updates(&mut data, updates, provided_keys, mode);
        let updated = serde_json::to_string_pretty(&data).context("Failed to serialize session")?;
        crate::storage::atomic_write(path, updated.as_bytes())
            .with_context(|| format!("Failed to write session: {}", path.display()))?;
        match transition_to {
            Some(status) => {
                let new_path =
                    free_session_path(sessions_dir, &session_base_name(&data), status, Some(path));
                std::fs::rename(path, &new_path).with_context(|| {
                    format!(
                        "Failed to transition session to {status}: {}",
                        path.display()
                    )
                })?;
                Ok(new_path)
            }
            None => Ok(path.to_path_buf()),
        }
    })
}

/// Read-modify-write one session in place: `change` receives the freshly read
/// session (not the caller's earlier copy, so concurrent additions are kept)
/// and the result is written back, all under the sessions lock and only while
/// the owner is still the one `seen` recorded. Returns what `change` returned
/// and the session as written.
pub fn modify_session<T>(
    sessions_dir: &Path,
    seen: &SeenSession,
    change: impl FnOnce(&mut SessionData) -> Result<T>,
) -> Result<(T, SessionData)> {
    with_checked_session(sessions_dir, seen, |entry| {
        let mut data = entry.data.clone();
        let out = change(&mut data)?;
        let updated = serde_json::to_string_pretty(&data).context("Failed to serialize session")?;
        crate::storage::atomic_write(&entry.path, updated.as_bytes())
            .with_context(|| format!("Failed to write session: {}", entry.path.display()))?;
        Ok((out, data))
    })
}

/// Who a session is being handed to by [`adopt_session`].
#[derive(Debug, Clone, Copy)]
pub struct OwnerStamp<'a> {
    pub agent_id: &'a str,
    pub worktree: &'a str,
    pub scope: &'a str,
}

/// What a session looked like before [`adopt_session`] rewrote it.
#[derive(Debug, Clone)]
pub struct AdoptOutcome {
    pub path: PathBuf,
    pub data: SessionData,
    pub previous_owner: Option<String>,
    pub previous_worktree: Option<String>,
    pub previous_scope: Option<String>,
}

/// Hand an unfinished session to `stamp` and put it in `to_status`.
///
/// `expected_owner` is the owner the caller saw when it decided to adopt. The
/// comparison and the rewrite happen under the sessions lock, so of two
/// processes adopting the same session at once exactly one wins and the other
/// gets an error naming the new owner instead of silently overwriting it
/// (spec §4.4' SHOULD-FIX 12). The body's `agent_id`, `worktree` and `scope`
/// are replaced by the new owner's; the old values are returned for the
/// event detail.
pub fn adopt_session(
    sessions_dir: &Path,
    session_id: &str,
    expected_owner: Option<&str>,
    stamp: &OwnerStamp<'_>,
    to_status: &str,
) -> Result<AdoptOutcome> {
    let _lock = lock_sessions(sessions_dir)?;
    adopt_locked(sessions_dir, session_id, expected_owner, stamp, to_status)
}

fn adopt_locked(
    sessions_dir: &Path,
    session_id: &str,
    expected_owner: Option<&str>,
    stamp: &OwnerStamp<'_>,
    to_status: &str,
) -> Result<AdoptOutcome> {
    let entries = read_session_entries(sessions_dir)?;
    let entry = entries
        .iter()
        .find(|e| e.data.id.as_deref() == Some(session_id))
        .ok_or_else(|| anyhow::anyhow!("Session '{session_id}' is no longer available"))?;
    let current_owner = crate::storage::session_target::effective_owner(&entry.data);
    if current_owner != expected_owner {
        anyhow::bail!(
            "Session '{session_id}' changed owner while it was being adopted (now owned by {}). \
             Reload and try again.",
            current_owner.unwrap_or("nobody")
        );
    }
    let previous_owner = current_owner.map(String::from);
    let previous_worktree = entry.data.worktree.clone();
    let previous_scope = entry.data.scope.clone();

    let mut data = entry.data.clone();
    data.agent_id = Some(stamp.agent_id.to_string());
    data.owner_v = Some(crate::storage::session_target::OWNER_V);
    data.worktree = Some(stamp.worktree.to_string());
    data.scope = Some(stamp.scope.to_string());
    let content = serde_json::to_string_pretty(&data).context("Failed to serialize session")?;
    crate::storage::atomic_write(&entry.path, content.as_bytes())
        .with_context(|| format!("Failed to write session: {}", entry.path.display()))?;
    let path = if entry.status == to_status {
        entry.path.clone()
    } else {
        transition_session_file(&entry.path, to_status)?
    };
    Ok(AdoptOutcome {
        path,
        data,
        previous_owner,
        previous_worktree,
        previous_scope,
    })
}

fn find_and_update_active_session(
    sessions_dir: &Path,
    session_id: &str,
    updates: &SessionData,
    transition_to: Option<&str>,
    provided_keys: Option<&Value>,
) -> Result<Option<PathBuf>> {
    let suffix = ".active.json";

    if !sessions_dir.exists() {
        return Ok(None);
    }

    let mut matches: Vec<(PathBuf, String, String)> = Vec::new();

    for entry in std::fs::read_dir(sessions_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(suffix) {
            continue;
        }

        let content = std::fs::read_to_string(entry.path())
            .with_context(|| format!("Failed to read session: {}", entry.path().display()))?;
        let data: SessionData = serde_json::from_str(&content)
            .with_context(|| format!("Failed to parse session: {}", entry.path().display()))?;

        let file_id = data.id.as_deref().unwrap_or("").to_string();
        let resolved_id = if file_id.is_empty() {
            synthesize_id_from_filename(&name)
        } else {
            file_id
        };

        if ids_match(&resolved_id, session_id) {
            matches.push((entry.path(), name, resolved_id));
        }
    }

    if matches.len() > 1 {
        let candidates: Vec<&str> = matches.iter().map(|(_, _, id)| id.as_str()).collect();
        anyhow::bail!(
            "Ambiguous session_id '{}': matched {} sessions ({}). Provide a more specific ID.",
            session_id,
            matches.len(),
            candidates.join(", ")
        );
    }

    if let Some((path, _, _)) = matches.into_iter().next() {
        let content = std::fs::read_to_string(&path)
            .with_context(|| format!("Failed to read session: {}", path.display()))?;
        let mut data: SessionData = serde_json::from_str(&content)
            .with_context(|| format!("Failed to parse session: {}", path.display()))?;

        apply_session_updates(&mut data, updates, provided_keys, WriteMode::Replace);

        let updated_content =
            serde_json::to_string_pretty(&data).context("Failed to serialize session")?;
        crate::storage::atomic_write(&path, updated_content.as_bytes())
            .with_context(|| format!("Failed to write session: {}", path.display()))?;

        if let Some(target_status) = transition_to {
            let new_path = free_session_path(
                sessions_dir,
                &session_base_name(&data),
                target_status,
                Some(&path),
            );
            std::fs::rename(&path, &new_path).with_context(|| {
                format!(
                    "Failed to transition session active->{target_status}: {}",
                    path.display()
                )
            })?;
            return Ok(Some(new_path));
        }

        return Ok(Some(path));
    }

    Ok(None)
}

pub fn update_and_close_active_session(
    sessions_dir: &Path,
    session_id: &str,
    updates: &SessionData,
    provided_keys: Option<&Value>,
) -> Result<Option<PathBuf>> {
    find_and_update_active_session(
        sessions_dir,
        session_id,
        updates,
        Some("closed"),
        provided_keys,
    )
}

pub fn update_active_session(
    sessions_dir: &Path,
    session_id: &str,
    updates: &SessionData,
    provided_keys: Option<&Value>,
) -> Result<Option<PathBuf>> {
    find_and_update_active_session(sessions_dir, session_id, updates, None, provided_keys)
}

/// Whether the session with exactly this id has ended. False when it is in any
/// other status, cannot be found, or cannot be read.
pub fn is_closed_session(sessions_dir: &Path, session_id: &str) -> bool {
    closed_session_matching(sessions_dir, session_id, |id| id == session_id)
}

/// Whether a session whose id starts with `prefix` has ended, for callers that
/// accept the first part of an id.
pub fn is_closed_session_prefix(sessions_dir: &Path, prefix: &str) -> bool {
    closed_session_matching(sessions_dir, prefix, |id| id.starts_with(prefix))
}

/// Whether a closed session has an id that `is_match`, which holds only for ids
/// containing `text`.
fn closed_session_matching(
    sessions_dir: &Path,
    text: &str,
    is_match: impl Fn(&str) -> bool,
) -> bool {
    let Ok(files) = std::fs::read_dir(sessions_dir) else {
        return false;
    };
    files.filter_map(|e| e.ok()).any(|file| {
        let name = file.file_name().to_string_lossy().to_string();
        if !name.ends_with(".closed.json") {
            return false;
        }
        std::fs::read_to_string(file.path())
            .ok()
            // Parsing every closed session is slow, and few can match.
            .filter(|content| content.contains(text))
            .and_then(|content| serde_json::from_str::<SessionData>(&content).ok())
            .is_some_and(|data| data.id.as_deref().is_some_and(&is_match))
    })
}

pub fn read_session_by_id(sessions_dir: &Path, session_id: &str) -> Result<Option<SessionData>> {
    if !sessions_dir.exists() {
        return Ok(None);
    }

    let mut matches: Vec<(SessionData, String)> = Vec::new();

    for entry in std::fs::read_dir(sessions_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".json") {
            continue;
        }
        let content = std::fs::read_to_string(entry.path())
            .with_context(|| format!("Failed to read session: {}", entry.path().display()))?;
        let data: SessionData = serde_json::from_str(&content)
            .with_context(|| format!("Failed to parse session: {}", entry.path().display()))?;

        let file_id = data.id.as_deref().unwrap_or("");
        let resolved_id = if file_id.is_empty() {
            synthesize_id_from_filename(&name)
        } else {
            file_id.to_string()
        };

        if ids_match(&resolved_id, session_id) {
            matches.push((data, resolved_id));
        }
    }

    if matches.len() > 1 {
        let candidates: Vec<&str> = matches.iter().map(|(_, id)| id.as_str()).collect();
        anyhow::bail!(
            "Ambiguous session_id '{}': matched {} sessions ({}). Provide a more specific ID.",
            session_id,
            matches.len(),
            candidates.join(", ")
        );
    }

    Ok(matches.into_iter().next().map(|(data, _)| data))
}

/// The caller a forked session is created for.
#[derive(Debug, Clone, Copy)]
pub struct ForkOwner<'a> {
    pub agent_id: Option<&'a str>,
    pub worktree: &'a str,
    pub scope: &'a str,
}

/// What the forked session says about itself.
#[derive(Debug, Clone)]
pub struct ForkSpec<'a> {
    pub summary: &'a str,
    pub label: Option<&'a str>,
    pub timeline: Option<&'a str>,
    pub related_task_ids: Vec<String>,
    /// Source fields the fork copies (`decisions`, `context_pointers`, ...).
    pub inherit: &'a [&'a str],
}

pub fn fork_session(
    sessions_dir: &Path,
    source: &SessionData,
    spec: ForkSpec<'_>,
    owner: &ForkOwner<'_>,
) -> Result<SessionData> {
    let ForkSpec {
        summary,
        label,
        timeline,
        related_task_ids,
        inherit,
    } = spec;
    let source_id = source
        .id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("Source session has no ID"))?;

    let mut forked = SessionData {
        version: source.version,
        id: Some(generate_session_id()),
        ended_at: None,
        summary: summary.to_string(),
        branch: None,
        commit: None,
        dirty_files: Vec::new(),
        decisions: Vec::new(),
        blockers: Vec::new(),
        checklist: Vec::new(),
        handoff_notes: Vec::new(),
        references: Vec::new(),
        context_pointers: Vec::new(),
        environment: None,
        timeline: timeline
            .map(String::from)
            .or_else(|| source.timeline.clone()),
        label: label.map(String::from),
        parent_session_id: Some(source_id.to_string()),
        related_task_ids,
        // The fork belongs to whoever forked it, not to the source's owner
        // (FR-V0473-008 AC3).
        agent_id: owner.agent_id.map(String::from),
        owner_v: owner
            .agent_id
            .map(|_| crate::storage::session_target::OWNER_V),
        worktree: Some(owner.worktree.to_string()),
        scope: Some(owner.scope.to_string()),
        // A fork continues the session it was forked from.
        lineage_v: Some(crate::storage::lineage::LINEAGE_V),
        continues: Some(vec![source_id.to_string()]),
        lineage_end: None,
        worktree_key: crate::storage::worktree_key(Path::new(owner.worktree)),
        // The fork works on the same plans; an approval is not copied.
        roadmap: stored_roadmap(source).and_then(|source| {
            SessionRoadmap {
                scope: source.scope,
                ..SessionRoadmap::default()
            }
            .to_value()
        }),
    };

    for field in inherit {
        match *field {
            "decisions" => forked.decisions = source.decisions.clone(),
            "context_pointers" => forked.context_pointers = source.context_pointers.clone(),
            "references" => forked.references = source.references.clone(),
            "handoff_notes" => forked.handoff_notes = source.handoff_notes.clone(),
            "environment" => forked.environment = source.environment.clone(),
            "blockers" => forked.blockers = source.blockers.clone(),
            "checklist" => forked.checklist = source.checklist.clone(),
            _ => {}
        }
    }

    write_session_with_status(sessions_dir, &forked, "active")?;
    Ok(forked)
}

pub fn merge_sessions(
    sessions_dir: &Path,
    source_ids: &[&str],
    target_id: &str,
    close_sources: bool,
    caller_agent_id: Option<&str>,
) -> Result<MergeResult> {
    let mut sources: Vec<SessionData> = Vec::new();
    for sid in source_ids {
        let session = read_session_by_id(sessions_dir, sid)?
            .ok_or_else(|| anyhow::anyhow!("Source session not found: {sid}"))?;
        sources.push(session);
    }

    let mut target = read_session_by_id(sessions_dir, target_id)?
        .ok_or_else(|| anyhow::anyhow!("Target session not found: {target_id}"))?;

    let target_actual_id = target.id.clone().unwrap_or_default();

    let mut merged_decisions = 0usize;
    let mut merged_notes = 0usize;
    let mut merged_references = 0usize;
    let mut merged_context_pointers = 0usize;
    let mut conflicts = Vec::new();
    let mut closed_sessions = Vec::new();

    for source in &sources {
        let source_actual_id = source.id.as_deref().unwrap_or("");
        if source_actual_id == target_actual_id {
            continue;
        }

        for d in &source.decisions {
            let decision_text = d.get("decision").and_then(|v| v.as_str()).unwrap_or("");
            let already_exists = target.decisions.iter().any(|td| {
                td.get("decision").and_then(|v| v.as_str()).unwrap_or("") == decision_text
            });
            if already_exists {
                conflicts.push(MergeConflict {
                    conflict_type: "decision_conflict".to_string(),
                    description: format!("Duplicate decision: {decision_text}"),
                    session_a: target_actual_id.clone(),
                    session_b: source_actual_id.to_string(),
                });
            } else {
                target.decisions.push(d.clone());
                merged_decisions += 1;
            }
        }

        for n in &source.handoff_notes {
            target.handoff_notes.push(n.clone());
            merged_notes += 1;
        }

        for r in &source.references {
            let label = r.get("label").and_then(|v| v.as_str()).unwrap_or("");
            let already_exists = target
                .references
                .iter()
                .any(|tr| tr.get("label").and_then(|v| v.as_str()).unwrap_or("") == label);
            if !already_exists {
                target.references.push(r.clone());
                merged_references += 1;
            }
        }

        for cp in &source.context_pointers {
            let path = cp.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let already_exists = target
                .context_pointers
                .iter()
                .any(|tcp| tcp.get("path").and_then(|v| v.as_str()).unwrap_or("") == path);
            if !already_exists {
                target.context_pointers.push(cp.clone());
                merged_context_pointers += 1;
            }
        }

        for task_id in &source.related_task_ids {
            if !target.related_task_ids.contains(task_id) {
                target.related_task_ids.push(task_id.clone());
            }
        }

        if close_sources {
            if let Some(path) = close_session_by_id(sessions_dir, source_actual_id)? {
                let _ = path;
                closed_sessions.push(source_actual_id.to_string());
            }
        }
    }

    // The target now continues every other source. Old data gets `lineage_v`
    // with the first appended id, because `continues` alone is ignored without it.
    let appended: Vec<String> = sources
        .iter()
        .filter_map(|s| s.id.clone())
        .filter(|id| *id != target_actual_id)
        .collect();
    if !appended.is_empty() {
        let continues = target.continues.get_or_insert_with(Vec::new);
        for id in appended {
            if !continues.contains(&id) {
                continues.push(id);
            }
        }
        target
            .lineage_v
            .get_or_insert(crate::storage::lineage::LINEAGE_V);
    }

    let dropped_approval = merge_roadmaps(&mut target, &sources);

    // The merge target is an existing session, not a new one: its owner is
    // only ever filled in, never replaced (FR-V0473-008 AC3).
    if crate::storage::session_target::effective_owner(&target).is_none() {
        if let Some(agent) = caller_agent_id {
            target.agent_id = Some(agent.to_string());
            target.owner_v = Some(crate::storage::session_target::OWNER_V);
        }
    }

    update_session_in_place(sessions_dir, &target_actual_id, &target)?;

    let merged_owner = crate::storage::session_target::effective_owner(&target).map(String::from);
    Ok(MergeResult {
        merged_session_id: target_actual_id,
        merged_owner,
        merged_decisions,
        merged_notes,
        merged_references,
        merged_context_pointers,
        conflicts,
        closed_sessions,
        dropped_approval,
    })
}

/// The record of a session, when it has a readable one. An unreadable one has
/// nothing to hand on; `load_context` reports it for the session that holds it.
fn stored_roadmap(data: &SessionData) -> Option<SessionRoadmap> {
    let stored = data.roadmap.as_ref()?;
    SessionRoadmap::parse(Some(stored)).ok()
}

/// Unites the plan scopes of `sources` into `target`'s. No approval survives
/// a merge: nobody approved the united scope. Returns the one that was
/// dropped from the target.
fn merge_roadmaps(target: &mut SessionData, sources: &[SessionData]) -> Option<Approval> {
    let target_id = target.id.clone();
    // An unreadable record of the target is left as it is.
    let mut merged = match SessionRoadmap::parse(target.roadmap.as_ref()) {
        Ok(record) => record,
        Err(_) => return None,
    };
    let others: Vec<SessionRoadmap> = sources
        .iter()
        .filter(|s| s.id != target_id)
        .filter_map(stored_roadmap)
        .collect();
    merged.scope = union(
        std::iter::once(&merged.scope)
            .chain(others.iter().map(|r| &r.scope))
            .flatten(),
    );
    let dropped = merged.approval.take();
    target.roadmap = merged.to_value();
    dropped
}

/// The `roadmap` value of each of the sessions `ids`, whatever their status,
/// in the order of `ids`. A session without one, or that cannot be found or
/// read, has no entry: it has nothing to hand on.
pub fn read_session_roadmaps(
    sessions_dir: &Path,
    entries: &[SessionEntry],
    ids: &[String],
) -> Vec<Value> {
    let closed = |id: &str| -> Option<SessionData> {
        std::fs::read_dir(sessions_dir)
            .ok()?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".closed.json"))
            // Parsing every closed session is slow, and only one has the id.
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .filter(|content| content.contains(id))
            .filter_map(|content| serde_json::from_str::<SessionData>(&content).ok())
            .find(|data| data.id.as_deref() == Some(id))
    };
    ids.iter()
        .filter_map(
            |id| match entries.iter().find(|e| e.data.id.as_deref() == Some(id)) {
                Some(entry) => entry.data.roadmap.clone(),
                None => closed(id)?.roadmap,
            },
        )
        .collect()
}

fn update_session_in_place(
    sessions_dir: &Path,
    session_id: &str,
    updated: &SessionData,
) -> Result<()> {
    if !sessions_dir.exists() {
        anyhow::bail!("Sessions directory not found");
    }

    let mut matches: Vec<(PathBuf, String)> = Vec::new();

    for entry in std::fs::read_dir(sessions_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".json") {
            continue;
        }
        let content = std::fs::read_to_string(entry.path())?;
        let data: SessionData = serde_json::from_str(&content)?;
        let file_id = data.id.as_deref().unwrap_or("");
        let resolved_id = if file_id.is_empty() {
            synthesize_id_from_filename(&name)
        } else {
            file_id.to_string()
        };
        if ids_match(&resolved_id, session_id) {
            matches.push((entry.path(), resolved_id));
        }
    }

    if matches.len() > 1 {
        let candidates: Vec<&str> = matches.iter().map(|(_, id)| id.as_str()).collect();
        anyhow::bail!(
            "Ambiguous session_id '{}': matched {} sessions ({}). Provide a more specific ID.",
            session_id,
            matches.len(),
            candidates.join(", ")
        );
    }

    if let Some((path, _)) = matches.into_iter().next() {
        let serialized =
            serde_json::to_string_pretty(updated).context("Failed to serialize session")?;
        crate::storage::atomic_write(path, serialized.as_bytes())?;
        return Ok(());
    }

    anyhow::bail!("Session not found for in-place update: {session_id}")
}

#[derive(Debug)]
pub struct MergeConflict {
    pub conflict_type: String,
    pub description: String,
    pub session_a: String,
    pub session_b: String,
}

#[derive(Debug)]
pub struct MergeResult {
    pub merged_session_id: String,
    /// The owner of the merged session, when it has a known one.
    pub merged_owner: Option<String>,
    pub merged_decisions: usize,
    pub merged_notes: usize,
    pub merged_references: usize,
    pub merged_context_pointers: usize,
    pub conflicts: Vec<MergeConflict>,
    pub closed_sessions: Vec<String>,
    /// The approval the target held before the merge.
    pub dropped_approval: Option<Approval>,
}

/// One closed session removed by [`prune_closed_sessions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrunedSession {
    /// The session id from the file body, or the id synthesized from the
    /// file name for old files that carry none.
    pub id: String,
    pub file_name: String,
}

#[derive(Debug, Default)]
pub struct PruneOutcome {
    pub removed: Vec<PrunedSession>,
    /// Closed sessions still on disk above `limit` solely because they are
    /// heads (see [`prune_closed_sessions`]).
    pub retained_for_head: u32,
}

/// A closed session file with the data the prune order and head choice need.
struct ClosedEntry {
    path: PathBuf,
    file_name: String,
    id: String,
    ended_at: Option<chrono::DateTime<chrono::FixedOffset>>,
}

/// The UTC instant embedded in a session id (`s-YYYYMMDD-HHMMSS-uuuuuu`, or
/// the `-000000` form synthesized from an old file name).
pub(crate) fn timestamp_from_id(id: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    let rest = id.strip_prefix("s-")?;
    let naive = chrono::NaiveDateTime::parse_from_str(rest.get(..22)?, "%Y%m%d-%H%M%S-%6f").ok()?;
    Some(naive.and_utc().fixed_offset())
}

/// Every `*.closed.json`, oldest first.
///
/// Age is the parsed `ended_at` (the same notion of "newest" as
/// [`read_latest_closed_session`]), with the file name as tie-breaker. The
/// file name alone is not an age order: it carries the `ended_at` second
/// followed by the summary slug, so two saves within one second would sort by
/// slug. When `ended_at` is absent or unreadable the timestamp in the session
/// id stands in; a file with neither sorts as the oldest.
fn closed_entries_oldest_first(sessions_dir: &Path) -> Result<Vec<ClosedEntry>> {
    let mut entries: Vec<ClosedEntry> = Vec::new();
    for entry in std::fs::read_dir(sessions_dir)? {
        let entry = entry?;
        let file_name = entry.file_name().to_string_lossy().to_string();
        if !file_name.ends_with(".closed.json") {
            continue;
        }
        let path = entry.path();
        // An unreadable or unparseable file is still a closed session that
        // counts toward the limit; it just has no id or timestamp of its own.
        let parsed: Option<SessionData> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|c| serde_json::from_str(&c).ok());
        let (id, ended_at) = match parsed {
            Some(mut d) => {
                let id =
                    d.id.get_or_insert_with(|| synthesize_id_from_filename(&file_name))
                        .clone();
                (id, session_age(&d))
            }
            None => (synthesize_id_from_filename(&file_name), None),
        };
        entries.push(ClosedEntry {
            path,
            file_name,
            id,
            ended_at,
        });
    }
    entries.sort_by(|a, b| {
        a.ended_at
            .cmp(&b.ended_at)
            .then_with(|| a.file_name.cmp(&b.file_name))
    });
    Ok(entries)
}

/// The ids of the closed sessions that are lineage heads (see
/// [`crate::storage::lineage`]), over every closed session on disk. Callers
/// hand the result to [`prune_closed_sessions`], which never removes them.
pub fn closed_head_ids(sessions_dir: &Path) -> Result<HashSet<String>> {
    if !sessions_dir.exists() {
        return Ok(HashSet::new());
    }
    // Like the prune loop, an unparseable file is skipped rather than failing
    // the save that triggered pruning: it can only make a head go unnoticed
    // when the file itself was that head, and a file that cannot be read is not
    // one `load_context` could return either.
    let mut closed = Vec::new();
    for entry in std::fs::read_dir(sessions_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".closed.json") {
            continue;
        }
        let parsed: Option<SessionData> = std::fs::read_to_string(entry.path())
            .ok()
            .and_then(|c| serde_json::from_str(&c).ok());
        if let Some(mut data) = parsed {
            data.id
                .get_or_insert_with(|| synthesize_id_from_filename(&name));
            closed.push(data);
        }
    }
    Ok(crate::storage::lineage::head_ids(&closed))
}

/// Prune the oldest closed sessions down to `limit`, never removing a head.
///
/// `limit == 0` means "no limit" and removes nothing: a zero used to wipe
/// every closed session. Sessions whose id is in `heads` are skipped, so the
/// result can exceed `limit`; the overshoot is reported in
/// [`PruneOutcome::retained_for_head`]. Only closed sessions are considered.
pub fn prune_closed_sessions(
    sessions_dir: &Path,
    limit: u32,
    heads: &HashSet<String>,
) -> Result<PruneOutcome> {
    let mut outcome = PruneOutcome::default();
    if limit == 0 || !sessions_dir.exists() {
        return Ok(outcome);
    }

    let entries = closed_entries_oldest_first(sessions_dir)?;
    let mut remaining = entries.len();
    for entry in &entries {
        if remaining <= limit as usize {
            break;
        }
        if heads.contains(&entry.id) {
            continue;
        }
        std::fs::remove_file(&entry.path)
            .with_context(|| format!("Failed to remove old session: {}", entry.path.display()))?;
        outcome.removed.push(PrunedSession {
            id: entry.id.clone(),
            file_name: entry.file_name.clone(),
        });
        remaining -= 1;
    }
    outcome.retained_for_head = remaining.saturating_sub(limit as usize) as u32;

    Ok(outcome)
}

/// Count-only prune: delete the oldest closed sessions beyond `limit`,
/// head-agnostic, and return how many were removed. `limit == 0` removes
/// nothing. Head-aware pruning with events is [`prune_closed_sessions`].
pub fn enforce_history_limit(sessions_dir: &Path, limit: u32) -> Result<u32> {
    Ok(prune_closed_sessions(sessions_dir, limit, &HashSet::new())?
        .removed
        .len() as u32)
}

/// Write a new session. Never replaces another one, see [`free_session_path`].
pub fn write_session_with_status(
    sessions_dir: &Path,
    data: &SessionData,
    status: &str,
) -> Result<PathBuf> {
    let mut data = data.clone();
    if data.id.is_none() {
        data.id = Some(generate_session_id());
    }

    let _lock = lock_sessions(sessions_dir)?;
    let content = serde_json::to_string_pretty(&data).context("Failed to serialize session")?;
    loop {
        let path = free_session_path(sessions_dir, &session_base_name(&data), status, None);
        if crate::storage::atomic_create(&path, content.as_bytes())
            .with_context(|| format!("Failed to write session: {}", path.display()))?
        {
            return Ok(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str) -> SessionData {
        SessionData {
            id: Some(id.to_string()),
            summary: "same work".to_string(),
            ended_at: Some("2026-12-24T01:02:03Z".to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn a_session_name_in_use_in_any_status_is_not_reused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sessions");
        std::fs::create_dir_all(&dir).unwrap();
        let names: Vec<String> = [("s-1", "closed"), ("s-2", "active"), ("s-3", "closed")]
            .iter()
            .map(|(id, status)| {
                let path = write_session_with_status(&dir, &session(id), status).unwrap();
                path.file_name().unwrap().to_string_lossy().to_string()
            })
            .collect();
        assert_eq!(
            names,
            [
                "20261224-010203-same-work.closed.json",
                "20261224-010203-same-work_2.active.json",
                "20261224-010203-same-work_3.closed.json",
            ]
        );
    }

    /// Versions before v0.51.3 could leave two sessions with one base name.
    #[test]
    fn a_status_change_does_not_replace_a_session_of_the_same_name() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |id: &str, status: &str| {
            let path = tmp.path().join(format!("20261224-010203-x.{status}.json"));
            std::fs::write(&path, serde_json::to_string(&session(id)).unwrap()).unwrap();
            path
        };
        let active = write("s-1", "active");
        let paused = write("s-2", "paused");

        let moved = transition_session_file(&active, "paused").unwrap();

        assert!(std::fs::read_to_string(&paused).unwrap().contains("s-2"));
        assert!(std::fs::read_to_string(&moved).unwrap().contains("s-1"));
        assert!(!active.exists());
    }

    #[test]
    fn closing_a_session_does_not_replace_a_closed_one_of_the_same_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sessions");
        std::fs::create_dir_all(&dir).unwrap();
        let closed = write_session_with_status(&dir, &session("s-1"), "closed").unwrap();
        // Another name until the closing call gives it the same summary.
        let other = SessionData {
            summary: "started".to_string(),
            ..session("s-2")
        };
        write_session_with_status(&dir, &other, "active").unwrap();
        let seen = SeenSession {
            id: "s-2".to_string(),
            owner: None,
        };

        let path = update_session_at(
            &dir,
            &seen,
            &session("s-2"),
            None,
            Some("closed"),
            WriteMode::Replace,
        )
        .unwrap();

        assert_ne!(path, closed);
        for (path, id) in [(&closed, "s-1"), (&path, "s-2")] {
            let text = std::fs::read_to_string(path).unwrap();
            assert!(text.contains(&format!("\"{id}\"")), "{text}");
        }
    }
}
