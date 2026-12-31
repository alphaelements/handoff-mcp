//! The log of derived-file writes that the tests read.

use std::path::Path;

/// Test/measurement-only instrumentation (t370.14, wiki/240-performance-design.md
/// §6 PR-8: derived files must be written "at most 1 file, 1 write per
/// request"). An external test process spawning this binary over stdio has
/// no way to see this process's in-memory counters, so when
/// `HANDOFF_MCP_DERIVED_WRITE_LOG` is set to a file path, every *actual*
/// (non-skipped) derived-file write appends one `"{path}\t{bytes}\n"` line
/// to it — letting a test bracket a single request's log growth to assert
/// the discipline directly, and read the exact byte count instead of
/// approximating it via a `stat` before/after (`tests/integration/perf_budget.rs`'s
/// `measure_wchar_split`, `tests/integration/derived_summary_write_discipline.rs`).
/// A no-op (one extra `env::var` lookup, negligible next to the write it
/// accompanies) whenever the env var is unset, i.e. always in normal
/// operation — this never changes production behavior.
pub(crate) fn record_derived_write_for_test(path: &Path, bytes_written: usize) {
    let Ok(log_path) = std::env::var("HANDOFF_MCP_DERIVED_WRITE_LOG") else {
        return;
    };
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let _ = writeln!(f, "{}\t{bytes_written}", path.display());
    }
}
