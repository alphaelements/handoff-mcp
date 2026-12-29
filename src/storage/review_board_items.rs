//! Item listing for the User Review Board (`.handoff/review_board.md`).
//!
//! The file layout (owned by [`super::review_board`]) is a plain Markdown
//! file: `##` headings are categories and `###` headings are items. This
//! module turns that layout into [`ReviewItem`]s for `handoff_review_list`.
//! It is read-only and never touches the file.
//!
//! There is deliberately no scanner here: items are located by
//! [`super::review_section::index_sections`] and parsed by
//! [`super::review_section::parse_item`], the same code `handoff_review_read`
//! and `handoff_review_update` use. List and read therefore cannot disagree on
//! an item's status, memo or attributes, however a hand-edited board looks.
//!
//! [`ReviewStatus`] and [`ReviewItem`] are the shared item types; all readers
//! use [`detect_status`] so the answered/pending rule is defined once.

use anyhow::{bail, Result};
use serde::Serialize;
use serde_json::Number;

use super::review_board::DECISION_ITEM_TYPE;
use super::review_scan::{fenced_flags, task_list_line, CONFIRMATION_LABEL};
use super::review_section::{index_sections, parse_item, ReviewSection};

/// Review state of an item.
///
/// `Resolved` items are moved to the decisions file, so parsing
/// `review_board.md` never produces it; it exists so the filter vocabulary
/// and the answer/resolve tools share one enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewStatus {
    Pending,
    Answered,
    Resolved,
}

impl ReviewStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ReviewStatus::Pending => "pending",
            ReviewStatus::Answered => "answered",
            ReviewStatus::Resolved => "resolved",
        }
    }

    /// Parses a user-facing status name. Errors list the accepted values so a
    /// misspelled filter is not silently read as "no filter".
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "pending" => Ok(ReviewStatus::Pending),
            "answered" => Ok(ReviewStatus::Answered),
            "resolved" => Ok(ReviewStatus::Resolved),
            other => bail!("Invalid status '{other}': expected one of pending, answered, resolved"),
        }
    }
}

/// One `###` item parsed from the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewItem {
    /// Stable id (`R-001`) from the heading comment; `None` for a heading a
    /// user typed by hand without one.
    pub id: Option<String>,
    pub title: String,
    pub status: ReviewStatus,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub date: Option<String>,
    pub task_id: Option<String>,
    pub doc_id: Option<String>,
    /// Structured-template kind (FR-RB-102); `None` when the line is absent.
    pub item_type: Option<String>,
    /// Image comparison attributes (RB-011), as [`ReviewSection`] reads them.
    pub expected_image: Option<String>,
    pub actual_image: Option<String>,
    pub diff_image: Option<String>,
    pub similarity_pct: Option<Number>,
    pub threshold: Option<Number>,
    /// Text of the enclosing `##` heading; `None` before the first one.
    pub category: Option<String>,
    /// The item contains a Markdown image link outside code fences.
    pub has_images: bool,
    /// The item's own checkbox (`- [x] 確認済み`) is checked.
    pub checkbox_checked: bool,
    /// Text the user wrote after `メモ:` (trimmed; empty when none).
    pub memo: String,
    /// What a decision recommends and whether the user picked it.
    pub recommendation: Recommendation,
}

impl ReviewItem {
    /// The item carries both the expected and the actual image, the pair the
    /// compare view needs. The other comparison attributes alone do not
    /// count, and the Markdown image links of `has_images` are unrelated.
    pub fn has_comparison(&self) -> bool {
        self.expected_image.is_some() && self.actual_image.is_some()
    }
}

/// The status rule shared by every reader: an item is `Answered` when its
/// confirmation checkbox is checked or its memo has content, and a `decision`
/// item also when at least one of its choices is ticked (see
/// [`selected_choices`]). Otherwise it is `Pending`.
pub fn detect_status(
    item_type: Option<&str>,
    body: &str,
    checkbox_checked: bool,
    memo: &str,
) -> ReviewStatus {
    let chose = item_type == Some(DECISION_ITEM_TYPE) && !selected_choices(body).is_empty();
    if checkbox_checked || !memo.trim().is_empty() || chose {
        ReviewStatus::Answered
    } else {
        ReviewStatus::Pending
    }
}

/// The recommendation of a decision (SPEC-RMAP-014), as every reader reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Recommendation {
    /// The `- recommended:` line; `None` when absent.
    pub recommended: Option<String>,
    /// `- provisional: true`: the work goes on with `recommended`.
    pub provisional: bool,
    /// See [`recommended_selected`].
    pub recommended_selected: Option<bool>,
}

impl Recommendation {
    /// The item neither recommends a choice nor is provisional.
    pub fn is_unset(&self) -> bool {
        self.recommended.is_none() && !self.provisional
    }
}

/// A task-list line of an item body that offers a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice<'a> {
    pub checked: bool,
    pub text: &'a str,
}

/// Why a recommendation does not name one choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceMismatch {
    Unknown,
    Ambiguous,
}

impl std::fmt::Display for ChoiceMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unknown => "no choice",
            Self::Ambiguous => "more than one choice",
        })
    }
}

