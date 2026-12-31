//! What a working tree holds, as one value (SPEC-VFY-004): the paths, kinds
//! and content of the files git tracks and of the untracked ones it does not
//! ignore. It is the same before and after a commit.
//!
//! Git only says which files these are. Their bytes are read here: git itself
//! compares what its filters make of a file (line endings, `clean` filters),
//! passes over what it was told to overlook, and would have to write objects.

use std::collections::BTreeMap;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::worktree::git;

/// The data of handoff-mcp, in this project or in one inside it.
const HANDOFF: &str = ".handoff";
/// Repositories inside repositories inside ...
const MAX_DEPTH: usize = 16;
/// Files are read by as many threads at most.
const MAX_READERS: usize = 8;

/// A working tree at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// The same for the same files with the same content.
    pub content: String,
    /// Changes also when a file was written and its content put back.
    pub writes: String,
    /// A hash of each file, by its path relative to the top of the working
    /// tree.
    pub files: BTreeMap<String, String>,
}

/// Looks at the working tree the project `dir` is in.
pub fn snapshot(dir: &Path) -> Result<Snapshot> {
    let (top, mut files) = listing(dir)?;
    files.sort();
    files.dedup();
    let seen = read_all(&top, &files)?;

    let mut content = Sha256::new();
    let mut writes = Sha256::new();
    let mut hashes = BTreeMap::new();
    for (file, seen) in files.iter().zip(seen) {
        // Tracked but deleted: as if git did not know it.
        let Some(seen) = seen else { continue };
        let name = name_of(file);
        for hash in [&mut content, &mut writes] {
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
        }
        content.update(seen.content);
        writes.update(seen.stamp.as_bytes());
        hashes.insert(name, short(&seen.content));
    }
    Ok(Snapshot {
        content: hex(content),
        writes: hex(writes),
        files: hashes,
    })
}

/// `path` as text. Bytes that are no text are written as `\xNN`; in such a name,
/// and in one that looks like it, a `\` is doubled, so that two files never
/// share a name.
pub(super) fn name_of(path: &Path) -> String {
    // Elsewhere a `\` separates directories, and there are no such bytes.
    if let Some(text) = path.to_str() {
        return if cfg!(unix) && text.contains("\\x") {
            text.replace('\\', "\\\\")
        } else {
            text.to_string()
        };
    }
    path.as_os_str()
        .as_encoded_bytes()
        .utf8_chunks()
        .flat_map(|chunk| {
            let escaped = chunk.invalid().iter().map(|byte| format!("\\x{byte:02x}"));
            std::iter::once(chunk.valid().replace('\\', "\\\\")).chain(escaped)
        })
        .collect()
}

/// The top of the working tree around `dir` and the files in it. An error when
/// git knows nothing of `dir`, so that no change in it could be seen.
pub(super) fn listing(dir: &Path) -> Result<(PathBuf, Vec<PathBuf>)> {
    let top = PathBuf::from(git::line(dir, &["rev-parse", "--show-toplevel"])?);
    let own = PathBuf::from(git::line(dir, &["rev-parse", "--show-prefix"])?);
    let mut files = Vec::new();
    collect(&top, &top, 0, &mut files)?;
    // A repository around the project that ignores it (dotfiles, a workspace)
    // would show no change whatever happens here.
    if !files.iter().any(|file| file.starts_with(&own)) {
        bail!(
            "the repository at {} has no file of this directory: it is empty or ignored",
            top.display()
        );
    }
    Ok((top, files))
}

fn hex(hash: Sha256) -> String {
    short(&hash.finalize())
}

fn short(bytes: &[u8]) -> String {
    bytes.iter().take(20).map(|b| format!("{b:02x}")).collect()
}

