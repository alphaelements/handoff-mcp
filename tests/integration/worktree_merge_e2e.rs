//! E2E of `handoff_worktree_merge` / `handoff-mcp worktree merge`
//! (FR-RMAP-021, SPEC-RMAP-017): the real binary and real git repositories,
//! with branches in worktrees under `.claude/worktrees/` as Claude Code makes
//! them.
//!
//! Unix only: the fixtures use symbolic links, hooks and a `git` shim.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use crate::support::onboarding_e2e::Sandbox;

/// The branch of the primary worktree below: not a default branch.
const BASE: &str = "develop";
/// The branch and worktree names Claude Code gives `isolation: worktree`.
const AGENT: &str = "worktree-agent-a1";
const OTHER: &str = "worktree-agent-b2";

const SECRET: &str = "the user's secret\n";
/// A name that a shell or a git pathspec could take apart.
const ODD: &str = "local set[1] é.conf";

fn isolated(command: &mut Command) -> &mut Command {
    command
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .stdin(Stdio::null())
}

fn run_git(dir: &Path, args: &[&str]) -> std::process::Output {
    isolated(Command::new("git").args(args).current_dir(dir))
        .output()
        .expect("git")
}

/// Runs `git` in `dir` and returns what it printed.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = run_git(dir, args);
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string()
}

