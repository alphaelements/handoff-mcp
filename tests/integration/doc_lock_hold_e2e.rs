//! Real-binary E2E for `handoff-mcp doc lock --hold`, which holds
//! `.handoff/docs.lock` for a process that cannot take an OS advisory lock
//! itself, until that process closes the command's standard input.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

/// Longer than anything a loaded machine should need; only a hang reaches it.
const PATIENCE: Duration = Duration::from_secs(60);
/// A limit no test reaches unless it means to.
const LONG_HOLD: &str = "120000";

fn lock_file(sandbox: &Sandbox) -> PathBuf {
    sandbox.handoff().join("docs.lock")
}

fn open_lock_file(sandbox: &Sandbox) -> std::fs::File {
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_file(sandbox))
        .unwrap()
}

/// Takes the lock in this process, the way another handoff-mcp process would.
fn take_lock(sandbox: &Sandbox) -> std::fs::File {
    let file = open_lock_file(sandbox);
    fs2::FileExt::lock_exclusive(&file).unwrap();
    file
}

fn is_locked(sandbox: &Sandbox) -> bool {
    fs2::FileExt::try_lock_exclusive(&open_lock_file(sandbox)).is_err()
}

fn lines_of(stream: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    lines
}

struct Ended {
    code: i32,
    /// Standard output not yet taken by `locked_line`.
    stdout: Vec<String>,
    stderr: String,
}

/// A running `doc lock` command with all three streams piped.
struct Holder {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Receiver<String>,
}

