//! `handoff-mcp verify run <name>`, `verify status`, `verify isolation`,
//! `verify plan`, `verify snapshot`, `verify changes` and `verify session`
//! (SPEC-VFY-002, SPEC-VFY-005, SPEC-VFY-008, SPEC-VFY-011, SPEC-VFY-018,
//! SPEC-VFY-021). All print JSON on standard output.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::json;

use crate::mcp::handlers::affected_tests::DocumentTests;
use crate::verify::isolation::Verdict;
use crate::verify::record::Status;
use crate::verify::settings::{self, Given};
use crate::verify::{self, baseline, sessions, Request};

const EXIT_OK: i32 = 0;
const EXIT_NOT_OK: i32 = 1;
const EXIT_ERROR: i32 = 2;
const EXIT_TIMED_OUT: i32 = 3;

/// Usage text of `handoff-mcp verify`.
pub const USAGE: &str = "\
handoff-mcp verify — run a check of the project and record it

USAGE:
    handoff-mcp verify run <name> [--target <target>]... [--timeout <seconds>]
                                  [--project-dir <path>]
    handoff-mcp verify status [<name>...] [--project-dir <path>]
    handoff-mcp verify isolation [--project-dir <path>]
    handoff-mcp verify plan [--mode <mode>] [--red <policy>]
                            [--task <id>]... [--project-dir <path>]
    handoff-mcp verify snapshot --name <name> [--project-dir <path>]
    handoff-mcp verify changes --since <name> [--project-dir <path>]
    handoff-mcp verify session start --name <name> [--project-dir <path>]
    handoff-mcp verify session end --name <name> --mode <mode> [--red <policy>]
                                   [--rework <count>] [--not-comparable <reason>]
                                   [--project-dir <path>]
    handoff-mcp verify session decline [--project-dir <path>]

    run     Run a command of [commands] in .handoff/config.toml with the variables of
            [commands.env], print the result as JSON and record it. <name> is test, lint,
            format, typecheck, ... or test_scoped, which tests the given targets only.
            Without test_scoped, test runs instead; without typecheck, lint.
            In a linked git worktree it also gets [commands.worktree_env], and
            [commands] worktree_setup runs first until it has passed there.
    status  Compare the newest record of each command with the project as it is now:
            fresh, stale (files, the command or its variables changed), missing, unknown.
            Without names: every command that was run in this directory. A failure of
            test_scoped counts until its targets are run again.
    isolation
            Say whether worktrees used at the same time write their build output to
            different places: shared, separate or unverified. Runs and writes nothing.
    plan    Say how the work of a session is verified, as the `verification` argument
            of the session-execute workflow: mode and red from the options,
            else [commands.verification], else the default; which commands are defined; and for each task, whether it fixes a bug and which tests
            cover its scope. Runs and writes nothing.
    snapshot
            Remember what every file of the working tree holds now. The first snapshot
            of a name stays; the 20 newest are kept.
    changes Say which files changed since a snapshot, whether only commands of
            `verify run` changed them, how often each command ran since, and
            what identifies the definition of each command now. Not seen:
            an edit before the snapshot, and one by hand while a command runs.
    session Measure how long the checks of a session took. start remembers the time;
            end sums up the runs recorded since: how many of each command, how long,
            and for how much of the time one was running. When that is more than half
            of it in three sessions, plan shows the other mode as `suggestion`;
            decline keeps it from doing so until the mode or a command changes.

OPTIONS:
    --target <target>       What test_scoped tests; once per target
    --timeout <seconds>     Stop the command after this time, with all it started
                            (default: [onboarding] command_timeout_sec, else 600)
    --mode <mode>           per_developer (default) or batched
    --red <policy>          Tasks whose test must be seen to fail first: always
                            (default with per_developer) or bugfix_only (with batched)
    --task <id>             A task of the session; once per task
    --rework <count>        How often work was fixed or sent back in the session
    --not-comparable <reason>
                            The session could not have run in the other mode: measure it,
                            but base no suggestion on it
    --name, --since <name>  A snapshot or session: letters, digits, '-', '_' and '.'
    --project-dir <path>    Project directory (default: the current directory, even
                            when CLAUDE_PROJECT_DIR names another one)
    -h, --help              Print this help

