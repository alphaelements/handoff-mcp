//! Recording results together with what they verified.

use std::collections::HashSet;
use std::path::Path;

use anyhow::Result;

use super::adapter::collect_trace_items;
use super::suspect::verified_hashes;
use crate::storage::docs::DocMetadata;
use crate::storage::runs::{self, RunResultInput};

/// [`runs::record_run`] with what each `pass` of the batch verifies now.
#[allow(clippy::too_many_arguments)]
pub fn record_run(
    handoff: &Path,
    docs: &[DocMetadata],
    results: &[RunResultInput],
    executor_kind: &str,
    executor_id: Option<&str>,
    commit: Option<String>,
    task_id: Option<String>,
    test_run_id: Option<String>,
) -> Result<(String, Vec<String>)> {
    let passed: HashSet<&str> = results
        .iter()
        .filter(|r| r.result == "pass")
        .map(|r| r.item)
        .collect();
    runs::record_run(
        handoff,
        docs,
        results,
        executor_kind,
        executor_id,
        commit,
        task_id,
        test_run_id,
        verified_hashes(&collect_trace_items(docs), &passed),
    )
}
