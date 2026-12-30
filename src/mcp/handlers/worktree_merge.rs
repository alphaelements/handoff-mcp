//! `handoff_worktree_merge` (SPEC-RMAP-017): merge the branch of a worktree
//! into the branch of the primary worktree.

use anyhow::{bail, Context, Result};
use serde_json::Value;

use super::HandlerContext;
use crate::worktree::{self, Request};

fn text(arguments: &Value, name: &str) -> Result<String> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .map(str::to_string)
        .with_context(|| format!("'{name}' is required and must be a branch name"))
}

fn flag(arguments: &Value, name: &str, default: bool) -> Result<bool> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(other) => bail!("'{name}' must be true or false, got {other}"),
    }
}

pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let request = Request {
        branch: text(arguments, "branch")?,
        into: text(arguments, "into")?,
        commit: arguments
            .get("commit")
            .and_then(Value::as_str)
            .map(str::to_string),
        allow_default_branch: flag(arguments, "allow_default_branch", false)?,
        dry_run: flag(arguments, "dry_run", false)?,
        cleanup: flag(arguments, "cleanup", true)?,
    };
    let report = worktree::merge(&ctx.project_dir, &ctx.handoff_dir, &request)?;
    serde_json::to_string_pretty(&report).context("Failed to format the merge report")
}
