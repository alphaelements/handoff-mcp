//! E2E of the two tracks of a plan run in worktrees (FR-RMAP-021,
//! SPEC-RMAP-017): the real server over stdio, a real repository with two
//! worktrees, and the git steps exactly as
//! `plugin-task-loop/commands/session-loop-multi-wt.md` states them. Each
//! marked block of that file is run as one shell script.
//!
//! What a session manager does between the steps (run the agents, run the
//! project's test suite) is done by hand here: `broken` stands for a change
//! that fails the suite.
//!
//! Unix only: the steps are POSIX shell scripts.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use crate::roadmap_next_e2e::{batch, listed, next, save_plan, task, SAVE};
use crate::support::onboarding_e2e::{Sandbox, Server};

const PROCEDURE: &str = "plugin-task-loop/commands/session-loop-multi-wt.md";
const CODEX_PROCEDURE: &str =
    "plugins/handoff-task-loop-codex/skills/handoff-session-loop/references/tracks.md";

/// Exit codes the procedure documents.
const UNCOMMITTED: i32 = 10;
const CONFLICT: i32 = 11;
const TARGET_MOVED: i32 = 12;
const IGNORED_FILE_IN_THE_WAY: i32 = 13;
const UNCOMMITTED_ON_THE_TRACK: i32 = 14;

/// The base branch of the runs below: not a default branch.
const BASE: &str = "develop";
const MAIN_TRACK: &str = "feat/alpha-main";
const BUGS_TRACK: &str = "feat/alpha-bugs";

fn document(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file}: {e}"))
}

/// The shell block of the procedure that follows `<!-- git-step: <name> -->`.
fn git_step(name: &str) -> String {
    git_step_of(PROCEDURE, name)
}

fn git_step_of(file: &str, name: &str) -> String {
    let text = document(file);
    let marker = format!("<!-- git-step: {name} -->");
    let mut lines = text.lines();
    lines
        .by_ref()
        .find(|line| line.trim() == marker)
        .unwrap_or_else(|| panic!("{file} has no {marker}"));
    let fence = lines.next().expect("a fence after the marker").trim();
    assert_eq!(fence, "```bash", "the block after {marker}");
    let mut block = String::new();
    for line in lines {
        if line.trim() == "```" {
            return block;
        }
        block.push_str(line);
        block.push('\n');
    }
    panic!("the block after {marker} is not closed");
}

/// `command` with a git that reads no configuration of the developer.
fn isolated_git(command: &mut Command) -> &mut Command {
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

/// Runs `git` in `dir` and returns what it printed.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = isolated_git(Command::new("git").args(args).current_dir(dir))
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string()
}

struct Run {
    code: i32,
    out: String,
}

impl Run {
    fn value(&self, key: &str) -> &str {
        self.out
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{key}=")))
            .unwrap_or_else(|| panic!("no {key}= in: {}", self.out))
    }
}

/// Runs a step of the procedure in `dir` with its variables.
fn step(dir: &Path, name: &str, variables: &[(&str, &str)]) -> Run {
    let output = isolated_git(Command::new("sh").arg("-c").arg(git_step(name)))
        .current_dir(dir)
        .envs(variables.iter().copied())
        .output()
        .expect("sh");
    Run {
        code: output.status.code().unwrap_or(-1),
        out: format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    }
}

/// A repository on [`BASE`] with a plan that has two items, its bugs on a
/// track of their own and `track_mode: worktree`.
struct Repo {
    sandbox: Sandbox,
    server: Server,
}

impl Repo {
    fn new() -> Self {
        let sandbox = Sandbox::initialized("");
        let dir = sandbox.project.clone();
        git(&dir, &["init", "--quiet", "--initial-branch=main"]);
        sandbox.write(".gitignore", "/.handoff/\nsecret.env\n");
        sandbox.write("app.txt", "one\n");
        git(&dir, &["add", ".gitignore", "app.txt"]);
        git(&dir, &["commit", "--quiet", "-m", "start"]);
        git(&dir, &["switch", "--quiet", "-c", BASE]);
        let mut server = sandbox.server();
        save_plan(&mut server, "alpha", "A", "Keep tests first.");
        server.ok(
            "handoff_roadmap",
            json!({ "action": "configure", "doc_id": "alpha", "confirmed": true,
                    "settings": { "found_bugs": "parallel", "track_mode": "worktree",
                                  "approval": "per_plan" } }),
        );
        Self { sandbox, server }
    }

