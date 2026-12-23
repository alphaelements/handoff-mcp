use handoff_mcp::storage::tasks::*;
use std::fs;
use tempfile::TempDir;

fn expired_task_ids(expired: &[ExpiredLease]) -> Vec<&str> {
    expired.iter().map(|lease| lease.task_id.as_str()).collect()
}

fn setup() -> TempDir {
    tempfile::tempdir().expect("failed to create temp dir")
}

fn create_task_dir(base: &std::path::Path, dir_name: &str, status: &str, data: &TaskData) {
    let dir = base.join(dir_name);
    fs::create_dir_all(&dir).unwrap();
    write_task(&dir, status, data).unwrap();
}

fn make_task(id: &str, title: &str) -> TaskData {
    TaskData {
        id: id.to_string(),
        title: title.to_string(),
        notes: None,
        priority: None,
        created_at: None,
        updated_at: None,
        completed_at: None,
        labels: Vec::new(),
        links: Vec::new(),
        task_links: Vec::new(),
        done_criteria: Vec::new(),
        schedule: None,
        dependencies: Vec::new(),
        order: None,
        assignee: None,
        lock: None,
        scope_paths: Vec::new(),
        extra: std::collections::HashMap::new(),
    }
}

#[test]
fn write_and_read_task() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let data = make_task("t1", "Test task");
    write_task(&task_dir, "todo", &data).unwrap();

    let (read_data, status) = read_task(&task_dir).unwrap().unwrap();
    assert_eq!(read_data.id, "t1");
    assert_eq!(read_data.title, "Test task");
    assert_eq!(status, "todo");
}

#[test]
fn change_task_status() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let data = make_task("t1", "Test");
    write_task(&task_dir, "todo", &data).unwrap();

    change_status(&task_dir, "in_progress").unwrap();

    let (_, status) = read_task(&task_dir).unwrap().unwrap();
    assert_eq!(status, "in_progress");

    assert!(!task_dir.join("_task.todo.json").exists());
    assert!(task_dir.join("_task.in_progress.json").exists());
}

#[test]
fn change_to_same_status_is_noop() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let data = make_task("t1", "Test");
    write_task(&task_dir, "todo", &data).unwrap();

    change_status(&task_dir, "todo").unwrap();
    let (_, status) = read_task(&task_dir).unwrap().unwrap();
    assert_eq!(status, "todo");
}

#[test]
fn invalid_status_returns_error() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let data = make_task("t1", "Test");
    write_task(&task_dir, "todo", &data).unwrap();

    assert!(change_status(&task_dir, "invalid_status").is_err());
}

#[test]
fn next_top_level_id_empty() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    fs::create_dir_all(&tasks_dir).unwrap();

    assert_eq!(next_top_level_id(&tasks_dir).unwrap(), "t1");
}

#[test]
fn next_top_level_id_with_existing() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    fs::create_dir_all(tasks_dir.join("t1-first")).unwrap();
    fs::create_dir_all(tasks_dir.join("t3-third")).unwrap();

    assert_eq!(next_top_level_id(&tasks_dir).unwrap(), "t4");
}

#[test]
fn next_child_id_empty_parent() {
    let dir = setup();
    let parent_dir = dir.path().join("tasks/t1-parent");
    fs::create_dir_all(&parent_dir).unwrap();

    assert_eq!(next_child_id(&parent_dir, "t1").unwrap(), "t1.1");
}

#[test]
fn next_child_id_with_existing_children() {
    let dir = setup();
    let parent_dir = dir.path().join("tasks/t1-parent");
    fs::create_dir_all(parent_dir.join("t1.1-first")).unwrap();
    fs::create_dir_all(parent_dir.join("t1.2-second")).unwrap();

    assert_eq!(next_child_id(&parent_dir, "t1").unwrap(), "t1.3");
}

/// A child moved under another parent keeps its id, so its number stays
/// taken for the parent it was numbered under.
#[test]
fn next_child_id_counts_a_child_that_lives_under_another_parent() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    fs::create_dir_all(tasks_dir.join("t1-parent/t1.1-first")).unwrap();
    fs::create_dir_all(tasks_dir.join("t2-other/t1.2-moved")).unwrap();
    fs::create_dir_all(tasks_dir.join("t1.5-misplaced-at-the-top")).unwrap();

    assert_eq!(next_child_id(&tasks_dir, "t1").unwrap(), "t1.6");
}

/// Only `{parent}.{n}` and its descendants use the child number `n` of
/// `parent`: a grandchild uses the number of the child it is under (`t1.2.9`
/// uses 2, not 9), and a child of a parent whose id merely starts with the
/// same characters, or a non-numeric suffix, uses none.
#[test]
fn next_child_id_ignores_ids_that_are_not_direct_children() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    fs::create_dir_all(tasks_dir.join("t1-parent/t1.2-second/t1.2.9-grandchild")).unwrap();
    fs::create_dir_all(tasks_dir.join("t10-ten/t10.7-child-of-ten")).unwrap();
    fs::create_dir_all(tasks_dir.join("t1-parent/t1.x-not-a-number")).unwrap();
    fs::create_dir_all(tasks_dir.join("t1-parent/t1-8-dash-not-dot")).unwrap();

    assert_eq!(next_child_id(&tasks_dir, "t1").unwrap(), "t1.3");
    assert_eq!(next_child_id(&tasks_dir, "t1.2").unwrap(), "t1.2.10");
    assert_eq!(next_child_id(&tasks_dir, "t10").unwrap(), "t10.8");
}

/// The id a task file stores counts, whatever its directory is called and
/// whatever its status.
#[test]
fn next_ids_count_the_id_stored_in_a_task_file() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let renamed = tasks_dir.join("renamed-by-hand");
    fs::create_dir_all(&renamed).unwrap();
    write_task(&renamed, "done", &make_task("t7", "Top")).unwrap();
    let nested = tasks_dir.join("t1-parent/also-renamed");
    fs::create_dir_all(&nested).unwrap();
    write_task(&nested, "skipped", &make_task("t1.4", "Child")).unwrap();

    assert_eq!(next_top_level_id(&tasks_dir).unwrap(), "t8");
    assert_eq!(next_child_id(&tasks_dir, "t1").unwrap(), "t1.5");
}

#[test]
fn next_top_level_id_counts_a_task_moved_under_a_parent() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    fs::create_dir_all(tasks_dir.join("t1-first/t1.1-child/t9-moved-deep")).unwrap();
    fs::create_dir_all(tasks_dir.join("t2-second")).unwrap();

    assert_eq!(next_top_level_id(&tasks_dir).unwrap(), "t10");
}

/// A task file that cannot be parsed does not block allocation: its
/// directory name still reserves its number, and the directories below it
/// are still counted.
#[test]
fn next_ids_survive_an_unreadable_task_file() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let broken = tasks_dir.join("t4-broken");
    fs::create_dir_all(broken.join("t4.3-child")).unwrap();
    fs::write(broken.join("_task.todo.json"), "{ not json").unwrap();

    assert_eq!(next_top_level_id(&tasks_dir).unwrap(), "t5");
    assert_eq!(next_child_id(&tasks_dir, "t4").unwrap(), "t4.4");
}

#[test]
fn next_ids_start_at_one_without_a_tasks_directory() {
    let dir = setup();
    let tasks_dir = dir.path().join("no-such-dir");

    assert_eq!(next_top_level_id(&tasks_dir).unwrap(), "t1");
    assert_eq!(next_child_id(&tasks_dir, "t1").unwrap(), "t1.1");
}

/// The highest number is the last one: allocation fails instead of wrapping
/// around to a number that is in use.
#[test]
fn next_ids_fail_when_the_numbers_are_exhausted() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    fs::create_dir_all(tasks_dir.join("t4294967295-last/t4294967295.4294967295-last")).unwrap();

    let top = next_top_level_id(&tasks_dir).unwrap_err().to_string();
    assert!(top.contains("exhausted"), "{top}");
    let child = next_child_id(&tasks_dir, "t4294967295")
        .unwrap_err()
        .to_string();
    assert!(child.contains("exhausted"), "{child}");
}

