use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use chrono::Utc;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

fn is_empty_map(m: &HashMap<String, Value>) -> bool {
    m.is_empty()
}

/// Fallback agent identity used by MCP handlers (`claim_release.rs`,
/// `update_task.rs`) when the calling process has never invoked
/// `handoff_load_context` and so carries no real `ctx.agent_id`. Claiming
/// under this sentinel is allowed (there is no prior owner to violate), but
/// it must never be treated as a real, comparably-equal identity for
/// ownership checks: two distinct unregistered callers both resolve to this
/// same literal string, so a plain `==` comparison would let one silently
/// release or claim ownership-sensitive state belonging to the other.
pub const UNKNOWN_IDENTITY: &str = "unknown";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskData {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<String>,
    /// Typed document/task/URL links (wiki/130-document-management.md §9.1).
    /// Additive alongside the legacy `links: Vec<String>` field, which is kept
    /// as-is for backward compatibility. Use the `links()` accessor to read a
    /// normalized, deduplicated view of both fields combined.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_links: Vec<TaskLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done_criteria: Vec<DoneCriterion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Schedule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    /// Cross-process claim lease (spec 3.3, 6.2, 6.3). Declared before `extra`
    /// (which is `#[serde(flatten)]`) so serde's flatten-loses-to-named-field
    /// precedence deserializes a `"lock"` JSON key into this typed field
    /// instead of letting it fall through into `extra` (spec 3.7.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<TaskLock>,
    /// File/directory paths this task's work is expected to touch (multi-WT
    /// spec FR-2.4). Advisory only — used by `handoff_claim_task` to warn
    /// about overlapping scope with other in-progress tasks, never to block
    /// a claim. `#[serde(default)]` + `skip_serializing_if` keeps existing
    /// task files (written before this field existed) round-tripping as-is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope_paths: Vec<String>,
    #[serde(flatten, default, skip_serializing_if = "is_empty_map")]
    pub extra: HashMap<String, Value>,
}

/// A cross-process claim lease on a task, held by one agent at a time.
/// Guards against two agent processes (e.g. across worktrees) working the
/// same task concurrently. See spec 3.3 (`TaskLock`), 6.2 (claim), 6.3
/// (release), 7.1 (flock exclusion).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskLock {
    pub agent_id: String,
    pub session_id: String,
    pub claimed_at: String,
    pub lease_expires_at: String,
    pub lease_ttl_seconds: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Schedule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_hours: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_hours: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_hours: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    /// Original planned start (DS-P4-008). Auto-recorded by `auto_schedule`
    /// the first time it schedules the task; never overwritten afterwards.
    /// Like every other `Schedule` field, an unset baseline is omitted from the
    /// serialized task JSON (never written as `null`); readers treat "key
    /// absent" as "no baseline recorded yet".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_start: Option<String>,
    /// Original planned due date (DS-P4-008); see `baseline_start`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_due: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoneCriterion {
    pub item: String,
    #[serde(default)]
    pub checked: bool,
}

/// A typed link from a task to a document, URL, file, or another task
/// (wiki/130-document-management.md §9.1). `link_type` distinguishes the
/// target kind: `"doc"` (document management fragment), `"url"`, `"file"`,
/// or `"task"`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskLink {
    pub target: String,
    pub link_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The task's relationship to a `link_type: "requirement"` target
    /// (wiki/220-vmodel-integration-design.md §2.5, M1 t360.4): `"implements"`
    /// (default when unset — `update_task`'s effective-side inference fills
    /// this in, t360.6/t360.7's concern) or `"executes"` (a test-execution
    /// task; `propagate_dev_stage_for_task` will restrict itself to
    /// `implements` links once that inference lands). `None` on older
    /// `task_links` entries (pre-M1) and on every non-`"requirement"`
    /// `link_type`, where `role` is meaningless. `#[serde(default)]` (plus
    /// this struct's `Default` derive, used at every existing struct-literal
    /// call site via `..Default::default()`) keeps every pre-M1 fixture and
    /// call site compiling/deserializing unchanged (NFR-001/002).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// M2 (wiki/260-vmodel-m2-design.md §2.3/§3.2, M2-04): the linked
    /// requirement `SubItem`'s `def_hash` at the moment this
    /// `link_type: "requirement"` entry was first added — the `task` suspect
    /// baseline (§3.2: compared against the item's *current* `def_hash` to
    /// tell whether the requirement changed since this task was linked to
    /// it). `None` for a pre-M2-04 link (unbaselined — never silently
    /// backfilled with the current hash, only `trace_suspect(action="baseline")`
    /// does that, M2-05) and for every non-`"requirement"` `link_type`.
    /// Preserved across a `role` change (`"implements"` <-> `"executes"`,
    /// §2.5: "role 変更では保持") — only the link-*addition* path
    /// (`apply_requirement_reverse_links`) ever writes this field; a
    /// role-only update (`apply_requirement_role_changes`) never touches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_hash: Option<String>,
}

