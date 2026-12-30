//! `handoff-mcp verify run <name>`, `verify status` and `verify isolation`
//! (SPEC-VFY-002, SPEC-VFY-005, SPEC-VFY-008). All print JSON on standard
//! output.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::json;

use super::isolation::Verdict;
use super::record::Status;
use super::Request;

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

OPTIONS:
    --target <target>       What test_scoped tests; once per target
    --timeout <seconds>     Stop the command after this time, with all it started
                            (default: [onboarding] command_timeout_sec, else 600)
    --project-dir <path>    Project directory (default: the current directory, even
                            when CLAUDE_PROJECT_DIR names another one)
    -h, --help              Print this help

EXIT CODE:
    0  run: it passed. status: every command listed passed and is fresh.
       isolation: separate or unverified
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
}

/// Parses what follows `verify`. An argument that is not known is an error:
/// a misspelled one must not turn into a check of something else.
fn parse(args: &[String]) -> Result<Invocation> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Ok(Invocation::Help);
    }
    let Some((action, rest)) = args.split_first() else {
        bail!("say what to do: `verify run <name>`, `verify status` or `verify isolation`");
    };
    let running = match action.as_str() {
        "run" => true,
        "status" | "isolation" => false,
        other => bail!(
            "unknown action '{other}': use `verify run <name>`, `verify status` or \
             `verify isolation`"
        ),
    };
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
            other if other.starts_with('-') => {
                bail!("unknown argument '{arg}'. Run `handoff-mcp verify --help` for usage.")
            }
            _ => names.push(arg.clone()),
        }
    }
    if action == "isolation" {
        if let Some(name) = names.first() {
            bail!("unexpected argument '{name}': `verify isolation` takes no name");
        }
        return Ok(Invocation::Isolation(project_dir));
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
            let record = super::run(&dir, &request)?;
            crate::outln!("{}", serde_json::to_string_pretty(&record)?);
            Ok(match record.status {
                Status::Passed => EXIT_OK,
                Status::Failed => EXIT_NOT_OK,
                Status::Error | Status::Running => EXIT_ERROR,
                Status::TimedOut => EXIT_TIMED_OUT,
            })
        }
        Invocation::Status(names, dir) => {
            let report = super::status(&project_dir(dir)?, &names)?;
            crate::outln!("{}", serde_json::to_string_pretty(&report)?);
            Ok(if report.ok { EXIT_OK } else { EXIT_NOT_OK })
        }
        Invocation::Isolation(dir) => {
            let report = super::isolation(&project_dir(dir)?)?;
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
    crate::mcp::handlers::normalize_project_path(&dir)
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
        ] {
            assert!(parsed(bad).is_err(), "{bad:?}");
        }
    }
}
