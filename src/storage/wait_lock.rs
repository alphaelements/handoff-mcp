//! A lock file that is waited for.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use fs2::FileExt;

pub(crate) const POLL: Duration = Duration::from_millis(20);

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
