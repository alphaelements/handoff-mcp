//! `handoff-mcp doc lock --hold` and `handoff-mcp review lock --hold`: hold
//! `.handoff/docs.lock` or `.handoff/review_board.lock` on behalf of a process
//! that cannot take an OS advisory lock itself (Node.js has no `flock`).
//!
//! The caller owns this process's standard input and keeps the lock for as long
//! as it keeps that pipe open; the pipe also closes when the caller is killed.
//! Standard output carries the one "locked" line and nothing else, so errors go
//! to standard error.
//!
//! CLI only: an MCP server holding the lock for its client would make that
//! client's next write wait for it.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::json;

use crate::mcp::handlers;
use crate::storage::docs::{lock_documents_unless, lock_file_path, DocsLock};
use crate::storage::review_lock::{self, BoardLock};

pub(super) const ACTION: &str = "lock";

pub(super) const DOCUMENTS_HELP: &str = "Hold .handoff/docs.lock until stdin closes, for programs \
     without flock (--hold, --max-hold-ms N). While holding it, do not call commands that write \
     documents";

pub(super) const REVIEW_BOARD_HELP: &str = "Hold .handoff/review_board.lock until stdin closes, \
     for programs without flock (--hold, --max-hold-ms N). While holding it, do not call commands \
     that write the review board";

/// A lock of the project that another program can hold through this command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    /// `doc lock`
    Documents,
    /// `review lock`
    ReviewBoard,
}

impl Target {
    /// The lock `handoff-mcp <group> <action>` is about.
    pub(super) fn of(group: &str, action: &str) -> Option<Self> {
        match (group, action) {
            ("doc", ACTION) => Some(Self::Documents),
            ("review", ACTION) => Some(Self::ReviewBoard),
            _ => None,
        }
    }

    fn group(self) -> &'static str {
        match self {
            Self::Documents => "doc",
            Self::ReviewBoard => "review",
        }
    }

    fn lock_name(self) -> &'static str {
        match self {
            Self::Documents => "docs.lock",
            Self::ReviewBoard => review_lock::LOCK_FILE,
        }
    }

    /// Below the time other callers wait for the lock (20 s and 5 s), so a
    /// caller that forgets to let go does not make them fail.
    fn default_max_hold_ms(self) -> u64 {
        match self {
            Self::Documents => 15_000,
            Self::ReviewBoard => 3_000,
        }
    }

    /// Waits for the lock, or until `given_up` says that nobody wants it.
    fn acquire(self, handoff: &Path, given_up: impl Fn() -> bool) -> Result<Held> {
        match self {
            Self::Documents => {
                let lock = lock_documents_unless(handoff, given_up)?;
                if !lock.is_held() {
                    bail!(
                        "cannot take the documents lock {}: the file does not exist and cannot be \
                         created (is .handoff/ a writable directory?)",
                        lock_file_path(handoff).display()
                    );
                }
                Ok(Held::Documents(lock))
            }
            Self::ReviewBoard => {
                BoardLock::acquire_unless(handoff, given_up).map(Held::ReviewBoard)
            }
        }
    }

    fn path(self, handoff: &Path) -> PathBuf {
        match self {
            Self::Documents => lock_file_path(handoff),
            Self::ReviewBoard => review_lock::lock_path(handoff),
        }
    }
}

enum Held {
    Documents(DocsLock),
    ReviewBoard(BoardLock),
}

impl Held {
    /// The lock file is still the one that was locked.
    fn is_current(&self) -> bool {
        match self {
            Self::Documents(lock) => lock.is_current(),
            Self::ReviewBoard(lock) => lock.is_current(),
        }
    }
}

const EXIT_OK: i32 = 0;
/// The lock was never held, could not be announced or watched, or its file was
/// replaced while it was held.
const EXIT_FAILED: i32 = 1;
/// The lock was held and then taken back: the caller no longer has it.
const EXIT_MAX_HOLD: i32 = 3;

