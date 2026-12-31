//! Cross-process lock over the document corpus. Every load-mutate-flush of
//! documents (and of the data derived from them and the task files) runs while
//! holding it, so two server or CLI processes sharing one `.handoff/` cannot
//! overwrite each other's changes.
//!
//! It is an OS advisory lock (`flock` / `LockFileEx`): the kernel drops it when
//! the holding process exits, so a killed process never leaves it stuck. Reads
//! do not take it. A holder that is alive but stuck is waited for only so long
//! ([`DEFAULT_TIMEOUT`], or `HANDOFF_DOCS_LOCK_TIMEOUT_MS`), after which the
//! acquisition fails with [`LockTimeout`], which names the lock file.
//!
//! Lock order: this lock first, then a task directory's `.lock`. Never acquire
//! it while holding a task lock.
//!
//! The lock belongs to the file, not to its name. A file removed or replaced
//! while processes use it would let two of them hold "the" lock. On Unix, the
//! `.handoff/` directory, which replacing the file does not swap, is locked
//! first, so handoff-mcp processes stay exclusive across a replacement; where
//! a directory cannot be locked, the lock file alone is used. Programs that
//! lock only the file (and older versions of handoff-mcp) are not covered by
//! that: after locking, the open file is compared with the one now at the
//! path, and the wait starts over when they differ. A holder can ask whether
//! its file is still there ([`DocsLock::is_current`]). All of this is Unix
//! only: the standard library can neither open a directory nor tell a stable
//! file identity on Windows.
//!
//! Where the lock file cannot be opened for writing (a read-only `.handoff/`),
//! an existing one is locked through a read-only handle, and without one the
//! call proceeds unlocked: reads must keep working, and a write fails on its
//! own.

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

const LOCK_FILE_NAME: &str = "docs.lock";
const TIMEOUT_VAR: &str = "HANDOFF_DOCS_LOCK_TIMEOUT_MS";

/// Well above any legitimate hold (a large bulk update or report rebuild takes
/// seconds at most) and below the server's 30 s request timeout, so the caller
/// is told about the lock rather than only that the request timed out.
///
/// The unit tests wait longer: on a loaded machine 20 s pass without a fault.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 120 } else { 20 });
const MAX_POLL: Duration = Duration::from_millis(20);
static INVALID_TIMEOUT_REPORTED: Once = Once::new();

/// The lock stayed held by someone else for the whole wait. Callers that can go
/// on without it downcast to this, to say so rather than blame another failure.
#[derive(Debug)]
pub struct LockTimeout {
    pub path: PathBuf,
    pub waited: Duration,
}

impl std::fmt::Display for LockTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "timed out after {:.1}s waiting for the documents lock {}: another handoff-mcp \
             process is holding it. Stop that process if it is stuck (do not delete the \
             lock file); {TIMEOUT_VAR} changes how long to wait",
            self.waited.as_secs_f64(),
            self.path.display()
        )
    }
}

impl std::error::Error for LockTimeout {}

thread_local! {
    static HELD: RefCell<HashSet<PathBuf>> = RefCell::new(HashSet::new());
}

/// Releases the lock when dropped. A nested acquisition on the same thread
/// holds nothing of its own, so only the outermost guard releases.
pub struct DocsLock {
    held: Option<Held>,
}

/// The OS locks of one acquisition; closing the files releases them.
struct Held {
    handoff_dir: PathBuf,
    file: File,
    _directory: Option<File>,
}

impl DocsLock {
    /// Whether this guard itself holds the OS lock: false for a nested
    /// acquisition, and where [`lock_documents`] proceeds unlocked. A caller
    /// that promises exclusion to someone else has to check it.
    pub fn is_held(&self) -> bool {
        self.held.is_some()
    }

    /// Whether the file this guard locks is still the lock file. False when it
    /// was removed or replaced meanwhile, so that a program locking only the
    /// file could take the lock while this one held it. Always true where the identity of a
    /// file cannot be told (see the module documentation).
    pub fn is_current(&self) -> bool {
        match &self.held {
            Some(held) => is_file_at(&held.file, &lock_file_path(&held.handoff_dir)),
            None => true,
        }
    }
}

