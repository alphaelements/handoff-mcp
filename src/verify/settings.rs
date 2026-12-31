//! `[commands.verification]`, and `handoff-mcp verify plan`, which resolves it
//! into what the `session-execute` workflow takes as its `verification`
//! argument (SPEC-VFY-011). Nothing is run or written.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::sessions::{self, Suggestion};
use super::{checkout, plan};
use crate::storage::config::{read_config, CommandsConfig};
use crate::storage::tasks::{find_task_dir, read_task, TaskData};

/// The table of `[commands]` that holds these settings. It is a table because
/// a string of `[commands]` is a command that can be run.
pub const VERIFICATION: &str = "verification";
const MODE: &str = "mode";
const RED: &str = "red";
/// How many of the affected tests of a task are listed.
const AFFECTED_TESTS_LIMIT: usize = 50;
/// The label of a task that fixes a bug.
const BUG_LABEL: &str = "bug";

/// Who verifies the work of the developers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    PerDeveloper,
    Batched,
}

impl Mode {
    pub fn other(self) -> Self {
        match self {
            Self::PerDeveloper => Self::Batched,
            Self::Batched => Self::PerDeveloper,
        }
    }

    fn default_red(self) -> Red {
        match self {
            Self::PerDeveloper => Red::Always,
            Self::Batched => Red::BugfixOnly,
        }
    }
}

/// For which tasks a failing test has to be seen before the implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Red {
    Always,
    BugfixOnly,
}

/// Where the value of a setting comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Argument,
    Config,
    Default,
}

const MODES: &[(&str, Mode)] = &[
    ("per_developer", Mode::PerDeveloper),
    ("batched", Mode::Batched),
];
const REDS: &[(&str, Red)] = &[("always", Red::Always), ("bugfix_only", Red::BugfixOnly)];

/// The values given as arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Given {
    pub mode: Option<Mode>,
    pub red: Option<Red>,
}

/// The mode `text` names; `what` says where it was written.
pub fn mode(what: &str, text: &str) -> Result<Mode> {
    choice(what, MODES, Some(text), &format!("'{text}'"))
}

/// The RED policy `text` names.
pub fn red(what: &str, text: &str) -> Result<Red> {
    choice(what, REDS, Some(text), &format!("'{text}'"))
}

fn choice<T: Copy>(
    what: &str,
    choices: &[(&str, T)],
    text: Option<&str>,
    given: &str,
) -> Result<T> {
    choices
        .iter()
        .find(|(name, _)| Some(*name) == text)
        .map(|(_, value)| *value)
        .ok_or_else(|| {
            let names: Vec<String> = choices.iter().map(|(n, _)| format!("'{n}'")).collect();
            anyhow!("{what} must be {}, not {given}", names.join(" or "))
        })
}

/// `[commands.verification]`, checked key by key.
#[derive(Debug, Default)]
struct Configured {
    mode: Option<Mode>,
    red: Option<Red>,
    /// Why settings, or the whole value, cannot be used.
    wrong: Vec<String>,
    /// What says nothing: keys that are no setting.
    unknown: Vec<String>,
}

/// The value of a right setting; why a wrong one is wrong goes to `wrong`.
fn checked<T>(value: Result<T>, wrong: &mut Vec<String>) -> Option<T> {
    value.map_err(|e| wrong.push(format!("{e:#}"))).ok()
}

fn configured(commands: &CommandsConfig) -> Configured {
    let mut configured = Configured::default();
    let Some(value) = plan::set(commands, VERIFICATION) else {
        return configured;
    };
    let section = format!("`[commands.{VERIFICATION}]`");
    let Some(table) = value.as_table() else {
        let problem = format!("{section} must be a table of settings, not {value}");
        configured.wrong.push(problem);
        return configured;
    };
    // A cleared key leaves an empty string behind.
    for (key, value) in table.iter().filter(|(_, value)| !plan::is_blank(value)) {
        let what = format!("`[commands.{VERIFICATION}] {key}`");
        let given = value.to_string();
        let wrong = &mut configured.wrong;
        match key.as_str() {
            MODE => configured.mode = checked(choice(&what, MODES, value.as_str(), &given), wrong),
            RED => configured.red = checked(choice(&what, REDS, value.as_str(), &given), wrong),
            _ => configured
                .unknown
                .push(format!("{what} is not a setting (settings: {MODE}, {RED})")),
        }
    }
    configured
}

