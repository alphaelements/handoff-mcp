//! `handoff-mcp verify snapshot` and `verify changes`: what a working tree
//! held at one moment, and what has changed since (SPEC-VFY-018).
//!
//! Work is not committed while a session goes on, so git cannot tell the
//! changes of one role from those of another. A snapshot taken between them
//! can, and one role can look for what another did not report.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::record::{self, Record};
use super::tree;
use crate::storage::gitignore::{ensure_gitignore_entry, VERIFY_DIR};
use crate::worktree::git;

const DIR: &str = "verify/snapshots";
const LOCK: &str = "snapshots.lock";
/// How many snapshots are kept.
const KEPT: usize = 20;
const NAME_LIMIT: usize = 100;
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// The files of a working tree, with a hash of each.
#[derive(Debug, Serialize, Deserialize)]
struct Baseline {
    name: String,
    taken_at: DateTime<Utc>,
    worktree: String,
    files: BTreeMap<String, String>,
}

/// The answer of `verify snapshot`.
#[derive(Debug, Serialize)]
pub struct Taken {
    pub name: String,
    pub taken_at: DateTime<Utc>,
    pub worktree: String,
    /// How many files it holds.
    pub files: usize,
    /// It had been taken before and was left as it is.
    pub existing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Added,
    Modified,
    Deleted,
}

/// A file that does not hold what it held.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    /// Relative to the top of the git working tree.
    pub path: String,
    pub kind: Kind,
    /// What it holds now; `None` when it is gone.
    pub hash: Option<String>,
    /// The commit that is checked out has this file.
    pub at_start: bool,
    /// Every change of it happened while `verify run` ran a command.
    pub during_runs_only: bool,
    /// The commands that changed it.
    pub run_commands: BTreeSet<String>,
    /// What it held (`None`: it did not exist) before the commands that led to
    /// what it holds now, with no change by hand after that. So a comparison
    /// with a later moment than the snapshot can tell a change by hand too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub run_origins: Vec<Option<String>>,
}

/// A file that holds again what it held.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Restored {
    pub path: String,
    /// As in [`Change`].
    pub run_origins: Vec<Option<String>>,
}

/// The answer of `verify changes`.
#[derive(Debug, Serialize)]
pub struct Changes {
    pub since: String,
    pub taken_at: DateTime<Utc>,
    pub top: String,
    /// The path from `top` to the project; empty when it is the top.
    pub project_prefix: String,
    pub changed_count: usize,
    pub changed: Vec<Change>,
    /// Files that hold what they held, although commands of `verify run`
    /// changed them in between.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub restored: Vec<Restored>,
    /// How often each command was started since.
    pub runs: BTreeMap<String, usize>,
    /// No record that would count can have been dropped.
    pub runs_complete: bool,
    /// Identifies the definition of each usable command now, as `verify plan`
    /// did when it was asked.
    pub definitions: BTreeMap<&'static str, String>,
    /// Commands that ran since under another definition than now.
    pub redefined: BTreeSet<String>,
    pub warnings: Vec<String>,
}

