//! `handoff-mcp doc lock --hold`: holds `.handoff/docs.lock` on behalf of a
//! process that cannot take an OS advisory lock itself (Node.js has no
//! `flock`).
//!
//! The caller owns this process's standard input and keeps the lock for as long
//! as it keeps that pipe open; the pipe also closes when the caller is killed.
//! Standard output carries the one "locked" line and nothing else, so errors go
//! to standard error.
//!
//! CLI only: an MCP server holding the lock for its client would make that
//! client's next write wait for it.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::json;

use crate::mcp::handlers;
use crate::storage::docs::{lock_documents_unless, lock_file_path};

pub(super) const ACTION: &str = "lock";

pub(super) const HELP_SUMMARY: &str = "Hold .handoff/docs.lock until stdin closes, for programs \
     without flock (--hold, --max-hold-ms N). While holding it, do not call commands that write \
     documents";

/// Below the 20 s other callers wait for the lock, so a caller that forgets to
/// let go does not make them fail.
const DEFAULT_MAX_HOLD_MS: u64 = 15_000;

const EXIT_OK: i32 = 0;
/// The lock was never held, could not be announced or watched, or its file was
/// replaced while it was held.
const EXIT_FAILED: i32 = 1;
/// The lock was held and then taken back: the caller no longer has it.
const EXIT_MAX_HOLD: i32 = 3;

fn usage() -> String {
    format!(
        "Usage: handoff-mcp doc lock --hold [--max-hold-ms N] [--project-dir PATH]

Holds .handoff/docs.lock for a program that cannot lock files itself. Once the
lock is held, prints one line to stdout:

    {{\"locked\":true,\"path\":\"<.handoff/docs.lock>\"}}

and keeps it until stdin is closed (data written to stdin is ignored), which
also happens when the calling process is killed. stdin must be a pipe that the
caller keeps open: with /dev/null or a closed stdin, a free lock is announced
and released at once with exit 0. Closing stdin while this command still waits
for the lock ends the wait.

OPTIONS:
    --hold                 Required
    --max-hold-ms N        Longest time to hold the lock, from taking it, in
                           milliseconds (default {DEFAULT_MAX_HOLD_MS}; a positive integer)
    --project-dir PATH     Project directory (default: CLAUDE_PROJECT_DIR if
                           set, else the current directory). A blank or
                           unexpanded (${{...}}) PATH is refused

EXIT CODES:
    0    stdin was closed and the lock was released
    1    never held, or could not be announced or watched: another process held
         it for longer than HANDOFF_DOCS_LOCK_TIMEOUT_MS (default 20000),
         stdin was closed while waiting, no .handoff/, the lock file cannot be
         created, or a wrong command line. Also when the lock file was removed
         or replaced while held (noticed on Unix only): handoff-mcp processes
         stayed excluded, but what the caller wrote was not protected from
         other programs that lock the file
    3    --max-hold-ms passed with stdin still open: the lock was released, so
         whatever the caller wrote after that was not protected

WARNING: while holding the lock, do not call any handoff-mcp command or MCP tool
that writes documents (including task updates that change a status or
requirement links). It would wait for your own lock. This is not supported."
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

fn parse(args: &[String]) -> Result<Invocation> {
    let mut hold = false;
    let mut project_dir = None;
    let mut max_hold_ms = DEFAULT_MAX_HOLD_MS;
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
        bail!("doc lock does nothing without --hold");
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

/// Entry point for `doc lock`, given the arguments after it. Returns the exit
/// code.
pub(super) fn run(args: &[String]) -> i32 {
    let options = match parse(args) {
        Ok(Invocation::Hold(options)) => options,
        Ok(Invocation::Help) => {
            println!("{}", usage());
            return EXIT_OK;
        }
        Err(e) => {
            report(&format!("Error: {e:#}\n\n{}", usage()));
            return EXIT_FAILED;
        }
    };
    match hold(&options) {
        Ok(code) => code,
        Err(e) => {
            report(&format!("Error: {e:#}"));
            EXIT_FAILED
        }
    }
}

fn hold(options: &Options) -> Result<i32> {
    let project_dir =
        handlers::resolve_project_dir(&json!({ "project_dir": options.project_dir }))?;
    let handoff = crate::storage::ensure_handoff_exists(&project_dir)?;
    let path = lock_file_path(&handoff);
    // Watched from before the wait, so that a caller that gives up or is killed
    // while another process holds the lock leaves nobody queued for it.
    let stdin = watch_stdin();
    let lock = lock_documents_unless(&handoff, || stdin.closed.load(Ordering::SeqCst))?;
    if !lock.is_held() {
        bail!(
            "cannot take the documents lock {}: the file does not exist and cannot be created \
             (is .handoff/ a writable directory?)",
            path.display()
        );
    }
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
                    "the documents lock file {} was removed or replaced while it was held: \
                     what was written in the meantime was not protected from programs that \
                     lock only that file (older handoff-mcp versions among them)",
                    path.display()
                );
            }
            Ok(EXIT_OK)
        }
        Err(RecvTimeoutError::Timeout) => {
            report(&format!(
                "Error: stdin was still open after the maximum hold time of {} ms: the documents \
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