/// What is wrong with `[commands.verification]`, for the reply of the tool
/// that saves it.
pub(super) fn problems(commands: &CommandsConfig) -> Vec<String> {
    let configured = configured(commands);
    [configured.wrong, configured.unknown].concat()
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Setting<T> {
    pub value: T,
    pub source: Source,
}

impl<T> Setting<T> {
    /// The argument, else the configuration, else the default.
    fn of(argument: Option<T>, config: Option<T>, default: impl FnOnce() -> T) -> Self {
        let (value, source) = match (argument, config) {
            (Some(value), _) => (value, Source::Argument),
            (None, Some(value)) => (value, Source::Config),
            (None, None) => (default(), Source::Default),
        };
        Self { value, source }
    }
}

/// Whether there is a definition `verify run` accepts, for each command the
/// workflow runs.
#[derive(Debug, Clone, Serialize)]
pub struct Commands {
    pub format: bool,
    pub typecheck: bool,
    pub lint: bool,
    pub test_scoped: bool,
    pub test: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TaskPlan {
    /// The task has the label `bug`.
    pub bug: bool,
    /// The first [`AFFECTED_TESTS_LIMIT`] tests of what is implemented in the
    /// scope of the task.
    pub affected_tests: Vec<String>,
    pub affected_tests_total: usize,
}

/// The answer of `verify plan`.
#[derive(Debug, Clone, Serialize)]
pub struct VerificationPlan {
    /// The version of this program.
    pub cli: &'static str,
    pub mode: Setting<Mode>,
    pub red: Setting<Red>,
    /// Different for every plan: names the snapshot of the session
    /// (SPEC-VFY-018).
    pub run_id: String,
    /// `verify snapshot` works here: without it nobody can tell what was
    /// changed, which `batched` needs.
    pub snapshots: bool,
    pub commands: Commands,
    /// Identifies the definition of each usable command, as the records do.
    pub definitions: BTreeMap<&'static str, String>,
    pub tasks: BTreeMap<String, TaskPlan>,
    /// The other mode, when the last sessions speak for a thought about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<Suggestion>,
    pub warnings: Vec<String>,
}

/// The tests the documents name for the files of a task.
pub trait TracedTests {
    /// The documents that could not be read, whose tests are missing.
    fn warnings(&self) -> &[String];
    /// The tests of what is implemented under `paths`.
    fn under(&self, paths: &[String]) -> BTreeSet<String>;
}

/// Reads the documents of a `.handoff`. The caller brings it, because that is
/// done as the MCP tools do it.
pub type LoadTraced<'a> = &'a dyn Fn(&Path) -> Result<Box<dyn TracedTests>>;

/// Resolves the settings for `project_dir` and collects what the workflow has
/// to know about `task_ids`.
pub fn resolve(
    project_dir: &Path,
    given: &Given,
    task_ids: &[String],
    load_traced: LoadTraced,
) -> Result<VerificationPlan> {
    let handoff = crate::storage::find_handoff_dir(project_dir)?;
    let commands = read_config(&handoff.join("config.toml"))?.commands;
    let configured = configured(&commands);
    // A wrong value stops the plan; a key that is no setting does not.
    if let Some(wrong) = configured.wrong.first() {
        bail!("{wrong}");
    }
    let mode = Setting::of(given.mode, configured.mode, || Mode::PerDeveloper);
    let red = Setting::of(given.red, configured.red, || mode.value.default_red());
    let mut warnings = configured.unknown;

    let linked = plan::has_worktree_settings(&commands) && checkout::linked(project_dir)?.is_some();
    let mut usable = |name: &'static str| {
        plan::accepts(&commands, name, linked).unwrap_or_else(|e| {
            let warning = format!("{e:#}");
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
            false
        })
    };
    let usable = Commands {
        format: usable("format"),
        typecheck: usable("typecheck"),
        lint: usable("lint"),
        test_scoped: usable(plan::TEST_SCOPED),
        test: usable("test"),
    };

    let snapshots = match super::tree::listing(project_dir) {
        Ok(_) => true,
        Err(e) => {
            if mode.value == Mode::Batched {
                warnings.push(format!("`batched` cannot be used here: {e:#}"));
            }
            false
        }
    };
    let tasks = task_plans(&handoff, task_ids, load_traced, &mut warnings)?;
    // Whoever names a mode for this run has decided.
    let suggestion = if mode.source == Source::Argument {
        None
    } else {
        // Only advice: the plan holds without it.
        sessions::suggest(project_dir, mode.value, red.value, snapshots && usable.test)
            .unwrap_or_else(|e| {
                warnings.push(format!(
                    "the times of earlier sessions cannot be used: {e:#}"
                ));
                None
            })
    };
    Ok(VerificationPlan {
        cli: env!("CARGO_PKG_VERSION"),
        mode,
        red,
        run_id: format!(
            "s-{}-{}",
            chrono::Utc::now().format("%Y%m%d-%H%M%S-%6f"),
            std::process::id()
        ),
        snapshots,
        commands: usable,
        definitions: definitions(project_dir)?,
        tasks,
        suggestion,
        warnings,
    })
}

/// The RED policy of a session that runs in `mode` without an argument.
pub(super) fn red_for(handoff: &Path, mode: Mode) -> Result<Red> {
    let commands = read_config(&handoff.join("config.toml"))?.commands;
    Ok(configured(&commands)
        .red
        .unwrap_or_else(|| mode.default_red()))
}

/// Identifies the definition of each usable command, as the records do.
pub(super) fn definitions(project_dir: &Path) -> Result<BTreeMap<&'static str, String>> {
    let handoff = crate::storage::find_handoff_dir(project_dir)?;
    let commands = read_config(&handoff.join("config.toml"))?.commands;
    let linked = plan::has_worktree_settings(&commands) && checkout::linked(project_dir)?.is_some();
    Ok(["format", "typecheck", "lint", plan::TEST_SCOPED, "test"]
        .into_iter()
        .filter(|name| plan::accepts(&commands, name, linked).unwrap_or(false))
        .filter_map(|name| {
            let definition = plan::current_definition(&commands, name, linked);
            Some((name, definition.ok()??))
        })
        .collect())
}