impl TaskData {
    /// Normalized, deduplicated view of every link on this task: the legacy
    /// `links: Vec<String>` field (each entry becomes `TaskLink { link_type:
    /// "file", label: None }`) merged with `task_links`. Dedupes by
    /// `(target, link_type, label)`, keeping the first occurrence —
    /// `task_links` entries are checked first so a richer (labeled)
    /// `task_links` entry wins over an equivalent bare legacy `links` entry.
    pub fn links(&self) -> Vec<TaskLink> {
        let mut seen: HashSet<(String, String, String)> = HashSet::new();
        let mut result = Vec::with_capacity(self.task_links.len() + self.links.len());

        for link in &self.task_links {
            let key = (
                link.target.clone(),
                link.link_type.clone(),
                link.label.clone().unwrap_or_default(),
            );
            if seen.insert(key) {
                result.push(link.clone());
            }
        }
        for target in &self.links {
            let key = (target.clone(), "file".to_string(), String::new());
            if seen.insert(key) {
                result.push(TaskLink {
                    target: target.clone(),
                    link_type: "file".to_string(),
                    label: None,
                    ..Default::default()
                });
            }
        }

        result
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskIndex {
    pub id: String,
    pub title: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Schedule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    /// Mirrored from `TaskData.priority` for the task-state snapshot
    /// (REQ-RPT-004). `serde(skip)` keeps the `list_tasks` / `load_context`
    /// JSON payloads byte-identical.
    #[serde(skip)]
    pub priority: Option<String>,
    /// Cross-process claim lease, mirrored from `TaskData.lock` (P-M6,
    /// wiki/240-performance-design.md §3 C6 / §4). Populated so callers that
    /// need per-task claim state (`handoff_dashboard`) can read it straight
    /// off the tree `build_task_index` already built, instead of a second
    /// full-tree scan. `skip_serializing_if` keeps an unlocked task's JSON
    /// shape byte-for-byte identical to before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<TaskLock>,
    /// Mirrored from `TaskData.task_links` for `handoff_get_metrics`
    /// requirement coverage (DS-P4-003). `serde(skip)` keeps the
    /// `list_tasks` / `load_context` JSON payloads byte-identical.
    #[serde(skip)]
    pub task_links: Vec<TaskLink>,
    /// Mirrored from `TaskData.labels` for the orphan-task check
    /// (`crate::trace::orphan`, the `no-trace` label). `serde(skip)` keeps
    /// the `list_tasks` / `load_context` JSON payloads byte-identical.
    #[serde(skip)]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<TaskIndex>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskSummary {
    pub total: u32,
    /// Ordered by status name so the serialized key order is the same on every
    /// run (a `HashMap` iterates in a different order each time).
    pub by_status: std::collections::BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_estimate_hours: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_actual_hours: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_rate: Option<f64>,
    #[serde(default)]
    pub overdue_count: u32,
}

const VALID_STATUSES: &[&str] = &[
    "todo",
    "in_progress",
    "review",
    "done",
    "blocked",
    "skipped",
];

const VALID_PRIORITIES: &[&str] = &["low", "medium", "high"];

pub fn is_valid_status(status: &str) -> bool {
    VALID_STATUSES.contains(&status)
}

pub fn is_valid_priority(priority: &str) -> bool {
    VALID_PRIORITIES.contains(&priority)
}

pub fn validate_priority(priority: Option<&str>) -> Result<()> {
    if let Some(p) = priority {
        if !is_valid_priority(p) {
            anyhow::bail!(
                "Invalid priority: '{p}'. Must be one of: {}",
                VALID_PRIORITIES.join(", ")
            );
        }
    }
    Ok(())
}

pub fn is_terminal_status(status: &str) -> bool {
    status == "done" || status == "skipped"
}

/// Drops the completion time of a task that is moving to `new_status`, unless
/// that is an end state: a reopened task is not complete.
pub(crate) fn clear_completion_on_reopen(data: &mut TaskData, new_status: &str) {
    if !is_terminal_status(new_status) {
        data.completed_at = None;
    }
}

/// Keeps `completed_at` in step with a status change from `from` to `to`:
/// cleared when the task is reopened, set to `now` when it becomes done.
pub(crate) fn record_completion(data: &mut TaskData, from: &str, to: &str, now: &str) {
    if from == to {
        return;
    }
    clear_completion_on_reopen(data, to);
    if to == "done" {
        data.completed_at = Some(now.to_string());
    }
}

/// Upper bound (bytes) for the slug part of a task directory name
/// (`{task_id}-{slug}`). Keeps the whole name under the 255-byte filesystem
/// limit even for 4-byte characters and long hierarchical IDs.
pub const TASK_SLUG_MAX_BYTES: usize = 120;

pub fn title_to_slug(title: &str) -> String {
    let slug: String = title
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else if !c.is_ascii() {
                c
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-').to_string();
    let mut result = String::new();
    let mut prev_dash = false;
    for c in slug.chars() {
        if c == '-' {
            if !prev_dash {
                result.push(c);
            }
            prev_dash = true;
        } else {
            result.push(c);
            prev_dash = false;
        }
    }
    // Cut on a character boundary so multi-byte titles never split mid-codepoint.
    let mut cut = result.len().min(TASK_SLUG_MAX_BYTES);
    while !result.is_char_boundary(cut) {
        cut -= 1;
    }
    result.truncate(cut);
    let result = result.trim_end_matches('-');
    if result.is_empty() {
        "task".to_string()
    } else {
        result.to_string()
    }
}

/// Create the directory `task_dir` (`{task_id}-{slug}`) of task `task_id`,
/// reporting the directory-name byte length on failure (the usual cause is a
/// name over the filesystem's 255-byte limit).
pub fn create_task_dir_all(task_dir: &Path, task_id: &str) -> Result<()> {
    // Not `create_dir_all`: a parent directory that has gone is an error, not
    // to be brought back without its task. A leftover directory is reused.
    let created = match std::fs::create_dir(task_dir) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && task_dir.is_dir() => Ok(()),
        created => created,
    };
    created.with_context(|| {
        let name = task_dir.file_name().map(|n| n.to_string_lossy());
        let name_bytes = task_dir.file_name().map_or(0, |n| n.len());
        // Task IDs may contain `-` themselves (`t-vfix.4`), so the slug is what
        // follows the *known* ID prefix, not what follows the first `-`
        // (DS-V0473-011 error rule). A name not shaped `{task_id}-…` has no slug.
        let slug_bytes = name
            .as_deref()
            .and_then(|n| n.strip_prefix(task_id))
            .and_then(|rest| rest.strip_prefix('-'))
            .map_or(0, str::len);
        format!(
            "Failed to create task dir: {} (dir name is {name_bytes} bytes, slug is {slug_bytes} bytes)",
            task_dir.display()
        )
    })
}

/// Held while a task is created, from choosing its id (or finding a given id
/// free) until its file is written, and while one is moved. Released when
/// dropped.
pub struct TaskCreationLock {
    _file: std::fs::File,
}

/// Makes task creation in one project exclusive across processes and threads.
/// An id is chosen by looking at the directories there are, and a directory is
/// named `{id}-{slug}`, so two unserialised creations can both take one id.
///
/// Lock order: the documents lock first, then this one, then a task's own.
/// Neither of the others may be acquired while holding it. Holders are done
/// within milliseconds, so a wait of [`TASK_CREATION_WAIT`] means a stuck one.
pub fn lock_task_creation(tasks_dir: &Path) -> Result<TaskCreationLock> {
    std::fs::create_dir_all(tasks_dir)
        .with_context(|| format!("Failed to create {}", tasks_dir.display()))?;
    // Next to `tasks/`, whose entries are all tasks.
    let path = tasks_dir.with_file_name(TASK_CREATION_LOCK_FILE);
    if let Some(handoff) = tasks_dir.parent() {
        let entry = crate::storage::gitignore::LOCK_FILES;
        crate::storage::gitignore::ensure_gitignore_entry(handoff, entry)?;
    }
    let file = crate::storage::open_lock_file(&path)
        .with_context(|| format!("Failed to open lock file: {}", path.display()))?;
    let max_wait = crate::storage::wait_lock::patience(TASK_CREATION_WAIT);
    let start = std::time::Instant::now();
    while let Err(e) = file.try_lock_exclusive() {
        if e.raw_os_error() != fs2::lock_contended_error().raw_os_error() {
            return Err(e)
                .with_context(|| format!("Failed to acquire flock on {}", path.display()));
        }
        if start.elapsed() >= max_wait {
            anyhow::bail!(
                "timed out after {}s waiting for {}: another handoff-mcp process is holding it. \
                 Stop that process if it is stuck (do not delete the lock file). No task was \
                 created or moved.",
                max_wait.as_secs(),
                path.display()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(TaskCreationLock { _file: file })
}

const TASK_CREATION_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

const TASK_CREATION_LOCK_FILE: &str = "tasks.lock";

/// Longest directory name (bytes) the common filesystems accept.
pub const TASK_DIR_NAME_MAX_BYTES: usize = 255;

/// Characters of an offending directory name quoted in the warning.
const OVERLONG_EXAMPLE_CHARS: usize = 60;

/// Counts the directories below `tasks_dir` whose name is longer than
/// `max_bytes`, and returns the count with the first one found (in sorted
/// order, so the report is stable). `None` when there is none.
///
/// Such names predate the slug limit ([`TASK_SLUG_MAX_BYTES`]) or come from a
/// filesystem that counts characters, not bytes. An unreadable directory is
/// skipped: this only feeds a warning, and the real read of the same tree
/// reports it properly.
fn find_overlong_task_dirs(tasks_dir: &Path, max_bytes: usize) -> Option<(usize, String)> {
    fn walk(dir: &Path, max_bytes: usize, count: &mut usize, first: &mut Option<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut subdirs: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .collect();
        subdirs.sort();
        for (name, path) in subdirs {
            if name.len() > max_bytes {
                *count += 1;
                first.get_or_insert(name);
            }
            walk(&path, max_bytes, count, first);
        }
    }
    let (mut count, mut first) = (0, None);
    walk(tasks_dir, max_bytes, &mut count, &mut first);
    first.map(|name| (count, name))
}

/// A `load_context` warning when some task directory name is longer than
/// `max_bytes`; see [`overlong_task_dir_warning`].
fn overlong_task_dir_warning_for(tasks_dir: &Path, max_bytes: usize) -> Option<String> {
    let (count, name) = find_overlong_task_dirs(tasks_dir, max_bytes)?;
    let mut example: String = name.chars().take(OVERLONG_EXAMPLE_CHARS).collect();
    if example.len() < name.len() {
        example.push('…');
    }
    Some(format!(
        "{count} task directory {} longer than {max_bytes} bytes (legacy names, e.g. \"{example}\" \
         at {} bytes): checking them out with Git or copying them to another filesystem can fail. \
         Rename each directory to a shorter name that keeps its `{{task_id}}-` prefix; the task \
         is found by that prefix and its file content is unchanged. See README \
         \"Managing .handoff/ in Git\".",
        if count == 1 { "name is" } else { "names are" },
        name.len()
    ))
}

/// The warning for task directory names over [`TASK_DIR_NAME_MAX_BYTES`], or
/// `None` when every name fits.
pub fn overlong_task_dir_warning(tasks_dir: &Path) -> Option<String> {
    overlong_task_dir_warning_for(tasks_dir, TASK_DIR_NAME_MAX_BYTES)
}

pub fn find_task_file(task_dir: &Path) -> Result<Option<(PathBuf, String)>> {
    let mut matches: Vec<(PathBuf, String)> = Vec::new();
    for entry in std::fs::read_dir(task_dir)
        .with_context(|| format!("Failed to read task dir: {}", task_dir.display()))?
    {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some(status) = parse_task_filename(&name) {
            matches.push((entry.path(), status));
        }
    }
    Ok(pick_task_file_match(matches))
}

/// Resolves `find_task_file`'s candidate list to a single winner.
///
/// The overwhelmingly common case is exactly one match (0 or 1), returned
/// as-is. More than one match is a narrow, self-correcting transient: a
/// status change (`_task.<status>.json` encodes status in the filename)
/// writes the new-named file *before* removing the old one (t374), so a
/// `read_dir` landing in that instant sees both. Deterministically prefer
/// the most recently modified file — the newly-written one — over the
/// stale one still pending removal, rather than depending on `read_dir`'s
/// unspecified iteration order.
fn pick_task_file_match(matches: Vec<(PathBuf, String)>) -> Option<(PathBuf, String)> {
    if matches.len() <= 1 {
        return matches.into_iter().next();
    }
    let mut best: Option<(PathBuf, String, std::time::SystemTime)> = None;
    for (path, status) in matches {
        let mtime = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let is_better = match &best {
            Some((_, _, best_mtime)) => mtime > *best_mtime,
            None => true,
        };
        if is_better {
            best = Some((path, status, mtime));
        }
    }
    best.map(|(path, status, _)| (path, status))
}

fn parse_task_filename(name: &str) -> Option<String> {
    let name = name.strip_prefix("_task.")?;
    let status = name.strip_suffix(".json")?;
    if is_valid_status(status) {
        Some(status.to_string())
    } else {
        None
    }
}

/// How many times [`read_task`] re-lists and re-opens the task file after
/// hitting `NotFound` on the open. A concurrent rename or atomic-replace
/// (`change_status`, `write_task`) completes as a single filesystem
/// operation, so a name `find_task_file` just listed can vanish (renamed
/// away) by the time this opens it — a classic list-then-open TOCTOU (t374).
/// That window is a handful of microseconds; a handful of immediate,
/// no-backoff retries is enough to ride it out without masking a real,
/// persistent absence (which keeps failing past this bound and surfaces the
/// error normally).
const TASK_FILE_READ_RETRIES: usize = 5;

pub fn read_task(task_dir: &Path) -> Result<Option<(TaskData, String)>> {
    let mut last_not_found: Option<(PathBuf, std::io::Error)> = None;
    for _ in 0..TASK_FILE_READ_RETRIES {
        let (file_path, status) = match find_task_file(task_dir)? {
            Some(v) => v,
            None => return Ok(None),
        };
        match std::fs::read_to_string(&file_path) {
            Ok(content) => {
                let data: TaskData = serde_json::from_str(&content)
                    .with_context(|| format!("Failed to parse task: {}", file_path.display()))?;
                return Ok(Some((data, status)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                last_not_found = Some((file_path, e));
            }
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("Failed to read task: {}", file_path.display()));
            }
        }
    }
    // Exhausted retries — the file genuinely isn't there (or the race is
    // far wider than expected); surface the last observed error rather than
    // looping forever or silently reporting "no task".
    let (file_path, e) =
        last_not_found.expect("loop body always sets last_not_found before falling through");
    Err(e).with_context(|| format!("Failed to read task: {}", file_path.display()))
}

/// Reads only a task's current status — no file content is ever read.
///
/// Every task's status is already encoded in its filename
/// (`_task.<status>.json`, `write_task_transition`), so a caller that only
/// needs the status string (not any other `TaskData` field) can skip
/// [`read_task`]'s file read + JSON parse entirely — `find_task_file` is
/// just a `read_dir` + filename match. This matters because `read_task`
/// deserializes into the full `TaskData`, which carries a
/// `#[serde(flatten)] extra` catch-all field (see `TaskData::extra`'s doc
/// comment) that forces `serde_json` onto its slower "buffer every
/// remaining key into an internal `Content` tree" parse path — paid on
/// every field, not just the flattened ones.
///
/// Used where only the status matters (e.g. report generation). Originally
/// added for wiki/240-performance-design.md §4 P-M5, where a status-only
/// `handoff_update_task` call on a task with
/// requirement links previously paid a full `TaskData` parse per distinct
/// linked task id just to read a string that was sitting in the directory
/// listing already.
pub fn task_status_only(task_dir: &Path) -> Result<Option<String>> {
    Ok(find_task_file(task_dir)?.map(|(_, status)| status))
}

/// Status and typed links of the task in `task_dir`, served by the same
/// cached narrow parse as the task index — what the requirement `dev_stage`
/// derivation needs from each linked task.
pub fn task_status_and_links(task_dir: &Path) -> Result<Option<(String, Vec<TaskLink>)>> {
    Ok(read_task_index_fields_with_children(task_dir)?
        .map(|(fields, status, _child_dirs)| (status, fields.task_links)))
}

/// What [`scan_task_links`] yields per task: id, status and typed links, or
/// why the task file could not be read.
pub(crate) type VisitedTask = Result<(String, String, Vec<TaskLink>)>;

/// Below this many top-level task directories the walk stays on the calling
/// thread: spawning workers would cost more than it saves.
const SCAN_PARALLEL_MIN_TOP_LEVEL_DIRS: usize = 16;

/// Every task under `tasks_dir` with its directory, in directory-name order of
/// the top level, served by the same cached narrow parse as the task index. An
/// unreadable task file or directory is reported as an error and the walk goes
/// on, into its subtasks too where they can be listed. Only `tasks_dir` itself
/// failing to list fails the scan. The top-level subtrees are independent and
/// dominated by syscalls, so they are walked in parallel (as `stat_tasks_input`
/// does).
pub(crate) fn scan_task_links(tasks_dir: &Path) -> Result<Vec<(PathBuf, VisitedTask)>> {
    let top_level = subdirectories(tasks_dir)?;
    let workers = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1)
        .min(top_level.len());
    let walk = |dirs: &[PathBuf]| -> Vec<(PathBuf, VisitedTask)> {
        let mut found = Vec::new();
        for dir in dirs {
            walk_task_links(dir, &mut found);
        }
        found
    };
    if top_level.len() < SCAN_PARALLEL_MIN_TOP_LEVEL_DIRS || workers <= 1 {
        return Ok(walk(&top_level));
    }
    let chunks: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = top_level
            .chunks(top_level.len().div_ceil(workers))
            .map(|chunk| scope.spawn(move || walk(chunk)))
            .collect();
        handles.into_iter().map(|h| h.join()).collect()
    });
    let mut found = Vec::new();
    for chunk in chunks {
        found.extend(chunk.map_err(|_| anyhow::anyhow!("task scan worker panicked"))?);
    }
    Ok(found)
}

/// The task directories directly under `dir`, sorted; none if it is gone.
fn subdirectories(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(|| format!("Failed to read dir: {}", dir.display()))?,
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() && !entry.file_name().to_string_lossy().starts_with('.') {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    Ok(dirs)
}

fn walk_task_links(task_dir: &Path, found: &mut Vec<(PathBuf, VisitedTask)>) {
    let listed = match read_task_index_fields_with_children(task_dir) {
        Ok(Some((fields, status, child_dirs))) => {
            let task = Ok((fields.id, status, fields.task_links));
            found.push((task_dir.to_path_buf(), task));
            // The listing is already at hand: no second `read_dir`.
            Ok(child_dirs.into_iter().map(|entry| entry.path()).collect())
        }
        Ok(None) => {
            if let Some(reason) = unknown_status_task_file(task_dir) {
                found.push((task_dir.to_path_buf(), Err(reason)));
            }
            subdirectories(task_dir)
        }
        Err(e) => {
            found.push((task_dir.to_path_buf(), Err(e)));
            // A directory that cannot be listed either is already reported.
            Ok(subdirectories(task_dir).unwrap_or_default())
        }
    };
    match listed {
        Ok(children) => {
            for child in children {
                walk_task_links(&child, found);
            }
        }
        Err(e) => found.push((task_dir.to_path_buf(), Err(e))),
    }
}

/// [`find_task_file`] for a lookup by id or of a child: a directory holding
/// only a task file of an unknown status is an error there, not a directory
/// without a task.
fn find_task_file_or_unknown(task_dir: &Path) -> Result<Option<(PathBuf, String)>> {
    match find_task_file(task_dir)? {
        Some(found) => Ok(Some(found)),
        None => unknown_status_task_file(task_dir).map_or(Ok(None), Err),
    }
}

/// [`read_task`] for a lookup by id (see [`find_task_file_or_unknown`]).
fn read_task_or_unknown(task_dir: &Path) -> Result<Option<(TaskData, String)>> {
    let read = read_task(task_dir)?;
    if read.is_none() {
        find_task_file_or_unknown(task_dir)?;
    }
    Ok(read)
}

/// For a directory with no task file of a known status: the error naming a
/// `_task.<status>.json` whose status is not one of them. Such a task is there
/// but cannot be read, which is not the same as no task.
fn unknown_status_task_file(task_dir: &Path) -> Option<anyhow::Error> {
    // The listing succeeded a moment ago; a directory gone since holds no task.
    std::fs::read_dir(task_dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .find(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.strip_prefix("_task.")
                .and_then(|rest| rest.strip_suffix(".json"))
                .is_some_and(|status| !is_valid_status(status))
        })
        .map(|entry| {
            anyhow::anyhow!(
                "Failed to read task: {}: unknown status in the file name",
                entry.path().display()
            )
        })
}

/// Minimal per-task fields needed to build the task index / summary / lease
/// state (`build_task_index`; list_tasks, load_context, get_metrics,
/// dashboard — wiki/240-performance-design.md §3 C6 / §4 P-M6).
///
/// Deliberately narrower than [`TaskData`]: it carries no
/// `#[serde(flatten)] extra` catch-all, which forces `serde_json` onto its
/// slower "buffer every remaining key into an internal `Content` tree, then
/// re-walk it to build the map" deserialization path (see
/// `TaskData::extra`) — paid on *every* field, not just the flattened ones.
/// Every field here is `#[serde(default)]`, so this decodes the exact same
/// on-disk `TaskData` JSON; any other key present in the file
/// (`done_criteria`, `notes`, `labels`, ...) is simply skipped by
/// `serde_json`'s default "ignore unknown fields" behavior (no
/// `deny_unknown_fields`).
#[derive(Debug, Clone, Deserialize)]
struct TaskIndexFields {
    id: String,
    title: String,
    #[serde(default)]
    schedule: Option<Schedule>,
    #[serde(default)]
    dependencies: Vec<String>,
    #[serde(default)]
    order: Option<u32>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    lock: Option<TaskLock>,
    #[serde(default)]
    task_links: Vec<TaskLink>,
    #[serde(default)]
    labels: Vec<String>,
}

// -- t370.13 process-wide `TaskIndexFields` read cache (wiki/240-
// performance-design.md §4 P-M6 follow-up) --
//
// `build_task_index`/`build_task_index_with_expiry` are the hot path behind
// `handoff_load_context`, `handoff_get_metrics`, and `handoff_list_tasks` —
// at L scale (3,000 tasks) re-reading and JSON-parsing every task's full
// body on *every single call* dominated the cost (~3.6MB rchar, load_context
// median 50.6ms, 3/5 runs over the 50ms budget; see
// `tests/perf_budgets.toml`'s pre-t370.13 `expected_fail` note). Once a
// task's file stops changing between calls (the common case for a
// long-running server handling repeated reads), re-parsing it is wasted
// work. Precedent: `storage::docs`'s `DOC_READ_CACHE` (P-M1) — identical
// "hit iff nothing changed" shape, keyed the same way, applied here to
// `TaskIndexFields` instead of `DocMetadata`.

/// Filesystem stamp used to validate a cached [`TaskIndexFields`] parse
/// without re-reading the task file's contents. `(len, mtime_ns)` — same key
/// shape as `storage::docs`'s `DocCacheStamp`. A colliding stamp after a
/// genuine content change is not a realistic risk for a real edit
/// (nanosecond mtime resolution on the filesystems this server targets),
/// but [`write_task`] — the sole internal write path for a task's JSON body
/// — additionally invalidates its own cache entry explicitly rather than
/// relying on the stamp changing: a same-process write immediately followed
/// by a read must never observe a stale entry, even in the pathological
/// case of a same-length rewrite landing on an identical mtime (coarse-mtime
/// filesystem, or two writes within the same tick).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TaskIndexCacheStamp {
    len: u64,
    mtime_ns: u128,
}

fn task_index_cache_stamp(meta: &std::fs::Metadata) -> Option<TaskIndexCacheStamp> {
    let mtime_ns = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(TaskIndexCacheStamp {
        len: meta.len(),
        mtime_ns,
    })
}

/// Keyed by the task's on-disk file path (`_task.<status>.json`), which
/// already encodes the task's status — a status change renames the file
/// (see [`change_status`]), so the old path's cache entry simply becomes
/// unreachable dead weight rather than a stale hit, and the new path is
/// naturally a cache miss on first read after the rename.
static TASK_INDEX_FIELDS_CACHE: OnceLock<
    Mutex<HashMap<PathBuf, (TaskIndexCacheStamp, TaskIndexFields)>>,
> = OnceLock::new();

fn task_index_fields_cache(
) -> &'static Mutex<HashMap<PathBuf, (TaskIndexCacheStamp, TaskIndexFields)>> {
    TASK_INDEX_FIELDS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Returns a clone of the cached [`TaskIndexFields`] for `path` iff its
/// cached stamp still matches `stamp` (the file's current `(len,
/// mtime_ns)`) — otherwise `None`, meaning the caller must re-parse from
/// disk.
fn cached_task_index_fields(path: &Path, stamp: TaskIndexCacheStamp) -> Option<TaskIndexFields> {
    let cache = task_index_fields_cache()
        .lock()
        .expect("task index fields cache poisoned");
    cache
        .get(path)
        .filter(|(cached_stamp, _)| *cached_stamp == stamp)
        .map(|(_, fields)| fields.clone())
}

fn cache_task_index_fields(path: PathBuf, stamp: TaskIndexCacheStamp, fields: TaskIndexFields) {
    task_index_fields_cache()
        .lock()
        .expect("task index fields cache poisoned")
        .insert(path, (stamp, fields));
}

/// Explicitly evicts `path` from the process-wide task-index-fields cache.
/// Called by [`write_task`] immediately after the filesystem write (mirrors
/// `storage::docs::invalidate_doc_cache`) — see [`TaskIndexCacheStamp`]'s
/// doc comment for why this can't rely solely on the stamp changing.
fn invalidate_task_index_fields_cache(path: &Path) {
    task_index_fields_cache()
        .lock()
        .expect("task index fields cache poisoned")
        .remove(path);
}

/// Test-only inspection hook (mirrors `storage::docs::doc_read_cache_contains`)
/// — lets unit tests in this module assert the cache was actually
/// populated/evicted rather than only observing the (identically-valued
/// either way) returned data.
#[cfg(test)]
fn task_index_fields_cache_contains(path: &Path) -> bool {
    task_index_fields_cache()
        .lock()
        .expect("task index fields cache poisoned")
        .contains_key(path)
}

/// Like [`read_task`], but reads only [`TaskIndexFields`] and — in the same
/// single `read_dir(task_dir)` call — also collects `task_dir`'s own child
/// task directories (sorted, non-`.`-prefixed), so the caller building a
/// task tree doesn't pay a second `read_dir` on the same directory just to
/// recurse into them (P-M6, wiki/240-performance-design.md §3 C6 / §4).
///
/// The per-file JSON parse is served from the process-wide
/// [`TaskIndexFields`] cache when the file's `(len, mtime_ns)` stamp matches
/// what was cached (t370.13) — see the cache section above for why this is
/// safe to do unconditionally for every caller (read-only tools included).
fn read_task_index_fields_with_children(
    task_dir: &Path,
) -> Result<Option<(TaskIndexFields, String, Vec<std::fs::DirEntry>)>> {
    // Same list-then-open TOCTOU as `read_task` (t374): a status rename can
    // make a just-listed file vanish before it's opened. Retry the whole
    // scan a bounded number of times rather than surfacing a spurious
    // "not found" to `build_task_index`/`list_tasks`/`load_context`.
    let mut last_not_found: Option<std::io::Error> = None;
    for _ in 0..TASK_FILE_READ_RETRIES {
        match read_task_index_fields_with_children_attempt(task_dir)? {
            ScanOutcome::Found(found) => {
                let (fields, status, child_dirs) = *found;
                return Ok(Some((fields, status, child_dirs)));
            }
            ScanOutcome::NotPresent => return Ok(None),
            ScanOutcome::Transient(e) => last_not_found = Some(e),
        }
    }
    let e = last_not_found.expect("loop always sets last_not_found on the Transient path");
    Err(e).with_context(|| format!("Failed to read task: {}", task_dir.display()))
}

// Test-only: runs once between a task directory being listed and its task
// file being opened, so a test can change the file in exactly that window.
#[cfg(test)]
thread_local! {
    static AFTER_LISTING: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn run_after_listing_hook() {
    if let Some(hook) = AFTER_LISTING.with(|hook| hook.borrow_mut().take()) {
        hook();
    }
}

/// One attempt at [`read_task_index_fields_with_children`]'s scan — split
/// out so the retry loop above can distinguish "genuinely no task here"
/// (`NotPresent`) from "a file was listed but vanished before it could be
/// opened, retry" (`Transient`).
enum ScanOutcome {
    Found(Box<(TaskIndexFields, String, Vec<std::fs::DirEntry>)>),
    NotPresent,
    Transient(std::io::Error),
}

fn read_task_index_fields_with_children_attempt(task_dir: &Path) -> Result<ScanOutcome> {
    let mut matches: Vec<(PathBuf, String)> = Vec::new();
    let mut child_dirs = Vec::new();

    let read_dir = match std::fs::read_dir(task_dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ScanOutcome::NotPresent),
        Err(e) => {
            return Err(e)
                .with_context(|| format!("Failed to read task dir: {}", task_dir.display()))
        }
    };
    for entry in read_dir {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            if !entry.file_name().to_string_lossy().starts_with('.') {
                child_dirs.push(entry);
            }
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some(status) = parse_task_filename(&name) {
            matches.push((entry.path(), status));
        }
    }
    child_dirs.sort_by_key(|e| e.file_name());

    // Same deterministic tie-break as `find_task_file` for the rare instant
    // both the new and the not-yet-removed old status file are present.
    let Some((file_path, status)) = pick_task_file_match(matches) else {
        return Ok(ScanOutcome::NotPresent);
    };

    #[cfg(test)]
    run_after_listing_hook();

    // `metadata()` here is the same stat `std::fs::read_to_string` would
    // already have to issue internally (it sizes its read buffer from the
    // file's length), so this adds no new syscall on the cache-miss path —
    // it only buys the cache-hit path skipping the read+parse entirely.
    let meta = match std::fs::metadata(&file_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ScanOutcome::Transient(e)),
        Err(e) => {
            return Err(e).with_context(|| format!("Failed to stat task: {}", file_path.display()))
        }
    };
    if let Some(stamp) = task_index_cache_stamp(&meta) {
        if let Some(fields) = cached_task_index_fields(&file_path, stamp) {
            return Ok(ScanOutcome::Found(Box::new((fields, status, child_dirs))));
        }
        return match std::fs::read_to_string(&file_path) {
            Ok(content) => {
                let data: TaskIndexFields = serde_json::from_str(&content)
                    .with_context(|| format!("Failed to parse task: {}", file_path.display()))?;
                cache_task_index_fields(file_path, stamp, data.clone());
                Ok(ScanOutcome::Found(Box::new((data, status, child_dirs))))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ScanOutcome::Transient(e)),
            Err(e) => {
                Err(e).with_context(|| format!("Failed to read task: {}", file_path.display()))
            }
        };
    }

    // Metadata stamp unavailable (e.g. `modified()` unsupported on this
    // platform) — fall back to an uncached read rather than caching under a
    // stamp that could never distinguish a later edit.
    match std::fs::read_to_string(&file_path) {
        Ok(content) => {
            let data: TaskIndexFields = serde_json::from_str(&content)
                .with_context(|| format!("Failed to parse task: {}", file_path.display()))?;
            Ok(ScanOutcome::Found(Box::new((data, status, child_dirs))))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ScanOutcome::Transient(e)),
        Err(e) => Err(e).with_context(|| format!("Failed to read task: {}", file_path.display())),
    }
}

pub fn write_task(task_dir: &Path, status: &str, data: &TaskData) -> Result<()> {
    let file_path = task_dir.join(format!("_task.{status}.json"));
    let content = serde_json::to_string_pretty(data).context("Failed to serialize task")?;
    crate::storage::atomic_write(&file_path, content.as_bytes())
        .with_context(|| format!("Failed to write task: {}", file_path.display()))?;
    // t370.13: must never rely solely on the (len, mtime_ns) stamp changing
    // — see `TaskIndexCacheStamp`'s doc comment for the pathological
    // same-stamp-rewrite case this guards against.
    invalidate_task_index_fields_cache(&file_path);
    #[cfg(test)]
    record_task_file_write(task_dir);
    Ok(())
}

/// Writes `data` under `new_status` and, only if `new_status` differs from
/// `current_status`, removes the now-stale `_task.<current_status>.json`
/// file afterwards.
///
/// Every MCP handler that can both mutate task content and change a task's
/// status (`update_task`, `auto_schedule`, `check_criterion`, `bulk_update`)
/// must go through this instead of hand-rolling `find_task_file` →
/// `remove_file` → `write_task` (t374, t375): removing the old file *before*
/// writing the new one opens a window where a concurrent, unlocked reader
/// (`find_task_dir_by_id` / `read_task`, which run before the caller's own
/// flock is acquired) observes zero files for the task and reports a
/// spurious "Task not found".
///
/// When `new_status == current_status` the filename doesn't change at all —
/// `write_task`'s `atomic_write` (temp file + rename) already replaces the
/// file's content in a single filesystem operation, so no removal is needed
/// or performed. When the filename does change, the new file is written
/// first and the old one removed after, so a concurrent reader still never
/// observes zero files — at worst it observes both for an instant, which
/// `find_task_file`/`pick_task_file_match` resolve deterministically by
/// preferring the most recently modified match (the file just written here)
/// over the stale one about to be removed.
pub fn write_task_transition(
    task_dir: &Path,
    current_status: &str,
    new_status: &str,
    data: &TaskData,
) -> Result<()> {
    write_task(task_dir, new_status, data)?;
    if new_status != current_status {
        let old_path = task_dir.join(format!("_task.{current_status}.json"));
        if old_path.exists() {
            std::fs::remove_file(&old_path)?;
        }
    }
    Ok(())
}

/// Test-only per-directory counter of [`write_task`] calls (mirrors
/// `storage::docs`'s `DOC_ID_INDEX_REBUILD_COUNTS` pattern) — lets tests
/// assert a single logical operation (e.g. a combined add+remove
/// `apply_requirement_links` call, t370.3 rework round 2) performs exactly
/// one read-modify-write of a task file instead of one per resolved
/// stable_id/document.
#[cfg(test)]
static TASK_FILE_WRITE_COUNTS: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();

#[cfg(test)]
fn record_task_file_write(task_dir: &Path) {
    *TASK_FILE_WRITE_COUNTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("task file write counts poisoned")
        .entry(task_dir.to_path_buf())
        .or_insert(0) += 1;
}

#[cfg(test)]
pub(crate) fn task_file_write_count(task_dir: &Path) -> usize {
    TASK_FILE_WRITE_COUNTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("task file write counts poisoned")
        .get(task_dir)
        .copied()
        .unwrap_or(0)
}

/// Read-modify-write a task with optimistic concurrency control.
///
/// Reads the current task, runs `mutate` on a copy, then re-reads just before
/// writing: if the file's `updated_at` changed since the snapshot (another
/// writer — e.g. the VSCode extension — won the race), the whole cycle retries
/// up to `MAX_RETRIES` times. This matches the VSCode side's `updated_at`
/// protocol (wiki/95-concurrency-safety.md) and prevents lost updates that
/// atomic_write alone cannot (atomic_write stops *torn* reads, not *lost*
/// updates).
///
/// The `flock` keeps out other handoff-mcp processes, the retry covers writers
/// that do not take it. The caller proves that it holds the lock by passing
/// `flock` ([`lock_task`]), so that no write can start from a read that a claim
/// or a status change has overtaken.
///
/// `mutate` receives the current `TaskData` and the resolved status, and returns
/// the new status the task should have after the change (usually unchanged).
pub fn read_modify_write_task<F>(flock: &TaskFlock, mut mutate: F) -> Result<()>
where
    F: FnMut(&mut TaskData, &str) -> Result<String>,
{
    const MAX_RETRIES: usize = 5;
    let task_dir = flock.task_dir();

    for attempt in 0..=MAX_RETRIES {
        let (mut data, status) = read_task(task_dir)?
            .ok_or_else(|| anyhow::anyhow!("Task file not found in {}", task_dir.display()))?;
        let snapshot_updated_at = data.updated_at.clone();

        let new_status = mutate(&mut data, &status)?;

        // Re-read to detect a concurrent writer before committing.
        let current_updated_at = read_task(task_dir)?.and_then(|(d, _)| d.updated_at);
        if current_updated_at != snapshot_updated_at {
            // Someone else wrote between our read and write. Retry from scratch.
            if attempt == MAX_RETRIES {
                anyhow::bail!(
                    "Concurrent modification of task in {} after {} retries; aborting to avoid \
                     overwriting another writer's changes.",
                    task_dir.display(),
                    MAX_RETRIES
                );
            }
            continue;
        }

        if new_status != status {
            change_status(task_dir, &new_status)?;
        }
        write_task(task_dir, &new_status, &data)?;
        return Ok(());
    }
    unreachable!("loop returns or bails within MAX_RETRIES iterations")
}

/// Open (creating if absent) the `.lock` file inside `task_dir` used as the
/// cross-process `flock` handle for that task. The task's own JSON file is
/// not used directly because its filename changes with status
/// (`_task.<status>.json`); the directory-scoped `.lock` file stays stable.
pub fn open_lock_file(task_dir: &Path) -> Result<std::fs::File> {
    crate::storage::gitignore::ensure_task_lock_ignored(task_dir)?;
    let lock_path = task_dir.join(".lock");
    crate::storage::open_lock_file(&lock_path)
        .with_context(|| format!("Failed to open lock file: {}", lock_path.display()))
}

/// A held task `flock`, released when dropped. It is what a function takes to
/// write a task its caller already holds: taking the same `flock` a second time
/// would block for ever.
#[derive(Debug)]
pub struct TaskFlock {
    task_dir: PathBuf,
    _file: std::fs::File,
}

impl TaskFlock {
    /// The directory of the task this lock protects.
    pub fn task_dir(&self) -> &Path {
        &self.task_dir
    }
}

/// Takes the task's `flock`, which is held until the returned guard is dropped.
/// Whoever reads a task and writes it back holds it from before the read, or a
/// status or a claim another process wrote in between comes undone. Lock order:
/// the documents lock (`storage::docs::lock`) before a task's.
pub fn lock_task(task_dir: &Path) -> Result<TaskFlock> {
    let lock_file = open_lock_file(task_dir)?;
    lock_file
        .lock_exclusive()
        .with_context(|| format!("Failed to acquire flock on {}", task_dir.display()))?;
    Ok(TaskFlock {
        task_dir: task_dir.to_path_buf(),
        _file: lock_file,
    })
}

/// [`read_modify_write_task`] for a caller that does not hold the task's
/// `flock` yet.
pub fn read_modify_write_task_locked<F>(task_dir: &Path, mutate: F) -> Result<()>
where
    F: FnMut(&mut TaskData, &str) -> Result<String>,
{
    read_modify_write_task(&lock_task(task_dir)?, mutate)
}

/// The last year an RFC 3339 timestamp can hold. A later expiry would be
/// written in a form that cannot be read back, so the lease would not hold.
const MAX_LEASE_EXPIRY_YEAR: i32 = 9999;

/// When a lease of `lease_ttl` seconds taken at `now` ends.
fn lease_expiry(now: chrono::DateTime<Utc>, lease_ttl: u64) -> Result<chrono::DateTime<Utc>> {
    i64::try_from(lease_ttl)
        .ok()
        .and_then(chrono::Duration::try_seconds)
        .and_then(|ttl| now.checked_add_signed(ttl))
        .filter(|expiry| chrono::Datelike::year(expiry) <= MAX_LEASE_EXPIRY_YEAR)
        .ok_or_else(|| anyhow::anyhow!("lease_ttl {lease_ttl} is out of range"))
}

/// The claim a new one takes the place of.
struct Superseded {
    lock: TaskLock,
    /// Its lease ran out; otherwise its session was closed.
    lease_expired: bool,
}

/// Claim a task for exclusive work by `agent_id`/`session_id`, guarded by a
/// cross-process `flock` (spec 6.2). Fails if the task already carries a
/// non-expired lock held by a different agent. An expired lock is silently
/// overwritten. A `todo`/`blocked` task transitions to `in_progress`; any
/// other status is left as-is (the lock alone marks ownership).
///
/// `handoff_dir` is the project's `.handoff/` directory (the parent of
/// `tasks/`), used only to append a `task.claimed` event to
/// `events.jsonl` (spec 3.6, 6.6) on success.
///
/// Returns the task as written and whether its status changed.
pub fn claim_task(
    task_dir: &Path,
    agent_id: &str,
    session_id: &str,
    lease_ttl: u64,
    handoff_dir: &Path,
) -> Result<(TaskData, bool)> {
    let lock_file = open_lock_file(task_dir)?;
    lock_file
        .lock_exclusive()
        .with_context(|| format!("Failed to acquire flock on {}", task_dir.display()))?;

    let result = (|| -> Result<(TaskData, String, String, Option<Superseded>)> {
        let (mut data, status) = read_task(task_dir)?
            .ok_or_else(|| anyhow::anyhow!("Task not found in {}", task_dir.display()))?;

        let mut taken_from = None;
        if let Some(ref existing_lock) = data.lock {
            let expires_at = chrono::DateTime::parse_from_rfc3339(&existing_lock.lease_expires_at)
                .map(|dt| dt.with_timezone(&Utc));
            if let Ok(expires_at) = expires_at {
                if Utc::now() < expires_at && !session_is_closed(handoff_dir, existing_lock) {
                    anyhow::bail!(
                        "Task {} is currently claimed by agent {} (session {}). Lease expires at {}.",
                        data.id,
                        existing_lock.agent_id,
                        existing_lock.session_id,
                        existing_lock.lease_expires_at
                    );
                }
                // Lease expired, or its session has ended: fall through and
                // overwrite with the new claim.
                taken_from = Some(Superseded {
                    lock: existing_lock.clone(),
                    lease_expired: Utc::now() >= expires_at,
                });
            }
        }

        let now = Utc::now();
        let expires_at = lease_expiry(now, lease_ttl)?;
        data.lock = Some(TaskLock {
            agent_id: agent_id.to_string(),
            session_id: session_id.to_string(),
            claimed_at: now.to_rfc3339(),
            lease_expires_at: expires_at.to_rfc3339(),
            lease_ttl_seconds: lease_ttl,
        });
        data.updated_at = Some(now.to_rfc3339());

        let new_status = if status == "todo" || status == "blocked" {
            "in_progress".to_string()
        } else {
            status.clone()
        };

        if new_status != status {
            clear_completion_on_reopen(&mut data, &new_status);
            change_status(task_dir, &new_status)?;
        }
        write_task(task_dir, &new_status, &data)?;

        Ok((data, status, new_status, taken_from))
    })();

    let _ = fs2::FileExt::unlock(&lock_file);

    if let Ok((ref data, ref from, ref to, ref taken_from)) = result {
        if let Some(old) = taken_from {
            if old.lease_expired {
                // The scan before a claim records the end of an expired lease.
                let _ = crate::storage::agents::remove_claimed_task(
                    handoff_dir,
                    &old.lock.agent_id,
                    &data.id,
                );
            } else {
                record_lease_given_up(handoff_dir, &data.id, &old.lock, SESSION_CLOSED.to_string());
            }
        }
        // Best-effort: a failure to log the event must not undo (or even
        // fail) an already-committed claim.
        let _ = crate::storage::events::append_event(
            handoff_dir,
            crate::storage::events::EventRecord {
                ts: Utc::now().to_rfc3339(),
                event: "task.claimed".to_string(),
                task_id: Some(data.id.clone()),
                agent_id: Some(agent_id.to_string()),
                session_id: Some(session_id.to_string()),
                detail: Some(format!("lease_ttl_seconds={lease_ttl}")),
            },
        );

        let _ = crate::storage::events::append_status_changed(
            handoff_dir,
            &data.id,
            from,
            to,
            Some(agent_id),
            Some(session_id).filter(|id| *id != UNKNOWN_IDENTITY),
        );

        // Keep the agent's registration record in sync with what it holds
        // (multi-WT spec FR-2.6): `handoff_auto_schedule`'s agent_capacity
        // reads AgentRecord.claimed_tasks, so this must be updated on every
        // successful claim, not just at registration time. Best-effort, like
        // the event log above: an unregistered caller (UNKNOWN_IDENTITY, or
        // any agent_id with no record yet) is a no-op here, not a failure —
        // the task's own lock is what actually holds the claim.
        let _ = crate::storage::agents::add_claimed_task(handoff_dir, agent_id, &data.id);
    }

    result.map(|(data, from, to, _)| (data, from != to))
}

/// Release a previously-claimed task, clearing its lock and reverting its
/// status to `revert_status` (spec 6.3). Fails, changing nothing, when nobody
/// holds the task, or (best-effort ownership check) when its lock is held by a
/// different `agent_id`.
///
/// `handoff_dir` is the project's `.handoff/` directory, used only to append
/// a `task.released` event to `events.jsonl` on success.
///
/// Returns the task as written and whether its status changed.
///
/// `check` lets the caller refuse a status change: it is given the task and its
/// current status under the task lock, after the ownership check and before
/// anything is written, and its error fails the release.
pub fn release_task_checked(
    task_dir: &Path,
    agent_id: &str,
    revert_status: &str,
    handoff_dir: &Path,
    check: impl FnOnce(&TaskData, &str) -> Result<()>,
) -> Result<(TaskData, bool)> {
    let lock_file = open_lock_file(task_dir)?;
    lock_file
        .lock_exclusive()
        .with_context(|| format!("Failed to acquire flock on {}", task_dir.display()))?;

    let result = (|| -> Result<(TaskData, bool)> {
        let (mut data, status) = read_task(task_dir)?
            .ok_or_else(|| anyhow::anyhow!("Task not found in {}", task_dir.display()))?;

        let Some(ref lock) = data.lock else {
            anyhow::bail!(
                "Task {} is not locked (no active claim to release). A claim ends when \
                 the task leaves in_progress, when its session closes or once its lease \
                 has expired; to change the task's status, use handoff_update_task (CLI: \
                 `handoff-mcp task update`).",
                data.id
            );
        };
        // An unresolved caller identity (the `UNKNOWN_IDENTITY` sentinel,
        // used when this process never called `handoff_load_context`)
        // must never be trusted as a real, comparably-equal owner: two
        // distinct unregistered callers both collapse to this same
        // literal string, so a plain `==` would let one silently release
        // a lock actually held by the other (or by itself under a
        // different, real identity). Reject unconditionally rather than
        // comparing.
        if agent_id == UNKNOWN_IDENTITY {
            anyhow::bail!(
                "Task {} is claimed by agent {}. Cannot release with an unresolved \
                 caller identity ({UNKNOWN_IDENTITY}) — call handoff_load_context first \
                 so this process carries a real agent_id.",
                data.id,
                lock.agent_id,
            );
        }
        if lock.agent_id != agent_id {
            anyhow::bail!(
                "Task {} is claimed by agent {}, not {}. Cannot release.",
                data.id,
                lock.agent_id,
                agent_id
            );
        }

        let status_changed = revert_status != status;
        if status_changed {
            if !is_valid_status(revert_status) {
                anyhow::bail!("Invalid status: {revert_status}");
            }
            check(&data, &status)?;
        }

        data.lock = None;
        let now = Utc::now().to_rfc3339();
        data.updated_at = Some(now.clone());

        if status_changed {
            record_completion(&mut data, &status, revert_status, &now);
            change_status(task_dir, revert_status)?;
        }
        write_task(task_dir, revert_status, &data)?;

        Ok((data, status_changed))
    })();

    let _ = fs2::FileExt::unlock(&lock_file);

    if let Ok((ref data, _)) = result {
        let task_id = &data.id;
        let _ = crate::storage::events::append_event(
            handoff_dir,
            crate::storage::events::EventRecord {
                ts: Utc::now().to_rfc3339(),
                event: "task.released".to_string(),
                task_id: Some(task_id.clone()),
                agent_id: Some(agent_id.to_string()),
                session_id: None,
                detail: Some(format!("revert_status={revert_status}")),
            },
        );

        // Mirror of the update in claim_task: keep AgentRecord.claimed_tasks
        // in sync so handoff_auto_schedule's agent_capacity reflects the
        // release immediately. Best-effort for the same reason.
        let _ = crate::storage::agents::remove_claimed_task(handoff_dir, agent_id, task_id);
    }

    result
}

/// Whether the session a claim was made for is known to have ended, which ends
/// the claim too. A session that cannot be found or read is not known to have
/// ended.
fn session_is_closed(handoff_dir: &Path, lock: &TaskLock) -> bool {
    lock.session_id != UNKNOWN_IDENTITY
        && crate::storage::sessions::is_closed_session(
            &handoff_dir.join("sessions"),
            &lock.session_id,
        )
}

/// Ends the claim of a task whose status changes from `from` to `to`, unless
/// the task goes to `in_progress`: a lease only protects work in progress. The
/// caller writes `data`, then records the returned claim with
/// [`record_lease_given_up`].
pub fn give_up_lease(data: &mut TaskData, from: &str, to: &str) -> Option<TaskLock> {
    if from == to || to == "in_progress" {
        return None;
    }
    data.lock.take()
}

/// Records that a claim ended without `handoff_release_task`: the
/// `task.released` event and the owner's list of claimed tasks. Best-effort,
/// as the task is already written.
pub fn record_lease_given_up(handoff_dir: &Path, task_id: &str, lock: &TaskLock, detail: String) {
    let _ = crate::storage::events::append_event(
        handoff_dir,
        crate::storage::events::EventRecord {
            ts: Utc::now().to_rfc3339(),
            event: "task.released".to_string(),
            task_id: Some(task_id.to_string()),
            agent_id: Some(lock.agent_id.clone()),
            session_id: Some(lock.session_id.clone()),
            detail: Some(detail),
        },
    );
    let _ = crate::storage::agents::remove_claimed_task(handoff_dir, &lock.agent_id, task_id);
}

/// Who takes over the claims of a session.
#[derive(Debug, Clone, Copy)]
pub struct Heir<'a> {
    /// The session the claims name from now on; the same one when a session
    /// only changes owner.
    pub session_id: &'a str,
    /// The owner of that session, when it has a known one.
    pub owner: Option<&'a str>,
    /// The agent that owned the claiming session until now. Its claims pass to
    /// `owner`; a claim another agent made for the session stays that agent's.
    pub previous_owner: Option<&'a str>,
}

