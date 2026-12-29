//! Merging the branch of a worktree into the branch of the primary worktree
//! (SPEC-RMAP-017, `handoff_worktree_merge`).
//!
//! The worktrees themselves are the standard ones of the agent runtime
//! (`isolation: worktree`); this module only merges what they committed, and
//! removes a worktree when nothing but build output would go with it. Git alone
//! overwrites ignored files without a word and puts committed content back over
//! changes that `skip-worktree` or `assume-unchanged` hide, so everything is
//! checked before the first change. No hook is bypassed and nothing is stashed,
//! reset, forced or pushed.

mod checks;
mod cleanup;
mod default_branch;
mod git;

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Serialize;

pub use cleanup::Cleanup;

/// What to merge.
#[derive(Debug, Clone)]
pub struct Request {
    /// The local branch to merge.
    pub branch: String,
    /// The local branch the primary worktree has checked out.
    pub into: String,
    /// The user approved a merge into a default branch.
    pub allow_default_branch: bool,
    /// Only check.
    pub dry_run: bool,
    /// Remove the worktree of the branch afterwards, when that loses nothing.
    pub cleanup: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Merged,
    AlreadyMerged,
    WouldMerge,
    Refused,
}

/// Why nothing was merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    DefaultBranch,
    NotCheckedOut,
    InProgress,
    Uncommitted,
    BranchUncommitted,
    UntrackedInTheWay,
    Conflict,
    CannotCompute,
}

/// The answer of [`merge`].
#[derive(Debug, Serialize)]
pub struct Report {
    pub status: Status,
    pub branch: String,
    pub into: String,
    pub dry_run: bool,
    /// The commit of `into` before the call.
    pub before: String,
    /// The commit of `into` after it: `before` unless it was merged.
    pub after: String,
    pub reason: Option<Reason>,
    pub message: String,
    /// The files in the way of a refused merge.
    pub files: Vec<String>,
    /// What became of the worktree of the branch; `null` when nothing was
    /// merged or `cleanup` is off.
    pub cleanup: Option<Cleanup>,
}

/// A check that did not pass.
struct Refusal {
    reason: Reason,
    message: String,
    files: Vec<String>,
}

impl Refusal {
    fn new(reason: Reason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
            files: Vec::new(),
        }
    }

    fn with_files(mut self, files: impl IntoIterator<Item = PathBuf>) -> Self {
        self.files = files
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        self
    }
}

/// What the checks found.
enum Verdict {
    Refused(Refusal),
    AlreadyMerged,
    Ready,
}

/// One entry of `git worktree list`.
struct Worktree {
    path: PathBuf,
    /// The full name of the branch it has checked out.
    branch: Option<String>,
    /// The reason it is locked, possibly empty.
    locked: Option<String>,
}

/// The worktrees of the repository of `dir`, the primary one first.
fn worktrees(dir: &Path) -> Result<Vec<Worktree>> {
    let listing = git::run(dir, ["worktree", "list", "--porcelain"])?;
    let mut entries: Vec<Worktree> = Vec::new();
    let mut bare = false;
    for line in listing.split(|b| *b == b'\n') {
        if let Some(path) = line.strip_prefix(b"worktree ") {
            entries.push(Worktree {
                path: git::path(path),
                branch: None,
                locked: None,
            });
            continue;
        }
        let Some(entry) = entries.last_mut() else {
            continue;
        };
        if let Some(branch) = line.strip_prefix(b"branch ") {
            entry.branch = Some(String::from_utf8_lossy(branch).into_owned());
        } else if let Some(rest) = line.strip_prefix(b"locked") {
            entry.locked = Some(String::from_utf8_lossy(rest).trim().to_string());
        } else if line == b"bare" && entries.len() == 1 {
            bare = true;
        }
    }
    if bare || entries.is_empty() {
        bail!("this repository has no primary working tree to merge in");
    }
    Ok(entries)
}

