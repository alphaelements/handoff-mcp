//! The records of `verify run`: `.handoff/verify/runs.jsonl`, one JSON object
//! per line, the newest last (SPEC-VFY-005).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::storage::gitignore::{ensure_gitignore_entry, VERIFY_DIR};

pub(super) const DIR: &str = "verify";
const FILE: &str = "runs.jsonl";
const LOCK: &str = "runs.lock";
/// How many records are kept.
pub const KEPT: usize = 200;
/// Writing takes milliseconds: whoever holds the lock longer is stuck.
pub(super) const LOCK_WAIT: Duration = Duration::from_secs(10);
pub(super) const LOCK_POLL: Duration = Duration::from_millis(20);

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Not finished: it is still going on, or it was interrupted.
    Running,
    Passed,
    Failed,
    TimedOut,
    /// The command could not be started.
    Error,
}

/// A file a command left with other content than it found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    /// Relative to the top of the git working tree.
    pub path: String,
    /// A hash of the content; `None` where there was no file.
    pub before: Option<String>,
    pub after: Option<String>,
}

/// One `verify run`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    /// The name of the command that ran.
    pub command: String,
    /// The name that was asked for, when another command ran in its place.
    #[serde(default)]
    pub substituted_for: Option<String>,
    /// The command as `[commands]` defined it: a string or a list.
    pub command_line: Value,
    /// Identifies the command and `[commands.env]` as they were.
    pub definition: String,
    #[serde(default)]
    pub targets: Vec<String>,
    pub status: Status,
    /// The first exit code that is not 0, else 0; `None` without one.
    #[serde(default)]
    pub exit_code: Option<i64>,
    pub started_at: String,
    /// `None` while it is not finished.
    #[serde(default)]
    pub finished_at: Option<String>,
    pub duration_ms: u64,
    /// What the working tree held before the run; `None` when it is unknown.
    #[serde(default)]
    pub tree: Option<String>,
    #[serde(default)]
    pub tree_changed_during_run: bool,
    /// The first files that changed during the run (SPEC-VFY-018).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<ChangedFile>,
    /// `changed_files` holds all of them.
    #[serde(default = "yes")]
    pub changed_files_complete: bool,
    /// The directory it ran in.
    pub worktree: String,
    /// The names of the variables `[commands.env]` added, never their values.
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub output_tail: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn yes() -> bool {
    true
}

impl Record {
    /// The record as it is printed: how many files changed in place of the
    /// list, which can be long and is only of use to `verify changes`.
    pub fn shown(&self) -> Result<Value> {
        let mut shown = serde_json::to_value(Self {
            changed_files: Vec::new(),
            ..self.clone()
        })?;
        shown["changed_files_count"] = self.changed_files.len().into();
        Ok(shown)
    }
}

fn path(handoff: &Path) -> PathBuf {
    handoff.join(DIR).join(FILE)
}

/// Creates the directory of the records, which are about this machine only.
pub(super) fn prepare_dir(handoff: &Path) -> Result<()> {
    let dir = handoff.join(DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    ensure_gitignore_entry(handoff, VERIFY_DIR)?;
    Ok(())
}

/// Writes a record in place of the one with the same id, or as the newest,
/// and drops the oldest ones beyond [`KEPT`].
pub fn save(handoff: &Path, record: &Record) -> Result<()> {
    prepare_dir(handoff)?;
    let _lock = lock(&handoff.join(DIR).join(LOCK), LOCK_WAIT)?;
    let text = read_text(handoff)?;
    let mut lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let line = serde_json::to_string(record)?;
    let same = lines.iter().rposition(|line| {
        serde_json::from_str::<Record>(line).is_ok_and(|other| other.id == record.id)
    });
    match same {
        Some(index) => lines[index] = &line,
        None => lines.push(&line),
    }
    let kept = &lines[lines.len().saturating_sub(KEPT)..];
    crate::storage::atomic_write(path(handoff), (kept.join("\n") + "\n").as_bytes())
}

/// Every record that can be read, the oldest first, and how many cannot.
pub fn read(handoff: &Path) -> Result<(Vec<Record>, usize)> {
    let text = read_text(handoff)?;
    let mut unreadable = 0;
    let records = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| {
            let record = serde_json::from_str(line).ok();
            unreadable += usize::from(record.is_none());
            record
        })
        .collect();
    Ok((records, unreadable))
}

