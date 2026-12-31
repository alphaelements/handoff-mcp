//! Automatic Review Board sync for task status changes (FR-RB-001, FR-RB-002).
//!
//! `handoff_update_task` calls [`on_status_change`] after a task's status has
//! been written, and so does every other operation that moves a task into
//! `review` or creates one there (`handoff_import_context` included):
//!
//! - a change **to** `review` of a task labelled [`AWAITING_MERGE_LABEL`] adds
//!   nothing: its work is finished and only waits to be merged;
//! - any other change **to** `review` adds one item to the [`AUTO_CATEGORY`]
//!   section of `review_board.md` (creating the board when it is missing), carrying a
//!   `- task_id:` attribute and a rich body (FR-RB-101): the task's notes,
//!   `done_criteria` checklist, linked requirements and changed files, plus
//!   the VRT images of the linked requirements' latest visual evidence;
//! - a change **away from** `review` resolves that item into the decisions
//!   archive: `done` -> `approved`, `in_progress` -> `rework`, anything else ->
//!   `superseded`.
//!
//! A task that stays in `review` follows the label too
//! ([`on_merge_wait_change`]): adding it resolves the pending item (`approved`
//! when the user had ticked its confirmation box, else `superseded`), removing
//! it files an item again.
//!
//! The item is found by its `task_id` attribute inside [`AUTO_CATEGORY`], so a
//! second move to `review` never duplicates a pending item, and an item the
//! user already resolved by hand (it left the board for the decisions file) is
//! simply not found and left alone. A task that comes back to `review` after
//! its item was resolved gets a fresh item.

use std::path::Path;

use anyhow::Result;
use chrono::NaiveDate;

use super::docs::{DocMetadata, DocSet};
use super::plan_links::is_plan_link;
use super::review_board::{add_item, board_path, read_optional, NewReviewItem};
use super::review_board_items::parse_items;
use super::review_decisions::resolve_item;
use super::review_images::{ImageCopy, ImageResolver};
use super::tasks::{DoneCriterion, TaskData, TaskLink};
use super::test_runs::{list_test_runs, VrtEvidence};

/// Category of the items this module creates and resolves.
pub const AUTO_CATEGORY: &str = "Task Review";

/// The status the Review Board follows.
const REVIEW_STATUS: &str = "review";

/// Label of a task in `review` that is finished on a branch not merged yet
/// (SPEC-RMAP-017). Nothing of it is up for review.
pub const AWAITING_MERGE_LABEL: &str = "awaiting-merge";

/// `link_type` of a task link that points at a requirement `SubItem`.
const REQUIREMENT_LINK_TYPE: &str = "requirement";

/// Most lines of a task's notes copied into the item body (FR-RB-101); the
/// rest is replaced by an ellipsis line so one task cannot flood the board.
pub const MAX_NOTE_LINES: usize = 20;

/// How many of the newest test runs are searched for VRT evidence.
const VRT_TEST_RUN_WINDOW: usize = 50;

/// Whether `data` carries [`AWAITING_MERGE_LABEL`].
pub fn is_awaiting_merge(data: &TaskData) -> bool {
    data.labels.iter().any(|l| l == AWAITING_MERGE_LABEL)
}

/// A requirement a task is linked to, for the item body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequirementRef {
    pub stable_id: String,
    /// The requirement's own description; `None` when no document defines it.
    pub title: Option<String>,
}

/// Image comparison of a task's visual evidence (RB-011 attributes).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VrtImages {
    pub expected: Option<String>,
    pub actual: Option<String>,
    pub diff: Option<String>,
    pub similarity_pct: Option<f64>,
    pub threshold: Option<f64>,
    /// The files the paths need in `.handoff/`.
    pub copies: Vec<ImageCopy>,
}

impl VrtImages {
    fn from_evidence(vrt: &VrtEvidence) -> Option<Self> {
        if vrt.baseline_path.is_none() && vrt.actual_path.is_none() {
            return None;
        }
        Some(Self {
            expected: vrt.baseline_path.clone(),
            actual: vrt.actual_path.clone(),
            diff: vrt.diff_path.clone(),
            similarity_pct: vrt.similarity_pct,
            threshold: vrt.threshold,
            copies: Vec::new(),
        })
    }