fn write_in(dir: &Path, file: &str, content: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    std::fs::write(path, content).expect("write");
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Writes `file` in `dir` and commits it.
fn commit(dir: &Path, file: &str, content: &str) {
    write_in(dir, file, content);
    git(dir, &["add", "--force", "--", file]);
    git(dir, &["commit", "--quiet", "-m", file]);
}

/// The answer of one `worktree merge` call.
struct Answer {
    code: i32,
    body: Value,
}

impl Answer {
    fn status(&self) -> &str {
        self.body["status"].as_str().unwrap_or("")
    }

    fn reason(&self) -> &str {
        self.body["reason"].as_str().unwrap_or("")
    }

    fn files(&self) -> Vec<&str> {
        self.body["files"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// The error of a call that could not be answered.
    fn error(&self) -> &str {
        self.body["error"].as_str().unwrap_or("")
    }

    fn assert_refused(&self, reason: &str) {
        assert_eq!(self.status(), "refused", "{}", self.body);
        assert_eq!(self.reason(), reason, "{}", self.body);
        assert_eq!(self.code, 1, "a refusal exits 1: {}", self.body);
        assert_eq!(self.body["before"], self.body["after"], "{}", self.body);
        assert!(
            !self.body["message"].as_str().unwrap_or("").is_empty(),
            "{}",
            self.body
        );
    }

    fn assert_merged(&self) {
        assert_eq!(self.status(), "merged", "{}", self.body);
        assert_eq!(self.code, 0, "{}", self.body);
    }
}

/// A repository on [`BASE`] with a handoff project.
struct Repo {
    sandbox: Sandbox,
}

impl Repo {
    fn new() -> Self {
        let sandbox = Sandbox::initialized("");
        let dir = sandbox.project.clone();
        git(&dir, &["init", "--quiet", "--initial-branch=main"]);
        sandbox.write(
            ".gitignore",
            "/.handoff\nsecret.env\n.claude/\nnode_modules/\ntarget/\n",
        );
        sandbox.write("app.txt", "one\n");
        git(&dir, &["add", ".gitignore", "app.txt"]);
        git(&dir, &["commit", "--quiet", "-m", "start"]);
        git(&dir, &["switch", "--quiet", "-c", BASE]);
        Self { sandbox }
    }

    fn dir(&self) -> &Path {
        &self.sandbox.project
    }

    fn head(&self, revision: &str) -> String {
        git(self.dir(), &["rev-parse", revision])
    }

    /// Uncommitted work of the primary worktree.
    fn uncommitted(&self) -> String {
        git(self.dir(), &["status", "--porcelain"])
    }

    /// The worktree of `branch`, made from [`BASE`] where Claude Code puts it.
    fn worktree(&self, branch: &str) -> PathBuf {
        let name = branch.strip_prefix("worktree-").unwrap_or(branch);
        let path = self.dir().join(".claude/worktrees").join(name);
        let text = path.to_string_lossy().into_owned();
        git(
            self.dir(),
            &["worktree", "add", "--quiet", &text, "-b", branch, BASE],
        );
        path
    }

    /// A worktree of `branch` with one commit that adds `file`.
    fn branch_with(&self, branch: &str, file: &str, content: &str) -> PathBuf {
        let worktree = self.worktree(branch);
        commit(&worktree, file, content);
        worktree
    }

    fn ignore(&self, rules: &str) {
        write_in(self.dir(), ".git/info/exclude", rules);
    }

    fn command(&self) -> Command {
        let mut command = self.sandbox.command();
        isolated(&mut command);
        command
    }

    fn answer(command: &mut Command) -> Answer {
        let output = Sandbox::output(command);
        let body = serde_json::from_str(&output.stdout).unwrap_or_else(|e| {
            panic!("not JSON ({e}): {}\n{}", output.stdout, output.stderr);
        });
        Answer {
            code: output.code,
            body,
        }
    }

    /// `handoff-mcp worktree merge --branch <branch> --into <into>` and `more`.
    fn merge_into(&self, branch: &str, into: &str, more: &[&str]) -> Answer {
        let mut command = self.command();
        command
            .args(["worktree", "merge", "--branch", branch, "--into", into])
            .args(more);
        Self::answer(&mut command)
    }

    fn merge(&self, branch: &str) -> Answer {
        self.merge_into(branch, BASE, &[])
    }

    /// [`Repo::merge`] with the `git` of `shim` found before the real one.
    fn merge_with_git(&self, branch: &str, shim: &Path) -> Answer {
        let mut command = self.command();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::iter::once(shim.to_path_buf()).chain(std::env::split_paths(&path));
        command.env("PATH", std::env::join_paths(dirs).expect("PATH"));
        command.args(["worktree", "merge", "--branch", branch, "--into", BASE]);
        Self::answer(&mut command)
    }

    /// A directory with a `git` that answers the subcommand `broken` with
    /// `script` and hands everything else to the real one.
    fn git_that(&self, broken: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let found = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .expect("sh");
        let real = String::from_utf8_lossy(&found.stdout).trim().to_string();
        let dir = self.sandbox.root.path().join(format!("shim-{broken}"));
        std::fs::create_dir_all(&dir).expect("dir");
        let shim = dir.join("git");
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = {broken} ]; then {script}; fi\ndone\n\
                 exec '{real}' \"$@\"\n"
            ),
        )
        .expect("write");
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        dir
    }

    fn hook(&self, name: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;

        let path = self.dir().join(".git/hooks").join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
}

// ---------------------------------------------------------------- the merge

/// AC6: the branches of two developers end up on one branch of the primary
/// worktree, each with a merge commit of its own, and their worktrees and
/// branches are gone.
#[test]
fn two_branches_are_merged_into_the_primary_worktree_and_cleaned_up() {
    let repo = Repo::new();
    let first = repo.branch_with(AGENT, "feature.txt", "feature\n");
    let second = repo.branch_with(OTHER, "fix.txt", "fix\n");
    let start = repo.head(BASE);

    let merged = repo.merge(AGENT);
    merged.assert_merged();
    assert_eq!(merged.body["before"], start.as_str(), "{}", merged.body);
    assert_eq!(merged.body["after"], repo.head(BASE).as_str());
    assert_eq!(merged.body["branch"], AGENT);
    assert_eq!(merged.body["into"], BASE);
    // Also where git could fast-forward.
    let parents = git(repo.dir(), &["rev-list", "--parents", "-1", "HEAD"]);
    assert_eq!(parents.split(' ').count(), 3, "{parents}");
    let cleanup = &merged.body["cleanup"];
    assert_eq!(cleanup["removed"], true, "{}", merged.body);
    assert_eq!(cleanup["branch_deleted"], true, "{}", merged.body);
    assert!(!first.exists());

    let merged = repo.merge(OTHER);
    merged.assert_merged();
    assert!(!second.exists());
    assert_eq!(read(&repo.dir().join("feature.txt")), "feature\n");
    assert_eq!(read(&repo.dir().join("fix.txt")), "fix\n");
    assert_eq!(git(repo.dir(), &["branch", "--list", "worktree-*"]), "");
    assert_eq!(git(repo.dir(), &["branch", "--show-current"]), BASE);
    assert_eq!(repo.uncommitted(), "");
}

/// The MCP tool is the same handler: it is listed and answers the same shape.
#[test]
fn the_mcp_tool_merges_and_refuses_like_the_command_line() {
    let repo = Repo::new();
    repo.branch_with(AGENT, "secret.env", "from the branch\n");
    repo.branch_with(OTHER, "fix.txt", "fix\n");
    repo.sandbox.write("secret.env", SECRET);
    let mut server = crate::support::onboarding_e2e::Server::start(repo.command(), repo.dir());

    let definition = server.tool_definition("handoff_worktree_merge");
    let required = definition["inputSchema"]["required"].clone();
    assert_eq!(required, json!(["branch", "into"]), "{definition}");

    let refused = server.call(
        "handoff_worktree_merge",
        json!({ "branch": AGENT, "into": BASE }),
    );
    assert_eq!(refused["status"], "refused", "{refused}");
    assert_eq!(refused["reason"], "untracked_in_the_way", "{refused}");
    assert_eq!(refused["files"], json!(["secret.env"]), "{refused}");
    assert_eq!(read(&repo.dir().join("secret.env")), SECRET);

    let merged = server.call(
        "handoff_worktree_merge",
        json!({ "branch": OTHER, "into": BASE }),
    );
    assert_eq!(merged["status"], "merged", "{merged}");

    // A misspelled argument is not silently dropped: `dryrun` would merge.
    let error = server.err(
        "handoff_worktree_merge",
        json!({ "branch": OTHER, "into": BASE, "dryrun": true }),
    );
    assert!(error.contains("dryrun"), "{error}");
}

#[test]
fn a_branch_that_is_already_merged_succeeds_without_a_commit_and_is_cleaned_up() {
    let repo = Repo::new();
    let worktree = repo.worktree(AGENT);
    let start = repo.head(BASE);

    let answer = repo.merge(AGENT);
    assert_eq!(answer.status(), "already_merged", "{}", answer.body);
    assert_eq!(answer.code, 0);
    assert_eq!(repo.head(BASE), start);
    assert_eq!(answer.body["cleanup"]["removed"], true, "{}", answer.body);
    assert!(!worktree.exists());
}

#[test]
fn a_dry_run_checks_and_changes_nothing() {
    let repo = Repo::new();
    let worktree = repo.branch_with(AGENT, "secret.env", "from the branch\n");
    let start = repo.head(BASE);

    let answer = repo.merge_into(AGENT, BASE, &["--dry-run"]);
    assert_eq!(answer.status(), "would_merge", "{}", answer.body);
    assert_eq!(answer.body["dry_run"], true);
    assert_eq!(answer.body["before"], answer.body["after"]);
    assert!(answer.body["cleanup"].is_null(), "{}", answer.body);
    assert_eq!(repo.head(BASE), start);
    assert!(worktree.exists());

    repo.sandbox.write("secret.env", SECRET);
    let answer = repo.merge_into(AGENT, BASE, &["--dry-run"]);
    answer.assert_refused("untracked_in_the_way");
    assert_eq!(answer.body["dry_run"], true);
}

#[test]
fn a_branch_without_a_worktree_is_merged_and_kept() {
    let repo = Repo::new();
    git(repo.dir(), &["switch", "--quiet", "-c", "topic"]);
    commit(repo.dir(), "topic.txt", "topic\n");
    git(repo.dir(), &["switch", "--quiet", BASE]);

    let merged = repo.merge("topic");
    merged.assert_merged();
    assert_eq!(merged.body["cleanup"]["removed"], false, "{}", merged.body);
    assert_eq!(merged.body["cleanup"]["branch_deleted"], false);
    repo.head("refs/heads/topic");
}

#[test]
fn names_that_are_not_local_branches_are_refused_as_input() {
    let repo = Repo::new();
    repo.worktree(AGENT);
    git(repo.dir(), &["tag", "v1"]);
    let start = repo.head(BASE);
    let cases = [
        ("-x", BASE),
        ("--upload-pack=x", BASE),
        ("nope", BASE),
        ("v1", BASE),
        ("HEAD", BASE),
        ("develop~0", "main"),
        (AGENT, "-b"),
        (AGENT, "nope"),
        (BASE, BASE),
        ("", BASE),
    ];
    for (branch, into) in cases {
        let mut command = repo.command();
        command.args(["worktree", "merge"]);
        command.arg(format!("--branch={branch}"));
        command.arg(format!("--into={into}"));
        let answer = Repo::answer(&mut command);
        assert_eq!(answer.code, 1, "{branch} into {into}: {}", answer.body);
        assert!(
            !answer.error().is_empty(),
            "{branch} into {into}: {}",
            answer.body
        );
    }
    assert_eq!(repo.head(BASE), start);

    let mut command = repo.command();
    command.args(["worktree", "merge", "--into", BASE]);
    let answer = Repo::answer(&mut command);
    assert!(answer.error().contains("branch"), "{}", answer.body);
}

// ---------------------------------------------------------- default branch

/// AC9 and FR-RMAP-021 AC11.
#[test]
fn a_default_branch_needs_allow_default_branch() {
    for default in ["main", "master", "trunk"] {
        let repo = Repo::new();
        if default == "trunk" {
            git(repo.dir(), &["config", "init.defaultBranch", "trunk"]);
        }
        git(repo.dir(), &["branch", "--quiet", "-M", default]);
        let worktree = repo.dir().join(".claude/worktrees/x");
        git(
            repo.dir(),
            &[
                "worktree",
                "add",
                "--quiet",
                &worktree.to_string_lossy(),
                "-b",
                AGENT,
            ],
        );
        commit(&worktree, "fix.txt", "fix\n");
        let start = repo.head(default);

        let refused = repo.merge_into(AGENT, default, &[]);
        refused.assert_refused("default_branch");
        assert_eq!(repo.head(default), start, "{default}");
        assert!(worktree.exists(), "nothing was cleaned up: {default}");

        let merged = repo.merge_into(AGENT, default, &["--allow-default-branch"]);
        merged.assert_merged();
    }
}

/// The default branch of a remote: recorded, asked for, or unknown.
#[test]
fn the_default_branch_of_a_remote_counts_and_an_unknown_one_does_too() {
    let repo = Repo::new();
    repo.branch_with(AGENT, "fix.txt", "fix\n");
    let server = repo.sandbox.root.path().join("server");
    let server = server.to_string_lossy().into_owned();
    git(
        repo.dir(),
        &[
            "init",
            "--quiet",
            "--bare",
            "--initial-branch=trunk",
            &server,
        ],
    );
    git(repo.dir(), &["remote", "add", "origin", &server]);
    git(repo.dir(), &["push", "--quiet", "origin", "main:trunk"]);
    let dry = |into: &str| repo.merge_into(AGENT, into, &["--dry-run"]);

    // Asked: `git remote add` records no HEAD of the remote.
    git(repo.dir(), &["branch", "--quiet", "trunk", BASE]);
    git(repo.dir(), &["switch", "--quiet", "trunk"]);
    dry("trunk").assert_refused("default_branch");
    git(repo.dir(), &["switch", "--quiet", BASE]);
    assert_eq!(dry(BASE).status(), "would_merge");

    // Recorded.
    git(
        repo.dir(),
        &["update-ref", "refs/remotes/origin/develop", "HEAD"],
    );
    git(
        repo.dir(),
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/develop",
        ],
    );
    dry(BASE).assert_refused("default_branch");

    // A remote that does not tell: the question stays open.
    git(
        repo.dir(),
        &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"],
    );
    git(
        repo.dir(),
        &["remote", "set-url", "origin", "/nowhere/at/all"],
    );
    let refused = dry(BASE);
    refused.assert_refused("default_branch");
    assert!(
        refused.body["message"].as_str().unwrap().contains("origin"),
        "{}",
        refused.body
    );
}

