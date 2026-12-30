//! `handoff-mcp verify`: the one way in which the commands of `[commands]`
//! are run and recorded, and the check whether a record still holds
//! (SPEC-VFY-001 to SPEC-VFY-005).
//!
//! Only the CLI reaches this module. The MCP server never runs a command.

pub mod cli;
pub mod plan;
pub mod record;
mod tree;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::setup::runner::{execute, Execution};
use crate::storage::config::read_config;
use record::{Record, Status};

/// What to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// A command of `[commands]`.
    pub command: String,
    pub targets: Vec<String>,
    /// Replaces `[onboarding] command_timeout_sec`.
    pub timeout: Option<Duration>,
}

/// Runs a command in `project_dir` and records how it went. An error means
/// that nothing was run.
pub fn run(project_dir: &Path, request: &Request) -> Result<Record> {
    let handoff = crate::storage::ensure_handoff_exists(project_dir)?;
    let config = read_config(&handoff.join("config.toml"))?;
    let plan = plan::resolve(&config.commands, &request.command, &request.targets)?;
    let timeout = request
        .timeout
        .unwrap_or_else(|| Duration::from_secs(config.onboarding.command_timeout_sec()));

    let mut warnings = Vec::new();
    let before = match tree::snapshot(project_dir) {
        Ok(snapshot) => Some(snapshot),
        Err(e) => {
            warnings.push(format!(
                "the state of the working tree is unknown, so this record cannot be checked \
                 later: {e:#}"
            ));
            None
        }
    };
    let mut record = Record {
        id: format!(
            "v-{}-{}",
            chrono::Utc::now().format("%Y%m%d-%H%M%S-%6f"),
            std::process::id()
        ),
        definition: plan.definition(),
        command_line: plan.defined.to_json(),
        command: plan.command,
        substituted_for: plan.substituted_for,
        targets: request.targets.clone(),
        status: Status::Running,
        exit_code: None,
        started_at: now(),
        finished_at: None,
        duration_ms: 0,
        tree_changed_during_run: false,
        tree: before.as_ref().map(|snapshot| snapshot.content.clone()),
        worktree: project_dir.to_string_lossy().into_owned(),
        env: plan.env.keys().cloned().collect(),
        output_tail: String::new(),
        error: None,
        warnings,
    };
    // Before the command starts: if this run is interrupted, or its end cannot
    // be written, an older pass must not go on counting.
    record::save(&handoff, &record).context("the run cannot be recorded, so nothing was run")?;

    let started = Instant::now();
    let mut runs = Vec::new();
    for (target, line) in &plan.runs {
        let left = timeout.saturating_sub(started.elapsed());
        eprintln!("  running {}: {}", record.command, line.to_json());
        let execution = execute(line.as_command(), project_dir, &plan.env, left);
        let stop = execution.timed_out || !execution.started;
        runs.push((target.as_deref(), execution));
        // The time is for all targets together, and a program that cannot be
        // started will not start for the next one either.
        if stop {
            break;
        }
    }
    record.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    record.finished_at = Some(now());
    let outcome = Outcome::of(&runs);
    record.status = outcome.status;
    record.exit_code = outcome.exit_code;
    record.output_tail = outcome.output_tail;
    record.error = match outcome.status {
        Status::TimedOut => Some(format!("timed out after {}s", timeout.as_secs())),
        _ => outcome.error,
    };
    if let Some(before) = before {
        match tree::snapshot(project_dir) {
            Ok(after) => {
                record.tree_changed_during_run = before.content != after.content;
                if before.content == after.content && before.writes != after.writes {
                    record.warnings.push(
                        "files were written during the run and hold the same content as \
                         before; if somebody changed them and put them back, run it again"
                            .to_string(),
                    );
                }
            }
            Err(e) => {
                record.tree_changed_during_run = true;
                record.warnings.push(format!(
                    "the working tree cannot be read after the run: {e:#}"
                ));
            }
        }
    }
    if let Err(e) = record::save(&handoff, &record) {
        record
            .warnings
            .push(format!("the end of the run was not recorded: {e:#}"));
    }
    Ok(record)
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// The runs of all targets as one result.
struct Outcome {
    status: Status,
    exit_code: Option<i64>,
    output_tail: String,
    error: Option<String>,
}

impl Outcome {
    fn of(runs: &[(Option<&str>, Execution)]) -> Self {
        let failed = |run: &&(Option<&str>, Execution)| run.1.exit_code != Some(0);
        let status = if runs.iter().any(|(_, run)| run.timed_out) {
            Status::TimedOut
        } else if runs.iter().any(|(_, run)| !run.started) {
            Status::Error
        } else if runs.iter().any(|run| failed(&run)) {
            Status::Failed
        } else {
            Status::Passed
        };
        // What went wrong; when nothing did, the end of the last run.
        let mut shown: Vec<_> = runs.iter().filter(failed).collect();
        if shown.is_empty() {
            shown.extend(runs.last());
        }
        let texts: Vec<String> = shown
            .iter()
            .map(|(target, run)| match target {
                Some(target) => format!("== {target}\n{}", run.output_tail),
                None => run.output_tail.clone(),
            })
            .collect();
        let first_failure = runs.iter().find(failed);
        Self {
            status,
            exit_code: match first_failure {
                Some((_, run)) => run.exit_code,
                None => Some(0),
            },
            output_tail: texts.join("\n"),
            error: runs.iter().find_map(|(_, run)| run.error.clone()),
        }
    }
}

/// Whether a record still holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Fresh,
    Stale,
    Missing,
    Unknown,
}

