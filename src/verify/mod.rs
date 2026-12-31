//! `handoff-mcp verify`: the one way in which the commands of `[commands]`
//! are run and recorded, and the check whether a record still holds
//! (SPEC-VFY-001 to SPEC-VFY-008, SPEC-VFY-010, SPEC-VFY-018).
//!
//! Only the CLI runs these commands. The MCP server uses this module to check
//! the configuration and to free the slot of a worktree it removed.

pub mod baseline;
pub mod isolation;
pub mod plan;
pub mod record;
pub mod sessions;
pub mod settings;
mod setup;
mod tree;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::Serialize;

use crate::setup::runner::{execute, Execution};
use crate::storage::config::read_config;
use crate::worktree::checkout::{self, Checkout};
use crate::worktree::slots;
use plan::{Plan, WORKTREE_SETUP};
use record::{ChangedFile, Record, Status};

/// How many files changed during a run its record lists.
const CHANGED_FILES_LIMIT: usize = 1000;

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
/// that the command was not run.
///
/// In a linked worktree the command gets `[commands.worktree_env]` too, and
/// `[commands] worktree_setup` runs first when it has not passed there.
pub fn run(project_dir: &Path, request: &Request) -> Result<Record> {
    let started = Instant::now();
    let handoff = crate::storage::ensure_handoff_exists(project_dir)?;
    let config = read_config(&handoff.join("config.toml"))?;
    let commands = &config.commands;
    let worktree = if plan::has_worktree_settings(commands) {
        checkout::linked(project_dir)?
    } else {
        None
    };
    let linked = worktree.is_some();
    let plan = plan::resolve(commands, &request.command, &request.targets, linked)?;
    let prepares = request.command == WORKTREE_SETUP;
    if prepares && !linked {
        bail!("`[commands] {WORKTREE_SETUP}` is for a linked worktree; this is none");
    }
    let preparation = if linked && !prepares && plan::has_setup(commands) {
        Some(plan::resolve(commands, WORKTREE_SETUP, &[], linked)?)
    } else {
        None
    };

    let mut job = Job {
        handoff: &handoff,
        project_dir,
        env: plan.env.clone(),
        limit: request
            .timeout
            .unwrap_or_else(|| Duration::from_secs(config.onboarding.command_timeout_sec())),
        started,
    };
    let mut generation = None;
    if let Some(worktree) = &worktree {
        if !plan.worktree_env.is_empty() {
            generation = job.add_worktree_env(worktree, &plan.worktree_env)?;
        }
    }
    let Some(worktree) = &worktree else {
        return job.perform(&plan, &request.targets, None);
    };
    if !prepares && preparation.is_none() {
        return job.perform(&plan, &request.targets, None);
    }
    let preparation = Preparation {
        store: setup::Store::new(worktree, &checkout::project_name(&handoff)?),
        plan: preparation.unwrap_or_else(|| plan.clone()),
        generation,
    };
    if prepares {
        let _lock = preparation
            .store
            .lock(job.left())?
            .with_context(|| job.waited_too_long())?;
        preparation.run(&job)
    } else {
        job.perform(&plan, &request.targets, Some(&preparation))
    }
}

/// What every command of one `verify run` shares.
struct Job<'a> {
    handoff: &'a Path,
    project_dir: &'a Path,
    /// The variables the commands get.
    env: BTreeMap<String, String>,
    /// The time for the whole call, everything it waits for included.
    limit: Duration,
    /// When the call started.
    started: Instant,
}

/// `[commands] worktree_setup` in this worktree.
struct Preparation {
    store: setup::Store,
    plan: Plan,
    generation: Option<String>,
}

impl Preparation {
    /// Runs the setup and keeps how it ended. The caller holds the lock.
    fn run(&self, job: &Job<'_>) -> Result<Record> {
        self.store.clear()?;
        let record = job.perform(&self.plan, &[], None)?;
        // Running out of time says nothing about the setup: a run that waits
        // for this one may have more of it.
        if record.status != Status::TimedOut {
            self.store.write(&setup::State {
                attempt: record.id.clone(),
                definition: record.definition.clone(),
                generation: self.generation.clone(),
                failure: failure_of(&record),
            })?;
        }
        Ok(record)
    }