// ------------------------------------------------------ the primary worktree

#[test]
fn the_primary_worktree_has_to_hold_the_target() {
    let repo = Repo::new();
    repo.branch_with(AGENT, "fix.txt", "fix\n");
    git(repo.dir(), &["switch", "--quiet", "-c", "elsewhere"]);
    let start = repo.head(BASE);

    repo.merge(AGENT).assert_refused("not_checked_out");

    // A linked worktree that holds the target does not count.
    let linked = repo.sandbox.root.path().join("linked");
    git(
        repo.dir(),
        &[
            "worktree",
            "add",
            "--quiet",
            &linked.to_string_lossy(),
            BASE,
        ],
    );
    repo.merge(AGENT).assert_refused("not_checked_out");

    git(repo.dir(), &["switch", "--quiet", "--detach"]);
    repo.merge(AGENT).assert_refused("not_checked_out");
    assert_eq!(repo.head(BASE), start);
}

/// The caller may itself be a linked worktree: the merge happens in the
/// primary one.
#[test]
fn a_call_from_a_linked_worktree_merges_in_the_primary_one() {
    let repo = Repo::new();
    let worktree = repo.branch_with(AGENT, "fix.txt", "fix\n");
    let other = repo.worktree(OTHER);
    for project_dir in [worktree.clone(), other.join(".")] {
        let mut command = repo.command();
        command.args(["worktree", "merge", "--dry-run", "--branch", AGENT]);
        command.args(["--into", BASE, "--project-dir"]);
        command.arg(&project_dir);
        let answer = Repo::answer(&mut command);
        assert_eq!(answer.status(), "would_merge", "{}", answer.body);
    }
    let mut command = repo.command();
    command.args([
        "worktree",
        "merge",
        "--branch",
        AGENT,
        "--into",
        BASE,
        "--project-dir",
    ]);
    command.arg(&other);
    Repo::answer(&mut command).assert_merged();
    assert_eq!(read(&repo.dir().join("fix.txt")), "fix\n");
    assert!(!other.join("fix.txt").exists());
}

// ------------------------------------------------------------- in progress

fn assert_in_progress(repo: &Repo, what: &str) {
    let (target, branch) = (repo.head(BASE), repo.head(AGENT));
    let head = repo.head("HEAD");
    let refused = repo.merge(AGENT);
    refused.assert_refused("in_progress");
    assert_eq!(
        (repo.head(BASE), repo.head(AGENT), repo.head("HEAD")),
        (target, branch, head),
        "{what}: {}",
        refused.body
    );
}

#[test]
fn an_unfinished_merge_or_cherry_pick_of_the_primary_worktree_stops_the_merge() {
    for operation in ["merge", "cherry-pick", "revert"] {
        let repo = Repo::new();
        repo.branch_with(AGENT, "fix.txt", "fix\n");
        git(repo.dir(), &["switch", "--quiet", "-c", "side"]);
        commit(repo.dir(), "app.txt", "side\n");
        git(repo.dir(), &["switch", "--quiet", BASE]);
        commit(repo.dir(), "app.txt", "base\n");
        let target = if operation == "revert" {
            commit(repo.dir(), "app.txt", "base again\n");
            "HEAD~1"
        } else {
            "side"
        };
        let stopped = run_git(repo.dir(), &[operation, "--no-edit", target]);
        assert!(!stopped.status.success(), "{operation}");
        write_in(repo.dir(), "app.txt", "resolved by hand\n");
        git(repo.dir(), &["add", "app.txt"]);

        assert_in_progress(&repo, operation);
        assert_eq!(read(&repo.dir().join("app.txt")), "resolved by hand\n");
    }
}

/// Stops an interactive rebase of the last commit of `dir` for an edit.
fn stop_at_an_edit(dir: &Path) {
    let output = isolated(
        Command::new("git")
            .args(["rebase", "--quiet", "-i", "HEAD~1"])
            .env("GIT_SEQUENCE_EDITOR", "sed -i.bak 1s/^pick/edit/")
            .current_dir(dir),
    )
    .output()
    .expect("git");
    assert!(output.status.success(), "{output:?}");
}

/// A rebase somebody has not finished is theirs, in the primary worktree and in
/// the worktree of the branch, where git does not list the branch as held.
#[test]
fn an_unfinished_rebase_stops_the_merge() {
    // Of the user, in the primary worktree, with another branch checked out
    // again afterwards.
    let repo = Repo::new();
    repo.branch_with(AGENT, "fix.txt", "fix\n");
    git(repo.dir(), &["switch", "--quiet", "-c", "work"]);
    commit(repo.dir(), "work.txt", "work\n");
    stop_at_an_edit(repo.dir());
    git(repo.dir(), &["checkout", "--quiet", BASE]);
    assert_in_progress(&repo, "primary rebase");

    // Of the branch to merge, in its worktree.
    let repo = Repo::new();
    let worktree = repo.branch_with(AGENT, "fix.txt", "fix\n");
    stop_at_an_edit(&worktree);
    assert_in_progress(&repo, "branch rebase");

    // A patch that did not apply, in the worktree of the branch.
    let repo = Repo::new();
    let worktree = repo.worktree(AGENT);
    commit(repo.dir(), "app.txt", "from the target\n");
    let patch = repo.sandbox.root.path().join("patch");
    let text = git(repo.dir(), &["format-patch", "-1", "--stdout"]);
    std::fs::write(&patch, format!("{text}\n\n")).expect("write");
    commit(&worktree, "app.txt", "agent\n");
    let stopped = run_git(&worktree, &["am", &patch.to_string_lossy()]);
    assert!(!stopped.status.success(), "{stopped:?}");
    assert_in_progress(&repo, "am");
}

// ------------------------------------------------------------- uncommitted

