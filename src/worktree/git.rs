//! Running `git` for the merge: argument vectors only (never a shell), the
//! output read as bytes, and no environment variable that would point git at
//! another repository than the directory it is run in.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

/// Variables that redirect git to another repository, index or object store.
const REDIRECTING_VARIABLES: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

/// How often a command with a time limit is looked at.
const POLL: Duration = Duration::from_millis(20);

/// `git` in `dir`. File system monitors are off, so that what `status` and
/// `diff` report is read from the files.
pub(super) fn command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .args(["-c", "core.quotePath=false", "-c", "core.fsmonitor=false"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    for variable in REDIRECTING_VARIABLES {
        command.env_remove(variable);
    }
    command
}

/// Sets a configuration value for `command` alone, after every other source.
/// `-c` cannot carry a key with a `=`, which a branch name may hold.
pub(super) fn configure(command: &mut Command, key: &str, value: &str) {
    let count: usize = std::env::var("GIT_CONFIG_COUNT")
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(0);
    command
        .env("GIT_CONFIG_COUNT", (count + 1).to_string())
        .env(format!("GIT_CONFIG_KEY_{count}"), key)
        .env(format!("GIT_CONFIG_VALUE_{count}"), value);
}

/// What `git <args>` answered, whatever its exit code.
pub(super) fn output<I, S>(dir: &Path, args: I) -> Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    command(dir).args(args).output().context("cannot run git")
}

/// `git <args>`, which has to succeed; returns its standard output.
pub(super) fn run<I, S>(dir: &Path, args: I) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = command(dir);
    command.args(args);
    checked(&mut command)
}

/// Runs a prepared command that has to succeed.
pub(super) fn checked(command: &mut Command) -> Result<Vec<u8>> {
    let output = command.output().context("cannot run git")?;
    if !output.status.success() {
        bail!("{}", failure(command, &output));
    }
    Ok(output.stdout)
}

/// What to say about a command that failed.
pub(super) fn failure(command: &Command, output: &Output) -> String {
    let args: Vec<String> = command
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let exit = output
        .status
        .code()
        .map_or_else(|| "a signal".to_string(), |code| format!("exit {code}"));
    format!(
        "git {} failed ({exit}) in {}: {}",
        args.join(" "),
        command
            .get_current_dir()
            .unwrap_or_else(|| Path::new("."))
            .display(),
        said(output)
    )
}

/// The standard error and output of a command, trimmed.
pub(super) fn said(output: &Output) -> String {
    let parts = [&output.stderr, &output.stdout];
    let text: Vec<String> = parts
        .iter()
        .map(|bytes| String::from_utf8_lossy(bytes).trim().to_string())
        .filter(|text| !text.is_empty())
        .collect();
    text.join("\n")
}

/// The first line of `git <args>`; `None` when git exits with 1, which is how
/// `config`, `symbolic-ref -q` and `show-ref` say "there is none".
pub(super) fn optional(dir: &Path, args: &[&str]) -> Result<Option<String>> {
    let mut command = command(dir);
    command.args(args);
    let output = command.output().context("cannot run git")?;
    match output.status.code() {
        Some(0) => Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_string(),
        )),
        Some(1) => Ok(None),
        _ => bail!("{}", failure(&command, &output)),
    }
}

/// The trimmed standard output of a command that has to succeed.
pub(super) fn line(dir: &Path, args: &[&str]) -> Result<String> {
    let bytes = run(dir, args)?;
    Ok(String::from_utf8_lossy(&bytes).trim_end().to_string())
}

/// The entries of a `-z` answer.
pub(super) fn records(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.split(|b| *b == 0).filter(|record| !record.is_empty())
}

/// A path as git printed it.
#[cfg(unix)]
pub(super) fn path(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(bytes))
}

/// A path as git printed it: git writes UTF-8 on Windows.
#[cfg(not(unix))]
pub(super) fn path(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

/// `paths` as `-z --stdin` input.
pub(super) fn z_list(paths: &[PathBuf]) -> Vec<u8> {
    let mut list = Vec::new();
    for path in paths {
        list.extend_from_slice(os_bytes(path.as_os_str()).as_slice());
        list.push(0);
    }
    list
}

#[cfg(unix)]
fn os_bytes(text: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    text.as_bytes().to_vec()
}

#[cfg(not(unix))]
fn os_bytes(text: &OsStr) -> Vec<u8> {
    OsString::from(text)
        .to_string_lossy()
        .into_owned()
        .into_bytes()
}

/// Feeds `input` to a prepared command that has to succeed.
pub(super) fn feed(command: &mut Command, input: &[u8]) -> Result<()> {
    use std::io::Write;

    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().context("cannot run git")?;
    let written = child
        .stdin
        .take()
        .context("git has no standard input")?
        .write_all(input);
    let output = child.wait_with_output().context("cannot run git")?;
    if !output.status.success() {
        bail!("{}", failure(command, &output));
    }
    written.context("cannot write to git")
}

/// The standard output of `git <args>` when it succeeds within `limit`, else
/// `None`. For a command that asks a remote: one that does not answer is not
/// waited for.
pub(super) fn answer_within(dir: &Path, args: &[&str], limit: Duration) -> Result<Option<String>> {
    let mut child = command(dir)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("cannot run git")?;
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().context("cannot wait for git")? {
            if !status.success() {
                return Ok(None);
            }
            let mut answer = String::new();
            if let Some(mut stdout) = child.stdout.take() {
                std::io::Read::read_to_string(&mut stdout, &mut answer)
                    .context("cannot read from git")?;
            }
            return Ok(Some(answer));
        }
        if Instant::now() >= deadline {
            // It may have ended since it was looked at; either way it is over.
            if child.kill().is_ok() {
                child.wait().context("cannot wait for git")?;
            }
            return Ok(None);
        }
        std::thread::sleep(POLL);
    }
}

/// An argument made of a fixed beginning and a path or name.
pub(super) fn joined(prefix: &str, rest: &OsStr) -> OsString {
    let mut argument = OsString::from(prefix);
    argument.push(rest);
    argument
}
