//! The linked worktree a command runs in (SPEC-VFY-006, SPEC-VFY-007), and the
//! paths the worktree settings are about.

use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use crate::storage::paths::canonicalize;
use crate::worktree::git;

/// A linked worktree.
#[derive(Debug, Clone)]
pub struct Checkout {
    /// Its top directory, as a real path.
    pub top: PathBuf,
    /// Its directory in the repository. It goes away with the worktree, so
    /// what is kept there is never taken over by a later one at the same path.
    pub git_dir: PathBuf,
}

/// Whether `dir` or a directory above it is the top of a working tree.
pub fn in_repository(dir: &Path) -> bool {
    dir.ancestors()
        .any(|dir| dir.join(".git").symlink_metadata().is_ok())
}

/// The linked worktree `dir` is in; `None` in a primary tree and outside git.
pub fn linked(dir: &Path) -> Result<Option<Checkout>> {
    if !in_repository(dir) {
        return Ok(None);
    }
    let answer = |flag: &str| -> Result<PathBuf> {
        let path = dir.join(git::line(dir, &["rev-parse", flag])?);
        canonicalize(&path).with_context(|| format!("cannot resolve {}", path.display()))
    };
    let git_dir = answer("--git-dir")?;
    if git_dir == answer("--git-common-dir")? {
        return Ok(None);
    }
    Ok(Some(Checkout {
        top: answer("--show-toplevel")?,
        git_dir,
    }))
}

/// The name that stands for the project of the `.handoff` directory `handoff`,
/// the same from every worktree that shares it.
pub fn project_name(handoff: &Path) -> Result<String> {
    let real =
        canonicalize(handoff).with_context(|| format!("cannot resolve {}", handoff.display()))?;
    let hash = Sha256::digest(real.to_string_lossy().as_bytes());
    Ok(hash.iter().take(8).map(|b| format!("{b:02x}")).collect())
}

/// A value no other call, of this or another process, gives.
pub fn unique() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{}-{nanos}", std::process::id())
}

/// Tells this worktree from an earlier one that had the same path.
pub fn instance(checkout: &Checkout, project: &str) -> Result<String> {
    let path = checkout
        .git_dir
        .join(format!("handoff-verify-{project}.id"));
    // Does nothing when the worktree has one already.
    crate::storage::atomic_create(&path, unique().as_bytes())?;
    std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))
}

/// Where `path` leads: links are followed as far as it exists, and `.` and
/// `..` are taken out.
pub fn real_path(path: &Path) -> PathBuf {
    let mut real = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                real.pop();
            }
            Component::Normal(name) => {
                real.push(name);
                if let Ok(resolved) = canonicalize(&real) {
                    real = resolved;
                }
            }
            root => real.push(root.as_os_str()),
        }
    }
    real
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_real_path_is_without_dots_also_where_nothing_exists() {
        let dir = tempfile::tempdir().unwrap();
        let base = canonicalize(dir.path()).unwrap();
        assert_eq!(
            real_path(&base.join("no/../such/./dir")),
            base.join("such/dir")
        );
        #[cfg(unix)]
        {
            std::fs::create_dir(base.join("there")).unwrap();
            std::os::unix::fs::symlink(base.join("there"), base.join("link")).unwrap();
            assert_eq!(real_path(&base.join("link/x")), base.join("there/x"));
        }
    }
}