#[cfg(unix)]
fn is_file_at(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    match (file.metadata(), std::fs::metadata(path)) {
        (Ok(open), Ok(named)) => open.dev() == named.dev() && open.ino() == named.ino(),
        _ => false,
    }
}

/// `std` exposes no stable file identity here, so a replacement goes unnoticed.
#[cfg(not(unix))]
fn is_file_at(_file: &File, _path: &Path) -> bool {
    true
}

/// Whether the current thread holds the documents lock.
#[cfg(test)]
pub(crate) fn held_by_this_thread(handoff_dir: &Path) -> bool {
    HELD.with(|held| held.borrow().contains(handoff_dir))
}

/// The file [`lock_documents`] locks.
pub fn lock_file_path(handoff_dir: &Path) -> PathBuf {
    handoff_dir.join(LOCK_FILE_NAME)
}

impl Drop for DocsLock {
    fn drop(&mut self) {
        if let Some(guard) = &self.held {
            HELD.with(|held| held.borrow_mut().remove(&guard.handoff_dir));
        }
    }
}

/// Waits until this thread holds the document lock of `handoff_dir`, failing
/// after the timeout. Does nothing when it already does, or when there is no
/// `.handoff/` to protect.
pub fn lock_documents(handoff_dir: &Path) -> Result<DocsLock> {
    lock_documents_within(handoff_dir, Duration::MAX)
}

/// [`lock_documents`] that waits no longer than `max_wait`, for callers that
/// can go on without the lock.
pub fn lock_documents_within(handoff_dir: &Path, max_wait: Duration) -> Result<DocsLock> {
    acquire(handoff_dir, max_wait, &|| false)
}

/// [`lock_documents`] that stops waiting once `abandoned` answers true, for a
/// caller that can give up. It is only asked while another process holds the
/// lock: a free lock is always taken.
pub fn lock_documents_unless(handoff_dir: &Path, abandoned: impl Fn() -> bool) -> Result<DocsLock> {
    acquire(handoff_dir, Duration::MAX, &abandoned)
}

fn acquire(
    handoff_dir: &Path,
    max_wait: Duration,
    abandoned: &dyn Fn() -> bool,
) -> Result<DocsLock> {
    if !handoff_dir.is_dir() || HELD.with(|held| held.borrow().contains(handoff_dir)) {
        return Ok(DocsLock { held: None });
    }
    crate::storage::gitignore::ensure_gitignore_entry(
        handoff_dir,
        crate::storage::gitignore::LOCK_FILES,
    )?;
    let path = lock_file_path(handoff_dir);
    let timeout = timeout().min(max_wait);
    let start = Instant::now();
    loop {
        let directory = lock_directory(handoff_dir, &path, start, timeout, abandoned)?;
        let Some(file) = open_lock_file(&path)
            .with_context(|| format!("Failed to open lock file: {}", path.display()))?
        else {
            return Ok(DocsLock { held: None });
        };
        wait_for_lock(&file, &path, start, timeout, abandoned)?;
        if is_file_at(&file, &path) {
            HELD.with(|held| held.borrow_mut().insert(handoff_dir.to_path_buf()));
            return Ok(DocsLock {
                held: Some(Held {
                    handoff_dir: handoff_dir.to_path_buf(),
                    file,
                    _directory: directory,
                }),
            });
        }
        // Replaced while this process waited for it: lock the file now there.
        if start.elapsed() >= timeout {
            return Err(LockTimeout {
                path,
                waited: timeout,
            }
            .into());
        }
        std::thread::sleep(MAX_POLL);
    }
}

/// Locks the `.handoff/` directory itself (see the module documentation).
/// `None` where it cannot be opened or locked, as on a network file system
/// that emulates `flock` with locks needing write access: the lock file is
/// then the only lock. Waiting is bounded and reported as for the lock file at
/// `path`.
#[cfg(unix)]
fn lock_directory(
    handoff_dir: &Path,
    path: &Path,
    start: Instant,
    timeout: Duration,
    abandoned: &dyn Fn() -> bool,
) -> Result<Option<File>> {
    let Ok(directory) = File::open(handoff_dir) else {
        return Ok(None);
    };
    match wait_for_lock(&directory, path, start, timeout, abandoned) {
        Ok(()) => Ok(Some(directory)),
        // An I/O error is the file system refusing this kind of lock; a
        // timeout or a caller that gave up is not, and ends the acquisition.
        Err(e) if e.downcast_ref::<std::io::Error>().is_some() => Ok(None),
        Err(e) => Err(e),
    }
}