fn usage(target: Target) -> String {
    let group = target.group();
    let lock = target.lock_name();
    let default_ms = target.default_max_hold_ms();
    let (longest_wait, replaced, warning) = match target {
        Target::Documents => (
            "HANDOFF_DOCS_LOCK_TIMEOUT_MS (default 20000)",
            "handoff-mcp processes
         stayed excluded, but what the caller wrote was not protected from
         other programs that lock the file",
            "that writes documents (including task updates that change a status or
requirement links). It would wait for your own lock. This is not supported.",
        ),
        Target::ReviewBoard => (
            "5 seconds",
            "what the caller wrote
         was not protected",
            "that writes the review board (including task updates that move a task into or
out of `review`). It would wait for your own lock and then fail. Read the board
after taking the lock, not before: another process may have changed it.",
        ),
    };
    format!(
        "Usage: handoff-mcp {group} lock --hold [--max-hold-ms N] [--project-dir PATH]

Holds .handoff/{lock} for a program that cannot lock files itself. Once the
lock is held, prints one line to stdout:

    {{\"locked\":true,\"path\":\"<.handoff/{lock}>\"}}

and keeps it until stdin is closed (data written to stdin is ignored), which
also happens when the calling process is killed. stdin must be a pipe that the
caller keeps open: with /dev/null or a closed stdin, a free lock is announced
and released at once with exit 0. Closing stdin while this command still waits
for the lock ends the wait.

OPTIONS:
    --hold                 Required
    --max-hold-ms N        Longest time to hold the lock, from taking it, in
                           milliseconds (default {default_ms}; a positive integer)
    --project-dir PATH     Project directory (default: CLAUDE_PROJECT_DIR if
                           set, else the current directory). A blank or
                           unexpanded (${{...}}) PATH is refused

EXIT CODES:
    0    stdin was closed and the lock was released
    1    never held, or could not be announced or watched: another process held
         it for longer than {longest_wait},
         stdin was closed while waiting, no .handoff/, the lock file cannot be
         created, or a wrong command line. Also when the lock file was removed
         or replaced while held (noticed on Unix only): {replaced}
    3    --max-hold-ms passed with stdin still open: the lock was released, so
         whatever the caller wrote after that was not protected

WARNING: while holding the lock, do not call any handoff-mcp command or MCP tool
{warning}"
    )
}

struct Options {
    project_dir: Option<String>,
    max_hold: Duration,
}

enum Invocation {
    Help,
    Hold(Options),
}

fn parse(target: Target, args: &[String]) -> Result<Invocation> {
    let mut hold = false;
    let mut project_dir = None;
    let mut max_hold_ms = target.default_max_hold_ms();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(Invocation::Help);
        }
        if arg == "--hold" {
            hold = true;
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (arg.as_str(), None),
        };
        if !matches!(flag, "--max-hold-ms" | "--project-dir") {
            bail!("unknown argument: {arg}");
        }
        let value = inline
            .or_else(|| args.next().map(String::as_str))
            .filter(|value| !value.starts_with("--"))
            .ok_or_else(|| anyhow!("{flag} requires a value"))?;
        if flag == "--project-dir" {
            // The shared resolution reads such a value as "not given", which
            // here would lock whatever project the process happens to be in.
            if value.trim().is_empty() || value.starts_with("${") {
                bail!("--project-dir needs a path, got '{value}' (is a variable unset?)");
            }
            project_dir = Some(value.to_string());
        } else {
            max_hold_ms = value.parse().ok().filter(|ms| *ms > 0).ok_or_else(|| {
                anyhow!("--max-hold-ms must be a positive number of milliseconds, got '{value}'")
            })?;
        }
    }
    if !hold {
        bail!("{} lock does nothing without --hold", target.group());
    }
    Ok(Invocation::Hold(Options {
        project_dir,
        max_hold: Duration::from_millis(max_hold_ms),
    }))
}

