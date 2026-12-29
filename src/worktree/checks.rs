//! The checks that run before a merge changes anything, in the order in which
//! they are reported.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result};

use super::{default_branch, git, Reason, Refusal, Request, Verdict, Worktree};

/// The files of git's own directory that say an operation is not finished.
const UNFINISHED: &[(&str, &str)] = &[
    ("MERGE_HEAD", "a merge"),
    ("CHERRY_PICK_HEAD", "a cherry-pick"),
    ("REVERT_HEAD", "a revert"),
    ("rebase-merge", "a rebase"),
    ("rebase-apply", "a rebase or `git am`"),
    ("sequencer", "a cherry-pick or revert sequence"),
    ("BISECT_LOG", "a bisect"),
];

/// Makes the names of the temporary directories of one process unique.
static SCRATCH_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// What the merge would write, computed without touching the working tree.
struct Plan {
    /// Paths the merge creates, changes or replaces.
    written: BTreeSet<PathBuf>,
    /// Paths the merge removes.
    removed: BTreeSet<PathBuf>,
    conflicts: Vec<PathBuf>,
    /// The tree the merge gives.
    tree: String,
}

pub(super) struct Context<'a> {
    pub primary: &'a Path,
    pub worktrees: &'a [Worktree],
    pub request: &'a Request,
    pub branch_ref: &'a str,
    pub into_ref: &'a str,
}

