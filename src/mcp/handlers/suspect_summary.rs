//! The suspects `handoff_load_context` shows (SPEC-SUS-002).
//!
//! Finding them takes the whole trace graph, which a session start must not
//! wait for. They are worked out when a session is closed or a suspect is
//! cleared, and kept in `.handoff/trace/suspect_summary.json`, a derived file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::trace::load_trace_input_read_only;
use crate::storage::docs::docs_dir;
use crate::storage::gitignore::{ensure_gitignore_entry, TRACE_SUSPECT_SUMMARY};
use crate::trace::{Suspect, SuspectKind, TraceGraph};

/// How many suspects are listed, when only those that call for something are
/// reported and when all are.
const MAX_ACTIONABLE: usize = 5;
const MAX_ALL: usize = 20;

const HOW_TO_CLEAR: &str = "After checking: handoff_trace_suspect(action=\"clear\", targets, \
     reason). Target: link {item, upstream}, task {task_id, item: stable_id}, result {result: item}, \
     code {item}. {upstream} alone clears every task and pass of that change: only after looking \
     at all of them. removed_upstream: correct the reference.";
pub(super) const HOW_TO_LIST: &str = "The suspects have not been worked out yet: \
     handoff_trace_suspect() lists them.";
const HOW_TO_REFRESH: &str = "Documents or results changed after this was worked out: \
     handoff_trace_suspect() lists the present suspects.";

#[derive(Debug, Serialize, Deserialize)]
struct Summary {
    /// RFC 3339.
    computed_at: String,
    /// Whether [`Self::items`] and the counts are of all suspects.
    all: bool,
    total: usize,
    by_kind: BTreeMap<String, usize>,
    /// Suspects that are not in `total`.
    informational: usize,
    items: Vec<Value>,
}

fn path(handoff: &Path) -> PathBuf {
    handoff.join(TRACE_SUSPECT_SUMMARY.trim_start_matches('/'))
}

/// Whether [`refresh`] has run for this project.
pub(super) fn exists(handoff: &Path) -> bool {
    path(handoff).is_file()
}

/// One suspect. What names it is what clears it, see [`HOW_TO_CLEAR`].
fn entry(suspect: &Suspect) -> Value {
    let item = &suspect.item;
    match suspect.kind {
        SuspectKind::Link if suspect.clear_target().is_none() => json!({
            "kind": "link",
            "item": item,
            "removed_upstream": suspect.upstream,
        }),
        SuspectKind::Link => json!({
            "kind": "link",
            "item": item,
            "upstream": suspect.upstream,
        }),
        SuspectKind::Task => json!({
            "kind": "task",
            "task_id": suspect.task,
            "stable_id": item,
        }),
        SuspectKind::Result => json!({ "kind": "result", "item": item }),
        SuspectKind::Code => json!({ "kind": "code", "item": item }),
    }
}

/// Works the suspects out and keeps them for the next session start. Does
/// nothing in a project without a layer document.
pub(super) fn refresh(handoff: &Path) -> Result<()> {
    let path = path(handoff);
    if !docs_dir(handoff).is_dir() {
        return Ok(());
    }
    // Taken first: an edit made while this runs makes the result stale.
    let computed_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let loaded = load_trace_input_read_only(handoff, Vec::new())?;
    if loaded.trace_input.layer_doc_ids.is_empty() {
        return Ok(());
    }
    let graph = TraceGraph::build(&loaded.trace_input);
    let all = loaded.trace_input.notice_all_suspects;
    let noticed: Vec<&Suspect> = graph
        .suspects()
        .iter()
        .filter(|s| graph.is_noticed(s))
        .collect();
    let entries: Vec<Value> = noticed.iter().map(|s| entry(s)).collect();
    let mut by_kind = BTreeMap::new();
    for kind in entries.iter().filter_map(|e| e["kind"].as_str()) {
        *by_kind.entry(kind.to_string()).or_default() += 1;
    }
    let summary = Summary {
        computed_at,
        all,
        total: noticed.len(),
        by_kind,
        informational: graph.suspects().len() - noticed.len(),
        items: entries
            .into_iter()
            .take(if all { MAX_ALL } else { MAX_ACTIONABLE })
            .collect(),
    };
    ensure_gitignore_entry(handoff, TRACE_SUSPECT_SUMMARY)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("Failed to create dir: {}", dir.display()))?;
    }
    crate::storage::atomic_write(&path, serde_json::to_string_pretty(&summary)?.as_bytes())
}