/// A fresh top-level id has no descendants yet. A dotted id whose parent
/// does not exist (an older build accepted `t7.1` without a `t7`) therefore
/// keeps `t7` from being handed out: the next `t7` would be born with a
/// child it never numbered, and its own first child would be a second `t7.1`.
#[test]
fn next_top_level_id_skips_a_number_that_a_dotted_id_names_as_its_ancestor() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    fs::create_dir_all(tasks_dir.join("t1-first")).unwrap();
    fs::create_dir_all(tasks_dir.join("t7.1-orphan-at-the-top")).unwrap();
    assert_eq!(next_top_level_id(&tasks_dir).unwrap(), "t8");

    fs::create_dir_all(tasks_dir.join("t1-first/t9.4.2-orphan-below-a-task")).unwrap();
    assert_eq!(next_top_level_id(&tasks_dir).unwrap(), "t10");

    let renamed = tasks_dir.join("renamed-by-hand");
    fs::create_dir_all(&renamed).unwrap();
    write_task(&renamed, "todo", &make_task("t12.3", "Orphan")).unwrap();
    assert_eq!(next_top_level_id(&tasks_dir).unwrap(), "t13");
}

/// The same for a child number: `t1.5.1` without a `t1.5` keeps `t1.5` from
/// being handed out.
#[test]
fn next_child_id_skips_a_number_that_a_deeper_id_names_as_its_ancestor() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    fs::create_dir_all(tasks_dir.join("t1-parent/t1.2-second")).unwrap();
    fs::create_dir_all(tasks_dir.join("t1.5.1-orphan-at-the-top")).unwrap();

    assert_eq!(next_child_id(&tasks_dir, "t1").unwrap(), "t1.6");
    assert_eq!(next_child_id(&tasks_dir, "t1.5").unwrap(), "t1.5.2");
}

/// Only `t{n}` and its descendants use the number `n`: an id that merely
/// starts with `t` does not.
#[test]
fn next_top_level_id_ignores_ids_that_are_not_numbered() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    fs::create_dir_all(tasks_dir.join("t2-second")).unwrap();
    fs::create_dir_all(tasks_dir.join("t-book-custom/t-book.40-chapter")).unwrap();
    fs::create_dir_all(tasks_dir.join("task-90-not-an-id")).unwrap();
    fs::create_dir_all(tasks_dir.join("t5x.1-not-a-number")).unwrap();
    fs::create_dir_all(tasks_dir.join("x50-other-prefix")).unwrap();

    assert_eq!(next_top_level_id(&tasks_dir).unwrap(), "t3");
}

#[test]
fn implied_parent_id_is_the_id_before_the_last_dot() {
    assert_eq!(implied_parent_id("t-book.16"), Some("t-book"));
    assert_eq!(implied_parent_id("t1.2.3"), Some("t1.2"));
    assert_eq!(implied_parent_id("t1"), None);
    assert_eq!(implied_parent_id("t-book"), None);
}

#[test]
fn validate_new_task_id_rejects_an_empty_id_or_part() {
    for id in ["t1", "t-book.16", "t1.2.3", "custom-id"] {
        assert!(validate_new_task_id(id).is_ok(), "{id}");
    }
    for id in ["", ".", "t1.", ".1", "t1..2"] {
        let error = validate_new_task_id(id).unwrap_err().to_string();
        assert!(error.contains(&format!("'{id}'")), "{id}: {error}");
    }
}

/// The id becomes part of a directory name, so a path separator in it would
/// name a directory somewhere else.
#[test]
fn validate_new_task_id_rejects_a_path_separator() {
    for id in ["a/b", "/tmp/abs", "t1.a/b", "x\\y", "..\\up"] {
        let error = validate_new_task_id(id).unwrap_err().to_string();
        assert!(
            error.contains(&format!("'{id}'")) && error.contains("path separator"),
            "{id}: {error}"
        );
    }
}

#[test]
fn title_to_slug_basic() {
    assert_eq!(title_to_slug("Hello World"), "hello-world");
    assert_eq!(title_to_slug("P0: SM_RESTART"), "p0-sm-restart");
    assert_eq!(title_to_slug("  Multiple   Spaces  "), "multiple-spaces");
}

#[test]
fn title_to_slug_empty() {
    assert_eq!(title_to_slug(""), "task");
}

#[test]
fn title_to_slug_truncates_long_japanese_at_utf8_boundary() {
    let title = "あ".repeat(100);
    let slug = title_to_slug(&title);
    assert!(slug.len() <= TASK_SLUG_MAX_BYTES);
    assert_eq!(slug, "あ".repeat(40));
    assert!(String::from_utf8(slug.into_bytes()).is_ok());
}

#[test]
fn title_to_slug_truncation_leaves_no_trailing_dash() {
    // Case 1: the separator is the 41st character, so the 120-byte cut lands
    // exactly before it. Case 2 (below): the separator is the 40th character
    // and the cut lands right after it, which is what the trailing-dash trim
    // must remove.
    let title = format!("{}-{}", "あ".repeat(40), "い".repeat(10));
    let slug = title_to_slug(&title);
    assert_eq!(slug, "あ".repeat(40));
    let title = format!("{}-{}", "あ".repeat(39), "い".repeat(10));
    let slug = title_to_slug(&title);
    assert!(!slug.ends_with('-'));
    assert!(slug.len() <= TASK_SLUG_MAX_BYTES);
}

#[test]
fn title_to_slug_four_byte_chars_stay_on_boundary() {
    let slug = title_to_slug(&"𠮷".repeat(50));
    assert_eq!(slug, "𠮷".repeat(30));
}

#[test]
fn title_to_slug_short_titles_unchanged() {
    assert_eq!(title_to_slug("日本語のタイトル"), "日本語のタイトル");
    let ascii = "a".repeat(120);
    assert_eq!(title_to_slug(&ascii), ascii);
    assert_eq!(title_to_slug(&"a".repeat(130)), ascii);
}

#[test]
fn long_slug_dir_name_fits_filesystem_limit_and_resolves_by_id() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let title = "長い日本語のタイトル".repeat(10);
    let dir_name = format!("t12-{}", title_to_slug(&title));
    assert!(dir_name.len() <= 255);
    let mut data = make_task("t12", &title);
    data.title = title.clone();
    create_task_dir(&tasks_dir, &dir_name, "todo", &data);

    let found = find_task_dir_by_id(&tasks_dir, "t12").unwrap().unwrap();
    assert_eq!(found.file_name().unwrap().to_str().unwrap(), dir_name);
    let (read, _) = read_task(&found).unwrap().unwrap();
    assert_eq!(read.title, title);
}

#[test]
fn create_task_dir_all_error_reports_name_byte_length() {
    let dir = setup();
    let too_long = dir.path().join("t1-".to_string() + &"a".repeat(300));
    let err = create_task_dir_all(&too_long, "t1")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("dir name is 303 bytes"),
        "unexpected error: {err}"
    );
    assert!(err.contains("slug is 300 bytes"), "unexpected error: {err}");
}

#[test]
fn create_task_dir_all_error_counts_the_slug_after_an_id_containing_a_dash() {
    let dir = setup();
    let too_long = dir.path().join("t-vfix.4-".to_string() + &"a".repeat(300));
    let err = create_task_dir_all(&too_long, "t-vfix.4")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("dir name is 309 bytes"),
        "unexpected error: {err}"
    );
    assert!(err.contains("slug is 300 bytes"), "unexpected error: {err}");
}

#[test]
fn find_task_dir_by_id_finds_nested() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let nested = tasks_dir.join("t1-parent/t1.1-child");
    fs::create_dir_all(&nested).unwrap();
    write_task(&nested, "todo", &make_task("t1.1", "child")).unwrap();

    let found = find_task_dir_by_id(&tasks_dir, "t1.1").unwrap();
    assert!(found.is_some());
    assert!(found.unwrap().ends_with("t1.1-child"));
}

