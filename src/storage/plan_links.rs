//! Which links and documents belong to a plan. Here, below the roadmap, because
//! the review board needs it too.

use super::docs::DocMetadata;
use super::tasks::TaskLink;

/// `doc_type` of an implementation-plan document.
pub const PLAN_DOC_TYPE: &str = "plan";
/// Prefix of a plan item's id, used only for a link whose document is gone.
pub(crate) const PLAN_ID_PREFIX: &str = "PL-";

/// Whether a requirement-type link points at a plan item. The item itself may
/// be gone from the document; when the document is gone too, only the id is
/// left to tell.
pub fn is_plan_link(docs: &[DocMetadata], link: &TaskLink) -> bool {
    match docs.iter().find(|d| d.id == link.target) {
        Some(doc) => doc.doc_type == PLAN_DOC_TYPE,
        None => link
            .label
            .as_deref()
            .is_some_and(|id| id.starts_with(PLAN_ID_PREFIX)),
    }
}
