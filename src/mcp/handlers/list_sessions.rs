use super::HandlerContext;
use anyhow::{Context, Result};
use serde_json::{json, Value};

pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;
    let sessions_dir = handoff.join("sessions");

    let status_filter = arguments.get("status_filter").and_then(|v| v.as_str());
    let timeline_filter = arguments.get("timeline").and_then(|v| v.as_str());
    let limit = arguments
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(20) as usize;
    let include_children = arguments
        .get("include_children")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if !sessions_dir.exists() {
        return serde_json::to_string_pretty(&json!([])).map_err(Into::into);
    }

    let mut sessions: Vec<Value> = Vec::new();

    for entry in std::fs::read_dir(&sessions_dir)
        .with_context(|| format!("Failed to read sessions dir: {}", sessions_dir.display()))?
    {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".json") {
            continue;
        }

        let status = extract_session_status(&name);
        if let Some(filter) = status_filter {
            if status != filter {
                continue;
            }
        }

        let content = match std::fs::read_to_string(entry.path()) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let data: Value = match serde_json::from_str(&content) {
            Ok(d) => d,
            Err(_) => continue,
        };

        let id = data
            .get("id")
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| synthesize_id_from_filename(&name));

        let timeline = data.get("timeline").and_then(|v| v.as_str());
        if let Some(tl_filter) = timeline_filter {
            if timeline.is_none_or(|tl| tl != tl_filter) {
                continue;
            }
        }

        let summary = data.get("summary").and_then(|v| v.as_str()).unwrap_or("");
        let label = data.get("label").and_then(|v| v.as_str());
        let parent_session_id = data.get("parent_session_id").and_then(|v| v.as_str());
        let started_at = data.get("started_at").and_then(|v| v.as_str());
        let ended_at = data.get("ended_at").and_then(|v| v.as_str());
        let branch = data.get("branch").and_then(|v| v.as_str());
        let commit = data.get("commit").and_then(|v| v.as_str());
        let scope = data.get("scope").and_then(|v| v.as_str());
        let agent_id = data.get("agent_id").and_then(|v| v.as_str());
        let worktree = data
            .get("worktree")
            .and_then(|v| v.as_str())
            .map(crate::storage::paths::plain);

        let decisions_count = data
            .get("decisions")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);

        let checklist = data.get("checklist").and_then(|v| v.as_array());
        let checklist_count = checklist.map(|a| a.len()).unwrap_or(0);
        let checklist_checked = checklist
            .map(|a| {
                a.iter()
                    .filter(|item| {
                        item.get("checked")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false)
                    })
                    .count()
            })
            .unwrap_or(0);

        let mut entry = json!({
            "id": id,
            "status": status,
            "summary": summary,
            "started_at": started_at,
            "ended_at": ended_at,
            "branch": branch,
            "commit": commit,
            "decisions_count": decisions_count,
            "checklist_progress": format!("{}/{}", checklist_checked, checklist_count),
        });
        if let Some(tl) = timeline {
            entry["timeline"] = json!(tl);
        }
        if let Some(lbl) = label {
            entry["label"] = json!(lbl);
        }
        if let Some(pid) = parent_session_id {
            entry["parent_session_id"] = json!(pid);
        }
        if let Some(sc) = scope {
            entry["scope"] = json!(sc);
        }
        if let Some(aid) = agent_id {
            entry["agent_id"] = json!(aid);
        }
        if let Some(wt) = worktree {
            entry["worktree"] = json!(wt);
        }
        sessions.push(entry);
    }

    sessions.sort_by(|a, b| {
        let a_time = a.get("ended_at").and_then(|v| v.as_str()).unwrap_or("");
        let b_time = b.get("ended_at").and_then(|v| v.as_str()).unwrap_or("");
        b_time.cmp(a_time)
    });

    let all_sessions_for_children = if include_children {
        sessions.clone()
    } else {
        Vec::new()
    };

    sessions.truncate(limit);

    if include_children {
        for session in &mut sessions {
            let sid = session.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if sid.is_empty() {
                continue;
            }
            let children: Vec<Value> = all_sessions_for_children
                .iter()
                .filter(|s| {
                    s.get("parent_session_id")
                        .and_then(|v| v.as_str())
                        .is_some_and(|pid| pid == sid)
                })
                .map(|s| {
                    json!({
                        "id": s.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                        "summary": s.get("summary").and_then(|v| v.as_str()).unwrap_or(""),
                        "status": s.get("status").and_then(|v| v.as_str()).unwrap_or(""),
                        "label": s.get("label").and_then(|v| v.as_str()),
                    })
                })
                .collect();
            if !children.is_empty() {
                session["children"] = json!(children);
            }
        }
    }

    serde_json::to_string_pretty(&sessions).map_err(Into::into)
}

fn extract_session_status(filename: &str) -> &str {
    let name = filename.strip_suffix(".json").unwrap_or(filename);
    if name.ends_with(".open") {
        "open"
    } else if name.ends_with(".active") {
        "active"
    } else if name.ends_with(".paused") {
        "paused"
    } else if name.ends_with(".closed") {
        "closed"
    } else {
        "unknown"
    }
}

fn synthesize_id_from_filename(filename: &str) -> String {
    let name = filename.strip_suffix(".json").unwrap_or(filename);
    let base = name
        .strip_suffix(".open")
        .or_else(|| name.strip_suffix(".active"))
        .or_else(|| name.strip_suffix(".paused"))
        .or_else(|| name.strip_suffix(".closed"))
        .unwrap_or(name);
    format!("s-{}", &base[..std::cmp::min(base.len(), 20)])
}