#[test]
fn find_task_dir_by_id_not_found() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    fs::create_dir_all(&tasks_dir).unwrap();

    assert!(find_task_dir_by_id(&tasks_dir, "t99").unwrap().is_none());
}

#[test]
fn find_task_dir_by_id_hyphenated_id() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let task_dir = tasks_dir.join("m2-burst-burst-mode-state-machine");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("m2-burst", "Burst mode")).unwrap();

    let found = find_task_dir_by_id(&tasks_dir, "m2-burst").unwrap();
    assert!(found.is_some(), "should find task by hyphenated id");
    assert!(found
        .unwrap()
        .ends_with("m2-burst-burst-mode-state-machine"));
}

#[test]
fn find_task_dir_by_id_hyphenated_nested() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let parent = tasks_dir.join("p1-parent");
    fs::create_dir_all(&parent).unwrap();
    write_task(&parent, "in_progress", &make_task("p1", "Parent")).unwrap();

    let child = parent.join("p1-sub-feature-impl");
    fs::create_dir_all(&child).unwrap();
    write_task(&child, "todo", &make_task("p1-sub", "Sub feature")).unwrap();

    let found = find_task_dir_by_id(&tasks_dir, "p1-sub").unwrap();
    assert!(found.is_some(), "should find nested hyphenated id");
    assert!(found.unwrap().ends_with("p1-sub-feature-impl"));
}

#[test]
fn find_task_dir_by_id_no_false_positive_on_prefix() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let task_dir = tasks_dir.join("t1-some-title");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Some title")).unwrap();

    assert!(
        find_task_dir_by_id(&tasks_dir, "t1-some")
            .unwrap()
            .is_none(),
        "should not match partial id that differs from json id"
    );
}

#[test]
fn find_task_dir_by_id_prefix_descent_three_levels() {
    // P-M5 (wiki/240-performance-design.md §4): a deeply-nested id resolves
    // by descending one directory per dot-segment instead of a full scan.
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let l1 = tasks_dir.join("t1-top");
    let l2 = l1.join("t1.1-mid");
    let l3 = l2.join("t1.1.1-leaf");
    fs::create_dir_all(&l3).unwrap();
    write_task(&l1, "todo", &make_task("t1", "Top")).unwrap();
    write_task(&l2, "todo", &make_task("t1.1", "Mid")).unwrap();
    write_task(&l3, "todo", &make_task("t1.1.1", "Leaf")).unwrap();

    let found = find_task_dir_by_id(&tasks_dir, "t1.1.1").unwrap();
    assert_eq!(found, Some(l3));
}

#[test]
fn find_task_dir_by_id_cache_hit_still_resolves() {
    // A second lookup for the same id must go through the cache-hit path
    // (verified via exists() + id re-check) and return the same directory.
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let nested = tasks_dir.join("t1-parent/t1.1-child");
    fs::create_dir_all(&nested).unwrap();
    write_task(&nested, "todo", &make_task("t1.1", "Child")).unwrap();

    let first = find_task_dir_by_id(&tasks_dir, "t1.1").unwrap().unwrap();
    let second = find_task_dir_by_id(&tasks_dir, "t1.1").unwrap().unwrap();
    assert_eq!(first, second);
    assert!(second.ends_with("t1.1-child"));
}

#[test]
fn find_task_dir_by_id_cache_invalidated_after_move() {
    // P-M5: `move_to` renames a task's directory to a new parent, so its
    // dot-notation id no longer implies its physical location. A cached
    // resolution from before the move must not be trusted afterward — the
    // id must still resolve, via the full-scan fallback.
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let parent_a = tasks_dir.join("t1-parent-a");
    let parent_b = tasks_dir.join("t2-parent-b");
    fs::create_dir_all(&parent_a).unwrap();
    fs::create_dir_all(&parent_b).unwrap();
    write_task(&parent_a, "todo", &make_task("t1", "Parent A")).unwrap();
    write_task(&parent_b, "todo", &make_task("t2", "Parent B")).unwrap();

    let child = parent_a.join("t1.1-child");
    fs::create_dir_all(&child).unwrap();
    write_task(&child, "todo", &make_task("t1.1", "Child")).unwrap();

    // Prime the cache at the id-implied location (under t1-parent-a).
    let before_move = find_task_dir_by_id(&tasks_dir, "t1.1").unwrap().unwrap();
    assert!(before_move.starts_with(&parent_a));

    // Simulate `move_to` (`handle_move` in update_task.rs): rename the whole
    // task directory under a new parent, preserving its basename.
    let moved = parent_b.join("t1.1-child");
    fs::rename(&child, &moved).unwrap();

    let after_move = find_task_dir_by_id(&tasks_dir, "t1.1").unwrap().unwrap();
    assert_eq!(
        after_move, moved,
        "id must still resolve to its new location after move_to, not a stale cached path"
    );
}

#[test]
fn find_task_dir_by_id_cache_invalidated_after_deletion() {
    // P-M5: a stale cached path for a deleted task must not be returned —
    // exists() verification must fall through to a fresh (and here,
    // negative) resolution.
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let task_dir = tasks_dir.join("t1-solo");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Solo")).unwrap();

    let first = find_task_dir_by_id(&tasks_dir, "t1").unwrap();
    assert!(first.is_some());

    fs::remove_dir_all(&task_dir).unwrap();

    let after_delete = find_task_dir_by_id(&tasks_dir, "t1").unwrap();
    assert!(
        after_delete.is_none(),
        "a stale cached path for a deleted task must not be returned"
    );
}

#[test]
fn find_task_dir_by_id_cache_invalidated_after_external_edit() {
    // P-M5: an external process/worktree editing the task file in place
    // (same directory, but the JSON `id` field no longer matches) must not
    // be masked by a stale cache hit — the cache-hit path re-reads and
    // re-verifies `id` on every lookup, not just `exists()`.
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let task_dir = tasks_dir.join("t1-solo");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Solo")).unwrap();

    let first = find_task_dir_by_id(&tasks_dir, "t1").unwrap();
    assert_eq!(first, Some(task_dir.clone()));

    // Simulate an external edit that changes the task's own id in place
    // (directory/file untouched, only its JSON content differs).
    write_task(
        &task_dir,
        "todo",
        &make_task("t1-renamed", "Solo (renamed)"),
    )
    .unwrap();

    let after_edit = find_task_dir_by_id(&tasks_dir, "t1").unwrap();
    assert!(
        after_edit.is_none(),
        "a cached path whose on-disk id changed underneath it must not be returned for the old id"
    );
}

#[test]
fn find_task_dir_by_id_cache_invalidated_after_directory_swap_bypassing_write_task() {
    // t360.20.27: `find_task_dir_by_id`'s cache-hit path now verifies via
    // the cached `TaskIndexFields` fast path (read_task_index_fields_with_
    // children) instead of the full `TaskData` (read_task). That fast path
    // has its own process-wide cache keyed by `(path, len, mtime_ns)`
    // (t370.13) — this test makes sure swapping the directory's content out
    // from under a *primed* `TASK_DIR_CACHE` entry, via a raw write that
    // bypasses `write_task`'s own explicit cache invalidation, is still
    // caught: the on-disk id changed, so the `(len, mtime_ns)` stamp changed
    // too, forcing a real re-parse instead of serving a stale `TaskIndexFields`
    // hit for the old id.
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let task_dir = tasks_dir.join("t1-solo");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Solo")).unwrap();

    // Prime both TASK_DIR_CACHE and the TaskIndexFields cache for this path.
    let first = find_task_dir_by_id(&tasks_dir, "t1").unwrap();
    assert_eq!(first, Some(task_dir.clone()));

    // Simulate the directory being swapped to a completely different task's
    // content (same path, same filename) via a raw write that bypasses
    // `write_task`'s explicit `invalidate_task_index_fields_cache` call —
    // only the (len, mtime_ns) stamp can catch this.
    let file_path = task_dir.join("_task.todo.json");
    let content = fs::read_to_string(&file_path).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&content).unwrap();
    value["id"] = serde_json::json!("t1-different-task-now");
    value["title"] = serde_json::json!("A completely different task occupies this directory");
    fs::write(&file_path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

    let after_swap = find_task_dir_by_id(&tasks_dir, "t1").unwrap();
    assert!(
        after_swap.is_none(),
        "a directory whose on-disk id changed underneath a cached TaskIndexFields entry \
         must not still resolve for the old id"
    );
}