/// The full name of the local branch `name`; anything else is refused, a name
/// that git could read as an option included.
fn local_branch(dir: &Path, argument: &str, name: &str) -> Result<String> {
    let full = format!("refs/heads/{name}");
    let known = !name.is_empty()
        && !name.starts_with('-')
        && git::optional(dir, &["show-ref", "--verify", "--quiet", "--", &full])?.is_some();
    if !known {
        bail!("'{argument}' must name a local branch, got {name:?}");
    }
    Ok(full)
}

/// Checks, merges and cleans up. An `Err` is an input that names nothing, or a
/// git command that failed; a merge that the checks forbid is a [`Report`] with
/// [`Status::Refused`]. In both cases `into` and the working tree are as before.
pub fn merge(project_dir: &Path, request: &Request) -> Result<Report> {
    let worktrees = worktrees(project_dir)?;
    let primary = worktrees
        .first()
        .context("git lists no worktree")?
        .path
        .clone();
    let branch_ref = local_branch(&primary, "branch", &request.branch)?;
    let into_ref = local_branch(&primary, "into", &request.into)?;
    if branch_ref == into_ref {
        bail!("'branch' and 'into' are the same branch: {}", request.into);
    }
    let before = git::line(&primary, &["rev-parse", "--verify", &into_ref])?;
    let mut report = Report {
        status: Status::Refused,
        branch: request.branch.clone(),
        into: request.into.clone(),
        dry_run: request.dry_run,
        after: before.clone(),
        before,
        reason: None,
        message: String::new(),
        files: Vec::new(),
        cleanup: None,
    };

    let context = checks::Context {
        primary: &primary,
        worktrees: &worktrees,
        request,
        branch_ref: &branch_ref,
        into_ref: &into_ref,
    };
    match context.verdict()? {
        Verdict::Refused(refusal) => {
            report.reason = Some(refusal.reason);
            report.message = refusal.message;
            report.files = refusal.files;
            return Ok(report);
        }
        Verdict::AlreadyMerged => {
            report.status = Status::AlreadyMerged;
            report.message = format!("{} already holds {}", request.into, request.branch);
        }
        Verdict::Ready if request.dry_run => {
            report.status = Status::WouldMerge;
            report.message = format!(
                "{} can be merged into {}; nothing was changed",
                request.branch, request.into
            );
            return Ok(report);
        }
        Verdict::Ready => {
            report.after = merge_commit(&primary, &branch_ref, &report)?;
            report.status = Status::Merged;
            report.message = format!("merged {} into {}", request.branch, request.into);
        }
    }
    if request.cleanup && !request.dry_run {
        report.cleanup = Some(cleanup::clean_up(
            &primary,
            &worktrees,
            &request.branch,
            &branch_ref,
        ));
    }
    Ok(report)
}

/// Merges `branch_ref` into the checked-out branch of `primary` with a merge
/// commit and returns it. A merge that does not go through is undone.
///
/// The flags override what `branch.<name>.mergeOptions` and `merge.*` could
/// set: in particular the hooks run and nothing is stashed.
fn merge_commit(primary: &Path, branch_ref: &str, report: &Report) -> Result<String> {
    let mut command = git::command(primary);
    command.args([
        "merge",
        "--no-ff",
        "--no-edit",
        "--no-squash",
        "--commit",
        "--verify",
        "--no-autostash",
        "--no-overwrite-ignore",
        "--strategy=ort",
        branch_ref,
    ]);
    let output = command.output().context("cannot run git")?;
    if output.status.success() {
        return git::line(primary, &["rev-parse", "HEAD"]);
    }
    let failure = git::failure(&command, &output);
    if git::optional(primary, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])?.is_some() {
        git::run(primary, ["merge", "--abort"])
            .with_context(|| format!("{failure}\nand the merge could not be undone"))?;
    }
    let head = git::line(primary, &["rev-parse", "HEAD"])?;
    if head != report.before {
        bail!(
            "{failure}\n{} is now at {head}, it was at {} before",
            report.into,
            report.before
        );
    }
    bail!(
        "{failure}\nThe merge of {} was undone: {} is still at {head}",
        report.branch,
        report.into
    )
}