EXIT CODE:
    0  run: it passed. status: every command listed passed and is fresh.
       isolation: separate or unverified. plan, snapshot, changes: done,
       whether or not anything changed
    1  run: it failed. status: a command failed, or its record does not hold.
       isolation: shared
    2  nothing could be run or compared (usage, configuration or setup error)
    3  run: stopped because its time was up";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Invocation {
    Help,
    Run(Request, Option<String>),
    Status(Vec<String>, Option<String>),
    Isolation(Option<String>),
    Plan(Given, Vec<String>, Option<String>),
    Snapshot(String, Option<String>),
    Changes(String, Option<String>),
    Session(SessionStep, Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SessionStep {
    Start(String),
    End(String, sessions::Told),
    Decline,
}

/// Parses what follows `verify session`.
fn parse_session(args: &[String]) -> Result<Invocation> {
    let usage = "`verify session start`, `verify session end` or `verify session decline`";
    let Some((step, rest)) = args.split_first() else {
        bail!("say what to do: {usage}");
    };
    let known: &[&str] = match step.as_str() {
        "start" => &["--name"],
        "end" => &["--name", "--mode", "--red", "--rework", "--not-comparable"],
        "decline" => &[],
        other => bail!("unknown step '{other}': use {usage}"),
    };
    let (mut name, mut mode, mut rework, mut project_dir) = (None, None, None, None);
    let (mut red, mut not_comparable) = (None, None);
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_string())),
            None => (arg.as_str(), None),
        };
        if flag != "--project-dir" && !known.contains(&flag) {
            bail!("unknown argument '{arg}'. Run `handoff-mcp verify --help` for usage.");
        }
        let value = inline
            .or_else(|| rest.next().filter(|v| !v.starts_with("--")).cloned())
            .with_context(|| format!("{flag} needs a value"))?;
        match flag {
            "--name" => name = Some(value),
            "--mode" => mode = Some(settings::mode(flag, &value)?),
            "--red" => red = Some(settings::red(flag, &value)?),
            "--not-comparable" => not_comparable = Some(value),
            "--rework" => {
                let count = value
                    .parse()
                    .with_context(|| format!("--rework needs a number, not '{value}'"))?;
                rework = Some(count);
            }
            _ => project_dir = Some(value),
        }
    }
    let named = || name.clone().context("name the session with --name");
    let step = match step.as_str() {
        "start" => SessionStep::Start(named()?),
        "end" => {
            let mode = mode.context("say in which mode the session ran with --mode")?;
            let told = sessions::Told {
                mode,
                red,
                rework,
                not_comparable,
            };
            SessionStep::End(named()?, told)
        }
        _ => SessionStep::Decline,
    };
    Ok(Invocation::Session(step, project_dir))
}

