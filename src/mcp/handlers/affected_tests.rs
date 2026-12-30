//! The tests that cover what is implemented under some paths, for `handoff-mcp
//! verify plan` (SPEC-VFY-011). Not a tool of its own, and nothing is written:
//! documents are read as `handoff_trace_impact` reads them, so an edit made by
//! hand counts, and the files are matched as `handoff_doc_req_impact` matches
//! them.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use anyhow::Result;

use super::docs::unreadable_doc_warnings;
use super::docs_query::{implemented_at, normalize_req_impact_path};
use super::trace_readonly::{load_trace_input_over, HiddenTasks};
use crate::storage::docs::{CodeRef, DocMetadata, DocSet, SubItem};
use crate::storage::tasks::classify_path_overlap;

/// The paths that stand for the whole project.
const WHOLE_PROJECT: &[&str] = &[".", "./"];

pub(crate) struct TracedTests {
    docs: Vec<DocMetadata>,
    warnings: Vec<String>,
}

impl TracedTests {
    pub(crate) fn load(handoff: &Path) -> Result<Self> {
        let read = load_trace_input_over(
            DocSet::load_without_migration(handoff)?,
            handoff,
            Vec::new(),
            // Only the documents are asked about.
            HiddenTasks::Tolerate,
        )?;
        Ok(Self {
            warnings: unreadable_doc_warnings(&read.unreadable),
            docs: read.loaded.docs,
        })
    }

    /// The documents that could not be read, whose tests are missing.
    pub(crate) fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The tests of the items whose `impl_refs` are one of `paths`, lie in it
    /// or contain it, and of the items that verify them.
    pub(crate) fn under(&self, paths: &[String]) -> BTreeSet<String> {
        let whole = paths
            .iter()
            .any(|path| WHOLE_PROJECT.contains(&path.trim()));
        let paths: Vec<String> = paths
            .iter()
            .map(|path| normalize_req_impact_path(path.trim()))
            .filter(|path| !path.is_empty())
            .collect();
        let touches = |file: &str| {
            whole
                || paths
                    .iter()
                    .any(|path| classify_path_overlap(path, file).is_some())
        };
        let items = || {
            self.docs
                .iter()
                .filter_map(|doc| doc.verification.as_ref())
                .flat_map(|matrix| &matrix.items)
                .flat_map(|item| &item.sub_items)
        };
        let implemented: HashSet<&str> = items()
            .filter(|item| implemented_at(item, touches))
            .filter_map(|item| item.stable_id.as_deref())
            .collect();
        // `X#AC1` is a part of X, and may be implemented on its own. The
        // implicit item of a criterion has no `test_refs` to add.
        let is_implemented = |reference: &String| {
            let id = reference.split_once('#').map_or(&**reference, |(id, _)| id);
            implemented.contains(id) || implemented.contains(reference.as_str())
        };
        let covers = |item: &SubItem| {
            implemented_at(item, touches) || item.verifies.iter().any(is_implemented)
        };
        items()
            .filter(|item| covers(item))
            .flat_map(|item| &item.test_refs)
            .map(test_name)
            .collect()
    }
}

fn test_name(test: &CodeRef) -> String {
    match test.label.as_deref().filter(|l| !l.trim().is_empty()) {
        Some(label) => format!("{}::{label}", test.path),
        None => test.path.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_is_named_by_its_file_and_label() {
        let mut test = CodeRef {
            path: "t/a.py".to_string(),
            lines: Some("1-9".to_string()),
            label: Some("reads".to_string()),
            content_hash: None,
        };
        assert_eq!(test_name(&test), "t/a.py::reads");
        test.label = Some(" ".to_string());
        assert_eq!(test_name(&test), "t/a.py");
    }
}