/// The position of the choice `recommended` names: the one equal to it, else
/// the only one starting with it, so a short name such as "Option A" works.
pub fn match_choice(choices: &[&str], recommended: &str) -> Result<usize, ChoiceMismatch> {
    let recommended = recommended.trim();
    let matching = |matches: &dyn Fn(&str) -> bool| -> Vec<usize> {
        (0..choices.len())
            .filter(|&i| matches(choices[i]))
            .collect()
    };
    let mut found = matching(&|c| c == recommended);
    if found.is_empty() {
        found = matching(&|c| c.starts_with(recommended));
    }
    match found[..] {
        [index] => Ok(index),
        [] => Err(ChoiceMismatch::Unknown),
        _ => Err(ChoiceMismatch::Ambiguous),
    }
}

/// `true` when the recommended choice and no other is ticked, `false` when
/// something else is ticked. `None` when nothing is ticked, and when
/// `recommended` names no single choice (any more): the answer cannot be
/// compared then, so the reader has to ask instead of taking it as a rejection.
pub fn recommended_selected(choices: &[Choice<'_>], recommended: &str) -> Option<bool> {
    let ticked: Vec<usize> = (0..choices.len()).filter(|&i| choices[i].checked).collect();
    if ticked.is_empty() {
        return None;
    }
    let texts: Vec<&str> = choices.iter().map(|c| c.text).collect();
    let index = match_choice(&texts, recommended).ok()?;
    Some(ticked == [index])
}

/// An unanswered provisional decision, as `handoff_release_check` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingDecision {
    pub id: Option<String>,
    pub title: String,
    pub task_id: Option<String>,
}

impl ReviewItem {
    /// The work goes on with the recommendation and the user has not answered.
    fn is_pending_provisional(&self) -> bool {
        self.recommendation.provisional && self.status == ReviewStatus::Pending
    }
}

/// The provisional decisions of a board the user has not answered, in file
/// order.
pub fn pending_provisional(text: &str) -> Vec<PendingDecision> {
    parse_items(text)
        .into_iter()
        .filter(ReviewItem::is_pending_provisional)
        .map(|item| PendingDecision {
            id: item.id,
            title: item.title,
            task_id: item.task_id,
        })
        .collect()
}

/// Parses every `###` item of a board in file order.
///
/// Sections come from [`index_sections`] and each one is read by
/// [`parse_item`], the same code `handoff_review_read` uses, so list and read
/// can never disagree about an item.
pub fn parse_items(text: &str) -> Vec<ReviewItem> {
    index_sections(text)
        .iter()
        .map(|span| ReviewItem::from(parse_item(&text[span.start..span.end], span)))
        .collect()
}

/// Longest `answer_summary`, counted in Unicode characters so Japanese text
/// is never cut inside a character.
pub const ANSWER_SUMMARY_MAX_CHARS: usize = 100;

/// `answer_summary` of `load_context` for an answered item: the first
/// [`ANSWER_SUMMARY_MAX_CHARS`] characters of the memo, or `checked` when the
/// item is answered by ticking alone (its checkbox, or a `decision` item's
/// choice, which `selected` names).
pub fn answer_summary(item: &ReviewItem) -> String {
    if item.memo.trim().is_empty() {
        "checked".to_string()
    } else {
        item.memo.chars().take(ANSWER_SUMMARY_MAX_CHARS).collect()
    }
}

/// An answered item as listed in `handoff_load_context`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnsweredItem {
    pub id: Option<String>,
    pub title: String,
    pub answer_summary: String,
    /// Text of the checked choices of the item body, in body order
    /// (see [`selected_choices`]).
    pub selected: Vec<String>,
    /// The memo as written (trimmed; empty when none).
    pub memo: String,
    pub item_type: Option<String>,
    pub task_id: Option<String>,
    pub doc_id: Option<String>,
    /// `recommended`, `provisional` and `recommended_selected`; all three are
    /// absent when the item recommends nothing.
    #[serde(flatten)]
    pub recommendation: Option<Recommendation>,
    /// `selected` / `memo` / `recommended` were cut by
    /// [`BoardSummary::compacted`]. Absent
    /// from the JSON when nothing was cut.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

impl AnsweredItem {
    /// A copy whose free text (`selected` first, then `memo`, then
    /// `recommended`) fits `max_chars` Unicode characters together; the short
    /// fields are kept.
    fn with_text_limit(&self, max_chars: usize) -> AnsweredItem {
        let mut remaining = max_chars;
        let mut truncated = self.truncated;
        let mut cut = |text: &str| -> String {
            let kept: String = text.chars().take(remaining).collect();
            let used = kept.chars().count();
            truncated |= used < text.chars().count();
            remaining -= used;
            kept
        };
        let selected: Vec<String> = self
            .selected
            .iter()
            .map(|c| cut(c))
            .filter(|c| !c.is_empty())
            .collect();
        let memo = cut(&self.memo);
        let recommendation = self.recommendation.clone().map(|mut r| {
            r.recommended = r.recommended.map(|t| cut(&t)).filter(|t| !t.is_empty());
            r
        });
        let answer_summary = if self.memo.trim().is_empty() {
            self.answer_summary.clone()
        } else {
            memo.chars().take(ANSWER_SUMMARY_MAX_CHARS).collect()
        };
        AnsweredItem {
            answer_summary,
            selected,
            memo,
            recommendation,
            truncated,
            ..self.clone()
        }
    }
}

