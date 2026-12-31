//! Runs `[commands]` for `handoff-mcp setup --check --run`,
//! `handoff-mcp release-check --run` (SPEC-ONB-002, SPEC-ONB-040,
//! SPEC-ONB-093) and `handoff-mcp verify run` (SPEC-VFY-002).
//!
//! This is the only place in handoff-mcp that executes a command taken from
//! `config.toml`, and it is reachable only from the CLI a user types. The MCP
//! server never calls into this module: `handoff_doctor` and
//! `handoff_release_check` return the commands and judge the results an agent
//! reports (see `doctor`).
//!
//! A command is a shell command line, so it runs through the platform's
//! shell (`sh -c` on Unix, `cmd /C` on Windows) in the project directory.
//! Only `[commands] test_scoped` is an argument vector, which runs without a
//! shell.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::doctor::{CommandResult, CommandToRun, OUTPUT_TAIL_MAX_LINES};

/// How often a running command is checked for completion.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// How much of the end of a command's output is read back. Twenty lines fit
/// many times over; the bound keeps a chatty command from being loaded whole.
const OUTPUT_TAIL_MAX_BYTES: u64 = 64 * 1024;

/// Longest output line kept, in characters.
const OUTPUT_LINE_MAX_CHARS: usize = 500;

/// Set to a value of its own for every run, so that a process the command
/// left behind can be told from everybody else's (SPEC-VFY-003).
const RUN_MARKER: &str = "HANDOFF_VERIFY_RUN";

/// What to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommandLine<'a> {
    /// A command line for the platform's shell.
    Shell(&'a str),
    /// A program and its arguments, started without a shell.
    Args(&'a [String]),
}

/// What happened when a command was run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Execution {
    /// The exit code, when the command ran to completion.
    pub exit_code: Option<i64>,
    pub duration_ms: u64,
    /// The last lines of the command's combined output.
    pub output_tail: String,
    /// Why there is no exit code: the command did not start, timed out, or
    /// was ended by a signal.
    pub error: Option<String>,
    /// The command was stopped because its time was up.
    pub timed_out: bool,
    /// The command was started at all.
    pub started: bool,
}

/// Runs every command in `pending`, in order and whatever the earlier ones
/// did, and returns their results in the form the checks judge. Each command
/// is announced on stderr, so that JSON printed to stdout stays pure.
pub(crate) fn run_pending(pending: &[CommandToRun], project_dir: &Path) -> Vec<CommandResult> {
    pending
        .iter()
        .map(|pending| {
            eprintln!("  running {}: {}", pending.id, pending.command);
            let execution = run_command(
                &pending.command,
                project_dir,
                Duration::from_secs(pending.timeout_sec),
            );
            CommandResult {
                id: pending.id.to_string(),
                command: pending.command.clone(),
                exit_code: execution.exit_code,
                duration_ms: Some(execution.duration_ms),
                output_tail: Some(execution.output_tail),
                error: execution.error,
            }
        })
        .collect()
}

/// Runs `command` through the shell in `project_dir`, stopping it (and what
/// it started) after `timeout`.
pub(crate) fn run_command(command: &str, project_dir: &Path, timeout: Duration) -> Execution {
    execute(
        CommandLine::Shell(command),
        project_dir,
        &BTreeMap::new(),
        timeout,
    )
}