#[test]
fn build_task_index_basic() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");

    create_task_dir(
        &tasks_dir,
        "t1-parent",
        "in_progress",
        &make_task("t1", "Parent"),
    );
    create_task_dir(
        &tasks_dir.join("t1-parent"),
        "t1.1-child",
        "done",
        &make_task("t1.1", "Child Done"),
    );
    create_task_dir(&tasks_dir, "t2-other", "todo", &make_task("t2", "Other"));

    let (tree, summary) = build_task_index(&tasks_dir, 10).unwrap();
    assert_eq!(summary.total, 3);
    assert_eq!(*summary.by_status.get("in_progress").unwrap_or(&0), 1);
    assert_eq!(*summary.by_status.get("done").unwrap_or(&0), 1);
    assert_eq!(*summary.by_status.get("todo").unwrap_or(&0), 1);

    assert_eq!(tree.len(), 2);
    let t1 = tree.iter().find(|t| t.id == "t1").unwrap();
    assert_eq!(t1.children.len(), 1);
    assert_eq!(t1.children[0].id, "t1.1");
}

#[test]
fn build_task_index_done_limit() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");

    for i in 1..=5 {
        create_task_dir(
            &tasks_dir,
            &format!("t{i}-task-{i}"),
            "done",
            &make_task(&format!("t{i}"), &format!("Task {i}")),
        );
    }

    let (tree, summary) = build_task_index(&tasks_dir, 3).unwrap();
    assert_eq!(summary.total, 5);
    assert_eq!(*summary.by_status.get("done").unwrap(), 5);
    assert_eq!(tree.len(), 3);
}

#[test]
fn build_task_index_reclaims_expired_lease_in_one_pass() {
    // P-M6 (wiki/240-performance-design.md §4): build_task_index folds lease
    // reclamation into its own single recursive pass — a caller no longer
    // needs a separate `scan_expired_leases` call beforehand for the
    // returned tree to reflect a reverted lease.
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let task_dir = tasks_dir.join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let mut data = make_task("t1", "Test");
    data.lock = Some(TaskLock {
        agent_id: "agent-old".to_string(),
        session_id: "session-old".to_string(),
        claimed_at: "2020-01-01T00:00:00+00:00".to_string(),
        lease_expires_at: "2020-01-01T00:30:00+00:00".to_string(),
        lease_ttl_seconds: 1800,
    });
    write_task(&task_dir, "in_progress", &data).unwrap();

    let mut expired = Vec::new();
    let (tree, _summary) = build_task_index_with_expiry(&tasks_dir, 10, &mut expired).unwrap();
    assert_eq!(expired_task_ids(&expired), ["t1"]);

    let node = tree.iter().find(|t| t.id == "t1").unwrap();
    assert_eq!(
        node.status, "todo",
        "reverted status must show in the tree returned by this same pass"
    );
    assert!(
        node.lock.is_none(),
        "cleared lock must show in the tree returned by this same pass"
    );

    // On-disk state must also be reverted, matching scan_expired_leases's
    // own contract (same test as
    // scan_expired_leases_reverts_expired_task_to_todo_and_clears_lock).
    let (after, status) = read_task(&task_dir).unwrap().unwrap();
    assert!(after.lock.is_none());
    assert_eq!(status, "todo");

    let events_path = dir.path().join("events.jsonl");
    let content = fs::read_to_string(&events_path)
        .expect("events.jsonl must exist after an expired lease is reclaimed");
    assert!(content.contains("task.expired"));
}

#[test]
fn build_task_index_surfaces_active_lock_in_tree() {
    // P-M6: TaskIndex now carries `lock`, so a consumer (handoff_dashboard)
    // can read per-task claim state straight off the tree instead of a
    // second full scan.
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let task_dir = tasks_dir.join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let mut data = make_task("t1", "Test");
    let future = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    data.lock = Some(TaskLock {
        agent_id: "agent-1".to_string(),
        session_id: "session-1".to_string(),
        claimed_at: chrono::Utc::now().to_rfc3339(),
        lease_expires_at: future,
        lease_ttl_seconds: 1800,
    });
    write_task(&task_dir, "in_progress", &data).unwrap();

    let (tree, _summary) = build_task_index(&tasks_dir, 10).unwrap();
    let node = tree.iter().find(|t| t.id == "t1").unwrap();
    let lock = node
        .lock
        .as_ref()
        .expect("active lock must be present on the TaskIndex node");
    assert_eq!(lock.agent_id, "agent-1");
    assert_eq!(node.status, "in_progress");
}

#[test]
fn build_task_index_ignores_non_expired_and_unlocked_tasks() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    create_task_dir(&tasks_dir, "t1-plain", "todo", &make_task("t1", "Plain"));

    let mut expired = Vec::new();
    let (_tree, _summary) = build_task_index_with_expiry(&tasks_dir, 10, &mut expired).unwrap();
    assert!(expired.is_empty());
}

#[test]
fn build_task_index_read_only_does_not_reclaim_expired_lease() {
    // Rework round 2 (reviewer MAJOR): `build_task_index` (as opposed to
    // `build_task_index_with_expiry`) must stay a pure read: it may surface
    // an expired lock as-is, but it must never write back to the task file
    // or append a `task.expired` event. Read-only tools (handoff_get_metrics,
    // capacity, assignees, auto_schedule) and cross-project child scans
    // (list_tasks/load_context) rely on this — they must not mutate a task
    // tree, in this or any other project, just by reading it.
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let task_dir = tasks_dir.join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let mut data = make_task("t1", "Test");
    data.lock = Some(TaskLock {
        agent_id: "agent-old".to_string(),
        session_id: "session-old".to_string(),
        claimed_at: "2020-01-01T00:00:00+00:00".to_string(),
        lease_expires_at: "2020-01-01T00:30:00+00:00".to_string(),
        lease_ttl_seconds: 1800,
    });
    write_task(&task_dir, "in_progress", &data).unwrap();

    let (tree, _summary) = build_task_index(&tasks_dir, 10).unwrap();
    let node = tree.iter().find(|t| t.id == "t1").unwrap();
    assert_eq!(
        node.status, "in_progress",
        "read-only build_task_index must not revert an expired lease's status"
    );
    assert!(
        node.lock.is_some(),
        "read-only build_task_index must still surface the (expired) lock, not clear it"
    );

    // On-disk state must be untouched.
    let (after, status) = read_task(&task_dir).unwrap().unwrap();
    assert!(
        after.lock.is_some(),
        "read-only build_task_index must not write back to the task file"
    );
    assert_eq!(status, "in_progress");

    let events_path = dir.path().join("events.jsonl");
    assert!(
        !events_path.exists(),
        "read-only build_task_index must not append a task.expired event"
    );
}

