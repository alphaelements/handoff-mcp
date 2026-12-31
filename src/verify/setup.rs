//! Whether `[commands] worktree_setup` has run in a linked worktree
//! (SPEC-VFY-007). Kept in the worktree's own directory of the repository, so
//! it ends with the worktree.

use std::fs::File;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::storage::wait_lock::POLL;
use crate::worktree::checkout::Checkout;

/// The last setup that ran to its end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The id of its record.
    pub attempt: String,
    /// The command and its variables as they were.
    pub definition: String,
    /// Which content the slot's directory had; `None` without one.
    pub generation: Option<String>,
    /// Why it failed; `None` when it passed.
    pub failure: Option<String>,
}

/// The files of one project in one worktree.
pub struct Store {
    state: PathBuf,
    lock: PathBuf,
}

impl Store {
    pub fn new(worktree: &Checkout, project: &str) -> Self {
        let file = |end: &str| {
            worktree
                .git_dir
                .join(format!("handoff-verify-{project}.{end}"))
        };
        Self {
            state: file("setup.json"),
            lock: file("lock"),
        }
    }

    /// `None` also for a file that cannot be read: the setup then runs again.
    pub fn read(&self) -> Option<State> {
        let text = std::fs::read(&self.state).ok()?;
        serde_json::from_slice(&text).ok()
    }

    pub fn write(&self, state: &State) -> Result<()> {
        crate::storage::atomic_write(&self.state, &serde_json::to_vec(state)?)
    }

    /// Forgets the last setup, before one that may be interrupted.
    pub fn clear(&self) -> Result<()> {
        match std::fs::remove_file(&self.state) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("cannot remove {}", self.state.display()))
            }
            _ => Ok(()),
        }
    }

    /// One setup at a time per worktree. The system gives the lock up when its
    /// owner ends in whatever way. `None` when it was not free within `wait`.
    pub fn lock(&self, wait: Duration) -> Result<Option<File>> {
        let failed = || format!("cannot lock {}", self.lock.display());
        let file = crate::storage::open_lock_file(&self.lock).with_context(failed)?;
        let start = Instant::now();
        let mut said = false;
        while let Err(e) = file.try_lock_exclusive() {
            if e.raw_os_error() != fs2::lock_contended_error().raw_os_error() {
                return Err(e).with_context(failed);
            }
            if !said {
                eprintln!("  waiting for another run that prepares this worktree");
                said = true;
            }
            if start.elapsed() >= wait {
                return Ok(None);
            }
            std::thread::sleep(POLL);
        }
        Ok(Some(file))
    }
}