    fn dir(&self) -> &Path {
        &self.sandbox.project
    }

    fn head(&self, revision: &str) -> String {
        git(self.dir(), &["rev-parse", revision])
    }

    /// Uncommitted work of the primary worktree, the handoff state aside.
    fn uncommitted(&self) -> String {
        git(
            self.dir(),
            &["status", "--porcelain", "--", ".", ":(exclude).handoff"],
        )
    }

    /// The worktree of `branch`, made from [`BASE`].
    fn worktree(&self, branch: &str) -> PathBuf {
        let name = branch.replace('/', "-");
        let path = self.sandbox.project.parent().expect("parent").join(name);
        let text = path.to_string_lossy().into_owned();
        git(
            self.dir(),
            &["worktree", "add", "--quiet", &text, "-b", branch, BASE],
        );
        path
    }

    /// Writes `file` in `worktree` and commits it.
    fn commit(worktree: &Path, file: &str, content: &str) {
        std::fs::write(worktree.join(file), content).expect("write");
        git(worktree, &["add", "--force", file]);
        git(worktree, &["commit", "--quiet", "-m", file]);
    }

    /// A call made for `worktree`, as its subagent makes it.
    fn in_worktree(&mut self, worktree: &Path, tool: &str, mut args: Value) -> String {
        args["project_dir"] = json!(worktree.to_string_lossy());
        self.server.ok(tool, args)
    }

    /// The session of `worktree` with a claim on `id`.
    fn start_in(&mut self, worktree: &Path, id: &str) -> String {
        let saved = self.in_worktree(
            worktree,
            SAVE,
            json!({ "session_status": "active", "summary": format!("track {id}") }),
        );
        let session = saved
            .lines()
            .find_map(|line| line.strip_prefix("Session ID: "))
            .unwrap_or_else(|| panic!("no session id: {saved}"))
            .to_string();
        self.in_worktree(
            worktree,
            "handoff_claim_task",
            json!({ "task_id": id, "session_id": session, "lease_ttl": 7200 }),
        );
        session
    }

    fn get(&mut self, id: &str) -> Value {
        self.server
            .call("handoff_get_task", json!({ "task_id": id }))
    }

    /// The close of a verified task of a track: one call.
    fn await_merge(&mut self, id: &str, mut labels: Vec<&str>) {
        labels.push("awaiting-merge");
        self.server.ok(
            "handoff_update_task",
            json!({ "task": { "id": id, "status": "review", "labels": labels,
                              "schedule": { "estimate_hours": 1 } } }),
        );
    }

    /// After a merge whose tests passed: `done` without the label, one call.
    fn done(&mut self, id: &str, labels: &[&str]) {
        self.server.ok(
            "handoff_update_task",
            json!({ "task": { "id": id, "status": "done", "labels": labels } }),
        );
    }

    fn board(&mut self) -> Value {
        self.server.call("handoff_review_list", json!({}))
    }
}