/// Whether a document or the results were written after `computed_at`.
fn is_stale(handoff: &Path, computed_at: &str) -> bool {
    let Ok(computed_at) = DateTime::parse_from_rfc3339(computed_at) else {
        return true;
    };
    let computed_at = SystemTime::from(computed_at);
    let documents = std::fs::read_dir(docs_dir(handoff))
        .into_iter()
        .flatten()
        .flatten()
        .map(|file| file.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"));
    documents
        .chain([handoff.join("runs").join("_latest.json")])
        .filter_map(|path| path.metadata().ok()?.modified().ok())
        .any(|modified| modified > computed_at)
}

/// `suspect_summary` of `handoff_load_context`; `null` when there is nothing
/// to say. `notice_all` is the present `[trace] suspect_notice`.
pub(super) fn read(handoff: &Path, notice_all: bool) -> Value {
    let summary = std::fs::read(path(handoff))
        .ok()
        .and_then(|text| serde_json::from_slice::<Summary>(&text).ok());
    let Some(summary) = summary else {
        return Value::Null;
    };
    let stale = summary.all != notice_all || is_stale(handoff, &summary.computed_at);
    if summary.total == 0 && summary.informational == 0 {
        return Value::Null;
    }
    let mut out = json!({ "total": summary.total, "informational": summary.informational });
    if summary.total > 0 {
        out["by_kind"] = json!(summary.by_kind);
        if summary.items.len() < summary.total {
            out["truncated"] = json!(true);
        }
        out["items"] = json!(summary.items);
        out["how_to_clear"] = json!(HOW_TO_CLEAR);
    }
    out["computed_at"] = json!(summary.computed_at);
    out["stale"] = json!(stale);
    if stale {
        out["hint"] = json!(HOW_TO_REFRESH);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(handoff: &Path, all: bool, total: usize, informational: usize) {
        std::fs::create_dir_all(handoff.join("trace")).unwrap();
        std::fs::create_dir_all(docs_dir(handoff)).unwrap();
        let summary = Summary {
            computed_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            all,
            total,
            by_kind: BTreeMap::from([("task".to_string(), total)]),
            informational,
            items: (0..total.min(MAX_ACTIONABLE)).map(|n| json!(n)).collect(),
        };
        std::fs::write(path(handoff), serde_json::to_string(&summary).unwrap()).unwrap();
    }

    #[test]
    fn nothing_is_said_without_a_summary_or_a_suspect() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(read(tmp.path(), false), Value::Null);
        write(tmp.path(), false, 0, 0);
        assert_eq!(read(tmp.path(), false), Value::Null);
        std::fs::write(path(tmp.path()), "not json").unwrap();
        assert_eq!(read(tmp.path(), false), Value::Null);
    }

    #[test]
    fn suspects_for_information_are_only_counted() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), false, 0, 900);
        let out = read(tmp.path(), false);
        assert_eq!(out["informational"], 900);
        assert_eq!(out["stale"], false);
        for key in ["items", "by_kind", "how_to_clear", "hint"] {
            assert!(out.get(key).is_none(), "{key}: {out}");
        }
    }

    #[test]
    fn the_list_is_cut_and_the_count_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), false, MAX_ACTIONABLE + 1, 0);
        let out = read(tmp.path(), false);
        assert_eq!(out["total"], MAX_ACTIONABLE + 1);
        assert_eq!(out["items"].as_array().unwrap().len(), MAX_ACTIONABLE);
        assert_eq!(out["truncated"], true);
    }

    #[test]
    fn a_later_document_or_another_setting_makes_it_stale() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), false, 1, 0);
        assert_eq!(read(tmp.path(), false)["stale"], false);
        let other_setting = read(tmp.path(), true);
        assert_eq!(other_setting["stale"], true);
        assert!(other_setting["hint"].is_string());

        let doc = docs_dir(tmp.path()).join("_doc.x.md");
        std::fs::write(&doc, "x").unwrap();
        let later = SystemTime::now() + std::time::Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&doc)
            .unwrap()
            .set_modified(later)
            .unwrap();
        let out = read(tmp.path(), false);
        assert_eq!(out["stale"], true);
        assert_eq!(out["total"], 1, "what is known is still said");
    }
}