/// Writes to standard error without panicking when the caller has gone; the
/// exit code still carries the outcome, and nobody is left to tell.
fn report(message: &str) {
    let _ = writeln!(io::stderr(), "{message}");
}

/// Entry point for `<group> lock`, given the arguments after it. Returns the exit
/// code.
pub(super) fn run(target: Target, args: &[String]) -> i32 {
    let options = match parse(target, args) {
        Ok(Invocation::Hold(options)) => options,
        Ok(Invocation::Help) => {
            crate::outln!("{}", usage(target));
            return EXIT_OK;
        }
        Err(e) => {
            report(&format!("Error: {e:#}\n\n{}", usage(target)));
            return EXIT_FAILED;
        }
    };
    match hold(target, &options) {
        Ok(code) => code,
        Err(e) => {
            report(&format!("Error: {e:#}"));
            EXIT_FAILED
        }
    }
}

fn hold(target: Target, options: &Options) -> Result<i32> {
    let project_dir =
        handlers::resolve_project_dir(&json!({ "project_dir": options.project_dir }))?;
    let handoff = crate::storage::ensure_handoff_exists(&project_dir)?;
    let path = target.path(&handoff);
    // Watched from before the wait, so that a caller that gives up or is killed
    // while another process holds the lock leaves nobody queued for it.
    let stdin = watch_stdin();
    let lock = target.acquire(&handoff, || stdin.closed.load(Ordering::SeqCst))?;
    let line = json!({ "locked": true, "path": path.to_string_lossy() }).to_string();

    // Both printing and waiting for stdin can block, so they run beside the
    // timer, which starts now that the lock is held.
    let (done, outcome) = mpsc::channel();
    thread::spawn(move || {
        // The receiver is gone only once the process is about to exit.
        let _ = done.send(announce_and_wait_for_close(&line, &stdin.end));
    });
    let outcome = outcome.recv_timeout(options.max_hold);
    let replaced = !lock.is_current();
    drop(lock);

    match outcome {
        Ok(closed) => {
            closed?;
            if replaced {
                bail!(
                    "the lock file {} was removed or replaced while it was held: \
                     what was written in the meantime was not protected from programs that \
                     lock only that file (older handoff-mcp versions among them)",
                    path.display()
                );
            }
            Ok(EXIT_OK)
        }
        Err(RecvTimeoutError::Timeout) => {
            report(&format!(
                "Error: stdin was still open after the maximum hold time of {} ms: the \
                 lock {} has been released and is no longer yours",
                options.max_hold.as_millis(),
                path.display()
            ));
            Ok(EXIT_MAX_HOLD)
        }
        Err(RecvTimeoutError::Disconnected) => bail!("the thread watching stdin stopped"),
    }
}

/// Standard input as the thread reading it reports it.
struct StdinWatch {
    /// Set once there is nothing more to read.
    closed: Arc<AtomicBool>,
    /// How reading ended.
    end: Receiver<Result<()>>,
}

/// Reads standard input to its end, discarding what it carries.
fn watch_stdin() -> StdinWatch {
    let closed = Arc::new(AtomicBool::new(false));
    let (ended, end) = mpsc::channel();
    let flag = Arc::clone(&closed);
    thread::spawn(move || {
        let read = io::copy(&mut io::stdin().lock(), &mut io::sink())
            .map(|_| ())
            .context("could not read stdin");
        flag.store(true, Ordering::SeqCst);
        // The receiver is gone only once the process is about to exit.
        let _ = ended.send(read);
    });
    StdinWatch { closed, end }
}

/// Prints the "locked" line and returns once standard input is closed.
fn announce_and_wait_for_close(line: &str, stdin_end: &Receiver<Result<()>>) -> Result<()> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{line}")
        .and_then(|()| stdout.flush())
        .context("could not print the locked line")?;
    drop(stdout);
    stdin_end
        .recv()
        .context("the thread reading stdin stopped")?
}