    /// Turns the paths of the evidence, relative to the project directory, into
    /// the ones the board stores. An image that cannot be used is left out: it
    /// never stops the change of status, and the returned warnings name it.
    fn resolve(&mut self, project_dir: &Path, handoff_dir: &Path) -> Vec<String> {
        let resolver = ImageResolver::new(project_dir, handoff_dir);
        let mut warnings = Vec::new();
        for (field, slot) in [
            ("expected_image", &mut self.expected),
            ("actual_image", &mut self.actual),
            ("diff_image", &mut self.diff),
        ] {
            let Some(given) = slot.take() else {
                continue;
            };
            match resolver.resolve(field, &given) {
                Ok(image) => {
                    *slot = Some(image.written);
                    self.copies.extend(image.copy);
                    warnings.extend(image.warning);
                }
                Err(e) => warnings.push(format!(
                    "the image {given:?} of the visual evidence was left out of the item: {e:#}"
                )),
            }
        }
        warnings
    }
}

/// The task as the Review Board item needs it. Only `id` matters when a task
/// leaves `review`.
#[derive(Debug, Clone, Default)]
pub struct ReviewTask {
    pub id: String,
    pub title: String,
    pub done_criteria: Vec<DoneCriterion>,
    pub notes: Option<String>,
    pub requirements: Vec<RequirementRef>,
    pub scope_paths: Vec<String>,
    pub vrt: Option<VrtImages>,
    /// It carries [`AWAITING_MERGE_LABEL`].
    pub awaiting_merge: bool,
}

impl ReviewTask {
    /// Builds the item's view of `data`: its notes and scope paths, the
    /// requirements it links to (titles looked up in the documents), and the
    /// newest VRT evidence recorded against those requirements in a test run.
    ///
    /// The lookups are best-effort enrichment: when documents or test runs
    /// cannot be read the item is still created, without the titles or
    /// images, and the reason comes back as a warning for the caller to show.
    /// `docs` are the documents when the caller has read them; the images are
    /// looked up in `project_dir`.
    pub fn from_task(
        project_dir: &Path,
        handoff_dir: &Path,
        data: &TaskData,
        docs: Option<&DocSet>,
    ) -> (Self, Vec<String>) {
        // No item is filed for it, so there is nothing to look up.
        if is_awaiting_merge(data) {
            let task = Self {
                id: data.id.clone(),
                title: data.title.clone(),
                awaiting_merge: true,
                ..Self::default()
            };
            return (task, Vec::new());
        }
        let mut warnings = Vec::new();
        let own_docs;
        let docs: &[DocMetadata] = match docs {
            Some(loaded) => loaded.docs(),
            // Nothing to look up in them.
            None if !data.task_links.iter().any(is_requirement_link) => &[],
            None => match DocSet::load(handoff_dir) {
                Ok(loaded) => {
                    own_docs = loaded;
                    own_docs.docs()
                }
                Err(e) => {
                    warnings.push(format!("requirement titles unavailable: {e:#}"));
                    &[]
                }
            },
        };
        let ids = requirement_ids(docs, data);
        let titles = requirement_titles(docs, &ids);
        let requirements = ids
            .iter()
            .map(|id| RequirementRef {
                stable_id: id.clone(),
                title: titles
                    .iter()
                    .find(|(sid, _)| sid == id)
                    .map(|(_, title)| title.clone()),
            })
            .collect();
        let mut vrt = match latest_vrt(handoff_dir, &ids) {
            Ok(vrt) => vrt,
            Err(e) => {
                warnings.push(format!("VRT evidence unavailable: {e:#}"));
                None
            }
        };
        if let Some(vrt) = &mut vrt {
            warnings.extend(vrt.resolve(project_dir, handoff_dir));
        }
        let task = Self {
            id: data.id.clone(),
            title: data.title.clone(),
            done_criteria: data.done_criteria.clone(),
            notes: data.notes.clone(),
            requirements,
            scope_paths: data.scope_paths.clone(),
            vrt,
            awaiting_merge: false,
        };
        (task, warnings)
    }
}

fn is_requirement_link(link: &TaskLink) -> bool {
    link.link_type == REQUIREMENT_LINK_TYPE
}

/// Stable ids of the requirements `data` links to, first-seen order, no
/// duplicates. A link's `label` is the id; `target` stands in without one. A
/// plan item is linked the same way and is not a requirement: it says when the
/// work is done, not what it has to meet.
fn requirement_ids(docs: &[DocMetadata], data: &TaskData) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for link in data
        .task_links
        .iter()
        .filter(|l| is_requirement_link(l) && !is_plan_link(docs, l))
    {
        let id = link.label.as_deref().unwrap_or(&link.target).trim();
        if !id.is_empty() && !ids.iter().any(|i| i == id) {
            ids.push(id.to_string());
        }
    }
    ids
}