/// Adds the files of the repository at `repo`, as paths relative to `top`.
fn collect(top: &Path, repo: &Path, depth: usize, files: &mut Vec<PathBuf>) -> Result<()> {
    if depth > MAX_DEPTH {
        bail!("repositories are nested too deeply at {}", repo.display());
    }
    let list = [
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ];
    let listing = git::checked(git::command(repo).args(list))?;
    for name in git::records(&listing) {
        let path = repo.join(git::path(name));
        let relative = path.strip_prefix(top).unwrap_or(&path).to_path_buf();
        if relative
            .components()
            .any(|part| part.as_os_str() == HANDOFF)
        {
            continue;
        }
        let is_dir = path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir());
        if !is_dir {
            files.push(relative);
        } else if path.join(".git").exists() {
            // A submodule or a repository somebody put here. Another worktree
            // of this repository is other work.
            if common_dir(&path)? != common_dir(repo)? {
                collect(top, &path, depth + 1, files)?;
            }
        } else {
            // The place of a submodule that is not checked out: what lies
            // there is unknown to git.
            walk(top, &path, files)?;
        }
    }
    Ok(())
}

/// Adds every file below `dir`.
fn walk(top: &Path, dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let entries =
        std::fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))?;
    for entry in entries {
        let path = entry?.path();
        if path.file_name().is_some_and(|name| name == HANDOFF) {
            continue;
        }
        if path.symlink_metadata()?.is_dir() {
            walk(top, &path, files)?;
        } else {
            files.push(path.strip_prefix(top).unwrap_or(&path).to_path_buf());
        }
    }
    Ok(())
}

fn common_dir(dir: &Path) -> Result<PathBuf> {
    let path = dir.join(git::line(dir, &["rev-parse", "--git-common-dir"])?);
    std::fs::canonicalize(&path).with_context(|| format!("cannot read {}", path.display()))
}

struct Seen {
    content: [u8; 32],
    stamp: String,
}

/// Reads `files`, several at a time; `None` for one that does not exist.
fn read_all(top: &Path, files: &[PathBuf]) -> Result<Vec<Option<Seen>>> {
    let readers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_READERS);
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(files.len()));
    std::thread::scope(|scope| {
        for _ in 0..readers {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(file) = files.get(index) else { break };
                let seen = read(&top.join(file));
                done.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((index, seen));
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, seen)| seen).collect()
}

fn read(path: &Path) -> Result<Option<Seen>> {
    let failed = || format!("cannot read {}", path.display());
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        // Also below something that is a file now.
        Err(e) if !path.exists() && e.kind() != std::io::ErrorKind::PermissionDenied => {
            return Ok(None)
        }
        Err(e) => return Err(e).with_context(failed),
    };
    let mut hash = Sha256::new();
    if metadata.is_symlink() {
        hash.update(b"link\0");
        let target = std::fs::read_link(path).with_context(failed)?;
        hash.update(target.to_string_lossy().as_bytes());
    } else if metadata.is_file() {
        hash.update(if is_executable(&metadata) {
            b"exec\0"
        } else {
            b"file\0"
        });
        let mut file = std::fs::File::open(path).with_context(failed)?;
        std::io::copy(&mut file, &mut hash).with_context(failed)?;
    } else {
        hash.update(b"other");
    }
    Ok(Some(Seen {
        content: hash.finalize().into(),
        stamp: stamp(&metadata),
    }))
}

#[cfg(unix)]
fn is_executable(metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_metadata: &Metadata) -> bool {
    false
}

#[cfg(unix)]
fn stamp(metadata: &Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!(
        "{}.{} {}.{} {} {}",
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
        metadata.ino(),
        metadata.len()
    )
}

