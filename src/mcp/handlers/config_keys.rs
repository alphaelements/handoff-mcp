//! The configuration keys `handoff_update_config` sets. A key no reader knows
//! would be stored under a success message and never have an effect, so it is
//! an error. One that an older version wrote stays in the file and is read as
//! before.

use anyhow::{bail, Result};
use serde_json::{Map, Value};

use super::arg_check::closest;

/// Every key, as dotted paths. `*` is a name the project chooses; a trailing
/// `**` leaves what is below to the check of that section.
pub const KEYS: &[&str] = &[
    "project.name",
    "project.description",
    "started_at",
    "schedule_mode",
    "labels",
    "settings.history_limit",
    "settings.session_prune_limit",
    "settings.done_task_limit",
    "settings.compact_task_limit",
    "settings.auto_git_summary",
    "settings.require_estimate_hours",
    "settings.ai_estimate_multiplier",
    "settings.default_estimate_hours",
    "settings.schedule_stale_notice",
    "settings.layer_missing_notice",
    "settings.context_files",
    "settings.memory_enabled",
    "settings.memory_dup_threshold",
    "settings.memory_query_min_score",
    "settings.memory_query_relative_threshold",
    "settings.memory_query_limit",
    "settings.memory_stale_days",
    "settings.memory_injected_gc_days",
    "settings.timer_provider",
    "settings.timer_authority_ttl_secs",
    "settings.timer_idle_timeout_minutes",
    "settings.multi_session",
    "settings.custom_fields.**",
    "dashboard.scan_dirs",
    "dashboard.exclude_patterns",
    "dashboard.max_depth",
    "calendar.work_hours_per_day",
    "calendar.closed_weekdays",
    "calendar.closed_dates",
    "calendar.open_dates",
    "calendar.day_hours.*",
    "calendar.schedule_mode",
    "calendar.overwork_limit_percent",
    "calendar.max_utilization",
    "calendar.work_start_hour",
    "calendar.work_end_hour",
    "calendar.max_parallel_tasks",
    "assignees.*.display_name",
    "assignees.*.color",
    "assignees.*.work_hours_per_day",
    "assignees.*.closed_weekdays",
    "assignees.*.closed_dates",
    "assignees.*.open_dates",
    "assignees.*.day_hours.*",
    "assignees.*.work_start_hour",
    "assignees.*.work_end_hour",
    "milestones.*.date",
    "milestones.*.color",
    "milestones.*.description",
    "milestones.*.version",
    "milestones.*.status",
    "milestones.*.order",
    "milestones.*.depends_on",
    "gantt_view.sort",
    "gantt_view.zoom",
    "gantt_view.mode",
    "gantt_view.group_by_milestone",
    "gantt_view.group_by_assignee",
    "gantt_view.show_workload",
    "gantt_view.filter_assignee",
    "gantt_view.workload_view",
    "effort_budget.total_hours",
    "worktree.handoff_root",
    "worktree.auto_link",
    // No longer used, which load_context and get_config say.
    "worktree.session_loop.auto_assign",
    "worktree.session_loop.merge_strategy",
    "worktree.session_loop.max_concurrent_wts",
    "worktree.session_loop.auto_cleanup",
    "trace.layers",
    "trace.id_prefixes.*",
    "trace.layer.**",
    "trace.profile",
    "trace.done_guard",
    "trace.done_guard.mode",
    "trace.done_guard.check_suspects",
    "trace.done_guard.check_profile_layers",
    "trace.done_guard.check_code_drift",
    // Its own check says that it takes a word.
    "trace.orphan_guard.**",
    "trace.suspect_notice.**",
    "trace.profiles.*.extends",
    "trace.profiles.*.layers",
    "trace.profiles.*.implicit_acceptance",
    "trace.profiles.*.max_generated_per_call",
    "trace.profiles.*.default_needs.*",
    "trace.lint.rules.*",
    "trace.lint.require",
    "trace.auto_layer",
    "trace.plan_default_layer",
    "trace.requirement_gate.fail_on",
    "trace.requirement_gate.required_checks",
    "trace.requirement_gate.skip_checks",
    "gui.default_capture_method",
    "gui.capture_methods.*.command",
    "gui.capture_methods.*.description",
    "test.environments.*",
    "session_loop.profile",
    "session_loop.decision_mode",
    // Any name: a project may define commands of its own.
    "commands.**",
    "commands.install",
    "commands.build",
    "commands.test",
    "commands.lint",
    "commands.format",
    "commands.typecheck",
    "commands.smoke",
    "commands.audit",
    "commands.test_scoped",
    "commands.env.*",
    "commands.worktree_env.*",
    "commands.worktree_setup",
    "commands.worktree_parallel",
    "commands.verification.mode",
    "commands.verification.red",
    "onboarding.preset",
    "onboarding.preflight",
    "onboarding.next_step",
    "onboarding.smoke_check",
    "onboarding.release_guard",
    "onboarding.security_min_nfr",
    "onboarding.command_timeout_sec",
    "onboarding.smoke_timeout_sec",
    "onboarding.secret_file_patterns",
    "release.manual_checks",
    // `[roadmap]` names its own keys in the error.
    "roadmap.**",
];

/// Fails when `updates` sets a key that is in none of [`KEYS`]. The fields of
/// a table given as one value are looked at as well.
pub(super) fn reject_unknown(updates: &Map<String, Value>) -> Result<()> {
    for (key, value) in updates {
        check(key, value)?;
    }
    Ok(())
}

