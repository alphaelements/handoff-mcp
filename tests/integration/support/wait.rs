//! How long a test waits before it calls something hung.
//!
//! A wait that ends as soon as the answer is there costs nothing when it is
//! long, and a short one fails on a loaded machine although nothing is wrong:
//! a CI runner can take over 20 seconds for what takes milliseconds elsewhere.
//! So a test waits [`ANSWER`] for whatever has to happen, and never picks a
//! number of seconds of its own. How fast something is belongs to the
//! `response_budget` and `perf_budget` tests, which run alone on a quiet runner.

use std::time::Duration;

/// Longer than anything takes on a loaded machine; only a hang gets here.
/// Above every limit in [`PATIENT_ENV`], so that a server that gives up says
/// why before the test does.
pub const ANSWER: Duration = Duration::from_secs(300);

/// Limits the product sets itself, which are meant for a user who waits. The
/// integration-test process and all it starts get longer ones, see
/// [`super::chart_timeout`]. A test about such a limit sets it on its command.
pub const PATIENT_ENV: [(&str, &str); 6] = [
    ("HANDOFF_MCP_REQUEST_TIMEOUT_SECS", "240"),
    ("HANDOFF_DOCS_LOCK_TIMEOUT_MS", "120000"),
    ("HANDOFF_MIN_LOCK_WAIT_MS", "120000"),
    ("HANDOFF_MCP_INDEX_BUDGET_MS", "60000"),
    ("HANDOFF_MCP_QUERY_BUDGET_MS", "120000"),
    ("HANDOFF_MEMORY_TIMEOUT", "240"),
];