#[test]
fn build_task_index_with_expiry_reclaims_lease_under_truncated_done_parent() {
    // Rework round 2 (reviewer MAJOR): when a done parent is past
    // `done_task_limit` and its subtree is excluded from `tree`/`summary`,
    // its descendants' expired leases must still be reclaimed — otherwise a
    // dead agent's lock on an in_progress child of an old done task would
    // never be cleared by list_tasks/load_context (only unbounded
    // `handoff_dashboard` would ever see it).
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");

    let parent_dir = tasks_dir.join("t1-parent-done");
    fs::create_dir_all(&parent_dir).unwrap();
    write_task(&parent_dir, "done", &make_task("t1", "Parent Done")).unwrap();

    let child_dir = parent_dir.join("t1.1-child");
    fs::create_dir_all(&child_dir).unwrap();
    let mut child_data = make_task("t1.1", "Child");
    child_data.lock = Some(TaskLock {
        agent_id: "agent-old".to_string(),
        session_id: "session-old".to_string(),
        claimed_at: "2020-01-01T00:00:00+00:00".to_string(),
        lease_expires_at: "2020-01-01T00:30:00+00:00".to_string(),
        lease_ttl_seconds: 1800,
    });
    write_task(&child_dir, "in_progress", &child_data).unwrap();

    // done_task_limit=0: the done parent is truncated out of `tree` on sight.
    let mut expired = Vec::new();
    let (tree, _summary) = build_task_index_with_expiry(&tasks_dir, 0, &mut expired).unwrap();
    assert!(
        tree.iter().all(|t| t.id != "t1"),
        "the done parent must still be truncated out of the returned tree"
    );
    assert_eq!(
        expired_task_ids(&expired),
        vec!["t1.1".to_string()],
        "the truncated parent's child lease must still be reclaimed"
    );

    let (after, status) = read_task(&child_dir).unwrap().unwrap();
    assert!(after.lock.is_none());
    assert_eq!(status, "todo");
}

#[test]
fn build_task_index_with_expiry_unreadable_task_under_truncated_done_parent_is_best_effort() {
    // The reclaim-only walk of a truncated (hidden) subtree exists purely for
    // its lease-reclaim side effect. Before that walk existed, a hidden
    // subtree was never read at all, so a corrupt task file inside it could
    // not fail list_tasks/load_context. The walk must stay best-effort: an
    // unreadable task there is skipped, not propagated as an `Err`, while
    // readable siblings are still reclaimed.
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");

    let parent_dir = tasks_dir.join("t1-parent-done");
    fs::create_dir_all(&parent_dir).unwrap();
    write_task(&parent_dir, "done", &make_task("t1", "Parent Done")).unwrap();

    let corrupt_dir = parent_dir.join("t1.1-corrupt");
    fs::create_dir_all(&corrupt_dir).unwrap();
    fs::write(corrupt_dir.join("_task.todo.json"), "{ not valid json").unwrap();

    let child_dir = parent_dir.join("t1.2-child");
    fs::create_dir_all(&child_dir).unwrap();
    let mut child_data = make_task("t1.2", "Child");
    child_data.lock = Some(TaskLock {
        agent_id: "agent-old".to_string(),
        session_id: "session-old".to_string(),
        claimed_at: "2020-01-01T00:00:00+00:00".to_string(),
        lease_expires_at: "2020-01-01T00:30:00+00:00".to_string(),
        lease_ttl_seconds: 1800,
    });
    write_task(&child_dir, "in_progress", &child_data).unwrap();

    let mut expired = Vec::new();
    let (_tree, _summary) = build_task_index_with_expiry(&tasks_dir, 0, &mut expired).expect(
        "an unreadable task in a truncated subtree must not fail build_task_index_with_expiry",
    );
    assert_eq!(expired_task_ids(&expired), ["t1.2"]);
}

#[cfg(unix)]
#[test]
fn build_task_index_with_expiry_reclaim_failure_is_best_effort() {
    // Rework round 2 (reviewer MAJOR): a reclaim failure (e.g. the task
    // directory cannot be written to) must not fail the whole call — it must
    // be logged and treated as "leave this node's lock as last read",
    // matching the old best-effort `let _ = scan_expired_leases(..)`
    // semantics, so one project's I/O trouble can't remove it (or another
    // project) from handoff_dashboard, nor fail list_tasks/load_context.
    use std::os::unix::fs::PermissionsExt;

    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let task_dir = tasks_dir.join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let mut data = make_task("t1", "Test");
    data.lock = Some(TaskLock {
        agent_id: "agent-old".to_string(),
        session_id: "session-old".to_string(),
        claimed_at: "2020-01-01T00:00:00+00:00".to_string(),
        lease_expires_at: "2020-01-01T00:30:00+00:00".to_string(),
        lease_ttl_seconds: 1800,
    });
    write_task(&task_dir, "in_progress", &data).unwrap();

    // No `.lock` file exists yet, so opening one for the flock requires
    // creating it — make the directory read-only so that create fails.
    let original_perms = fs::metadata(&task_dir).unwrap().permissions();
    let mut readonly_perms = original_perms.clone();
    readonly_perms.set_mode(0o555);
    fs::set_permissions(&task_dir, readonly_perms).unwrap();

    let mut expired = Vec::new();
    let result = build_task_index_with_expiry(&tasks_dir, 10, &mut expired);

    // Restore permissions before any assertion can panic and leak a
    // non-writable temp dir.
    fs::set_permissions(&task_dir, original_perms).unwrap();

    let (tree, _summary) = result.expect(
        "a reclaim failure on one task must not fail the whole build_task_index_with_expiry call",
    );
    assert!(
        expired.is_empty(),
        "a task whose reclaim failed must not be reported as expired"
    );
    let node = tree.iter().find(|t| t.id == "t1").unwrap();
    assert_eq!(
        node.status, "in_progress",
        "a reclaim failure must leave the pre-check snapshot as read, not guess at a new state"
    );
    assert!(node.lock.is_some());
}

#[test]
fn validate_done_unchecked_criteria_fails() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let data = TaskData {
        done_criteria: vec![
            DoneCriterion {
                item: "test passes".to_string(),
                checked: true,
            },
            DoneCriterion {
                item: "review done".to_string(),
                checked: false,
            },
        ],
        ..make_task("t1", "Test")
    };

    assert!(validate_done_transition(&task_dir, &data).is_err());
}

#[test]
fn validate_done_all_checked_passes() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let data = TaskData {
        done_criteria: vec![DoneCriterion {
            item: "test passes".to_string(),
            checked: true,
        }],
        ..make_task("t1", "Test")
    };

    assert!(validate_done_transition(&task_dir, &data).is_ok());
}

#[test]
fn validate_done_child_not_terminal_fails() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    create_task_dir(
        &task_dir,
        "t1.1-child",
        "in_progress",
        &make_task("t1.1", "Child"),
    );

    let data = make_task("t1", "Parent");
    assert!(validate_done_transition(&task_dir, &data).is_err());
}

#[test]
fn validate_done_child_all_terminal_passes() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    create_task_dir(
        &task_dir,
        "t1.1-child-a",
        "done",
        &make_task("t1.1", "Child A"),
    );
    create_task_dir(
        &task_dir,
        "t1.2-child-b",
        "skipped",
        &make_task("t1.2", "Child B"),
    );

    let data = make_task("t1", "Parent");
    assert!(validate_done_transition(&task_dir, &data).is_ok());
}

#[test]
fn validate_skipped_child_not_terminal_fails() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    create_task_dir(&task_dir, "t1.1-child", "todo", &make_task("t1.1", "Child"));

    let data = make_task("t1", "Parent");
    assert!(validate_skipped_transition(&task_dir, &data).is_err());
}

#[test]
fn is_valid_priority_accepts_valid() {
    assert!(is_valid_priority("low"));
    assert!(is_valid_priority("medium"));
    assert!(is_valid_priority("high"));
}

#[test]
fn is_valid_priority_rejects_invalid() {
    assert!(!is_valid_priority("critical"));
    assert!(!is_valid_priority("urgent"));
    assert!(!is_valid_priority(""));
    assert!(!is_valid_priority("HIGH"));
}

#[test]
fn validate_priority_none_is_ok() {
    assert!(validate_priority(None).is_ok());
}

#[test]
fn validate_priority_valid_is_ok() {
    assert!(validate_priority(Some("low")).is_ok());
    assert!(validate_priority(Some("medium")).is_ok());
    assert!(validate_priority(Some("high")).is_ok());
}

