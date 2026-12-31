//! `handoff_doctor` (SPEC-ONB-002): reports whether the project is ready for
//! the task loop.
//!
//! This handler never runs a command and never starts a process. It hands the
//! commands that should be run back to the caller (`commands_to_run`) and
//! judges the results the caller reports in `results`. The diagnosis itself,
//! shared with `handoff-mcp setup --check`, is `crate::setup::doctor`.

use std::path::PathBuf;

use anyhow::Result;
use serde_json::Value;

use super::HandlerContext;
use crate::setup::doctor::{diagnose, CommandResult, DoctorRequest, ResultSource};

pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let checks = parse_checks(arguments.get("checks"))?;
    let results = parse_results(arguments.get("results"))?;
    let home_dir = crate::storage::home_dir().map(PathBuf::from);

    let report = diagnose(&DoctorRequest {
        project_dir: &ctx.project_dir,
        home_dir: home_dir.as_deref(),
        checks: checks.as_deref(),
        results: &results,
        source: ResultSource::Reported,
        // Reporting results is how an agent asks for a judgment of a run.
        run_requested: !results.is_empty(),
    })?;
    Ok(serde_json::to_string_pretty(&report)?)
}

fn parse_checks(value: Option<&Value>) -> Result<Option<Vec<String>>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str().map(String::from).ok_or_else(|| {
                    anyhow::anyhow!("`checks` must be an array of check ids (strings), got {item}")
                })
            })
            .collect::<Result<Vec<_>>>()
            .map(Some),
        Some(other) => {
            anyhow::bail!("`checks` must be an array of check ids (strings), got {other}")
        }
    }
}

/// Parses the `results` argument `handoff_doctor` and `handoff_release_check`
/// share.
pub(super) fn parse_results(value: Option<&Value>) -> Result<Vec<CommandResult>> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                serde_json::from_value::<CommandResult>(item.clone())
                    .map_err(|e| anyhow::anyhow!("`results[{index}]` is not a valid result: {e}"))
            })
            .collect(),
        Some(other) => anyhow::bail!(
            "`results` must be an array of {{id, command, exit_code?, duration_ms?, \
             output_tail?, error?}}, got {other}"
        ),
    }
}

#[cfg(test)]
mod tests {
    // --- never starts a process (SPEC-ONB-002 AC6) ---

    /// The diagnosis, the pre-release check, the release guard, the next
    /// step and their MCP handlers must stay free of anything that can start
    /// a process, and of the CLI's command runner. The real-binary tripwire tests show the behavior; this keeps
    /// the code from growing a path the tripwires' scenarios do not happen to
    /// reach. (`cli/release_check.rs` is not listed: the CLI is the one place that
    /// runs commands.)
    #[test]
    fn the_checks_and_their_handlers_cannot_start_a_process() {
        let production = |source: &'static str| {
            source
                .split("#[cfg(test)]")
                .next()
                .unwrap_or_default()
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        for (file, source) in [
            (
                "setup/doctor.rs",
                production(include_str!("../../setup/doctor.rs")),
            ),
            (
                "setup/secrets.rs",
                production(include_str!("../../setup/secrets.rs")),
            ),
            (
                "storage/git_index.rs",
                production(include_str!("../../storage/git_index.rs")),
            ),
            (
                "release/check.rs",
                production(include_str!("../../release/check.rs")),
            ),
            (
                "release/record.rs",
                production(include_str!("../../release/record.rs")),
            ),
            (
                "release/guard.rs",
                production(include_str!("../../release/guard.rs")),
            ),
            (
                "mcp/handlers/doctor.rs",
                production(include_str!("doctor.rs")),
            ),
            (
                "mcp/handlers/release_check.rs",
                production(include_str!("release_check.rs")),
            ),
            // Releasing a milestone consults the pre-release check
            // (SPEC-ONB-041) and must not run anything either.
            (
                "mcp/handlers/milestones.rs",
                production(include_str!("milestones.rs")),
            ),
            // `handoff_next_step` (SPEC-ONB-011, SPEC-ONB-091).
            (
                "context/next_step.rs",
                production(include_str!("../../context/next_step.rs")),
            ),
            (
                "mcp/handlers/next_step.rs",
                production(include_str!("next_step.rs")),
            ),
        ] {
            assert!(!source.trim().is_empty(), "{file}: nothing was scanned");
            for forbidden in [
                "process::",
                "std::process",
                "Command::new",
                "spawn",
                "runner",
                "resolve_handoff_dir",
                "ensure_handoff_exists",
                "detect_worktree",
                "storage::handoff_dir",
                // The helpers that ask the `git` binary (`storage::git_index`
                // reads the index file instead and is allowed).
                "storage::git::",
                "storage::git;",
                "capture_git_state",
            ] {
                assert!(
                    !source.contains(forbidden),
                    "{file} must not use `{forbidden}`: it could start a process"
                );
            }
        }
    }
}