impl Context<'_> {
    pub(super) fn verdict(&self) -> Result<Verdict> {
        let into = &self.request.into;
        if !self.request.allow_default_branch {
            if let Some(why) = default_branch::reason(self.primary, into)? {
                return Ok(Verdict::Refused(Refusal::new(
                    Reason::DefaultBranch,
                    format!(
                        "{why}. A merge into it needs the user's approval for that merge; only then \
                         pass allow_default_branch"
                    ),
                )));
            }
        }
        if let Some(refusal) = self.not_checked_out()? {
            return Ok(Verdict::Refused(refusal));
        }
        if let Some(refusal) = self.in_progress()? {
            return Ok(Verdict::Refused(refusal));
        }
        if let Some(refusal) = self.branch_uncommitted()? {
            return Ok(Verdict::Refused(refusal));
        }
        if let Some(commit) = &self.request.commit {
            if !super::holds(self.primary, commit, self.branch_ref)? {
                return Ok(Verdict::Refused(Refusal::new(
                    Reason::CommitMissing,
                    format!(
                        "{} does not hold the commit {commit}; nothing was changed. Name the \
                         branch the work was committed on",
                        self.request.branch
                    ),
                )));
            }
        }
        let ancestor = ["merge-base", "--is-ancestor", self.branch_ref, "HEAD"];
        if git::optional(self.primary, &ancestor)?.is_some() {
            return Ok(Verdict::AlreadyMerged);
        }
        let plan = match self.plan()? {
            Ok(plan) => plan,
            Err(refusal) => return Ok(Verdict::Refused(refusal)),
        };
        if let Some(refusal) = self.uncommitted(&plan)? {
            return Ok(Verdict::Refused(refusal));
        }
        if let Some(refusal) = self.untracked_in_the_way(&plan)? {
            return Ok(Verdict::Refused(refusal));
        }
        if !plan.conflicts.is_empty() {
            return Ok(Verdict::Refused(
                Refusal::new(
                    Reason::Conflict,
                    format!(
                        "{} conflicts with {into}; nothing was changed. Its developer takes {into} \
                         into the branch, resolves the files and commits",
                        self.request.branch
                    ),
                )
                .with_files(plan.conflicts),
            ));
        }
        Ok(Verdict::Ready { tree: plan.tree })
    }

    fn not_checked_out(&self) -> Result<Option<Refusal>> {
        let head = git::optional(self.primary, &["symbolic-ref", "-q", "HEAD"])?;
        if head.as_deref() == Some(self.into_ref) {
            return Ok(None);
        }
        let on = head.map_or_else(
            || "a detached HEAD".to_string(),
            |name| name.trim_start_matches("refs/heads/").to_string(),
        );
        Ok(Some(Refusal::new(
            Reason::NotCheckedOut,
            format!(
                "the primary worktree {} is on {on}, not on {}",
                self.primary.display(),
                self.request.into
            ),
        )))
    }

    /// The worktrees other than the primary one that hold the branch.
    fn holders(&self) -> impl Iterator<Item = &Worktree> {
        self.worktrees
            .iter()
            .skip(1)
            .filter(|w| w.branch.as_deref() == Some(self.branch_ref) && w.path.is_dir())
    }

    /// An operation somebody has not finished is theirs: nothing is done beside
    /// it.
    fn in_progress(&self) -> Result<Option<Refusal>> {
        let unfinished = |what: &str, place: &Path| {
            Some(Refusal::new(
                Reason::InProgress,
                format!(
                    "{what} is unfinished in {}; finish or abort it first",
                    place.display()
                ),
            ))
        };
        let places = std::iter::once(self.primary).chain(self.holders().map(|w| w.path.as_path()));
        for place in places {
            let state = PathBuf::from(git::line(place, &["rev-parse", "--absolute-git-dir"])?);
            if let Some((_, what)) = UNFINISHED
                .iter()
                .find(|(file, _)| state.join(file).exists())
            {
                return Ok(unfinished(what, place));
            }
        }
        // While a branch is rebased no worktree holds it, so the rebases of all
        // worktrees are asked for the branch they will move.
        let common = git::line(self.primary, &["rev-parse", "--git-common-dir"])?;
        let common = self.primary.join(common);
        let mut states = vec![common.clone()];
        let linked = common.join("worktrees");
        if linked.is_dir() {
            for entry in std::fs::read_dir(&linked)
                .with_context(|| format!("cannot read {}", linked.display()))?
            {
                states.push(entry?.path());
            }
        }
        for state in states {
            for directory in ["rebase-merge", "rebase-apply"] {
                let name = state.join(directory).join("head-name");
                if !name.is_file() {
                    continue;
                }
                let name = std::fs::read_to_string(&name)
                    .with_context(|| format!("cannot read {}", name.display()))?;
                if [self.branch_ref, self.into_ref].contains(&name.trim()) {
                    return Ok(unfinished("a rebase", &state));
                }
            }
        }
        Ok(None)
    }

    /// What the worktree of the branch has not committed would be missing from
    /// the merge.
    fn branch_uncommitted(&self) -> Result<Option<Refusal>> {
        for holder in self.holders() {
            let listing = git::run(
                &holder.path,
                [
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--no-renames",
                    "--untracked-files=all",
                    "--",
                    ".",
                    // In a linked worktree this is the link to the shared state.
                    ":(exclude).handoff",
                ],
            )?;
            let mut files: BTreeSet<PathBuf> = git::records(&listing)
                .filter_map(|record| record.get(3..))
                .map(git::path)
                .collect();
            files.extend(hidden_changes(&holder.path)?);
            if !files.is_empty() {
                return Ok(Some(
                    Refusal::new(
                        Reason::BranchUncommitted,
                        format!(
                            "the worktree {} of {} has uncommitted work; commit what belongs to \
                             the branch first",
                            holder.path.display(),
                            self.request.branch
                        ),
                    )
                    .with_files(files),
                ));
            }
        }
        Ok(None)
    }

    /// The result of the merge, renamed directories included, or the refusal
    /// when git cannot say what it would write.
    fn plan(&self) -> Result<Result<Plan, Refusal>> {
        let mut command = git::command(self.primary);
        command.args([
            "merge-tree",
            "--write-tree",
            "--name-only",
            "-z",
            "HEAD",
            self.branch_ref,
        ]);
        let output = command.output().context("cannot run git")?;
        // A clean result ends with 0 and a conflicting one with 1; both name a
        // tree first, followed by the conflicting files.
        let mut records = output.stdout.split(|b| *b == 0);
        let tree = records
            .next()
            .map(|tree| String::from_utf8_lossy(tree).trim().to_string())
            .unwrap_or_default();
        let answered = matches!(output.status.code(), Some(0 | 1));
        let object = format!("{tree}^{{tree}}");
        if !answered || tree.is_empty() || !exists(self.primary, &object)? {
            return Ok(Err(Refusal::new(
                Reason::CannotCompute,
                format!(
                    "the result of merging {} cannot be computed beforehand (git 2.38 or later is \
                     needed, and the two branches need a common commit); nothing was changed: {}",
                    self.request.branch,
                    git::said(&output)
                ),
            )));
        }
        let conflicts = if output.status.code() == Some(1) {
            records
                .take_while(|record| !record.is_empty())
                .map(git::path)
                .collect()
        } else {
            Vec::new()
        };

        let changes = git::run(
            self.primary,
            [
                "diff-tree",
                "-r",
                "-z",
                "--no-renames",
                "--name-status",
                "HEAD",
                &tree,
            ],
        )?;
        let mut plan = Plan {
            written: BTreeSet::new(),
            removed: BTreeSet::new(),
            conflicts,
            tree,
        };
        let mut fields = git::records(&changes);
        while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
            if status == b"D" {
                plan.removed.insert(git::path(path));
            } else {
                plan.written.insert(git::path(path));
            }
        }
        Ok(Ok(plan))
    }

    /// Staged changes would go into the merge commit; a change of a file the
    /// merge writes or removes would be lost.
    fn uncommitted(&self, plan: &Plan) -> Result<Option<Refusal>> {
        let touched = |path: &PathBuf| plan.written.contains(path) || plan.removed.contains(path);
        let listing = git::run(
            self.primary,
            [
                "status",
                "--porcelain=v1",
                "-z",
                "--no-renames",
                "--untracked-files=no",
            ],
        )?;
        let mut files = BTreeSet::new();
        for record in git::records(&listing) {
            let (Some(&index), Some(&worktree), Some(path)) =
                (record.first(), record.get(1), record.get(3..))
            else {
                continue;
            };
            let path = git::path(path);
            // `A` in the second column is a file added with intent, which git
            // cannot merge beside.
            if index != b' ' || worktree == b'A' || (worktree != b' ' && touched(&path)) {
                files.insert(path);
            }
        }
        files.extend(hidden_changes(self.primary)?.into_iter().filter(touched));
        if files.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            Refusal::new(
                Reason::Uncommitted,
                "the primary worktree has staged changes, or uncommitted changes of files the merge \
                 writes (also behind skip-worktree or assume-unchanged); nothing was changed",
            )
            .with_files(files),
        ))
    }

    /// The submodules with files that the merge replaces with a file, alone or
    /// with a directory above them. Git deletes all they hold, and what is
    /// ignored, untracked or not pushed in there shows in no listing of this
    /// repository.
    fn replaced_submodules(&self, plan: &Plan) -> Result<Vec<PathBuf>> {
        let here = submodules(&git::run(self.primary, ["ls-files", "--stage", "-z"])?);
        if here.is_empty() {
            return Ok(Vec::new());
        }
        let after = submodules(&git::run(
            self.primary,
            ["ls-tree", "-r", "-z", "--full-tree", &plan.tree],
        )?);
        let mut replaced = Vec::new();
        for submodule in here.difference(&after) {
            if !plan.written.iter().any(|path| submodule.starts_with(path)) {
                continue;
            }
            let holds_files = std::fs::read_dir(self.primary.join(submodule))
                .is_ok_and(|mut entries| entries.next().is_some());
            if holds_files {
                replaced.push(submodule.clone());
            }
        }
        Ok(replaced)
    }

    /// Git overwrites ignored files, and removes them with a directory that
    /// turns into a file, without a word.
    fn untracked_in_the_way(&self, plan: &Plan) -> Result<Option<Refusal>> {
        let listing = git::run(self.primary, ["ls-files", "-z"])?;
        let tracked: HashSet<PathBuf> = git::records(&listing).map(git::path).collect();
        let mut files = BTreeSet::new();
        let mut same_name = BTreeSet::new();
        for path in &plan.written {
            let mut prefix = PathBuf::new();
            for part in path.components() {
                prefix.push(part);
                let Ok(there) = std::fs::symlink_metadata(self.primary.join(&prefix)) else {
                    break;
                };
                if there.is_dir() {
                    continue;
                }
                // Nothing lies behind a file or a link.
                if !tracked.contains(&prefix) {
                    let spelled = name_on_disk(self.primary, &prefix)?;
                    if spelled.is_none_or(|name| name != prefix && tracked.contains(&name)) {
                        same_name.insert(prefix.clone());
                    } else {
                        files.insert(prefix.clone());
                    }
                }
                break;
            }
            let there = std::fs::symlink_metadata(self.primary.join(path));
            if there.is_ok_and(|there| there.is_dir()) {
                let mut command = git::command(self.primary);
                command
                    .args(["--literal-pathspecs", "ls-files", "-z", "--others", "--"])
                    .arg(path);
                let others = git::checked(&mut command)?;
                files.extend(git::records(&others).map(git::path));
            }
        }
        files.extend(self.replaced_submodules(plan)?);
        if files.is_empty() {
            if same_name.is_empty() {
                return Ok(None);
            }
            return Ok(Some(
                Refusal::new(
                    Reason::SameNameOnDisk,
                    "the merge writes files whose names this disk does not tell apart from names \
                     that are already there (they differ only in upper and lower case, or in the \
                     Unicode form); git can lose such a file, so nothing was changed. Rename in \
                     two steps: to a different name, merged first, then to the wanted one",
                )
                .with_files(same_name),
            ));
        }
        Ok(Some(
            Refusal::new(
                Reason::UntrackedInTheWay,
                "the merge would overwrite or delete files that git does not track; nothing was \
                 changed. They are the user's: show them and ask, never move or delete them",
            )
            .with_files(files),
        ))
    }
}