impl Heir<'_> {
    /// `lock` as the heir holds it. A lease that has run out keeps its owner:
    /// it is nobody's to take over, and the next scan clears it.
    fn take(&self, lock: &TaskLock) -> TaskLock {
        let expired = chrono::DateTime::parse_from_rfc3339(&lock.lease_expires_at)
            .is_ok_and(|at| at <= Utc::now());
        let agent_id = match self.owner {
            Some(owner) if !expired && Some(lock.agent_id.as_str()) == self.previous_owner => owner,
            _ => &lock.agent_id,
        };
        TaskLock {
            agent_id: agent_id.to_string(),
            session_id: self.session_id.to_string(),
            ..lock.clone()
        }
    }
}

/// Ends every claim made for the session `session_id`, or hands it over to
/// `heir`, leaving the tasks in their status and their leases' expiry as it is.
/// Returns the ids of the tasks whose claim changed, in natural order, and one
/// message per task that failed.
pub fn settle_session_leases(
    handoff_dir: &Path,
    session_id: &str,
    heir: Option<Heir<'_>>,
) -> Result<(Vec<String>, Vec<String>)> {
    fn held(tree: &[TaskIndex], session_id: &str, out: &mut Vec<String>) {
        for task in tree {
            if task
                .lock
                .as_ref()
                .is_some_and(|l| l.session_id == session_id)
            {
                out.push(task.id.clone());
            }
            held(&task.children, session_id, out);
        }
    }

    let tasks_dir = handoff_dir.join("tasks");
    let (tree, _) = build_task_index(&tasks_dir, u32::MAX)?;
    let mut ids = Vec::new();
    held(&tree, session_id, &mut ids);
    ids.sort_by(|a, b| crate::storage::natural::natural_cmp(a, b));

    let mut released = Vec::new();
    let mut problems = Vec::new();
    for id in ids {
        match settle_session_lease(&tasks_dir, &id, session_id, heir) {
            Ok(Some((before, after))) => {
                match after {
                    None => {
                        record_lease_given_up(handoff_dir, &id, &before, SESSION_CLOSED.to_string())
                    }
                    Some(after) if after.agent_id != before.agent_id => {
                        move_claimed_task(handoff_dir, &before.agent_id, &after.agent_id, &id);
                    }
                    Some(_) => {}
                }
                released.push(id);
            }
            Ok(None) => {}
            Err(e) => problems.push(format!("{id}: {e:#}")),
        }
    }
    Ok((released, problems))
}

