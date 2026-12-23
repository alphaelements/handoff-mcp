//! Expected forms of the paths the server returns.

use std::path::Path;

/// `dir` as the server reports a project directory. Windows gives the temp
/// directory an 8.3 name (`RUNNER~1`) that the server resolves to the long one;
/// elsewhere the path comes back as it was passed.
pub fn reported_dir(dir: &Path) -> String {
    if !cfg!(windows) {
        return dir.to_string_lossy().to_string();
    }
    let canonical = std::fs::canonicalize(dir).expect("canonicalize test dir");
    let canonical = canonical.to_string_lossy();
    canonical
        .strip_prefix(r"\\?\")
        .unwrap_or(&canonical)
        .to_string()
}

/// `path` with `/` separators, for suffix assertions that hold on every OS.
pub fn with_slashes(path: &str) -> String {
    path.replace('\\', "/")
}