/// Board counts and the answered items, for `handoff_load_context`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardSummary {
    pub pending_count: usize,
    pub answered_count: usize,
    /// Provisional decisions among the pending items.
    pub provisional_pending_count: usize,
    /// Answered items in file order. Resolved items live in the decisions
    /// file, so every answered item still on the board is unresolved.
    pub answered_items: Vec<AnsweredItem>,
    /// Entries were dropped from `answered_items` to meet the byte budget of
    /// [`BoardSummary::compacted`]. Absent from the JSON when nothing was
    /// dropped.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

impl BoardSummary {
    /// The compact form (NFR-RB-101): at most `max_items` entries, each with
    /// its free text cut to `max_text_chars` characters, and the serialized
    /// summary under `max_bytes`. The counts stay exact. When the cut text
    /// still does not fit the byte budget (multi-byte text), the per-entry
    /// character limit is halved until it does, down to no free text at all.
    /// Entries whose short fields (title, ids) alone still exceed the budget
    /// are then dropped from the end and `truncated` is set, so the budget
    /// holds for any board.
    pub fn compacted(mut self, max_items: usize, max_text_chars: usize, max_bytes: usize) -> Self {
        self.answered_items.truncate(max_items);
        let mut full = std::mem::take(&mut self.answered_items);
        let mut limit = max_text_chars;
        loop {
            self.answered_items = full.iter().map(|i| i.with_text_limit(limit)).collect();
            if self.fits(max_bytes) {
                return self;
            }
            if limit == 0 {
                break;
            }
            limit /= 2;
        }
        // Text is already gone: shed whole entries, last first.
        while !full.is_empty() {
            full.pop();
            self.truncated = true;
            self.answered_items = full.iter().map(|i| i.with_text_limit(0)).collect();
            if self.fits(max_bytes) {
                break;
            }
        }
        self
    }

    fn fits(&self, max_bytes: usize) -> bool {
        // A summary of plain counts and strings always serializes; an
        // unexpected failure counts as "does not fit" and keeps shrinking.
        serde_json::to_string(self).is_ok_and(|json| json.len() < max_bytes)
    }
}

/// The task-list lines (`- [ ] ...`, `- [x] ...`, nested ones and those with
/// another list marker included) of an item body that offer a choice, in order. The confirmation checkbox, lines inside fenced code and
/// the task-state checklist that autosync renders (see
/// [`is_done_criteria_label`]) are not choices: a pre-checked task criterion is
/// not a user's selection.
pub fn choices(body: &str) -> Vec<Choice<'_>> {
    let lines: Vec<&str> = body.lines().collect();
    let fenced = fenced_flags(&lines);
    let mut in_criteria = false;
    let mut out = Vec::new();
    for (line, fenced) in lines.into_iter().zip(fenced) {
        if fenced {
            continue;
        }
        if line.trim().is_empty() {
            in_criteria = false;
        } else if is_done_criteria_label(line) {
            in_criteria = true;
            continue;
        }
        if in_criteria {
            continue;
        }
        let Some((checked, text)) = task_list_line(line) else {
            continue;
        };
        if !text.is_empty() && text != CONFIRMATION_LABEL {
            out.push(Choice { checked, text });
        }
    }
    out
}

/// Text of every ticked choice of an item body (see [`choices`]).
pub fn selected_choices(body: &str) -> Vec<String> {
    choices(body)
        .into_iter()
        .filter(|c| c.checked)
        .map(|c| c.text.to_string())
        .collect()
}

/// The choices a user selected on one item. An auto-synced Task Review item
/// (it has a `task_id` and no `item_type`) offers no choices: the task-list
/// lines in its body are the task's `done_criteria`, which a pre-checked
/// criterion would otherwise turn into a "selection".
pub fn section_choices(section: &ReviewSection) -> Vec<String> {
    if section.task_id.is_some() && section.item_type.is_none() {
        return Vec::new();
    }
    selected_choices(&section.body)
}

/// The bold label autosync puts above a task's `done_criteria` checklist
/// (`**Done criteria** (1/2 checked)`). The block runs to the next blank line.
fn is_done_criteria_label(line: &str) -> bool {
    line.starts_with("**Done criteria**")
}

/// Summarizes a board text using the same parse as `handoff_review_list`.
pub fn summarize_board(text: &str) -> BoardSummary {
    let mut pending_count = 0;
    let mut provisional_pending_count = 0;
    let mut answered_items = Vec::new();
    for span in index_sections(text) {
        let raw = &text[span.start..span.end];
        let section = parse_item(raw, &span);
        match section.status {
            ReviewStatus::Pending => {
                pending_count += 1;
                provisional_pending_count += usize::from(section.recommendation.provisional);
            }
            ReviewStatus::Answered => {
                let item = ReviewItem::from(section.clone());
                answered_items.push(AnsweredItem {
                    id: section.id.clone(),
                    title: section.title.clone(),
                    answer_summary: answer_summary(&item),
                    selected: section_choices(&section),
                    memo: section.memo.clone(),
                    item_type: section.item_type.clone(),
                    task_id: section.task_id.clone(),
                    doc_id: section.doc_id.clone(),
                    recommendation: Some(section.recommendation.clone()).filter(|r| !r.is_unset()),
                    truncated: false,
                });
            }
            ReviewStatus::Resolved => {}
        }
    }
    BoardSummary {
        pending_count,
        answered_count: answered_items.len(),
        provisional_pending_count,
        answered_items,
        truncated: false,
    }
}