/// Detail of the `task.released` event of a claim that ended with its session.
const SESSION_CLOSED: &str = "session closed";

/// Keeps the agents' `claimed_tasks` in step with a claim that changed hands.
/// Best-effort, as in [`claim_task`]: the task's own lock holds the claim.
fn move_claimed_task(handoff_dir: &Path, from: &str, to: &str, task_id: &str) {
    let _ = crate::storage::agents::remove_claimed_task(handoff_dir, from, task_id);
    let _ = crate::storage::agents::add_claimed_task(handoff_dir, to, task_id);
}

/// Clears or hands over the lock of `task_id` when it is still held for
/// `session_id`. Returns it as it was and as it is now; `None` when nothing
/// changed.
fn settle_session_lease(
    tasks_dir: &Path,
    task_id: &str,
    session_id: &str,
    heir: Option<Heir<'_>>,
) -> Result<Option<(TaskLock, Option<TaskLock>)>> {
    let task_dir = find_task_dir(tasks_dir, task_id)?;
    let _flock = lock_task(&task_dir)?;
    let Some((mut data, status)) = read_task(&task_dir)? else {
        return Ok(None);
    };
    let Some(lock) = data.lock.clone().filter(|l| l.session_id == session_id) else {
        return Ok(None);
    };
    let next = heir.map(|heir| heir.take(&lock));
    if next
        .as_ref()
        .is_some_and(|n| n.agent_id == lock.agent_id && n.session_id == lock.session_id)
    {
        return Ok(None);
    }
    data.lock.clone_from(&next);
    data.updated_at = Some(Utc::now().to_rfc3339());
    write_task(&task_dir, &status, &data)?;
    Ok(Some((lock, next)))
}

/// A task whose expired lease was cleared, as it was written back.
#[derive(Debug)]
pub struct ExpiredLease {
    pub task_id: String,
    /// The status it had until then.
    pub from: String,
    /// The status it has now: `todo` when it was `in_progress`, else `from`.
    pub to: String,
    pub data: TaskData,
}

/// Recursively scan `tasks_dir` for tasks whose `lock.lease_expires_at` has
/// passed, clear the lock, and revert the task to `todo` status (spec 3.3.5,
/// 7.2). Called "lazily" — only from a small allowlist of MCP handlers (spec
/// 7.2) rather than on a background timer — since this server has no
/// long-lived process to run one in.
///
/// Each expired task is guarded by the same per-task `flock` as
/// `claim_task`/`release_task`, so a concurrent claim racing the scan cannot
/// be silently clobbered: whichever wins the flock acquisition observes a
/// consistent lock state.
///
/// Adds every task whose lease was found expired and cleared to `expired`,
/// and appends one `task.expired` event per task to `events.jsonl`. The caller
/// owes the follow-ups of the status changes (`handlers::claim_release`), also
/// when this fails: a task that cannot be read does not stop the scan, and the
/// first such error is returned at the end.
pub fn scan_expired_leases(tasks_dir: &Path, expired: &mut Vec<ExpiredLease>) -> Result<()> {
    let handoff_dir = tasks_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| tasks_dir.to_path_buf());
    scan_expired_leases_recursive(tasks_dir, &handoff_dir, expired)
}

fn scan_expired_leases_recursive(
    dir: &Path,
    handoff_dir: &Path,
    expired: &mut Vec<ExpiredLease>,
) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let mut result = Ok(());
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.starts_with('_') {
            continue;
        }
        let task_dir = entry.path();

        match expire_lease_if_due(&task_dir, handoff_dir) {
            Ok(lease) => expired.extend(lease),
            Err(e) => result = result.and(Err(e)),
        }
        result = result.and(scan_expired_leases_recursive(
            &task_dir,
            handoff_dir,
            expired,
        ));
    }
    result
}

/// Check a single task directory's lock and, if its lease has expired, clear
/// the lock under the same `flock` protocol as `claim_task`/`release_task`.
/// Work in progress goes back to `todo`; any other status stays, because a
/// task that waits for a review or an answer must not become ready again.
/// Returns the task if its lease was cleared, `None` otherwise (no task file,
/// no lock, or lock not yet expired).
fn expire_lease_if_due(task_dir: &Path, handoff_dir: &Path) -> Result<Option<ExpiredLease>> {
    // Cheap pre-check without the flock: most tasks have no lock at all, and
    // opening/locking a `.lock` file for every task on every lazy-scan-
    // triggering call would be wasteful.
    let Some((data, _status)) = read_task(task_dir)? else {
        return Ok(None);
    };
    let Some(ref lock) = data.lock else {
        return Ok(None);
    };
    let expires_at = match chrono::DateTime::parse_from_rfc3339(&lock.lease_expires_at) {
        Ok(dt) => dt.with_timezone(&Utc),
        // An unparseable expiry is treated as "not expired" rather than
        // guessed at — a scan should never destroy state it cannot make
        // sense of.
        Err(_) => return Ok(None),
    };
    if Utc::now() < expires_at {
        return Ok(None);
    }

    let lock_file = open_lock_file(task_dir)?;
    lock_file
        .lock_exclusive()
        .with_context(|| format!("Failed to acquire flock on {}", task_dir.display()))?;

    let result = (|| -> Result<Option<(ExpiredLease, Option<String>)>> {
        // Re-read under the flock: another process may have already claimed
        // or released this task since the pre-check above.
        let (mut data, status) = match read_task(task_dir)? {
            Some(v) => v,
            None => return Ok(None),
        };
        let Some(ref lock) = data.lock else {
            return Ok(None);
        };
        let expires_at = match chrono::DateTime::parse_from_rfc3339(&lock.lease_expires_at) {
            Ok(dt) => dt.with_timezone(&Utc),
            Err(_) => return Ok(None),
        };
        if Utc::now() < expires_at {
            return Ok(None);
        }

        let task_id = data.id.clone();
        let expired_owner = data.lock.take().map(|l| l.agent_id);
        data.updated_at = Some(Utc::now().to_rfc3339());

        let to = if status == "in_progress" {
            change_status(task_dir, "todo")?;
            "todo".to_string()
        } else {
            status.clone()
        };
        write_task(task_dir, &to, &data)?;

        let expired = ExpiredLease {
            task_id,
            from: status,
            to,
            data,
        };
        Ok(Some((expired, expired_owner)))
    })();

    let _ = fs2::FileExt::unlock(&lock_file);

    let outcome = result?;
    if let Some((ref expired, ref expired_owner)) = outcome {
        let task_id = &expired.task_id;
        let _ = crate::storage::events::append_event(
            handoff_dir,
            crate::storage::events::EventRecord {
                ts: Utc::now().to_rfc3339(),
                event: "task.expired".to_string(),
                task_id: Some(task_id.clone()),
                agent_id: None,
                session_id: None,
                detail: Some(if expired.from == expired.to {
                    format!("lease expired; status {} kept", expired.to)
                } else {
                    "lease expired; reverted to todo".to_string()
                }),
            },
        );

        // Same bookkeeping as claim_task/release_task (t250.6, FR-2.6): the
        // lease's previous owner no longer holds this task once it expires,
        // so their AgentRecord.claimed_tasks must drop it too. Best-effort,
        // same rationale as the callers above.
        if let Some(owner) = expired_owner {
            let _ = crate::storage::agents::remove_claimed_task(handoff_dir, owner, task_id);
        }
    }
    Ok(outcome.map(|(expired, _)| expired))
}

/// Resolve a task id (e.g. `"t1.2"`) to its on-disk directory. Thin wrapper
/// over [`find_task_dir_by_id`] that returns a not-found error instead of
/// `Ok(None)`, matching the shape MCP handlers want (a `?`-able `Result`
/// rather than an extra `Option` unwrap at every call site).
pub fn find_task_dir(tasks_dir: &Path, task_id: &str) -> Result<PathBuf> {
    find_task_dir_by_id(tasks_dir, task_id)?
        .ok_or_else(|| anyhow::anyhow!("{}", suggest_task_id(tasks_dir, task_id)))
}

pub fn change_status(task_dir: &Path, new_status: &str) -> Result<()> {
    if !is_valid_status(new_status) {
        anyhow::bail!("Invalid status: {new_status}");
    }

    let (old_path, old_status) = find_task_file(task_dir)?
        .ok_or_else(|| anyhow::anyhow!("No task file found in {}", task_dir.display()))?;

    if old_status == new_status {
        return Ok(());
    }

    let new_path = task_dir.join(format!("_task.{new_status}.json"));
    std::fs::rename(&old_path, &new_path).with_context(|| {
        format!(
            "Failed to rename {} -> {}",
            old_path.display(),
            new_path.display()
        )
    })?;
    // `rename` preserves the source file's (len, mtime), so `new_path` can
    // land on exactly the stamp an older, orphaned cache entry for that same
    // path was recorded at (e.g. todo -> in_progress -> write_task within one
    // mtime tick -> back to todo). Evict both paths explicitly, the same
    // discipline `write_task` follows, rather than relying on the stamp.
    invalidate_task_index_fields_cache(&old_path);
    invalidate_task_index_fields_cache(&new_path);

    Ok(())
}

/// The id of the next child of `parent_id`: `{parent_id}.{n}`, with `n` one
/// above the highest child number in use anywhere under `tasks_dir`.
///
/// "Anywhere" matters: a child moved to another parent by `move_to` keeps
/// its id, and a project written by an older build can hold a `{parent_id}.{n}`
/// task outside its parent. Counting only the parent's own directory would
/// hand such an id out a second time. See [`max_used_number`] for what counts
/// as in use.
pub fn next_child_id(tasks_dir: &Path, parent_id: &str) -> Result<String> {
    let max_n = max_used_number(tasks_dir, &|name| extract_child_number(name, parent_id))?;
    Ok(format!("{parent_id}.{}", next_number(max_n)?))
}

/// The id of the next top-level task: `t{n}`, with `n` one above the highest
/// `t{n}` in use anywhere under `tasks_dir` (a top-level task moved under a
/// parent by `move_to` keeps its id). See [`max_used_number`].
pub fn next_top_level_id(tasks_dir: &Path) -> Result<String> {
    let max_n = max_used_number(tasks_dir, &extract_top_level_number)?;
    Ok(format!("t{}", next_number(max_n)?))
}