/// Why a record is stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    TreeChanged,
    CommandChanged,
    ChangedDuringRun,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommandState {
    pub command: String,
    pub state: State,
    pub reasons: Vec<Reason>,
    /// How the recorded run ended.
    pub status: Option<Status>,
    pub record: Option<Record>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// Every command listed passed, and nothing has changed since.
    pub ok: bool,
    pub tree: Option<String>,
    pub commands: Vec<CommandState>,
    pub warnings: Vec<String>,
}

/// Compares the newest record of each of `names` with the project as it is
/// now; without names, of every command that has a record in this directory.
pub fn status(project_dir: &Path, names: &[String]) -> Result<Report> {
    let handoff = crate::storage::ensure_handoff_exists(project_dir)?;
    let config = read_config(&handoff.join("config.toml"))?;
    let (records, unreadable) = record::read(&handoff)?;
    let mut warnings = Vec::new();
    if unreadable > 0 {
        warnings.push(format!(
            "{unreadable} line(s) of .handoff/verify/runs.jsonl cannot be read and were left out"
        ));
    }
    // A run in another worktree tested other files, and with a shared build
    // directory perhaps those of a third.
    let here = project_dir.to_string_lossy();
    let records: Vec<Record> = records
        .into_iter()
        .filter(|record| record.worktree == here)
        .collect();
    let mut wanted: Vec<String> = Vec::new();
    if names.is_empty() {
        let all: BTreeSet<&str> = records.iter().map(|r| r.command.as_str()).collect();
        wanted.extend(all.into_iter().map(String::from));
    } else {
        for name in names {
            if !wanted.contains(name) {
                wanted.push(name.clone());
            }
        }
    }
    let tree = match tree::snapshot(project_dir) {
        Ok(snapshot) => Some(snapshot.content),
        Err(e) => {
            warnings.push(format!("the state of the working tree is unknown: {e:#}"));
            None
        }
    };
    let commands: Vec<CommandState> = wanted
        .into_iter()
        .map(|command| {
            let own: Vec<&Record> = records.iter().filter(|r| r.command == command).collect();
            let definition =
                plan::current_definition(&config.commands, &command).unwrap_or_else(|e| {
                    warnings.push(format!("{e:#}"));
                    None
                });
            let Some(record) = deciding(&own, tree.as_deref(), definition.as_deref()) else {
                return CommandState {
                    command,
                    state: State::Missing,
                    reasons: Vec::new(),
                    status: None,
                    record: None,
                };
            };
            let (state, reasons) = judge(record, tree.as_deref(), definition.as_deref());
            CommandState {
                command,
                state,
                reasons,
                status: Some(record.status),
                record: Some(record.clone()),
            }
        })
        .collect();
    Ok(Report {
        ok: !commands.is_empty()
            && commands
                .iter()
                .all(|c| c.state == State::Fresh && c.status == Some(Status::Passed)),
        tree,
        commands,
        warnings,
    })
}

/// The record that says how a command stands: the newest one, unless a run of
/// other targets went wrong and was not repeated since. Only runs of the same
/// command on the same files say something about each other.
fn deciding<'a>(
    records: &[&'a Record],
    tree: Option<&str>,
    definition: Option<&str>,
) -> Option<&'a Record> {
    let newest = records.last().copied()?;
    let comparable = |record: &Record| {
        record.tree.as_deref() == tree
            && Some(record.definition.as_str()) == definition
            && !record.tree_changed_during_run
    };
    let open_failure = records.iter().enumerate().rev().find(|(index, record)| {
        record.command == plan::TEST_SCOPED
            && record.status != Status::Passed
            && comparable(record)
            && !record.targets.iter().all(|target| {
                records[index + 1..]
                    .iter()
                    .any(|later| comparable(later) && later.targets.contains(target))
            })
    });
    Some(open_failure.map_or(newest, |(_, record)| record))
}

fn judge(record: &Record, tree: Option<&str>, definition: Option<&str>) -> (State, Vec<Reason>) {
    let mut reasons = Vec::new();
    let known = match (record.tree.as_deref(), tree) {
        (Some(then), Some(now)) => {
            if then != now {
                reasons.push(Reason::TreeChanged);
            }
            true
        }
        _ => false,
    };
    if definition != Some(record.definition.as_str()) {
        reasons.push(Reason::CommandChanged);
    }
    if record.tree_changed_during_run {
        reasons.push(Reason::ChangedDuringRun);
    }
    let state = if !reasons.is_empty() {
        State::Stale
    } else if known {
        State::Fresh
    } else {
        State::Unknown
    };
    (state, reasons)
}
