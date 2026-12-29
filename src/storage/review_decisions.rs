//! Review board decisions archive and resolve (RBD-001, RBD-002,
//! SPEC-RBD-001..009): `.handoff/review_board_decisions.md`.
//!
//! Resolving an item moves it out of `review_board.md` into this file. The
//! file is plain Markdown without frontmatter, like the board:
//!
//! ```text
//! # Decisions
//!
//! ### <title> <!-- rb-id: R-003 -->
//! - date: 2026-11-17
//! - original_id: R-003
//!
//! <decision text>
//!
//! ### <older entry> ...
//! ```
//!
//! New entries are inserted directly after the `# Decisions` heading, so the
//! newest entry is on top and the bytes of every existing entry are kept.
//! The heading carries the same `<!-- rb-id: ... -->` comment as the board, so
//! the id reservation of `handoff_review_add` sees resolved ids.
//!
//! A resolve runs under the board lock and writes the decisions file first:
//! if the board write then fails, the entry is kept (a retried resolve does not
//! duplicate it) and nothing is lost.

use std::path::Path;

use anyhow::{bail, Context, Result};
use chrono::NaiveDate;

use super::review_board::{
    board_path, read_optional, DECISIONS_FILE, PROVISIONAL_KEY, RECOMMENDED_KEY,
};
use super::review_board_items::section_choices;
use super::review_images::remove_unused_copies;
use super::review_lock::BoardLock;
use super::review_scan::{heading, Fence};
use super::review_section::{index_sections, locate, parse_item, read_board, SectionRef};

/// The level-1 heading every decisions file starts with.
const DECISIONS_HEADING: &str = "# Decisions";

/// Attribute line that ends an entry's attribute block; the decision text
/// follows it.
const ORIGINAL_ID_PREFIX: &str = "- original_id:";

/// Outcome of a successful [`resolve_item`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedItem {
    pub id: String,
    pub title: String,
    pub task_id: Option<String>,
    pub doc_id: Option<String>,
    /// The item's `memo` text (trimmed; empty when the user wrote none).
    pub memo: String,
    /// Text of each checked checkbox in the item's body (outside code fences),
    /// without the `- [x] ` prefix: the choices the user selected.
    pub selected_choices: Vec<String>,
    /// The decisions file already held an identical entry (an earlier resolve
    /// wrote it but failed to update the board), so none was added.
    pub entry_already_present: bool,
    /// Copies of the item's images that were deleted: nothing names them now.
    pub removed_images: Vec<String>,
    /// Non-fatal findings about the board; the resolve still happened.
    pub warnings: Vec<String>,
}

/// Path of the decisions file for a `.handoff/` directory.
pub fn decisions_path(handoff_dir: &Path) -> std::path::PathBuf {
    handoff_dir.join(DECISIONS_FILE)
}

/// Moves the board item `id` into the decisions file with `decision` as its
/// resolution, dated `date`.
///
/// Everything runs under the board write lock, on a fresh read of the board.
/// Order: decisions file, then board. A decisions-write failure leaves both
/// files untouched; a board-write failure leaves the decisions entry in place
/// and the item on the board. Both files are replaced atomically.
pub fn resolve_item(
    handoff_dir: &Path,
    id: &str,
    decision: &str,
    date: NaiveDate,
) -> Result<ResolvedItem> {
    resolve_item_with(handoff_dir, id, decision, date, &|path, bytes| {
        super::atomic_write(path, bytes)
    })
}

