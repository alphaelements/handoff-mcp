//! One slot per linked worktree, its number and its directory in the user's
//! cache (SPEC-VFY-006, SPEC-VFY-010).
//!
//! `.handoff/verify/slots.json` names no directory. Every path that is emptied
//! or removed is put together here from the project and a number, and is
//! touched only when it holds the marker written here.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::checkout::{self, Checkout};
use crate::storage::paths::canonicalize;

/// Stands for the number of the slot.
const SLOT: &str = "{slot}";
/// Stands for the directory of the slot.
pub const SLOT_DIR: &str = "{slot_dir}";
/// Stands for the top of the worktree.
const WORKTREE: &str = "{worktree}";

const FILE: &str = "slots.json";
const LOCK: &str = "slots.lock";
/// The file that makes a directory one of ours.
const MARKER: &str = ".handoff-mcp-slot";
/// The server answers one call at a time and must not wait that long.
const RELEASE_WAIT: Duration = Duration::from_secs(10);

/// What the placeholders of `[commands.worktree_env]` stand for.
pub struct Values<'a> {
    pub slot: u32,
    pub slot_dir: &'a str,
    pub worktree: &'a str,
}

/// `value` with the placeholders filled in, in one pass: what is put in is not
/// looked at again.
pub fn substitute(value: &str, values: &Values<'_>) -> Result<String> {
    let mut filled = String::new();
    let mut rest = value;
    while let Some(start) = rest.find(['{', '}']) {
        filled.push_str(&rest[..start]);
        rest = &rest[start..];
        let (name, with) = if rest.starts_with(SLOT) {
            (SLOT, values.slot.to_string())
        } else if rest.starts_with(SLOT_DIR) {
            (SLOT_DIR, values.slot_dir.to_string())
        } else if rest.starts_with(WORKTREE) {
            (WORKTREE, values.worktree.to_string())
        } else {
            bail!(
                "'{value}' holds a `{{` or `}}` that is none of {SLOT}, {SLOT_DIR} and {WORKTREE}"
            );
        };
        filled.push_str(&with);
        rest = &rest[name.len()..];
    }
    filled.push_str(rest);
    Ok(filled)
}

/// Fails on a placeholder that is not known.
pub fn check_placeholders(value: &str) -> Result<()> {
    let nothing = Values {
        slot: 0,
        slot_dir: "",
        worktree: "",
    };
    substitute(value, &nothing).map(drop)
}