    /// Runs the setup unless it has passed here as it is defined now. Returns
    /// why the worktree is not ready, when it is not.
    fn ensure(&self, job: &Job<'_>) -> Result<Option<(Status, String)>> {
        let failed = |failure: String| {
            let error = format!("{WORKTREE_SETUP} failed, so it did not start: {failure}");
            Some((Status::Error, error))
        };
        let seen = self.store.read().map(|state| state.attempt);
        let Some(_lock) = self.store.lock(job.left())? else {
            return Ok(Some((Status::TimedOut, job.waited_too_long())));
        };
        let definition = self.plan.definition();
        if let Some(state) = self.store.read() {
            let current = state.definition == definition && state.generation == self.generation;
            match state.failure {
                None if current => return Ok(None),
                // Another run tried while this one waited: once is enough.
                Some(failure) if current && seen.as_ref() != Some(&state.attempt) => {
                    return Ok(failed(failure))
                }
                _ => {}
            }
        }
        let record = self.run(job)?;
        Ok(failure_of(&record).and_then(failed))
    }
}

/// Why a setup did not pass, with the end of its output.
fn failure_of(record: &Record) -> Option<String> {
    (record.status != Status::Passed).then(|| {
        let why = record.error.clone().unwrap_or_else(|| {
            let code = record.exit_code.map_or_else(String::new, |c| c.to_string());
            format!("exit code {code}")
        });
        format!("{why}\n{}", record.output_tail)
    })
}