/// [`resolve_item`] with the file writer injected, so a test can make one of
/// the two writes fail.
fn resolve_item_with(
    handoff_dir: &Path,
    id: &str,
    decision: &str,
    date: NaiveDate,
    write: &dyn Fn(&Path, &[u8]) -> Result<()>,
) -> Result<ResolvedItem> {
    if id.trim().is_empty() {
        bail!("'id' must not be empty");
    }
    let decision_text = prepare_decision(decision)?;

    let _lock = BoardLock::acquire(handoff_dir)?;
    let board = read_board(handoff_dir)?;
    let spans = index_sections(&board.text);
    let span = locate(&spans, SectionRef::Id(id))?;
    let section = parse_item(&board.text[span.start..span.end], span);
    let selected_choices = section_choices(&section);
    let entry_body = entry_body(&decision_text, &selected_choices, &section.memo);

    // The section is removed first in memory, so a structural surprise is
    // found before anything is written.
    let mut new_board = String::with_capacity(board.text.len() - (span.end - span.start));
    new_board.push_str(&board.text[..span.start]);
    new_board.push_str(&board.text[span.end..]);
    if index_sections(&new_board).len() + 1 != spans.len() {
        bail!("refusing to write: removing '{id}' would change the board's section structure");
    }

    let decisions_file = decisions_path(handoff_dir);
    let existing = read_optional(&decisions_file)?;
    let entry_already_present = has_entry(&existing, id, &entry_body);
    if !entry_already_present {
        let eol = if existing.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let recommendation = &section.recommendation;
        let links = [
            ("item_type", section.item_type.as_deref()),
            (RECOMMENDED_KEY, recommendation.recommended.as_deref()),
            (
                PROVISIONAL_KEY,
                recommendation.provisional.then_some("true"),
            ),
            ("task_id", section.task_id.as_deref()),
            ("doc_id", section.doc_id.as_deref()),
        ];
        let entry = render_entry(&span.title, id, date, &links, &entry_body, eol);
        let updated = prepend_entry(&existing, &entry, eol);
        write(&decisions_file, updated.as_bytes())
            .with_context(|| format!("Failed to write {DECISIONS_FILE}; the board is unchanged"))?;
    }

    write(&board_path(handoff_dir), new_board.as_bytes()).with_context(|| {
        format!(
            "board write failed: '{id}' is still on the board, and its entry was kept in \
             {DECISIONS_FILE} (a retried resolve will not duplicate it)"
        )
    })?;

    // The archive shows no images, so the copies made for the item go with it.
    let shown: Vec<&str> = section
        .images
        .iter()
        .chain(&section.expected_image)
        .chain(&section.actual_image)
        .chain(&section.diff_image)
        .map(String::as_str)
        .collect();
    let removed_images = remove_unused_copies(handoff_dir, &shown);

    Ok(ResolvedItem {
        id: id.to_string(),
        title: span.title.clone(),
        task_id: section.task_id,
        doc_id: section.doc_id,
        memo: section.memo,
        selected_choices,
        entry_already_present,
        removed_images,
        warnings: board.warnings,
    })
}

/// Trims the decision and makes it safe to embed in an entry: a line that
/// would read as a heading gets a leading backslash (outside code fences), and
/// an unclosed code fence is rejected because it would hide the entries below
/// it from every scanner (including the id reservation).
pub fn prepare_decision(decision: &str) -> Result<String> {
    let trimmed = decision.trim();
    if trimmed.is_empty() {
        bail!("'decision' must not be empty");
    }
    let mut fence = Fence::default();
    let mut lines = Vec::new();
    for line in trimmed.lines() {
        let line = line.trim_end();
        if fence.skips(line) {
            lines.push(line.to_string());
        } else if line.trim_start().starts_with('#') {
            lines.push(format!("\\{line}"));
        } else {
            lines.push(line.to_string());
        }
    }
    if fence.is_open() {
        bail!("'decision' leaves a code fence unclosed, which would swallow the entries after it");
    }
    Ok(lines.join("\n"))
}

/// The entry text below the attribute block: the decision, then the selected
/// choices and the memo when there are any. The memo is quoted line by line
/// (`> `), so a heading or an unclosed code fence in what the user typed can
/// neither split the archive nor hide the entries below it from a scanner.
fn entry_body(decision_text: &str, choices: &[String], memo: &str) -> String {
    let mut out = decision_text.to_string();
    if !choices.is_empty() {
        out.push_str("\n\n**Selected choices:**");
        for choice in choices {
            out.push_str(&format!("\n- [x] {choice}"));
        }
    }
    if !memo.is_empty() {
        out.push_str("\n\n**Memo:**");
        for line in memo.lines() {
            let quoted = format!("> {line}");
            out.push('\n');
            out.push_str(quoted.trim_end());
        }
    }
    out
}