/// The cache directory of the user.
pub fn cache_base() -> Result<PathBuf> {
    let variable = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let base = if cfg!(windows) {
        variable("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        variable("HOME").map(|home| home.join("Library/Caches"))
    } else {
        variable("XDG_CACHE_HOME").or_else(|| variable("HOME").map(|home| home.join(".cache")))
    };
    base.context("cannot tell the cache directory: HOME, XDG_CACHE_HOME or LOCALAPPDATA is not set")
}

/// The directory that holds the slot directories of one project.
pub fn project_cache(cache: &Path, project: &str) -> PathBuf {
    cache.join("handoff-mcp").join("verify").join(project)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    worktree: String,
    slot: u32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Table {
    slots: Vec<Entry>,
}

/// What the marker of a slot directory says.
#[derive(Debug, Serialize, Deserialize)]
struct Marker {
    project: String,
    slot: u32,
    worktree: String,
    instance: String,
    /// New whenever the directory is made or emptied.
    generation: String,
}

/// The slot of a worktree.
#[derive(Debug)]
pub struct Assigned {
    pub slot: u32,
    /// Its directory, when it was asked for.
    pub dir: Option<Directory>,
}

#[derive(Debug)]
pub struct Directory {
    pub path: PathBuf,
    /// Changes whenever the directory is made or emptied.
    pub generation: String,
}

fn table_path(handoff: &Path) -> PathBuf {
    handoff.join("verify").join(FILE)
}

fn lock(handoff: &Path, wait: Duration) -> Result<std::fs::File> {
    let dir = handoff.join("verify");
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    crate::storage::gitignore::ensure_gitignore_entry(
        handoff,
        crate::storage::gitignore::VERIFY_DIR,
    )?;
    crate::storage::wait_lock::lock(&dir.join(LOCK), wait)
}

/// A table that cannot be read is an error: taken for an empty one, it would
/// hand the directory of a running worktree to another.
fn load(handoff: &Path) -> Result<Table> {
    let path = table_path(handoff);
    let text = match std::fs::read(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Table::default()),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    serde_json::from_slice(&text).with_context(|| {
        format!(
            "{} cannot be read; delete it to have the slots assigned again",
            path.display()
        )
    })
}

fn store(handoff: &Path, table: &Table) -> Result<()> {
    let text = serde_json::to_vec_pretty(table)?;
    crate::storage::atomic_write(table_path(handoff), &text)
}

/// Whether there is still a worktree at `path`.
fn alive(path: &str) -> bool {
    match Path::new(path).join(".git").symlink_metadata() {
        Ok(_) => true,
        Err(e) => !matches!(
            e.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ),
    }
}

/// Gives the worktree its slot: the one it has, else the smallest number no
/// existing worktree holds. With a `cache` directory, the slot's directory is
/// made ready below it: empty when it was another worktree's before. Waits at
/// most `wait` for another process that assigns or releases a slot.
pub fn assign(
    handoff: &Path,
    cache: Option<&Path>,
    worktree: &Checkout,
    wait: Duration,
) -> Result<Assigned> {
    let project = checkout::project_name(handoff)?;
    let top = worktree
        .top
        .to_str()
        .context("the path of the worktree is not UTF-8")?;
    let instance = checkout::instance(worktree, &project)?;
    let dirs = cache.map(|cache| project_cache(cache, &project));
    if let Some(dirs) = &dirs {
        // Build output in the tree would change it, and on a shared file
        // system it can be slow or broken.
        let real = checkout::real_path(dirs);
        let state = canonicalize(handoff)?;
        if real.starts_with(&worktree.top) || real.starts_with(&state) {
            bail!(
                "the cache directory {} is inside the working tree or .handoff; point \
                 XDG_CACHE_HOME elsewhere",
                dirs.display()
            );
        }
    }

    let _lock = lock(handoff, wait)?;
    let mut table = load(handoff)?;
    let (mut numbers, mut worktrees) = (BTreeSet::new(), BTreeSet::new());
    table.slots.retain(|entry| {
        entry.slot > 0
            && alive(&entry.worktree)
            && numbers.insert(entry.slot)
            && worktrees.insert(entry.worktree.clone())
    });
    // A marker outlives a lost or edited table: its worktree still has the slot.
    let claimed = |slot: u32| {
        dirs.as_ref().is_some_and(|dirs| {
            read_marker(&dirs.join(slot.to_string()), &project, slot)
                .is_ok_and(|marker| marker.worktree != top && alive(&marker.worktree))
        })
    };
    let held = table
        .slots
        .iter()
        .find(|entry| entry.worktree == top)
        .map(|entry| entry.slot)
        .filter(|slot| !claimed(*slot));
    let slot = match held {
        Some(slot) => slot,
        None => {
            table.slots.retain(|entry| entry.worktree != top);
            let slot = (1..=u32::MAX)
                .find(|slot| !numbers.contains(slot) && !claimed(*slot))
                .context("no slot is free")?;
            table.slots.push(Entry {
                worktree: top.to_string(),
                slot,
            });
            slot
        }
    };
    store(handoff, &table)?;

    let dir = match dirs {
        Some(dirs) => {
            let path = dirs.join(slot.to_string());
            let marker = Marker {
                project,
                slot,
                worktree: top.to_string(),
                instance,
                generation: checkout::unique(),
            };
            let generation = make_ready(&path, marker)?;
            Some(Directory { path, generation })
        }
        None => None,
    };
    Ok(Assigned { slot, dir })
}

fn write_marker(dir: &Path, marker: &Marker) -> Result<()> {
    crate::storage::atomic_write(dir.join(MARKER), &serde_json::to_vec(marker)?)
}

/// The marker of `dir`, when `dir` is a directory of this slot.
fn read_marker(dir: &Path, project: &str, slot: u32) -> Result<Marker> {
    let not_ours = || {
        format!(
            "{} was not made by handoff-mcp as this slot (no marker {MARKER}); nothing in it \
             was deleted. Remove it yourself to use the slot",
            dir.display()
        )
    };
    let there = std::fs::symlink_metadata(dir).with_context(not_ours)?;
    let file = dir.join(MARKER);
    if !there.is_dir() || !std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
        bail!(not_ours());
    }
    let marker: Marker = std::fs::read(&file)
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .with_context(not_ours)?;
    if marker.project != project || marker.slot != slot {
        bail!(not_ours());
    }
    Ok(marker)
}

/// Makes `dir` the directory of `wanted.worktree` and returns which content it
/// has now.
fn make_ready(dir: &Path, wanted: Marker) -> Result<String> {
    match dir.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            create(dir, &wanted)?;
            return Ok(wanted.generation);
        }
        Err(e) => return Err(e).with_context(|| format!("cannot make {}", dir.display())),
        Ok(_) => {}
    }
    let marker = read_marker(dir, &wanted.project, wanted.slot)?;
    if marker.worktree == wanted.worktree && marker.instance == wanted.instance {
        return Ok(marker.generation);
    }
    // The marker stays until the new one replaces it, so an interrupted
    // emptying is started again.
    empty(dir)?;
    write_marker(dir, &wanted)?;
    Ok(wanted.generation)
}