/// Runs `line` in `project_dir` with `env` added to the environment, stopping
/// it (and what it started) after `timeout`.
pub(crate) fn execute(
    line: CommandLine<'_>,
    project_dir: &Path,
    env: &BTreeMap<String, String>,
    timeout: Duration,
) -> Execution {
    let started = Instant::now();
    let elapsed_ms =
        |started: Instant| u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let start_failure = |reason: String| Execution {
        exit_code: None,
        duration_ms: elapsed_ms(started),
        output_tail: String::new(),
        error: Some(format!("could not start: {reason}")),
        timed_out: false,
        started: false,
    };

    // Declared first, so that it is dropped last: see `SignalGuard`.
    let _guard = SignalGuard::new();

    // Output goes to a file rather than a pipe: a process the command leaves
    // behind could hold a pipe open and block the read long past the timeout.
    let capture = match OutputCapture::create() {
        Ok(capture) => capture,
        Err(e) => return start_failure(format!("cannot capture output ({e})")),
    };
    let (stdout, stderr) = match capture.handles() {
        Ok(handles) => handles,
        Err(e) => return start_failure(format!("cannot capture output ({e})")),
    };

    let mut command = match line {
        CommandLine::Shell(text) => shell_command(text),
        CommandLine::Args([program, args @ ..]) => {
            let mut command = Command::new(program);
            command.args(args);
            command
        }
        CommandLine::Args([]) => return start_failure("the command is empty".to_string()),
    };
    let marker = unique_name();
    let mut child = match command
        .envs(env)
        .env(RUN_MARKER, &marker)
        .current_dir(project_dir)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
    {
        Ok(child) => child,
        Err(e) => return start_failure(e.to_string()),
    };

    // `None`: a timeout too large to add to the clock is no limit at all.
    let deadline = started.checked_add(timeout);
    let mut timed_out = false;
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if deadline.is_some_and(|deadline| Instant::now() >= deadline) => {
                stop_process_tree(&mut child, &marker);
                timed_out = true;
                break Err(format!("timed out after {}", describe(timeout)));
            }
            Ok(None) if received_signal().is_some() => break Err("interrupted".to_string()),
            Ok(None) => std::thread::sleep(POLL_INTERVAL),
            Err(e) => {
                stop_process_tree(&mut child, &marker);
                break Err(format!("could not wait for the command ({e})"));
            }
        }
    };

    // Also when the command has ended by itself: Ctrl-C reaches it as well, and
    // one that then shuts down in good order may even report success.
    if received_signal().is_some() {
        stop_process_tree(&mut child, &marker);
    }
    let duration_ms = elapsed_ms(started);
    let output_tail = capture.tail();
    let (exit_code, error) = match outcome {
        Ok(status) => match status.code() {
            Some(code) => (Some(i64::from(code)), None),
            None => (None, Some(ended_without_exit_code(status))),
        },
        Err(error) => (None, Some(error)),
    };
    Execution {
        exit_code,
        duration_ms,
        output_tail,
        error,
        timed_out,
        started: true,
    }
}

fn describe(timeout: Duration) -> String {
    if timeout.subsec_nanos() == 0 {
        format!("{}s", timeout.as_secs())
    } else {
        format!("{}ms", timeout.as_millis())
    }
}

#[cfg(not(windows))]
fn shell_command(command: &str) -> Command {
    let mut shell = Command::new("sh");
    shell.arg("-c").arg(command);
    shell
}

#[cfg(windows)]
fn shell_command(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut shell = Command::new("cmd");
    // `raw_arg`: cmd.exe parses its own command line, so the text must reach
    // it as written rather than quoted for a C runtime.
    shell.arg("/C").raw_arg(command);
    shell
}

#[cfg(unix)]
fn ended_without_exit_code(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match status.signal() {
        Some(signal) => format!("ended by signal {signal}"),
        None => "ended without an exit code".to_string(),
    }
}

#[cfg(not(unix))]
fn ended_without_exit_code(_status: std::process::ExitStatus) -> String {
    "ended without an exit code".to_string()
}