fn make_task_with_deps(id: &str, title: &str, deps: &[&str]) -> TaskData {
    let mut t = make_task(id, title);
    t.dependencies = deps.iter().map(|s| s.to_string()).collect();
    t
}

#[test]
fn find_dependents_finds_direct_child() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    create_task_dir(
        &tasks_dir,
        "t74.4-group-index",
        "done",
        &make_task("t74.4", "Group index"),
    );
    create_task_dir(
        &tasks_dir,
        "t74.6-marquee-wire",
        "todo",
        &make_task_with_deps("t74.6", "Wire marquee selection", &["t74.4"]),
    );

    let deps = find_dependents(&tasks_dir, "t74.4").unwrap();
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0].id, "t74.6");
    assert_eq!(deps[0].title, "Wire marquee selection");
    assert_eq!(deps[0].status, "todo");
}

#[test]
fn find_dependents_none_found() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    create_task_dir(&tasks_dir, "t1-solo", "todo", &make_task("t1", "Solo task"));

    let deps = find_dependents(&tasks_dir, "t1").unwrap();
    assert!(deps.is_empty());
}

#[test]
fn find_dependents_finds_nested_dependent() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let parent = tasks_dir.join("t74-epic");
    fs::create_dir_all(&parent).unwrap();
    write_task(&parent, "in_progress", &make_task("t74", "Epic")).unwrap();

    let child = parent.join("t74.4-group-index");
    fs::create_dir_all(&child).unwrap();
    write_task(&child, "done", &make_task("t74.4", "Group index")).unwrap();

    let sibling = parent.join("t74.6-marquee-wire");
    fs::create_dir_all(&sibling).unwrap();
    write_task(
        &sibling,
        "todo",
        &make_task_with_deps("t74.6", "Wire marquee selection", &["t74.4"]),
    )
    .unwrap();

    let deps = find_dependents(&tasks_dir, "t74.4").unwrap();
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0].id, "t74.6");
}

#[test]
fn find_dependents_multiple_sorted_by_id() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    create_task_dir(&tasks_dir, "t1-base", "done", &make_task("t1", "Base"));
    create_task_dir(
        &tasks_dir,
        "t3-consumer",
        "todo",
        &make_task_with_deps("t3", "Consumer B", &["t1"]),
    );
    create_task_dir(
        &tasks_dir,
        "t2-consumer",
        "todo",
        &make_task_with_deps("t2", "Consumer A", &["t1"]),
    );

    let deps = find_dependents(&tasks_dir, "t1").unwrap();
    let ids: Vec<&str> = deps.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, vec!["t2", "t3"]);
}

#[test]
fn find_dependents_carries_notes_and_done_criteria_without_a_second_lookup() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    create_task_dir(&tasks_dir, "t1-base", "done", &make_task("t1", "Base"));

    let mut dependent = make_task_with_deps("t2", "Wires t1's function in", &["t1"]);
    dependent.notes = Some("Wires t1's build_group_index into capabilities_for()".to_string());
    dependent.done_criteria = vec![DoneCriterion {
        item: "dispatch table updated".to_string(),
        checked: false,
    }];
    create_task_dir(&tasks_dir, "t2-consumer", "todo", &dependent);

    let deps = find_dependents(&tasks_dir, "t1").unwrap();
    assert_eq!(deps.len(), 1);
    assert_eq!(
        deps[0].notes.as_deref(),
        Some("Wires t1's build_group_index into capabilities_for()")
    );
    assert_eq!(deps[0].done_criteria.len(), 1);
    assert_eq!(deps[0].done_criteria[0].item, "dispatch table updated");
}

#[test]
fn validate_priority_invalid_is_err() {
    let err = validate_priority(Some("critical")).unwrap_err();
    assert!(err.to_string().contains("Invalid priority"));
    assert!(err.to_string().contains("critical"));
}

// ---- TaskLock / claim_task / release_task (t240.6) ----

/// `release_task_checked` with no guard on the status change.
fn release_task(
    task_dir: &std::path::Path,
    agent_id: &str,
    revert_status: &str,
    handoff_dir: &std::path::Path,
) -> anyhow::Result<(TaskData, bool)> {
    release_task_checked(
        task_dir,
        agent_id,
        revert_status,
        handoff_dir,
        |_, _| Ok(()),
    )
}

#[test]
fn task_lock_serde_round_trip() {
    let lock = TaskLock {
        agent_id: "agent-1".to_string(),
        session_id: "s-1".to_string(),
        claimed_at: "2026-08-21T00:00:00+00:00".to_string(),
        lease_expires_at: "2026-08-21T00:30:00+00:00".to_string(),
        lease_ttl_seconds: 1800,
    };
    let json = serde_json::to_string(&lock).unwrap();
    let back: TaskLock = serde_json::from_str(&json).unwrap();
    assert_eq!(back.agent_id, "agent-1");
    assert_eq!(back.session_id, "s-1");
    assert_eq!(back.lease_ttl_seconds, 1800);
}

#[test]
fn task_data_lock_field_does_not_leak_into_extra() {
    // Regression for spec 3.7.1: `lock` must be declared before the
    // `#[serde(flatten)]` extra map so a "lock" JSON key deserializes into
    // the typed field, not into `extra`.
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let mut data = make_task("t1", "Test task");
    data.lock = Some(TaskLock {
        agent_id: "agent-1".to_string(),
        session_id: "s-1".to_string(),
        claimed_at: "2026-08-21T00:00:00+00:00".to_string(),
        lease_expires_at: "2026-08-21T00:30:00+00:00".to_string(),
        lease_ttl_seconds: 1800,
    });
    write_task(&task_dir, "todo", &data).unwrap();

    let (read_data, _) = read_task(&task_dir).unwrap().unwrap();
    assert!(!read_data.extra.contains_key("lock"));
    assert_eq!(
        read_data.lock.as_ref().unwrap().agent_id,
        "agent-1".to_string()
    );
}

#[test]
fn claim_task_sets_lock_and_moves_to_in_progress() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Test")).unwrap();

    let (data, _) = claim_task(&task_dir, "agent-1", "session-1", 1800, dir.path()).unwrap();

    assert!(data.lock.is_some());
    let lock = data.lock.unwrap();
    assert_eq!(lock.agent_id, "agent-1");
    assert_eq!(lock.session_id, "session-1");
    assert_eq!(lock.lease_ttl_seconds, 1800);

    let (_, status) = read_task(&task_dir).unwrap().unwrap();
    assert_eq!(status, "in_progress");
}

#[test]
fn claim_task_already_claimed_by_valid_lease_returns_error() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Test")).unwrap();

    claim_task(&task_dir, "agent-1", "session-1", 1800, dir.path()).unwrap();

    let err = claim_task(&task_dir, "agent-2", "session-2", 1800, dir.path()).unwrap_err();
    assert!(err.to_string().contains("agent-1"));
}

#[test]
fn claim_task_with_expired_lease_is_overwritten() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let mut data = make_task("t1", "Test");
    data.lock = Some(TaskLock {
        agent_id: "agent-old".to_string(),
        session_id: "session-old".to_string(),
        claimed_at: "2020-01-01T00:00:00+00:00".to_string(),
        lease_expires_at: "2020-01-01T00:30:00+00:00".to_string(),
        lease_ttl_seconds: 1800,
    });
    write_task(&task_dir, "in_progress", &data).unwrap();

    let (claimed, _) = claim_task(&task_dir, "agent-new", "session-new", 1800, dir.path()).unwrap();
    assert_eq!(claimed.lock.unwrap().agent_id, "agent-new");
}

#[test]
fn release_task_clears_lock_and_reverts_status() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Test")).unwrap();

    claim_task(&task_dir, "agent-1", "session-1", 1800, dir.path()).unwrap();
    release_task(&task_dir, "agent-1", "todo", dir.path()).unwrap();

    let (data, status) = read_task(&task_dir).unwrap().unwrap();
    assert!(data.lock.is_none());
    assert_eq!(status, "todo");
}

