use std::io::{self, BufRead, Write};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use handoff_mcp::context::doc_index::{set_query_limits, QueryLimits};
use handoff_mcp::mcp::protocol::process_line;

/// Maximum time a single JSON-RPC request may take before the server gives
/// up waiting and returns a fail-safe error response. Processing continues
/// on the worker thread in the background; the timeout only bounds how long
/// the main loop blocks waiting for a reply. Override for tests via
/// `HANDOFF_MCP_REQUEST_TIMEOUT_SECS` (parsed once at startup; falls back to
/// the 30s default on missing/invalid values).
const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 30;

/// Time limits of `handoff_doc_query`. Hooks run it on every prompt, so it has
/// to stay well below both the request timeout above and what a user is willing
/// to wait. Override for tests via `HANDOFF_MCP_INDEX_BUDGET_MS` and
/// `HANDOFF_MCP_QUERY_BUDGET_MS`.
fn query_limits() -> QueryLimits {
    let millis = |name: &str, default: u64| {
        let ms = std::env::var(name).ok().and_then(|v| v.parse().ok());
        Duration::from_millis(ms.unwrap_or(default))
    };
    QueryLimits {
        index: millis("HANDOFF_MCP_INDEX_BUDGET_MS", 2_000),
        total: millis("HANDOFF_MCP_QUERY_BUDGET_MS", 4_000),
    }
}

/// Tools that run the user's git hooks, which may take minutes. Giving up on
/// one would report a failure for work that then succeeds in the background.
const PATIENT_TOOLS: &[&str] = &["handoff_worktree_merge"];
const PATIENT_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// How long to wait for the answer to the request `line`.
fn timeout_for(line: &str, default: Duration) -> Duration {
    // Most requests are told apart without parsing them.
    if !PATIENT_TOOLS.iter().any(|tool| line.contains(tool)) {
        return default;
    }
    let request: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
    let patient = request["method"] == "tools/call"
        && PATIENT_TOOLS
            .iter()
            .any(|tool| request["params"]["name"] == *tool);
    if patient {
        default.max(PATIENT_TIMEOUT)
    } else {
        default
    }
}

fn request_timeout() -> Duration {
    let secs = std::env::var("HANDOFF_MCP_REQUEST_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_REQUEST_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

/// Stack of the thread that runs the program: what Linux and macOS give the
/// main thread. Windows gives it 1 MB, which unoptimized builds exceed.
const MAIN_STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() {
    let program = thread::Builder::new()
        .name("main".to_string())
        .stack_size(MAIN_STACK_BYTES)
        .spawn(run)
        .expect("failed to start the main thread");
    if let Err(panic) = program.join() {
        // Already reported by the panic hook; keep the usual exit code.
        std::panic::resume_unwind(panic);
    }
}

fn run() {
    let args: Vec<String> = std::env::args().collect();

    if args.len() >= 2 {
        match args[1].as_str() {
            "setup" => {
                use handoff_mcp::setup::SetupCommand;
                let result = SetupCommand::parse(&args[2..]).and_then(|command| match command {
                    SetupCommand::Help => {
                        handoff_mcp::outln!("{}", handoff_mcp::setup::SETUP_USAGE);
                        Ok(0)
                    }
                    SetupCommand::Run(opts) => handoff_mcp::setup::run(opts),
                });
                match result {
                    Ok(exit_code) => std::process::exit(exit_code),
                    Err(e) => {
                        handoff_mcp::errln!("Error: {e:#}");
                        std::process::exit(1);
                    }
                }
            }
            "--version" | "-V" => {
                handoff_mcp::outln!("handoff-mcp v{}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                print_help();
                return;
            }
            other => {
                if handoff_mcp::cli::is_cli_command(other) {
                    let cli_args: Vec<String> = args[1..].to_vec();
                    // Handle --help for group
                    if cli_args.len() >= 2 && (cli_args[1] == "--help" || cli_args[1] == "-h") {
                        handoff_mcp::cli::print_group_help(&cli_args[0]);
                        return;
                    }
                    let code = handoff_mcp::cli::run(&cli_args);
                    std::process::exit(code);
                }
                handoff_mcp::errln!("Unknown command: {other}");
                handoff_mcp::errln!("Run `handoff-mcp --help` for usage.");
                std::process::exit(1);
            }
        }
    }

    eprintln!("handoff-mcp v{}", env!("CARGO_PKG_VERSION"));

    // Fix this process's agent identity before the first request so every
    // tool call (including a `save_context` that precedes any
    // `load_context`) sees the same `agent_id` for the whole lifetime.
    handoff_mcp::mcp::router::set_agent_id(handoff_mcp::storage::agents::generate_agent_id());

    set_query_limits(query_limits());

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let default_timeout = request_timeout();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("stdin read error: {e}");
                break;
            }
        };

        // Run this request on a dedicated worker thread so a slow handler
        // can't block the main loop forever: `recv_timeout` below bounds how
        // long we wait for a reply. The next line is only read after this
        // request's worker completes (or times out) — sequential processing
        // order is preserved; this is a fail-safe timeout, not parallelism.
        let timeout = timeout_for(&line, default_timeout);
        let (tx, rx) = mpsc::channel();
        let line_for_worker = line.clone();
        thread::spawn(move || {
            let result = process_line(&line_for_worker);
            let _ = tx.send(result);
        });

        match rx.recv_timeout(timeout) {
            Ok(Some(response)) => {
                if writeln!(stdout, "{response}").is_err() {
                    break;
                }
                if stdout.flush().is_err() {
                    break;
                }
            }
            Ok(None) => {
                // Notification: no response expected.
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                eprintln!("Request timed out after {}s", timeout.as_secs());
                let id = serde_json::from_str::<serde_json::Value>(&line)
                    .ok()
                    .and_then(|req| req.get("id").cloned())
                    .unwrap_or(serde_json::Value::Null);
                let error_response = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32603,
                        "message": format!("Request timed out after {}s", timeout.as_secs())
                    }
                });
                if writeln!(stdout, "{error_response}").is_err() {
                    break;
                }
                if stdout.flush().is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                eprintln!("Worker thread disconnected without a response");
            }
        }
    }
}

fn print_help() {
    handoff_mcp::cli::print_cli_help();
    handoff_mcp::outln!(
        "
SERVER MODE:
    handoff-mcp              Start the MCP server (stdio transport)

{setup}

OPTIONS:
    -h, --help       Print this help message
    -V, --version    Print version",
        setup = handoff_mcp::setup::SETUP_USAGE
    );
}