fn next_number(max_n: u32) -> Result<u32> {
    max_n.checked_add(1).ok_or_else(|| {
        anyhow::anyhow!("Task numbers are exhausted (the highest in use is {max_n})")
    })
}

/// The highest number `number_of` extracts from an id in use in the whole
/// tree under `tasks_dir`, or 0 when it matches none.
///
/// An id is in use when a task file stores it, at any depth and in any
/// status, and also when a directory is named for it (`{id}-{slug}`): task
/// lookup goes through the directory name, and a directory left without a
/// task file still occupies the name the next task with that id would get.
///
/// An id in use also uses the number of every ancestor its dots name
/// (`t7.1` uses the `7` of `t7`, whether or not a `t7` exists), so an
/// allocated id never has descendants already: callers that create a task
/// and number its children from 1 (`handoff_import_context`) rely on that.
fn max_used_number(tasks_dir: &Path, number_of: &dyn Fn(&str) -> Option<u32>) -> Result<u32> {
    let mut max_n = 0;
    visit_used_ids(sorted_dir_entries(tasks_dir)?, &mut |used| {
        if let Some(n) = number_of(used) {
            max_n = max_n.max(n);
        }
    })?;
    Ok(max_n)
}

/// Calls `visit` with the directory name and, when the directory holds a
/// task file, the stored id of every directory in `entries` and below.
fn visit_used_ids(entries: Vec<std::fs::DirEntry>, visit: &mut dyn FnMut(&str)) -> Result<()> {
    for entry in entries {
        visit(&entry.file_name().to_string_lossy());
        let task_dir = entry.path();
        let child_entries = match read_task_index_fields_with_children(&task_dir) {
            Ok(Some((fields, _status, child_entries))) => {
                visit(&fields.id);
                child_entries
            }
            // No task file, or one that cannot be parsed: the stored id is
            // unknown, so only the directory name (visited above) reserves a
            // number here. An unreadable task must not block every creation
            // in the project, and its directory name is what a lookup of its
            // id resolves through anyway.
            Ok(None) | Err(_) => sorted_dir_entries(&task_dir)?,
        };
        visit_used_ids(child_entries, visit)?;
    }
    Ok(())
}

/// The child number `n` that `name` uses under `parent_id`: `name` is
/// `{parent_id}.{n}`, a descendant id of it (`{parent_id}.{n}.{m}`), or the
/// directory name of either (`{parent_id}.{n}-{slug}`).
fn extract_child_number(name: &str, parent_id: &str) -> Option<u32> {
    leading_number(name.strip_prefix(parent_id)?.strip_prefix('.')?)
}

/// The top-level number `n` that `name` uses: `name` is `t{n}`, a descendant
/// id of it (`t{n}.{m}`), or the directory name of either (`t{n}-{slug}`).
fn extract_top_level_number(name: &str) -> Option<u32> {
    leading_number(name.strip_prefix('t')?)
}

/// The number `rest` starts with, when it ends there or goes on with the
/// `.` of a descendant id or the `-` of a directory name's slug.
fn leading_number(rest: &str) -> Option<u32> {
    rest.split(['.', '-']).next()?.parse().ok()
}

/// The id of the task a dotted id names as its parent: `t-book` for
/// `t-book.16`, `t1.2` for `t1.2.3`. `None` for an id without a dot, which
/// names no parent.
pub fn implied_parent_id(task_id: &str) -> Option<&str> {
    task_id.rsplit_once('.').map(|(parent, _)| parent)
}

/// Rejects an id that cannot name a new task.
///
/// The id becomes part of the task's directory name (`{id}-{slug}`), so a
/// path separator in it would put the task in a directory no lookup by id
/// reaches, or outside the project. The id, and every dot-separated part of
/// it, must also be non-empty: `t1.`, `.1` and `t1..2` would each name a
/// parent or a child with no id.
pub fn validate_new_task_id(task_id: &str) -> Result<()> {
    if task_id.contains(['/', '\\']) {
        anyhow::bail!(
            "Invalid task id '{task_id}': a task id must not contain a path separator \
             ('/' or '\\')."
        );
    }
    if task_id.split('.').any(str::is_empty) {
        anyhow::bail!(
            "Invalid task id '{task_id}': the id and each dot-separated part of it must not be \
             empty."
        );
    }
    Ok(())
}

/// Process-wide cache of `(tasks_dir, task_id) -> resolved task directory`,
/// populated by every successful [`find_task_dir_by_id`] resolution (P-M5,
/// wiki/240-performance-design.md §3 C5 / §4). Keyed by the caller's
/// `tasks_dir` too, since one process may resolve ids from several distinct
/// projects (e.g. `handoff_dashboard`, `handoff_list_tasks` with
/// `include_children`).
///
/// Every cache hit is re-verified (`exists()` plus a fresh id read) before
/// being trusted — `move_to` renames the directory to a new parent, so a
/// stale entry must fall back to a fresh lookup rather than silently return
/// a now-defunct path. See [`find_task_dir_by_id`] for the verify-then-fall-
/// back protocol.
static TASK_DIR_CACHE: OnceLock<Mutex<HashMap<(PathBuf, String), PathBuf>>> = OnceLock::new();

fn task_dir_cache() -> &'static Mutex<HashMap<(PathBuf, String), PathBuf>> {
    TASK_DIR_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Resolve a task id to its on-disk directory (P-M5).
///
/// Fast path: a process-wide id -> path cache, verified fresh on every hit
/// (see [`TASK_DIR_CACHE`] doc comment) so a directory moved by `move_to`,
/// deleted, or edited by an external process/worktree is never trusted
/// stale.
///
/// Otherwise: descend by ID prefix — `t57.3` is looked up by walking
/// straight into the `t57-*` child of `tasks_dir`, then the `t57.3-*` child
/// of that (see [`find_task_dir_by_prefix`]) — since every task directory is
/// created as `{id}-{slug}` and keeps that basename for its entire lifetime
/// (only its *parent* changes under `move_to`, via a directory rename that
/// preserves the basename). This turns an O(N) full-tree scan into an O(depth)
/// walk for a task still living at (or under) the path implied by its own id.
///
/// A task moved elsewhere by `move_to` no longer lives under that implied
/// path, so the prefix descent may terminate early with nothing at the final
/// level, or find something that fails id verification. Either case falls
/// back to the original full recursive scan ([`find_task_dir_recursive`]),
/// so `move_to`-relocated tasks are still found correctly, just without the
/// fast path.
pub fn find_task_dir_by_id(tasks_dir: &Path, task_id: &str) -> Result<Option<PathBuf>> {
    let cache_key = (tasks_dir.to_path_buf(), task_id.to_string());

    let cached = task_dir_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&cache_key)
        .cloned();
    if let Some(cached_path) = cached {
        if task_dir_still_resolves_to(&cached_path, task_id)? {
            return Ok(Some(cached_path));
        }
        // Stale (moved/deleted/edited elsewhere): drop it and re-resolve below.
        task_dir_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&cache_key);
    }

    // A read error on the prefix path is not final: the task may have been
    // moved elsewhere, and the full search reports the error if it is not found.
    let found = match find_task_dir_by_prefix(tasks_dir, task_id) {
        Ok(Some(p)) => Some(p),
        Ok(None) | Err(_) => find_task_dir_recursive(tasks_dir, task_id)?,
    };

    if let Some(ref path) = found {
        task_dir_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cache_key, path.clone());
    }

    Ok(found)
}

/// True if `path` still exists and its task file's `id` still equals
/// `task_id` — the cache-hit verification step (see [`TASK_DIR_CACHE`]).
///
/// This is [`find_task_dir_by_id`]'s cache-hit path, which every unlocked
/// caller (`list_tasks`, `load_context`, `update_task`, `claim`, ...) runs
/// through on *every* resolution of an already-cached id — not just on a
/// cold miss. It only needs the task's `id` field, so it goes through
/// [`read_task_index_fields_with_children`]'s cached [`TaskIndexFields`]
/// fast path (t370.13) instead of [`read_task`]'s full `TaskData`, which
/// carries a `#[serde(flatten)] extra` catch-all that forces `serde_json`
/// onto its slower parse path on every field (see `TaskData::extra`'s doc
/// comment, and `task_status_only`'s doc comment for the same reasoning
/// applied to status-only reads). The child-directory list this also
/// collects is discarded here — it's populated as a side effect of the same
/// single `read_dir` the id check would need anyway, so it costs nothing
/// extra to ignore.
fn task_dir_still_resolves_to(path: &Path, task_id: &str) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    Ok(matches!(
        read_task_index_fields_with_children(path)?,
        Some((fields, _, _)) if fields.id == task_id
    ))
}

/// Cumulative dot-separated prefixes of `task_id`, from shortest to longest:
/// `"t57.3.2"` -> `["t57", "t57.3", "t57.3.2"]`. Each entry names the
/// directory basename prefix expected at that depth under `tasks_dir` for a
/// task still living at its id-implied location (see
/// [`find_task_dir_by_prefix`]).
fn cumulative_id_prefixes(task_id: &str) -> Vec<String> {
    let mut prefixes = Vec::new();
    let mut acc = String::new();
    for (i, part) in task_id.split('.').enumerate() {
        if i > 0 {
            acc.push('.');
        }
        acc.push_str(part);
        prefixes.push(acc.clone());
    }
    prefixes
}

/// Fast-path lookup for [`find_task_dir_by_id`]: descend one directory level
/// per dot-separated segment of `task_id`, matching each level's prefix
/// against immediate child directory names only (never a full subtree scan).
/// Returns `Ok(None)` as soon as any level has no matching child, or the
/// final level's candidate fails id verification — the caller then falls
/// back to [`find_task_dir_recursive`].
fn find_task_dir_by_prefix(tasks_dir: &Path, task_id: &str) -> Result<Option<PathBuf>> {
    let prefixes = cumulative_id_prefixes(task_id);
    let mut current_dir = tasks_dir.to_path_buf();

    for (i, prefix) in prefixes.iter().enumerate() {
        let is_last = i == prefixes.len() - 1;
        if !current_dir.exists() {
            return Ok(None);
        }

        let mut matched: Option<PathBuf> = None;
        for entry in std::fs::read_dir(&current_dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if dir_name_could_match(&name, prefix) {
                matched = Some(entry.path());
                break;
            }
        }

        let Some(dir) = matched else {
            return Ok(None);
        };

        if is_last {
            return Ok(match read_task_or_unknown(&dir)? {
                Some((data, _)) if data.id == task_id => Some(dir),
                _ => None,
            });
        }

        current_dir = dir;
    }

    Ok(None)
}

fn dir_name_could_match(dir_name: &str, task_id: &str) -> bool {
    dir_name == task_id
        || (dir_name.starts_with(task_id) && dir_name.as_bytes().get(task_id.len()) == Some(&b'-'))
}

/// Searches the whole tree for `task_id`. A directory or task file that cannot
/// be read does not end the search; it is the error only when the task was not
/// found elsewhere, because it may be the one hidden there.
fn find_task_dir_recursive(dir: &Path, task_id: &str) -> Result<Option<PathBuf>> {
    let mut unreadable = None;
    match search_task_dir(dir, task_id, &mut unreadable) {
        Some(found) => Ok(Some(found)),
        None => unreadable.map_or(Ok(None), Err),
    }
}

/// The child directories of `dir`, split into those named after `task_id` and
/// the rest.
fn candidate_dirs(dir: &Path, task_id: &str) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut candidates = Vec::new();
    let mut others = Vec::new();
    for child in subdirectories(dir)? {
        let name = child.file_name().unwrap_or_default().to_string_lossy();
        if dir_name_could_match(&name, task_id) {
            candidates.push(child);
        } else {
            others.push(child);
        }
    }
    Ok((candidates, others))
}

/// [`find_task_dir_recursive`]'s walk, keeping the first read error in
/// `unreadable`.
fn search_task_dir(
    dir: &Path,
    task_id: &str,
    unreadable: &mut Option<anyhow::Error>,
) -> Option<PathBuf> {
    let (candidates, others) = match candidate_dirs(dir, task_id) {
        Ok(children) => children,
        Err(e) => {
            unreadable.get_or_insert(e);
            return None;
        }
    };
    // Verify candidates by reading the JSON id field.
    for candidate in &candidates {
        match read_task_or_unknown(candidate) {
            Ok(Some((data, _))) if data.id == task_id => return Some(candidate.clone()),
            Ok(_) => {}
            Err(e) => {
                unreadable.get_or_insert(e);
            }
        }
    }
    // Recurse into all subdirectories (candidates that didn't match + others).
    candidates
        .iter()
        .chain(&others)
        .find_map(|child| search_task_dir(child, task_id, unreadable))
}

fn collect_all_ids_recursive(dir: &Path, ids: &mut Vec<String>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if let Some((data, _)) = read_task(&entry.path())? {
            ids.push(data.id);
        }
        collect_all_ids_recursive(&entry.path(), ids)?;
    }
    Ok(())
}

pub fn suggest_task_id(tasks_dir: &Path, requested_id: &str) -> String {
    let mut all_ids = Vec::new();
    let _ = collect_all_ids_recursive(tasks_dir, &mut all_ids);
    if all_ids.is_empty() {
        return format!("Task not found: '{requested_id}'. No tasks exist yet.");
    }
    let mut scored: Vec<(&str, usize)> = all_ids
        .iter()
        .filter_map(|id| {
            let score = fuzzy_score(requested_id, id);
            if score > 0 {
                Some((id.as_str(), score))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by_key(|&(_, s)| Reverse(s));
    scored.truncate(5);

    if scored.is_empty() {
        return format!(
            "Task not found: '{requested_id}'. Use handoff_list_tasks to see available task IDs."
        );
    }
    let suggestions: Vec<String> = scored.iter().map(|(id, _)| format!("  - {id}")).collect();
    format!(
        "Task not found: '{requested_id}'. Did you mean one of these?\n{}\n\
         Use handoff_list_tasks to see all task IDs.",
        suggestions.join("\n")
    )
}

fn fuzzy_score(query: &str, candidate: &str) -> usize {
    let q = query.to_lowercase();
    let c = candidate.to_lowercase();
    if c == q {
        return 100;
    }
    if c.starts_with(&q) || q.starts_with(&c) {
        return 80;
    }
    if c.contains(&q) || q.contains(&c) {
        return 60;
    }
    let q_parts: Vec<&str> = q.split(['-', '.', '_']).collect();
    let c_parts: Vec<&str> = c.split(['-', '.', '_']).collect();
    let matching = q_parts.iter().filter(|p| c_parts.contains(p)).count();
    if matching > 0 {
        return 20 * matching;
    }
    0
}

/// Build the task tree + summary in a single recursive filesystem pass,
/// reclaiming any expired claim leases encountered along the way (P-M6,
/// wiki/240-performance-design.md §3 C6 / §4). Equivalent to calling
/// `scan_expired_leases` followed by the old two-pass `build_task_index`, but
/// each task directory is now read (and, when its lease has expired,
/// re-read-modify-written under `flock`) exactly once instead of twice.
///
/// **Reclaiming — opt-in, own-project only.** Per wiki/190-multi-wt-agent-
/// coordination.md's "Lazy scan の対象操作" allowlist, only `claim`/`release`/
/// `handoff_dashboard`/`handoff_list_tasks`/`handoff_load_context` may trigger
/// a reclaim, and `list_tasks`/`load_context` must do so only for their own
/// project tree — never for a cross-project child scan (rework round 2:
/// folding reclamation into every `build_task_index` call made a read-only
/// tool, or a `load_context`/`list_tasks` scan of an unrelated child project,
/// silently mutate another project's task files). Callers wanting the
/// reclaiming behaviour call this function directly; every other caller
/// (read-only tools, cross-project child scans) must use the read-only
/// [`build_task_index`] instead.
///
/// **Reclaim-failure policy — best-effort, matching the old behaviour.** A
/// single task's reclaim failing (e.g. its directory is not writable) is
/// logged to stderr and that task's pre-check snapshot (status/lock as last
/// successfully read) is kept as-is; it does not fail this call, matching the
/// pre-P-M6 `let _ = scan_expired_leases(..)` / `.unwrap_or_default()`
/// call sites this replaced. A caller that failed outright on one task's I/O
/// trouble would silently drop whole projects from `handoff_dashboard` and
/// fail `handoff_list_tasks`/`handoff_load_context`/`handoff_get_metrics`.
///
/// Adds every task whose lease was found expired and cleared to `expired`,
/// like `scan_expired_leases`; the caller owes the same follow-ups, also when
/// this fails.
pub fn build_task_index_with_expiry(
    tasks_dir: &Path,
    done_task_limit: u32,
    expired: &mut Vec<ExpiredLease>,
) -> Result<(Vec<TaskIndex>, TaskSummary)> {
    build_task_index_impl(tasks_dir, done_task_limit, true, expired)
}

/// Read-only counterpart of [`build_task_index_with_expiry`]: builds the same
/// tree/summary in the same single recursive pass, and still *surfaces* an
/// expired lock exactly as last read (`TaskIndex.lock`, `TaskIndex.status`),
/// but never reclaims it — no `flock`, no write-back, no `task.expired` event
/// (rework round 2). Use this for read-only tools (`handoff_get_metrics`,
/// capacity, assignees, auto_schedule) and for any cross-project child scan
/// (list_tasks' `include_children`, load_context's child-project discovery) —
/// per wiki/190's allowlist, those must never mutate a task tree just by
/// reading it.
pub fn build_task_index(
    tasks_dir: &Path,
    done_task_limit: u32,
) -> Result<(Vec<TaskIndex>, TaskSummary)> {
    build_task_index_impl(tasks_dir, done_task_limit, false, &mut Vec::new())
}

/// The read-only index of the tasks nested under the task in `task_dir`
/// (its children and their descendants), never truncated. Empty for a leaf
/// task and for a directory that holds no task. Same read-only contract as
/// [`build_task_index`]: no lease reclaim, no write.
pub fn build_task_children_index(task_dir: &Path) -> Result<Vec<TaskIndex>> {
    let child_entries = sorted_dir_entries(task_dir)?;
    let mut children = Vec::new();
    let mut summary = TaskSummary {
        total: 0,
        by_status: std::collections::BTreeMap::new(),
        total_estimate_hours: None,
        total_actual_hours: None,
        completion_rate: None,
        overdue_count: 0,
    };
    let today = Utc::now().format("%Y-%m-%d").to_string();
    build_index_recursive(
        child_entries,
        task_dir,
        &mut children,
        &mut summary,
        &mut 0,
        u32::MAX,
        &mut 0.0,
        &mut 0.0,
        &mut false,
        &mut Vec::new(),
        &today,
        false,
    )?;
    Ok(children)
}

fn build_task_index_impl(
    tasks_dir: &Path,
    done_task_limit: u32,
    reclaim: bool,
    expired: &mut Vec<ExpiredLease>,
) -> Result<(Vec<TaskIndex>, TaskSummary)> {
    let handoff_dir = tasks_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| tasks_dir.to_path_buf());

    let mut tree = Vec::new();
    let mut summary = TaskSummary {
        total: 0,
        by_status: std::collections::BTreeMap::new(),
        total_estimate_hours: None,
        total_actual_hours: None,
        completion_rate: None,
        overdue_count: 0,
    };
    let mut done_count: u32 = 0;
    let mut estimate_sum: f64 = 0.0;
    let mut actual_sum: f64 = 0.0;
    let mut has_hours = false;
    let today = Utc::now().format("%Y-%m-%d").to_string();

    let top_level_entries = sorted_dir_entries(tasks_dir)?;
    build_index_recursive(
        top_level_entries,
        &handoff_dir,
        &mut tree,
        &mut summary,
        &mut done_count,
        done_task_limit,
        &mut estimate_sum,
        &mut actual_sum,
        &mut has_hours,
        expired,
        &today,
        reclaim,
    )?;

    if has_hours {
        summary.total_estimate_hours = Some(estimate_sum);
        summary.total_actual_hours = Some(actual_sum);
    }

    if summary.total > 0 {
        let done = *summary.by_status.get("done").unwrap_or(&0) as f64;
        let skipped = *summary.by_status.get("skipped").unwrap_or(&0) as f64;
        summary.completion_rate = Some((done + skipped) / summary.total as f64);
    }

    Ok((tree, summary))
}

/// `dir`'s child directory entries (non-`.`-prefixed), sorted by file name —
/// the shape [`build_index_recursive`] needs for its own top level and for
/// each task's already-collected children (see
/// [`read_task_index_fields_with_children`]). Returns an empty vec for a
/// missing `dir` rather than erroring (a project with no `tasks/` yet).
fn sorted_dir_entries(dir: &Path) -> Result<Vec<std::fs::DirEntry>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|ft| ft.is_dir()).unwrap_or(false))
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .collect();
    entries.sort_by_key(|e| e.file_name());
    Ok(entries)
}