#[cfg(not(unix))]
fn stamp(metadata: &Metadata) -> String {
    format!("{:?} {}", metadata.modified().ok(), metadata.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Repo(tempfile::TempDir);

    impl Repo {
        fn new() -> Self {
            let repo = Self(tempfile::tempdir().unwrap());
            repo.git(&["init", "-q", "."]);
            repo.write("src/a.rs", "a\n");
            repo.write(".gitignore", "/target/\n");
            repo.commit();
            repo
        }

        fn dir(&self) -> &Path {
            self.0.path()
        }

        fn write(&self, name: &str, text: &str) {
            let path = self.dir().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn git(&self, args: &[&str]) {
            run_git(self.dir(), args);
        }

        fn commit(&self) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "--allow-empty", "-m", "x"]);
        }

        fn id(&self) -> String {
            snapshot(self.dir()).unwrap().content
        }
    }

    fn run_git(dir: &Path, args: &[&str]) {
        let output = git::command(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "protocol.file.allow=always"])
            // Or a commit leaves maintenance running, which writes to `.git` later.
            .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    // FR-V0540-012 AC3
    #[test]
    fn content_counts_and_a_commit_does_not() {
        let repo = Repo::new();
        let clean = repo.id();
        assert_eq!(clean, repo.id());

        repo.write("src/a.rs", "b\n");
        repo.write("new.rs", "n\n");
        let edited = repo.id();
        assert_ne!(clean, edited);
        repo.git(&["add", "src/a.rs"]);
        assert_eq!(edited, repo.id(), "staging changes nothing");
        repo.commit();
        assert_eq!(edited, repo.id(), "committing changes nothing");

        std::fs::remove_file(repo.dir().join("new.rs")).unwrap();
        let removed = repo.id();
        assert_ne!(edited, removed);
        repo.write("src/a.rs", "a\n");
        assert_eq!(clean, repo.id(), "the same content again");
    }

    #[test]
    fn ignored_files_and_handoff_do_not_count() {
        let repo = Repo::new();
        repo.write(".handoff/config.toml", "a\n");
        repo.write("sub/.handoff/tasks/t1.json", "a\n");
        repo.commit();
        let before = repo.id();
        repo.write("target/x", "x\n");
        repo.write(".handoff/config.toml", "b\n");
        repo.write(".handoff/new", "b\n");
        repo.write("sub/.handoff/tasks/t1.json", "b\n");
        assert_eq!(before, repo.id());
        repo.commit();
        assert_eq!(before, repo.id(), "a commit of .handoff changes nothing");
        repo.write(".gitignore", "/target/\n.handoff/\n");
        let ignoring = repo.id();
        repo.write(".handoff/new", "c\n");
        assert_eq!(ignoring, repo.id());
        repo.write("handoff/x", "c\n");
        assert_ne!(ignoring, repo.id());
    }

    #[test]
    fn a_handoff_with_a_repository_of_its_own_does_not_count() {
        let repo = Repo::new();
        let before = repo.id();
        repo.write(".handoff/config.toml", "a\n");
        run_git(&repo.dir().join(".handoff"), &["init", "-q", "."]);
        assert_eq!(before, repo.id());
    }

    #[test]
    fn a_file_that_is_written_and_put_back_shows_in_the_writes_only() {
        let repo = Repo::new();
        let before = snapshot(repo.dir()).unwrap();
        assert_eq!(before, snapshot(repo.dir()).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(20));
        repo.write("src/a.rs", "z\n");
        repo.write("src/a.rs", "a\n");
        let after = snapshot(repo.dir()).unwrap();
        assert_eq!(before.content, after.content);
        assert_ne!(before.writes, after.writes);
    }

    #[test]
    fn what_git_takes_for_the_same_is_told_apart() {
        let repo = Repo::new();
        repo.write(".gitattributes", "* text=auto\n");
        repo.commit();
        let before = repo.id();
        repo.write("src/a.rs", "a\r\n");
        assert_ne!(before, repo.id(), "line endings");
    }

    #[cfg(unix)]
    #[test]
    fn the_execute_bit_and_the_target_of_a_link_count() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let repo = Repo::new();
        repo.git(&["config", "core.fileMode", "false"]);
        let before = repo.id();
        let file = repo.dir().join("src/a.rs");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_ne!(before, repo.id());

        let link = repo.dir().join("link");
        symlink("src/a.rs", &link).unwrap();
        let first = repo.id();
        std::fs::remove_file(&link).unwrap();
        symlink("nowhere", &link).unwrap();
        assert_ne!(first, repo.id());
    }

    #[test]
    fn a_directory_the_repository_around_it_ignores_is_unknown() {
        let repo = Repo::new();
        repo.write(".gitignore", "*\n");
        repo.write("inner/a", "a");
        let inner = repo.dir().join("inner");
        assert!(snapshot(&inner).is_err());
        assert!(snapshot(repo.dir()).is_ok());
        for by_file in ["*\n!*/\n!.bashrc\n", "inner/*\n"] {
            repo.write(".gitignore", by_file);
            assert!(snapshot(&inner).is_err(), "{by_file}");
        }
    }

    #[test]
    fn a_part_of_a_repository_stands_for_the_whole() {
        let repo = Repo::new();
        let part = repo.dir().join("src");
        let before = snapshot(&part).unwrap();
        repo.write("other.rs", "x");
        assert_ne!(before.content, snapshot(&part).unwrap().content);
    }

    #[test]
    fn files_outside_a_sparse_checkout_count_when_they_are_there() {
        let repo = Repo::new();
        repo.write("out/f", "f\n");
        repo.commit();
        repo.git(&["sparse-checkout", "set", "src"]);
        assert!(!repo.dir().join("out/f").exists());
        let before = repo.id();
        repo.write("out/f", "changed\n");
        let there = repo.id();
        assert_ne!(before, there);
        repo.write("out/f", "again\n");
        assert_ne!(there, repo.id());
    }

    #[test]
    fn files_in_the_place_of_an_empty_submodule_count() {
        let repo = Repo::new();
        let commit = git::line(repo.dir(), &["rev-parse", "HEAD"]).unwrap();
        let entry = format!("160000,{commit},lib");
        repo.git(&["update-index", "--add", "--cacheinfo", &entry]);
        repo.write("lib/deep/f", "f\n");
        let before = repo.id();
        repo.write("lib/deep/f", "g\n");
        assert_ne!(before, repo.id());
    }

    #[test]
    fn changes_git_was_told_to_overlook_are_seen() {
        for flag in ["--assume-unchanged", "--skip-worktree"] {
            let repo = Repo::new();
            let before = repo.id();
            repo.git(&["update-index", flag, "src/a.rs"]);
            assert_eq!(before, repo.id(), "{flag}");
            repo.write("src/a.rs", "hidden\n");
            assert_ne!(before, repo.id(), "{flag}");
        }
    }

    #[test]
    fn the_repository_is_only_read() {
        let repo = Repo::new();
        repo.write("new.rs", "n\n");
        let files = |dir: &Path| {
            let mut found = Vec::new();
            let mut open = vec![dir.to_path_buf()];
            while let Some(dir) = open.pop() {
                for entry in std::fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        open.push(path);
                    } else {
                        found.push((path.clone(), std::fs::read(path).unwrap()));
                    }
                }
            }
            found.sort();
            found
        };
        let before = files(repo.dir());
        repo.id();
        assert!(
            before == files(repo.dir()),
            "a file of the repository changed"
        );
    }

    #[test]
    fn the_content_of_a_submodule_counts_and_its_commits_do_not() {
        let library = Repo::new();
        let repo = Repo::new();
        let url = library.dir().to_str().unwrap().to_string();
        repo.git(&["submodule", "add", "-q", &url, "lib"]);
        repo.commit();
        let before = repo.id();
        repo.write("lib/src/a.rs", "changed\n");
        let edited = repo.id();
        assert_ne!(before, edited);
        run_git(&repo.dir().join("lib"), &["commit", "-qam", "x"]);
        assert_eq!(edited, repo.id());
    }

    #[test]
    fn another_worktree_inside_the_tree_does_not_count() {
        let repo = Repo::new();
        let before = repo.id();
        repo.git(&["worktree", "add", "-q", "wt/one", "-b", "one"]);
        assert_eq!(before, repo.id());
        repo.write("wt/one/src/a.rs", "other\n");
        assert_eq!(before, repo.id());
        assert_ne!(
            before,
            snapshot(&repo.dir().join("wt/one")).unwrap().content
        );
    }

    #[test]
    fn a_repository_without_a_commit_and_a_directory_without_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        assert!(snapshot(dir.path()).is_err());
        run_git(dir.path(), &["init", "-q", "."]);
        assert!(snapshot(dir.path()).is_err(), "nothing to tell apart");
        std::fs::write(dir.path().join("a"), "a").unwrap();
        let empty = snapshot(dir.path()).unwrap().content;
        std::fs::write(dir.path().join("a"), "b").unwrap();
        assert_ne!(empty, snapshot(dir.path()).unwrap().content);
    }
}