/// Parses what follows `verify`. An argument that is not known is an error:
/// a misspelled one must not turn into a check of something else.
fn parse(args: &[String]) -> Result<Invocation> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Ok(Invocation::Help);
    }
    let Some((action, rest)) = args.split_first() else {
        bail!(
            "say what to do: `verify run <name>`, `verify status`, `verify isolation`, \
             `verify plan`, `verify snapshot`, `verify changes` or `verify session`"
        );
    };
    if action == "session" {
        return parse_session(rest);
    }
    let running = match action.as_str() {
        "run" => true,
        "status" | "isolation" | "plan" | "snapshot" | "changes" => false,
        other => bail!(
            "unknown action '{other}': use `verify run <name>`, `verify status`, \
             `verify isolation`, `verify plan`, `verify snapshot`, `verify changes` or \
             `verify session`"
        ),
    };
    let planning = action == "plan";
    let naming = match action.as_str() {
        "snapshot" => Some("--name"),
        "changes" => Some("--since"),
        _ => None,
    };
    let mut snapshot = None;
    let mut given = Given::default();
    let mut tasks = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut targets = Vec::new();
    let mut timeout = None;
    let mut project_dir = None;
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut value = |what: &str| {
            inline
                .clone()
                .or_else(|| rest.next().filter(|v| !v.starts_with("--")).cloned())
                .with_context(|| format!("{flag} needs {what}"))
        };
        match flag {
            "--project-dir" => project_dir = Some(value("a directory")?),
            flag if naming == Some(flag) => snapshot = Some(value("a name")?),
            "--target" if running => targets.push(value("a target")?),
            "--timeout" if running => {
                let text = value("a number of seconds")?;
                let seconds: u64 = text
                    .parse()
                    .ok()
                    .filter(|seconds| *seconds > 0)
                    .with_context(|| {
                        format!("--timeout needs seconds of at least 1, not '{text}'")
                    })?;
                timeout = Some(Duration::from_secs(seconds));
            }
            "--mode" if planning => {
                given.mode = Some(settings::mode(flag, &value("a mode")?)?);
            }
            "--red" if planning => {
                given.red = Some(settings::red(flag, &value("a policy")?)?);
            }
            "--task" if planning => tasks.push(value("a task id")?),
            other if other.starts_with('-') => {
                bail!("unknown argument '{arg}'. Run `handoff-mcp verify --help` for usage.")
            }
            _ => names.push(arg.clone()),
        }
    }
    if let Some(flag) = naming {
        if let Some(name) = names.first() {
            bail!("unexpected argument '{name}': name the snapshot with {flag}");
        }
        let snapshot = snapshot.with_context(|| format!("name the snapshot with {flag}"))?;
        return Ok(match action.as_str() {
            "snapshot" => Invocation::Snapshot(snapshot, project_dir),
            _ => Invocation::Changes(snapshot, project_dir),
        });
    }
    if action == "isolation" {
        if let Some(name) = names.first() {
            bail!("unexpected argument '{name}': `verify isolation` takes no name");
        }
        return Ok(Invocation::Isolation(project_dir));
    }
    if planning {
        if let Some(name) = names.first() {
            bail!("unexpected argument '{name}': name the tasks of `verify plan` with --task");
        }
        return Ok(Invocation::Plan(given, tasks, project_dir));
    }
    if !running {
        return Ok(Invocation::Status(names, project_dir));
    }
    let command = match names.as_slice() {
        [name] => name.clone(),
        [] => bail!("name the command to run: `verify run <name>`"),
        [_, second, ..] => bail!(
            "unexpected argument '{second}': one command runs per call, and what test_scoped \
             tests is given with --target"
        ),
    };
    let request = Request {
        command,
        targets,
        timeout,
    };
    Ok(Invocation::Run(request, project_dir))
}

/// Runs `handoff-mcp verify` with the arguments that follow the command name
/// and returns the exit code of the process.
pub fn run(args: &[String]) -> i32 {
    match answer(args) {
        Ok(code) => code,
        Err(e) => {
            let error = json!({ "error": format!("{e:#}") });
            crate::outln!("{error:#}");
            EXIT_ERROR
        }
    }
}