/// Remembers the files of `project_dir` as `name`. The first snapshot of a
/// name stays: whoever is to be checked cannot replace it by a later one.
pub fn take(project_dir: &Path, name: &str) -> Result<Taken> {
    let path = path_of(project_dir, name)?;
    let handoff = crate::storage::ensure_handoff_exists(project_dir)?;
    let dir = handoff.join(DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    ensure_gitignore_entry(&handoff, VERIFY_DIR)?;
    // Read before the lock is taken: it takes long in a large tree.
    let taken_at = Utc::now();
    let files = if path.exists() {
        None
    } else {
        Some(tree::snapshot(project_dir)?.files)
    };
    let _lock = record::lock(
        &handoff.join("verify").join(LOCK),
        crate::storage::wait_lock::patience(LOCK_WAIT),
    )?;
    let existing = path.exists();
    let baseline = match files {
        Some(files) if !existing => {
            let baseline = Baseline {
                name: name.to_string(),
                taken_at,
                worktree: project_dir.to_string_lossy().into_owned(),
                files,
            };
            crate::storage::atomic_write(&path, &serde_json::to_vec(&baseline)?)?;
            drop_oldest(&dir, &path)?;
            baseline
        }
        _ => read(&path, project_dir, name)?,
    };
    Ok(Taken {
        name: baseline.name,
        taken_at: baseline.taken_at,
        worktree: baseline.worktree,
        files: baseline.files.len(),
        existing,
    })
}

/// Compares the files of `project_dir` with the snapshot `name`.
pub fn changes(project_dir: &Path, name: &str) -> Result<Changes> {
    let path = path_of(project_dir, name)?;
    ensure!(
        path.exists(),
        "there is no snapshot '{name}': take it with `verify snapshot --name {name}`"
    );
    let baseline = read(&path, project_dir, name)?;
    let handoff = crate::storage::find_handoff_dir(project_dir)?;
    let (records, unreadable) = record::read(&handoff)?;
    let mut warnings = Vec::new();
    if unreadable > 0 {
        warnings.push(format!(
            "{unreadable} line(s) of .handoff/verify/runs.jsonl cannot be read and were left out"
        ));
    }
    // The oldest go first, so nothing is missing while one from before is left.
    let kept_one_before = records
        .iter()
        .any(|record| started(record).is_some_and(|at| at < baseline.taken_at));
    let runs_complete = unreadable == 0 && (records.len() < record::KEPT || kept_one_before);
    let mut since: Vec<(DateTime<Utc>, &Record)> = records
        .iter()
        .filter(|record| record.worktree == baseline.worktree)
        .filter_map(|record| Some((started(record)?, record)))
        .filter(|(at, _)| *at >= baseline.taken_at)
        .collect();
    since.sort_by_key(|(at, _)| *at);
    let mut runs = BTreeMap::new();
    for (_, record) in &since {
        *runs.entry(record.command.clone()).or_insert(0) += 1;
    }

    let now = tree::snapshot(project_dir)?.files;
    let top = PathBuf::from(git::line(project_dir, &["rev-parse", "--show-toplevel"])?);
    let prefix = git::line(project_dir, &["rev-parse", "--show-prefix"])?;
    let paths = differing(&baseline.files, &now);
    let committed = committed(&top, &paths)?;
    let touched: BTreeSet<&String> = since
        .iter()
        .flat_map(|(_, record)| record.changed_files.iter().map(|file| &file.path))
        .collect();
    let restored = touched
        .difference(&paths)
        .map(|path| Restored {
            path: path.to_string(),
            run_origins: run_origins(path, now.get(*path), &since),
        })
        .filter(|file| !file.run_origins.is_empty())
        .collect();
    let definitions = super::settings::definitions(project_dir)?;
    let redefined = since
        .iter()
        .filter(|(_, record)| {
            let now = definitions.get(record.command.as_str());
            now.is_some_and(|now| *now != record.definition)
        })
        .map(|(_, record)| record.command.clone())
        .collect();
    let changed: Vec<Change> = paths
        .into_iter()
        .map(|path| {
            let (before, after) = (baseline.files.get(path), now.get(path));
            let (during_runs_only, run_commands) = by_runs(path, before, after, &since);
            Change {
                path: path.clone(),
                kind: match (before, after) {
                    (None, _) => Kind::Added,
                    (_, None) => Kind::Deleted,
                    _ => Kind::Modified,
                },
                hash: after.cloned(),
                at_start: committed.contains(path),
                during_runs_only,
                run_commands,
                run_origins: run_origins(path, after, &since),
            }
        })
        .collect();
    Ok(Changes {
        since: baseline.name,
        taken_at: baseline.taken_at,
        top: top.to_string_lossy().into_owned(),
        project_prefix: prefix.trim_end_matches('/').to_string(),
        changed_count: changed.len(),
        changed,
        restored,
        runs,
        runs_complete,
        definitions,
        redefined,
        warnings,
    })
}

/// The paths that do not hold the same in `before` and `after`.
pub(super) fn differing<'a>(
    before: &'a BTreeMap<String, String>,
    after: &'a BTreeMap<String, String>,
) -> BTreeSet<&'a String> {
    before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .collect()
}