#[allow(clippy::too_many_arguments)]
fn build_index_recursive(
    entries: Vec<std::fs::DirEntry>,
    handoff_dir: &Path,
    tree: &mut Vec<TaskIndex>,
    summary: &mut TaskSummary,
    done_count: &mut u32,
    done_task_limit: u32,
    estimate_sum: &mut f64,
    actual_sum: &mut f64,
    has_hours: &mut bool,
    expired: &mut Vec<ExpiredLease>,
    today: &str,
    reclaim: bool,
) -> Result<()> {
    for entry in entries {
        let task_dir = entry.path();
        // Single `read_dir(task_dir)` covers both "find this task's own
        // `_task.<status>.json`" and "collect its child task directories for
        // recursion" (P-M6, wiki/240-performance-design.md §3 C6 / §4) —
        // the two used to be separate `read_dir` calls on the same
        // directory (one inside `find_task_file`, one for the recursive
        // descent below), doubling directory-read syscalls across the tree.
        let (data, mut status, child_entries) =
            match read_task_index_fields_with_children(&task_dir)? {
                Some(v) => v,
                None => continue,
            };
        let mut lock = data.lock;

        // Lease reclamation folded into this same pass (P-M6), but opt-in via
        // `reclaim` (rework round 2): only `build_task_index_with_expiry`
        // (own-project callers on wiki/190's allowlist) sets it. Plain
        // `build_task_index` (read-only tools, cross-project child scans)
        // leaves `status`/`lock` exactly as read, never touching disk.
        if reclaim {
            if let Some(ref current_lock) = lock {
                let past_expiry =
                    chrono::DateTime::parse_from_rfc3339(&current_lock.lease_expires_at)
                        .map(|dt| Utc::now() >= dt.with_timezone(&Utc))
                        .unwrap_or(false);
                if past_expiry {
                    match expire_lease_if_due(&task_dir, handoff_dir) {
                        Ok(Some(lease)) => {
                            status = lease.to.clone();
                            expired.push(lease);
                            lock = None;
                        }
                        // `None` here means another writer already resolved
                        // this task's lock between our cheap read and the
                        // authoritative check (e.g. released or re-claimed);
                        // `lock`/`status` as read above are left as a
                        // slightly stale snapshot, matching the same
                        // eventual-consistency window the old two-pass
                        // scan-then-build sequence already had between its
                        // two separate full scans.
                        Ok(None) => {}
                        // Best-effort, matching the pre-P-M6 call sites this
                        // replaced (`let _ = scan_expired_leases(..)` in
                        // list_tasks/load_context, `.unwrap_or_default()` in
                        // dashboard): a single task's reclaim failing (e.g.
                        // its directory is not writable) must not fail this
                        // whole call, silently drop a project from
                        // handoff_dashboard, or fail handoff_list_tasks/
                        // handoff_load_context. Keep the pre-check snapshot
                        // (`status`/`lock` as already read above) and move on.
                        Err(e) => {
                            eprintln!(
                                "handoff: lease reclaim failed for {} (best-effort, leaving lock as last read): {e:#}",
                                task_dir.display()
                            );
                        }
                    }
                }
            }
        }

        summary.total += 1;
        *summary.by_status.entry(status.clone()).or_insert(0) += 1;

        if let Some(ref sched) = data.schedule {
            if let Some(est) = sched.estimate_hours {
                *estimate_sum += est;
                *has_hours = true;
            }
            if let Some(act) = sched.actual_hours {
                *actual_sum += act;
                *has_hours = true;
            }
            if let Some(ref due) = sched.due_date {
                if !is_terminal_status(&status) && due.as_str() < today {
                    summary.overdue_count += 1;
                }
            }
        }

        if is_terminal_status(&status) {
            *done_count += 1;
            if *done_count > done_task_limit {
                // This branch (and its subtree) is truncated out of `tree`/
                // `summary`, but expired leases under it must still be
                // reclaimed (rework round 2 MAJOR): otherwise a dead agent's
                // lock on an in_progress descendant of an old done/skipped/
                // cancelled task, past the (default 10) `done_task_limit`,
                // would never be reclaimed by list_tasks/load_context — only
                // unbounded `handoff_dashboard` (`u32::MAX`) would ever see
                // it. `reclaim_only_recursive` walks the subtree purely for
                // this side effect, without adding anything to `tree` or
                // changing `summary`.
                if reclaim {
                    reclaim_only_recursive(child_entries, handoff_dir, expired)?;
                }
                continue;
            }
        }

        let mut children = Vec::new();
        build_index_recursive(
            child_entries,
            handoff_dir,
            &mut children,
            summary,
            done_count,
            done_task_limit,
            estimate_sum,
            actual_sum,
            has_hours,
            expired,
            today,
            reclaim,
        )?;

        tree.push(TaskIndex {
            id: data.id,
            title: data.title,
            status,
            schedule: data.schedule,
            dependencies: data.dependencies,
            order: data.order,
            assignee: data.assignee,
            priority: data.priority,
            lock,
            task_links: data.task_links,
            labels: data.labels,
            children,
        });
    }

    Ok(())
}

/// Walk `entries` (and every descendant) purely to reclaim expired leases,
/// without adding anything to a `tree` or `summary` — the reclaim-only
/// counterpart `build_index_recursive` falls back to once a `done_task_limit`
/// truncation removes a subtree from the visible tree (rework round 2 MAJOR;
/// see the call site in `build_index_recursive`). Reuses the same single
/// `read_dir` shape ([`read_task_index_fields_with_children`]) and the same
/// cheap-precheck-then-authoritative-flock-check protocol
/// ([`expire_lease_if_due`]) as the main pass, with the same best-effort
/// reclaim-failure policy (log to stderr, keep the lock as last read, never
/// fail the caller).
fn reclaim_only_recursive(
    entries: Vec<std::fs::DirEntry>,
    handoff_dir: &Path,
    expired: &mut Vec<ExpiredLease>,
) -> Result<()> {
    for entry in entries {
        let task_dir = entry.path();
        // Best-effort on read errors too: before this walk existed, a
        // truncated subtree was never read at all, so an unreadable/corrupt
        // task file hidden under an old done parent could not fail
        // list_tasks/load_context. This walk exists only for its reclaim
        // side effect and must not introduce that failure mode.
        let (data, child_entries) = match read_task_index_fields_with_children(&task_dir) {
            Ok(Some((data, _status, child_entries))) => (data, child_entries),
            Ok(None) => continue,
            Err(e) => {
                eprintln!(
                    "handoff: skipping unreadable task in truncated subtree {} (best-effort lease reclaim): {e:#}",
                    task_dir.display()
                );
                continue;
            }
        };

        if let Some(ref lock) = data.lock {
            let past_expiry = chrono::DateTime::parse_from_rfc3339(&lock.lease_expires_at)
                .map(|dt| Utc::now() >= dt.with_timezone(&Utc))
                .unwrap_or(false);
            if past_expiry {
                match expire_lease_if_due(&task_dir, handoff_dir) {
                    Ok(Some(lease)) => expired.push(lease),
                    Ok(None) => {}
                    Err(e) => {
                        eprintln!(
                            "handoff: lease reclaim failed for {} (best-effort, leaving lock as last read): {e:#}",
                            task_dir.display()
                        );
                    }
                }
            }
        }

        reclaim_only_recursive(child_entries, handoff_dir, expired)?;
    }

    Ok(())
}

/// Validate `new_deps` as the dependencies of `task_id`.
///
/// A cycle is a hard error (`bail!`). A dependency naming a task that exists
/// nowhere is *not* an error — tasks may legitimately be created later — so the
/// offending IDs are returned (deduplicated, in input order) for the caller to
/// surface as a `DANGLING_DEPENDENCY` warning. `task_id` itself is never
/// reported as dangling: a self-dependency is a cycle, and on create the task
/// is not on disk yet.
pub fn validate_dependencies(
    tasks_dir: &Path,
    task_id: &str,
    new_deps: &[String],
) -> Result<Vec<String>> {
    let dep_graph = build_dependency_graph(tasks_dir)?;

    let mut dangling: Vec<String> = Vec::new();
    for dep in new_deps {
        if dep != task_id && !dep_graph.contains_key(dep) && !dangling.contains(dep) {
            dangling.push(dep.clone());
        }
    }

    let mut graph = dep_graph;
    graph.insert(task_id.to_string(), new_deps.to_vec());

    let mut visited = HashSet::new();
    let mut stack = HashSet::new();

    if has_cycle(&graph, task_id, &mut visited, &mut stack) {
        anyhow::bail!(
            "Circular dependency detected: setting dependencies {:?} on task {task_id} would create a cycle",
            new_deps
        );
    }

    Ok(dangling)
}

/// Validate dependencies for a whole batch of tasks that do not exist yet.
///
/// `validate_dependencies` adds one node to the on-disk graph, which is all an
/// update needs. An import creates a tree in one call, so its tasks may depend on
/// each other: checking them one at a time would reject a legitimate dependency
/// on a sibling (not yet written) and miss a cycle that lives entirely inside the
/// batch (neither end written). Merge every pending node in first, then search.
///
/// A dependency naming a task that exists nowhere is left alone — it contributes
/// no edge, and `validate_dependencies` tolerates it too.
pub fn validate_dependencies_batch(
    tasks_dir: &Path,
    pending: &[(String, Vec<String>)],
) -> Result<()> {
    let mut graph = build_dependency_graph(tasks_dir)?;
    for (id, deps) in pending {
        graph.insert(id.clone(), deps.clone());
    }

    for (id, deps) in pending {
        let mut visited = HashSet::new();
        let mut stack = HashSet::new();
        if has_cycle(&graph, id, &mut visited, &mut stack) {
            anyhow::bail!(
                "Circular dependency detected: setting dependencies {deps:?} on task {id} would create a cycle"
            );
        }
    }

    Ok(())
}

fn build_dependency_graph(tasks_dir: &Path) -> Result<HashMap<String, Vec<String>>> {
    let mut graph = HashMap::new();
    build_dep_graph_recursive(tasks_dir, &mut graph)?;
    Ok(graph)
}

/// One task that lists `task_id` in its own `dependencies` — a "downstream"
/// task whose scope may be where an apparently-missing piece of `task_id` is
/// actually meant to land.
///
/// Carries `notes` and `done_criteria` (not just id/title/status) so a
/// reviewer or tester can judge whether this dependent actually documents the
/// deferred connection in a single `handoff_get_task` call, rather than
/// having to call `handoff_get_task` again per dependent for the fields that
/// matter to that judgment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DependentTask {
    pub id: String,
    pub title: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done_criteria: Vec<DoneCriterion>,
}

/// Find every task that depends on `task_id`, across the whole project.
///
/// `TaskData.dependencies` only records the forward edge (what a task waits
/// on); nothing on disk records the reverse edge (what waits on a task). A
/// reviewer checking whether an apparently-unwired piece of `task_id` is
/// actually intentional — deferred to a later task in the same breakdown —
/// has no way to find that later task without scanning every task in the
/// project by hand. This is that scan, exposed once so `handoff_get_task` can
/// answer it in one call.
pub fn find_dependents(tasks_dir: &Path, task_id: &str) -> Result<Vec<DependentTask>> {
    let mut all = Vec::new();
    collect_all_tasks(tasks_dir, &mut all)?;

    let mut dependents: Vec<DependentTask> = all
        .into_iter()
        .filter(|(data, _status)| data.dependencies.iter().any(|d| d == task_id))
        .map(|(data, status)| DependentTask {
            id: data.id,
            title: data.title,
            status,
            notes: data.notes,
            done_criteria: data.done_criteria,
        })
        .collect();

    dependents.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(dependents)
}

/// One advisory scope conflict surfaced by [`detect_scope_conflicts`] on
/// `handoff_claim_task` (multi-WT spec FR-2.4). Never blocks a claim — only
/// informs the claiming agent that another *active* task's declared
/// `scope_paths` overlaps this task's own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScopeConflictWarning {
    /// `"info"` for a same-directory (prefix) overlap, `"warn"` for an
    /// exact-file match. Line-range overlap (a finer `"error"` tier) is
    /// deferred to a later phase (see this function's doc comment).
    pub level: String,
    pub message: String,
}

