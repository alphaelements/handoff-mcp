//! A lock file that is waited for.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use fs2::FileExt;

pub(crate) const POLL: Duration = Duration::from_millis(20);

/// Lengthens every wait passed through [`patience`], in milliseconds. For the
/// tests: a loaded CI runner can stop a holder for longer than a user would
/// want to wait for a stuck one.
const MIN_WAIT_VAR: &str = "HANDOFF_MIN_LOCK_WAIT_MS";

/// How long to wait for a lock that is normally given up after `limit`.
pub(crate) fn patience(limit: Duration) -> Duration {
    if cfg!(test) {
        return limit.max(Duration::from_secs(120));
    }
    std::env::var(MIN_WAIT_VAR)
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(limit, |ms| limit.max(Duration::from_millis(ms)))
}

/// Takes the lock of `path`, waiting at most `wait` for another process. It is
/// held until the file is dropped.
pub(crate) fn lock(path: &Path, wait: Duration) -> Result<std::fs::File> {
    let file = crate::storage::open_lock_file(path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    let start = Instant::now();
    while let Err(e) = file.try_lock_exclusive() {
        if e.raw_os_error() != fs2::lock_contended_error().raw_os_error() {
            return Err(e).with_context(|| format!("cannot lock {}", path.display()));
        }
        if start.elapsed() > wait {
            anyhow::bail!("another process holds {}", path.display());
        }
        std::thread::sleep(POLL);
    }
    Ok(file)
}
