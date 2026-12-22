//! `task claim` / `release` / `reclaim` (FR-V0512-016).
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

/// Takes `--agent-id` out of a claim operation's arguments and returns it,
/// rejecting flag values the handler would silently replace with a default.
/// `None` for every other tool, whose arguments are left alone.
///
/// `claim` and `release` need an identity: an unowned claim could not be
/// released again. `reclaim` ignores ownership, so it may go without one.
pub(super) fn take_identity(
    tool_name: &str,
    arguments: &mut Value,
) -> anyhow::Result<Option<String>> {
    if !matches!(tool_name, CLAIM | RELEASE | RECLAIM) {
        return Ok(None);
    }
    let Some(flags) = arguments.as_object_mut() else {
        return Ok(None);
    };
    for key in ["task_id", "session_id", "revert_status"] {
        if flags.get(key).is_some_and(|v| !v.is_string()) {
            anyhow::bail!("--{} needs a value", key.replace('_', "-"));
        }
    }
    if let Some(ttl) = flags.get("lease_ttl") {
        if !ttl.is_u64() {
            anyhow::bail!("--lease-ttl needs a whole number of seconds");
        }
    }
    match flags.remove("agent_id") {
        None if tool_name == RECLAIM => Ok(None),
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