/// Whether recorded runs alone led from `before` to `after`, and which
/// commands changed the file. A change by hand, before, between or after the
/// runs, breaks the chain of what they found and left.
fn by_runs(
    path: &str,
    before: Option<&String>,
    after: Option<&String>,
    runs: &[(DateTime<Utc>, &Record)],
) -> (bool, BTreeSet<String>) {
    let mut commands = BTreeSet::new();
    let mut held = before;
    let mut unbroken = true;
    for (_, run) in runs {
        let Some(change) = run.changed_files.iter().find(|file| file.path == path) else {
            continue;
        };
        commands.insert(run.command.clone());
        unbroken &= change.before.as_ref() == held;
        held = change.after.as_ref();
    }
    (unbroken && !commands.is_empty() && held == after, commands)
}

/// What `path` held before the latest runs that led to `now` one after another.
fn run_origins(
    path: &str,
    now: Option<&String>,
    runs: &[(DateTime<Utc>, &Record)],
) -> Vec<Option<String>> {
    let mut origins = Vec::new();
    let mut held = now;
    for (_, run) in runs.iter().rev() {
        let Some(change) = run.changed_files.iter().find(|file| file.path == path) else {
            continue;
        };
        if change.after.as_ref() != held {
            break;
        }
        held = change.before.as_ref();
        origins.push(held.cloned());
    }
    origins
}

/// Which of `paths` the checked out commit of their repository has.
fn committed(top: &Path, paths: &BTreeSet<&String>) -> Result<BTreeSet<String>> {
    let mut repositories: BTreeMap<PathBuf, Vec<&String>> = BTreeMap::new();
    for path in paths {
        let file = top.join(path);
        let repository = file
            .ancestors()
            .skip(1)
            .take_while(|dir| dir.starts_with(top))
            .find(|dir| dir.join(".git").exists())
            .unwrap_or(top);
        repositories
            .entry(repository.to_path_buf())
            .or_default()
            .push(path);
    }
    let mut found = BTreeSet::new();
    for (repository, paths) in repositories {
        // A repository without a commit has no file of one.
        if git::line(&repository, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err() {
            continue;
        }
        let list = ["ls-tree", "-r", "-z", "--name-only", "--full-tree", "HEAD"];
        let listing = git::checked(git::command(&repository).args(list))?;
        let files: BTreeSet<String> = git::records(&listing)
            .map(|name| tree::name_of(&git::path(name)))
            .collect();
        found.extend(paths.into_iter().filter_map(|path| {
            let file = top.join(path);
            let name = file.strip_prefix(&repository).ok()?;
            files.contains(name.to_str()?).then(|| path.clone())
        }));
    }
    Ok(found)
}

fn started(record: &Record) -> Option<DateTime<Utc>> {
    let at = DateTime::parse_from_rfc3339(&record.started_at).ok()?;
    Some(at.with_timezone(&Utc))
}

/// Where the snapshot `name` is kept. The name becomes a file name, so it may
/// hold nothing that leads elsewhere.
/// Whether `name` can name a `what`, which may become a file name.
pub(super) fn check_name(what: &str, name: &str) -> Result<()> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    ensure!(
        !name.is_empty()
            && name.len() <= NAME_LIMIT
            && !name.starts_with('.')
            && name.chars().all(allowed),
        "the name of a {what} is made of ASCII letters, digits, '-', '_' and '.', does not \
         begin with '.' and has at most {NAME_LIMIT} characters, not '{name}'"
    );
    Ok(())
}

fn path_of(project_dir: &Path, name: &str) -> Result<PathBuf> {
    check_name("snapshot", name)?;
    let handoff = crate::storage::find_handoff_dir(project_dir)?;
    Ok(handoff.join(DIR).join(format!("{name}.json")))
}