fn status_and_labels(task: &Value) -> (String, Vec<String>) {
    let labels = task["labels"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| l.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    (task["status"].as_str().expect("status").to_string(), labels)
}

fn owned(labels: &[&str]) -> Vec<String> {
    labels.iter().map(|l| l.to_string()).collect()
}

/// FR-RMAP-021 AC4, AC5, AC9 and SPEC-RMAP-017 AC2, AC4: both tracks are worked
/// on their own branches, a finished task waits for the merge without a lease
/// and without a board item, and the merge lets the dependent task start.
#[test]
fn a_fix_on_the_bugs_track_frees_the_main_track_after_the_merge() {
    let mut repo = Repo::new();
    task(
        &mut repo.server,
        "t1",
        &["PL-A-1"],
        json!({ "labels": ["bug"] }),
    );
    task(&mut repo.server, "t2", &["PL-A-1"], json!({}));
    task(
        &mut repo.server,
        "t3",
        &["PL-A-2"],
        json!({ "dependencies": ["t1"] }),
    );
    // The primary session records the approval, and with it the base branch.
    let saved = repo.server.ok(
        SAVE,
        json!({ "session_status": "active", "summary": "run alpha",
                "plan_scope": [{ "doc_id": "alpha" }], "plan_approval": "record" }),
    );
    let primary = saved
        .lines()
        .find_map(|line| line.strip_prefix("Session ID: "))
        .expect("session id")
        .to_string();
    let session = repo
        .server
        .call("handoff_get_session", json!({ "session_id": primary }));
    assert_eq!(
        session["roadmap"]["approval"]["base_branch"], BASE,
        "{session}"
    );

    let got = next(&mut repo.server, json!({}));
    assert_eq!(batch(&got), ["t2"], "{got}");
    assert_eq!(got["tracks"]["bugs"]["batch"][0]["id"], "t1", "{got}");
    assert_eq!(got["settings"][0]["track_mode"]["value"], "worktree");

    let main = repo.worktree(MAIN_TRACK);
    let bugs = repo.worktree(BUGS_TRACK);
    let main_session = repo.start_in(&main, "t2");
    let bugs_session = repo.start_in(&bugs, "t1");
    for id in ["t1", "t2"] {
        let held = repo.get(id);
        assert!(
            held["lock"].is_object(),
            "the worktree holds a lease: {held}"
        );
    }
    // The link to the shared state shows as untracked in a linked worktree,
    // which is why every step leaves it out.
    assert!(
        git(&bugs, &["status", "--porcelain"]).contains(".handoff"),
        "the worktree holds a link to the state"
    );
    let updated = step(
        repo.dir(),
        "update-track",
        &[("WORKTREE", &bugs.to_string_lossy()), ("TARGET", BASE)],
    );
    assert_eq!(updated.code, 0, "{}", updated.out);

    Repo::commit(&bugs, "fix.txt", "fixed\n");
    Repo::commit(&main, "feature.txt", "feature\n");
    repo.await_merge("t1", vec!["bug"]);
    repo.await_merge("t2", vec![]);
    for (worktree, id) in [(&main, main_session), (&bugs, bugs_session)] {
        repo.in_worktree(
            worktree,
            SAVE,
            json!({ "session_status": "closed", "summary": "track done", "session_id": id }),
        );
    }
    for id in ["t1", "t2"] {
        let waiting = repo.get(id);
        assert!(waiting["lock"].is_null(), "no lease is left: {waiting}");
    }
    let board = repo.board();
    assert_eq!(board["summary"]["total"], 0, "no item to review: {board}");

    // Nothing can be started: the only way on is the merge.
    let got = next(&mut repo.server, json!({}));
    assert_eq!(got["state"], "merge_needed", "{got}");
    assert_eq!(got["merge_recommended"], true, "{got}");
    assert_eq!(listed(&got, "waiting", "t1")["reason"], "merge");
    let blocked = listed(&got, "blocked", "t3");
    assert_eq!(blocked["dependencies"][0]["awaiting_merge"], true, "{got}");

    let judged = step(repo.dir(), "default-branch", &[("TARGET", BASE)]);
    assert_eq!(judged.out.trim(), "not-default", "{}", judged.out);

    let before = repo.head(BASE);
    let merged = step(
        repo.dir(),
        "merge",
        &[("TARGET", BASE), ("BRANCH", BUGS_TRACK)],
    );
    assert_eq!(merged.code, 0, "{}", merged.out);
    assert_eq!(merged.value("BEFORE"), before);
    assert_eq!(merged.value("MERGED"), repo.head(BASE));
    assert_ne!(repo.head(BASE), before);
    assert!(repo.dir().join("fix.txt").exists());

    // Removing the label first would file a review item again: one call.
    repo.done("t1", &["bug"]);
    assert_eq!(repo.board()["summary"]["total"], 0);
    let got = next(&mut repo.server, json!({}));
    assert_eq!(got["state"], "ready", "{got}");
    assert_eq!(batch(&got), ["t3"], "{got}");
    // The other track still waits for its merge.
    assert_eq!(
        status_and_labels(&repo.get("t2")),
        ("review".to_string(), owned(&["awaiting-merge"]))
    );

    // The main track takes the fix before its next task.
    let updated = step(
        repo.dir(),
        "update-track",
        &[("WORKTREE", &main.to_string_lossy()), ("TARGET", BASE)],
    );
    assert_eq!(updated.code, 0, "{}", updated.out);
    assert!(main.join("fix.txt").exists());
}

/// FR-RMAP-021 AC12 and SPEC-RMAP-017 AC3: a conflict or a failing test suite
/// leaves the target on the commit it had, and the task keeps waiting.
#[test]
fn a_failed_merge_leaves_the_target_where_it_was() {
    let mut repo = Repo::new();
    task(
        &mut repo.server,
        "t1",
        &["PL-A-1"],
        json!({ "labels": ["bug"] }),
    );
    let bugs = repo.worktree(BUGS_TRACK);
    Repo::commit(&bugs, "app.txt", "bugs track\n");
    repo.await_merge("t1", vec!["bug"]);
    Repo::commit(repo.dir(), "app.txt", "base moved on\n");

    let before = repo.head(BASE);
    let merged = step(
        repo.dir(),
        "merge",
        &[("TARGET", BASE), ("BRANCH", BUGS_TRACK)],
    );
    assert_eq!(merged.code, CONFLICT, "{}", merged.out);
    assert!(merged.out.contains("app.txt"), "{}", merged.out);
    assert_eq!(repo.head(BASE), before);
    assert_eq!(repo.uncommitted(), "");

    // A merge that goes through but fails the suite is taken back.
    let other = repo.worktree(MAIN_TRACK);
    Repo::commit(&other, "broken", "x\n");
    let merged = step(
        repo.dir(),
        "merge",
        &[("TARGET", BASE), ("BRANCH", MAIN_TRACK)],
    );
    assert_eq!(merged.code, 0, "{}", merged.out);
    assert!(repo.dir().join("broken").exists(), "the suite would fail");
    std::fs::write(repo.dir().join("test-output.log"), "1 failed\n").expect("write");
    let undone = step(
        repo.dir(),
        "undo",
        &[
            ("TARGET", BASE),
            ("BEFORE", merged.value("BEFORE")),
            ("MERGED", merged.value("MERGED")),
        ],
    );
    assert_eq!(undone.code, 0, "{}", undone.out);
    assert_eq!(repo.head(BASE), before);
    assert!(!repo.dir().join("broken").exists());
    // What the suite wrote and git does not track stays.
    assert!(repo.dir().join("test-output.log").exists());
    assert_eq!(
        status_and_labels(&repo.get("t1")),
        ("review".to_string(), owned(&["bug", "awaiting-merge"]))
    );

    // After the same failure twice the task goes back, in one call.
    repo.server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t1", "status": "todo", "labels": ["bug"],
                          "notes_append": "merge failed: conflict in app.txt" } }),
    );
    assert_eq!(repo.board()["summary"]["total"], 0);
}