/// Compare `claimed_task_id`'s `scope_paths` against every other *active*
/// task's `scope_paths` (multi-WT spec FR-2.4) and return one advisory
/// warning per overlapping task. "Active" means `status == "in_progress"`
/// and currently `lock.is_some()` — a task that was claimed and later
/// released, or is merely `in_progress` without a live lease, is not a
/// concurrent-work signal and is skipped.
///
/// Overlap is classified at file granularity, from coarsest to finest match
/// per pair of paths (first match wins, so an exact match is never also
/// reported as a directory overlap):
///   - exact string match (same file) -> `"warn"`
///   - one path is a directory-prefix of the other (e.g. `"src/"` and
///     `"src/main.rs"`, or `"src/foo.rs"` and `"src/foo.rs/x"` — no attempt
///     is made to distinguish real directories from file-shaped prefixes,
///     since `scope_paths` is free-form advisory text, not a validated
///     filesystem walk) -> `"info"`
///   - anything else -> no warning
///
/// Line-range overlap within the same file (a finer `"error"` tier) is
/// intentionally not implemented yet — `scope_paths` currently carries no
/// line-range information, so there is nothing finer than whole-file to
/// compare (see task t250.4 spec, "Phase 3 or later").
///
/// `claimed_task_id` itself is naturally excluded from the comparison: it
/// was just transitioned to `in_progress` with a lock by the caller, but
/// `collect_all_tasks` is walked fresh here and the caller passes the
/// updated state, so self-comparison would need the same id to appear
/// twice, which it does not (only the caller's own record exists per id).
pub fn detect_scope_conflicts(
    tasks_dir: &Path,
    claimed_task_id: &str,
    claimed_scope_paths: &[String],
) -> Result<Vec<ScopeConflictWarning>> {
    if claimed_scope_paths.is_empty() {
        return Ok(Vec::new());
    }

    let mut all = Vec::new();
    collect_all_tasks(tasks_dir, &mut all)?;

    let mut warnings = Vec::new();
    for (other_data, other_status) in &all {
        if other_data.id == claimed_task_id {
            continue;
        }
        if other_status != "in_progress" || other_data.lock.is_none() {
            continue;
        }
        if other_data.scope_paths.is_empty() {
            continue;
        }

        let owner = other_data
            .lock
            .as_ref()
            .map(|l| l.agent_id.as_str())
            .unwrap_or(UNKNOWN_IDENTITY);

        for own_path in claimed_scope_paths {
            for other_path in &other_data.scope_paths {
                match classify_path_overlap(own_path, other_path) {
                    Some(level @ "warn") => {
                        warnings.push(ScopeConflictWarning {
                            level: level.to_string(),
                            message: format!(
                                "File conflict: {own_path} is also in scope of {} (claimed by {owner})",
                                other_data.id
                            ),
                        });
                    }
                    Some(level @ "info") => {
                        warnings.push(ScopeConflictWarning {
                            level: level.to_string(),
                            message: format!(
                                "Directory overlap: {own_path} overlaps {other_path}, in scope of {} (claimed by {owner})",
                                other_data.id
                            ),
                        });
                    }
                    _ => {}
                }
            }
        }
    }

    Ok(warnings)
}

/// Classify the overlap between two advisory scope paths, coarsest match
/// first: `Some("warn")` for an exact match (same file), `Some("info")` for
/// a directory-containment match (one path is a directory that is a prefix
/// of the other — e.g. `"src/"` contains `"src/main.rs"`), `None` for no
/// overlap. Two distinct sibling files in the same directory (e.g.
/// `"src/a.rs"` and `"src/b.rs"`) are *not* an overlap: neither path's scope
/// actually contains the other's, so flagging every same-directory sibling
/// would make the advisory too noisy to be useful (spec 4.2: "同一ディレクトリ
/// （パスのプレフィックスが一致）"). See [`detect_scope_conflicts`] for the
/// semantics this backs.
pub(crate) fn classify_path_overlap<'a>(a: &str, b: &str) -> Option<&'a str> {
    if a == b {
        return Some("warn");
    }

    let a_dir = a.strip_suffix('/').unwrap_or(a);
    let b_dir = b.strip_suffix('/').unwrap_or(b);

    // One path names a directory that contains the other (e.g. "src/" and
    // "src/main.rs").
    if b.starts_with(&format!("{a_dir}/")) || a.starts_with(&format!("{b_dir}/")) {
        return Some("info");
    }

    None
}

pub(crate) fn collect_all_tasks(dir: &Path, out: &mut Vec<(TaskData, String)>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.starts_with('_') {
            continue;
        }
        let task_dir = entry.path();
        if let Some((data, status)) = read_task(&task_dir)? {
            collect_all_tasks(&task_dir, out)?;
            out.push((data, status));
        }
    }
    Ok(())
}

fn build_dep_graph_recursive(dir: &Path, graph: &mut HashMap<String, Vec<String>>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.starts_with('_') {
            continue;
        }
        let task_dir = entry.path();
        if let Some((data, _)) = read_task(&task_dir)? {
            graph.insert(data.id.clone(), data.dependencies.clone());
            build_dep_graph_recursive(&task_dir, graph)?;
        }
    }
    Ok(())
}

fn has_cycle(
    graph: &HashMap<String, Vec<String>>,
    node: &str,
    visited: &mut HashSet<String>,
    stack: &mut HashSet<String>,
) -> bool {
    if stack.contains(node) {
        return true;
    }
    if visited.contains(node) {
        return false;
    }
    visited.insert(node.to_string());
    stack.insert(node.to_string());

    if let Some(deps) = graph.get(node) {
        for dep in deps {
            if has_cycle(graph, dep, visited, stack) {
                return true;
            }
        }
    }

    stack.remove(node);
    false
}

pub fn validate_done_transition(task_dir: &Path, data: &TaskData) -> Result<()> {
    for criterion in &data.done_criteria {
        if !criterion.checked {
            anyhow::bail!(
                "Cannot mark task {} as done: done_criteria item '{}' is not checked",
                data.id,
                criterion.item
            );
        }
    }

    check_children_terminal(task_dir, &data.id)?;

    Ok(())
}

pub fn validate_skipped_transition(task_dir: &Path, data: &TaskData) -> Result<()> {
    check_children_terminal(task_dir, &data.id)?;
    Ok(())
}

/// Returns true if the task directory contains at least one child task
/// (a non-`_`/`.`-prefixed subdirectory holding a task file).
pub fn task_has_children(task_dir: &Path) -> Result<bool> {
    if !task_dir.exists() {
        return Ok(false);
    }
    for entry in std::fs::read_dir(task_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('_') || name.starts_with('.') {
            continue;
        }
        // A child of unknown status is still a child.
        let child = entry.path();
        if find_task_file(&child)?.is_some() || unknown_status_task_file(&child).is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a task in the given status requires an effort estimate.
/// Parent tasks (with children) and blocked/skipped/todo tasks are exempt;
/// this only covers the status dimension. `todo` is exempt so that parent
/// tasks can be created before their children exist (the children turn the
/// parent from a leaf into a parent, removing the estimate requirement).
/// The estimate is enforced when the task moves to `in_progress` or later.
pub fn status_requires_estimate(status: &str) -> bool {
    matches!(status, "in_progress" | "review" | "done")
}

/// Validate that a leaf task carries an `estimate_hours` when the project
/// requires it. `has_children` lets the caller skip parent tasks.
///
/// The rejection names the offending task and shows a ready-to-send payload,
/// so a caller that forgot the estimate can fix it in one retry instead of
/// discovering the required shape by trial and error. `is_create` tailors that
/// payload: creating a task also needs `title`, whereas an update must not
/// imply the stored title should be overwritten.
pub fn validate_estimate_required(
    require_estimate_hours: bool,
    id: &str,
    title: &str,
    status: &str,
    has_children: bool,
    is_create: bool,
    schedule: Option<&Schedule>,
) -> Result<()> {
    if !require_estimate_hours || has_children || !status_requires_estimate(status) {
        return Ok(());
    }
    let has_estimate = schedule
        .and_then(|s| s.estimate_hours)
        .is_some_and(|h| h > 0.0);
    if !has_estimate {
        // Mirror the rejected call, so the example can be resent as-is. Build it
        // with serde_json rather than string formatting: a title carrying a quote,
        // a backslash, or a control character must still serialize to valid JSON.
        // A create also needs `title`; an update must not imply overwriting it.
        let mut example = serde_json::Map::new();
        example.insert("id".into(), Value::String(id.to_string()));
        if is_create {
            example.insert("title".into(), Value::String(title.to_string()));
        }
        example.insert(
            "schedule".into(),
            serde_json::json!({ "estimate_hours": 2.0 }),
        );
        let example = Value::Object(example);
        anyhow::bail!(
            "Task '{id}' ({title}) requires an effort estimate: \
             schedule.estimate_hours (hours, > 0) is mandatory for a leaf task \
             in status '{status}'.\n\
             Estimate the raw human-effort hours — do not pre-multiply by the \
             AI-effort multiplier; that is applied at aggregation time.\n\
             Resend with, for example:\n  \
             {example}\n\
             Exempt from this rule: parent tasks (any task with children), and \
             tasks in status 'todo', 'blocked', or 'skipped'.\n\
             To disable this requirement project-wide, set \
             settings.require_estimate_hours = false."
        );
    }
    Ok(())
}

fn check_children_terminal(task_dir: &Path, parent_id: &str) -> Result<()> {
    if !task_dir.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(task_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('_') || name.starts_with('.') {
            continue;
        }
        let child = find_task_file_or_unknown(&entry.path())
            .map_err(|e| anyhow::anyhow!("Cannot mark task {parent_id} as done/skipped: {e}"))?;
        if let Some((_, status)) = child {
            if !is_terminal_status(&status) {
                anyhow::bail!(
                    "Cannot mark task {parent_id} as done/skipped: child task in directory '{}' has status '{status}'",
                    name
                );
            }
        }
    }
    Ok(())
}

/// Result of [`sync_doc_task_links`]: reports which of the requested task ids
/// could not be resolved to an existing task, so the caller (e.g. `doc_save`)
/// can surface a warning to the user instead of the sync silently doing
/// nothing for a mistyped id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncReport {
    /// Task ids passed in `link_task_ids` or `unlink_task_ids` that did not
    /// resolve to an existing task directory. Order-preserved, may contain
    /// ids from either list combined.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved: Vec<String>,
    /// (task id, reason) of tasks that could not be read or written; the others
    /// were still synchronized.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<(String, String)>,
}

impl SyncReport {
    /// One warning per task in [`SyncReport::failed`].
    pub fn failure_warnings(&self) -> impl Iterator<Item = String> + '_ {
        self.failed.iter().map(|(task_id, reason)| {
            format!("could not update the document link of task {task_id}: {reason}")
        })
    }
}

/// Fails unless the task `task_id`, when it exists, can be read and its file
/// replaced. A call that writes several files asks this for each task before
/// the first write.
pub fn check_task_writable(tasks_dir: &Path, task_id: &str) -> Result<()> {
    let Some(task_dir) = find_task_dir_by_id(tasks_dir, task_id)? else {
        return Ok(());
    };
    read_task(&task_dir)?;
    open_lock_file(&task_dir)?;
    crate::storage::check_dir_writable(&task_dir)
}

/// Synchronize the task side of a task<->document bidirectional link
/// (wiki/130-document-management.md §9.2). Intended to be called by the
/// `handoff_doc_save` handler (t96) after it has written its own doc-side
/// `task_ids` field, so the two stay in agreement.
///
/// For every task id in `link_task_ids`, push-if-absent a
/// `TaskLink { target: doc_id, link_type: "doc", label: Some(doc_title) }`
/// into that task's `task_links` (deduped by `(target, link_type)`).
/// For every task id in `unlink_task_ids`, remove any `task_links` entry
/// with `target == doc_id && link_type == "doc"`.
///
/// A task id that does not resolve to an existing task directory is not
/// treated as a hard error: the caller (doc_save) may be syncing a batch of
/// task_ids where one was mistyped, and a document write should not be
/// rolled back over an unrelated task lookup failure. Instead it is
/// collected into the returned [`SyncReport::unresolved`] list so the caller
/// can report it back to the user (partial success + report, not a silent
/// skip).
pub fn sync_doc_task_links(
    tasks_dir: &Path,
    doc_id: &str,
    doc_title: &str,
    link_task_ids: &[String],
    unlink_task_ids: &[String],
) -> Result<SyncReport> {
    let mut report = SyncReport::default();
    for task_id in link_task_ids {
        sync_one_doc_link(tasks_dir, task_id, &mut report, |data| {
            let already_linked = data
                .task_links
                .iter()
                .any(|l| l.target == doc_id && l.link_type == "doc");
            if !already_linked {
                data.task_links.push(TaskLink {
                    target: doc_id.to_string(),
                    link_type: "doc".to_string(),
                    label: Some(doc_title.to_string()),
                    ..Default::default()
                });
                data.updated_at = Some(Utc::now().to_rfc3339());
            }
        });
    }
    for task_id in unlink_task_ids {
        sync_one_doc_link(tasks_dir, task_id, &mut report, |data| {
            let before = data.task_links.len();
            data.task_links
                .retain(|l| !(l.target == doc_id && l.link_type == "doc"));
            if data.task_links.len() != before {
                data.updated_at = Some(Utc::now().to_rfc3339());
            }
        });
    }
    Ok(report)
}

/// Applies `change` to one task for [`sync_doc_task_links`], recording in
/// `report` a task that does not exist or could not be changed.
fn sync_one_doc_link(
    tasks_dir: &Path,
    task_id: &str,
    report: &mut SyncReport,
    change: impl Fn(&mut TaskData),
) {
    let synced = find_task_dir_by_id(tasks_dir, task_id).and_then(|task_dir| {
        let Some(task_dir) = task_dir else {
            return Ok(false);
        };
        read_modify_write_task_locked(&task_dir, |data, status| {
            change(data);
            Ok(status.to_string())
        })?;
        Ok(true)
    });
    match synced {
        Ok(true) => {}
        Ok(false) => report.unresolved.push(task_id.to_string()),
        Err(e) => report.failed.push((task_id.to_string(), format!("{e:#}"))),
    }
}

#[cfg(test)]
mod task_index_cache_tests {
    use super::*;
    use tempfile::TempDir;

    fn task_dir(tmp: &TempDir, name: &str) -> PathBuf {
        let dir = tmp.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn task(id: &str, title: &str) -> TaskData {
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
            extra: HashMap::new(),
        }
    }

    /// A first read of a task file must populate the process-wide
    /// `TaskIndexFields` cache (t370.13) so a later read of the same,
    /// unchanged file can skip the read+parse.
    #[test]
    fn read_populates_task_index_fields_cache() {
        let tmp = TempDir::new().unwrap();
        let dir = task_dir(&tmp, "t1-cache-populate");
        write_task(&dir, "todo", &task("t1-cache-populate", "Cache me")).unwrap();
        let file_path = dir.join("_task.todo.json");
        assert!(
            !task_index_fields_cache_contains(&file_path),
            "cache must start empty for a never-read file"
        );

        let (fields, status, _children) =
            read_task_index_fields_with_children(&dir).unwrap().unwrap();
        assert_eq!(fields.title, "Cache me");
        assert_eq!(status, "todo");
        assert!(
            task_index_fields_cache_contains(&file_path),
            "read_task_index_fields_with_children must populate the cache on a miss"
        );
    }

    /// Second read of an unchanged file must be served from the cache and
    /// return identical field values.
    #[test]
    fn second_read_of_unchanged_file_is_served_from_cache() {
        let tmp = TempDir::new().unwrap();
        let dir = task_dir(&tmp, "t1-cache-hit");
        write_task(&dir, "todo", &task("t1-cache-hit", "Hit me")).unwrap();

        let (first, _, _) = read_task_index_fields_with_children(&dir).unwrap().unwrap();
        let (second, _, _) = read_task_index_fields_with_children(&dir).unwrap().unwrap();
        assert_eq!(first.title, second.title);
        assert_eq!(second.title, "Hit me");
    }

    /// An out-of-band edit (bypassing `write_task` entirely — e.g. the
    /// VSCode extension writing the task JSON directly) changes both length
    /// and mtime. The cache's `(path, len, mtime_ns)` key must miss and the
    /// caller must observe the new content, not the stale cached one.
    #[test]
    fn external_edit_changing_len_and_mtime_is_not_served_stale() {
        let tmp = TempDir::new().unwrap();
        let dir = task_dir(&tmp, "t1-ext-edit");
        write_task(&dir, "todo", &task("t1-ext-edit", "Original title")).unwrap();

        let (first, _, _) = read_task_index_fields_with_children(&dir).unwrap().unwrap();
        assert_eq!(first.title, "Original title");

        // Bypass write_task's own explicit cache invalidation on purpose —
        // this must simulate a genuinely external edit that the cache only
        // catches via the (len, mtime_ns) stamp, not via this module's own
        // write-path bookkeeping.
        let file_path = dir.join("_task.todo.json");
        let content = std::fs::read_to_string(&file_path).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&content).unwrap();
        value["title"] = serde_json::json!("Externally edited title, much longer than before");
        std::fs::write(&file_path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

        let (second, _, _) = read_task_index_fields_with_children(&dir).unwrap().unwrap();
        assert_eq!(
            second.title, "Externally edited title, much longer than before",
            "external edit must force re-parse, not serve the stale cached title"
        );
    }

    /// A same-process rewrite through `write_task` must never be served
    /// stale from the cache even in the pathological case where the
    /// rewritten file happens to land on the exact same `(len, mtime_ns)`
    /// as what's cached (forced here via `File::set_modified`, removing any
    /// dependency on real filesystem mtime resolution) — `write_task` must
    /// invalidate the cache entry explicitly rather than relying on the
    /// stamp changing.
    #[test]
    fn write_task_invalidates_cache_even_with_identical_len_and_mtime() {
        let tmp = TempDir::new().unwrap();
        let dir = task_dir(&tmp, "t1-same-stamp");
        write_task(&dir, "todo", &task("t1-same-stamp", "AAAA")).unwrap();
        let file_path = dir.join("_task.todo.json");
        let mtime_before = std::fs::metadata(&file_path).unwrap().modified().unwrap();

        let (first, _, _) = read_task_index_fields_with_children(&dir).unwrap().unwrap();
        assert_eq!(first.title, "AAAA");

        // Same-length title rewrite through the sanctioned write path, then
        // force the mtime back to the exact instant it was before the
        // rewrite.
        write_task(&dir, "todo", &task("t1-same-stamp", "BBBB")).unwrap();
        let file = std::fs::File::options()
            .write(true)
            .open(&file_path)
            .unwrap();
        file.set_modified(mtime_before).unwrap();

        let (second, _, _) = read_task_index_fields_with_children(&dir).unwrap().unwrap();
        assert_eq!(
            second.title, "BBBB",
            "write_task must invalidate the cache even when (len, mtime_ns) collides \
             with the previous entry"
        );
    }