impl From<ReviewSection> for ReviewItem {
    fn from(section: ReviewSection) -> Self {
        ReviewItem {
            id: section.id,
            title: section.title,
            status: section.status,
            priority: section.priority,
            assignee: section.assignee,
            date: section.date,
            task_id: section.task_id,
            doc_id: section.doc_id,
            item_type: section.item_type,
            expected_image: section.expected_image,
            actual_image: section.actual_image,
            diff_image: section.diff_image,
            similarity_pct: section.similarity_pct,
            threshold: section.threshold,
            category: Some(section.category).filter(|c| !c.is_empty()),
            has_images: !section.images.is_empty(),
            checkbox_checked: section.checkbox_checked,
            memo: section.memo,
            recommendation: section.recommendation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str) -> ReviewItem {
        let mut items = parse_items(text);
        assert_eq!(items.len(), 1, "expected one item in:\n{text}");
        items.remove(0)
    }

    #[test]
    fn a_recommendation_names_the_equal_choice_or_the_only_one_it_starts() {
        let choices = ["A: one", "AB: two", "Plan", "Plan B", "案 C"];
        for (given, expected) in [
            ("A:", Ok(0)),
            (" AB ", Ok(1)),
            ("Plan", Ok(2)),
            ("Plan B", Ok(3)),
            ("案", Ok(4)),
            ("A", Err(ChoiceMismatch::Ambiguous)),
            ("Pla", Err(ChoiceMismatch::Ambiguous)),
            ("one", Err(ChoiceMismatch::Unknown)),
            ("a: one", Err(ChoiceMismatch::Unknown)),
        ] {
            assert_eq!(match_choice(&choices, given), expected, "{given:?}");
        }
        assert_eq!(match_choice(&[], "A"), Err(ChoiceMismatch::Unknown));
    }

    #[test]
    fn the_recommendation_is_compared_with_what_is_ticked() {
        for (body, recommended, expected) in [
            ("- [ ] A\n- [ ] B", "A", None),
            ("- [x] A\n- [ ] B", "A", Some(true)),
            ("- [ ] A\n- [X] B", "A", Some(false)),
            ("- [x] A\n- [x] B", "A", Some(false)),
            ("- [x] A\n- [ ] B", "Z", None),
            // The confirmation box and fenced lines offer nothing.
            ("- [x] 確認済み\n- [ ] A", "A", None),
            ("```\n- [x] B\n```\n- [ ] A", "A", None),
        ] {
            assert_eq!(
                recommended_selected(&choices(body), recommended),
                expected,
                "{body:?} {recommended}"
            );
        }
    }

    #[test]
    fn only_unanswered_provisional_items_are_pending_decisions() {
        let board = "### A <!-- rb-id: R-001 -->\n- provisional: true\n- task_id: t1\n\n\
                     ### B <!-- rb-id: R-002 -->\n- provisional: TRUE\n\n\
                     ### C <!-- rb-id: R-003 -->\n- provisional: true\n\nメモ: ok\n\n\
                     ### D <!-- rb-id: R-004 -->\n- provisional: false\n\n\
                     ### E\n- recommended: x\n";
        let pending = pending_provisional(board);
        let ids: Vec<_> = pending.iter().map(|d| d.id.as_deref()).collect();
        assert_eq!(ids, [Some("R-001"), Some("R-002")]);
        assert_eq!(pending[0].title, "A");
        assert_eq!(pending[0].task_id.as_deref(), Some("t1"));
        assert_eq!(summarize_board(board).provisional_pending_count, 2);
    }

    /// A long recommendation is cut like the other free text, instead of
    /// pushing whole entries out of the compact form.
    #[test]
    fn a_long_recommendation_is_cut_before_an_entry_is_dropped() {
        let long = "r".repeat(900);
        let board: String = (1..=3)
            .map(|n| {
                format!(
                    "### T{n} <!-- rb-id: R-00{n} -->\n- item_type: decision\n\
                     - recommended: {long}\n- provisional: true\n\n- [x] {long}\n\n\
                     - [ ] 確認済み\n\nメモ:\n\n"
                )
            })
            .collect();
        let got = summarize_board(&board).compacted(3, 200, 2048);
        assert_eq!(got.answered_items.len(), 3);
        assert!(!got.truncated);
        assert!(serde_json::to_string(&got).unwrap().len() < 2048);
        for item in &got.answered_items {
            assert!(item.truncated);
            let recommendation = item.recommendation.as_ref().unwrap();
            assert!(recommendation.provisional);
            assert_eq!(recommendation.recommended_selected, Some(true));
        }
    }

    #[test]
    fn choices_are_found_nested_and_with_every_list_marker() {
        let body = "- [ ] A\n  - [x] A1\n\t* [X] tab\n* [x] star\n+ [ ] plus\n1. [x] one\n\
                    12) [x] twelve\n-  [x] two spaces\n  - [x] 確認済み\n- [y] no\n-[x] no\n\
                    1 [x] no\n[x] no\n- x [x] no\n* [x]\n```\n* [x] code\n```\n1. [x";
        let found: Vec<(bool, &str)> = choices(body).iter().map(|c| (c.checked, c.text)).collect();
        assert_eq!(
            found,
            [
                (false, "A"),
                (true, "A1"),
                (true, "tab"),
                (true, "star"),
                (false, "plus"),
                (true, "one"),
                (true, "twelve"),
                (true, "two spaces"),
            ]
        );
    }

    #[test]
    fn autosync_done_criteria_are_not_selected_choices() {
        let body = "Task t-1: x\n\n**Done criteria** (1/2 checked)\n- [x] already verified\n- [ ] other\n\n**Requirements**\n- FR-1\n\n- [x] real pick";
        assert_eq!(selected_choices(body), vec!["real pick"]);
    }

    #[test]
    fn heading_with_id_comment_splits_title_and_id() {
        let it = one("## C\n### Pick one <!-- rb-id: R-012 -->\n");
        assert_eq!(it.id.as_deref(), Some("R-012"));
        assert_eq!(it.title, "Pick one");
        assert_eq!(it.category.as_deref(), Some("C"));
    }

    #[test]
    fn heading_without_id_has_none_and_keeps_other_comments_in_the_title() {
        let it = one("### Hand typed\n");
        assert_eq!(it.id, None);
        assert_eq!(it.title, "Hand typed");
        let it = one("### Has <!-- note --> comment\n");
        assert_eq!(it.id, None);
        assert_eq!(it.title, "Has <!-- note --> comment");
        assert_eq!(it.category, None);
    }

    #[test]
    fn attributes_are_read_from_the_block_under_the_heading_only() {
        let it = one(
            "### T <!-- rb-id: R-001 -->\n- priority: high\n- assignee: erika\n- task_id: t-1\n- doc_id: d-1\n- date: 2026-11-17\n\nbody\n- priority: low\n",
        );
        assert_eq!(it.priority.as_deref(), Some("high"));
        assert_eq!(it.assignee.as_deref(), Some("erika"));
        assert_eq!(it.task_id.as_deref(), Some("t-1"));
        assert_eq!(it.doc_id.as_deref(), Some("d-1"));
        assert_eq!(it.date.as_deref(), Some("2026-11-17"));
    }

    #[test]
    fn empty_attribute_value_is_none_and_user_edits_are_picked_up() {
        let it = one("### T <!-- rb-id: R-001 -->\n- priority:\n- assignee: bob\n");
        assert_eq!(it.priority, None);
        assert_eq!(it.assignee.as_deref(), Some("bob"));
    }

    #[test]
    fn status_rules() {
        let pending = one("### T\n- [ ] 確認済み\n\nメモ:\n");
        assert_eq!(pending.status, ReviewStatus::Pending);
        let checked = one("### T\n- [x] 確認済み\n\nメモ:\n");
        assert_eq!(checked.status, ReviewStatus::Answered);
        assert!(checked.checkbox_checked);
        let upper = one("### T\n- [X] 確認済み\nメモ:\n");
        assert_eq!(upper.status, ReviewStatus::Answered);
        let memo = one("### T\n- [ ] 確認済み\n\nメモ: ok by me\n");
        assert_eq!(memo.status, ReviewStatus::Answered);
        assert_eq!(memo.memo, "ok by me");
        let whitespace_memo = one("### T\n- [ ] 確認済み\nメモ:   \n");
        assert_eq!(whitespace_memo.status, ReviewStatus::Pending);
    }

    #[test]
    fn fullwidth_colon_memo_and_multiline_memo() {
        let it = one("### T\n- [ ] 確認済み\n\nメモ：first\nsecond line\n");
        assert_eq!(it.memo, "first\nsecond line");
        assert_eq!(it.status, ReviewStatus::Answered);
    }

    #[test]
    fn body_task_list_is_not_the_items_checkbox() {
        let it = one("### T\n- [x] body task\n- [ ] 確認済み\n\nメモ:\n");
        assert!(!it.checkbox_checked);
        assert_eq!(it.status, ReviewStatus::Pending);
    }

    #[test]
    fn item_without_checkbox_or_memo_is_pending() {
        assert_eq!(one("### T\n").status, ReviewStatus::Pending);
    }

    #[test]
    fn images_are_detected_outside_fences_only() {
        assert!(one("### T\n![a](x.png)\n").has_images);
        assert!(one("### T\ntext ![a](<my x.png>) more\n").has_images);
        assert!(!one("### T\nno image ![ not a link\n").has_images);
        assert!(!one("### T\n```\n![a](x.png)\n```\n").has_images);
    }

    #[test]
    fn fenced_headings_are_body_and_tilde_fences_work() {
        let items = parse_items("## C\n### A <!-- rb-id: R-001 -->\n~~~\n### x\n## y\n~~~\n### B <!-- rb-id: R-002 -->\n");
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].category.as_deref(), Some("C"));
    }

    #[test]
    fn categories_apply_to_following_items_in_file_order() {
        let items = parse_items("# Board\n## A\n### 1\n### 2\n## B\n### 3\n");
        let cats: Vec<_> = items.iter().map(|i| i.category.clone().unwrap()).collect();
        assert_eq!(cats, ["A", "A", "B"]);
        let titles: Vec<_> = items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["1", "2", "3"]);
    }

    #[test]
    fn deeper_headings_stay_in_the_item_and_crlf_is_handled() {
        let items = parse_items(
            "## C\r\n### A <!-- rb-id: R-001 -->\r\n#### sub\r\n- [x] 確認済み\r\nメモ:\r\n",
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].status, ReviewStatus::Answered);
        assert_eq!(items[0].title, "A");
    }

    #[test]
    fn empty_and_headingless_text_has_no_items() {
        assert!(parse_items("").is_empty());
        assert!(parse_items("just text\n- [x] 確認済み\n").is_empty());
    }

    #[test]
    fn memo_line_in_the_body_is_not_the_items_memo() {
        // The item's footer is its own checkbox and the memo after it; a body
        // line that merely starts with the memo marker must not answer it.
        let text = "## C\n### T <!-- rb-id: R-001 -->\n- date: 2026-11-17\n\nhello\nメモ: sneaky body line\n\n- [ ] 確認済み\n\nメモ:\n";
        let it = one(text);
        assert_eq!(it.status, ReviewStatus::Pending);
        assert_eq!(it.memo, "");
    }

    #[test]
    fn list_and_read_agree_on_status_for_awkward_bodies() {
        use crate::storage::review_section::{index_sections, parse_item};
        let boards = [
            "## C\n### A <!-- rb-id: R-001 -->\n- date: d\n\nhello\nメモ: sneaky\n\n- [ ] 確認済み\n\nメモ:\n",
            "## C\n### A <!-- rb-id: R-001 -->\n- date: d\n\n- [x] body task\n\n- [ ] 確認済み\n\nメモ:\n",
            "## C\n### A <!-- rb-id: R-001 -->\n\n- priority: high\n\n- [ ] 確認済み\nメモ: done\n",
            "# top\n### A <!-- rb-id: R-001 -->\nbody\n# Level one\n- [x] 確認済み\n",
        ];
        for text in boards {
            let spans = index_sections(text);
            let listed = parse_items(text);
            assert_eq!(spans.len(), listed.len(), "{text}");
            for (span, item) in spans.iter().zip(&listed) {
                let read = parse_item(&text[span.start..span.end], span);
                assert_eq!(read.status, item.status, "status differs in:\n{text}");
                assert_eq!(read.memo, item.memo, "memo differs in:\n{text}");
                assert_eq!(read.priority, item.priority, "priority differs in:\n{text}");
            }
        }
    }

    #[test]
    fn a_level_one_heading_ends_the_item_so_its_text_is_not_the_memo() {
        let items = parse_items("## C\n### A\n- [ ] 確認済み\n\nメモ:\n\n# Appendix\ntext\n");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].memo, "");
        assert_eq!(items[0].status, ReviewStatus::Pending);
    }

    #[test]
    fn list_and_read_agree_on_a_hand_edited_board() {
        let text = "\
## C

### One <!-- rb-id: R-001 -->

- priority: high
- [x] body task
- [ ] 確認済み

メモ: done
- [x] memo task

### Two <!-- rb-id: R-002 -->
```
メモ: fenced
```
- [x] 確認済み
";
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(super::super::review_board::board_path(dir.path()), text).unwrap();
        for item in parse_items(text) {
            let id = item.id.clone().unwrap();
            let read = super::super::review_section::read_item(
                dir.path(),
                super::super::review_section::SectionRef::Id(&id),
            )
            .unwrap();
            assert_eq!(read.status, item.status, "{id}");
            assert_eq!(read.memo, item.memo, "{id}");
            assert_eq!(read.checkbox_checked, item.checkbox_checked, "{id}");
            assert_eq!(read.priority, item.priority, "{id}");
        }
        let items = parse_items(text);
        assert_eq!(
            items[0].priority, None,
            "blank line ends the attribute block"
        );
        assert!(!items[0].checkbox_checked);
        assert_eq!(items[0].memo, "done\n- [x] memo task");
        assert!(items[1].checkbox_checked);
    }

    #[test]
    fn answer_detection_edge_cases() {
        // Single character memo is content; tab-only memo is empty.
        assert_eq!(
            one("### T\n- [ ] 確認済み\nメモ: y\n").status,
            ReviewStatus::Answered
        );
        assert_eq!(
            one("### T\n- [ ] 確認済み\nメモ:\t \t\n").status,
            ReviewStatus::Pending
        );
        // [x] with an empty memo: answered, memo empty.
        let it = one("### T\n- [x] 確認済み\nメモ:\n");
        assert_eq!(it.status, ReviewStatus::Answered);
        assert_eq!(it.memo, "");
        // [x] together with a memo.
        assert_eq!(
            one("### T\n- [x] 確認済み\nメモ: ok\n").status,
            ReviewStatus::Answered
        );
    }

    #[test]
    fn checkbox_in_body_or_fence_or_neighbour_does_not_answer() {
        let items = parse_items(
            "## C\n### A <!-- rb-id: R-001 -->\n- [x] sample step\n```\n- [x] fenced\n```\n- [ ] 確認済み\nメモ:\n### B <!-- rb-id: R-002 -->\n- [ ] 確認済み\nメモ:\n",
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].status, ReviewStatus::Pending);
        assert_eq!(items[1].status, ReviewStatus::Pending);
        let items = parse_items(
            "### A <!-- rb-id: R-001 -->\n- [x] 確認済み\nメモ:\n### B <!-- rb-id: R-002 -->\n- [ ] 確認済み\nメモ:\n",
        );
        assert_eq!(items[0].status, ReviewStatus::Answered);
        assert_eq!(items[1].status, ReviewStatus::Pending);
    }

    /// An item of `item_type` (none when empty) with `body`, an unticked
    /// confirmation box and an empty memo.
    fn untouched_footer(item_type: &str, body: &str) -> ReviewItem {
        let attr = if item_type.is_empty() {
            String::new()
        } else {
            format!("- item_type: {item_type}\n")
        };
        one(&format!(
            "### T <!-- rb-id: R-001 -->\n{attr}- date: 2026-12-28\n\n{body}\n\n- [ ] 確認済み\n\nメモ:\n"
        ))
    }

    #[test]
    fn decision_item_is_answered_by_a_ticked_choice_alone() {
        for body in [
            "- [x] A\n- [ ] B",
            "- [ ] A\n- [X] B",
            "Which one?\n\n- [x] A\n- [x] B",
            "- [x] A",
        ] {
            let it = untouched_footer("decision", body);
            assert_eq!(it.status, ReviewStatus::Answered, "{body}");
            assert!(!it.checkbox_checked, "{body}");
            assert_eq!(it.memo, "", "{body}");
        }
    }

    #[test]
    fn decision_item_without_a_ticked_choice_stays_pending() {
        for body in [
            "- [ ] A\n- [ ] B",
            "no choices at all",
            "```\n- [x] quoted example\n```\n- [ ] A",
            "~~~\n- [x] quoted example\n~~~",
            // The confirmation label is never a choice.
            "- [x] 確認済み\n- [ ] A",
            "  - [x] 確認済み\n- [ ] A",
            // Nor is a line without a text.
            "- [x]\n- [ ] A",
        ] {
            assert_eq!(
                untouched_footer("decision", body).status,
                ReviewStatus::Pending,
                "{body}"
            );
        }
    }

    #[test]
    fn ticked_lines_do_not_answer_other_item_types() {
        for ty in ["confirmation", "information", "action", "Decision", ""] {
            assert_eq!(
                untouched_footer(ty, "- [x] A\n- [ ] B").status,
                ReviewStatus::Pending,
                "item_type {ty:?}"
            );
        }
    }

    #[test]
    fn summary_lists_a_choice_only_decision_as_answered() {
        let s = summarize_board(
            "## C\n### Pick <!-- rb-id: R-001 -->\n- item_type: decision\n\n- [x] A\n- [ ] B\n\n- [ ] 確認済み\n\nメモ:\n\
### Check <!-- rb-id: R-002 -->\n- item_type: confirmation\n\n- [x] A\n\n- [ ] 確認済み\n\nメモ:\n",
        );
        assert_eq!((s.pending_count, s.answered_count), (1, 1));
        let a = &s.answered_items[0];
        assert_eq!(a.id.as_deref(), Some("R-001"));
        assert_eq!(a.selected, ["A"]);
        assert_eq!(a.answer_summary, "checked");
    }

    #[test]
    fn summary_counts_and_lists_only_answered_in_file_order() {
        let text = "## C\n\
### A <!-- rb-id: R-002 -->\n- [x] 確認済み\nメモ:\n\
### B <!-- rb-id: R-003 -->\n- [ ] 確認済み\nメモ:\n\
### C <!-- rb-id: R-005 -->\n- [ ] 確認済み\nメモ: この方針で進めてください\n\
### D <!-- rb-id: R-006 -->\n- [x] 確認済み\nメモ: OK\n";
        let s = summarize_board(text);
        assert_eq!(s.pending_count, 1);
        assert_eq!(s.answered_count, 3);
        let ids: Vec<_> = s.answered_items.iter().map(|i| i.id.as_deref()).collect();
        assert_eq!(ids, [Some("R-002"), Some("R-005"), Some("R-006")]);
        assert_eq!(s.answered_items[0].answer_summary, "checked");
        assert_eq!(
            s.answered_items[1].answer_summary,
            "この方針で進めてください"
        );
        assert_eq!(s.answered_items[1].title, "C");
        assert_eq!(s.answered_items[2].answer_summary, "OK");
    }

    #[test]
    fn summary_truncates_by_characters_not_bytes() {
        let memo: String = "あ".repeat(120);
        let s = summarize_board(&format!(
            "### A <!-- rb-id: R-001 -->\n- [ ] 確認済み\nメモ: {memo}\n"
        ));
        assert_eq!(s.answered_items[0].answer_summary.chars().count(), 100);
        let exact = "x".repeat(100);
        let s = summarize_board(&format!("### A\n- [ ] 確認済み\nメモ: {exact}\n"));
        assert_eq!(s.answered_items[0].answer_summary, exact);
        assert_eq!(s.answered_items[0].id, None);
    }

    const RICH: &str = "## C\n\
### Pick <!-- rb-id: R-001 -->\n- item_type: decision\n- task_id: t1\n- doc_id: doc-1\n\n\
- [x] Option A\n- [ ] Option B\n```\n- [x] fenced\n```\n- [x] 確認済み\n\nメモ: go with A\n\
### Plain <!-- rb-id: R-002 -->\n- [x] 確認済み\nメモ:\n";

    #[test]
    fn answered_item_carries_selected_memo_type_and_links() {
        let s = summarize_board(RICH);
        let a = &s.answered_items[0];
        assert_eq!(a.selected, ["Option A"]);
        assert_eq!(a.memo, "go with A");
        assert_eq!(a.item_type.as_deref(), Some("decision"));
        assert_eq!(a.task_id.as_deref(), Some("t1"));
        assert_eq!(a.doc_id.as_deref(), Some("doc-1"));
        assert_eq!(a.answer_summary, "go with A");
        let b = &s.answered_items[1];
        assert!(b.selected.is_empty());
        assert_eq!(b.memo, "");
        assert_eq!((&b.item_type, &b.task_id, &b.doc_id), (&None, &None, &None));
    }

    #[test]
    fn item_type_line_outside_the_attribute_block_is_not_read() {
        let s = summarize_board(
            "### A <!-- rb-id: R-001 -->\nbody\n- item_type: action\n- [x] 確認済み\nメモ:\n",
        );
        assert_eq!(s.answered_items[0].item_type, None);
    }

    fn many(n: usize, memo: &str) -> BoardSummary {
        let mut text = String::from("## C\n");
        for i in 1..=n {
            text.push_str(&format!(
                "### I{i} <!-- rb-id: R-{i:03} -->\n- [x] Choice {i}\n- [x] 確認済み\nメモ: {memo}\n"
            ));
        }
        summarize_board(&text)
    }

    #[test]
    fn compact_keeps_the_first_entries_and_the_exact_counts() {
        let c = many(5, "m").compacted(3, 200, 2048);
        assert_eq!(c.answered_count, 5);
        let ids: Vec<_> = c.answered_items.iter().map(|i| i.id.as_deref()).collect();
        assert_eq!(ids, [Some("R-001"), Some("R-002"), Some("R-003")]);
        assert_eq!(many(5, "m").answered_items.len(), 5);
    }

    #[test]
    fn compact_cuts_free_text_to_200_characters_and_flags_it() {
        let c = many(1, &"x".repeat(250)).compacted(3, 200, 4096);
        let a = &c.answered_items[0];
        let total =
            a.memo.chars().count() + a.selected.iter().map(|s| s.chars().count()).sum::<usize>();
        assert_eq!(total, 200);
        assert!(a.truncated);
        let c = many(1, &"あ".repeat(120)).compacted(3, 200, 4096);
        let a = &c.answered_items[0];
        assert_eq!(a.memo, "あ".repeat(120));
        assert!(!a.truncated);
    }

    #[test]
    fn compact_shrinks_text_until_the_byte_budget_holds() {
        let memo = "あ".repeat(250);
        let board = many(50, &memo);
        assert_eq!(board.pending_count, 0);
        let c = board.compacted(3, 200, 2048);
        let size = serde_json::to_string(&c).unwrap().len();
        assert!(size < 2048, "size {size}");
        assert_eq!(c.answered_count, 50);
        assert_eq!(c.answered_items.len(), 3);
    }

    #[test]
    fn compact_sheds_entries_when_titles_alone_exceed_the_budget() {
        let title = "t".repeat(1500);
        let text = format!(
            "## C\n### {title} <!-- rb-id: R-001 -->\n- [x] 確認済み\nメモ: m\n### {title} <!-- rb-id: R-002 -->\n- [x] 確認済み\nメモ: m\n"
        );
        let c = summarize_board(&text).compacted(3, 200, 2048);
        let size = serde_json::to_string(&c).unwrap().len();
        assert!(size < 2048, "size {size}");
        assert!(c.truncated);
        assert_eq!(c.answered_count, 2);
        assert_eq!(c.answered_items.len(), 1);
        assert!(!many(2, "m").compacted(3, 200, 2048).truncated);
    }

    #[test]
    fn task_review_item_criteria_are_not_answered_selections() {
        let s = summarize_board(
            "## Task Review\n### Review t-1 <!-- rb-id: R-001 -->\n- task_id: t-1\n\nTask t-1: x\n\n**Done criteria** (1/1 checked)\n- [x] already verified\n\n- [x] 確認済み\nメモ: ok\n",
        );
        assert_eq!(s.answered_items.len(), 1);
        assert!(s.answered_items[0].selected.is_empty());
    }

    #[test]
    fn empty_board_summary_is_zero() {
        let s = summarize_board("# Board\n## C\n");
        assert_eq!((s.pending_count, s.answered_count), (0, 0));
        assert!(s.answered_items.is_empty());
    }

    #[test]
    fn status_parse_and_names() {
        assert_eq!(
            ReviewStatus::parse("pending").unwrap(),
            ReviewStatus::Pending
        );
        assert_eq!(
            ReviewStatus::parse("resolved").unwrap().as_str(),
            "resolved"
        );
        assert!(ReviewStatus::parse("done").is_err());
    }
}