/// A name beside `dir` that no slot has, for a directory that is being made or
/// removed. One that an interrupted run leaves there is in nobody's way.
fn beside(dir: &Path, what: &str) -> PathBuf {
    dir.with_extension(format!("{what}-{}", checkout::unique()))
}

/// Makes `dir` with its marker in one step: a directory without one would be
/// refused from then on. The caller holds the lock.
fn create(dir: &Path, marker: &Marker) -> Result<()> {
    let failed = || format!("cannot make {}", dir.display());
    let staged = beside(dir, "new");
    std::fs::create_dir_all(&staged).with_context(failed)?;
    write_marker(&staged, marker)?;
    std::fs::rename(&staged, dir).with_context(failed)
}

/// Removes everything in `dir` but the marker. Links are removed, never
/// followed.
fn empty(dir: &Path) -> Result<()> {
    remove_content(dir).or_else(|_| {
        make_writable(dir);
        remove_content(dir)
    })
}

/// Some tools take the owner's write access away from what they made (the Go
/// module cache). Links are not followed. What cannot be changed is left to the
/// removal that comes next, which reports it.
#[cfg(unix)]
fn make_writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(metadata) = dir.symlink_metadata() else {
        return;
    };
    if !metadata.is_dir() {
        return;
    }
    let mut permissions = metadata.permissions();
    permissions.set_mode(permissions.mode() | 0o700);
    // See above: the removal reports what stayed closed.
    let _ = std::fs::set_permissions(dir, permissions);
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            make_writable(&entry.path());
        }
    }
}

#[cfg(not(unix))]
fn make_writable(_dir: &Path) {}

fn remove_content(dir: &Path) -> Result<()> {
    let failed = || format!("cannot empty {}", dir.display());
    for entry in std::fs::read_dir(dir).with_context(failed)? {
        let entry = entry.with_context(failed)?;
        if entry.file_name() == MARKER {
            continue;
        }
        let path = entry.path();
        let kind = entry.file_type().with_context(failed)?;
        let removed = if kind.is_dir() {
            std::fs::remove_dir_all(&path)
        } else if kind.is_symlink() {
            // On Windows a link to a directory is removed like one.
            std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir(&path))
        } else {
            std::fs::remove_file(&path)
        };
        removed.with_context(|| format!("cannot remove {}", path.display()))?;
    }
    Ok(())
}

/// Frees the slot of a worktree that was removed and removes its directory.
/// `worktree` is the real path it had.
pub fn release(handoff: &Path, worktree: &Path) -> Result<()> {
    release_in(handoff, cache_base, worktree)
}