/// `(stable_id, description)` of every requested id one of `docs` defines.
fn requirement_titles(docs: &[DocMetadata], ids: &[String]) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    for sub in docs
        .iter()
        .filter_map(|d| d.verification.as_ref())
        .flat_map(|v| v.items.iter())
        .flat_map(|i| i.sub_items.iter())
    {
        let Some(sid) = sub.stable_id.as_deref() else {
            continue;
        };
        if ids.iter().any(|i| i == sid) && !found.iter().any(|(f, _)| f == sid) {
            found.push((sid.to_string(), sub.description.clone()));
        }
    }
    found
}

/// The VRT images of the newest test run that holds visual evidence for one
/// of `ids` (the last such evidence entry of that run's row).
fn latest_vrt(handoff_dir: &Path, ids: &[String]) -> Result<Option<VrtImages>> {
    if ids.is_empty() {
        return Ok(None);
    }
    let (runs, _truncated) = list_test_runs(handoff_dir, VRT_TEST_RUN_WINDOW)?;
    for run in &runs {
        let found = run
            .checklist
            .iter()
            .filter(|row| ids.contains(&row.item_id))
            .flat_map(|row| row.evidence.iter())
            .filter_map(|e| e.vrt.as_ref().and_then(VrtImages::from_evidence))
            .next_back();
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// What an [`on_status_change`] call did, for the `handoff_update_task` reply.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncOutcome {
    /// What was added or resolved (one line each), for logs and tests.
    pub notes: Vec<String>,
    /// Non-fatal findings about the board (mixed line endings, items with a
    /// missing id); the sync still happened. The caller shows these.
    pub warnings: Vec<String>,
}

/// The decision text recorded when a task leaves `review` for `new_status`.
pub fn resolution_for(new_status: &str) -> &'static str {
    match new_status {
        "done" => "approved",
        "in_progress" => "rework",
        _ => "superseded",
    }
}

/// Syncs the board with the status change `from` -> `to` of `task`.
///
/// Does nothing when neither side is `review`. Errors are the caller's to
/// downgrade to a warning: the status change is already committed.
pub fn on_status_change(
    handoff_dir: &Path,
    task: &ReviewTask,
    from: &str,
    to: &str,
    date: NaiveDate,
) -> Result<SyncOutcome> {
    if from == to {
        return Ok(SyncOutcome::default());
    }
    if to == REVIEW_STATUS {
        if task.awaiting_merge {
            return Ok(SyncOutcome::default());
        }
        return add_for_task(handoff_dir, task, date);
    }
    if from == REVIEW_STATUS {
        let cause = format!("{from} -> {to}");
        let resolution = |_confirmed| resolution_for(to);
        return resolve_for_task(handoff_dir, &task.id, resolution, &cause, date);
    }
    Ok(SyncOutcome::default())
}

/// Syncs the board after [`AWAITING_MERGE_LABEL`] was added to or removed
/// from `task` while it stayed in `review`; `task.awaiting_merge` says which.
pub fn on_merge_wait_change(
    handoff_dir: &Path,
    task: &ReviewTask,
    date: NaiveDate,
) -> Result<SyncOutcome> {
    if task.awaiting_merge {
        let cause = format!("labelled {AWAITING_MERGE_LABEL}");
        // An item the user confirmed has had its review (SPEC-RMAP-017).
        let resolution = |confirmed| if confirmed { "approved" } else { "superseded" };
        return resolve_for_task(handoff_dir, &task.id, resolution, &cause, date);
    }
    add_for_task(handoff_dir, task, date)
}

/// The pending auto items of `task_id` on the board (none when the board does
/// not exist): each id, and whether its confirmation box is ticked.
fn pending_items(handoff_dir: &Path, task_id: &str) -> Result<Vec<(String, bool)>> {
    let text = read_optional(&board_path(handoff_dir))?;
    Ok(parse_items(&text)
        .into_iter()
        .filter(|i| i.category.as_deref() == Some(AUTO_CATEGORY))
        .filter(|i| i.task_id.as_deref() == Some(task_id))
        .filter_map(|i| i.id.map(|id| (id, i.checkbox_checked)))
        .collect())
}