/// The signal that asked this process to end, once [`stop_on_signals`] looks
/// for them; 0 for none.
#[cfg(unix)]
static RECEIVED_SIGNAL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// A command is running, so a signal has to wait until it is stopped.
#[cfg(unix)]
static COMMAND_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// From now on, a request to end this process (Ctrl-C, `kill`, a closed
/// terminal, an agent that gives up on its shell) first stops the command that
/// is running. While none is, the signal ends the process as ever. For the CLI
/// only.
#[cfg(unix)]
pub(crate) fn stop_on_signals() {
    extern "C" fn note(signal: libc::c_int) {
        RECEIVED_SIGNAL.store(signal, Ordering::SeqCst);
        if !COMMAND_RUNNING.load(Ordering::SeqCst) {
            // SAFETY: both are allowed in a signal handler. The signal is
            // delivered again once this handler returns.
            unsafe {
                libc::signal(signal, libc::SIG_DFL);
                libc::raise(signal);
            }
        }
    }
    let handler = note as extern "C" fn(libc::c_int) as libc::sighandler_t;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler does only what a signal handler may.
        unsafe {
            // One that is ignored stays so (`nohup`).
            if libc::signal(signal, handler) == libc::SIG_IGN {
                libc::signal(signal, libc::SIG_IGN);
            }
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn stop_on_signals() {}

#[cfg(unix)]
fn received_signal() -> Option<i32> {
    match RECEIVED_SIGNAL.load(Ordering::SeqCst) {
        0 => None,
        signal => Some(signal),
    }
}

#[cfg(not(unix))]
fn received_signal() -> Option<i32> {
    None
}

/// Holds signals back while a command runs. When it is dropped, a signal that
/// came in the meantime ends the process, so an interrupted command never
/// yields a result.
struct SignalGuard;

impl SignalGuard {
    fn new() -> Self {
        #[cfg(unix)]
        COMMAND_RUNNING.store(true, Ordering::SeqCst);
        Self
    }
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        COMMAND_RUNNING.store(false, Ordering::SeqCst);
        if let Some(signal) = received_signal() {
            end_by(signal);
        }
    }
}

/// Ends this process the way `signal` would have ended it.
fn end_by(signal: i32) -> ! {
    #[cfg(unix)]
    // SAFETY: plain calls without memory of ours.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
    std::process::exit(128 + signal)
}

/// Stops `child` and the processes it started, then reaps it.
///
/// The command stays in this process's process group on purpose, so Ctrl-C in
/// the terminal, and an agent that stops its own shell, reach it like any
/// other foreground command. The price is that a timeout has to find the
/// processes itself.
fn stop_process_tree(child: &mut Child, marker: &str) {
    // Once it has been reaped, its id may belong to another process.
    let root = match child.try_wait() {
        Ok(Some(_)) => None,
        _ => Some(child.id()),
    };
    kill_descendants(root, marker);
    // Covers the command itself when the search above was not possible.
    let _ = child.kill();
    let _ = child.wait();
}

/// How often the search for new processes is repeated at most. Every round
/// stops what it finds, so more than a few rounds mean that something starts
/// processes faster than they are found.
#[cfg(target_os = "linux")]
const SEARCH_ROUNDS: usize = 50;

/// Kills `root`, everything below it, and what carries `marker`. A process is
/// suspended as soon as it is found, so that it can start no other one while
/// the search goes on.
#[cfg(target_os = "linux")]
fn kill_descendants(root: Option<u32>, marker: &str) {
    let mut found = Vec::from_iter(root);
    signal("STOP", &found);
    for _ in 0..SEARCH_ROUNDS {
        let new = related_processes(&found, marker);
        if new.is_empty() {
            break;
        }
        signal("STOP", &new);
        found.extend(new);
    }
    signal("KILL", &found);
}

/// Kills `root` and everything below it. One started between the search and the
/// kill is missed.
///
/// Nothing is suspended first, as on Linux: the processes share the process
/// group of the caller, and on macOS a suspended member had the whole group, with
/// the shell around handoff-mcp, ended by SIGHUP.
#[cfg(all(unix, not(target_os = "linux")))]
fn kill_descendants(root: Option<u32>, marker: &str) {
    let mut found = Vec::from_iter(root);
    found.extend(related_processes(&found, marker));
    signal("KILL", &found);
}

/// Sends a signal through the shell's own `kill`, which needs no program.
#[cfg(unix)]
fn signal(name: &str, pids: &[u32]) {
    if pids.is_empty() {
        return;
    }
    let _ = Command::new("sh")
        .args(["-c", "name=$1; shift; kill -s \"$name\" \"$@\"", "sh", name])
        .args(pids.iter().map(u32::to_string))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The processes below `known`, and those that carry `marker` with what is
/// below them, without `known` itself.
#[cfg(unix)]
fn related_processes(known: &[u32], marker: &str) -> Vec<u32> {
    let own = std::process::id();
    let parents = process_parents();
    let mut tree = known.to_vec();
    tree.extend(
        marked_processes(marker)
            .into_iter()
            .filter(|pid| *pid != own && !known.contains(pid)),
    );
    let mut next = 0;
    while next < tree.len() {
        let parent = tree[next];
        let children: Vec<u32> = parents
            .iter()
            .filter(|(pid, ppid)| *ppid == parent && !tree.contains(pid))
            .map(|(pid, _)| *pid)
            .collect();
        tree.extend(children);
        next += 1;
    }
    tree.split_off(known.len())
}

/// The ids under `/proc`.
#[cfg(target_os = "linux")]
fn process_ids() -> Vec<u32> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect()
}

/// `(pid, parent pid)` of every process.
#[cfg(target_os = "linux")]
fn process_parents() -> Vec<(u32, u32)> {
    process_ids()
        .into_iter()
        .filter_map(|pid| {
            let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
            let stat = String::from_utf8_lossy(&stat);
            // "pid (name) state ppid ...": the name may hold spaces and
            // parentheses, so the fields are counted from its end.
            let ppid = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?;
            Some((pid, ppid.parse().ok()?))
        })
        .collect()
}

/// `(pid, parent pid)` of every process.
#[cfg(all(unix, not(target_os = "linux")))]
fn process_parents() -> Vec<(u32, u32)> {
    let Ok(listing) = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&listing.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .collect()
}

/// The processes that were started with this run's marker. A child whose
/// parent has ended belongs to `init` and is only found this way.
#[cfg(target_os = "linux")]
fn marked_processes(marker: &str) -> Vec<u32> {
    let wanted = format!("{RUN_MARKER}={marker}");
    process_ids()
        .into_iter()
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ"))
                .is_ok_and(|env| env.split(|b| *b == 0).any(|var| var == wanted.as_bytes()))
        })
        .collect()
}