/// The merge and its undo never destroy work that is not committed.
#[test]
fn a_merge_stops_rather_than_touch_uncommitted_work() {
    let repo = Repo::new();
    let bugs = repo.worktree(BUGS_TRACK);
    Repo::commit(&bugs, "secret.env", "from the branch\n");
    let merge = [("TARGET", BASE), ("BRANCH", BUGS_TRACK)];
    let before = repo.head(BASE);

    // A change to a tracked file, then a new file.
    std::fs::write(repo.dir().join("app.txt"), "edited by the user\n").expect("write");
    let refused = step(repo.dir(), "merge", &merge);
    assert_eq!(refused.code, UNCOMMITTED, "{}", refused.out);
    git(repo.dir(), &["checkout", "--quiet", "--", "app.txt"]);
    std::fs::write(repo.dir().join("notes.txt"), "mine\n").expect("write");
    let refused = step(repo.dir(), "merge", &merge);
    assert_eq!(refused.code, UNCOMMITTED, "{}", refused.out);
    std::fs::remove_file(repo.dir().join("notes.txt")).expect("remove");

    // An ignored file that the branch would overwrite without a word.
    repo.sandbox.write("secret.env", "the user's secret\n");
    let refused = step(repo.dir(), "merge", &merge);
    assert_eq!(refused.code, IGNORED_FILE_IN_THE_WAY, "{}", refused.out);
    assert_eq!(repo.head(BASE), before);
    assert_eq!(
        std::fs::read_to_string(repo.dir().join("secret.env")).expect("read"),
        "the user's secret\n"
    );
    std::fs::remove_file(repo.dir().join("secret.env")).expect("remove");

    let merged = step(repo.dir(), "merge", &merge);
    assert_eq!(merged.code, 0, "{}", merged.out);
    let undo = [
        ("TARGET", BASE),
        ("BEFORE", merged.value("BEFORE")),
        ("MERGED", merged.value("MERGED")),
    ];

    // A tracked file changed after the merge: the undo stops.
    std::fs::write(repo.dir().join("app.txt"), "edited after the merge\n").expect("write");
    let refused = step(repo.dir(), "undo", &undo);
    assert_eq!(refused.code, UNCOMMITTED, "{}", refused.out);
    assert_eq!(repo.head(BASE), merged.value("MERGED"));
    assert_eq!(
        std::fs::read_to_string(repo.dir().join("app.txt")).expect("read"),
        "edited after the merge\n"
    );

    // A commit made after the merge is not thrown away.
    git(repo.dir(), &["commit", "--quiet", "-am", "after the merge"]);
    let after = repo.head(BASE);
    let refused = step(repo.dir(), "undo", &undo);
    assert_eq!(refused.code, TARGET_MOVED, "{}", refused.out);
    assert_eq!(repo.head(BASE), after);
}

