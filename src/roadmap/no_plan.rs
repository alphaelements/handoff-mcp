//! What to do when `next` has no plan to answer from (SPEC-RMAP-019): no plan
//! document is stored, one is stored that has no plan items, or every plan is
//! finished or closed. The calls the text shows work as written, so the slug
//! and the item ids in them are ones nothing else uses.

use std::collections::HashSet;

use super::{sub_items, Roadmap, CHECK_CATEGORY, PLAN_DOC_TYPE, PLAN_ID_PREFIX};
use crate::storage::docs::DocMetadata;

/// The slug the example of a first plan uses, unless it is taken.
const EXAMPLE_SLUG: &str = "roadmap";

/// Names listed before the rest is only counted.
const NAMES_MAX: usize = 10;

/// The `next_step` of a `no_plan` answer. `taken_slugs` are those of every
/// stored document.
pub fn next_step(roadmap: &Roadmap, docs: &[DocMetadata], taken_slugs: &[String]) -> String {
    let mut unused: Vec<&DocMetadata> = docs
        .iter()
        .filter(|d| d.doc_type == PLAN_DOC_TYPE)
        .filter(|d| !roadmap.plans.iter().any(|p| p.doc_id == d.id))
        .collect();
    // The one saved last is the one that was just meant.
    unused.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.slug.cmp(&b.slug)));

    if !roadmap.plans.is_empty() {
        return all_finished(roadmap, &unused);
    }
    let ids = free_ids(docs);
    match unused.split_first() {
        Some((doc, others)) => not_usable(roadmap, doc, others, &ids[0]),
        None => first_plan(taken_slugs, &ids),
    }
}

/// The first two plan item ids no document carries.
fn free_ids(docs: &[DocMetadata]) -> [String; 2] {
    let used: HashSet<&str> = docs
        .iter()
        .flat_map(sub_items)
        .filter_map(|sub| sub.stable_id.as_deref())
        .collect();
    let mut free = (1u32..)
        .map(|n| format!("{PLAN_ID_PREFIX}{n:03}"))
        .filter(|id| !used.contains(id.as_str()));
    std::array::from_fn(|_| free.next().unwrap_or_default())
}

fn first_plan(taken_slugs: &[String], [first, second]: &[String; 2]) -> String {
    let taken = |slug: &str| taken_slugs.iter().any(|s| s == slug);
    let slug = std::iter::once(EXAMPLE_SLUG.to_string())
        .chain((2u32..).map(|n| format!("{EXAMPLE_SLUG}-{n}")))
        .find(|slug| !taken(slug))
        .unwrap_or_default();
    format!(
        "No plan is stored in this project. 1. Save one: handoff_doc_save(slug=\"{slug}\", \
         title=\"Roadmap\", doc_type=\"plan\", layer=\"requirement\", \
         body=\"# Roadmap\\n\\n## {first} First step\\n- order: 1\\n\\n\
         ## {second} Second step\\n- order: 2\\n\"). 2. Put each task on its step: \
         {}. 3. Call handoff_roadmap(action=\"next\") again.",
        link_call(first)
    )
}

fn link_call(item: &str) -> String {
    format!("handoff_update_task(task={{\"id\": \"<task id>\", \"plan_items\": [\"{item}\"]}})")
}

/// Why a plan document has no plan item.
fn reason(roadmap: &Roadmap, doc: &DocMetadata) -> String {
    let duplicates: Vec<&str> = sub_items(doc)
        .filter(|sub| sub.category != CHECK_CATEGORY)
        .filter_map(|sub| sub.stable_id.as_deref())
        .filter(|id| roadmap.duplicate_ids.iter().any(|d| d == id))
        .collect();
    if !duplicates.is_empty() {
        format!(
            "its item ids ({}) are also used by another item",
            listed(&duplicates)
        )
    } else if doc.layer.is_none() {
        "no `layer`".to_string()
    } else {
        format!("no \"## {PLAN_ID_PREFIX}001 <title>\" headings")
    }
}

fn not_usable(roadmap: &Roadmap, doc: &DocMetadata, others: &[&DocMetadata], item: &str) -> String {
    let (slug, id) = (&doc.slug, &doc.id);
    let mut text = format!(
        "Plan document \"{slug}\" has no plan items, so it is not used: {}. Read it with \
         handoff_doc_get(doc_id=\"{id}\"), then save it again with \
         handoff_doc_save(doc_id=\"{id}\", layer=\"requirement\", \
         body=\"<the whole document, one '## {item} <title>' section with '- order: 1' per \
         step>\"). Then put each task on its step: {}.",
        reason(roadmap, doc),
        link_call(item)
    );
    if !others.is_empty() {
        let slugs: Vec<&str> = others.iter().map(|d| d.slug.as_str()).collect();
        text.push_str(&format!(
            " Other plan documents without plan items: {}.",
            listed(&slugs)
        ));
    }
    text
}

fn all_finished(roadmap: &Roadmap, unused: &[&DocMetadata]) -> String {
    let slugs: Vec<&str> = roadmap.plans.iter().map(|p| p.slug.as_str()).collect();
    let mut text = format!(
        "Every stored plan is finished or closed: {}. Name one in `selector` to look at it, or \
         save a new plan with handoff_doc_save(doc_type=\"plan\", layer=\"requirement\") when \
         the user wants more work planned.",
        listed(&slugs)
    );
    // It may be the new plan, saved in a way that left it out.
    if let Some(doc) = unused.first() {
        text.push_str(&format!(
            " Plan document \"{}\" (doc_id {}) has no plan items, so it is not used: {}.",
            doc.slug,
            doc.id,
            reason(roadmap, doc)
        ));
    }
    text
}

fn listed(names: &[&str]) -> String {
    let shown = names[..names.len().min(NAMES_MAX)].join(", ");
    match names.len().checked_sub(NAMES_MAX) {
        Some(more) if more > 0 => format!("{shown} and {more} more"),
        _ => shown,
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixture::*;
    use super::*;

    #[test]
    fn a_long_list_of_plans_is_cut() {
        let docs: Vec<DocMetadata> = (1..=12)
            .map(|n| {
                plan(
                    &format!("p{n:02}"),
                    "P",
                    &[&format!("PL-{n:03} x | stage=tested")],
                )
            })
            .collect();
        let roadmap = roadmap(&docs, &[], "");
        let text = next_step(&roadmap, &docs, &[]);
        assert!(text.contains("p10 and 2 more."), "{text}");
        assert!(!text.contains("p11"), "{text}");
    }

    #[test]
    fn the_newest_unusable_plan_is_the_one_explained() {
        let mut old = plan("old", "Old", &[]);
        let mut new = plan("new", "New", &[]);
        old.updated_at = "2026-01-01T00:00:00Z".to_string();
        new.updated_at = "2026-02-01T00:00:00Z".to_string();
        let docs = [old, new];
        let text = next_step(&roadmap(&docs, &[], ""), &docs, &[]);
        assert!(text.starts_with("Plan document \"new\""), "{text}");
        assert!(
            text.ends_with("Other plan documents without plan items: old."),
            "{text}"
        );
    }

    #[test]
    fn a_taken_slug_is_counted_up() {
        let taken = [EXAMPLE_SLUG.to_string(), format!("{EXAMPLE_SLUG}-2")];
        let text = next_step(&Roadmap::default(), &[], &taken);
        assert!(text.contains("slug=\"roadmap-3\""), "{text}");
    }
}
