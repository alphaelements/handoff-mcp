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

pub(crate) mod checkout;
mod checks;
mod cleanup;
mod default_branch;
pub(crate) mod git;
pub(crate) mod slots;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::Serialize;

pub use cleanup::Cleanup;

/// The file in git's common directory that one merge at a time holds.
const LOCK_FILE: &str = "handoff-worktree-merge.lock";
/// How long a merge waits for another one, and how often it looks.
const LOCK_WAIT: Duration = Duration::from_secs(10);
const LOCK_POLL: Duration = Duration::from_millis(50);

/// What to merge.
#[derive(Debug, Clone)]
pub struct Request {
    /// The local branch to merge.
    pub branch: String,
    /// The local branch the primary worktree has checked out.
    pub into: String,
    /// The commit the branch has to hold, as its developer reported it.
    pub commit: Option<String>,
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
    SameNameOnDisk,
    CommitMissing,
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
    /// The merge can be made and gives this tree.
    Ready {
        tree: String,
    },
}

/// One entry of `git worktree list`.
pub(crate) struct Worktree {
    pub(crate) path: PathBuf,
    /// The full name of the branch it has checked out.
    branch: Option<String>,
    /// The reason it is locked, possibly empty.
    locked: Option<String>,
}

/// The worktrees of the repository of `dir`, the primary one first.
pub(crate) fn worktrees(dir: &Path) -> Result<Vec<Worktree>> {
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

/// The full name of the local branch `name`, `None` when there is none; a name
/// that git could read as an option is none.
fn find_branch(dir: &Path, name: &str) -> Result<Option<String>> {
    let full = format!("refs/heads/{name}");
    let known = !name.is_empty()
        && !name.starts_with('-')
        && git::optional(dir, &["show-ref", "--verify", "--quiet", "--", &full])?.is_some();
    Ok(known.then_some(full))
}

fn local_branch(dir: &Path, argument: &str, name: &str) -> Result<String> {
    find_branch(dir, name)?
        .with_context(|| format!("'{argument}' must name a local branch, got {name:?}"))
}

/// Whether `commit` is in the history of `of`. A commit git does not know is in
/// none.
fn holds(dir: &Path, commit: &str, of: &str) -> Result<bool> {
    let object = format!("{commit}^{{commit}}");
    if !git::output(dir, ["cat-file", "-e", &object])?
        .status
        .success()
    {
        return Ok(false);
    }
    Ok(git::optional(dir, &["merge-base", "--is-ancestor", commit, of])?.is_some())
}

/// Takes the lock that keeps two merges of one repository apart: git gives its
/// own up before the hooks of a merge run. `None` when another merge still
/// holds it after [`LOCK_WAIT`]. It ends with the returned file.
fn lock(dir: &Path) -> Result<Option<File>> {
    let common = git::line(dir, &["rev-parse", "--git-common-dir"])?;
    let path = dir.join(common).join(LOCK_FILE);
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    let deadline = Instant::now() + crate::storage::wait_lock::patience(LOCK_WAIT);
    loop {
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => return Ok(Some(file)),
            Err(e) if e.raw_os_error() != fs2::lock_contended_error().raw_os_error() => {
                return Err(e).with_context(|| format!("cannot lock {}", path.display()));
            }
            Err(_) if Instant::now() >= deadline => return Ok(None),
            Err(_) => std::thread::sleep(LOCK_POLL),
        }
    }
}

/// Checks, merges and cleans up. An `Err` is an input that names nothing, or a
/// git command that failed; a merge that the checks forbid is a [`Report`] with
/// [`Status::Refused`]. In both cases `into` and the working tree are as before.
pub fn merge(project_dir: &Path, handoff: &Path, request: &Request) -> Result<Report> {
    if let Some(commit) = &request.commit {
        let hexadecimal = commit.bytes().all(|b| b.is_ascii_hexdigit());
        if !hexadecimal || !(7..=64).contains(&commit.len()) {
            bail!("'commit' must be the id of a commit, got {commit:?}");
        }
    }
    // Held to the end, cleanup included.
    let lock = if request.dry_run {
        None
    } else {
        lock(project_dir)?
    };
    let worktrees = worktrees(project_dir)?;
    let primary = worktrees
        .first()
        .context("git lists no worktree")?
        .path
        .clone();
    let into_ref = local_branch(&primary, "into", &request.into)?;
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
    if lock.is_none() && !request.dry_run {
        report.reason = Some(Reason::InProgress);
        report.message = "another merge is running in this repository; nothing was changed. Call \
                          again when it has finished"
            .to_string();
        return Ok(report);
    }

    let branch_ref = match (find_branch(&primary, &request.branch)?, &request.commit) {
        (Some(branch_ref), _) => branch_ref,
        // Merged and removed by a call whose answer did not arrive.
        (None, Some(commit)) if holds(&primary, commit, &into_ref)? => {
            report.status = Status::AlreadyMerged;
            report.message = format!(
                "{} already holds {commit}; the branch {} is gone",
                request.into, request.branch
            );
            return Ok(report);
        }
        (None, _) => local_branch(&primary, "branch", &request.branch)?,
    };
    if branch_ref == into_ref {
        bail!("'branch' and 'into' are the same branch: {}", request.into);
    }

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
        Verdict::Ready { .. } if request.dry_run => {
            report.status = Status::WouldMerge;
            report.message = format!(
                "{} can be merged into {}; nothing was changed",
                request.branch, request.into
            );
            return Ok(report);
        }
        Verdict::Ready { tree } => {
            report.after = merge_commit(&primary, &branch_ref, &into_ref, &report)?;
            report.status = Status::Merged;
            report.message = format!("merged {} into {}", request.branch, request.into);
            let made = git::line(
                &primary,
                &["rev-parse", &format!("{}^{{tree}}", report.after)],
            )?;
            if made != tree {
                report.message.push_str(
                    ". The commit is not what the two branches give: a hook or a setting changed \
                     it, so look at it",
                );
                report.cleanup = request.cleanup.then(|| Cleanup {
                    note: Some(
                        "the merge commit differs from what the two branches give, so the \
                         worktree and the branch were left"
                            .to_string(),
                    ),
                    ..Cleanup::default()
                });
                return Ok(report);
            }
        }
    }
    if request.cleanup && !request.dry_run {
        report.cleanup = Some(cleanup::clean_up(
            handoff,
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
/// The flags override what `merge.*` could set, in particular the hooks run and
/// nothing is stashed; `branch.<name>.mergeOptions` is emptied, since a strategy
/// named there would be tried beside the one named here.
fn merge_commit(
    primary: &Path,
    branch_ref: &str,
    into_ref: &str,
    report: &Report,
) -> Result<String> {
    let commit = git::line(primary, &["rev-parse", "--verify", branch_ref])?;
    // The checks took a while, and the user's own git does not know the lock.
    let on = git::optional(primary, &["symbolic-ref", "-q", "HEAD"])?;
    if on.as_deref() != Some(into_ref)
        || git::line(primary, &["rev-parse", "HEAD"])? != report.before
    {
        bail!(
            "{} changed while the merge was checked; nothing was merged. Call again",
            primary.display()
        );
    }
    let mut command = git::command(primary);
    git::configure(
        &mut command,
        &format!("branch.{}.mergeOptions", report.into),
        "",
    );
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
    // Only the merge made here is undone, not one the user began meanwhile.
    let merging = git::optional(primary, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])?;
    if merging.as_deref() == Some(commit.as_str()) {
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
