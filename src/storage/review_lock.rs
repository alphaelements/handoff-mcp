//! Exclusive write lock for the review board (RB-009, SPEC-RB-024).
//!
//! Every write to `.handoff/review_board.md` (add, update, init, resolve) is a
//! read-modify-write. Two writers interleaving would lose one change, so each
//! takes this flock-style lock first, re-reads the board inside it, and keeps
//! it until the write has finished or failed. Readers never take it.
//!
//! The lock lives in its own file, never in the board, so the board's bytes
//! stay entirely the user's. The guard is RAII: the lock is released when it
//! is dropped, on success, on an early `?` return and on panic unwinding. The
//! OS also releases it if the process dies.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use fs2::FileExt;

/// File name of the lock inside `.handoff/`.
pub const LOCK_FILE: &str = "review_board.lock";

const MAX_WAIT: Duration = Duration::from_secs(5);

/// Path of the lock file for a `.handoff/` directory.
pub fn lock_path(handoff_dir: &Path) -> PathBuf {
    handoff_dir.join(LOCK_FILE)
}

/// Holds the exclusive board lock until dropped.
#[derive(Debug)]
pub struct BoardLock {
    file: File,
    path: PathBuf,
}

impl BoardLock {
    /// Waits until the exclusive lock is held, but not longer than
    /// [`MAX_WAIT`]: a write takes milliseconds, so the holder is then stuck,
    /// and calls that only read tasks can end up here too. The lock file is created on
    /// demand and is never removed (removing it would let two writers lock
    /// two different inodes).
    pub fn acquire(handoff_dir: &Path) -> Result<Self> {
        Self::acquire_unless(handoff_dir, || false)
    }

    /// [`Self::acquire`] that stops waiting once `given_up` says that nobody
    /// wants the lock any more.
    pub fn acquire_unless(handoff_dir: &Path, given_up: impl Fn() -> bool) -> Result<Self> {
        let path = lock_path(handoff_dir);
        let file = crate::storage::open_lock_file(&path)
            .with_context(|| format!("Failed to open lock file {}", path.display()))?;
        let max_wait = crate::storage::wait_lock::patience(MAX_WAIT);
        let start = Instant::now();
        while let Err(e) = file.try_lock_exclusive() {
            if e.raw_os_error() != fs2::lock_contended_error().raw_os_error() {
                return Err(e).with_context(|| format!("Failed to lock {}", path.display()));
            }
            if given_up() {
                anyhow::bail!(
                    "gave up waiting for {}: the caller closed stdin",
                    path.display()
                );
            }
            if start.elapsed() >= max_wait {
                anyhow::bail!(
                    "timed out after {}s waiting for {}: another handoff-mcp process is holding \
                     it. Stop that process if it is stuck (do not delete the lock file)",
                    max_wait.as_secs(),
                    path.display()
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(Self { file, path })
    }

    /// The lock file is still the one that was locked, so a program that locks
    /// it now is kept out. Always true where files have no identity to compare
    /// (Windows).
    pub fn is_current(&self) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let (Ok(held), Ok(there)) = (self.file.metadata(), std::fs::metadata(&self.path))
            else {
                return false;
            };
            (held.dev(), held.ino()) == (there.dev(), there.ino())
        }
        #[cfg(not(unix))]
        {
            let _ = &self.path;
            true
        }
    }
}

impl Drop for BoardLock {
    fn drop(&mut self) {
        // An unlock failure cannot be reported from `drop`, and the lock is
        // released anyway when `file` closes right after this, so ignoring
        // the result loses nothing.
        let _ = FileExt::unlock(&self.file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn acquire_creates_the_lock_file() {
        let d = dir();
        let _lock = BoardLock::acquire(d.path()).unwrap();
        assert!(lock_path(d.path()).exists());
    }

    #[test]
    fn a_second_writer_waits_until_the_first_drops_the_lock() {
        let d = dir();
        let first = BoardLock::acquire(d.path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let path = d.path().to_path_buf();
        let handle = std::thread::spawn(move || {
            let _second = BoardLock::acquire(&path).unwrap();
            tx.send(()).unwrap();
        });
        assert!(
            rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "second writer must block while the first holds the lock"
        );
        drop(first);
        rx.recv_timeout(Duration::from_secs(120))
            .expect("second writer acquires after release");
        handle.join().unwrap();
    }

    #[test]
    fn the_lock_is_released_when_the_holder_errors_out() {
        fn failing_write(dir: &Path) -> Result<()> {
            let _lock = BoardLock::acquire(dir)?;
            anyhow::bail!("write failed");
        }
        let d = dir();
        assert!(failing_write(d.path()).is_err());
        // Would hang here if the guard leaked; probe without blocking.
        let probe = std::fs::OpenOptions::new()
            .write(true)
            .open(lock_path(d.path()))
            .unwrap();
        probe.try_lock_exclusive().expect("lock is free");
    }

    #[test]
    fn the_lock_is_released_when_the_holder_panics() {
        let d = dir();
        let path = d.path().to_path_buf();
        let result = std::thread::spawn(move || {
            let _lock = BoardLock::acquire(&path).unwrap();
            panic!("boom");
        })
        .join();
        assert!(result.is_err());
        let probe = std::fs::OpenOptions::new()
            .write(true)
            .open(lock_path(d.path()))
            .unwrap();
        probe.try_lock_exclusive().expect("lock is free");
    }

    #[test]
    fn a_missing_directory_is_an_error_not_a_hang() {
        let d = dir();
        assert!(BoardLock::acquire(&d.path().join("absent")).is_err());
    }
}