fn task_plans(
    handoff: &Path,
    task_ids: &[String],
    load_traced: LoadTraced,
    warnings: &mut Vec<String>,
) -> Result<BTreeMap<String, TaskPlan>> {
    let tasks_dir = handoff.join("tasks");
    let tasks = task_ids
        .iter()
        .map(|id| {
            let dir = find_task_dir(&tasks_dir, id)?;
            let (task, _) = read_task(&dir)?.with_context(|| format!("task {id} has no file"))?;
            Ok((id, task))
        })
        .collect::<Result<Vec<(&String, TaskData)>>>()?;
    // The documents are read only when there is a scope to look up.
    let traced = if tasks.iter().any(|(_, task)| !task.scope_paths.is_empty()) {
        let traced = load_traced(handoff)?;
        warnings.extend(traced.warnings().iter().cloned());
        Some(traced)
    } else {
        None
    };
    Ok(tasks
        .into_iter()
        .map(|(id, task)| {
            let tests = traced
                .as_ref()
                .map_or_else(BTreeSet::new, |traced| traced.under(&task.scope_paths));
            let plan = TaskPlan {
                bug: task.labels.iter().any(|label| label == BUG_LABEL),
                affected_tests_total: tests.len(),
                affected_tests: tests.into_iter().take(AFFECTED_TESTS_LIMIT).collect(),
            };
            (id.clone(), plan)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(text: &str) -> CommandsConfig {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn a_cleared_key_is_unset() {
        for text in [
            "",
            "verification = \"\"",
            "verification = {}",
            "verification = { mode = \"\", red = \" \" }",
        ] {
            let configured = configured(&commands(text));
            assert_eq!(configured.mode, None, "{text}");
            assert_eq!(configured.red, None, "{text}");
            assert!(problems(&commands(text)).is_empty(), "{text}");
        }
    }

    #[test]
    fn every_fault_of_one_table_is_a_problem_of_its_own() {
        let text = "verification = { mode = \"x\", nope = 1, other = 0, red = \"always\" }";
        let found = problems(&commands(text));
        assert_eq!(found.len(), 3, "{found:?}");
        for (key, found) in ["mode", "nope", "other"].iter().zip(&found) {
            assert!(found.contains(&format!("{key}`")), "{key}: {found}");
        }
        assert_eq!(configured(&commands(text)).red, Some(Red::Always));
    }

    #[test]
    fn every_wrong_value_and_unknown_key_is_a_problem() {
        for (text, part) in [
            ("verification = 1", "must be a table"),
            ("verification = { mode = \"x\" }", "'batched'"),
            ("verification = { red = true }", "'bugfix_only'"),
            ("verification = { modes = \"batched\" }", "modes"),
        ] {
            let found = problems(&commands(text));
            assert!(found[0].contains(part), "{text}: {found:?}");
        }
    }
}
