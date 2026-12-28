//! The guidance a plan document gives beside its items (SPEC-RMAP-011): the
//! sections under a heading that is not a plan item and whose first bullet
//! list says `- section: rules|decisions|stop|done`, and how much of them one
//! answer holds. Pure: callers read the document body and pass the ids of its
//! plan items.

use std::collections::HashSet;
use std::ops::Range;

use serde_json::{json, Map, Value};

use super::PLAN_DOC_TYPE;
use crate::storage::docs::split::collect_all_heading_bounds;
use crate::storage::docs::{DocMetadata, SectionIndex};

/// Attribute key that makes a heading a section of guidance.
const SECTION_KEY: &str = "section";
/// What stands between two sections of one kind.
const SEPARATOR: &str = "\n\n";
/// Markers a bullet line can start with.
const BULLETS: [&str; 3] = ["- ", "* ", "+ "];
/// Bytes of guidance text one answer holds over all its plans.
pub const MAX_BYTES: usize = 8 * 1024;
/// The kinds that are cut to stay within [`MAX_BYTES`], in the order they are
/// cut: the rules are followed throughout the work, so they stay longest.
/// `stop` is never cut.
const CUT_ORDER: [SectionKind; 3] = [
    SectionKind::Decisions,
    SectionKind::Done,
    SectionKind::Rules,
];
/// Code of the warning about a `- section:` value that names no kind.
const UNKNOWN_SECTION_WARNING: &str = "UNKNOWN_PLAN_SECTION";

/// What a section of guidance is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionKind {
    Rules,
    Decisions,
    Stop,
    Done,
}

impl SectionKind {
    /// Every kind, in the order they are answered.
    const ALL: [Self; 4] = [Self::Rules, Self::Decisions, Self::Stop, Self::Done];

    /// The value of the attribute line, and the key of the text in an answer.
    fn name(self) -> &'static str {
        match self {
            Self::Rules => "rules",
            Self::Decisions => "decisions",
            Self::Stop => "stop",
            Self::Done => "done",
        }
    }

    fn named(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == value)
    }
}

/// One section, without its heading line and its `- section:` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub kind: SectionKind,
    pub body: String,
    /// The bytes of the document body from its heading to its end.
    pub span: Range<usize>,
}

/// The value of a `- section: <value>` bullet line.
fn section_value(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let content = BULLETS.iter().find_map(|b| line.strip_prefix(b))?;
    let (key, value) = content.split_once(':')?;
    (key.trim() == SECTION_KEY).then(|| value.trim())
}

fn is_bullet(line: &str) -> bool {
    let line = line.trim_start();
    BULLETS.iter().any(|b| line.starts_with(b))
}

/// The `section` value in the first bullet list under a heading, and the byte
/// range of that line within `text` (the text below the heading line). The
/// same position rule as for the attributes of a plan item.
fn attribute_line(text: &str) -> Option<(&str, Range<usize>)> {
    let mut offset = 0;
    let mut in_list = false;
    for line in text.split_inclusive('\n') {
        let range = offset..offset + line.len();
        offset = range.end;
        if !is_bullet(line) {
            if !in_list && line.trim().is_empty() {
                continue;
            }
            return None;
        }
        in_list = true;
        if let Some(value) = section_value(line) {
            return Some((value, range));
        }
    }
    None
}

/// Whether a heading names one of the plan's items: its id, followed by
/// nothing that would make it a longer id.
fn names_item(heading: &str, item_ids: &HashSet<&str>) -> bool {
    item_ids.iter().any(|id| {
        heading
            .strip_prefix(id)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-'))
    })
}

struct Heading<'a> {
    text: String,
    start: usize,
    /// Start of the line after the heading.
    body: usize,
    level: u8,
    item: bool,
    /// The `section` value under it and the bytes of that line; never of a
    /// plan item.
    attribute: Option<(&'a str, Range<usize>)>,
}

impl Heading<'_> {
    /// The kind it is a section of and the bytes of its attribute line.
    fn section(&self) -> Option<(SectionKind, Range<usize>)> {
        let (value, line) = self.attribute.as_ref()?;
        SectionKind::named(value).map(|kind| (kind, line.clone()))
    }
}

fn headings<'a>(body: &'a str, item_ids: &HashSet<&str>) -> Vec<Heading<'a>> {
    let bounds = collect_all_heading_bounds(body);
    bounds
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let next = bounds.get(i + 1).map_or(body.len(), |n| n.start);
            let below = body[h.start..]
                .find('\n')
                .map_or(body.len(), |at| h.start + at + 1)
                .min(next);
            let item = names_item(&h.text, item_ids);
            let attribute = (!item)
                .then(|| attribute_line(&body[below..next]))
                .flatten()
                .map(|(value, line)| (value, below + line.start..below + line.end));
            Heading {
                text: h.text.clone(),
                start: h.start,
                body: below,
                level: h.level,
                item,
                attribute,
            }
        })
        .collect()
}