/// The path the disk has for `path`, which exists below `root`: `path` itself,
/// or one that differs in upper and lower case. `None` when it is there under a
/// name that differs in another way, such as the Unicode form.
fn name_on_disk(root: &Path, path: &Path) -> Result<Option<PathBuf>> {
    let mut spelled = PathBuf::new();
    for part in path.components() {
        let directory = root.join(&spelled);
        let mut found = None;
        for entry in std::fs::read_dir(&directory)
            .with_context(|| format!("cannot read {}", directory.display()))?
        {
            let name = entry?.file_name();
            if name == part.as_os_str() {
                found = Some(name);
                break;
            }
            let lower = |name: &std::ffi::OsStr| name.to_string_lossy().to_lowercase();
            if lower(&name) == lower(part.as_os_str()) {
                found = Some(name);
            }
        }
        let Some(name) = found else {
            return Ok(None);
        };
        spelled.push(name);
    }
    Ok(Some(spelled))
}

/// The submodules a `ls-files --stage` or `ls-tree` listing names.
fn submodules(listing: &[u8]) -> BTreeSet<PathBuf> {
    git::records(listing)
        .filter(|record| record.starts_with(b"160000 "))
        .filter_map(|record| {
            let tab = record.iter().position(|b| *b == b'\t')?;
            Some(git::path(&record[tab + 1..]))
        })
        .collect()
}