impl Holder {
    fn spawn(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to start handoff-mcp");
        let stdin = child.stdin.take();
        let stdout = lines_of(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn start(sandbox: &Sandbox, extra: &[&str]) -> Self {
        let mut command = sandbox.command();
        command.args(["doc", "lock", "--hold"]).args(extra);
        Self::spawn(command)
    }

    fn locked_line(&self) -> Value {
        let line = self
            .stdout
            .recv_timeout(PATIENCE)
            .expect("no locked line on stdout");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"))
    }

    fn is_running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// Waits for the process to end by itself.
    fn end(mut self) -> Ended {
        let start = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(start.elapsed() < PATIENCE, "the command did not exit");
            std::thread::sleep(Duration::from_millis(5));
        };
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .expect("stderr")
            .read_to_string(&mut stderr)
            .unwrap();
        Ended {
            code: status.code().unwrap_or(-1),
            stdout: self.stdout.iter().collect(),
            stderr,
        }
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_free_lock_is_announced_once_and_makes_a_document_write_wait() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let mut holder = Holder::start(&sandbox, &["--max-hold-ms", LONG_HOLD]);

    let line = holder.locked_line();
    assert_eq!(
        line,
        json!({ "locked": true, "path": lock_file(&sandbox).to_str().unwrap() })
    );
    assert!(is_locked(&sandbox), "announced before the lock was taken");

    let ended = std::thread::scope(|s| {
        let save = s.spawn(|| {
            server.ok(
                "handoff_doc_save",
                json!({ "slug": "n", "title": "N", "body": "# n\n" }),
            )
        });
        std::thread::sleep(Duration::from_millis(500));
        let finished_while_locked = save.is_finished();
        holder.close_stdin();
        let ended = holder.end();
        save.join().unwrap();
        assert!(!finished_while_locked, "the write ignored the lock");
        ended
    });

    assert_eq!(ended.code, 0, "{}", ended.stderr);
    assert_eq!(ended.stdout, Vec::<String>::new(), "a second line");
    assert_eq!(ended.stderr, "");
}

#[test]
fn data_on_stdin_is_not_a_close_and_closing_it_releases_the_lock() {
    let sandbox = Sandbox::initialized("");
    let mut holder = Holder::start(&sandbox, &["--max-hold-ms", LONG_HOLD]);
    holder.locked_line();

    let stdin = holder.stdin.as_mut().expect("stdin");
    stdin.write_all(b"still here\n\n\0more").unwrap();
    stdin.flush().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(holder.is_running(), "data was taken for a close");
    assert!(is_locked(&sandbox));

    holder.close_stdin();
    let ended = holder.end();

    assert_eq!(ended.code, 0, "{}", ended.stderr);
    assert!(!is_locked(&sandbox));
}

/// Set only in the intermediate parent that
/// `killing_the_parent_releases_the_lock_and_leaves_no_process` starts.
const PARENT_PROJECT_VAR: &str = "HANDOFF_TEST_LOCK_PARENT_PROJECT";

/// Not a test on its own: the process that owns the command's standard input
/// until it is killed. The command writes to the pipe this process was given.
#[test]
fn intermediate_parent_of_a_lock_holder() {
    let Ok(project) = std::env::var(PARENT_PROJECT_VAR) else {
        return;
    };
    let mut holder = Command::new(env!("CARGO_BIN_EXE_handoff-mcp"))
        .args(["doc", "lock", "--hold", "--max-hold-ms", LONG_HOLD])
        .args(["--project-dir", &project])
        .stdin(Stdio::piped())
        .spawn()
        .expect("failed to start handoff-mcp");
    // Ends by itself should the test that should kill it die first: `wait`
    // closes the holder's standard input.
    std::thread::sleep(PATIENCE * 2);
    holder.wait().expect("wait for the holder");
}

#[test]
fn killing_the_parent_releases_the_lock_and_leaves_no_process() {
    let sandbox = Sandbox::initialized("");
    let mut parent = Command::new(std::env::current_exe().unwrap())
        .args([
            "doc_lock_hold_e2e::intermediate_parent_of_a_lock_holder",
            "--exact",
            "--nocapture",
        ])
        .env(PARENT_PROJECT_VAR, &sandbox.project)
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("failed to start the intermediate parent");
    let output = lines_of(parent.stdout.take().expect("stdout"));
    loop {
        let line = output.recv_timeout(PATIENCE).expect("no locked line");
        if line.contains("\"locked\":true") {
            break;
        }
    }
    assert!(is_locked(&sandbox));

    parent.kill().expect("kill the parent");
    parent.wait().unwrap();

    // The holder shares this pipe, so it ends only once the holder is gone too.
    loop {
        match output.recv_timeout(PATIENCE) {
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("the holder outlived its parent"),
        }
    }
    assert!(!is_locked(&sandbox));
}

#[test]
fn a_held_lock_makes_it_give_up_after_the_timeout() {
    let sandbox = Sandbox::initialized("");
    let other = take_lock(&sandbox);
    let mut command = sandbox.command();
    command
        .args(["doc", "lock", "--hold"])
        .env("HANDOFF_DOCS_LOCK_TIMEOUT_MS", "200");

    let ended = Holder::spawn(command).end();
    drop(other);

    assert_eq!(ended.code, 1, "{}", ended.stderr);
    assert_eq!(ended.stdout, Vec::<String>::new());
    for part in ["timed out", lock_file(&sandbox).to_str().unwrap()] {
        assert!(
            ended.stderr.contains(part),
            "lacks {part:?}: {}",
            ended.stderr
        );
    }
}

#[test]
fn an_open_stdin_past_the_limit_loses_the_lock_with_exit_3() {
    let sandbox = Sandbox::initialized("");
    let holder = Holder::start(&sandbox, &["--max-hold-ms=300"]);
    holder.locked_line();

    let ended = holder.end();

    assert_eq!(ended.code, 3, "{}", ended.stderr);
    assert!(ended.stderr.contains("300 ms"), "{}", ended.stderr);
    assert!(ended.stderr.contains("released"), "{}", ended.stderr);
    assert_eq!(ended.stdout, Vec::<String>::new());
    assert!(!is_locked(&sandbox));
}

#[test]
fn the_default_limit_is_15_seconds() {
    let sandbox = Sandbox::initialized("");
    let start = Instant::now();
    let holder = Holder::start(&sandbox, &[]);
    holder.locked_line();

    let ended = holder.end();

    assert!(
        start.elapsed() >= Duration::from_secs(15),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(ended.code, 3, "{}", ended.stderr);
    assert!(ended.stderr.contains("15000 ms"), "{}", ended.stderr);
}

#[test]
fn the_limit_counts_from_taking_the_lock_not_from_the_start() {
    let sandbox = Sandbox::initialized("");
    let other = take_lock(&sandbox);
    let mut holder = Holder::start(&sandbox, &["--max-hold-ms", "3000"]);
    std::thread::sleep(Duration::from_millis(3500));
    drop(other);

    holder.locked_line();
    holder.close_stdin();
    let ended = holder.end();

    assert_eq!(ended.code, 0, "{}", ended.stderr);
}

#[test]
fn a_locked_line_that_cannot_be_printed_releases_the_lock() {
    let sandbox = Sandbox::initialized("");
    let other = take_lock(&sandbox);
    let mut child = sandbox
        .command()
        .args(["doc", "lock", "--hold", "--max-hold-ms", LONG_HOLD])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Nobody reads the output by the time the command can take the lock.
    drop(child.stdout.take());
    drop(other);
    let stdin = child.stdin.take();

    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < PATIENCE, "it kept holding the lock");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("locked line"), "{stderr}");
    assert!(!is_locked(&sandbox));
}

fn assert_refused(sandbox: &Sandbox, args: &[&str], parts: &[&str]) {
    let mut command = sandbox.command();
    command.args(args);
    let ended = Holder::spawn(command).end();
    assert_eq!(ended.code, 1, "{args:?}: {}", ended.stderr);
    assert_eq!(ended.stdout, Vec::<String>::new(), "{args:?}");
    for part in parts {
        assert!(
            ended.stderr.contains(part),
            "{args:?} lacks {part:?}: {}",
            ended.stderr
        );
    }
}

#[test]
fn a_project_without_handoff_is_refused() {
    let sandbox = Sandbox::empty();
    assert_refused(&sandbox, &["doc", "lock", "--hold"], &[".handoff"]);
    assert!(!sandbox.handoff().exists());
}

#[test]
fn a_lock_file_that_cannot_be_opened_is_refused() {
    let sandbox = Sandbox::initialized("");
    let _ = std::fs::remove_file(lock_file(&sandbox));
    std::fs::create_dir(lock_file(&sandbox)).unwrap();

    assert_refused(&sandbox, &["doc", "lock", "--hold"], &["docs.lock"]);
}

/// Writes elsewhere go on unlocked here; this command must not report that as
/// a held lock.
#[cfg(unix)]
#[test]
fn a_read_only_handoff_without_a_lock_file_is_refused() {
    use std::os::unix::fs::PermissionsExt;

    let sandbox = Sandbox::initialized("");
    let _ = std::fs::remove_file(lock_file(&sandbox));
    let writable = std::fs::metadata(sandbox.handoff()).unwrap().permissions();
    std::fs::set_permissions(sandbox.handoff(), std::fs::Permissions::from_mode(0o555)).unwrap();

    let mut command = sandbox.command();
    command.args(["doc", "lock", "--hold", "--max-hold-ms", "200"]);
    let ended = Holder::spawn(command).end();
    std::fs::set_permissions(sandbox.handoff(), writable).unwrap();

    assert_eq!(ended.code, 1, "{}", ended.stderr);
    assert_eq!(ended.stdout, Vec::<String>::new());
    assert!(ended.stderr.contains("docs.lock"), "{}", ended.stderr);
}

#[test]
fn a_wrong_command_line_is_refused_with_usage_and_takes_no_lock() {
    let sandbox = Sandbox::initialized("");
    let _ = std::fs::remove_file(lock_file(&sandbox));
    let cases: &[(&[&str], &str)] = &[
        (&[], "--hold"),
        (&["--max-hold-ms", "100"], "--hold"),
        (&["--hold", "--max-hold-ms", "0"], "--max-hold-ms"),
        (&["--hold", "--max-hold-ms", "abc"], "abc"),
        (&["--hold", "--max-hold-ms", "-5"], "-5"),
        (&["--hold", "--max-hold-ms", "1.5"], "1.5"),
        (&["--hold", "--max-hold-ms="], "--max-hold-ms"),
        (&["--hold", "--max-hold-ms"], "--max-hold-ms"),
        (&["--hold", "--max-hold", "100"], "--max-hold"),
        (&["--hold=false"], "--hold=false"),
        (&["--hold", "extra"], "extra"),
        (&["--hold", "--project-dir"], "--project-dir"),
        (&["--hold", "--project-dir="], "--project-dir"),
        (&["--hold", "--project-dir", ""], "--project-dir"),
        (&["--hold", "--project-dir", "  "], "--project-dir"),
        (
            &["--hold", "--project-dir", "${workspaceFolder}"],
            "${workspaceFolder}",
        ),
        (
            &["--hold", "--project-dir=${workspaceFolder}"],
            "--project-dir",
        ),
    ];

    for (flags, named) in cases {
        let mut args = vec!["doc", "lock"];
        args.extend_from_slice(flags);
        assert_refused(&sandbox, &args, &["Usage:", named]);
    }
    assert!(!lock_file(&sandbox).exists());
}

#[test]
fn project_dir_names_the_project_to_lock() {
    let sandbox = Sandbox::initialized("");
    let mut command = sandbox.command();
    command
        .current_dir(sandbox.root.path())
        .args(["doc", "lock", "--hold", "--project-dir"])
        .arg(&sandbox.project);
    let mut holder = Holder::spawn(command);

    let line = holder.locked_line();
    holder.close_stdin();

    assert_eq!(
        line["path"],
        json!(lock_file(&sandbox).to_str().unwrap()),
        "{line}"
    );
    assert_eq!(holder.end().code, 0);
}

/// Without the flag the environment names the project, so the help has to say so.
#[test]
fn the_help_says_where_the_project_comes_from_without_the_flag() {
    let sandbox = Sandbox::initialized("");

    let help = sandbox.cli(&["doc", "lock", "--help"]);

    assert!(
        help.stdout.contains("CLAUDE_PROJECT_DIR"),
        "{}",
        help.stdout
    );
}

#[test]
fn the_help_warns_against_writing_documents_while_holding() {
    let sandbox = Sandbox::initialized("");

    let own = sandbox.cli(&["doc", "lock", "--help"]);
    let group = sandbox.cli(&["doc", "--help"]);

    assert_eq!(own.code, 0, "{}", own.stderr);
    for part in [
        "--hold",
        "--max-hold-ms",
        "15000",
        "not supported",
        "writes documents",
    ] {
        assert!(own.stdout.contains(part), "lacks {part:?}: {}", own.stdout);
    }
    assert_eq!(group.code, 0);
    assert!(group.stdout.contains("lock"), "{}", group.stdout);
    assert!(
        group
            .stdout
            .contains("not call commands that write documents"),
        "{}",
        group.stdout
    );
}

/// The MCP server has no tool for it: a server holding the lock would make its
/// own client's next write wait.
#[test]
fn no_mcp_tool_holds_the_lock() {
    let sandbox = Sandbox::initialized("");
    let mut server: Server = sandbox.server();

    let tools = server.request("tools/list", json!({}));

    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"handoff_doc_save"));
    assert!(!names.iter().any(|name| name.contains("lock")), "{names:?}");
}

