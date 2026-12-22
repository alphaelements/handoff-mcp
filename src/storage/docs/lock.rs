//! Cross-process lock over the document corpus. Every load-mutate-flush of
//! documents (and of the data derived from them and the task files) runs while
//! holding it, so two server or CLI processes sharing one `.handoff/` cannot
//! overwrite each other's changes.
//!
//! It is an OS advisory lock (`flock` / `LockFileEx`): the kernel drops it when
//! the holding process exits, so a killed process never leaves it stuck. Reads
//! do not take it. A holder that is alive but stuck is waited for only so long
//! ([`DEFAULT_TIMEOUT`], or `HANDOFF_DOCS_LOCK_TIMEOUT_MS`), after which the
//! acquisition fails and names the lock file.
//!
//! Lock order: this lock first, then a task directory's `.lock`. Never acquire
//! it while holding a task lock.
//!
//! Where the lock file cannot be opened for writing (a read-only `.handoff/`),
//! an existing one is locked through a read-only handle, and without one the
//! call proceeds unlocked: reads must keep working, and a write fails on its
//! own.

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

const LOCK_FILE_NAME: &str = "docs.lock";
const TIMEOUT_VAR: &str = "HANDOFF_DOCS_LOCK_TIMEOUT_MS";

/// Well above any legitimate hold (a large bulk update or report rebuild takes
/// seconds at most) and below the server's 30 s request timeout, so the caller
/// is told about the lock rather than only that the request timed out.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_POLL: Duration = Duration::from_millis(20);

thread_local! {
    static HELD: RefCell<HashSet<PathBuf>> = RefCell::new(HashSet::new());
}

/// Releases the lock when dropped. A nested acquisition on the same thread
/// holds nothing of its own, so only the outermost guard releases.
pub struct DocsLock {
    held: Option<(PathBuf, File)>,
}

impl Drop for DocsLock {
    fn drop(&mut self) {
        if let Some((handoff_dir, _file)) = &self.held {
            HELD.with(|held| held.borrow_mut().remove(handoff_dir));
        }
    }
}

/// Waits until this thread holds the document lock of `handoff_dir`, failing
/// after the timeout. Does nothing when it already does, or when there is no
/// `.handoff/` to protect.
pub fn lock_documents(handoff_dir: &Path) -> Result<DocsLock> {
    if !handoff_dir.is_dir() || HELD.with(|held| held.borrow().contains(handoff_dir)) {
        return Ok(DocsLock { held: None });
    }
    crate::storage::gitignore::ensure_gitignore_entry(
        handoff_dir,
        crate::storage::gitignore::LOCK_FILES,
    )?;
    let path = handoff_dir.join(LOCK_FILE_NAME);
    let Some(file) = open_lock_file(&path)
        .with_context(|| format!("Failed to open lock file: {}", path.display()))?
    else {
        return Ok(DocsLock { held: None });
    };
    wait_for_lock(&file, &path, timeout())?;
    HELD.with(|held| held.borrow_mut().insert(handoff_dir.to_path_buf()));
    Ok(DocsLock {
        held: Some((handoff_dir.to_path_buf(), file)),
    })
}

/// `None` when the file neither exists nor can be created on a read-only
/// `.handoff/`.
fn open_lock_file(path: &Path) -> std::io::Result<Option<File>> {
    let error = match std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
    {
        Ok(file) => return Ok(Some(file)),
        Err(error) => error,
    };
    if !matches!(
        error.kind(),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
    ) {
        return Err(error);
    }
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn timeout() -> Duration {
    std::env::var(TIMEOUT_VAR)
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(DEFAULT_TIMEOUT, Duration::from_millis)
}

/// `flock` has no timed wait, so this polls with a doubling pause.
fn wait_for_lock(file: &File, path: &Path, timeout: Duration) -> Result<()> {
    let start = Instant::now();
    let mut pause = Duration::from_millis(1);
    loop {
        match fs2::FileExt::try_lock_exclusive(file) {
            Ok(()) => return Ok(()),
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {}
            Err(e) => return Err(e).with_context(|| format!("Failed to lock {}", path.display())),
        }
        if start.elapsed() >= timeout {
            bail!(
                "timed out after {:.1}s waiting for the documents lock {}: another handoff-mcp \
                 process is holding it. Stop that process if it is stuck (do not delete the \
                 lock file), then retry; {TIMEOUT_VAR} changes how long to wait",
                timeout.as_secs_f64(),
                path.display()
            );
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(MAX_POLL);
    }
}