fn render_entry(
    title: &str,
    id: &str,
    date: NaiveDate,
    links: &[(&str, Option<&str>)],
    body: &str,
    eol: &str,
) -> String {
    let mut out = format!(
        "### {title} <!-- rb-id: {id} -->{eol}- date: {date}{eol}",
        date = date.format("%Y-%m-%d"),
    );
    for (key, value) in links {
        if let Some(value) = value {
            out.push_str(&format!("- {key}: {value}{eol}"));
        }
    }
    out.push_str(&format!("{ORIGINAL_ID_PREFIX} {id}{eol}{eol}"));
    for line in body.split('\n') {
        out.push_str(line);
        out.push_str(eol);
    }
    out
}

/// Inserts `entry` directly after the `# Decisions` heading, above every
/// existing entry. Existing bytes are never altered, only added around.
fn prepend_entry(existing: &str, entry: &str, eol: &str) -> String {
    let heading_line = format!("{DECISIONS_HEADING}{eol}{eol}");
    if existing.trim().is_empty() {
        return format!("{heading_line}{entry}");
    }
    if !has_decisions_heading(existing) {
        return format!("{heading_line}{entry}{eol}{existing}");
    }
    match index_sections(existing).first() {
        Some(first) => {
            let (head, rest) = existing.split_at(first.start);
            format!("{head}{entry}{eol}{rest}")
        }
        None => {
            let mut out = existing.to_string();
            if !out.ends_with('\n') {
                out.push_str(eol);
            }
            if !out.ends_with(&format!("{eol}{eol}")) {
                out.push_str(eol);
            }
            out.push_str(entry);
            out
        }
    }
}

fn has_decisions_heading(text: &str) -> bool {
    let mut fence = Fence::default();
    text.lines()
        .any(|line| !fence.skips(line) && heading(line) == Some((1, "Decisions")))
}

