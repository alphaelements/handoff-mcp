//! Which branches count as the default branch, where every merge needs the
//! user's approval of its own.

use std::path::Path;
use std::time::Duration;

use anyhow::Result;

use super::git;

/// Names that are default branches in every repository.
const ALWAYS_DEFAULT: &[&str] = &["main", "master"];

/// How long a remote may take to say which branch is its default. One that
/// takes longer leaves the question open, which counts as `default`.
const REMOTE_ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// Why `branch` counts as a default branch, or `None` when it does not.
pub(super) fn reason(dir: &Path, branch: &str) -> Result<Option<String>> {
    let is_default = format!("{branch} is a default branch");
    if ALWAYS_DEFAULT.contains(&branch) {
        return Ok(Some(is_default));
    }
    let configured = git::optional(dir, &["config", "--get", "init.defaultBranch"])?;
    if configured.as_deref() == Some(branch) {
        return Ok(Some(format!("{is_default} (init.defaultBranch)")));
    }
    for remote in git::line(dir, &["remote"])?.lines() {
        let head = format!("refs/remotes/{remote}/HEAD");
        let recorded = git::output(dir, ["symbolic-ref", "-q", head.as_str()])?;
        let default = if recorded.status.success() {
            let prefix = format!("refs/remotes/{remote}/");
            let target = String::from_utf8_lossy(&recorded.stdout);
            target.trim().strip_prefix(&prefix).map(str::to_string)
        } else {
            // A remote added by hand records no HEAD here, so it is asked.
            asked(dir, remote)?
        };
        match default {
            Some(default) if default == branch => {
                return Ok(Some(format!("{is_default} of the remote {remote}")));
            }
            Some(_) => {}
            None => {
                return Ok(Some(format!(
                    "the default branch of the remote {remote} is unknown, so {branch} may be it"
                )));
            }
        }
    }
    Ok(None)
}

/// The default branch the remote names, or `None` when it does not tell.
fn asked(dir: &Path, remote: &str) -> Result<Option<String>> {
    let args = ["ls-remote", "--symref", "--", remote, "HEAD"];
    let answer = git::answer_within(dir, &args, REMOTE_ANSWER_LIMIT)?;
    Ok(answer.and_then(|answer| {
        answer.lines().find_map(|line| {
            let (target, name) = line.strip_prefix("ref: refs/heads/")?.split_once('\t')?;
            (name == "HEAD").then(|| target.to_string())
        })
    }))
}
