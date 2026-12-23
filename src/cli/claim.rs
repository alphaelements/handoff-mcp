//! The claim owner's identity on the command line: `task claim` / `release` /
//! `reclaim` (FR-V0512-016) and `task update`.
//!
//! Every CLI call is its own process, so the identity that owns a claim cannot
//! be the process's, as it is over MCP: the caller names it with `--agent-id`.
//! The flag exists on the command line only. It becomes the handler context's
//! identity and never a tool argument, so an MCP caller cannot choose one.

use serde_json::Value;

use crate::storage::tasks::UNKNOWN_IDENTITY;

const CLAIM: &str = "handoff_claim_task";
const RELEASE: &str = "handoff_release_task";
const RECLAIM: &str = "handoff_reclaim_task";
const UPDATE: &str = "handoff_update_task";

/// Whether the tool takes `--agent-id` on the command line.
pub(super) fn takes_identity(tool_name: &str) -> bool {
    matches!(tool_name, CLAIM | RELEASE | RECLAIM | UPDATE)
}

/// Takes `--agent-id` out of a claim or task update operation's arguments and
/// returns it. `None` for every other tool, whose arguments are left alone.
///
/// `claim` and `release` need an identity: an unowned claim could not be
/// released again. `reclaim` ignores ownership, so it may go without one, and
/// so may `update`, where it renews the owner's lease and flags an edit of
/// someone else's claim.
pub(super) fn take_identity(
    tool_name: &str,
    arguments: &mut Value,
) -> anyhow::Result<Option<String>> {
    if !takes_identity(tool_name) {
        return Ok(None);
    }
    let Some(flags) = arguments.as_object_mut() else {
        return Ok(None);
    };
    match flags.remove("agent_id") {
        None if matches!(tool_name, RECLAIM | UPDATE) => Ok(None),
        None => anyhow::bail!(
            "--agent-id <id> is required: it names the owner of the claim, and only the same \
             id can release it"
        ),
        Some(Value::String(id)) if !id.trim().is_empty() => {
            let id = id.trim();
            if id == UNKNOWN_IDENTITY {
                anyhow::bail!(
                    "--agent-id {UNKNOWN_IDENTITY:?} is reserved for a caller with no identity; \
                     choose another id"
                );
            }
            Ok(Some(id.to_string()))
        }
        Some(_) => anyhow::bail!("--agent-id needs a non-blank value"),
    }
}
