//! Removing the worktree of a merged branch.
//!
//! `git worktree remove` deletes ignored files without a word, so the worktree
//! is looked at first. Build output may go, and so may copies of files that the
//! primary worktree holds with the same content; anything else keeps the
//! worktree. A merge stands whatever happens here.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Serialize;

use super::{checks, git, Worktree};
use crate::verify::slots;

/// Where the agent runtime makes its worktrees, below the primary one. Only
/// worktrees there are removed.
const MANAGED_DIRECTORY: &[&str] = &[".claude", "worktrees"];

/// Ignored directories with these names are build output.
const BUILD_DIRECTORIES: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
];

/// The link from a linked worktree to the shared state.
const STATE_LINK: &str = ".handoff";

/// How much of two files is compared at a time.
const COMPARE_CHUNK: usize = 64 * 1024;

/// What became of the worktree of the branch.
#[derive(Debug, Default, Serialize)]
pub struct Cleanup {
    pub worktree: Option<String>,
    pub removed: bool,
    pub branch_deleted: bool,
    /// What only the worktree holds, so that it was not removed.
    pub kept_files: Vec<String>,
    /// Why something was left.
    pub note: Option<String>,
}

pub(super) fn clean_up(
    handoff: &Path,
    primary: &Path,
    worktrees: &[Worktree],
    branch: &str,
    branch_ref: &str,
) -> Cleanup {
    let mut done = Cleanup::default();
    if let Err(e) = remove(handoff, primary, worktrees, branch, branch_ref, &mut done) {
        note(&mut done, format!("{e:#}"));
    }
    done
}

/// Adds to what is said about the cleanup.
fn note(done: &mut Cleanup, text: String) {
    done.note = Some(match done.note.take() {
        Some(earlier) => format!("{earlier}; {text}"),
        None => text,
    });
}

fn remove(
    handoff: &Path,
    primary: &Path,
    worktrees: &[Worktree],
    branch: &str,
    branch_ref: &str,
    done: &mut Cleanup,
) -> Result<()> {
    let holder = worktrees
        .iter()
        .skip(1)
        .find(|w| w.branch.as_deref() == Some(branch_ref));
    let Some(holder) = holder else {
        done.note = Some(format!("no worktree holds {branch}; the branch was left"));
        return Ok(());
    };
    done.worktree = Some(holder.path.to_string_lossy().into_owned());
    if let Some(reason) = &holder.locked {
        done.note = Some(
            format!("the worktree is locked {reason}")
                .trim()
                .to_string(),
        );
        return Ok(());
    }
    let canonical = |path: &Path| {
        crate::storage::paths::canonicalize(path)
            .with_context(|| format!("cannot resolve {}", path.display()))
    };
    let managed = MANAGED_DIRECTORY
        .iter()
        .fold(canonical(primary)?, |dir, part| dir.join(part));
    // Kept: it cannot be asked for once the worktree is gone.
    let real = canonical(&holder.path)?;
    if !real.starts_with(&managed) {
        done.note = Some(format!("the worktree is not under {}", managed.display()));
        return Ok(());
    }
    let kept = would_be_lost(primary, &holder.path)?;
    if !kept.is_empty() {
        done.kept_files = kept
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        done.note = Some("only the worktree holds these files".to_string());
        return Ok(());
    }
    let left = left_commits(&holder.path)?;
    if !left.is_empty() {
        done.note = Some(format!(
            "commits made on a detached HEAD are on no branch and known only to the worktree: {}",
            left.join(", ")
        ));
        return Ok(());
    }
    // As a real path: `handoff` may lead through the link in the worktree.
    // Without a `.handoff` there is no slot, and the path as given finds none.
    let state = canonical(handoff).unwrap_or_else(|_| handoff.to_path_buf());
    remove_worktree(primary, &holder.path)?;
    done.removed = true;
    // The merge and the removal stand whatever happens to the slot.
    if let Err(e) = slots::release(&state, &real) {
        note(
            done,
            format!("the slot of the worktree was not cleared: {e:#}"),
        );
    }
    delete_branch(primary, branch)?;
    done.branch_deleted = true;
    Ok(())
}

/// Deletes the merged branch. `git branch -d` compares a branch that has an
/// upstream with that instead of the branch checked out here, which says
/// nothing about this merge, so the comparison is made here.
fn delete_branch(primary: &Path, branch: &str) -> Result<()> {
    let full = format!("refs/heads/{branch}");
    let merged = git::output(primary, ["merge-base", "--is-ancestor", &full, "HEAD"])?;
    if !merged.status.success() {
        bail!("{branch} holds commits that are not merged");
    }
    git::run(primary, ["branch", "-D", "--", branch]).map(drop)
}