/// Other systems do not show the environment of a process.
#[cfg(all(unix, not(target_os = "linux")))]
fn marked_processes(_marker: &str) -> Vec<u32> {
    Vec::new()
}

#[cfg(windows)]
fn kill_descendants(root: Option<u32>, _marker: &str) {
    let Some(root) = root else { return };
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &root.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(any(unix, windows)))]
fn kill_descendants(_root: Option<u32>, _marker: &str) {}

/// A name no other run of this or another process uses.
fn unique_name() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!(
        "{}-{}-{nanos}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

/// A temporary file a command's stdout and stderr are written to. Removed
/// when dropped.
struct OutputCapture {
    path: PathBuf,
    file: std::fs::File,
}

impl OutputCapture {
    fn create() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("handoff-mcp-check-{}.log", unique_name()));
        // `create_new`: never write through a file (or link) someone else put
        // at this name.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(Self { path, file })
    }

    /// Two handles onto the file sharing one write position, so stdout and
    /// stderr interleave in the order they were written.
    fn handles(&self) -> std::io::Result<(Stdio, Stdio)> {
        Ok((
            Stdio::from(self.file.try_clone()?),
            Stdio::from(self.file.try_clone()?),
        ))
    }

    /// The last [`OUTPUT_TAIL_MAX_LINES`] lines written so far. Output that
    /// cannot be read back is reported as empty: the exit code, not the
    /// output, decides the result.
    fn tail(&self) -> String {
        let mut file = &self.file;
        let Ok(length) = file.seek(SeekFrom::End(0)) else {
            return String::new();
        };
        let from = length.saturating_sub(OUTPUT_TAIL_MAX_BYTES);
        let mut bytes = Vec::new();
        if file.seek(SeekFrom::Start(from)).is_err() || file.read_to_end(&mut bytes).is_err() {
            return String::new();
        }
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<String> = text
            .trim_end()
            .lines()
            .map(|line| {
                line.trim_end()
                    .chars()
                    .take(OUTPUT_LINE_MAX_CHARS)
                    .collect()
            })
            .collect();
        lines[lines.len().saturating_sub(OUTPUT_TAIL_MAX_LINES)..].join("\n")
    }
}

