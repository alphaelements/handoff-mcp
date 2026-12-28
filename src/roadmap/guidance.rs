//! The guidance a plan document gives beside its items (SPEC-RMAP-011): the
//! sections under a heading that is not a plan item and whose first bullet
//! list says `- section: rules|decisions|stop|done`. Pure: callers read the
//! document body and pass the ids of its plan items.

use std::collections::HashSet;

use crate::storage::docs::split::collect_all_heading_bounds;

/// Attribute key that makes a heading a section of guidance.
const SECTION_KEY: &str = "section";
/// Markers a bullet line can start with.
const BULLETS: [&str; 3] = ["- ", "* ", "+ "];

/// What a section of guidance is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionKind {
    Rules,
    Decisions,
    Stop,
    Done,
}

impl SectionKind {
    fn named(value: &str) -> Option<Self> {
        match value {
            "rules" => Some(Self::Rules),
            "decisions" => Some(Self::Decisions),
            "stop" => Some(Self::Stop),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

/// One section, without its heading line and its `- section:` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub kind: SectionKind,
    pub body: String,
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

/// The kind named in the first bullet list under a heading, and the byte
/// range of that line within `text` (the text below the heading line). The
/// same position rule as for the attributes of a plan item.
fn attribute_line(text: &str) -> Option<(SectionKind, std::ops::Range<usize>)> {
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
            return SectionKind::named(value).map(|kind| (kind, range));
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

struct Heading {
    start: usize,
    /// Start of the line after the heading.
    body: usize,
    level: u8,
    item: bool,
    section: Option<(SectionKind, std::ops::Range<usize>)>,
}

/// The sections of `body`, in document order.
pub fn sections(body: &str, item_ids: &HashSet<&str>) -> Vec<Section> {
    let bounds = collect_all_heading_bounds(body);
    let headings: Vec<Heading> = bounds
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let next = bounds.get(i + 1).map_or(body.len(), |n| n.start);
            let below = body[h.start..]
                .find('\n')
                .map_or(body.len(), |at| h.start + at + 1)
                .min(next);
            let item = names_item(&h.text, item_ids);
            let section = (!item)
                .then(|| attribute_line(&body[below..next]))
                .flatten()
                .map(|(kind, line)| (kind, below + line.start..below + line.end));
            Heading {
                start: h.start,
                body: below,
                level: h.level,
                item,
                section,
            }
        })
        .collect();

    headings
        .iter()
        .enumerate()
        .filter_map(|(i, heading)| {
            let (kind, _) = heading.section.as_ref()?;
            let end = headings[i + 1..]
                .iter()
                .find(|h| h.item || h.level <= heading.level)
                .map_or(body.len(), |h| h.start);
            // Its own attribute line and those of the sections inside it.
            let mut text = String::new();
            let mut from = heading.body;
            for (_, line) in headings[i..].iter().filter_map(|h| h.section.as_ref()) {
                if line.start >= end {
                    break;
                }
                text.push_str(&body[from..line.start]);
                from = line.end;
            }
            text.push_str(&body[from..end]);
            Some(Section {
                kind: *kind,
                body: text.trim().to_string(),
            })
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
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