/// Staged work would go into the merge commit; a change the merge writes
/// would be lost. A change to a file the merge leaves alone does not matter.
#[test]
fn uncommitted_work_of_the_primary_worktree_stops_only_what_would_touch_it() {
    let repo = Repo::new();
    commit(repo.dir(), "notes.txt", "as committed\n");
    repo.branch_with(AGENT, "app.txt", "agent\n");
    let start = repo.head(BASE);

    repo.sandbox.write("app.txt", "edited by the user\n");
    let refused = repo.merge(AGENT);
    refused.assert_refused("uncommitted");
    assert_eq!(refused.files(), ["app.txt"]);
    assert_eq!(read(&repo.dir().join("app.txt")), "edited by the user\n");
    git(repo.dir(), &["checkout", "--quiet", "--", "app.txt"]);

    repo.sandbox.write("new.txt", "staged\n");
    git(repo.dir(), &["add", "new.txt"]);
    let refused = repo.merge(AGENT);
    refused.assert_refused("uncommitted");
    assert_eq!(refused.files(), ["new.txt"]);
    git(repo.dir(), &["reset", "--quiet", "--", "new.txt"]);
    std::fs::remove_file(repo.dir().join("new.txt")).expect("remove");
    assert_eq!(repo.head(BASE), start);

    repo.sandbox.write("notes.txt", "the user's notes\n");
    repo.merge(AGENT).assert_merged();
    assert_eq!(read(&repo.dir().join("notes.txt")), "the user's notes\n");
    assert_eq!(repo.uncommitted(), " M notes.txt");
    assert_eq!(git(repo.dir(), &["stash", "list"]), "");
}

#[test]
fn a_file_added_with_intent_stops_a_merge_that_writes_it() {
    let repo = Repo::new();
    repo.branch_with(AGENT, "new.txt", "from the branch\n");
    repo.sandbox.write("new.txt", "the user's work\n");
    git(repo.dir(), &["add", "--intent-to-add", "new.txt"]);

    let refused = repo.merge(AGENT);
    assert_eq!(refused.status(), "refused", "{}", refused.body);
    assert_eq!(refused.files(), ["new.txt"], "{}", refused.body);
    assert_eq!(read(&repo.dir().join("new.txt")), "the user's work\n");
}

const MARKS: [&str; 2] = ["--assume-unchanged", "--skip-worktree"];

fn is_marked(dir: &Path, file: &str) -> bool {
    !git(dir, &["--literal-pathspecs", "ls-files", "-v", "--", file]).starts_with("H ")
}

fn hide_a_change(dir: &Path, file: &str, mark: &str) {
    git(
        dir,
        &["--literal-pathspecs", "update-index", mark, "--", file],
    );
    write_in(dir, file, "the user's work\n");
}

/// `skip-worktree` and `assume-unchanged` hide a change from git's own checks,
/// and a real merge puts the committed content back over it.
#[test]
fn a_change_that_a_mark_hides_stops_a_merge_that_writes_the_file() {
    for mark in MARKS {
        for deleted in [false, true] {
            let repo = Repo::new();
            commit(repo.dir(), ODD, "as committed\n");
            let worktree = repo.worktree(AGENT);
            if deleted {
                git(
                    &worktree,
                    &["--literal-pathspecs", "rm", "--quiet", "--", ODD],
                );
                git(&worktree, &["commit", "--quiet", "-m", "delete"]);
            } else {
                commit(&worktree, ODD, "from the branch\n");
            }
            commit(repo.dir(), "own.txt", "moved on\n");
            hide_a_change(repo.dir(), ODD, mark);
            let start = repo.head(BASE);

            let refused = repo.merge(AGENT);
            let case = format!("{mark} deleted={deleted}: {}", refused.body);
            refused.assert_refused("uncommitted");
            assert_eq!(refused.files(), [ODD], "{case}");
            assert_eq!(read(&repo.dir().join(ODD)), "the user's work\n", "{case}");
            assert_eq!(repo.head(BASE), start, "{case}");
            assert!(is_marked(repo.dir(), ODD), "{case}");
        }
    }
}

/// A file that the merge does not write loses nothing, and the temporary index
/// does not stay behind.
#[test]
fn a_hidden_change_that_the_merge_does_not_write_does_not_stop_it() {
    for mark in MARKS {
        let repo = Repo::new();
        commit(repo.dir(), ODD, "as committed\n");
        repo.branch_with(AGENT, "fix.txt", "fix\n");
        hide_a_change(repo.dir(), ODD, mark);
        let scratch = repo.sandbox.root.path().join("scratch");
        std::fs::create_dir(&scratch).expect("dir");

        let mut command = repo.command();
        command
            .env("TMPDIR", &scratch)
            .args(["worktree", "merge", "--branch", AGENT, "--into", BASE]);
        Repo::answer(&mut command).assert_merged();
        assert_eq!(read(&repo.dir().join(ODD)), "the user's work\n", "{mark}");
        assert!(is_marked(repo.dir(), ODD), "{mark}");
        let left = std::fs::read_dir(&scratch).expect("dir").count();
        assert_eq!(left, 0, "{mark}");
    }
}

/// `core.ignorestat` marks every file of its own accord.
#[test]
fn a_change_that_core_ignorestat_hides_is_seen() {
    let repo = Repo::new();
    repo.branch_with(AGENT, "app.txt", "from the branch\n");
    git(repo.dir(), &["config", "core.ignorestat", "true"]);
    git(
        repo.dir(),
        &["update-index", "--assume-unchanged", "app.txt"],
    );
    repo.sandbox.write("app.txt", "the user's work\n");

    let refused = repo.merge(AGENT);
    refused.assert_refused("uncommitted");
    assert_eq!(read(&repo.dir().join("app.txt")), "the user's work\n");
}

/// A marked file that a clean/smudge filter rewrites on checkout is not a
/// change; an edit of it is.
#[test]
fn a_filtered_file_behind_a_mark_counts_only_when_it_was_edited() {
    let repo = Repo::new();
    git(
        repo.dir(),
        &["config", "filter.upper.clean", "tr a-z A-Z | tr A-Z a-z"],
    );
    git(repo.dir(), &["config", "filter.upper.smudge", "tr a-z A-Z"]);
    repo.ignore("");
    write_in(repo.dir(), ".git/info/attributes", "*.cfg filter=upper\n");
    commit(repo.dir(), "local.cfg", "value\n");
    std::fs::remove_file(repo.dir().join("local.cfg")).expect("remove");
    git(repo.dir(), &["checkout", "--quiet", "--", "local.cfg"]);
    assert_eq!(read(&repo.dir().join("local.cfg")), "VALUE\n", "smudged");
    repo.branch_with(AGENT, "local.cfg", "other\n");
    git(
        repo.dir(),
        &["update-index", "--skip-worktree", "local.cfg"],
    );

    repo.sandbox.write("local.cfg", "MINE\n");
    repo.merge(AGENT).assert_refused("uncommitted");
    assert_eq!(read(&repo.dir().join("local.cfg")), "MINE\n");

    repo.sandbox.write("local.cfg", "VALUE\n");
    let answer = repo.merge_into(AGENT, BASE, &["--dry-run"]);
    assert_eq!(answer.status(), "would_merge", "{}", answer.body);
}

#[test]
fn work_that_the_branch_has_not_committed_stops_the_merge() {
    for case in ["untracked", "modified", "staged", "hidden"] {
        let repo = Repo::new();
        let worktree = repo.branch_with(AGENT, "fix.txt", "half\n");
        match case {
            "untracked" => write_in(&worktree, "rest.txt", "the other half\n"),
            "modified" => write_in(&worktree, "app.txt", "the other half\n"),
            "staged" => {
                write_in(&worktree, "rest.txt", "the other half\n");
                git(&worktree, &["add", "rest.txt"]);
            }
            _ => hide_a_change(&worktree, "app.txt", "--assume-unchanged"),
        }
        let start = repo.head(BASE);

        let refused = repo.merge(AGENT);
        refused.assert_refused("branch_uncommitted");
        let file = if case == "modified" || case == "hidden" {
            "app.txt"
        } else {
            "rest.txt"
        };
        assert_eq!(refused.files(), [file], "{case}: {}", refused.body);
        assert!(
            refused.body["message"]
                .as_str()
                .unwrap()
                .contains(&worktree.to_string_lossy().into_owned()),
            "{case}: the worktree is named: {}",
            refused.body
        );
        assert_eq!(repo.head(BASE), start, "{case}");
        assert!(worktree.exists(), "{case}");
    }
}