/// A track worktree with uncommitted work, or in conflict with the target, is
/// left as it is.
#[test]
fn a_track_worktree_is_only_updated_when_that_is_safe() {
    let repo = Repo::new();
    let bugs = repo.worktree(BUGS_TRACK);
    let worktree = bugs.to_string_lossy().into_owned();
    let variables = [("WORKTREE", worktree.as_str()), ("TARGET", BASE)];

    std::fs::write(bugs.join("app.txt"), "half done\n").expect("write");
    let refused = step(repo.dir(), "update-track", &variables);
    assert_eq!(refused.code, UNCOMMITTED, "{}", refused.out);
    git(&bugs, &["commit", "--quiet", "-am", "track change"]);

    Repo::commit(repo.dir(), "app.txt", "target change\n");
    let before = git(&bugs, &["rev-parse", "HEAD"]);
    let conflict = step(repo.dir(), "update-track", &variables);
    assert_eq!(conflict.code, CONFLICT, "{}", conflict.out);
    assert_eq!(git(&bugs, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&bugs, &["status", "--porcelain"]), "");
}

/// FR-RMAP-021 AC11: what counts as a default branch, where the merge always
/// needs its own approval.
#[test]
fn main_master_and_the_head_of_a_remote_are_default_branches() {
    let repo = Repo::new();
    let judged = |target: &str| {
        let run = step(repo.dir(), "default-branch", &[("TARGET", target)]);
        assert_eq!(run.code, 0, "{}", run.out);
        run.out.trim().to_string()
    };
    assert_eq!(judged("main"), "default");
    assert_eq!(judged("master"), "default");
    assert_eq!(judged(BASE), "not-default");
    assert_eq!(judged("trunk"), "not-default");
    git(
        repo.dir(),
        &["update-ref", "refs/remotes/upstream/trunk", "HEAD"],
    );
    git(
        repo.dir(),
        &[
            "symbolic-ref",
            "refs/remotes/upstream/HEAD",
            "refs/remotes/upstream/trunk",
        ],
    );
    assert_eq!(judged("trunk"), "default");
    git(repo.dir(), &["config", "init.defaultBranch", BASE]);
    assert_eq!(judged(BASE), "default");
}

/// Work that the track has not committed would be missing from the merge, and
/// its task would be set `done` all the same.
#[test]
fn a_merge_waits_for_the_track_to_commit_its_work() {
    let repo = Repo::new();
    let bugs = repo.worktree(BUGS_TRACK);
    Repo::commit(&bugs, "fix.txt", "half of the fix\n");
    std::fs::write(bugs.join("rest.txt"), "the other half\n").expect("write");
    let merge = [("TARGET", BASE), ("BRANCH", BUGS_TRACK)];
    let before = repo.head(BASE);

    let refused = step(repo.dir(), "merge", &merge);
    assert_eq!(refused.code, UNCOMMITTED_ON_THE_TRACK, "{}", refused.out);
    assert!(refused.out.contains("rest.txt"), "{}", refused.out);
    assert_eq!(repo.head(BASE), before);

    git(&bugs, &["add", "rest.txt"]);
    git(&bugs, &["commit", "--quiet", "-m", "rest"]);
    let merged = step(repo.dir(), "merge", &merge);
    assert_eq!(merged.code, 0, "{}", merged.out);
}