/// The sections of `body`, in document order.
pub fn sections(body: &str, item_ids: &HashSet<&str>) -> Vec<Section> {
    let headings = headings(body, item_ids);
    headings
        .iter()
        .enumerate()
        .filter_map(|(i, heading)| {
            let (kind, _) = heading.section()?;
            let end = headings[i + 1..]
                .iter()
                .find(|h| h.item || h.level <= heading.level)
                .map_or(body.len(), |h| h.start);
            // Its own attribute line and those of the sections inside it.
            let mut text = String::new();
            let mut from = heading.body;
            for (_, line) in headings[i..].iter().filter_map(Heading::section) {
                if line.start >= end {
                    break;
                }
                text.push_str(&body[from..line.start]);
                from = line.end;
            }
            text.push_str(&body[from..end]);
            Some(Section {
                kind,
                body: text.trim().to_string(),
                span: heading.start..end,
            })
        })
        .collect()
}

/// The ids of the items of a plan document, which are never sections.
pub fn item_ids(doc: &DocMetadata) -> HashSet<&str> {
    doc.verification
        .iter()
        .flat_map(|v| &v.items)
        .flat_map(|item| &item.sub_items)
        .filter_map(|sub| sub.stable_id.as_deref())
        .collect()
}

/// One warning for each heading of a plan document whose `section` value names
/// no kind, so that its text is left out of the guidance. Nothing for another
/// document, where the line means nothing.
pub fn unknown_section_warnings(doc: &DocMetadata, body: &str) -> Vec<String> {
    if doc.doc_type != PLAN_DOC_TYPE {
        return Vec::new();
    }
    let known = SectionKind::ALL.map(SectionKind::name).join(", ");
    headings(body, &item_ids(doc))
        .iter()
        .filter(|heading| heading.section().is_none())
        .filter_map(|heading| {
            let (value, _) = heading.attribute.as_ref()?;
            Some(format!(
                "Warning [{UNKNOWN_SECTION_WARNING}]: plan '{}', heading \"{}\": \"- section: \
                 {value}\" is not one of {known}, so its text is not part of the guidance.",
                doc.slug, heading.text
            ))
        })
        .collect()
}

/// The sections of one kind as one text.
pub fn joined(sections: &[Section], kind: SectionKind) -> String {
    sections
        .iter()
        .filter(|s| s.kind == kind)
        .map(|s| s.body.as_str())
        .collect::<Vec<_>>()
        .join(SEPARATOR)
}

/// The texts of one plan as far as they fit into an answer.
#[derive(Debug, Default, PartialEq, Eq)]
struct Fitted {
    /// One per kind, as [`SectionKind::ALL`] orders them.
    texts: [String; SectionKind::ALL.len()],
    /// The sections whose text is not all there: the kind, and the bytes of
    /// the document body the section covers.
    cut: Vec<(SectionKind, Range<usize>)>,
}

/// The largest length up to `len` that does not split a character of `text`.
fn char_floor(text: &str, len: usize) -> usize {
    let mut len = len.min(text.len());
    while !text.is_char_boundary(len) {
        len -= 1;
    }
    len
}

/// The sections of `kind` that reach past the first `kept` bytes of their
/// joined text.
fn beyond(sections: &[Section], kind: SectionKind, kept: usize) -> Vec<Range<usize>> {
    let mut start = 0;
    let mut out = Vec::new();
    for section in sections.iter().filter(|s| s.kind == kind) {
        let end = start + section.body.len();
        if end > kept && !section.body.is_empty() {
            out.push(section.span.clone());
        }
        start = end + SEPARATOR.len();
    }
    out
}

/// The texts of the plans, cut so that together they hold [`MAX_BYTES`] unless
/// `stop` alone holds more. A kind is cut in every plan before the next one is
/// touched, and a plan later in the scope before an earlier one.
fn fit(plans: &[&[Section]]) -> Vec<Fitted> {
    let mut fitted: Vec<Fitted> = plans
        .iter()
        .map(|sections| Fitted {
            texts: SectionKind::ALL.map(|kind| joined(sections, kind)),
            cut: Vec::new(),
        })
        .collect();
    let total: usize = fitted.iter().flat_map(|f| &f.texts).map(String::len).sum();
    let mut excess = total.saturating_sub(MAX_BYTES);
    for kind in CUT_ORDER {
        for (plan, sections) in fitted.iter_mut().zip(plans).rev() {
            let text = &mut plan.texts[kind as usize];
            if excess == 0 || text.is_empty() {
                continue;
            }
            let kept = char_floor(text, text.len().saturating_sub(excess));
            excess = excess.saturating_sub(text.len() - kept);
            text.truncate(kept);
            plan.cut
                .extend(beyond(sections, kind, kept).into_iter().map(|s| (kind, s)));
        }
    }
    fitted
}