/// The commits the worktree was detached at when it went on to something else,
/// and that no branch or tag holds: only its own reflog still names them.
/// Commits that an amend or a rebase replaced are not among them.
fn left_commits(worktree: &Path) -> Result<Vec<String>> {
    let log = git::run(worktree, ["reflog", "show", "--format=%gs", "HEAD"])?;
    let mut left = BTreeSet::new();
    for entry in String::from_utf8_lossy(&log).lines() {
        let from = entry
            .strip_prefix("checkout: moving from ")
            .and_then(|rest| rest.split(' ').next())
            .filter(|from| from.len() >= 40 && from.bytes().all(|b| b.is_ascii_hexdigit()));
        let Some(from) = from else {
            continue;
        };
        let object = format!("{from}^{{commit}}");
        if !git::output(worktree, ["cat-file", "-e", &object])?
            .status
            .success()
        {
            continue;
        }
        let only_here = git::line(
            worktree,
            &[
                "rev-list",
                "-1",
                from,
                "--not",
                "--branches",
                "--tags",
                "--remotes",
            ],
        )?;
        if !only_here.is_empty() {
            left.insert(from.to_string());
        }
    }
    Ok(left.into_iter().collect())
}

/// Removes the worktree, without `--force`. The link to the shared state goes
/// first, the state itself stays; it comes back when git refuses.
fn remove_worktree(primary: &Path, worktree: &Path) -> Result<()> {
    let link = worktree.join(STATE_LINK);
    let target = match std::fs::symlink_metadata(&link) {
        Ok(there) if there.is_symlink() => {
            let target = std::fs::read_link(&link)?;
            std::fs::remove_file(&link)
                .with_context(|| format!("cannot remove {}", link.display()))?;
            Some(target)
        }
        _ => None,
    };
    let mut command = git::command(primary);
    command.args(["worktree", "remove", "--"]).arg(worktree);
    let removed = git::checked(&mut command);
    if let (Err(_), Some(target)) = (&removed, target) {
        if worktree.is_dir() {
            restore_link(&target, &link)
                .with_context(|| format!("cannot restore {}", link.display()))?;
        }
    }
    removed.map(drop)
}

#[cfg(unix)]
fn restore_link(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn restore_link(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

#[cfg(not(any(unix, windows)))]
fn restore_link(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// What removing `worktree` would take away for good, as git lists it: a
/// directory that is ignored or untracked as a whole is one entry.
fn would_be_lost(primary: &Path, worktree: &Path) -> Result<BTreeSet<PathBuf>> {
    let listing = git::run(
        worktree,
        [
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--ignored",
            "--untracked-files=normal",
        ],
    )?;
    let mut lost = BTreeSet::new();
    for record in git::records(&listing) {
        let (Some(code), Some(path)) = (record.get(..2), record.get(3..)) else {
            continue;
        };
        let shown = git::path(path);
        // `Path` comparisons and joins ignore the trailing slash of a
        // directory.
        if shown.as_path() == Path::new(STATE_LINK) && worktree.join(STATE_LINK).is_symlink() {
            continue;
        }
        if code == b"!!" && path.ends_with(b"/") && is_build_output(worktree, &shown)? {
            continue;
        }
        let untracked = code == b"!!" || code == b"??";
        if untracked && is_copy(&primary.join(&shown), &worktree.join(&shown))? {
            continue;
        }
        lost.insert(shown);
    }
    lost.extend(checks::hidden_changes(worktree)?);
    Ok(lost)
}

/// Whether `directory`, listed as ignored, is a build directory that the ignore
/// rules ignore as a whole. Git lists a directory that way too when only every
/// file in it happens to be ignored.
fn is_build_output(worktree: &Path, directory: &Path) -> Result<bool> {
    let named = directory
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| BUILD_DIRECTORIES.contains(&name));
    if !named {
        return Ok(false);
    }
    let mut command = git::command(worktree);
    command
        .args(["check-ignore", "--quiet", "--"])
        // With the slash, so that a rule for a directory matches.
        .arg(git::joined("./", directory.as_os_str()));
    let status = command.output().context("cannot run git")?.status;
    Ok(status.success())
}

/// Whether everything at `copy` is at `original` with the same content.
fn is_copy(original: &Path, copy: &Path) -> Result<bool> {
    let here = std::fs::symlink_metadata(copy)
        .with_context(|| format!("cannot read {}", copy.display()))?;
    let there = match std::fs::symlink_metadata(original) {
        Ok(there) => there,
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound) => return Ok(false),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotADirectory) => return Ok(false),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", original.display())),
    };
    if here.is_symlink() {
        return Ok(there.is_symlink() && std::fs::read_link(copy)? == std::fs::read_link(original)?);
    }
    if here.is_dir() {
        if !there.is_dir() {
            return Ok(false);
        }
        for entry in std::fs::read_dir(copy)? {
            let entry = entry?;
            if !is_copy(&original.join(entry.file_name()), &entry.path())? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    if !here.is_file() || !there.is_file() || here.len() != there.len() {
        return Ok(false);
    }
    same_content(original, copy)
}

fn same_content(first: &Path, second: &Path) -> Result<bool> {
    let open = |path: &Path| {
        std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))
    };
    let (mut first, mut second) = (open(first)?, open(second)?);
    let (mut left, mut right) = (vec![0; COMPARE_CHUNK], vec![0; COMPARE_CHUNK]);
    loop {
        let read = first.read(&mut left)?;
        if read == 0 {
            return Ok(second.read(&mut right)? == 0);
        }
        match second.read_exact(&mut right[..read]) {
            Ok(()) if left[..read] == right[..read] => {}
            Ok(()) => return Ok(false),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    }
}