#[test]
fn release_task_by_non_owner_returns_error() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Test")).unwrap();

    claim_task(&task_dir, "agent-1", "session-1", 1800, dir.path()).unwrap();

    let err = release_task(&task_dir, "agent-2", "todo", dir.path()).unwrap_err();
    assert!(err.to_string().contains("agent-1"));

    // Lock must remain intact after the rejected release.
    let (data, _) = read_task(&task_dir).unwrap().unwrap();
    assert_eq!(data.lock.unwrap().agent_id, "agent-1");
}

#[test]
fn release_task_by_unknown_identity_is_rejected_even_if_lock_owner_is_also_unknown() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Test")).unwrap();

    // Two different, never-registered callers both resolve to the fallback
    // sentinel "unknown" agent_id. The first claims the task...
    claim_task(&task_dir, UNKNOWN_IDENTITY, "session-a", 1800, dir.path()).unwrap();

    // ...a second, distinct unregistered caller must NOT be able to release
    // it just because their identity also collapsed to "unknown".
    let err = release_task(&task_dir, UNKNOWN_IDENTITY, "todo", dir.path()).unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("unknown")
            || err.to_string().to_lowercase().contains("identity"),
        "expected rejection referencing the unresolved identity, got: {err}"
    );

    // Lock must remain intact after the rejected release.
    let (data, _) = read_task(&task_dir).unwrap().unwrap();
    assert!(
        data.lock.is_some(),
        "lock must not be cleared by a rejected release"
    );
}

#[test]
fn claim_then_release_appends_their_events_to_events_jsonl() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Test")).unwrap();

    claim_task(&task_dir, "agent-1", "session-1", 1800, dir.path()).unwrap();
    release_task(&task_dir, "agent-1", "todo", dir.path()).unwrap();

    let events_path = dir.path().join("events.jsonl");
    let content = fs::read_to_string(&events_path).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    assert_eq!(lines.len(), 3);

    let changed: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(changed["event"], "task.status_changed");
    assert_eq!(changed["agent_id"], "agent-1");
    assert_eq!(changed["detail"], r#"{"from":"todo","to":"in_progress"}"#);

    let claimed: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(claimed["event"], "task.claimed");
    assert_eq!(claimed["task_id"], "t1");
    assert_eq!(claimed["agent_id"], "agent-1");
    assert_eq!(claimed["session_id"], "session-1");

    let released: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(released["event"], "task.released");
    assert_eq!(released["task_id"], "t1");
    assert_eq!(released["agent_id"], "agent-1");
}

#[test]
fn scan_expired_leases_reverts_expired_task_to_todo_and_clears_lock() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let task_dir = tasks_dir.join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let mut data = make_task("t1", "Test");
    data.lock = Some(TaskLock {
        agent_id: "agent-old".to_string(),
        session_id: "session-old".to_string(),
        claimed_at: "2020-01-01T00:00:00+00:00".to_string(),
        lease_expires_at: "2020-01-01T00:30:00+00:00".to_string(),
        lease_ttl_seconds: 1800,
    });
    write_task(&task_dir, "in_progress", &data).unwrap();

    let mut expired = Vec::new();
    scan_expired_leases(&tasks_dir, &mut expired).unwrap();
    assert_eq!(expired_task_ids(&expired), ["t1"]);

    let (after, status) = read_task(&task_dir).unwrap().unwrap();
    assert!(after.lock.is_none());
    assert_eq!(status, "todo");

    // scan_expired_leases must append a task.expired event to events.jsonl
    // (spec 3.6, 6.6) — not just revert the lock/status in-place.
    let events_path = dir.path().join("events.jsonl");
    let content = fs::read_to_string(&events_path)
        .expect("events.jsonl must exist after an expired lease is reclaimed");
    let lines: Vec<&str> = content.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "expected exactly one task.expired event, got: {content:?}"
    );
    let event: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(event["event"], "task.expired");
    assert_eq!(event["task_id"], "t1");
}

/// Regression coverage (t250.6, FR-2.6, same bug class as the round-1 rework
/// finding for handle_claim/handle_release): an expired lease reverting via
/// `scan_expired_leases` must also drop the task from the previous owner's
/// `AgentRecord.claimed_tasks`, not just clear the task's own lock.
#[test]
fn scan_expired_leases_removes_task_from_previous_owners_claimed_tasks() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    let task_dir = tasks_dir.join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    handoff_mcp::storage::agents::write_agent(
        dir.path(),
        &handoff_mcp::storage::agents::AgentRecord {
            agent_id: "agent-old".to_string(),
            session_id: Some("session-old".to_string()),
            worktree: dir.path().to_path_buf(),
            branch: None,
            pid: None,
            registered_at: chrono::Utc::now(),
            last_heartbeat: chrono::Utc::now(),
            status: handoff_mcp::storage::agents::AgentStatus::Active,
            claimed_tasks: vec!["t1".to_string()],
            metadata: Default::default(),
        },
    )
    .unwrap();

    let mut data = make_task("t1", "Test");
    data.lock = Some(TaskLock {
        agent_id: "agent-old".to_string(),
        session_id: "session-old".to_string(),
        claimed_at: "2020-01-01T00:00:00+00:00".to_string(),
        lease_expires_at: "2020-01-01T00:30:00+00:00".to_string(),
        lease_ttl_seconds: 1800,
    });
    write_task(&task_dir, "in_progress", &data).unwrap();

    let mut expired = Vec::new();
    scan_expired_leases(&tasks_dir, &mut expired).unwrap();
    assert_eq!(expired_task_ids(&expired), ["t1"]);

    let record = handoff_mcp::storage::agents::read_agent(dir.path(), "agent-old")
        .unwrap()
        .unwrap();
    assert!(
        record.claimed_tasks.is_empty(),
        "expired lease's owner should no longer list the task as claimed: {:?}",
        record.claimed_tasks
    );
}

#[test]
fn scan_expired_leases_ignores_non_expired_and_unlocked_tasks() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");

    // Unlocked task.
    let plain_dir = tasks_dir.join("t1-plain");
    fs::create_dir_all(&plain_dir).unwrap();
    write_task(&plain_dir, "todo", &make_task("t1", "Plain")).unwrap();

    // Locked but not yet expired.
    let active_dir = tasks_dir.join("t2-active");
    fs::create_dir_all(&active_dir).unwrap();
    let mut active_data = make_task("t2", "Active");
    let future = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    active_data.lock = Some(TaskLock {
        agent_id: "agent-1".to_string(),
        session_id: "session-1".to_string(),
        claimed_at: chrono::Utc::now().to_rfc3339(),
        lease_expires_at: future,
        lease_ttl_seconds: 1800,
    });
    write_task(&active_dir, "in_progress", &active_data).unwrap();

    let mut expired = Vec::new();
    scan_expired_leases(&tasks_dir, &mut expired).unwrap();
    assert!(expired.is_empty());

    let (_, active_status) = read_task(&active_dir).unwrap().unwrap();
    assert_eq!(active_status, "in_progress");
}

#[test]
fn concurrent_claim_from_two_threads_only_one_succeeds() {
    use std::sync::Arc;
    use std::thread;

    let dir = setup();
    let task_dir = Arc::new(dir.path().join("t1-test"));
    fs::create_dir_all(task_dir.as_path()).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Test")).unwrap();

    let barrier = Arc::new(std::sync::Barrier::new(2));

    let handoff_dir = Arc::new(dir.path().to_path_buf());

    let handles: Vec<_> = (0..2)
        .map(|i| {
            let task_dir = Arc::clone(&task_dir);
            let handoff_dir = Arc::clone(&handoff_dir);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                claim_task(
                    &task_dir,
                    &format!("agent-{i}"),
                    &format!("session-{i}"),
                    1800,
                    &handoff_dir,
                )
            })
        })
        .collect();

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let successes = results.iter().filter(|r| r.is_ok()).count();
    assert_eq!(successes, 1, "exactly one concurrent claim must succeed");
}