fn add_for_task(handoff_dir: &Path, task: &ReviewTask, date: NaiveDate) -> Result<SyncOutcome> {
    let task_id = task.id.as_str();
    let existing = pending_items(handoff_dir, task_id)?;
    if let Some((id, _)) = existing.first() {
        return Ok(SyncOutcome {
            notes: vec![format!(
                "review_board: {id} already tracks {task_id}; no item added"
            )],
            ..Default::default()
        });
    }

    let body = render_body(task);
    let title = single_line_title(&task.title, task_id);
    let vrt = task.vrt.clone().unwrap_or_default();
    let added = add_item(
        handoff_dir,
        &NewReviewItem {
            title: &title,
            category: AUTO_CATEGORY,
            body: Some(&body),
            task_id: Some(task_id),
            expected_image: vrt.expected.as_deref(),
            actual_image: vrt.actual.as_deref(),
            diff_image: vrt.diff.as_deref(),
            similarity_pct: vrt.similarity_pct,
            threshold: vrt.threshold,
            image_copies: &vrt.copies,
            ..Default::default()
        },
        date,
    )?;
    let notes = vec![format!(
        "review_board: added {} for {task_id} ({AUTO_CATEGORY})",
        added.id
    )];
    Ok(SyncOutcome {
        notes,
        warnings: added.warnings,
    })
}

/// Resolves every pending item of `task_id`; `resolution` is asked per item,
/// with whether its confirmation box is ticked.
fn resolve_for_task(
    handoff_dir: &Path,
    task_id: &str,
    resolution: impl Fn(bool) -> &'static str,
    cause: &str,
    date: NaiveDate,
) -> Result<SyncOutcome> {
    let mut notes = Vec::new();
    let mut warnings = Vec::new();
    for (id, confirmed) in pending_items(handoff_dir, task_id)? {
        let resolution = resolution(confirmed);
        let decision = format!("resolution: {resolution} (task {task_id}: {cause})");
        let resolved = resolve_item(handoff_dir, &id, &decision, date)?;
        notes.push(format!(
            "review_board: resolved {} as {resolution}",
            resolved.id
        ));
        warnings.extend(resolved.warnings);
    }
    Ok(SyncOutcome { notes, warnings })
}

/// Item body (FR-RB-101). Sections are bold labels, never `#` headings (the
/// board reserves those for its own structure); notes are quoted line by line
/// so nothing in them can act as a heading, code fence or board marker. Every
/// free-text value is folded to one line and stripped of comment markers.
fn render_body(task: &ReviewTask) -> String {
    let title = single_line_title(&task.title, &task.id);
    let mut sections = vec![format!("Task {}: {title}", task.id)];

    if let Some(notes) = render_notes(task.notes.as_deref()) {
        sections.push(format!("**Notes**\n{notes}"));
    }

    let checked = task.done_criteria.iter().filter(|c| c.checked).count();
    let mut criteria = format!(
        "**Done criteria** ({checked}/{} checked)",
        task.done_criteria.len()
    );
    if task.done_criteria.is_empty() {
        criteria.push_str("\nNo done_criteria.");
    }
    for c in &task.done_criteria {
        let mark = if c.checked { 'x' } else { ' ' };
        criteria.push_str(&format!("\n- [{mark}] {}", sanitize_inline(&c.item)));
    }
    sections.push(criteria);

    let requirements: Vec<String> = task
        .requirements
        .iter()
        .map(|r| match r.title.as_deref().map(sanitize_inline) {
            Some(title) if !title.is_empty() => {
                format!("- {}: {title}", sanitize_inline(&r.stable_id))
            }
            _ => format!("- {}", sanitize_inline(&r.stable_id)),
        })
        .collect();
    if !requirements.is_empty() {
        sections.push(format!("**Requirements**\n{}", requirements.join("\n")));
    }

    let files: Vec<String> = task
        .scope_paths
        .iter()
        .map(|p| sanitize_inline(p).replace('`', "'"))
        .filter(|p| !p.is_empty())
        .map(|p| format!("- `{p}`"))
        .collect();
    if !files.is_empty() {
        sections.push(format!("**Changed files**\n{}", files.join("\n")));
    }

    sections.join("\n\n")
}