#[test]
fn killing_the_holder_releases_the_lock() {
    let sandbox = Sandbox::initialized("");
    let mut holder = Holder::start(&sandbox, &["--max-hold-ms", LONG_HOLD]);
    holder.locked_line();

    holder.child.kill().unwrap();
    holder.child.wait().unwrap();

    assert!(!is_locked(&sandbox));
}

/// Blocks until `holder` has the lock file open, so that replacing the file
/// afterwards leaves it waiting for the old one. Where the open files of
/// another process cannot be listed, waits long enough for it to have opened.
#[cfg(unix)]
fn wait_until_open(holder: &Holder, path: &std::path::Path) {
    let fds = PathBuf::from(format!("/proc/{}/fd", holder.child.id()));
    if !fds.is_dir() {
        std::thread::sleep(Duration::from_secs(1));
        return;
    }
    let start = Instant::now();
    loop {
        let open = std::fs::read_dir(&fds)
            .into_iter()
            .flatten()
            .flatten()
            .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|target| target == path));
        if open {
            return;
        }
        assert!(start.elapsed() < PATIENCE, "the lock file was never opened");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A second `doc lock` that waits as long as the test does.
#[cfg(unix)]
fn waiting_holder(sandbox: &Sandbox) -> Holder {
    let mut command = sandbox.command();
    command
        .args(["doc", "lock", "--hold", "--max-hold-ms", LONG_HOLD])
        .env("HANDOFF_DOCS_LOCK_TIMEOUT_MS", LONG_HOLD);
    Holder::spawn(command)
}