fn read_text(handoff: &Path) -> Result<String> {
    let path = path(handoff);
    match std::fs::read(&path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Holds the lock until the file is dropped.
pub(super) fn lock(path: &Path, wait: Duration) -> Result<std::fs::File> {
    let file = crate::storage::open_lock_file(path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    let start = Instant::now();
    while let Err(e) = file.try_lock_exclusive() {
        if e.raw_os_error() != fs2::lock_contended_error().raw_os_error() {
            return Err(e).with_context(|| format!("cannot lock {}", path.display()));
        }
        if start.elapsed() > wait {
            anyhow::bail!("another process holds {}", path.display());
        }
        std::thread::sleep(LOCK_POLL);
    }
    Ok(file)
}

/// A record for the tests.
#[cfg(test)]
pub(super) fn sample(id: usize) -> Record {
    Record {
        id: id.to_string(),
        command: "test".into(),
        substituted_for: None,
        command_line: Value::from("t"),
        definition: "d".into(),
        targets: vec![],
        status: Status::Passed,
        exit_code: Some(0),
        started_at: String::new(),
        finished_at: None,
        duration_ms: 1,
        tree: None,
        tree_changed_during_run: false,
        changed_files: vec![],
        changed_files_complete: true,
        worktree: "/w".into(),
        env: vec![],
        output_tail: "a\nb".into(),
        error: None,
        warnings: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::sample as record;
    use super::*;

    // FR-V0540-012 AC6
    #[test]
    fn the_oldest_records_go_and_other_files_stay() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.toml"), "x").unwrap();
        let old: String = (0..KEPT)
            .map(|id| serde_json::to_string(&record(id)).unwrap() + "\n")
            .collect();
        std::fs::create_dir(dir.path().join(DIR)).unwrap();
        std::fs::write(path(dir.path()), old).unwrap();
        save(dir.path(), &record(KEPT)).unwrap();
        save(dir.path(), &record(KEPT + 1)).unwrap();

        let (records, unreadable) = read(dir.path()).unwrap();
        assert_eq!(unreadable, 0);
        assert_eq!(records.len(), KEPT);
        assert_eq!(records[0].id, "2");
        assert_eq!(records[KEPT - 1], record(KEPT + 1));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
            "x"
        );
        let ignored = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(ignored.lines().any(|line| line == "/verify/"), "{ignored}");
    }

    #[test]
    fn a_record_is_replaced_by_its_later_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = record(1);
        first.status = Status::Running;
        save(dir.path(), &first).unwrap();
        save(dir.path(), &record(2)).unwrap();
        save(dir.path(), &record(1)).unwrap();
        assert_eq!(read(dir.path()).unwrap().0, [record(1), record(2)]);
    }

    #[test]
    fn a_line_that_cannot_be_read_is_counted_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), &record(1)).unwrap();
        let mut text = std::fs::read_to_string(path(dir.path())).unwrap();
        text.push_str("{\"half\n");
        std::fs::write(path(dir.path()), text).unwrap();
        save(dir.path(), &record(2)).unwrap();
        let (records, unreadable) = read(dir.path()).unwrap();
        assert_eq!((records.len(), unreadable), (2, 1));
        assert!(read(tempfile::tempdir().unwrap().path())
            .unwrap()
            .0
            .is_empty());
    }

    // SPEC-VFY-005 AC3
    #[test]
    fn records_written_at_the_same_time_are_all_kept() {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for id in 0..16 {
                let dir = dir.path();
                scope.spawn(move || save(dir, &record(id)).unwrap());
            }
        });
        assert_eq!(read(dir.path()).unwrap().0.len(), 16);
    }
}