/// The numbers of the document sections that hold the bytes `span`, as
/// `handoff_doc_get(format: "section")` takes them.
fn holding<'a>(
    index: &'a [SectionIndex],
    span: &'a Range<usize>,
) -> impl Iterator<Item = usize> + 'a {
    index
        .iter()
        .filter(|s| s.byte_offset < span.end && s.byte_offset + s.byte_length > span.start)
        .map(|s| s.seq)
}

/// What is given of one plan.
pub struct PlanSections<'a> {
    pub doc: &'a DocMetadata,
    pub sections: &'a [Section],
}

/// The document sections to read for the `cut` texts, each named once. Without
/// a section index (mixed line endings) the entry has no `seq`: the cut is
/// still announced, and the whole document is what there is to read.
fn truncated_sections(doc: &DocMetadata, cut: &[(SectionKind, Range<usize>)]) -> Vec<Value> {
    let mut named = HashSet::new();
    let mut out = Vec::new();
    for (kind, span) in cut {
        let mut seqs: Vec<Option<usize>> = holding(&doc.sections, span).map(Some).collect();
        if seqs.is_empty() {
            seqs.push(None);
        }
        for seq in seqs {
            if !named.insert((*kind as usize, seq)) {
                continue;
            }
            let mut entry = json!({ "section": kind.name(), "doc_id": doc.id });
            if let Some(seq) = seq {
                entry["seq"] = json!(seq);
            }
            out.push(entry);
        }
    }
    out
}