fn read(path: &Path, project_dir: &Path, name: &str) -> Result<Baseline> {
    let unreadable = || format!("the snapshot '{name}' cannot be read ({})", path.display());
    let bytes = std::fs::read(path).with_context(unreadable)?;
    let baseline: Baseline = serde_json::from_slice(&bytes).with_context(unreadable)?;
    if baseline.name != name {
        // Some disks do not tell upper from lower case.
        bail!(
            "the snapshot '{}' is in the place of '{name}'",
            baseline.name
        );
    }
    if Path::new(&baseline.worktree) != project_dir {
        bail!(
            "the snapshot '{name}' was taken in {}, not in {}",
            baseline.worktree,
            project_dir.display()
        );
    }
    Ok(baseline)
}

/// Removes the oldest snapshots beyond [`KEPT`], never `taken`: the clock may
/// have been set back since the others.
fn drop_oldest(dir: &Path, taken: &Path) -> Result<()> {
    let mut snapshots = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let is_snapshot = path
            .extension()
            .is_some_and(|extension| extension == "json");
        if is_snapshot && path != taken {
            snapshots.push((path.metadata()?.modified()?, path));
        }
    }
    snapshots.sort();
    let extra = (snapshots.len() + 1).saturating_sub(KEPT);
    for (_, path) in &snapshots[..extra] {
        std::fs::remove_file(path).with_context(|| format!("cannot remove {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::record::ChangedFile;

    fn run(command: &str, before: &str, after: &str) -> Record {
        let change = ChangedFile {
            path: "f".into(),
            before: Some(before.into()),
            after: Some(after.into()),
        };
        Record {
            command: command.into(),
            changed_files: vec![change],
            ..record::sample(1)
        }
    }

    fn only_by_runs(before: &str, runs: &[Record], after: &str) -> bool {
        let runs: Vec<_> = runs.iter().map(|run| (Utc::now(), run)).collect();
        by_runs("f", Some(&before.into()), Some(&after.into()), &runs).0
    }

    // SPEC-VFY-018 AC9
    #[test]
    fn a_change_by_hand_anywhere_between_the_runs_is_seen() {
        let format = |before, after| run("format", before, after);
        assert!(only_by_runs("s", &[format("s", "a")], "a"));
        assert!(only_by_runs(
            "s",
            &[format("s", "a"), run("test", "a", "b")],
            "b"
        ));
        assert!(!only_by_runs("s", &[format("b", "c")], "c"), "before");
        assert!(
            !only_by_runs("s", &[format("s", "a"), run("test", "b", "c")], "c"),
            "between"
        );
        assert!(!only_by_runs("s", &[format("s", "a")], "b"), "after");
        assert!(!only_by_runs("s", &[], "a"), "no run at all");
    }

    #[test]
    fn what_runs_alone_led_from_is_found_after_a_change_by_hand() {
        let of = |runs: &[Record], now: &str| {
            let runs: Vec<_> = runs.iter().map(|run| (Utc::now(), run)).collect();
            run_origins("f", Some(&now.into()), &runs)
        };
        let some = |hash: &str| Some(hash.to_string());
        let runs = [
            run("format", "s", "a"),
            run("format", "x", "b"),
            run("test", "b", "c"),
        ];
        assert_eq!(of(&runs, "c"), [some("b"), some("x")]);
        assert!(of(&runs, "hand").is_empty());
    }

    #[test]
    fn a_new_snapshot_stays_when_the_others_are_from_the_future() {
        let dir = tempfile::tempdir().unwrap();
        let later = std::time::SystemTime::now() + Duration::from_secs(9999);
        for number in 0..KEPT {
            let file = std::fs::File::create(dir.path().join(format!("{number}.json"))).unwrap();
            file.set_modified(later).unwrap();
        }
        let taken = dir.path().join("taken.json");
        std::fs::write(&taken, "").unwrap();
        drop_oldest(dir.path(), &taken).unwrap();
        assert!(taken.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), KEPT);
    }

    #[test]
    fn a_name_that_could_lead_elsewhere_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".handoff")).unwrap();
        let long = "a".repeat(NAME_LIMIT + 1);
        for bad in ["", "../x", "a/b", "a\\b", ".x", "a b", "é", &long] {
            assert!(path_of(dir.path(), bad).is_err(), "{bad}");
        }
        assert!(path_of(dir.path(), "v-2026.1_x").is_ok());
    }
}