/// In a linked worktree `.handoff` is a link to the shared state, which shows
/// as untracked where the ignore rule has a trailing slash.
#[test]
fn the_link_to_the_shared_state_is_not_uncommitted_work() {
    let repo = Repo::new();
    repo.sandbox.write(".gitignore", "/.handoff/\n.claude/\n");
    git(repo.dir(), &["commit", "--quiet", "-am", "directory rule"]);
    let worktree = repo.branch_with(AGENT, "fix.txt", "fix\n");
    // The first call for a worktree makes the link.
    let mut command = repo.command();
    command
        .args(["session", "save", "--summary", "agent", "--project-dir"])
        .arg(&worktree);
    assert_eq!(Sandbox::output(&mut command).code, 0);
    assert!(git(&worktree, &["status", "--porcelain"]).contains(".handoff"));

    let merged = repo.merge(AGENT);
    merged.assert_merged();
    assert_eq!(merged.body["cleanup"]["removed"], true, "{}", merged.body);
    assert!(!worktree.exists());
    assert!(repo.dir().join(".handoff/config.toml").exists());
}

// ------------------------------------------------- untracked files in the way

/// AC8: an ignored or untracked file that the merge would overwrite stays.
#[test]
fn an_ignored_or_untracked_file_in_the_way_stays() {
    let repo = Repo::new();
    let worktree = repo.branch_with(AGENT, "secret.env", "from the branch\n");
    commit(&worktree, "notes.txt", "from the branch\n");
    repo.sandbox.write("secret.env", SECRET);
    repo.sandbox.write("notes.txt", "mine\n");
    let start = repo.head(BASE);

    let refused = repo.merge(AGENT);
    refused.assert_refused("untracked_in_the_way");
    assert_eq!(refused.files(), ["notes.txt", "secret.env"]);
    assert_eq!(read(&repo.dir().join("secret.env")), SECRET);
    assert_eq!(read(&repo.dir().join("notes.txt")), "mine\n");
    assert_eq!(repo.head(BASE), start);
    assert!(worktree.exists());
}

/// A file or a link where the merge needs a directory.
#[test]
fn a_file_or_a_link_where_the_merge_needs_a_directory_stays() {
    let repo = Repo::new();
    repo.ignore("cache\nlinked\n");
    let worktree = repo.branch_with(AGENT, "cache/x", "from the branch\n");
    commit(&worktree, "linked/y", "from the branch\n");
    repo.sandbox.write("cache", SECRET);
    let outside = repo.sandbox.root.path().join("outside");
    std::fs::create_dir(&outside).expect("dir");
    std::os::unix::fs::symlink(&outside, repo.dir().join("linked")).expect("link");

    let refused = repo.merge(AGENT);
    refused.assert_refused("untracked_in_the_way");
    assert_eq!(refused.files(), ["cache", "linked"], "{}", refused.body);
    assert_eq!(read(&repo.dir().join("cache")), SECRET);
    assert_eq!(std::fs::read_dir(&outside).expect("dir").count(), 0);
}

/// git removes an ignored file without a word when its directory turns into a
/// file, also one nested further down.
#[test]
fn a_directory_that_turns_into_a_file_keeps_what_git_does_not_track_in_it() {
    let repo = Repo::new();
    repo.ignore("*.env\n");
    commit(repo.dir(), "conf/a", "a\n");
    let worktree = repo.worktree(AGENT);
    git(&worktree, &["rm", "--quiet", "-r", "conf"]);
    commit(&worktree, "conf", "now a file\n");
    repo.sandbox.write("conf/deep/er/local.env", SECRET);
    let start = repo.head(BASE);

    let refused = repo.merge(AGENT);
    refused.assert_refused("untracked_in_the_way");
    assert_eq!(refused.files(), ["conf/deep/er/local.env"]);
    assert_eq!(read(&repo.dir().join("conf/deep/er/local.env")), SECRET);
    assert_eq!(repo.head(BASE), start);
}

/// The target renamed `old/` to `new/` and the branch added a file in `old/`:
/// git writes it into `new/`, a path that no diff of the two branches names.
#[test]
fn a_renamed_directory_takes_the_branch_file_without_overwriting() {
    // git's default reports the move as a conflict, `true` merges it silently.
    for renames in ["conflict", "true"] {
        let repo = Repo::new();
        commit(repo.dir(), "old/a", "a\n");
        commit(repo.dir(), "old/b", "b\n");
        let worktree = repo.branch_with(AGENT, "old/secret.env", "from the branch\n");
        assert!(worktree.exists());
        git(repo.dir(), &["mv", "old", "new"]);
        git(repo.dir(), &["commit", "--quiet", "-m", "rename"]);
        git(repo.dir(), &["config", "merge.directoryRenames", renames]);
        repo.sandbox.write("new/secret.env", SECRET);
        let start = repo.head(BASE);

        let refused = repo.merge(AGENT);
        refused.assert_refused("untracked_in_the_way");
        assert_eq!(refused.files(), ["new/secret.env"], "{renames}");
        assert_eq!(read(&repo.dir().join("new/secret.env")), SECRET);
        assert_eq!(repo.head(BASE), start);
    }
}

/// The whole tree is seen wherever in it the call is made, and names with
/// spaces and brackets are taken as they are.
#[test]
fn a_call_from_a_subdirectory_sees_the_whole_tree() {
    let repo = Repo::new();
    commit(repo.dir(), "src/keep", "");
    repo.ignore("*.conf\n");
    repo.branch_with(AGENT, ODD, "from the branch\n");
    repo.sandbox.write(ODD, SECRET);
    let sub = repo.dir().join("src");
    let mut command = repo.command();
    command.args(["worktree", "merge", "--branch", AGENT, "--into", BASE]);
    command.arg("--project-dir").arg(&sub);
    let refused = Repo::answer(&mut command);
    refused.assert_refused("untracked_in_the_way");
    assert_eq!(refused.files(), [ODD]);
}

/// A file that one side stopped tracking and the other left alone is not
/// written by the merge.
#[test]
fn a_file_that_the_merge_does_not_write_is_not_in_the_way() {
    let repo = Repo::new();
    commit(repo.dir(), "secret.env", "tracked\n");
    repo.branch_with(AGENT, "fix.txt", "fix\n");
    git(repo.dir(), &["rm", "--quiet", "--cached", "secret.env"]);
    git(repo.dir(), &["commit", "--quiet", "-m", "stop tracking"]);
    repo.sandbox.write("secret.env", SECRET);

    repo.merge(AGENT).assert_merged();
    assert_eq!(read(&repo.dir().join("secret.env")), SECRET);
}

// ----------------------------------------------------- conflicts and failures

/// AC3: a conflict changes nothing and names the files.
#[test]
fn a_conflict_is_reported_before_anything_changes() {
    let repo = Repo::new();
    let worktree = repo.branch_with(AGENT, "app.txt", "agent\n");
    commit(&worktree, ODD, "agent\n");
    commit(repo.dir(), "app.txt", "base moved on\n");
    commit(repo.dir(), ODD, "base\n");
    let start = repo.head(BASE);
    repo.hook("pre-merge-commit", "touch hook-ran");

    let refused = repo.merge(AGENT);
    refused.assert_refused("conflict");
    assert_eq!(refused.files(), ["app.txt", ODD]);
    assert_eq!(repo.head(BASE), start);
    assert_eq!(repo.uncommitted(), "");
    assert!(!repo.dir().join("hook-ran").exists());
    assert!(!repo.dir().join(".git/MERGE_HEAD").exists());
    assert!(worktree.exists());
}