fn answer(args: &[String]) -> Result<i32> {
    match parse(args)? {
        Invocation::Help => {
            crate::outln!("{USAGE}");
            Ok(EXIT_OK)
        }
        Invocation::Run(request, dir) => {
            crate::setup::runner::stop_on_signals();
            let dir = project_dir(dir)?;
            // Nor may the command follow it: the tests of a worktree would
            // read and write the data of the primary one.
            std::env::remove_var("CLAUDE_PROJECT_DIR");
            let record = verify::run(&dir, &request)?;
            crate::outln!("{}", serde_json::to_string_pretty(&record.shown()?)?);
            Ok(match record.status {
                Status::Passed => EXIT_OK,
                Status::Failed => EXIT_NOT_OK,
                Status::Error | Status::Running => EXIT_ERROR,
                Status::TimedOut => EXIT_TIMED_OUT,
            })
        }
        Invocation::Status(names, dir) => {
            let report = verify::status(&project_dir(dir)?, &names)?;
            crate::outln!("{}", serde_json::to_string_pretty(&report)?);
            Ok(if report.ok { EXIT_OK } else { EXIT_NOT_OK })
        }
        Invocation::Plan(given, tasks, dir) => {
            let plan = settings::resolve(&project_dir(dir)?, &given, &tasks, &|handoff| {
                Ok(Box::new(DocumentTests::load(handoff)?))
            })?;
            crate::outln!("{}", serde_json::to_string_pretty(&plan)?);
            Ok(EXIT_OK)
        }
        Invocation::Snapshot(name, dir) => {
            let taken = baseline::take(&project_dir(dir)?, &name)?;
            crate::outln!("{}", serde_json::to_string_pretty(&taken)?);
            Ok(EXIT_OK)
        }
        Invocation::Changes(name, dir) => {
            let changes = baseline::changes(&project_dir(dir)?, &name)?;
            crate::outln!("{}", serde_json::to_string_pretty(&changes)?);
            Ok(EXIT_OK)
        }
        Invocation::Session(step, dir) => {
            let dir = project_dir(dir)?;
            let answer = match step {
                SessionStep::Start(name) => json!(sessions::start(&dir, &name)?),
                SessionStep::End(name, told) => json!(sessions::end(&dir, &name, told)?),
                SessionStep::Decline => sessions::decline(&dir)?,
            };
            crate::outln!("{}", serde_json::to_string_pretty(&answer)?);
            Ok(EXIT_OK)
        }
        Invocation::Isolation(dir) => {
            let report = verify::isolation(&project_dir(dir)?)?;
            crate::outln!("{}", serde_json::to_string_pretty(&report)?);
            Ok(match report.verdict {
                Verdict::Shared => EXIT_NOT_OK,
                Verdict::Separate | Verdict::Unverified => EXIT_OK,
            })
        }
    }
}

/// The directory given, else the current one. Unlike the other commands this
/// one does not follow `CLAUDE_PROJECT_DIR`: in a worktree it names the
/// primary one, whose files would be tested in place of those at hand.
fn project_dir(given: Option<String>) -> Result<PathBuf> {
    let dir = match given {
        Some(dir) => PathBuf::from(dir),
        None => std::env::current_dir().context("cannot tell the current directory")?,
    };
    crate::storage::paths::normalize_project_path(&dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Invocation> {
        parse(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn a_run_names_one_command_and_its_targets() {
        assert_eq!(
            parsed(&[
                "run",
                "test_scoped",
                "--target",
                "a b",
                "--target=-x",
                "--timeout",
                "5",
                "--project-dir",
                "/p"
            ])
            .unwrap(),
            Invocation::Run(
                Request {
                    command: "test_scoped".into(),
                    targets: vec!["a b".into(), "-x".into()],
                    timeout: Some(Duration::from_secs(5)),
                },
                Some("/p".into())
            )
        );
        assert_eq!(
            parsed(&["status", "test", "lint"]).unwrap(),
            Invocation::Status(vec!["test".into(), "lint".into()], None)
        );
        assert_eq!(
            parsed(&["isolation", "--project-dir=/p"]).unwrap(),
            Invocation::Isolation(Some("/p".into()))
        );
        assert_eq!(parsed(&["run", "--help"]).unwrap(), Invocation::Help);
    }

    #[test]
    fn what_is_not_understood_is_an_error() {
        for bad in [
            &[][..],
            &["test"],
            &["run"],
            &["run", "test", "lint"],
            &["run", "test", "--targets", "a"],
            &["run", "test", "--target"],
            &["run", "test", "--timeout", "0"],
            &["run", "test", "--timeout", "soon"],
            &["status", "--target", "a"],
            &["status", "--timeout", "5"],
            &["isolation", "test"],
            &["isolation", "--target", "a"],
            &["plan", "test"],
            &["plan", "--target", "a"],
            &["plan", "--mode"],
            &["run", "test", "--mode", "batched"],
            &["status", "--task", "t1"],
            &["plan", "--batch-size", "2"],
            &["snapshot"],
            &["snapshot", "x"],
            &["snapshot", "--since", "x"],
            &["changes", "--name", "x"],
        ] {
            assert!(parsed(bad).is_err(), "{bad:?}");
        }
    }
}