/// A directory cannot be opened through `std` here.
#[cfg(not(unix))]
fn lock_directory(
    _handoff_dir: &Path,
    _path: &Path,
    _start: Instant,
    _timeout: Duration,
    _abandoned: &dyn Fn() -> bool,
) -> Result<Option<File>> {
    Ok(None)
}

/// `None` when the file neither exists nor can be created on a read-only
/// `.handoff/`.
fn open_lock_file(path: &Path) -> std::io::Result<Option<File>> {
    let error = match crate::storage::open_lock_file(path) {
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

/// The configured wait. An unset or empty variable means the default; so does
/// one that is not a number, which is reported once per process (on standard
/// error: standard output carries the protocol).
fn timeout() -> Duration {
    let Some(value) = std::env::var_os(TIMEOUT_VAR).filter(|v| !v.is_empty()) else {
        return DEFAULT_TIMEOUT;
    };
    match value.to_str().and_then(|v| v.parse().ok()) {
        Some(millis) => Duration::from_millis(millis),
        None => {
            INVALID_TIMEOUT_REPORTED.call_once(|| {
                // `eprintln!` panics when standard error is closed, which must
                // not end the call. With nobody reading it, a failed write of
                // this warning has nowhere else to go and changes nothing.
                let _ = writeln!(
                    std::io::stderr(),
                    "warning: {TIMEOUT_VAR}={value:?} is not a number of milliseconds; using the \
                     default, {}",
                    DEFAULT_TIMEOUT.as_millis()
                );
            });
            DEFAULT_TIMEOUT
        }
    }
}

/// `flock` has no timed wait, so this polls with a doubling pause, until
/// `timeout` has passed since `start`.
fn wait_for_lock(
    file: &File,
    path: &Path,
    start: Instant,
    timeout: Duration,
    abandoned: &dyn Fn() -> bool,
) -> Result<()> {
    let mut pause = Duration::from_millis(1);
    loop {
        match fs2::FileExt::try_lock_exclusive(file) {
            Ok(()) => return Ok(()),
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {}
            Err(e) => return Err(e).with_context(|| format!("Failed to lock {}", path.display())),
        }
        if abandoned() {
            anyhow::bail!(
                "stopped waiting for the documents lock {}: stdin was closed before the lock \
                 was free",
                path.display()
            );
        }
        if start.elapsed() >= timeout {
            return Err(LockTimeout {
                path: path.to_path_buf(),
                waited: timeout,
            }
            .into());
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(MAX_POLL);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// [`lock_directory`] goes on without the directory lock only for an I/O
    /// error from `flock`; a busy lock has to stay an error.
    #[test]
    fn a_refused_lock_is_told_apart_from_a_busy_one() {
        use std::os::unix::fs::OpenOptionsExt;

        /// Linux: a handle that only names the file, which `flock` rejects.
        const O_PATH: i32 = 0o10_000_000;
        let tmp = tempfile::tempdir().unwrap();
        let wait = |file: &File| {
            wait_for_lock(file, tmp.path(), Instant::now(), Duration::ZERO, &|| false).unwrap_err()
        };
        let refused = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_PATH)
            .open(tmp.path())
            .unwrap();
        assert!(wait(&refused).downcast_ref::<std::io::Error>().is_some());

        let holder = File::open(tmp.path()).unwrap();
        fs2::FileExt::lock_exclusive(&holder).unwrap();
        let busy = wait(&File::open(tmp.path()).unwrap());
        assert!(busy.downcast_ref::<std::io::Error>().is_none(), "{busy:#}");
        assert!(busy.downcast_ref::<LockTimeout>().is_some(), "{busy:#}");
    }
}