/// A git older than 2.38 has no `merge-tree --write-tree`, and an answer without
/// a tree says nothing about the files: neither is "nothing in the way".
#[test]
fn nothing_is_merged_when_the_result_cannot_be_computed() {
    let answers = [
        "echo 'fatal: unknown rev --write-tree' >&2; exit 128",
        "echo 'merge-tree: x - not something we can merge' >&2; exit 1",
        "exit 0",
        "echo not-a-tree; exit 1",
    ];
    for answer in answers {
        let repo = Repo::new();
        repo.branch_with(AGENT, "fix.txt", "fix\n");
        let shim = repo.git_that("merge-tree", answer);
        let start = repo.head(BASE);

        let refused = repo.merge_with_git(AGENT, &shim);
        refused.assert_refused("cannot_compute");
        assert!(
            refused.body["message"].as_str().unwrap().contains("2.38"),
            "{}",
            refused.body
        );
        assert_eq!(repo.head(BASE), start, "{answer}");
    }
}

#[test]
fn unrelated_histories_cannot_be_computed() {
    let repo = Repo::new();
    git(repo.dir(), &["switch", "--quiet", "--orphan", "island"]);
    commit(repo.dir(), "island.txt", "island\n");
    git(repo.dir(), &["switch", "--quiet", BASE]);

    repo.merge("island").assert_refused("cannot_compute");
}

/// A git that fails to list what it is asked for is an error, never an empty
/// list.
#[test]
fn nothing_is_merged_when_a_list_of_files_cannot_be_read() {
    for subcommand in ["diff-tree", "ls-files", "status", "diff-index", "worktree"] {
        let repo = Repo::new();
        let worktree = repo.branch_with(AGENT, "secret.env", "from the branch\n");
        commit(repo.dir(), "app.txt", "moved on\n");
        hide_a_change(repo.dir(), "app.txt", "--assume-unchanged");
        repo.sandbox.write("secret.env", SECRET);
        let shim = repo.git_that(subcommand, "exit 128");
        let start = repo.head(BASE);

        let answer = repo.merge_with_git(AGENT, &shim);
        assert_eq!(answer.code, 1, "{subcommand}: {}", answer.body);
        assert_ne!(answer.status(), "merged", "{subcommand}: {}", answer.body);
        assert_eq!(repo.head(BASE), start, "{subcommand}");
        assert_eq!(read(&repo.dir().join("secret.env")), SECRET);
        assert_eq!(read(&repo.dir().join("app.txt")), "the user's work\n");
        assert!(worktree.exists(), "{subcommand}");
    }
}

/// Hooks are never bypassed: they run, and one that refuses the merge leaves
/// the target and the working tree as they were.
#[test]
fn a_hook_that_refuses_leaves_everything_as_it_was() {
    for hook in ["pre-merge-commit", "commit-msg"] {
        let repo = Repo::new();
        commit(repo.dir(), "notes.txt", "as committed\n");
        let worktree = repo.branch_with(AGENT, "app.txt", "agent\n");
        commit(repo.dir(), "other.txt", "moved on\n");
        repo.sandbox.write("notes.txt", "the user's notes\n");
        repo.hook(hook, "echo 'refused by the hook' >&2; exit 1");
        // Neither an option of the branch nor autostash changes the merge.
        git(
            repo.dir(),
            &["config", "branch.develop.mergeoptions", "--no-verify"],
        );
        git(repo.dir(), &["config", "merge.autostash", "true"]);
        let start = repo.head(BASE);

        let failed = repo.merge(AGENT);
        assert_eq!(failed.code, 1, "{hook}: {}", failed.body);
        assert!(
            failed.error().contains("refused by the hook"),
            "{hook}: {}",
            failed.body
        );
        assert_eq!(repo.head(BASE), start, "{hook}");
        assert_eq!(repo.uncommitted(), " M notes.txt", "{hook}");
        assert_eq!(read(&repo.dir().join("app.txt")), "one\n", "{hook}");
        assert_eq!(git(repo.dir(), &["stash", "list"]), "");
        assert!(!repo.dir().join(".git/MERGE_HEAD").exists(), "{hook}");
        assert!(worktree.exists(), "{hook}");
    }
}

#[test]
fn options_of_the_branch_do_not_change_how_it_is_merged() {
    for options in ["--squash", "--no-commit", "--ff-only"] {
        let repo = Repo::new();
        repo.branch_with(AGENT, "fix.txt", "fix\n");
        git(
            repo.dir(),
            &["config", "branch.develop.mergeoptions", options],
        );
        repo.hook(
            "pre-merge-commit",
            "touch \"$(git rev-parse --git-dir)/hook-ran\"",
        );

        repo.merge(AGENT).assert_merged();
        assert!(repo.dir().join(".git/hook-ran").exists(), "{options}");
        let parents = git(repo.dir(), &["rev-list", "--parents", "-1", "HEAD"]);
        assert_eq!(parents.split(' ').count(), 3, "{options}: {parents}");
        assert_eq!(repo.uncommitted(), "", "{options}");
    }
}

/// A strategy named for the branch would be tried beside ours: `ours` drops the
/// work and reports a success.
#[test]
fn a_strategy_of_the_branch_does_not_drop_the_work() {
    for options in ["-s ours", "-X ours", "--strategy=ours"] {
        let repo = Repo::new();
        repo.branch_with(AGENT, "app.txt", "agent\n");
        commit(repo.dir(), "other.txt", "moved on\n");
        git(
            repo.dir(),
            &["config", "branch.develop.mergeOptions", options],
        );
        repo.merge(AGENT).assert_merged();
        assert_eq!(read(&repo.dir().join("app.txt")), "agent\n", "{options}");
    }
}

/// Git gives its own lock up before the hooks run, so two merges at once would
/// take each other's index.
#[test]
fn two_merges_at_once_are_made_one_after_the_other() {
    let repo = Repo::new();
    repo.branch_with(AGENT, "one.txt", "one\n");
    repo.branch_with(OTHER, "two.txt", "two\n");
    for hook in ["pre-merge-commit", "commit-msg"] {
        repo.hook(hook, "sleep 0.3");
    }
    std::thread::scope(|scope| {
        let calls = [AGENT, OTHER].map(|branch| scope.spawn(|| repo.merge(branch)));
        for call in calls {
            call.join().expect("merge").assert_merged();
        }
    });
    assert_eq!(read(&repo.dir().join("one.txt")), "one\n");
    assert_eq!(read(&repo.dir().join("two.txt")), "two\n");
    assert_eq!(repo.uncommitted(), "");
    assert_eq!(
        git(repo.dir(), &["rev-list", "--merges", "--count", "HEAD"]),
        "2"
    );
}

#[test]
fn a_merge_that_waits_too_long_for_another_one_changes_nothing() {
    let repo = Repo::new();
    repo.branch_with(AGENT, "one.txt", "one\n");
    let held = std::fs::File::create(repo.dir().join(".git/handoff-worktree-merge.lock"))
        .expect("lock file");
    fs2::FileExt::lock_exclusive(&held).expect("lock");
    let refused = repo.merge(AGENT);
    refused.assert_refused("in_progress");
    assert!(
        refused.body["message"]
            .as_str()
            .is_some_and(|m| m.contains("another merge is running")),
        "{}",
        refused.body
    );
    // A check changes nothing and need not wait.
    let checked = repo.merge_into(AGENT, BASE, &["--dry-run"]);
    assert_eq!(checked.status(), "would_merge", "{}", checked.body);
    drop(held);
    repo.merge(AGENT).assert_merged();
}

