//! The one way a test starts the `handoff-mcp` binary, or a program that
//! starts it.
//!
//! The server names itself after the coding session that launched it, so a
//! developer running the tests from such a session would hand its id to every
//! server under test. In the same way `CLAUDE_PROJECT_DIR` would send every call
//! without a `project_dir` to the developer's own project instead of the test's
//! directory. A test that needs one of them sets it on the returned command.

use std::ffi::OsStr;
use std::process::Command;

/// The variables the server takes its `agent_id` from.
pub const SESSION_ID_ENV: [&str; 2] = ["CLAUDE_CODE_SESSION_ID", "CLAUDE_SESSION_ID"];

/// The variable that names the project of a call without a `project_dir`.
pub const PROJECT_DIR_ENV: &str = "CLAUDE_PROJECT_DIR";

/// `program` without the developer's session ids and project.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_remove(PROJECT_DIR_ENV);
    for name in SESSION_ID_ENV {
        command.env_remove(name);
    }
    command
}

/// The binary built for these tests.
pub fn handoff_mcp() -> Command {
    command(env!("CARGO_BIN_EXE_handoff-mcp"))
}