/// The steps work on the whole repository wherever in it they are run.
#[test]
fn a_merge_run_from_a_subdirectory_still_sees_the_whole_tree() {
    let repo = Repo::new();
    let bugs = repo.worktree(BUGS_TRACK);
    Repo::commit(&bugs, "secret.env", "from the branch\n");
    repo.sandbox.write("secret.env", "the user's secret\n");
    repo.sandbox.write("src/.keep", "");
    git(repo.dir(), &["add", "src/.keep"]);
    git(repo.dir(), &["commit", "--quiet", "-m", "src"]);
    let subdirectory = repo.dir().join("src");
    let merge = [("TARGET", BASE), ("BRANCH", BUGS_TRACK)];

    let refused = step(&subdirectory, "merge", &merge);
    assert_eq!(refused.code, IGNORED_FILE_IN_THE_WAY, "{}", refused.out);
    std::fs::remove_file(repo.dir().join("secret.env")).expect("remove");
    std::fs::write(repo.dir().join("app.txt"), "edited\n").expect("write");
    let refused = step(&subdirectory, "merge", &merge);
    assert_eq!(refused.code, UNCOMMITTED, "{}", refused.out);
}

/// The Codex version states the same git steps, so what is proven here holds
/// for it too.
#[test]
fn the_codex_version_runs_the_same_git_steps() {
    for name in ["default-branch", "update-track", "merge", "undo"] {
        assert_eq!(git_step_of(CODEX_PROCEDURE, name), git_step(name), "{name}");
    }
}