/// A hook may change what is committed; then the worktree is the only place
/// that still holds what the developer wrote.
#[test]
fn a_commit_that_a_hook_changed_keeps_the_worktree() {
    let repo = Repo::new();
    let worktree = repo.branch_with(AGENT, "one.txt", "one\n");
    repo.hook(
        "post-merge",
        "git update-ref HEAD \"$(git commit-tree -p HEAD^1 -p HEAD^2 -m changed 'HEAD^1^{tree}')\"",
    );
    let merged = repo.merge(AGENT);
    merged.assert_merged();
    assert_eq!(merged.body["cleanup"]["removed"], false, "{}", merged.body);
    assert!(
        merged.body["cleanup"]["note"]
            .as_str()
            .is_some_and(|n| n.contains("differs")),
        "{}",
        merged.body
    );
    assert_eq!(read(&worktree.join("one.txt")), "one\n");
}

/// Hooks may take longer than a request is waited for otherwise.
#[test]
fn a_slow_hook_does_not_time_the_call_out() {
    let repo = Repo::new();
    repo.branch_with(AGENT, "one.txt", "one\n");
    repo.hook("pre-merge-commit", "sleep 2");
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "handoff_worktree_merge",
        "arguments": { "branch": AGENT, "into": BASE } } });
    let mut child = repo
        .command()
        .env("HANDOFF_MCP_REQUEST_TIMEOUT_SECS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("server");
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().expect("stdin");
        writeln!(stdin, "{request}").expect("write");
    }
    let output = child.wait_with_output().expect("answer");
    let answer = String::from_utf8_lossy(&output.stdout);
    assert!(!answer.contains("timed out"), "{answer}");
    assert!(
        answer.contains("merged develop") || answer.contains(&format!("merged {AGENT}")),
        "{answer}"
    );
}

/// With the commit a call can be repeated, and a wrong branch is noticed.
#[test]
fn the_reported_commit_is_checked_and_makes_a_call_repeatable() {
    let repo = Repo::new();
    let worktree = repo.branch_with(AGENT, "one.txt", "one\n");
    let made = git(&worktree, &["rev-parse", "HEAD"]);
    repo.worktree(OTHER);
    let with = |branch: &str, commit: &str| repo.merge_into(branch, BASE, &["--commit", commit]);

    with(OTHER, &made).assert_refused("commit_missing");
    with(AGENT, &"0".repeat(40)).assert_refused("commit_missing");
    assert!(with(AGENT, "HEAD").error().contains("commit"));

    with(AGENT, &made).assert_merged();
    let head = repo.head(BASE);
    let again = with(AGENT, &made);
    assert_eq!(again.status(), "already_merged", "{}", again.body);
    assert_eq!(repo.head(BASE), head);
    // Without it, or with a commit nobody has, a branch that is gone is an error.
    assert!(repo.merge(AGENT).error().contains("local branch"));
    assert!(with(AGENT, &"0".repeat(40))
        .error()
        .contains("local branch"));
}

/// What a submodule holds shows in no listing of the repository around it.
#[test]
fn a_submodule_with_files_is_not_replaced() {
    for replacement in ["lib", "lib/inner"] {
        let repo = Repo::new();
        let source = repo.sandbox.root.path().join("source");
        std::fs::create_dir_all(&source).expect("dir");
        git(&source, &["init", "--quiet"]);
        commit(&source, "code.txt", "code\n");
        git(
            repo.dir(),
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "--quiet",
                "add",
                "--",
                &source.to_string_lossy(),
                replacement,
            ],
        );
        git(repo.dir(), &["commit", "--quiet", "-m", "submodule"]);
        let worktree = repo.worktree(AGENT);
        git(&worktree, &["rm", "--quiet", "-r", "lib"]);
        if worktree.join("lib").is_dir() {
            std::fs::remove_dir_all(worktree.join("lib")).expect("empty directory");
        }
        commit(&worktree, "lib", "a file\n");
        let key = format!("{replacement}/my.key");
        repo.sandbox.write(&key, SECRET);

        let refused = repo.merge(AGENT);
        refused.assert_refused("untracked_in_the_way");
        assert_eq!(refused.files(), [replacement], "{}", refused.body);
        assert_eq!(read(&repo.dir().join(&key)), SECRET);
    }
}

#[test]
fn a_file_added_with_intent_elsewhere_is_named() {
    let repo = Repo::new();
    repo.branch_with(AGENT, "one.txt", "one\n");
    repo.sandbox.write("mine.txt", "mine\n");
    git(repo.dir(), &["add", "-N", "mine.txt"]);
    let refused = repo.merge(AGENT);
    refused.assert_refused("uncommitted");
    assert_eq!(refused.files(), ["mine.txt"], "{}", refused.body);
}

// ---------------------------------------------------------------- cleanup

/// Only the reflog of the worktree names a commit made on a detached HEAD.
#[test]
fn a_commit_left_on_a_detached_head_keeps_the_worktree() {
    let repo = Repo::new();
    let worktree = repo.branch_with(AGENT, "one.txt", "one\n");
    // An amended commit is replaced on purpose and keeps nothing.
    git(&worktree, &["commit", "--quiet", "--amend", "-m", "better"]);
    git(&worktree, &["switch", "--quiet", "--detach"]);
    commit(&worktree, "lost.txt", "lost\n");
    let lost = git(&worktree, &["rev-parse", "HEAD"]);
    git(&worktree, &["switch", "--quiet", AGENT]);

    let merged = repo.merge(AGENT);
    merged.assert_merged();
    assert_eq!(merged.body["cleanup"]["removed"], false, "{}", merged.body);
    assert!(
        merged.body["cleanup"]["note"]
            .as_str()
            .is_some_and(|n| n.contains(&lost)),
        "{}",
        merged.body
    );

    let other = repo.branch_with(OTHER, "two.txt", "two\n");
    git(&other, &["commit", "--quiet", "--amend", "-m", "better"]);
    let merged = repo.merge(OTHER);
    assert_eq!(merged.body["cleanup"]["removed"], true, "{}", merged.body);
}

/// AC10: what only the worktree holds keeps it; the merge still succeeds.
#[test]
fn a_worktree_with_more_than_build_output_is_kept_and_listed() {
    let cases = [
        // ignored files
        ("secret.env", "secret.env"),
        ("notes/run.log", "notes/"),
        ("sub/dir/target", "sub/"),
        // a directory with a build name that no rule ignores as a whole: git
        // lists it as ignored because every file in it is
        ("build/local.env", "build/"),
    ];
    for (file, shown) in cases {
        let repo = Repo::new();
        let worktree = repo.branch_with(AGENT, "fix.txt", "fix\n");
        repo.ignore("*.log\n*.env\nsub/\n");
        write_in(&worktree, file, "the agent's file\n");
        write_in(&worktree, "node_modules/p/index.js", "built\n");

        let merged = repo.merge(AGENT);
        merged.assert_merged();
        let cleanup = &merged.body["cleanup"];
        assert_eq!(cleanup["removed"], false, "{file}: {}", merged.body);
        assert_eq!(cleanup["branch_deleted"], false, "{file}");
        assert_eq!(
            cleanup["kept_files"],
            json!([shown]),
            "{file}: {}",
            merged.body
        );
        assert_eq!(read(&worktree.join(file)), "the agent's file\n");
        repo.head(&format!("refs/heads/{AGENT}"));
    }
}