#[cfg(unix)]
#[test]
fn nobody_else_gets_the_lock_while_the_holder_of_a_replaced_file_lives() {
    for recreate in [true, false] {
        let sandbox = Sandbox::initialized("");
        let mut first = Holder::start(&sandbox, &["--max-hold-ms", LONG_HOLD]);
        first.locked_line();
        std::fs::remove_file(lock_file(&sandbox)).unwrap();
        if recreate {
            drop(open_lock_file(&sandbox));
        }

        let mut second = waiting_holder(&sandbox);
        let early = second.stdout.recv_timeout(Duration::from_millis(500));
        assert!(
            early.is_err(),
            "both report the lock (recreate: {recreate}): {early:?}"
        );
        assert!(second.is_running());

        first.close_stdin();
        let first = first.end();
        assert_eq!(first.code, 1, "{}", first.stderr);
        for part in ["replaced", "not protected", "docs.lock"] {
            assert!(first.stderr.contains(part), "{part}: {}", first.stderr);
        }
        second.locked_line();
        second.close_stdin();
        assert_eq!(second.end().code, 0);
    }
}

#[cfg(unix)]
#[test]
fn waiting_for_another_handoff_process_times_out_and_names_the_lock_file() {
    let sandbox = Sandbox::initialized("");
    let first = Holder::start(&sandbox, &["--max-hold-ms", LONG_HOLD]);
    first.locked_line();
    let mut command = sandbox.command();
    command
        .args(["doc", "lock", "--hold"])
        .env("HANDOFF_DOCS_LOCK_TIMEOUT_MS", "100");

    let second = Holder::spawn(command).end();

    assert_eq!(second.code, 1, "{}", second.stderr);
    assert_eq!(second.stdout, Vec::<String>::new());
    assert!(second.stderr.contains("timed out"), "{}", second.stderr);
    assert!(second.stderr.contains("docs.lock"), "{}", second.stderr);
}