/// The `guidance` of an answer: one entry per plan that has any, in the order
/// given. An entry whose text was cut names, in `truncated_sections`, the
/// document sections to read for all of it.
pub fn answer(plans: &[PlanSections<'_>]) -> Vec<Value> {
    let sections: Vec<&[Section]> = plans.iter().map(|p| p.sections).collect();
    plans
        .iter()
        .zip(fit(&sections))
        .filter(|(_, fitted)| !fitted.cut.is_empty() || fitted.texts.iter().any(|t| !t.is_empty()))
        .map(|(plan, fitted)| {
            let mut entry = Map::new();
            entry.insert("doc_id".to_string(), json!(plan.doc.id));
            for (kind, text) in SectionKind::ALL.into_iter().zip(fitted.texts) {
                entry.insert(kind.name().to_string(), Value::String(text));
            }
            let cut = truncated_sections(plan.doc, &fitted.cut);
            if !cut.is_empty() {
                entry.insert("truncated_sections".to_string(), Value::Array(cut));
            }
            Value::Object(entry)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::docs::split::{compute_sections, split};

    fn read(body: &str) -> Vec<(SectionKind, String)> {
        let items = HashSet::from(["PL-001", "PL-002"]);
        sections(body, &items)
            .into_iter()
            .map(|s| (s.kind, s.body))
            .collect()
    }

    fn one(kind: SectionKind, body: &str) -> Vec<(SectionKind, String)> {
        vec![(kind, body.to_string())]
    }

    #[test]
    fn a_section_is_found_by_the_attribute_line_under_its_heading() {
        use SectionKind::{Decisions, Done, Rules, Stop};
        for (body, expected) in [
            (
                "## Rules\n\n- section: rules\n\nKeep it small.\n",
                one(Rules, "Keep it small."),
            ),
            (
                "## D\n- section: decisions\n- other: kept\n",
                one(Decisions, "- other: kept"),
            ),
            (
                "## S\n\n- priority: P1\n- section:   stop  \nAsk first.",
                one(Stop, "- priority: P1\nAsk first."),
            ),
            (
                "## E\n* section: done\n\nAll green.\n",
                one(Done, "All green."),
            ),
            (
                "## R\r\n\r\n- section: rules\r\n\r\nLine.\r\n",
                one(Rules, "Line."),
            ),
        ] {
            assert_eq!(read(body), expected, "{body:?}");
        }
    }

    #[test]
    fn a_line_elsewhere_names_no_section() {
        for body in [
            // Not the first block under the heading.
            "## A\n\nProse first.\n\n- section: rules\n",
            "## A\n\n- one\n\n- section: rules\n",
            // Inside a code block, or before any heading.
            "## A\n\n```\n- section: rules\n```\n",
            "## A\n\n```md\n## B\n- section: rules\n```\n",
            "- section: rules\n\ntext\n",
            // Unknown values.
            "## A\n- section: Rules\n",
            "## A\n- section: later\n",
            "## A\n- section:\n",
            // A plan item is never a section.
            "### PL-001 Item\n- section: rules\n",
            "### PL-001: Item\n- section: stop\n",
            "### PL-001\n- section: stop\n",
        ] {
            assert_eq!(read(body), [], "{body:?}");
        }
    }

    /// An id that only starts like a plan item's is an ordinary heading.
    #[test]
    fn a_heading_with_another_id_is_a_section() {
        for heading in ["PL-0011 Notes", "PL-001-AC1 Notes", "About PL-001"] {
            let body = format!("## {heading}\n- section: rules\nx\n");
            assert_eq!(read(&body), one(SectionKind::Rules, "x"), "{heading}");
        }
    }

    #[test]
    fn a_section_ends_at_a_heading_of_its_level_or_at_a_plan_item() {
        let body = "## How\n- section: rules\nTop.\n\n### Parallel\n\nSub.\n\n## Next\nnot it\n";
        assert_eq!(
            read(body),
            one(SectionKind::Rules, "Top.\n\n### Parallel\n\nSub.")
        );
        let body = "### How\n- section: rules\nTop.\n## Higher\nnot it\n";
        assert_eq!(read(body), one(SectionKind::Rules, "Top."));
        // A plan item ends it even when it is nested deeper.
        let body = "## How\n- section: stop\nTop.\n\n#### PL-002 Item\n\nnot it\n";
        assert_eq!(read(body), one(SectionKind::Stop, "Top."));
    }

    #[test]
    fn sections_of_one_kind_are_joined_in_document_order() {
        let body = "## A\n- section: rules\none\n## B\n- section: stop\nhalt\n\
                    ## C\n- section: rules\ntwo\n";
        let items = HashSet::new();
        let found = sections(body, &items);
        assert_eq!(joined(&found, SectionKind::Rules), "one\n\ntwo");
        assert_eq!(joined(&found, SectionKind::Stop), "halt");
        assert_eq!(joined(&found, SectionKind::Done), "");
    }

    /// A nested section's own attribute line is not part of the outer text.
    #[test]
    fn attribute_lines_are_left_out_of_every_body() {
        let body = "## A\n- section: rules\none\n### B\n- section: stop\nhalt\n";
        assert_eq!(
            read(body),
            [
                (SectionKind::Rules, "one\n### B\nhalt".to_string()),
                (SectionKind::Stop, "halt".to_string()),
            ]
        );
    }

    fn part(kind: SectionKind, body: &str, at: usize) -> Section {
        Section {
            kind,
            body: body.to_string(),
            span: at..at + 1,
        }
    }

    fn lengths(fitted: &Fitted) -> Vec<usize> {
        fitted.texts.iter().map(String::len).collect()
    }

    #[test]
    fn texts_within_the_limit_are_whole() {
        let sections = [part(SectionKind::Rules, &"r".repeat(MAX_BYTES), 0)];
        let fitted = fit(&[&sections]);
        assert_eq!(lengths(&fitted[0]), [MAX_BYTES, 0, 0, 0]);
        assert_eq!(fitted[0].cut, []);
        assert_eq!(fit(&[]), []);
    }

    /// The later plan of the scope loses its text first, and a kind is cut in
    /// every plan before the next one.
    #[test]
    fn a_later_plan_is_cut_first_and_one_kind_before_the_next() {
        use SectionKind::{Decisions, Done, Rules};
        let plan = [
            part(Rules, &"r".repeat(3000), 0),
            part(Decisions, &"c".repeat(1000), 1),
            part(Done, &"d".repeat(2000), 2),
        ];
        let fitted = fit(&[&plan, &plan]);
        // 12000 bytes, 3808 too many: both decisions, then the done of the
        // second plan; no rules.
        assert_eq!(lengths(&fitted[0]), [3000, 0, 0, 2000]);
        assert_eq!(lengths(&fitted[1]), [3000, 0, 0, 192]);
        assert_eq!(fitted[0].cut, [(Decisions, 1..2)]);
        assert_eq!(fitted[1].cut, [(Decisions, 1..2), (Done, 2..3)]);
    }

    #[test]
    fn only_the_sections_reaching_past_the_cut_are_named() {
        use SectionKind::Rules;
        let sections = [
            part(Rules, &"a".repeat(4000), 0),
            part(Rules, "", 1),
            part(Rules, &"b".repeat(5000), 2),
            part(Rules, &"c".repeat(4000), 3),
        ];
        let fitted = fit(&[&sections]);
        assert_eq!(fitted[0].texts[0].len(), MAX_BYTES);
        assert_eq!(fitted[0].cut, [(Rules, 2..3), (Rules, 3..4)]);
    }

    #[test]
    fn a_character_is_never_split() {
        for before in 0..4 {
            let sections = [
                part(SectionKind::Stop, &"s".repeat(MAX_BYTES - before), 0),
                part(SectionKind::Rules, "\u{1F600}\u{1F600}", 1),
            ];
            let fitted = fit(&[&sections]);
            assert_eq!(fitted[0].texts[0], "", "{before}");
            assert_eq!(fitted[0].cut, [(SectionKind::Rules, 1..2)], "{before}");
        }
        assert_eq!(char_floor("aあ", 3), 1);
        assert_eq!(char_floor("aあ", 4), 4);
        assert_eq!(char_floor("aあ", 9), 4);
    }

    #[test]
    fn a_span_covers_the_section_from_its_heading_to_its_end() {
        let body = "# P\n\n## How\n- section: rules\none\n\n### Sub\n\ntwo\n\n## Next\n";
        let found = sections(body, &HashSet::new());
        assert_eq!(
            &body[found[0].span.clone()],
            "## How\n- section: rules\none\n\n### Sub\n\ntwo\n\n"
        );
    }

    #[test]
    fn a_value_that_names_no_kind_is_warned_about() {
        let body = "## A\n- section: Rules\n## B\n- section:\n## C\n- section: stop\n\
                    ## D\n\n```\n- section: later\n```\n### PL-001 Item\n- section: later\n";
        let mut doc = DocMetadata::new(
            "doc-1".to_string(),
            "plan".to_string(),
            "Plan".to_string(),
            "spec".to_string(),
            "2026-01-01T00:00:00Z".to_string(),
        );
        assert_eq!(unknown_section_warnings(&doc, body), Vec::<String>::new());
        doc.doc_type = PLAN_DOC_TYPE.to_string();
        // Without items the heading of `PL-001` is a section like any other.
        let found = unknown_section_warnings(&doc, body);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(
            found[0],
            "Warning [UNKNOWN_PLAN_SECTION]: plan 'plan', heading \"A\": \"- section: Rules\" \
             is not one of rules, decisions, stop, done, so its text is not part of the guidance."
        );
        assert!(found[1].contains("heading \"B\""), "{}", found[1]);
    }

    /// A section split over several document sections names each of them once,
    /// and not the one that starts where it ends.
    #[test]
    fn a_cut_section_names_every_document_section_that_holds_it() {
        let long = "x".repeat(MAX_BYTES);
        let body = format!(
            "# P\n\n## How\n- section: rules\n{long}\n\n### One\n- section: rules\na\n\n\
             ### Two\n\nb\n\n## Next\n\nc\n"
        );
        let mut doc = DocMetadata::new(
            "doc-1".to_string(),
            "p".to_string(),
            "P".to_string(),
            PLAN_DOC_TYPE.to_string(),
            "2026-01-01T00:00:00Z".to_string(),
        );
        doc.sections = compute_sections(&split(&body, 3).expect("split"), false);
        let found = sections(&body, &HashSet::new());
        let got = answer(&[PlanSections {
            doc: &doc,
            sections: &found,
        }]);
        let named: Vec<&str> = got[0]["truncated_sections"]
            .as_array()
            .expect("cut")
            .iter()
            .map(|cut| {
                let seq = cut["seq"].as_u64().expect("seq") as usize;
                doc.sections[seq].heading.as_str()
            })
            .collect();
        assert_eq!(named, ["How", "One", "Two"]);
    }

    /// A document that cannot be split into sections still says what was cut.
    #[test]
    fn a_cut_is_announced_without_a_section_index() {
        let doc = DocMetadata::new(
            "doc-1".to_string(),
            "p".to_string(),
            "P".to_string(),
            PLAN_DOC_TYPE.to_string(),
            "2026-01-01T00:00:00Z".to_string(),
        );
        let found = [part(SectionKind::Rules, &"r".repeat(MAX_BYTES + 1), 0)];
        let got = answer(&[PlanSections {
            doc: &doc,
            sections: &found,
        }]);
        assert_eq!(
            got[0]["truncated_sections"],
            json!([{ "section": "rules", "doc_id": "doc-1" }])
        );
    }
}