/// The first [`MAX_NOTE_LINES`] lines of `notes` as a block quote, with an
/// ellipsis line when more follow. `None` for absent or blank notes.
fn render_notes(notes: Option<&str>) -> Option<String> {
    let notes = notes?.trim();
    if notes.is_empty() {
        return None;
    }
    let lines: Vec<&str> = notes.lines().collect();
    let mut quoted: Vec<String> = lines
        .iter()
        .take(MAX_NOTE_LINES)
        .map(|l| {
            let l = l.trim_end().replace("<!--", "<!- -").replace("-->", "- ->");
            format!("> {l}").trim_end().to_string()
        })
        .collect();
    if lines.len() > MAX_NOTE_LINES {
        quoted.push("> ...".to_string());
    }
    Some(quoted.join("\n"))
}

/// A free-text value as one body line: whitespace folded, comment markers
/// defused.
fn sanitize_inline(text: &str) -> String {
    fold_whitespace(text)
        .replace("<!--", "<!- -")
        .replace("-->", "- ->")
}

/// A task title as a board item title: one line, no HTML comment marker, and
/// never empty (the board rejects those).
fn single_line_title(title: &str, task_id: &str) -> String {
    let folded = sanitize_inline(title);
    if folded.is_empty() {
        task_id.to_string()
    } else {
        folded
    }
}