/// Build output and copies of files the primary worktree holds go with the
/// worktree.
#[test]
fn build_output_and_copies_of_the_primary_files_are_removed() {
    let repo = Repo::new();
    repo.ignore("__pycache__/\ndist/\nbuild/\n.venv/\n.next/\nlocal/\n*.env\n");
    let worktree = repo.branch_with(AGENT, "crates/x/lib.rs", "src\n");
    for file in [
        "node_modules/p/index.js",
        "crates/x/target/debug/x",
        "__pycache__/m.pyc",
        "dist/app.js",
        "build/out.o",
        ".venv/bin/python",
        ".next/trace",
    ] {
        write_in(&worktree, file, "built\n");
    }
    // Tool caches bring their own `.gitignore` instead of a project rule.
    write_in(
        &worktree,
        ".pytest_cache/.gitignore",
        "# made by the tool\n*\n",
    );
    write_in(&worktree, ".pytest_cache/v/cache", "built\n");
    // What `.worktreeinclude` copied, unchanged.
    for file in [".env.local.env", "local/settings/a.json"] {
        repo.sandbox.write(file, "copied\n");
        write_in(&worktree, file, "copied\n");
    }

    let merged = repo.merge(AGENT);
    merged.assert_merged();
    assert_eq!(merged.body["cleanup"]["removed"], true, "{}", merged.body);
    assert!(!worktree.exists(), "{}", merged.body);
    assert_eq!(read(&repo.dir().join("local/settings/a.json")), "copied\n");
}

#[test]
fn a_copy_that_was_changed_keeps_the_worktree() {
    let repo = Repo::new();
    repo.ignore("local/\n*.env\n");
    let worktree = repo.branch_with(AGENT, "fix.txt", "fix\n");
    repo.sandbox.write("a.env", "as copied\n");
    write_in(&worktree, "a.env", "changed by the agent\n");
    repo.sandbox.write("local/b", "as copied\n");
    write_in(&worktree, "local/b", "as copied\n");
    write_in(&worktree, "local/c", "only here\n");

    let merged = repo.merge(AGENT);
    merged.assert_merged();
    assert_eq!(
        merged.body["cleanup"]["kept_files"],
        json!(["a.env", "local/"]),
        "{}",
        merged.body
    );
    assert!(worktree.exists());
}

/// Locked worktrees, and worktrees somewhere else, are not the tool's.
#[test]
fn a_locked_worktree_and_one_outside_claude_worktrees_are_left() {
    let repo = Repo::new();
    let worktree = repo.branch_with(AGENT, "fix.txt", "fix\n");
    git(
        repo.dir(),
        &["worktree", "lock", &worktree.to_string_lossy()],
    );
    let merged = repo.merge(AGENT);
    merged.assert_merged();
    assert_eq!(merged.body["cleanup"]["removed"], false, "{}", merged.body);
    assert!(
        merged.body["cleanup"]["note"]
            .as_str()
            .unwrap_or("")
            .contains("locked"),
        "{}",
        merged.body
    );
    assert!(worktree.exists());

    let outside = repo.sandbox.root.path().join("elsewhere");
    git(
        repo.dir(),
        &[
            "worktree",
            "add",
            "--quiet",
            &outside.to_string_lossy(),
            "-b",
            OTHER,
        ],
    );
    commit(&outside, "other.txt", "other\n");
    let merged = repo.merge(OTHER);
    merged.assert_merged();
    assert_eq!(merged.body["cleanup"]["removed"], false, "{}", merged.body);
    assert!(outside.exists());
    repo.head(&format!("refs/heads/{OTHER}"));
}

#[test]
fn cleanup_false_keeps_the_worktree_and_the_branch() {
    let repo = Repo::new();
    let worktree = repo.branch_with(AGENT, "fix.txt", "fix\n");

    let merged = repo.merge_into(AGENT, BASE, &["--cleanup", "false"]);
    merged.assert_merged();
    assert!(merged.body["cleanup"].is_null(), "{}", merged.body);
    assert!(worktree.exists());
    repo.head(&format!("refs/heads/{AGENT}"));
}

/// When git refuses to remove the worktree, the merge stands and the link to
/// the shared state is back.
#[test]
fn a_worktree_that_git_refuses_to_remove_keeps_its_link() {
    let repo = Repo::new();
    let worktree = repo.branch_with(AGENT, "fix.txt", "fix\n");
    let handoff = repo.dir().join(".handoff");
    std::os::unix::fs::symlink(&handoff, worktree.join(".handoff")).expect("link");
    let shim = repo.git_that("remove", "echo 'cannot remove' >&2; exit 1");

    let merged = repo.merge_with_git(AGENT, &shim);
    merged.assert_merged();
    assert_eq!(merged.body["cleanup"]["removed"], false, "{}", merged.body);
    assert!(
        merged.body["cleanup"]["note"]
            .as_str()
            .unwrap_or("")
            .contains("cannot remove"),
        "{}",
        merged.body
    );
    assert_eq!(
        std::fs::read_link(worktree.join(".handoff")).ok().as_ref(),
        Some(&handoff)
    );
}

/// Git compares a branch with its upstream when it has one. The branch is
/// merged here all the same, so it goes.
#[test]
fn a_merged_branch_with_an_upstream_is_deleted_too() {
    let repo = Repo::new();
    let remote = repo.sandbox.root.path().join("remote.git");
    let url = remote.to_string_lossy().into_owned();
    git(repo.dir(), &["init", "--quiet", "--bare", &url]);
    git(repo.dir(), &["remote", "add", "origin", &url]);
    git(repo.dir(), &["push", "--quiet", "origin", "main"]);
    git(repo.dir(), &["remote", "set-head", "origin", "main"]);
    repo.branch_with(AGENT, "feature.txt", "feature\n");
    git(
        repo.dir(),
        &["branch", "--quiet", "--set-upstream-to=origin/main", AGENT],
    );

    let merged = repo.merge(AGENT);
    merged.assert_merged();
    let cleanup = &merged.body["cleanup"];
    assert_eq!(cleanup["branch_deleted"], true, "{cleanup}");
    assert_eq!(cleanup["note"], serde_json::Value::Null, "{cleanup}");
    assert_eq!(git(repo.dir(), &["branch", "--list", AGENT]), "");
}

/// A disk that does not tell upper from lower case shows the old name of the
/// file as if it were an untracked one in the way.
#[test]
fn a_change_of_case_only_is_told_apart_from_a_file_in_the_way() {
    let repo = Repo::new();
    let worktree = repo.worktree(AGENT);
    git(&worktree, &["mv", "app.txt", "App.txt"]);
    git(&worktree, &["commit", "--quiet", "-m", "rename"]);

    if repo.dir().join("APP.TXT").exists() {
        let refused = repo.merge(AGENT);
        refused.assert_refused("same_name_on_disk");
        assert_eq!(refused.files(), ["App.txt"]);
        assert_eq!(read(&repo.dir().join("app.txt")), "one\n");
    } else {
        repo.merge(AGENT).assert_merged();
        // With a file of the user under the new name it is the usual reason.
        let repo = Repo::new();
        let worktree = repo.worktree(AGENT);
        git(&worktree, &["mv", "app.txt", "App.txt"]);
        git(&worktree, &["commit", "--quiet", "-m", "rename"]);
        write_in(repo.dir(), "App.txt", "mine\n");
        repo.merge(AGENT).assert_refused("untracked_in_the_way");
    }
}