impl Job<'_> {
    /// What is left of the time limit.
    fn left(&self) -> Duration {
        self.limit.saturating_sub(self.started.elapsed())
    }

    fn waited_too_long(&self) -> String {
        format!(
            "timed out after {}s waiting for another run that prepares this worktree",
            self.limit.as_secs()
        )
    }

    /// Adds the variables of the worktree's slot, and returns which content the
    /// slot's directory has when they name it.
    fn add_worktree_env(
        &mut self,
        worktree: &Checkout,
        wanted: &BTreeMap<String, String>,
    ) -> Result<Option<String>> {
        let cache = if wanted.values().any(|value| value.contains(slots::SLOT_DIR)) {
            Some(slots::cache_base()?)
        } else {
            None
        };
        let assigned = slots::assign(self.handoff, cache.as_deref(), worktree, self.left())?;
        let dir = assigned.dir.as_ref();
        let slot_dir = dir.map_or_else(Default::default, |dir| dir.path.to_string_lossy());
        let values = slots::Values {
            slot: assigned.slot,
            slot_dir: &slot_dir,
            worktree: &worktree.top.to_string_lossy(),
        };
        for (name, value) in wanted {
            self.env
                .insert(name.clone(), slots::substitute(value, &values)?);
        }
        Ok(assigned.dir.map(|dir| dir.generation))
    }

    /// Runs one command and records it, after the setup when there is one.
    fn perform(
        &self,
        plan: &Plan,
        targets: &[String],
        preparation: Option<&Preparation>,
    ) -> Result<Record> {
        let mut record = Record {
            id: format!(
                "v-{}-{}",
                chrono::Utc::now().format("%Y%m%d-%H%M%S-%6f"),
                std::process::id()
            ),
            definition: plan.definition(),
            command_line: plan.defined.to_json(),
            command: plan.command.clone(),
            substituted_for: plan.substituted_for.clone(),
            targets: targets.to_vec(),
            status: Status::Running,
            exit_code: None,
            started_at: now(),
            finished_at: None,
            duration_ms: 0,
            tree_changed_during_run: false,
            changed_files: Vec::new(),
            changed_files_complete: true,
            tree: None,
            worktree: self.project_dir.to_string_lossy().into_owned(),
            env: self.env.keys().cloned().collect(),
            output_tail: String::new(),
            error: None,
            warnings: Vec::new(),
        };
        let mut before = None;
        if preparation.is_none() {
            before = self.look(&mut record);
        }
        // Before anything starts: if this run is interrupted, or its end
        // cannot be written, an older pass must not go on counting.
        record::save(self.handoff, &record)
            .context("the run cannot be recorded, so nothing was run")?;

        if let Some(preparation) = preparation {
            if let Some((status, error)) = preparation.ensure(self)? {
                return Ok(self.not_started(record, status, error));
            }
            // The setup may have written files of its own.
            before = self.look(&mut record);
            record::save(self.handoff, &record)
                .context("the run cannot be recorded, so the command was not run")?;
        }

        if self.left().is_zero() {
            let error = format!(
                "timed out after {}s before the command started",
                self.limit.as_secs()
            );
            return Ok(self.not_started(record, Status::TimedOut, error));
        }
        let started = Instant::now();
        let mut runs = Vec::new();
        for (target, line) in &plan.runs {
            let left = self.left();
            eprintln!("  running {}: {}", record.command, line.to_json());
            let execution = execute(line.as_command(), self.project_dir, &self.env, left);
            let stop = execution.timed_out || !execution.started;
            runs.push((target.as_deref(), execution));
            // The time is for all targets together, and a program that cannot
            // be started will not start for the next one either.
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
            Status::TimedOut => Some(format!("timed out after {}s", self.limit.as_secs())),
            _ => outcome.error,
        };
        if let Some(before) = before {
            match tree::snapshot(self.project_dir) {
                Ok(after) => {
                    record.tree_changed_during_run = before.content != after.content;
                    let changed = baseline::differing(&before.files, &after.files);
                    record.changed_files_complete = changed.len() <= CHANGED_FILES_LIMIT;
                    record.changed_files = changed
                        .into_iter()
                        .take(CHANGED_FILES_LIMIT)
                        .map(|path| ChangedFile {
                            path: path.clone(),
                            before: before.files.get(path).cloned(),
                            after: after.files.get(path).cloned(),
                        })
                        .collect();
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
                    record.changed_files_complete = false;
                    record.warnings.push(format!(
                        "the working tree cannot be read after the run: {e:#}"
                    ));
                }
            }
        }
        self.keep(&mut record);
        Ok(record)
    }

    /// Records that the command of `record` was never started.
    fn not_started(&self, mut record: Record, status: Status, error: String) -> Record {
        record.status = status;
        record.finished_at = Some(now());
        record.error = Some(error);
        self.keep(&mut record);
        record
    }

    /// Puts the state of the working tree into `record`.
    fn look(&self, record: &mut Record) -> Option<tree::Snapshot> {
        match tree::snapshot(self.project_dir) {
            Ok(snapshot) => {
                record.tree = Some(snapshot.content.clone());
                Some(snapshot)
            }
            Err(e) => {
                record.warnings.push(format!(
                    "the state of the working tree is unknown, so this record cannot be checked \
                     later: {e:#}"
                ));
                None
            }
        }
    }

    /// Records the end of a run.
    fn keep(&self, record: &mut Record) {
        if let Err(e) = record::save(self.handoff, record) {
            record
                .warnings
                .push(format!("the end of the run was not recorded: {e:#}"));
        }
    }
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
    #[serde(serialize_with = "shown")]
    pub record: Option<Record>,
}

fn shown<S: serde::Serializer>(
    record: &Option<Record>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    let shown = record.as_ref().map(Record::shown).transpose();
    shown
        .map_err(serde::ser::Error::custom)?
        .serialize(serializer)
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// Every command listed passed, and nothing has changed since.
    pub ok: bool,
    pub tree: Option<String>,
    pub commands: Vec<CommandState>,
    pub warnings: Vec<String>,
}

/// Whether worktrees of the project can be used at the same time without
/// sharing build output. Runs no command and writes nothing.
pub fn isolation(project_dir: &Path) -> Result<isolation::Isolation> {
    let handoff = crate::storage::find_handoff_dir(project_dir)?;
    isolation::check(project_dir, &handoff)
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
    let linked =
        plan::has_worktree_settings(&config.commands) && checkout::linked(project_dir)?.is_some();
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
            let definition = plan::current_definition(&config.commands, &command, linked)
                .unwrap_or_else(|e| {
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
    // A setup is not repeated because files changed (SPEC-VFY-007), so only
    // its definition can make its record stale.
    if record.command == WORKTREE_SETUP {
        return match definition == Some(record.definition.as_str()) {
            true => (State::Fresh, reasons),
            false => (State::Stale, vec![Reason::CommandChanged]),
        };
    }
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