fn fold_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::review_board::{init_board, DECISIONS_FILE};
    use crate::storage::review_decisions::decisions_path;

    fn date() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 23).unwrap()
    }

    fn setup() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path().join(".handoff");
        std::fs::create_dir_all(&h).unwrap();
        (dir, h)
    }

    fn crit(item: &str, checked: bool) -> DoneCriterion {
        DoneCriterion {
            item: item.to_string(),
            checked,
        }
    }

    fn board(h: &Path) -> String {
        std::fs::read_to_string(board_path(h)).unwrap()
    }

    fn decisions(h: &Path) -> String {
        std::fs::read_to_string(decisions_path(h)).unwrap_or_default()
    }

    fn task(id: &str, criteria: &[DoneCriterion]) -> ReviewTask {
        ReviewTask {
            id: id.to_string(),
            title: "Fix the thing".to_string(),
            done_criteria: criteria.to_vec(),
            ..Default::default()
        }
    }

    fn to_review(h: &Path, id: &str, criteria: &[DoneCriterion]) -> SyncOutcome {
        on_status_change(h, &task(id, criteria), "in_progress", "review", date()).unwrap()
    }

    fn leave_review(h: &Path, id: &str, to: &str) -> SyncOutcome {
        on_status_change(h, &task(id, &[]), "review", to, date()).unwrap()
    }

    #[test]
    fn review_creates_the_board_and_adds_an_item_with_task_id_and_unchecked_criteria() {
        let (_d, h) = setup();
        assert!(!board_path(&h).exists());
        let outcome = to_review(
            &h,
            "t1",
            &[crit("tests pass", false), crit("lint ok", true)],
        );
        assert!(outcome.notes[0].contains("R-001"), "{:?}", outcome.notes);
        let text = board(&h);
        assert!(text.contains("## Task Review"));
        assert!(text.contains("### Fix the thing <!-- rb-id: R-001 -->"));
        assert!(text.contains("- task_id: t1"));
        assert!(text.contains("- [ ] tests pass"));
        assert!(text.contains("- [x] lint ok"), "checked state is preserved");
    }

    #[test]
    fn review_reuses_an_existing_board_and_keeps_its_items() {
        let (_d, h) = setup();
        init_board(&h).unwrap();
        add_item(
            &h,
            &NewReviewItem {
                title: "Manual",
                category: "その他",
                ..Default::default()
            },
            date(),
        )
        .unwrap();
        to_review(&h, "t1", &[]);
        let text = board(&h);
        assert!(text.contains("### Manual <!-- rb-id: R-001 -->"));
        assert!(text.contains("### Fix the thing <!-- rb-id: R-002 -->"));
        assert!(text.contains("No done_criteria"), "{text}");
    }

    #[test]
    fn second_review_transition_does_not_duplicate_the_item() {
        let (_d, h) = setup();
        to_review(&h, "t1", &[]);
        let outcome = to_review(&h, "t1", &[]);
        assert!(outcome.notes[0].contains("already tracks"));
        assert_eq!(board(&h).matches("task_id: t1").count(), 1);
    }

    #[test]
    fn different_tasks_each_get_their_own_item() {
        let (_d, h) = setup();
        to_review(&h, "t1", &[]);
        to_review(&h, "t2", &[]);
        let text = board(&h);
        assert_eq!(text.matches("task_id: t1").count(), 1);
        assert_eq!(text.matches("task_id: t2").count(), 1);
    }

    #[test]
    fn a_task_id_that_is_a_prefix_of_another_is_not_confused() {
        let (_d, h) = setup();
        to_review(&h, "t10", &[]);
        let outcome = to_review(&h, "t1", &[]);
        assert!(outcome.notes[0].contains("added"), "{:?}", outcome.notes);
        assert_eq!(board(&h).matches("### Fix the thing").count(), 2);
    }

    #[test]
    fn review_to_done_resolves_as_approved() {
        let (_d, h) = setup();
        to_review(&h, "t1", &[]);
        let outcome = leave_review(&h, "t1", "done");
        assert!(outcome.notes[0].contains("approved"), "{:?}", outcome.notes);
        assert!(!board(&h).contains("task_id: t1"));
        let dec = decisions(&h);
        assert!(dec.contains("original_id: R-001"));
        assert!(dec.contains("resolution: approved"));
    }

    #[test]
    fn review_to_in_progress_resolves_as_rework() {
        let (_d, h) = setup();
        to_review(&h, "t1", &[]);
        leave_review(&h, "t1", "in_progress");
        assert!(decisions(&h).contains("resolution: rework"));
    }

    #[test]
    fn review_to_other_statuses_resolve_as_superseded() {
        for to in ["todo", "blocked", "skipped"] {
            let (_d, h) = setup();
            to_review(&h, "t1", &[]);
            leave_review(&h, "t1", to);
            assert!(decisions(&h).contains("resolution: superseded"), "{to}");
        }
    }

    #[test]
    fn manually_resolved_item_is_not_overwritten() {
        let (_d, h) = setup();
        to_review(&h, "t1", &[]);
        resolve_item(&h, "R-001", "Manual verdict: ship it", date()).unwrap();
        let before = decisions(&h);
        let outcome = leave_review(&h, "t1", "in_progress");
        assert!(outcome.notes.is_empty(), "{:?}", outcome.notes);
        assert_eq!(decisions(&h), before);
        assert!(!decisions(&h).contains("resolution: rework"));
    }

    #[test]
    fn leaving_review_without_a_board_or_item_is_a_no_op() {
        let (_d, h) = setup();
        let outcome = leave_review(&h, "t1", "done");
        assert!(outcome.notes.is_empty());
        assert!(!board_path(&h).exists());
        assert!(!h.join(DECISIONS_FILE).exists());
    }

    #[test]
    fn leaving_review_only_resolves_the_matching_task() {
        let (_d, h) = setup();
        to_review(&h, "t1", &[]);
        to_review(&h, "t2", &[]);
        leave_review(&h, "t1", "done");
        let text = board(&h);
        assert!(!text.contains("task_id: t1"));
        assert!(text.contains("task_id: t2"));
    }

    #[test]
    fn re_entering_review_after_resolution_adds_a_fresh_item() {
        let (_d, h) = setup();
        to_review(&h, "t1", &[]);
        leave_review(&h, "t1", "in_progress");
        let outcome = to_review(&h, "t1", &[]);
        assert!(outcome.notes[0].contains("R-002"), "{:?}", outcome.notes);
    }

    #[test]
    fn items_in_other_categories_with_the_same_task_id_are_left_alone() {
        let (_d, h) = setup();
        add_item(
            &h,
            &NewReviewItem {
                title: "Hand made",
                category: "設計判断",
                task_id: Some("t1"),
                ..Default::default()
            },
            date(),
        )
        .unwrap();
        let outcome = to_review(&h, "t1", &[]);
        assert!(outcome.notes[0].contains("added"));
        leave_review(&h, "t1", "done");
        assert!(board(&h).contains("### Hand made"));
    }

    #[test]
    fn a_task_waiting_for_its_merge_gets_no_item() {
        let (_d, h) = setup();
        let mut waiting = task("t1", &[]);
        waiting.awaiting_merge = true;
        let outcome = on_status_change(&h, &waiting, "in_progress", "review", date()).unwrap();
        assert!(outcome.warnings.is_empty());
        assert!(!board_path(&h).exists());
        // Another task of the same project still gets one.
        to_review(&h, "t2", &[]);
        assert!(board(&h).contains("task_id: t2"));
        assert!(!board(&h).contains("task_id: t1"));
    }

    /// SPEC-RMAP-017: an item the user had confirmed counts as approved when
    /// the task then waits for its merge; any other is superseded.
    #[test]
    fn waiting_for_a_merge_approves_a_confirmed_item_and_supersedes_another() {
        for (confirmed, resolution) in [(true, "approved"), (false, "superseded")] {
            let (_d, h) = setup();
            to_review(&h, "t1", &[]);
            if confirmed {
                let text = board(&h).replace("- [ ] 確認済み", "- [x] 確認済み");
                std::fs::write(board_path(&h), text).unwrap();
            }
            let mut waiting = task("t1", &[]);
            waiting.awaiting_merge = true;
            on_merge_wait_change(&h, &waiting, date()).unwrap();
            assert!(!board(&h).contains("task_id: t1"), "{confirmed}");
            let dec = decisions(&h);
            assert!(
                dec.contains(&format!("resolution: {resolution}")),
                "{confirmed}: {dec}"
            );
        }
    }

    #[test]
    fn transitions_not_involving_review_do_nothing() {
        let (_d, h) = setup();
        for (from, to) in [
            ("todo", "in_progress"),
            ("in_progress", "done"),
            ("review", "review"),
        ] {
            let outcome = on_status_change(&h, &task("t1", &[]), from, to, date()).unwrap();
            assert!(outcome.notes.is_empty());
        }
        assert!(!board_path(&h).exists());
    }

    #[test]
    fn awkward_titles_and_criteria_still_produce_a_valid_item() {
        let (_d, h) = setup();
        let mut t = task("t1", &[crit("# not a heading\nsecond line", false)]);
        t.title = "multi\nline <!-- evil --> title".to_string();
        on_status_change(&h, &t, "todo", "review", date()).unwrap();
        let text = board(&h);
        assert!(text.contains("### multi line <!- - evil - -> title <!-- rb-id: R-001 -->"));
        assert!(text.contains("- [ ] # not a heading second line"));
        let items = parse_items(&text);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].task_id.as_deref(), Some("t1"));
    }

    #[test]
    fn empty_title_falls_back_to_the_task_id() {
        let (_d, h) = setup();
        let mut t = task("t9", &[]);
        t.title = "  ".to_string();
        on_status_change(&h, &t, "todo", "review", date()).unwrap();
        assert!(board(&h).contains("### t9 <!-- rb-id: R-001 -->"));
    }

    fn rich_task() -> ReviewTask {
        ReviewTask {
            id: "t1".to_string(),
            title: "Fix the thing".to_string(),
            done_criteria: vec![crit("tests pass", false), crit("lint ok", true)],
            notes: Some("first note line\nsecond note line".to_string()),
            requirements: vec![
                RequirementRef {
                    stable_id: "FR-RB-101".to_string(),
                    title: Some("Rich content".to_string()),
                },
                RequirementRef {
                    stable_id: "FR-NOPE".to_string(),
                    title: None,
                },
            ],
            scope_paths: vec!["src/a.rs".to_string(), "tests/b.rs".to_string()],
            vrt: None,
            awaiting_merge: false,
        }
    }

    fn rich_body() -> String {
        let (_d, h) = setup();
        on_status_change(&h, &rich_task(), "in_progress", "review", date()).unwrap();
        board(&h)
    }

    #[test]
    fn body_carries_notes_criteria_requirements_and_changed_files() {
        let text = rich_body();
        assert!(text.contains("> first note line"), "{text}");
        assert!(text.contains("> second note line"), "{text}");
        assert!(text.contains("- [ ] tests pass") && text.contains("- [x] lint ok"));
        assert!(text.contains("- FR-RB-101: Rich content"), "{text}");
        assert!(text.contains("- FR-NOPE\n"), "no title -> bare id: {text}");
        assert!(text.contains("- `src/a.rs`") && text.contains("- `tests/b.rs`"));
    }

    #[test]
    fn body_is_never_only_the_moved_to_review_line() {
        let (_d, h) = setup();
        on_status_change(&h, &task("t1", &[]), "todo", "review", date()).unwrap();
        let text = board(&h);
        let body = text.split("- task_id: t1").nth(1).unwrap();
        assert!(body.contains("Task t1: Fix the thing"), "{body}");
        assert!(body.contains("**Done criteria**"), "{body}");
        assert!(!body.contains("moved to review"), "{body}");
    }

    #[test]
    fn notes_longer_than_twenty_lines_are_truncated_with_an_ellipsis() {
        let (_d, h) = setup();
        let mut t = task("t1", &[]);
        t.notes = Some(
            (1..=25)
                .map(|n| format!("n{n}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        on_status_change(&h, &t, "todo", "review", date()).unwrap();
        let text = board(&h);
        assert!(text.contains("> n20\n"), "{text}");
        assert!(!text.contains("n21"), "{text}");
        assert!(text.contains("> ..."), "{text}");
    }

    #[test]
    fn exactly_twenty_note_lines_are_not_truncated() {
        let (_d, h) = setup();
        let mut t = task("t1", &[]);
        t.notes = Some(
            (1..=20)
                .map(|n| format!("n{n}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        on_status_change(&h, &t, "todo", "review", date()).unwrap();
        assert!(!board(&h).contains("> ..."));
    }

    #[test]
    fn notes_with_headings_fences_and_comment_markers_keep_the_board_valid() {
        let (_d, h) = setup();
        let mut t = task("t1", &[]);
        t.notes = Some("# Heading\n```rust\nfn x() {}\n<!-- rb-id: R-099 -->".to_string());
        on_status_change(&h, &t, "todo", "review", date()).unwrap();
        let items = parse_items(&board(&h));
        assert_eq!(items.len(), 1, "{}", board(&h));
        assert_eq!(items[0].id.as_deref(), Some("R-001"));
    }

    #[test]
    fn blank_notes_and_blank_scope_entries_are_omitted() {
        let (_d, h) = setup();
        let mut t = task("t1", &[]);
        t.notes = Some("  \n ".to_string());
        t.scope_paths = vec!["  ".to_string()];
        on_status_change(&h, &t, "todo", "review", date()).unwrap();
        let text = board(&h);
        assert!(!text.contains("**Notes**"), "{text}");
        assert!(!text.contains("**Changed files**"), "{text}");
    }

    #[test]
    fn vrt_evidence_sets_the_item_image_attributes() {
        let (_d, h) = setup();
        let mut t = task("t1", &[]);
        t.vrt = Some(VrtImages {
            expected: Some("golden/a.png".to_string()),
            actual: Some("out/a.png".to_string()),
            diff: Some("out/diff.png".to_string()),
            similarity_pct: Some(99.5),
            threshold: Some(98.0),
            copies: Vec::new(),
        });
        on_status_change(&h, &t, "todo", "review", date()).unwrap();
        let text = board(&h);
        assert!(text.contains("- expected_image: golden/a.png"), "{text}");
        assert!(text.contains("- actual_image: out/a.png"), "{text}");
        assert!(text.contains("- diff_image: out/diff.png"), "{text}");
        assert!(text.contains("- similarity_pct: 99.5"), "{text}");
        assert!(text.contains("- threshold: 98"), "{text}");
    }

    #[test]
    fn no_vrt_means_no_image_attributes() {
        let text = rich_body();
        assert!(!text.contains("expected_image") && !text.contains("actual_image"));
    }

    #[test]
    fn from_task_reads_notes_scope_requirement_links_and_titles() {
        let (_d, h) = setup();
        let data = TaskData {
            id: "t1".to_string(),
            title: "T".to_string(),
            notes: Some("n".to_string()),
            scope_paths: vec!["src/x.rs".to_string()],
            task_links: vec![
                TaskLink {
                    target: "doc".to_string(),
                    link_type: "requirement".to_string(),
                    label: Some("FR-1".to_string()),
                    role: None,
                    baseline_hash: None,
                },
                TaskLink {
                    target: "http://x".to_string(),
                    link_type: "url".to_string(),
                    label: Some("not a requirement".to_string()),
                    role: None,
                    baseline_hash: None,
                },
            ],
            ..serde_json::from_str(r#"{"id":"t1","title":"T"}"#).unwrap()
        };
        let (task, warnings) = ReviewTask::from_task(_d.path(), &h, &data, None);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(task.notes.as_deref(), Some("n"));
        assert_eq!(task.scope_paths, vec!["src/x.rs"]);
        assert_eq!(task.requirements.len(), 1);
        assert_eq!(task.requirements[0].stable_id, "FR-1");
        assert!(task.vrt.is_none());
    }

    #[test]
    fn resolution_mapping() {
        assert_eq!(resolution_for("done"), "approved");
        assert_eq!(resolution_for("in_progress"), "rework");
        assert_eq!(resolution_for("todo"), "superseded");
    }
}