/// Whether git knows the object.
fn exists(dir: &Path, object: &str) -> Result<bool> {
    let output = git::output(dir, ["cat-file", "-e", object])?;
    Ok(output.status.success())
}

/// A temporary directory that goes with the value.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "handoff-worktree-{}-{}",
            std::process::id(),
            SCRATCH_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).with_context(|| format!("cannot create {}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!("handoff-mcp: could not remove {}: {e}", self.0.display());
        }
    }
}

/// The files of the worktree `dir` whose changes `skip-worktree` or
/// `assume-unchanged` hide from `git status` and from git's own checks. The
/// marked files are compared again in a copy of the index without the marks, so
/// the marks of the user stay.
pub(super) fn hidden_changes(dir: &Path) -> Result<Vec<PathBuf>> {
    let listing = git::run(dir, ["ls-files", "-v", "-z"])?;
    // A lowercase tag marks `assume-unchanged`, `S` marks `skip-worktree`.
    let marked: Vec<PathBuf> = git::records(&listing)
        .filter(|record| {
            record
                .first()
                .is_some_and(|tag| tag.is_ascii_lowercase() || *tag == b'S')
        })
        .filter_map(|record| record.get(2..))
        .map(git::path)
        .collect();
    if marked.is_empty() {
        return Ok(Vec::new());
    }

    let index = dir.join(git::line(dir, &["rev-parse", "--git-path", "index"])?);
    let scratch = Scratch::new()?;
    let copy = scratch.0.join("index");
    std::fs::copy(&index, &copy).with_context(|| format!("cannot copy {}", index.display()))?;
    // Git compares the content of a file that is not older than the index, so
    // the copy keeps the time of the index.
    let modified = std::fs::metadata(&index)?.modified()?;
    std::fs::File::options()
        .write(true)
        .open(&copy)?
        .set_modified(modified)?;

    let unmarked = || {
        let mut command = git::command(dir);
        command.env("GIT_INDEX_FILE", &copy);
        command
    };
    let paths = git::z_list(&marked);
    for flag in ["--no-assume-unchanged", "--no-skip-worktree"] {
        let mut command = unmarked();
        command.args(["update-index", flag, "-z", "--stdin"]);
        git::feed(&mut command, &paths)?;
    }
    // A marked file that is not there, as in a sparse checkout, has nothing to
    // lose.
    let mut command = unmarked();
    command.args([
        "diff",
        "--name-only",
        "-z",
        "--no-renames",
        "--diff-filter=d",
    ]);
    let changed = git::checked(&mut command)?;
    Ok(git::records(&changed).map(git::path).collect())
}