fn check(key: &str, value: &Value) -> Result<()> {
    match lookup(key) {
        Found::Key => Ok(()),
        Found::Table => match value.as_object() {
            Some(table) => table
                .iter()
                .try_for_each(|(name, value)| check(&format!("{key}.{name}"), value)),
            None => bail!(
                "'{key}' is a section, not a setting (got {value}); nothing was changed. Name a \
                 key in it: {}",
                below(key).join(", ")
            ),
        },
        Found::Nothing => {
            let concrete: Vec<String> = KEYS.iter().map(|k| with_names_of(k, key)).collect();
            let hint = match closest(key, concrete.iter().map(String::as_str)) {
                Some(known) => format!(" Did you mean '{known}'?"),
                None => String::new(),
            };
            bail!("unknown configuration key '{key}'; nothing was changed.{hint}")
        }
    }
}

enum Found {
    Key,
    /// `key` is above known keys.
    Table,
    Nothing,
}

fn lookup(key: &str) -> Found {
    let parts: Vec<&str> = key.split('.').collect();
    let mut table = false;
    for known in KEYS {
        let known: Vec<&str> = known.split('.').collect();
        let same = parts
            .iter()
            .zip(&known)
            .take_while(|(part, known)| **known == "*" && !part.is_empty() || *part == *known)
            .count();
        if known.get(same) == Some(&"**") || (same == known.len() && same == parts.len()) {
            return Found::Key;
        }
        table |= same == parts.len();
    }
    if table {
        Found::Table
    } else {
        Found::Nothing
    }
}

/// The known keys below the section `key`.
fn below(key: &str) -> Vec<&'static str> {
    KEYS.iter()
        .copied()
        .filter(|known| {
            known
                .strip_prefix(key)
                .is_some_and(|rest| rest.starts_with('.'))
        })
        .collect()
}

/// `known` with its `*` filled in from the same places of `key`.
fn with_names_of(known: &str, key: &str) -> String {
    let given: Vec<&str> = key.split('.').collect();
    known
        .split('.')
        .enumerate()
        .map(|(i, part)| match given.get(i) {
            Some(name) if part == "*" => name,
            _ => part,
        })
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn judge(updates: Value) -> std::result::Result<(), String> {
        reject_unknown(updates.as_object().unwrap()).map_err(|e| e.to_string())
    }

    #[test]
    fn known_keys_and_tables_of_them_pass() {
        for updates in [
            json!({ "settings.done_task_limit": 3 }),
            json!({ "assignees.alice.color": "red", "assignees.bob": { "color": "blue" } }),
            json!({ "milestones.v1": { "date": "2026-01-01" } }),
            json!({ "trace.done_guard": "warn" }),
            json!({ "trace.done_guard": { "mode": "warn", "check_suspects": false } }),
            json!({ "trace.layer": [{ "id": "x" }] }),
            json!({ "trace.lint.rules.unverified": "off" }),
            json!({ "calendar": { "day_hours": { "2026-01-01": 4.0 } } }),
            json!({ "worktree.session_loop.auto_assign": true }),
            json!({ "roadmap.whatever": 1 }),
        ] {
            assert_eq!(judge(updates.clone()), Ok(()), "{updates}");
        }
    }

    #[test]
    fn an_unknown_key_is_refused_with_the_closest_known_one() {
        for (updates, key, hint) in [
            (json!({ "nosuch.key": 1 }), "nosuch.key", None),
            (
                json!({ "settings.done_task_limits": 1 }),
                "settings.done_task_limits",
                Some("settings.done_task_limit"),
            ),
            (
                json!({ "calendar": { "work_hour_per_day": 8 } }),
                "calendar.work_hour_per_day",
                Some("calendar.work_hours_per_day"),
            ),
            (
                json!({ "assignees.alice.colour": "red" }),
                "assignees.alice.colour",
                Some("assignees.alice.color"),
            ),
            (
                json!({ "assignees..color": "red" }),
                "assignees..color",
                None,
            ),
        ] {
            let error = judge(updates.clone()).unwrap_err();
            assert!(error.contains(&format!("key '{key}'")), "{error}");
            if let Some(hint) = hint {
                assert!(
                    error.contains(&format!("Did you mean '{hint}'?")),
                    "{error}"
                );
            }
        }
        let error = judge(json!({ "settings": 3 })).unwrap_err();
        assert!(error.contains("settings.done_task_limit"), "{error}");
    }

    /// A field added to a section of the config is added to [`KEYS`] too.
    #[test]
    fn every_field_of_the_config_is_listed() {
        let source = include_str!("../../storage/config.rs");
        let source = source.split("#[cfg(test)]").next().unwrap();
        let segments: Vec<&str> = KEYS.iter().flat_map(|k| k.split('.')).collect();
        let mut structs = 0;
        for block in source.split("\npub struct ").skip(1) {
            let name = block.split([' ', '(', '<']).next().unwrap();
            // Entries of lists, checked by the parser of the section.
            if name.starts_with("TraceLintRequire") || block[name.len()..].starts_with('(') {
                continue;
            }
            structs += 1;
            for line in block.split("\n}").next().unwrap().lines() {
                let Some(field) = line
                    .strip_prefix("    pub ")
                    .and_then(|rest| rest.split_once(':'))
                    .map(|(field, _)| field)
                else {
                    continue;
                };
                assert!(
                    field == "extra" || segments.contains(&field),
                    "{name}.{field} is not in KEYS"
                );
            }
        }
        assert!(structs > 15, "only {structs} structs were read");
    }
}