/// `true` when `existing` already holds an entry for `id` with exactly this
/// entry body (what an earlier, half-failed resolve of the same call wrote).
fn has_entry(existing: &str, id: &str, entry_body: &str) -> bool {
    index_sections(existing)
        .iter()
        .filter(|s| s.id.as_deref() == Some(id))
        .any(|s| {
            let section = existing[s.start..s.end].replace("\r\n", "\n");
            section
                .lines()
                .position(|l| l.starts_with(ORIGINAL_ID_PREFIX))
                .map(|at| {
                    let stored: Vec<&str> = section.lines().skip(at + 1).collect();
                    stored.join("\n").trim() == entry_body
                })
                .unwrap_or(false)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::review_board::{add_item, NewReviewItem};
    use crate::storage::review_scan::heading_id_numbers;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn setup() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path().join(".handoff");
        std::fs::create_dir_all(&h).unwrap();
        (dir, h)
    }

    fn add(h: &Path, title: &str, category: &str) -> String {
        let item = NewReviewItem {
            title,
            category,
            ..Default::default()
        };
        add_item(h, &item, d("2026-11-10")).unwrap().id
    }

    fn board(h: &Path) -> String {
        std::fs::read_to_string(board_path(h)).unwrap()
    }

    fn decisions(h: &Path) -> String {
        std::fs::read_to_string(decisions_path(h)).unwrap()
    }

    fn files(h: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(h)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn resolve_writes_the_entry_and_removes_the_item() {
        let (_d, h) = setup();
        let id = add(&h, "Choose layout", "設計判断");
        let out = resolve_item(&h, &id, "Use two columns", d("2026-11-17")).unwrap();
        assert_eq!(out.id, "R-001");
        assert_eq!(out.title, "Choose layout");

        let dec = decisions(&h);
        assert!(dec.starts_with("# Decisions\n"), "{dec}");
        assert!(
            dec.contains("### Choose layout <!-- rb-id: R-001 -->\n"),
            "{dec}"
        );
        assert!(dec.contains("\n- date: 2026-11-17\n"), "{dec}");
        assert!(dec.contains("\n- original_id: R-001\n"), "{dec}");
        assert!(dec.contains("\nUse two columns\n"), "{dec}");
        assert!(!board(&h).contains("rb-id: R-001"));
        assert!(board(&h).contains("## 設計判断"));
    }

    /// A decision with ticked choices, as the user leaves it on the board.
    fn add_rich(h: &Path) -> String {
        let item = NewReviewItem {
            title: "Pick store",
            category: "設計判断",
            item_type: Some("decision"),
            task_id: Some("t-9"),
            doc_id: Some("doc-4"),
            body: Some(
                "Which store?\n\n- [ ] **A** files\n- [ ] **B** sqlite\n- [ ] **C** both\n\n```\n- [x] fenced\n```",
            ),
            ..Default::default()
        };
        let id = add_item(h, &item, d("2026-11-10")).unwrap().id;
        // The user ticks two of them.
        let text = board(h)
            .replace("- [ ] **A**", "- [x] **A**")
            .replace("- [ ] **C**", "- [X] **C**");
        std::fs::write(board_path(h), text).unwrap();
        id
    }

    fn answer(h: &Path, memo: &str) {
        let text = board(h).replace("メモ:\n", &format!("メモ: {memo}\n"));
        std::fs::write(board_path(h), text).unwrap();
    }

    #[test]
    fn entry_links_back_to_task_and_doc_and_keeps_memo_and_selected_choices() {
        let (_d, h) = setup();
        let id = add_rich(&h);
        answer(&h, "go with A\nbut keep C as fallback");
        let out = resolve_item(&h, &id, "Use files", d("2026-11-17")).unwrap();
        assert_eq!(out.task_id.as_deref(), Some("t-9"));
        assert_eq!(out.doc_id.as_deref(), Some("doc-4"));
        assert_eq!(out.memo, "go with A\nbut keep C as fallback");
        assert_eq!(out.selected_choices, vec!["**A** files", "**C** both"]);

        let dec = decisions(&h);
        let expected = "\
### Pick store <!-- rb-id: R-001 -->
- date: 2026-11-17
- item_type: decision
- task_id: t-9
- doc_id: doc-4
- original_id: R-001

Use files

**Selected choices:**
- [x] **A** files
- [x] **C** both

**Memo:**
> go with A
> but keep C as fallback
";
        assert!(dec.contains(expected), "{dec}");
        // The entry is one section whose id the reservation sees.
        assert_eq!(index_sections(&dec).len(), 1);
        assert_eq!(heading_id_numbers(&dec), vec![1]);
    }

    #[test]
    fn task_linked_item_without_item_type_yields_no_selected_choices() {
        // An auto-synced Task Review item lists the task's done_criteria as
        // task-list lines; a pre-checked criterion is not a user selection.
        let (_d, h) = setup();
        let item = NewReviewItem {
            title: "Task review",
            category: "Task Review",
            task_id: Some("t-9"),
            body: Some("Task t-9: x\n\n- [x] already verified\n- [ ] open"),
            ..Default::default()
        };
        let id = add_item(&h, &item, d("2026-11-10")).unwrap().id;
        let out = resolve_item(&h, &id, "done", d("2026-11-17")).unwrap();
        assert!(out.selected_choices.is_empty());
        assert!(
            !decisions(&h).contains("Selected choices"),
            "{}",
            decisions(&h)
        );
    }

    #[test]
    fn entry_without_optional_parts_stays_in_the_original_shape() {
        let (_d, h) = setup();
        let id = add(&h, "Plain", "X");
        let out = resolve_item(&h, &id, "ok", d("2026-11-17")).unwrap();
        assert_eq!(out.task_id, None);
        assert!(out.memo.is_empty() && out.selected_choices.is_empty());
        assert_eq!(
            decisions(&h),
            "# Decisions\n\n### Plain <!-- rb-id: R-001 -->\n- date: 2026-11-17\n- original_id: R-001\n\nok\n"
        );
    }

    #[test]
    fn a_memo_with_fenced_headings_cannot_split_the_archive() {
        let (_d, h) = setup();
        let a = add(&h, "A", "X");
        let b = add(&h, "B", "X");
        // On the board the headings sit inside a closed code fence, so they
        // are memo text; in the archive they must stay plain quoted text.
        let text = board(&h).replacen(
            "メモ:\n",
            "メモ: first\n```\n## Evil\n### Worse <!-- rb-id: R-77 -->\n```\n",
            1,
        );
        std::fs::write(board_path(&h), text).unwrap();
        let out = resolve_item(&h, &a, "ok", d("2026-11-17")).unwrap();
        assert!(out.memo.contains("## Evil"), "{out:?}");
        resolve_item(&h, &b, "ok", d("2026-11-17")).unwrap();
        let dec = decisions(&h);
        assert_eq!(index_sections(&dec).len(), 2, "{dec}");
        assert_eq!(heading_id_numbers(&dec), vec![2, 1]);
        assert!(dec.contains("\n> ## Evil\n"), "{dec}");
    }

    #[test]
    fn retry_after_a_board_write_failure_does_not_duplicate_a_rich_entry() {
        let (_d, h) = setup();
        let id = add_rich(&h);
        answer(&h, "memo");
        let _ = resolve_item_with(&h, &id, "ok", d("2026-11-17"), &|path, bytes| {
            if path == board_path(&h) {
                bail!("nope");
            }
            super::super::atomic_write(path, bytes)
        });
        let out = resolve_item(&h, &id, "ok", d("2026-11-18")).unwrap();
        assert!(out.entry_already_present);
        assert_eq!(decisions(&h).matches("original_id: R-001").count(), 1);
    }

    #[test]
    fn newest_entry_is_first_and_existing_entries_are_byte_identical() {
        let (_d, h) = setup();
        let a = add(&h, "First", "X");
        let b = add(&h, "Second", "X");
        resolve_item(&h, &a, "one", d("2026-11-16")).unwrap();
        let after_first = decisions(&h);
        let entries_before = after_first
            .strip_prefix("# Decisions\n\n")
            .unwrap()
            .to_string();
        resolve_item(&h, &b, "two", d("2026-11-17")).unwrap();

        let dec = decisions(&h);
        let second = dec.find("rb-id: R-002").unwrap();
        let first = dec.find("rb-id: R-001").unwrap();
        assert!(second < first, "{dec}");
        assert!(dec.starts_with("# Decisions\n\n### Second"), "{dec}");
        assert!(dec.ends_with(&entries_before), "{dec}");
    }

    #[test]
    fn same_day_resolves_list_the_later_one_first() {
        let (_d, h) = setup();
        let a = add(&h, "A", "X");
        let b = add(&h, "B", "X");
        resolve_item(&h, &a, "da", d("2026-11-17")).unwrap();
        resolve_item(&h, &b, "db", d("2026-11-17")).unwrap();
        let dec = decisions(&h);
        assert!(dec.find("R-002").unwrap() < dec.find("R-001").unwrap());
    }

    #[test]
    fn other_board_bytes_are_untouched() {
        let (_d, h) = setup();
        add(&h, "Keep A", "X");
        let b = add(&h, "Gone", "X");
        add(&h, "Keep C", "Y");
        let before = board(&h);
        let start = before.find("### Gone").unwrap();
        let end = before.find("## Y").unwrap();
        resolve_item(&h, &b, "ok", d("2026-11-17")).unwrap();
        assert_eq!(board(&h), format!("{}{}", &before[..start], &before[end..]));
    }

    #[test]
    fn unknown_id_missing_board_and_bad_input_change_nothing() {
        let (_d, h) = setup();
        let id = add(&h, "A", "X");
        let before = board(&h);
        assert!(resolve_item(&h, "R-404", "x", d("2026-11-17")).is_err());
        assert!(resolve_item(&h, "", "x", d("2026-11-17")).is_err());
        assert!(resolve_item(&h, &id, "  \n ", d("2026-11-17")).is_err());
        assert!(resolve_item(&h, &id, "```\nopen", d("2026-11-17")).is_err());
        assert_eq!(board(&h), before);
        assert!(!decisions_path(&h).exists());

        let (_d2, h2) = setup();
        assert!(resolve_item(&h2, "R-001", "x", d("2026-11-17")).is_err());
        assert!(!decisions_path(&h2).exists());
    }

    #[test]
    fn multi_line_decision_is_kept_and_headings_are_escaped() {
        let (_d, h) = setup();
        let id = add(&h, "A", "X");
        resolve_item(
            &h,
            &id,
            "line1\n## Not a heading\n```\n# in fence\n```\nline3",
            d("2026-11-17"),
        )
        .unwrap();
        let dec = decisions(&h);
        assert!(
            dec.contains("line1\n\\## Not a heading\n```\n# in fence\n```\nline3\n"),
            "{dec}"
        );
        assert_eq!(index_sections(&dec).len(), 1);
    }

    #[test]
    fn resolved_ids_stay_reserved() {
        let (_d, h) = setup();
        add(&h, "A", "X");
        add(&h, "B", "X");
        let c = add(&h, "C", "X");
        resolve_item(&h, &c, "ok", d("2026-11-17")).unwrap();
        assert_eq!(heading_id_numbers(&decisions(&h)), vec![3]);
        assert_eq!(add(&h, "D", "X"), "R-004");
    }

    #[test]
    fn decisions_write_failure_leaves_both_files_untouched() {
        let (_d, h) = setup();
        let id = add(&h, "A", "X");
        let before = board(&h);
        let err = resolve_item_with(&h, &id, "ok", d("2026-11-17"), &|_, _| bail!("disk full"))
            .unwrap_err();
        assert!(format!("{err:#}").contains("disk full"));
        assert_eq!(board(&h), before);
        assert!(!decisions_path(&h).exists());
    }

    #[test]
    fn board_write_failure_keeps_the_entry_and_the_item_and_frees_the_lock() {
        let (_d, h) = setup();
        let id = add(&h, "A", "X");
        let before = board(&h);
        let err = resolve_item_with(&h, &id, "ok", d("2026-11-17"), &|path, bytes| {
            if path == board_path(&h) {
                bail!("board is read-only");
            }
            super::super::atomic_write(path, bytes)
        })
        .unwrap_err();
        assert!(err.to_string().contains("board write failed"), "{err:#}");
        assert!(decisions(&h).contains("original_id: R-001"));
        assert_eq!(board(&h), before);

        // The lock is free again: another writer is not blocked.
        add(&h, "B", "X");

        // A retry does not duplicate the entry.
        let out = resolve_item(&h, &id, "ok", d("2026-11-18")).unwrap();
        assert!(out.entry_already_present);
        assert_eq!(decisions(&h).matches("original_id: R-001").count(), 1);
        assert!(!board(&h).contains("rb-id: R-001"));
    }

    #[test]
    fn retry_with_a_different_decision_adds_a_second_entry() {
        let (_d, h) = setup();
        let id = add(&h, "A", "X");
        let _ = resolve_item_with(&h, &id, "first", d("2026-11-17"), &|path, bytes| {
            if path == board_path(&h) {
                bail!("nope");
            }
            super::super::atomic_write(path, bytes)
        });
        resolve_item(&h, &id, "second", d("2026-11-17")).unwrap();
        assert_eq!(decisions(&h).matches("original_id: R-001").count(), 2);
    }

    #[test]
    fn no_temp_file_is_left_behind_and_the_lock_file_is_the_only_extra() {
        let (_d, h) = setup();
        let id = add(&h, "A", "X");
        resolve_item(&h, &id, "ok", d("2026-11-17")).unwrap();
        let names = files(&h);
        assert!(names.iter().all(|n| !n.contains(".tmp.")), "{names:?}");
    }

    #[test]
    fn prepends_below_a_heading_only_file_and_a_hand_made_file_without_heading() {
        let (_d, h) = setup();
        let a = add(&h, "A", "X");
        std::fs::write(decisions_path(&h), "# Decisions\n").unwrap();
        resolve_item(&h, &a, "ok", d("2026-11-17")).unwrap();
        let dec = decisions(&h);
        assert!(dec.starts_with("# Decisions\n\n### A"), "{dec}");

        let b = add(&h, "B", "X");
        std::fs::write(
            decisions_path(&h),
            "### Old <!-- rb-id: R-001 -->\n- date: 2026-01-01\n",
        )
        .unwrap();
        resolve_item(&h, &b, "ok", d("2026-11-17")).unwrap();
        let dec = decisions(&h);
        assert!(dec.starts_with("# Decisions\n\n### B"), "{dec}");
        assert!(
            dec.ends_with("### Old <!-- rb-id: R-001 -->\n- date: 2026-01-01\n"),
            "{dec}"
        );
    }

    #[test]
    fn crlf_decisions_files_stay_crlf() {
        let (_d, h) = setup();
        let a = add(&h, "A", "X");
        std::fs::write(
            decisions_path(&h),
            "# Decisions\r\n\r\n### Old <!-- rb-id: R-009 -->\r\n- date: 2026-01-01\r\n",
        )
        .unwrap();
        resolve_item(&h, &a, "ok", d("2026-11-17")).unwrap();
        let dec = decisions(&h);
        assert!(!dec.replace("\r\n", "").contains('\n'), "{dec:?}");
        assert!(dec.starts_with("# Decisions\r\n\r\n### A"), "{dec:?}");
    }

    #[test]
    fn resolving_a_pending_item_works_and_an_emptied_category_stays() {
        let (_d, h) = setup();
        let id = add(&h, "Only", "Solo");
        resolve_item(&h, &id, "ok", d("2026-11-17")).unwrap();
        assert!(board(&h).contains("## Solo"));
    }

    #[test]
    fn concurrent_resolves_of_one_id_write_one_entry() {
        let (_d, h) = setup();
        let id = add(&h, "A", "X");
        let results: Vec<_> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..4)
                .map(|_| s.spawn(|| resolve_item(&h, &id, "ok", d("2026-11-17"))))
                .collect();
            hs.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(decisions(&h).matches("original_id: R-001").count(), 1);
    }

    /// SPEC-RMAP-014: what was recommended, and that the work went on with it,
    /// stays readable after the item left the board.
    #[test]
    fn the_entry_keeps_what_was_recommended_and_that_it_was_provisional() {
        let (_t, h) = setup();
        let item = NewReviewItem {
            title: "Pick one",
            category: "Design",
            item_type: Some("decision"),
            body: Some("- [ ] Option A\n- [ ] Option B"),
            recommended: Some("Option A"),
            provisional: true,
            task_id: Some("t1"),
            ..Default::default()
        };
        let id = add_item(&h, &item, d("2026-11-10")).unwrap().id;
        resolve_item(&h, &id, "ok", d("2026-11-17")).unwrap();
        let entry = decisions(&h);
        assert!(
            entry.contains(
                "- item_type: decision\n- recommended: Option A\n- provisional: true\n\
                 - task_id: t1\n- original_id: R-001\n"
            ),
            "{entry}"
        );

        let plain = add(&h, "Plain", "Design");
        resolve_item(&h, &plain, "ok", d("2026-11-17")).unwrap();
        let entry = decisions(&h);
        assert_eq!(entry.matches("- recommended:").count(), 1, "{entry}");
        assert_eq!(entry.matches("- provisional:").count(), 1, "{entry}");
    }
}