#[cfg(unix)]
#[test]
fn closing_stdin_ends_a_wait_for_another_handoff_process() {
    let sandbox = Sandbox::initialized("");
    let mut first = Holder::start(&sandbox, &["--max-hold-ms", LONG_HOLD]);
    first.locked_line();
    let mut second = waiting_holder(&sandbox);

    second.close_stdin();
    let ended = second.end();

    assert_eq!(ended.code, 1, "{}", ended.stderr);
    assert!(ended.stderr.contains("stdin"), "{}", ended.stderr);
    assert!(first.is_running());
}

#[cfg(unix)]
#[test]
fn a_holder_whose_lock_file_was_removed_does_not_report_success() {
    let sandbox = Sandbox::initialized("");
    let mut holder = Holder::start(&sandbox, &["--max-hold-ms", LONG_HOLD]);
    holder.locked_line();
    std::fs::remove_file(lock_file(&sandbox)).unwrap();

    holder.close_stdin();
    let ended = holder.end();

    assert_eq!(ended.code, 1, "{}", ended.stderr);
    assert!(ended.stderr.contains("replaced"), "{}", ended.stderr);
}

#[cfg(unix)]
#[test]
fn a_waiter_on_a_replaced_lock_file_waits_for_the_new_one() {
    let sandbox = Sandbox::initialized("");
    let old = take_lock(&sandbox);
    let mut command = sandbox.command();
    command
        .args(["doc", "lock", "--hold", "--max-hold-ms", LONG_HOLD])
        .env("HANDOFF_DOCS_LOCK_TIMEOUT_MS", LONG_HOLD);
    let mut waiter = Holder::spawn(command);
    wait_until_open(&waiter, &lock_file(&sandbox));

    std::fs::remove_file(lock_file(&sandbox)).unwrap();
    let new = take_lock(&sandbox);
    drop(old);
    let early = waiter.stdout.recv_timeout(Duration::from_millis(500));
    assert!(
        early.is_err(),
        "announced while another holds the lock: {early:?}"
    );

    drop(new);
    waiter.locked_line();
    assert!(is_locked(&sandbox));
    waiter.close_stdin();
    assert_eq!(waiter.end().code, 0);
}

#[test]
fn closing_stdin_while_waiting_gives_up_at_once() {
    let sandbox = Sandbox::initialized("");
    let other = take_lock(&sandbox);
    let mut command = sandbox.command();
    command
        .args(["doc", "lock", "--hold"])
        // Far past the test's patience: only the closed stdin can end it.
        .env("HANDOFF_DOCS_LOCK_TIMEOUT_MS", "600000");
    let mut waiter = Holder::spawn(command);

    waiter.close_stdin();
    let ended = waiter.end();
    drop(other);

    assert_eq!(ended.code, 1, "{}", ended.stderr);
    assert_eq!(ended.stdout, Vec::<String>::new());
    assert!(ended.stderr.contains("stdin"), "{}", ended.stderr);
    assert!(ended.stderr.contains("docs.lock"), "{}", ended.stderr);
}

/// A caller has to keep a pipe open: there is nothing to wait for otherwise.
#[test]
fn a_free_lock_with_no_stdin_is_announced_and_released_at_once() {
    let sandbox = Sandbox::initialized("");

    let out = sandbox.cli(&["doc", "lock", "--hold"]);

    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.json()["locked"], true);
}