#[test]
fn read_modify_write_task_locked_protects_mutation() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();
    write_task(&task_dir, "todo", &make_task("t1", "Test")).unwrap();

    read_modify_write_task_locked(&task_dir, |data, status| {
        data.notes = Some("locked write".to_string());
        Ok(status.to_string())
    })
    .unwrap();

    let (data, _) = read_task(&task_dir).unwrap().unwrap();
    assert_eq!(data.notes.as_deref(), Some("locked write"));
}

// -- t250.4: scope_paths field --------------------------------------------

#[test]
fn scope_paths_round_trips_through_write_and_read() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let mut data = make_task("t1", "Test");
    data.scope_paths = vec!["src/main.rs".to_string(), "src/lib.rs".to_string()];
    write_task(&task_dir, "todo", &data).unwrap();

    let (read_data, _) = read_task(&task_dir).unwrap().unwrap();
    assert_eq!(
        read_data.scope_paths,
        vec!["src/main.rs".to_string(), "src/lib.rs".to_string()]
    );
}

#[test]
fn empty_scope_paths_is_omitted_from_serialized_json() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let data = make_task("t1", "Test");
    write_task(&task_dir, "todo", &data).unwrap();

    let content = fs::read_to_string(task_dir.join("_task.todo.json")).unwrap();
    assert!(
        !content.contains("scope_paths"),
        "empty scope_paths should be skipped on serialize: {content}"
    );
}

#[test]
fn detect_scope_conflicts_returns_empty_for_empty_scope_paths() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    create_task_dir(&tasks_dir, "t1-test", "todo", &make_task("t1", "Test"));

    let warnings = detect_scope_conflicts(&tasks_dir, "t1", &[]).unwrap();
    assert!(warnings.is_empty());
}

#[test]
fn detect_scope_conflicts_ignores_non_active_tasks() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");

    // "other" carries the same scope_paths but is only `todo` (no lock) —
    // must not be treated as active.
    let mut other = make_task("t1", "Other");
    other.scope_paths = vec!["src/main.rs".to_string()];
    create_task_dir(&tasks_dir, "t1-other", "todo", &other);

    let warnings = detect_scope_conflicts(&tasks_dir, "t2", &["src/main.rs".to_string()]).unwrap();
    assert!(
        warnings.is_empty(),
        "a todo (unlocked) task must not trigger a conflict: {warnings:?}"
    );
}

#[test]
fn detect_scope_conflicts_flags_exact_file_match_as_warn() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");

    let mut other = make_task("t1", "Other");
    other.scope_paths = vec!["src/main.rs".to_string()];
    other.lock = Some(TaskLock {
        agent_id: "agent-x".to_string(),
        session_id: "s-x".to_string(),
        claimed_at: "2026-01-01T00:00:00Z".to_string(),
        lease_expires_at: "2099-01-01T00:00:00Z".to_string(),
        lease_ttl_seconds: 1800,
    });
    create_task_dir(&tasks_dir, "t1-other", "in_progress", &other);

    let warnings = detect_scope_conflicts(&tasks_dir, "t2", &["src/main.rs".to_string()]).unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].level, "warn");
    assert!(warnings[0].message.contains("src/main.rs"));
    assert!(warnings[0].message.contains("t1"));
    assert!(warnings[0].message.contains("agent-x"));
}

/// A task file written before this field existed (no `scope_paths` key at
/// all) must still deserialize cleanly, defaulting to an empty Vec.
#[test]
fn reading_legacy_task_file_without_scope_paths_defaults_to_empty() {
    let dir = setup();
    let task_dir = dir.path().join("t1-test");
    fs::create_dir_all(&task_dir).unwrap();

    let legacy_json = r#"{
        "id": "t1",
        "title": "Legacy task"
    }"#;
    fs::write(task_dir.join("_task.todo.json"), legacy_json).unwrap();

    let (data, status) = read_task(&task_dir).unwrap().unwrap();
    assert_eq!(status, "todo");
    assert_eq!(data.id, "t1");
    assert!(data.scope_paths.is_empty());
}

// --- validate_dependencies: dangling dependency detection (t390.4) ---

#[test]
fn validate_dependencies_reports_dangling_ids() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    create_task_dir(&tasks_dir, "t1-a", "todo", &make_task("t1", "A"));

    let dangling =
        validate_dependencies(&tasks_dir, "t2", &["t1".to_string(), "t99".to_string()]).unwrap();
    assert_eq!(dangling, vec!["t99".to_string()]);
}

#[test]
fn validate_dependencies_existing_deps_have_no_dangling() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    create_task_dir(&tasks_dir, "t1-a", "todo", &make_task("t1", "A"));

    let dangling = validate_dependencies(&tasks_dir, "t2", &["t1".to_string()]).unwrap();
    assert!(dangling.is_empty());
}

#[test]
fn validate_dependencies_dangling_is_deduplicated() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    create_task_dir(&tasks_dir, "t1-a", "todo", &make_task("t1", "A"));

    let dangling =
        validate_dependencies(&tasks_dir, "t2", &["t99".to_string(), "t99".to_string()]).unwrap();
    assert_eq!(dangling, vec!["t99".to_string()]);
}

#[test]
fn validate_dependencies_still_rejects_cycle() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    create_task_dir(&tasks_dir, "t1-a", "todo", &make_task("t1", "A"));
    create_task_dir(
        &tasks_dir,
        "t2-b",
        "todo",
        &make_task_with_deps("t2", "B", &["t1"]),
    );

    let err = validate_dependencies(&tasks_dir, "t1", &["t2".to_string()]).unwrap_err();
    assert!(err.to_string().contains("Circular dependency"), "{err}");
}

#[test]
fn validate_dependencies_self_dependency_is_cycle_not_dangling() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    create_task_dir(&tasks_dir, "t1-a", "todo", &make_task("t1", "A"));

    let err = validate_dependencies(&tasks_dir, "t1", &["t1".to_string()]).unwrap_err();
    assert!(err.to_string().contains("Circular dependency"), "{err}");
}

#[test]
fn task_summary_by_status_serializes_in_ascending_key_order_every_time() {
    let dir = setup();
    let tasks_dir = dir.path().join("tasks");
    for (i, status) in [
        "todo",
        "done",
        "review",
        "in_progress",
        "blocked",
        "skipped",
        "todo",
    ]
    .iter()
    .enumerate()
    {
        let id = format!("t{}", i + 1);
        create_task_dir(
            &tasks_dir,
            &format!("{id}-x"),
            status,
            &make_task(&id, "Task"),
        );
    }

    let (_tree, summary) = build_task_index(&tasks_dir, 100).unwrap();
    let first = serde_json::to_string(&summary.by_status).unwrap();
    assert_eq!(
        first,
        r#"{"blocked":1,"done":1,"in_progress":1,"review":1,"skipped":1,"todo":2}"#
    );
    for _ in 0..10 {
        let (_tree, again) = build_task_index(&tasks_dir, 100).unwrap();
        assert_eq!(serde_json::to_string(&again.by_status).unwrap(), first);
    }
}

/// A child whose status this version does not know is still a child, so its
/// parent needs no estimate of its own.
#[test]
fn a_child_of_unknown_status_makes_its_parent_a_parent() {
    let dir = setup();
    let parent = dir.path().join("t1-parent");
    create_task_dir(dir.path(), "t1-parent", "todo", &make_task("t1", "Parent"));
    fs::create_dir_all(parent.join("notes")).unwrap();
    assert!(!task_has_children(&parent).unwrap());

    let child = parent.join("t1.1-child");
    fs::create_dir_all(&child).unwrap();
    fs::write(child.join("_task.wip.json"), "{}").unwrap();

    assert!(task_has_children(&parent).unwrap());
}