impl Drop for OutputCapture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Instant;

    const LONG: Duration = Duration::from_secs(600);

    /// Far above what a loaded machine adds to a run, far below `LONG`.
    const SLOW: Duration = Duration::from_secs(120);

    /// What a child does that must not outlive the command: it says that it is
    /// there, and leaves `survived` once the test lets it, which is after the
    /// run. No machine is slow enough to change the outcome.
    const CHILD: &str = "touch began; while [ ! -e go ]; do sleep 0.1; done; touch survived";

    /// Runs `command`, which starts [`CHILD`], with a time limit that leaves
    /// the child time to start: outside Linux, one that is started during the
    /// search is missed. Each attempt has a directory of its own, so that such
    /// a child does not count for the next one. Returns the directory as well.
    fn run_out_of_time(command: &str, root: &Path) -> (Execution, Duration, PathBuf) {
        for millis in [1_500, 10_000, 60_000] {
            let dir = root.join(millis.to_string());
            std::fs::create_dir(&dir).unwrap();
            let limit = Duration::from_millis(millis);
            let deadline = std::time::SystemTime::now() + limit;
            let execution = run_command(command, &dir, limit);
            if std::fs::metadata(dir.join("began")).is_ok_and(|m| m.modified().unwrap() < deadline)
            {
                return (execution, limit, dir);
            }
            // Ends a child that was missed.
            std::fs::write(dir.join("go"), "").unwrap();
        }
        panic!("the child did not start within a minute");
    }

    fn assert_child_is_gone(dir: &Path) {
        std::fs::write(dir.join("go"), "").unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(
            !dir.join("survived").exists(),
            "a process the command started kept running after the timeout"
        );
    }

    fn run(command: &str) -> (tempfile::TempDir, Execution) {
        let dir = tempfile::tempdir().unwrap();
        let execution = run_command(command, dir.path(), LONG);
        (dir, execution)
    }

    #[test]
    fn a_successful_command_reports_exit_code_zero() {
        let (_dir, execution) = run("true");
        assert_eq!(execution.exit_code, Some(0));
        assert_eq!(execution.error, None);
        assert_eq!(execution.output_tail, "");
    }

    #[test]
    fn a_failing_command_reports_its_exit_code() {
        let (_dir, execution) = run("exit 3");
        assert_eq!(execution.exit_code, Some(3));
        assert_eq!(execution.error, None);
    }

    // SPEC-ONB-093 AC3
    #[test]
    fn the_command_line_is_interpreted_by_the_shell() {
        let (dir, execution) = run(
            "printf 'a\\nb\\n' | grep b > out.txt && test -s out.txt && echo \"done $((1+1))\"",
        );
        assert_eq!(execution.exit_code, Some(0), "{execution:?}");
        assert_eq!(execution.output_tail, "done 2");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
            "b\n"
        );

        let (_dir, execution) = run("true && false || exit 7");
        assert_eq!(execution.exit_code, Some(7));
    }

    #[test]
    fn the_command_runs_in_the_project_directory() {
        let (dir, execution) = run("pwd && touch marker");
        assert_eq!(execution.exit_code, Some(0));
        assert!(dir.path().join("marker").exists());
        assert_eq!(
            std::fs::canonicalize(&execution.output_tail).unwrap(),
            std::fs::canonicalize(dir.path()).unwrap()
        );
    }

    // SPEC-ONB-002 AC8
    #[test]
    fn a_command_that_does_not_exist_fails_with_the_shells_exit_code() {
        let (_dir, execution) = run("handoff-no-such-command-xyz --flag");
        assert_eq!(execution.exit_code, Some(127));
        assert!(
            execution
                .output_tail
                .contains("handoff-no-such-command-xyz"),
            "the shell's message is kept: {:?}",
            execution.output_tail
        );
    }

    #[test]
    fn a_project_directory_that_does_not_exist_is_a_start_failure() {
        let dir = tempfile::tempdir().unwrap();
        let execution = run_command("true", &dir.path().join("gone"), LONG);
        assert_eq!(execution.exit_code, None);
        let error = execution.error.expect("an error");
        assert!(error.starts_with("could not start"), "{error}");
    }

    // SPEC-ONB-002 AC8
    #[test]
    fn a_command_that_runs_too_long_is_stopped_with_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let command = format!("echo before; ({CHILD}) & sleep 600");
        let (execution, limit, ran_in) = run_out_of_time(&command, dir.path());

        assert_eq!(execution.exit_code, None, "{execution:?}");
        let error = execution.error.clone().expect("an error");
        assert!(error.contains("timed out"), "{error}");
        assert!(
            Duration::from_millis(execution.duration_ms) < limit + SLOW,
            "the run must end at the timeout: {execution:?}"
        );
        assert!(u128::from(execution.duration_ms) >= limit.as_millis());
        assert_eq!(execution.output_tail, "before");
        assert_child_is_gone(&ran_in);
    }

    // SPEC-VFY-003 AC1
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_whose_parent_has_ended_is_stopped_too() {
        let dir = tempfile::tempdir().unwrap();
        let command = format!("sh -c '({CHILD}) & exit 0'; sleep 600");
        let (execution, _, ran_in) = run_out_of_time(&command, dir.path());
        assert!(execution.timed_out, "{execution:?}");
        assert_child_is_gone(&ran_in);
    }

    // SPEC-VFY-003 AC2
    #[test]
    fn a_timeout_leaves_the_processes_of_others_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut other = Command::new("sleep").arg("600").spawn().unwrap();
        let execution = run_command("sleep 600", dir.path(), Duration::from_millis(200));
        assert!(execution.timed_out, "{execution:?}");
        assert!(
            other.try_wait().unwrap().is_none(),
            "it was stopped as well"
        );
        other.kill().unwrap();
        other.wait().unwrap();
    }

    #[test]
    fn a_command_that_starts_processes_all_the_time_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let execution = run_command(
            "while :; do (sleep 1; echo x >> alive) & sleep 0.01; done",
            dir.path(),
            Duration::from_millis(300),
        );
        assert!(execution.timed_out, "{execution:?}");
        let size = || std::fs::metadata(dir.path().join("alive")).map_or(0, |m| m.len());
        // Elsewhere the last one it started may be missed, and ends by itself,
        // after a while on a loaded machine. A loop that went on never would.
        let patience = if cfg!(target_os = "linux") {
            Duration::ZERO
        } else {
            SLOW
        };
        let stopped = Instant::now();
        loop {
            let before = size();
            std::thread::sleep(Duration::from_millis(1500));
            if size() == before {
                break;
            }
            assert!(
                stopped.elapsed() < patience,
                "a process went on after the timeout"
            );
        }
    }

    #[test]
    fn arguments_reach_the_program_without_a_shell() {
        let dir = tempfile::tempdir().unwrap();
        let args: Vec<String> = ["printf", "%s|", "a b", "$(touch pwned)", "x; touch pwned"]
            .map(String::from)
            .to_vec();
        let env = BTreeMap::from([("A0".to_string(), "1".to_string())]);
        let execution = execute(CommandLine::Args(&args), dir.path(), &env, LONG);
        assert_eq!(execution.exit_code, Some(0), "{execution:?}");
        assert_eq!(execution.output_tail, "a b|$(touch pwned)|x; touch pwned|");
        assert!(!dir.path().join("pwned").exists());

        let missing = ["handoff-no-such-command-xyz".to_string()];
        let execution = execute(CommandLine::Args(&missing), dir.path(), &env, LONG);
        assert!(!execution.started, "{execution:?}");
    }

    #[test]
    fn output_of_stdout_and_stderr_is_kept_up_to_the_last_twenty_lines() {
        let (_dir, execution) =
            run("i=1; while [ $i -le 30 ]; do echo \"out $i\"; i=$((i+1)); done; echo err >&2");
        let lines: Vec<&str> = execution.output_tail.lines().collect();
        assert_eq!(lines.len(), 20, "{lines:?}");
        assert_eq!(lines[0], "out 12");
        assert_eq!(lines[18], "out 30");
        assert_eq!(lines[19], "err");
    }

    #[test]
    fn a_command_cannot_wait_for_input() {
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let execution = run_command("cat; echo eof", dir.path(), LONG);
        assert_eq!(execution.exit_code, Some(0));
        assert_eq!(execution.output_tail, "eof");
        assert!(started.elapsed() < SLOW);
    }

    #[test]
    fn a_command_ended_by_a_signal_is_an_error_not_an_exit_code() {
        let (_dir, execution) = run("kill -KILL $$");
        assert_eq!(execution.exit_code, None, "{execution:?}");
        assert!(
            execution.error.as_deref().unwrap_or("").contains("signal"),
            "{execution:?}"
        );
    }

    #[test]
    fn output_that_is_not_utf8_does_not_break_the_run() {
        let (_dir, execution) = run("printf 'caf\\351\\n'");
        assert_eq!(execution.exit_code, Some(0));
        assert!(execution.output_tail.starts_with("caf"), "{execution:?}");
    }

    /// `[onboarding] command_timeout_sec` is a number someone typed; an
    /// absurdly large one must mean "no limit", not a crash.
    #[test]
    fn a_timeout_too_large_to_represent_means_no_limit() {
        let dir = tempfile::tempdir().unwrap();
        for timeout in [Duration::MAX, Duration::from_secs(u64::MAX / 2)] {
            let execution = run_command("exit 5", dir.path(), timeout);
            assert_eq!(execution.exit_code, Some(5), "{timeout:?}");
        }
    }

    #[test]
    fn duration_is_measured() {
        let (_dir, execution) = run("sleep 0.3");
        assert!(execution.duration_ms >= 300, "{execution:?}");
        assert!(execution.duration_ms < 120_000, "{execution:?}");
    }
}

/// The Windows branch (`cmd /C`) cannot be exercised by the Unix tests above.
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(600);

    #[test]
    fn the_command_line_reaches_cmd_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let execution = run_command("echo hello&& exit 3", dir.path(), LONG);
        assert_eq!(execution.exit_code, Some(3), "{execution:?}");
        assert_eq!(execution.output_tail, "hello");
        assert_eq!(execution.error, None);
    }

    #[test]
    fn a_successful_command_reports_exit_code_zero() {
        let dir = tempfile::tempdir().unwrap();
        let execution = run_command("exit 0", dir.path(), LONG);
        assert_eq!(execution.exit_code, Some(0), "{execution:?}");
    }
}