fn release_in(
    handoff: &Path,
    cache: impl FnOnce() -> Result<PathBuf>,
    worktree: &Path,
) -> Result<()> {
    // A project without slots gets no directory and no lock file.
    if !table_path(handoff).exists() {
        return Ok(());
    }
    let _lock = lock(handoff, crate::storage::wait_lock::patience(RELEASE_WAIT))?;
    let mut table = load(handoff)?;
    let gone = |entry: &Entry| Path::new(&entry.worktree) == worktree;
    let freed: Vec<Entry> = table.slots.iter().filter(|e| gone(e)).cloned().collect();
    if freed.is_empty() {
        return Ok(());
    }
    table.slots.retain(|entry| !gone(entry));
    store(handoff, &table)?;

    let project = checkout::project_name(handoff)?;
    let dirs = project_cache(&cache()?, &project);
    for entry in freed {
        let shared = table
            .slots
            .iter()
            .any(|other| other.slot == entry.slot && alive(&other.worktree));
        let dir = dirs.join(entry.slot.to_string());
        if shared || dir.symlink_metadata().is_err() {
            continue;
        }
        let marker = read_marker(&dir, &project, entry.slot)?;
        // Another worktree's, when the table was edited.
        if Path::new(&marker.worktree) != worktree {
            continue;
        }
        empty(&dir)?;
        // Moved aside first: the slot never has a directory without a marker.
        let aside = beside(&dir, "removed");
        std::fs::rename(&dir, &aside)
            .and_then(|()| std::fs::remove_file(aside.join(MARKER)))
            .and_then(|()| std::fs::remove_dir(&aside))
            .with_context(|| format!("cannot remove {}", dir.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(60);

    struct Fixture {
        root: tempfile::TempDir,
        handoff: PathBuf,
        cache: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let base = canonicalize(root.path()).unwrap();
            let handoff = base.join(".handoff");
            std::fs::create_dir(&handoff).unwrap();
            Self {
                root,
                handoff,
                cache: base.join("cache"),
            }
        }

        fn base(&self) -> PathBuf {
            canonicalize(self.root.path()).unwrap()
        }

        /// A directory that looks like a linked worktree.
        fn worktree(&self, name: &str) -> Checkout {
            let top = self.base().join(name);
            let git_dir = self.base().join("git").join(name);
            std::fs::create_dir_all(&git_dir).unwrap();
            std::fs::create_dir_all(&top).unwrap();
            std::fs::write(top.join(".git"), "gitdir: x").unwrap();
            Checkout { top, git_dir }
        }

        fn assign(&self, worktree: &Checkout) -> Result<Assigned> {
            assign(&self.handoff, Some(&self.cache), worktree, WAIT)
        }

        fn dir(&self, worktree: &Checkout) -> PathBuf {
            self.assign(worktree).unwrap().dir.unwrap().path
        }

        fn release(&self, worktree: &Checkout) -> Result<()> {
            release_in(&self.handoff, || Ok(self.cache.clone()), &worktree.top)
        }

        fn remove(&self, worktree: &Checkout) {
            std::fs::remove_dir_all(&worktree.top).unwrap();
            std::fs::remove_dir_all(&worktree.git_dir).unwrap();
        }

        fn table(&self, entries: &[(&Path, u32)]) {
            let slots = entries
                .iter()
                .map(|(path, slot)| Entry {
                    worktree: path.to_string_lossy().into_owned(),
                    slot: *slot,
                })
                .collect();
            std::fs::create_dir_all(self.handoff.join("verify")).unwrap();
            store(&self.handoff, &Table { slots }).unwrap();
        }
    }

    #[test]
    fn placeholders_are_filled_in_once_and_unknown_ones_refused() {
        let values = Values {
            slot: 7,
            slot_dir: "/c/{slot}",
            worktree: "/w",
        };
        assert_eq!(
            substitute("{slot_dir}/t-{slot}:{worktree}", &values).unwrap(),
            "/c/{slot}/t-7:/w"
        );
        assert_eq!(substitute("plain", &values).unwrap(), "plain");
        assert_eq!(substitute("", &values).unwrap(), "");
        for bad in [
            "{slots}", "{", "}", "a}b", "${HOME}", "{ slot }", "{{slot}}",
        ] {
            assert!(check_placeholders(bad).is_err(), "{bad}");
        }
    }

    // SPEC-VFY-006 AC1, AC3
    #[test]
    fn every_worktree_has_a_number_and_a_freed_directory_is_emptied() {
        let fixture = Fixture::new();
        let (a, b) = (fixture.worktree("a"), fixture.worktree("b"));
        let first = fixture.assign(&a).unwrap();
        assert_eq!((first.slot, fixture.assign(&b).unwrap().slot), (1, 2));
        let first = first.dir.unwrap();
        std::fs::write(first.path.join("out"), "of a").unwrap();
        let again = fixture.assign(&a).unwrap();
        assert_eq!(again.slot, 1);
        let again = again.dir.unwrap();
        assert_eq!(again.generation, first.generation);
        assert!(again.path.join("out").exists());

        fixture.remove(&a);
        let c = fixture.worktree("c");
        let given = fixture.assign(&c).unwrap();
        assert_eq!(given.slot, 1);
        let given = given.dir.unwrap();
        assert!(!given.path.join("out").exists());
        assert_ne!(given.generation, first.generation);
    }

    #[test]
    fn a_later_worktree_at_the_same_path_starts_empty() {
        let fixture = Fixture::new();
        let a = fixture.worktree("a");
        std::fs::write(fixture.dir(&a).join("out"), "old").unwrap();
        fixture.remove(&a);
        let again = fixture.assign(&fixture.worktree("a")).unwrap();
        assert_eq!(again.slot, 1);
        assert!(!again.dir.unwrap().path.join("out").exists());
    }

    #[test]
    fn numbers_given_at_the_same_time_differ() {
        let fixture = Fixture::new();
        let worktrees: Vec<Checkout> = (0..8).map(|i| fixture.worktree(&format!("w{i}"))).collect();
        let numbers: BTreeSet<u32> = std::thread::scope(|scope| {
            let runs: Vec<_> = worktrees
                .iter()
                .map(|w| scope.spawn(|| fixture.assign(w).unwrap().slot))
                .collect();
            runs.into_iter().map(|run| run.join().unwrap()).collect()
        });
        assert_eq!(numbers, (1..=8).collect());
    }

    #[test]
    fn a_table_that_was_lost_or_broken_takes_no_directory_away() {
        let fixture = Fixture::new();
        let (a, b) = (fixture.worktree("a"), fixture.worktree("b"));
        let dir = fixture.dir(&a);
        std::fs::write(dir.join("out"), "of a").unwrap();
        std::fs::remove_file(table_path(&fixture.handoff)).unwrap();
        assert_eq!(fixture.assign(&b).unwrap().slot, 2);
        std::fs::write(table_path(&fixture.handoff), "{half").unwrap();
        assert!(fixture.assign(&b).is_err());
        assert!(dir.join("out").exists());
    }

    // SPEC-VFY-010 AC2
    #[test]
    fn a_directory_without_the_marker_or_a_link_is_never_emptied() {
        let fixture = Fixture::new();
        let a = fixture.worktree("a");
        let dir = fixture.dir(&a);
        std::fs::remove_file(dir.join(MARKER)).unwrap();
        std::fs::write(dir.join("mine"), "keep").unwrap();
        assert!(fixture.assign(&a).is_err());
        assert!(fixture.release(&a).is_err());
        assert!(dir.join("mine").exists());

        #[cfg(unix)]
        {
            let b = fixture.worktree("b");
            let elsewhere = fixture.base().join("elsewhere");
            std::fs::create_dir(&elsewhere).unwrap();
            std::fs::write(elsewhere.join("precious"), "keep").unwrap();
            let project = checkout::project_name(&fixture.handoff).unwrap();
            let link = project_cache(&fixture.cache, &project).join("1");
            std::fs::remove_dir_all(&link).unwrap();
            // With a marker behind it, so that only the link itself tells.
            let marker = Marker {
                project: project.clone(),
                slot: 1,
                worktree: b.top.to_string_lossy().into_owned(),
                instance: "i".into(),
                generation: "g".into(),
            };
            write_marker(&elsewhere, &marker).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
            fixture.table(&[(&b.top, 1)]);
            assert!(fixture.assign(&b).is_err());
            assert!(fixture.release(&b).is_err());
            assert!(elsewhere.join("precious").exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn emptying_removes_links_and_leaves_what_they_point_to() {
        let fixture = Fixture::new();
        let a = fixture.worktree("a");
        let dir = fixture.dir(&a);
        let elsewhere = fixture.base().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("precious"), "keep").unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.join("dir-link")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("precious"), dir.join("file-link")).unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.join("sub/link")).unwrap();
        fixture.release(&a).unwrap();
        assert!(!dir.exists());
        assert!(elsewhere.join("precious").exists());
    }

    // SPEC-VFY-010 AC1
    #[test]
    fn a_hand_edited_table_deletes_nothing_of_another_worktree() {
        let fixture = Fixture::new();
        let (a, b) = (fixture.worktree("a"), fixture.worktree("b"));
        let (of_a, of_b) = (fixture.dir(&a), fixture.dir(&b));
        std::fs::write(of_b.join("out"), "of b").unwrap();
        // a claims b's number; a number that is no slot; another path.
        fixture.table(&[(&a.top, 2), (&b.top, 2), (&a.top, 0), (&fixture.base(), 1)]);
        fixture.release(&a).unwrap();
        assert!(of_b.join("out").exists() && of_a.exists());
        fixture.table(&[(&a.top, 2)]);
        fixture.release(&a).unwrap();
        assert!(of_b.join("out").exists());

        fixture.table(&[(&a.top, 1)]);
        fixture.release(&a).unwrap();
        assert!(!of_a.exists() && of_b.exists());
        assert!(load(&fixture.handoff).unwrap().slots.is_empty());
    }

    #[test]
    fn a_table_that_names_the_slot_of_another_worktree_gets_another_one() {
        let fixture = Fixture::new();
        let (a, b) = (fixture.worktree("a"), fixture.worktree("b"));
        let (of_a, of_b) = (fixture.dir(&a), fixture.dir(&b));
        std::fs::write(of_b.join("out"), "of b").unwrap();
        for entries in [vec![(&a.top, 2)], vec![(&a.top, 2), (&b.top, 2)]] {
            let entries: Vec<(&Path, u32)> = entries
                .iter()
                .map(|(top, slot)| (top.as_path(), *slot))
                .collect();
            fixture.table(&entries);
            assert_eq!(fixture.dir(&a), of_a);
            assert_eq!(fixture.dir(&b), of_b);
            assert!(of_b.join("out").exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn directories_without_write_access_are_emptied_too() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new();
        let a = fixture.worktree("a");
        let dir = fixture.dir(&a);
        let locked = dir.join("module/inner");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("file"), "x").unwrap();
        for path in [&locked, &dir.join("module")] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
        fixture.remove(&a);
        let b = fixture.worktree("b");
        assert_eq!(fixture.dir(&b), dir);
        assert!(!dir.join("module").exists());
    }

    #[test]
    fn a_directory_appears_with_its_marker_and_leaves_nothing_behind() {
        let fixture = Fixture::new();
        let a = fixture.worktree("a");
        let dir = fixture.dir(&a);
        let beside = || -> Vec<_> {
            std::fs::read_dir(dir.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect()
        };
        assert_eq!(beside(), ["1"]);
        assert!(dir.join(MARKER).is_file());
        fixture.release(&a).unwrap();
        assert!(beside().is_empty());
        // An empty directory somebody else made is not taken over.
        std::fs::create_dir(&dir).unwrap();
        assert!(fixture.assign(&a).is_err());
        assert!(!dir.join(MARKER).exists());
    }

    #[test]
    fn releasing_in_a_project_without_slots_writes_nothing() {
        let fixture = Fixture::new();
        fixture.release(&fixture.worktree("a")).unwrap();
        assert!(!fixture.handoff.join("verify").exists());
        assert!(!fixture.cache.exists());
    }

    #[test]
    fn a_cache_inside_the_tree_is_refused() {
        let fixture = Fixture::new();
        let a = fixture.worktree("a");
        assert!(assign(&fixture.handoff, Some(&a.top.join("cache")), &a, WAIT).is_err());
        assert!(assign(&fixture.handoff, Some(&fixture.handoff), &a, WAIT).is_err());
        assert!(!a.top.join("cache").exists());
    }
}
