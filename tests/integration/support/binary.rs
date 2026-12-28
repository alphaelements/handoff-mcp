//! The one way a test starts the `handoff-mcp` binary, or a program that
//! starts it.
//!
//! The server names itself after the coding session that launched it, so a
//! developer running the tests from such a session would hand its id to every
//! server under test. A test that needs an id sets one on the returned command.

use std::ffi::OsStr;
use std::process::Command;

/// The variables the server takes its `agent_id` from.
pub const SESSION_ID_ENV: [&str; 2] = ["CLAUDE_CODE_SESSION_ID", "CLAUDE_SESSION_ID"];

/// `program` without the developer's session ids.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    for name in SESSION_ID_ENV {
        command.env_remove(name);
    }
    command
}

/// The binary built for these tests.
pub fn handoff_mcp() -> Command {
    command(env!("CARGO_BIN_EXE_handoff-mcp"))
}