    /// `change_status` renames the task file, preserving its (len, mtime).
    /// A round trip back to a previously-cached path must not be served the
    /// stale entry recorded for that path before the round trip, even when
    /// the renamed-back file collides with the old stamp (forced here via
    /// `File::set_modified`).
    #[test]
    fn change_status_round_trip_is_not_served_stale_even_with_identical_stamp() {
        let tmp = TempDir::new().unwrap();
        let dir = task_dir(&tmp, "t1-status-rt");
        write_task(&dir, "todo", &task("t1-status-rt", "AAAA")).unwrap();
        let todo_path = dir.join("_task.todo.json");
        let mtime_before = std::fs::metadata(&todo_path).unwrap().modified().unwrap();
        let (first, _, _) = read_task_index_fields_with_children(&dir).unwrap().unwrap();
        assert_eq!(first.title, "AAAA");

        change_status(&dir, "in_progress").unwrap();
        write_task(&dir, "in_progress", &task("t1-status-rt", "BBBB")).unwrap();
        let ip_path = dir.join("_task.in_progress.json");
        let file = std::fs::File::options().write(true).open(&ip_path).unwrap();
        file.set_modified(mtime_before).unwrap();
        drop(file);
        change_status(&dir, "todo").unwrap();

        let (second, status, _) = read_task_index_fields_with_children(&dir).unwrap().unwrap();
        assert_eq!(status, "todo");
        assert_eq!(
            second.title, "BBBB",
            "change_status must evict the destination path's cache entry"
        );
    }

    /// DS-P4-003: `build_task_index` must propagate `task_links` from the task
    /// file onto each `TaskIndex` node (the cached `TaskIndexFields` fast path
    /// included), since `handoff_get_metrics` derives requirement coverage
    /// from them.
    #[test]
    fn build_task_index_propagates_task_links_including_cached_read() {
        let tmp = TempDir::new().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        let task_root = tasks_dir.join("t1-links");
        std::fs::create_dir_all(&task_root).unwrap();
        let mut data = task("t1-links", "Has links");
        data.task_links.push(TaskLink {
            target: "FR-001".to_string(),
            link_type: "requirement".to_string(),
            ..Default::default()
        });
        write_task(&task_root, "todo", &data).unwrap();
        write_task(&tasks_dir.join("t1-links"), "todo", &data).unwrap();
        std::fs::create_dir_all(tasks_dir.join("t2-plain")).unwrap();
        write_task(
            &tasks_dir.join("t2-plain"),
            "todo",
            &task("t2-plain", "No links"),
        )
        .unwrap();

        for _ in 0..2 {
            let (tree, _summary) = build_task_index(&tasks_dir, 10).unwrap();
            let linked = tree.iter().find(|t| t.id == "t1-links").unwrap();
            assert_eq!(linked.task_links.len(), 1);
            assert_eq!(linked.task_links[0].target, "FR-001");
            assert_eq!(linked.task_links[0].link_type, "requirement");
            let plain = tree.iter().find(|t| t.id == "t2-plain").unwrap();
            assert!(plain.task_links.is_empty());
        }
    }

    /// DS-P4-008: `baseline_*` are optional and absent from legacy files;
    /// unset values are not serialized, set values round-trip.
    #[test]
    fn schedule_baseline_fields_are_backward_compatible() {
        let legacy: Schedule = serde_json::from_str(r#"{"start_date":"2026-01-01"}"#).unwrap();
        assert_eq!(legacy.baseline_start, None);
        assert_eq!(legacy.baseline_due, None);
        let out = serde_json::to_value(&legacy).unwrap();
        assert!(out.get("baseline_start").is_none());
        assert!(out.get("baseline_due").is_none());

        let with: Schedule =
            serde_json::from_str(r#"{"baseline_start":"2026-01-01","baseline_due":"2026-01-05"}"#)
                .unwrap();
        let out = serde_json::to_value(&with).unwrap();
        assert_eq!(out["baseline_start"], "2026-01-01");
        assert_eq!(out["baseline_due"], "2026-01-05");
    }

    /// End-to-end via `build_task_index`: after an external edit, the
    /// rebuilt tree must reflect the new title, not a stale cached one —
    /// the acceptance-criteria-level regression test for t370.13's cache.
    #[test]
    fn build_task_index_reflects_external_edit_after_prior_cached_read() {
        let tmp = TempDir::new().unwrap();
        let tasks_dir = tmp.path().join("tasks");
        let task_root = tasks_dir.join("t1-build-index-ext-edit");
        std::fs::create_dir_all(&task_root).unwrap();
        write_task(
            &task_root,
            "todo",
            &task("t1-build-index-ext-edit", "Before edit"),
        )
        .unwrap();

        let (tree, _summary) = build_task_index(&tasks_dir, 10).unwrap();
        assert_eq!(tree[0].title, "Before edit");

        let file_path = task_root.join("_task.todo.json");
        let content = std::fs::read_to_string(&file_path).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&content).unwrap();
        value["title"] = serde_json::json!("After external edit");
        std::fs::write(&file_path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

        let (tree, _summary) = build_task_index(&tasks_dir, 10).unwrap();
        assert_eq!(
            tree[0].title, "After external edit",
            "build_task_index must not return a stale cached title after an external edit"
        );
    }

    /// t374: a status change writes the new `_task.<status>.json` before
    /// removing the old one, so a reader can briefly see both. Every reader
    /// (`find_task_file`/`read_task` and the task-index scan) must resolve
    /// that deterministically to the most recently modified file — not to
    /// whichever name `read_dir` happens to yield first. Both mtime orders
    /// are exercised so the assertion can't pass by directory-order luck.
    #[test]
    fn double_visible_status_files_resolve_to_newest_mtime_in_every_reader() {
        let tmp = TempDir::new().unwrap();
        let dir = task_dir(&tmp, "t1-double-visible");
        write_task(&dir, "todo", &task("t1-double-visible", "Stale todo")).unwrap();
        write_task(
            &dir,
            "in_progress",
            &task("t1-double-visible", "Fresh in_progress"),
        )
        .unwrap();
        let todo_path = dir.join("_task.todo.json");
        let ip_path = dir.join("_task.in_progress.json");
        let older = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let newer = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(2_000_000);

        for (newest_status, newest_title, newest_path, stale_path) in [
            ("in_progress", "Fresh in_progress", &ip_path, &todo_path),
            ("todo", "Stale todo", &todo_path, &ip_path),
        ] {
            let set = |p: &PathBuf, t| {
                std::fs::File::options()
                    .write(true)
                    .open(p)
                    .unwrap()
                    .set_modified(t)
                    .unwrap()
            };
            set(newest_path, newer);
            set(stale_path, older);

            let (path, status) = find_task_file(&dir).unwrap().unwrap();
            assert_eq!(&path, newest_path);
            assert_eq!(status, newest_status);

            let (data, status) = read_task(&dir).unwrap().unwrap();
            assert_eq!(status, newest_status);
            assert_eq!(data.title, newest_title);

            let (fields, status, _) = read_task_index_fields_with_children(&dir).unwrap().unwrap();
            assert_eq!(status, newest_status);
            assert_eq!(fields.title, newest_title);
        }
    }

    /// `task_status_only` must report the same status `read_task` does, for
    /// a normal single-status-file task, without needing the file content
    /// (P-M5 follow-up, t360.20.24: `propagate_dev_stage_for_task`'s
    /// per-co-linked-task status lookup used to pay a full `read_task` parse
    /// for this).
    #[test]
    fn task_status_only_matches_read_task_status() {
        let tmp = TempDir::new().unwrap();
        let dir = task_dir(&tmp, "t1-status-only");
        write_task(&dir, "in_progress", &task("t1-status-only", "Status only")).unwrap();

        assert_eq!(
            task_status_only(&dir).unwrap().as_deref(),
            Some("in_progress")
        );
        let (_, status) = read_task(&dir).unwrap().unwrap();
        assert_eq!(status, "in_progress");
    }

    /// A task directory with no task file at all must report `None`, not an
    /// error — mirrors `read_task`'s `Ok(None)` for the same case.
    #[test]
    fn task_status_only_is_none_when_no_task_file_exists() {
        let tmp = TempDir::new().unwrap();
        let dir = task_dir(&tmp, "t1-missing");
        assert_eq!(task_status_only(&dir).unwrap(), None);
    }

    /// t374's double-visible-file race (see
    /// `double_visible_status_files_resolve_to_newest_mtime_in_every_reader`
    /// above) must resolve `task_status_only` the same deterministic way
    /// every other reader does: newest mtime wins, not directory-listing
    /// order.
    #[test]
    fn task_status_only_resolves_double_visible_status_files_to_newest_mtime() {
        let tmp = TempDir::new().unwrap();
        let dir = task_dir(&tmp, "t1-status-only-double-visible");
        write_task(
            &dir,
            "todo",
            &task("t1-status-only-double-visible", "Stale"),
        )
        .unwrap();
        write_task(
            &dir,
            "in_progress",
            &task("t1-status-only-double-visible", "Fresh"),
        )
        .unwrap();
        let todo_path = dir.join("_task.todo.json");
        let ip_path = dir.join("_task.in_progress.json");
        let older = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let newer = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(2_000_000);
        let set = |p: &PathBuf, t| {
            std::fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(t)
                .unwrap()
        };
        set(&ip_path, newer);
        set(&todo_path, older);

        assert_eq!(
            task_status_only(&dir).unwrap().as_deref(),
            Some("in_progress")
        );
    }

    /// t360.20.27: `find_task_dir_by_id`'s cache-hit verification step
    /// (`task_dir_still_resolves_to`) now goes through the cached
    /// `TaskIndexFields` fast path instead of a full `read_task` parse.
    /// Confirm it actually populates that cache (not a silent fallback to
    /// the full-`TaskData` path) and still correctly rejects a directory
    /// whose on-disk id no longer matches, even once the fast-path cache
    /// holds an entry for it.
    #[test]
    fn task_dir_still_resolves_to_uses_and_populates_task_index_fields_cache() {
        let tmp = TempDir::new().unwrap();
        let dir = task_dir(&tmp, "t1-swap");
        write_task(&dir, "todo", &task("t1-swap", "Original")).unwrap();
        let file_path = dir.join("_task.todo.json");

        assert!(task_dir_still_resolves_to(&dir, "t1-swap").unwrap());
        assert!(
            task_index_fields_cache_contains(&file_path),
            "task_dir_still_resolves_to must go through (and populate) the \
             TaskIndexFields cache, not bypass it with a full TaskData read"
        );

        // Bypass write_task's own explicit cache invalidation, simulating
        // the directory being externally swapped to a different task's
        // content in place (same path, same filename).
        let content = std::fs::read_to_string(&file_path).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&content).unwrap();
        value["id"] = serde_json::json!("t1-swap-different");
        std::fs::write(&file_path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

        assert!(
            !task_dir_still_resolves_to(&dir, "t1-swap").unwrap(),
            "a stale TaskIndexFields cache entry must not mask a directory that now \
             resolves to a different task id"
        );
    }

    #[test]
    fn opening_a_task_lock_gitignores_lock_files_in_the_handoff_dir() {
        let tmp = TempDir::new().unwrap();
        let handoff = tmp.path().join(".handoff");
        let dir = handoff.join("tasks").join("t1-first");
        std::fs::create_dir_all(&dir).unwrap();

        open_lock_file(&dir).unwrap();
        open_lock_file(&dir).unwrap();

        let gitignore = std::fs::read_to_string(handoff.join(".gitignore")).unwrap();
        assert_eq!(gitignore.lines().collect::<Vec<_>>(), vec!["*.lock"]);
    }
}

#[cfg(test)]
mod overlong_task_dir_tests {
    use super::*;

    #[test]
    fn no_warning_when_every_name_fits() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("t1-short/t1.1-child")).unwrap();

        assert_eq!(overlong_task_dir_warning_for(tmp.path(), 40), None);
        assert_eq!(overlong_task_dir_warning(tmp.path()), None);
    }

    #[test]
    fn reports_count_and_first_example_of_overlong_names_at_any_depth() {
        let tmp = tempfile::tempdir().unwrap();
        let long_a = format!("t1-{}", "a".repeat(40));
        let long_b = format!("t1.1-{}", "b".repeat(40));
        std::fs::create_dir_all(tmp.path().join(&long_a).join(&long_b)).unwrap();
        std::fs::create_dir_all(tmp.path().join("t2-ok")).unwrap();

        let warning = overlong_task_dir_warning_for(tmp.path(), 30).unwrap();

        assert!(warning.starts_with("2 task directory names are longer than 30 bytes"));
        assert!(warning.contains(&long_a[..20]), "{warning}");
        assert!(
            warning.contains(&format!("at {} bytes", long_a.len())),
            "{warning}"
        );
        assert!(warning.contains("Managing .handoff/ in Git"));
    }

    #[test]
    fn single_name_is_worded_in_the_singular_and_the_example_is_truncated() {
        let tmp = tempfile::tempdir().unwrap();
        let long = format!("t1-{}", "あ".repeat(70)); // 213 bytes, multi-byte
        std::fs::create_dir_all(tmp.path().join(&long)).unwrap();

        let warning = overlong_task_dir_warning_for(tmp.path(), 100).unwrap();

        assert!(warning.starts_with("1 task directory name is longer than 100 bytes"));
        assert!(warning.contains('…'), "a long example is cut: {warning}");
        assert!(warning.contains("at 213 bytes"), "{warning}");
    }

    #[test]
    fn a_missing_tasks_dir_is_no_warning() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(overlong_task_dir_warning(&tmp.path().join("tasks")), None);
    }

    // -- FR-V0512-012: the requirement-link scan --

    fn write_scan_task(dir: &Path, id: &str, status: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join(format!("_task.{status}.json")),
            format!(r#"{{"id":"{id}","title":"{id}"}}"#),
        )
        .unwrap();
    }

    /// `(id, status)` of every task read, and how many could not be.
    fn scanned(tasks_dir: &Path) -> (Vec<(String, String)>, usize) {
        let mut read = Vec::new();
        let mut failed = 0;
        for (_, task) in scan_task_links(tasks_dir).unwrap() {
            match task {
                Ok((id, status, _)) => read.push((id, status)),
                Err(_) => failed += 1,
            }
        }
        read.sort();
        (read, failed)
    }

    #[test]
    fn scan_reads_a_task_whose_state_file_is_renamed_under_it() {
        let tmp = tempfile::tempdir().unwrap();
        let task_dir = tmp.path().join("t1-x");
        write_scan_task(&task_dir, "t1", "todo");
        let (from, to) = (
            task_dir.join("_task.todo.json"),
            task_dir.join("_task.done.json"),
        );
        AFTER_LISTING.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || std::fs::rename(from, to).unwrap()));
        });

        let (read, failed) = scanned(tmp.path());

        assert_eq!(read, [("t1".to_string(), "done".to_string())]);
        assert_eq!(failed, 0);
        assert!(task_dir.join("_task.done.json").exists(), "the hook ran");
    }

    /// The directory the id implies fails to read, but the task was moved.
    #[test]
    fn a_read_error_on_the_prefix_path_does_not_end_the_search() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("t2-old")).unwrap();
        std::fs::write(tmp.path().join("t2-old/_task.todo.json"), "{ broken").unwrap();
        let moved = tmp.path().join("t3-x/t2-x");
        write_scan_task(&moved, "t2", "todo");

        assert_eq!(find_task_dir_by_id(tmp.path(), "t2").unwrap(), Some(moved));
    }

    #[test]
    fn parallel_scan_reports_what_it_cannot_read_and_reads_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let count = SCAN_PARALLEL_MIN_TOP_LEVEL_DIRS + 4;
        for i in 0..count {
            write_scan_task(
                &tmp.path().join(format!("t{i}-x")),
                &format!("t{i}"),
                "todo",
            );
        }
        // A corrupt task with a readable subtask, and a directory with no
        // task file above another.
        std::fs::write(tmp.path().join("t3-x/_task.todo.json"), "{ broken").unwrap();
        write_scan_task(&tmp.path().join("t3-x/t3.1-x"), "t3.1", "done");
        write_scan_task(&tmp.path().join("group/t99-x"), "t99", "review");

        let (read, failed) = scanned(tmp.path());

        assert_eq!(failed, 1);
        assert_eq!(read.len(), count - 1 + 2, "{read:?}");
        for id in ["t0", "t3.1", "t99"] {
            assert!(read.iter().any(|(read_id, _)| read_id == id), "{id}");
        }
    }
}