/// `git switch` overwrites ignored files unless told not to, the switch back
/// after the merge included.
#[test]
fn every_switch_of_the_procedure_keeps_ignored_files() {
    for file in [PROCEDURE, CODEX_PROCEDURE] {
        let text = document(file);
        let switches: Vec<&str> = text.split("git switch").skip(1).collect();
        assert!(switches.len() >= 2, "{file}: the merge and the switch back");
        for after in switches {
            let command = after.split(['\n', '`']).next().unwrap_or_default();
            assert!(
                command.contains("--no-overwrite-ignore"),
                "{file}: git switch{command}"
            );
        }
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read")
}

/// The primary worktree can be on another branch than the target, so the step
/// switches first: that must not overwrite an ignored file either.
#[test]
fn switching_to_the_target_keeps_an_ignored_file() {
    let repo = Repo::new();
    Repo::commit(repo.dir(), "secret.env", "tracked on the target\n");
    let bugs = repo.worktree(BUGS_TRACK);
    Repo::commit(&bugs, "fix.txt", "fixed\n");
    git(repo.dir(), &["switch", "--quiet", "main"]);
    repo.sandbox.write("secret.env", "the user's secret\n");
    let before = repo.head(BASE);

    let refused = step(
        repo.dir(),
        "merge",
        &[("TARGET", BASE), ("BRANCH", BUGS_TRACK)],
    );
    assert_ne!(refused.code, 0, "{}", refused.out);
    assert_eq!(read(&repo.dir().join("secret.env")), "the user's secret\n");
    assert_eq!(git(repo.dir(), &["branch", "--show-current"]), "main");
    assert_eq!(repo.head(BASE), before);
}

#[test]
fn updating_a_track_keeps_an_ignored_file_of_its_worktree() {
    let repo = Repo::new();
    let bugs = repo.worktree(BUGS_TRACK);
    Repo::commit(repo.dir(), "secret.env", "tracked on the target\n");
    std::fs::write(bugs.join("secret.env"), "the user's secret\n").expect("write");
    let before = git(&bugs, &["rev-parse", "HEAD"]);

    let refused = step(
        repo.dir(),
        "update-track",
        &[("WORKTREE", &bugs.to_string_lossy()), ("TARGET", BASE)],
    );
    assert_eq!(refused.code, IGNORED_FILE_IN_THE_WAY, "{}", refused.out);
    assert!(refused.out.contains("secret.env"), "{}", refused.out);
    assert_eq!(read(&bugs.join("secret.env")), "the user's secret\n");
    assert_eq!(git(&bugs, &["rev-parse", "HEAD"]), before);
}

/// A file that one side stopped tracking and the other left alone is not
/// written by the merge, so it is no reason to stop.
#[test]
fn a_file_the_track_stopped_tracking_does_not_stop_its_update() {
    let repo = Repo::new();
    Repo::commit(repo.dir(), "secret.env", "tracked\n");
    let bugs = repo.worktree(BUGS_TRACK);
    git(&bugs, &["rm", "--quiet", "--cached", "secret.env"]);
    git(&bugs, &["commit", "--quiet", "-m", "stop tracking"]);
    Repo::commit(repo.dir(), "app.txt", "target moved on\n");

    let updated = step(
        repo.dir(),
        "update-track",
        &[("WORKTREE", &bugs.to_string_lossy()), ("TARGET", BASE)],
    );
    assert_eq!(updated.code, 0, "{}", updated.out);
    assert_eq!(read(&bugs.join("secret.env")), "tracked\n");
    assert_eq!(read(&bugs.join("app.txt")), "target moved on\n");
}

/// git removes an ignored file without a word when its directory turns into a
/// file.
#[test]
fn a_directory_turned_into_a_file_keeps_its_ignored_files() {
    let repo = Repo::new();
    std::fs::create_dir(repo.dir().join("conf")).expect("dir");
    Repo::commit(repo.dir(), "conf/a", "a\n");
    let bugs = repo.worktree(BUGS_TRACK);
    git(&bugs, &["rm", "--quiet", "-r", "conf"]);
    Repo::commit(&bugs, "conf", "now a file\n");
    repo.sandbox.write("conf/secret.env", "the user's secret\n");
    let before = repo.head(BASE);

    let refused = step(
        repo.dir(),
        "merge",
        &[("TARGET", BASE), ("BRANCH", BUGS_TRACK)],
    );
    assert_eq!(refused.code, IGNORED_FILE_IN_THE_WAY, "{}", refused.out);
    assert_eq!(
        read(&repo.dir().join("conf/secret.env")),
        "the user's secret\n"
    );
    assert_eq!(repo.head(BASE), before);
}

/// `git reset --keep` overwrites an ignored file, so the undo looks first.
#[test]
fn an_undo_keeps_an_ignored_file_made_after_the_merge() {
    let repo = Repo::new();
    Repo::commit(repo.dir(), "secret.env", "tracked\n");
    let bugs = repo.worktree(BUGS_TRACK);
    git(&bugs, &["rm", "--quiet", "secret.env"]);
    git(&bugs, &["commit", "--quiet", "-m", "remove"]);
    let merged = step(
        repo.dir(),
        "merge",
        &[("TARGET", BASE), ("BRANCH", BUGS_TRACK)],
    );
    assert_eq!(merged.code, 0, "{}", merged.out);
    repo.sandbox.write("secret.env", "the user's secret\n");

    let refused = step(
        repo.dir(),
        "undo",
        &[
            ("TARGET", BASE),
            ("BEFORE", merged.value("BEFORE")),
            ("MERGED", merged.value("MERGED")),
        ],
    );
    assert_eq!(refused.code, IGNORED_FILE_IN_THE_WAY, "{}", refused.out);
    assert_eq!(read(&repo.dir().join("secret.env")), "the user's secret\n");
    assert_eq!(repo.head(BASE), merged.value("MERGED"));
}

/// `git remote add` records no HEAD of the remote: the step asks the remote,
/// and counts a remote that does not tell as a reason to ask the user.
#[test]
fn a_remote_without_a_recorded_head_is_asked_for_its_default_branch() {
    let repo = Repo::new();
    let server = repo
        .sandbox
        .project
        .parent()
        .expect("parent")
        .join("server");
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
    let judged = |target: &str| {
        let run = step(repo.dir(), "default-branch", &[("TARGET", target)]);
        assert_eq!(run.code, 0, "{}", run.out);
        // What a remote that does not answer printed comes with the verdict.
        run.out
            .lines()
            .find(|line| *line == "default" || *line == "not-default")
            .unwrap_or_else(|| panic!("no verdict: {}", run.out))
            .to_string()
    };
    assert_eq!(judged("trunk"), "default");
    assert_eq!(judged(BASE), "not-default");

    git(
        repo.dir(),
        &["remote", "set-url", "origin", "/nowhere/at/all"],
    );
    assert_eq!(judged(BASE), "default");
}
