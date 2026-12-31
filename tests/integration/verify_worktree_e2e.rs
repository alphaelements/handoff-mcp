//! `handoff-mcp verify` in linked git worktrees, with the real binary
//! (FR-V0540-007; SPEC-VFY-006, 007, 008 and 010).
#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{git, CliOutput, Sandbox};

/// Ends a wait for something another process does.
const PATIENCE: Duration = crate::support::wait::ANSWER;

/// A project in a git repository on the branch `work`, with `[commands]` as
/// given.
fn project(commands: &str) -> Sandbox {
    let sandbox = Sandbox::initialized(commands);
    sandbox.write(
        ".gitignore",
        "/.handoff\n/.claude/\nnode_modules/\n.venv/\n/package-lock.json\n/Cargo.lock\n__pycache__/\n/only-here\n",
    );
    sandbox.write("src/a.txt", "primary\n");
    sandbox.git(&["init", "-q", "."]);
    sandbox.git(&["checkout", "-q", "-b", "work"]);
    commit(&sandbox.project);
    sandbox
}

fn commit(dir: &Path) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "x"]);
}

/// A worktree where the agent runtime makes them, on a branch of its own.
fn worktree(sandbox: &Sandbox, name: &str) -> PathBuf {
    let path = sandbox.project.join(".claude/worktrees").join(name);
    sandbox.git(&[
        "worktree",
        "add",
        "-q",
        path.to_str().unwrap(),
        "-b",
        name,
        "work",
    ]);
    path
}

/// The binary in `dir`, without what the developer's shell says about build
/// tools and their caches.
fn command(sandbox: &Sandbox, dir: &Path, args: &[&str]) -> Command {
    let mut command = sandbox.command();
    let developer = std::env::var_os("HOME").map(PathBuf::from);
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| developer.map(|home| home.join(".rustup")));
    if let Some(rustup) = rustup {
        command.env("RUSTUP_HOME", rustup);
    }
    command
        .current_dir(dir)
        .env("CARGO_HOME", sandbox.home.join(".cargo"))
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env("npm_config_cache", sandbox.home.join(".npm"))
        .env("npm_config_update_notifier", "false")
        .args(args);
    command
}

fn at(sandbox: &Sandbox, dir: &Path, args: &[&str]) -> CliOutput {
    Sandbox::output(&mut command(sandbox, dir, args))
}

/// Runs a command in `dir`, which has to pass, and returns its record.
fn passed(sandbox: &Sandbox, dir: &Path, name: &str) -> Value {
    let output = at(sandbox, dir, &["verify", "run", name]);
    assert_eq!(output.code, 0, "{}{}", output.stdout, output.stderr);
    output.json()
}

fn said(record: &Value) -> &str {
    record["output_tail"].as_str().unwrap()
}

fn start(sandbox: &Sandbox, dir: &Path, name: &str) -> Child {
    spawn(command(sandbox, dir, &["verify", "run", name]))
}

fn spawn(mut command: Command) -> Child {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// The record a started run printed.
fn finished(child: Child) -> Value {
    let output = child.wait_with_output().unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "no record ({e}): {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

/// Where the binary keeps the slot directories of the sandbox. macOS has no
/// variable for the cache directory: it is below `HOME`.
fn cache(sandbox: &Sandbox) -> PathBuf {
    if cfg!(target_os = "macos") {
        sandbox.home.join("Library/Caches/handoff-mcp/verify")
    } else {
        sandbox.base().join("cache/handoff-mcp/verify")
    }
}

/// The slot directories of the sandbox's cache, `<project>/<number>`.
fn slot_dirs(sandbox: &Sandbox) -> Vec<PathBuf> {
    let base = cache(sandbox);
    let list = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|entries| entries.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default()
    };
    let mut dirs: Vec<PathBuf> = list(&base).iter().flat_map(|p| list(p)).collect();
    dirs.sort();
    dirs
}

fn slot_numbers(sandbox: &Sandbox) -> Vec<u64> {
    let text = std::fs::read(sandbox.handoff().join("verify/slots.json")).unwrap();
    let table: Value = serde_json::from_slice(&text).unwrap();
    let mut numbers: Vec<u64> = table["slots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["slot"].as_u64().unwrap())
        .collect();
    numbers.sort_unstable();
    numbers
}

/// Whether `tool` answers; else the test says that it was skipped.
fn installed(tool: &str, args: &[&str]) -> bool {
    let answers = Command::new(tool)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|output| output.status.success());
    if !answers {
        eprintln!("SKIPPED: `{tool} {}` does not work here", args.join(" "));
    }
    answers
}

fn lines(path: &Path) -> usize {
    std::fs::read_to_string(path).map_or(0, |text| text.lines().count())
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Puts `from` in place of `to` in the config of the sandbox.
fn reconfigure(sandbox: &Sandbox, from: &str, to: &str) {
    let path = sandbox.handoff().join("config.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains(from), "{from} is not in {text}");
    std::fs::write(path, text.replace(from, to)).unwrap();
}

// ---- the samples: each worktree tests its own code --------------------------

#[test]
fn cargo_worktrees_build_apart_and_test_their_own_code() {
    if !installed("cargo", &["--version"]) {
        return;
    }
    let sandbox = project("");
    let shared = sandbox.base().join("shared-target");
    sandbox.append_config(&format!(
        "[commands]\ntest = \"cargo test --offline --quiet --lib -- --nocapture\"\n\n\
         [commands.env]\nCARGO_TARGET_DIR = \"{}\"\n\n\
         [commands.worktree_env]\nCARGO_TARGET_DIR = \"{{slot_dir}}/target\"\n",
        shared.display()
    ));
    let code = |who: &str| {
        format!(
            "pub fn who() -> &'static str {{ \"{who}\" }}\n\
             #[cfg(test)]\nmod t {{\n    #[test]\n    fn say() {{ println!(\"code of {{}}\", super::who()); }}\n}}\n"
        )
    };
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    sandbox.write("src/lib.rs", &code("primary"));
    commit(&sandbox.project);
    let (a, b) = (worktree(&sandbox, "a"), worktree(&sandbox, "b"));
    std::fs::write(a.join("src/lib.rs"), code("a")).unwrap();
    std::fs::write(b.join("src/lib.rs"), code("b")).unwrap();

    let isolation = at(&sandbox, &sandbox.project, &["verify", "isolation"]);
    assert_eq!(isolation.json()["verdict"], "separate");

    let runs = [start(&sandbox, &a, "test"), start(&sandbox, &b, "test")];
    let [first, second] = runs.map(finished);
    assert!(said(&first).contains("code of a"), "{first}");
    assert!(said(&second).contains("code of b"), "{second}");
    assert_eq!(first["env"], json!(["CARGO_TARGET_DIR"]));
    assert_eq!(slot_numbers(&sandbox), [1, 2]);
    let dirs = slot_dirs(&sandbox);
    assert_eq!(dirs.len(), 2);
    assert!(dirs.iter().all(|dir| dir.join("target/debug").is_dir()));
    assert!(!shared.exists(), "no worktree used the shared directory");
    // The primary tree keeps what it had.
    let primary = passed(&sandbox, &sandbox.project, "test");
    assert!(said(&primary).contains("code of primary"), "{primary}");
    assert!(shared.join("debug").is_dir());
}

#[test]
fn an_npm_monorepo_worktree_tests_its_own_packages_once_set_up() {
    if !installed("node", &["--version"]) || !installed("npm", &["--version"]) {
        return;
    }
    let install = "npm install --offline --no-audit --no-fund";
    let sandbox = project("[commands]\ntest = \"node packages/app/test.js\"\n");
    sandbox.write(
        "package.json",
        r#"{"name":"mono","version":"1.0.0","private":true,"workspaces":["packages/*"]}"#,
    );
    sandbox.write(
        "packages/lib/package.json",
        r#"{"name":"@sample/lib","version":"1.0.0","main":"index.js"}"#,
    );
    sandbox.write(
        "packages/lib/index.js",
        "module.exports = () => 'primary';\n",
    );
    sandbox.write(
        "packages/app/package.json",
        r#"{"name":"@sample/app","version":"1.0.0","dependencies":{"@sample/lib":"1.0.0"}}"#,
    );
    sandbox.write(
        "packages/app/test.js",
        "console.log('code of ' + require('@sample/lib')());\n",
    );
    commit(&sandbox.project);
    let mut npm = Command::new("sh");
    npm.args(["-c", install])
        .current_dir(&sandbox.project)
        .env("HOME", &sandbox.home)
        .env("npm_config_cache", sandbox.home.join(".npm"))
        .env("npm_config_update_notifier", "false");
    let installed = Sandbox::output(&mut npm);
    assert_eq!(installed.code, 0, "{}", installed.stderr);

    let (a, b) = (worktree(&sandbox, "a"), worktree(&sandbox, "b"));
    for (tree, who) in [(&a, "a"), (&b, "b")] {
        let code = format!("module.exports = () => '{who}';\n");
        std::fs::write(tree.join("packages/lib/index.js"), code).unwrap();
    }
    // Without the setup node finds the packages of the tree around it.
    assert_eq!(said(&passed(&sandbox, &a, "test")), "code of primary");

    sandbox.append_config(&format!("worktree_setup = \"{install}\"\n"));
    for (tree, who) in [(&a, "a"), (&b, "b")] {
        let record = passed(&sandbox, tree, "test");
        assert_eq!(said(&record), format!("code of {who}"));
    }
}

/// A PEP 517 backend that needs nothing: an editable install is a `.pth` file.
const BACKEND: &str = r#"import base64, hashlib, os, zipfile

DIST = "sample-0.1.0.dist-info"


def build_editable(wheel_directory, config_settings=None, metadata_directory=None):
    here = os.path.dirname(os.path.abspath(__file__))
    files = {
        "_sample.pth": os.path.join(here, "src") + "\n",
        DIST + "/METADATA": "Metadata-Version: 2.1\nName: sample\nVersion: 0.1.0\n",
        DIST + "/WHEEL": "Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
    }
    name = "sample-0.1.0-py3-none-any.whl"
    record = []
    with zipfile.ZipFile(os.path.join(wheel_directory, name), "w") as wheel:
        for path, text in files.items():
            data = text.encode()
            wheel.writestr(path, data)
            digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=")
            record.append("%s,sha256=%s,%d" % (path, digest.decode(), len(data)))
        record.append(DIST + "/RECORD,,")
        wheel.writestr(DIST + "/RECORD", "\n".join(record) + "\n")
    return name
"#;

#[test]
fn a_python_worktree_imports_its_own_editable_install() {
    if !installed("python3", &["-c", "import venv, ensurepip"]) {
        return;
    }
    let sandbox = project(
        "[commands]\ntest = \"\\\"$VENV/bin/python\\\" -B test.py\"\n\
         worktree_setup = \"python3 -m venv \\\"$VENV\\\" && \\\"$VENV/bin/python\\\" -m pip install -q --no-index --no-build-isolation -e .\"\n\n\
         [commands.env]\nVENV = \".venv\"\n\n\
         [commands.worktree_env]\nVENV = \"{slot_dir}/venv\"\n",
    );
    sandbox.write(
        "pyproject.toml",
        "[build-system]\nrequires = []\nbuild-backend = \"backend\"\nbackend-path = [\".\"]\n\n\
         [project]\nname = \"sample\"\nversion = \"0.1.0\"\n",
    );
    sandbox.write("backend.py", BACKEND);
    sandbox.write("src/sample.py", "WHO = 'primary'\n");
    sandbox.write("test.py", "import sample\nprint('code of', sample.WHO)\n");
    commit(&sandbox.project);
    // What the user of the primary tree has done by hand.
    let mut install = Command::new("sh");
    install
        .args(["-c", "python3 -m venv .venv && .venv/bin/python -m pip install -q --no-index --no-build-isolation -e ."])
        .current_dir(&sandbox.project)
        .env("HOME", &sandbox.home);
    let install = Sandbox::output(&mut install);
    assert_eq!(install.code, 0, "{}", install.stderr);

    let (a, b) = (worktree(&sandbox, "a"), worktree(&sandbox, "b"));
    std::fs::write(a.join("src/sample.py"), "WHO = 'a'\n").unwrap();
    std::fs::write(b.join("src/sample.py"), "WHO = 'b'\n").unwrap();

    let runs = [start(&sandbox, &a, "test"), start(&sandbox, &b, "test")];
    let [first, second] = runs.map(finished);
    assert_eq!(said(&first), "code of a", "{first}");
    assert_eq!(said(&second), "code of b", "{second}");
    let primary = passed(&sandbox, &sandbox.project, "test");
    assert_eq!(said(&primary), "code of primary", "{primary}");
}

// ---- slots and variables ------------------------------------------------------

// SPEC-VFY-006 AC2, SPEC-VFY-007 AC3
#[test]
fn the_primary_tree_uses_neither_the_variables_nor_the_setup() {
    let sandbox = project(
        "[commands]\ntest = \"echo \\\"[$SLOT]\\\"\"\nworktree_setup = \"touch setup-ran\"\n\n\
         [commands.worktree_env]\nSLOT = \"{slot}\"\n",
    );
    let record = passed(&sandbox, &sandbox.project, "test");
    assert_eq!(said(&record), "[]");
    assert_eq!(record["env"], json!([]));
    assert!(!sandbox.project.join("setup-ran").exists());
    assert!(!sandbox.handoff().join("verify/slots.json").exists());
    assert!(!cache(&sandbox).exists());
    let refused = at(
        &sandbox,
        &sandbox.project,
        &["verify", "run", "worktree_setup"],
    );
    assert_eq!(refused.code, 2, "{}", refused.stdout);
    assert!(!sandbox.project.join("setup-ran").exists());
}

#[test]
fn the_variables_say_which_slot_where_its_directory_and_the_worktree_are() {
    let sandbox = project(
        "[commands]\ntest = \"echo \\\"$ALL\\\"; echo $SAME\"\n\n\
         [commands.env]\nSAME = \"env\"\n\n\
         [commands.worktree_env]\nALL = \"{slot}|{slot_dir}|{worktree}\"\nSAME = \"worktree\"\n",
    );
    let a = worktree(&sandbox, "a");
    let record = passed(&sandbox, &a, "test");
    let dirs = slot_dirs(&sandbox);
    let real =
        |path: &Path| handoff_mcp::storage::paths::canonicalize(path).expect("canonical path");
    assert_eq!(
        said(&record),
        format!("1|{}|{}\nworktree", real(&dirs[0]).display(), a.display())
    );
    assert_eq!(record["env"], json!(["ALL", "SAME"]));
    assert!(dirs[0].starts_with(cache(&sandbox)));
    assert_eq!(passed(&sandbox, &a, "test")["output_tail"], said(&record));
}

// SPEC-VFY-006 AC1
#[test]
fn worktrees_that_start_at_the_same_time_get_different_slots() {
    let sandbox = project(
        "[commands]\ntest = \"echo $SLOT\"\n\n[commands.worktree_env]\nSLOT = \"{slot}\"\n",
    );
    let trees: Vec<PathBuf> = (0..5)
        .map(|i| worktree(&sandbox, &format!("w{i}")))
        .collect();
    let runs: Vec<Child> = trees
        .iter()
        .map(|tree| start(&sandbox, tree, "test"))
        .collect();
    let mut slots: Vec<String> = runs
        .into_iter()
        .map(|run| said(&finished(run)).to_string())
        .collect();
    slots.sort();
    assert_eq!(slots, ["1", "2", "3", "4", "5"]);
    assert_eq!(slot_numbers(&sandbox), [1, 2, 3, 4, 5]);
}

#[test]
fn a_change_of_the_worktree_variables_is_about_linked_worktrees_only() {
    let sandbox =
        project("[commands]\ntest = \"true\"\n\n[commands.worktree_env]\nA = \"one-{slot}\"\n");
    let a = worktree(&sandbox, "a");
    passed(&sandbox, &a, "test");
    passed(&sandbox, &sandbox.project, "test");
    let status = |dir: &Path| at(&sandbox, dir, &["verify", "status", "test"]);
    assert_eq!((status(&a).code, status(&sandbox.project).code), (0, 0));

    reconfigure(&sandbox, "one-{slot}", "two-{slot}");
    let linked = status(&a).json();
    assert_eq!(linked["commands"][0]["state"], "stale");
    assert_eq!(linked["commands"][0]["reasons"], json!(["command_changed"]));
    assert_eq!(status(&sandbox.project).code, 0);
}

// SPEC-VFY-006 AC4
#[test]
fn an_unknown_placeholder_is_warned_about_and_nothing_starts() {
    let sandbox = project("[commands]\ntest = \"touch ran\"\n");
    let a = worktree(&sandbox, "a");
    let mut server = sandbox.server();
    let mut save = |updates: Value| {
        let answer = server.request(
            "tools/call",
            json!({ "name": "handoff_update_config",
                    "arguments": { "project_dir": sandbox.project, "updates": updates } }),
        );
        answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let reply = save(json!({ "commands.worktree_env.OUT": "{slotdir}/x" }));
    assert!(reply.contains("Warning [INVALID_WORKTREE_ENV]"), "{reply}");

    let output = at(&sandbox, &a, &["verify", "run", "test"]);
    assert_eq!(output.code, 2, "{}", output.stdout);
    assert!(
        output.json()["error"]
            .as_str()
            .unwrap()
            .contains("{slotdir}"),
        "{}",
        output.stdout
    );
    assert!(!a.join("ran").exists());
    assert!(!sandbox.handoff().join("verify/runs.jsonl").exists());
    assert!(!sandbox.handoff().join("verify/slots.json").exists());

    let reply = save(json!({
        "commands.worktree_env.OUT": "{slot_dir}/x",
        "commands.worktree_setup": "true",
        "commands.worktree_parallel": false,
    }));
    assert!(!reply.contains("Warning"), "{reply}");
    let isolation = at(&sandbox, &a, &["verify", "isolation"]).json();
    assert_eq!(isolation["reasons"][0]["source"], "declared");
}

// ---- setup -----------------------------------------------------------------------

/// A project whose setup writes a line to `log`, outside the tree, and then
/// does `rest`.
fn with_setup(rest: &str) -> (Sandbox, PathBuf, PathBuf) {
    let sandbox = project("");
    let log = sandbox.base().join("setup.log");
    sandbox.append_config(&format!(
        "[commands]\ntest = \"true\"\nworktree_setup = \"echo ran >> '{}'; {rest}\"\n",
        log.display()
    ));
    let tree = worktree(&sandbox, "a");
    (sandbox, tree, log)
}

// SPEC-VFY-007 AC1
#[test]
fn the_setup_runs_once_until_its_definition_changes() {
    let (sandbox, a, log) = with_setup("true");
    passed(&sandbox, &a, "test");
    passed(&sandbox, &a, "test");
    assert_eq!(lines(&log), 1);
    std::fs::write(a.join("src/a.txt"), "edited\n").unwrap();
    passed(&sandbox, &a, "test");
    assert_eq!(lines(&log), 1, "a change of the files does not repeat it");
    // Its record holds although the files changed since.
    let status = at(&sandbox, &a, &["verify", "status"]);
    assert_eq!(status.code, 0, "{}", status.stdout);
    assert_eq!(status.json()["commands"][1]["command"], "worktree_setup");

    let record = passed(&sandbox, &a, "worktree_setup");
    assert_eq!(record["command"], "worktree_setup");
    assert_eq!(lines(&log), 2);
    passed(&sandbox, &a, "test");
    assert_eq!(lines(&log), 2);

    reconfigure(&sandbox, "; true", "; true ");
    passed(&sandbox, &a, "test");
    assert_eq!(lines(&log), 3);
    // Another worktree at the same path is not prepared.
    sandbox.git(&["worktree", "remove", "--force", a.to_str().unwrap()]);
    sandbox.git(&["branch", "-q", "-D", "a"]);
    passed(&sandbox, &worktree(&sandbox, "a"), "test");
    assert_eq!(lines(&log), 4);
}

#[test]
fn the_setup_runs_again_when_the_slot_directory_it_filled_is_gone() {
    let (sandbox, a, log) = with_setup("true");
    sandbox.append_config("[commands.worktree_env]\nOUT = \"{slot_dir}/out\"\n");
    passed(&sandbox, &a, "test");
    passed(&sandbox, &a, "test");
    assert_eq!(lines(&log), 1);
    std::fs::remove_dir_all(&slot_dirs(&sandbox)[0]).unwrap();
    passed(&sandbox, &a, "test");
    assert_eq!(lines(&log), 2);
}

// SPEC-VFY-007 AC2
#[test]
fn a_failing_setup_keeps_the_command_from_starting() {
    let (sandbox, a, log) = with_setup("true");
    sandbox.append_config("lint = \"true\"\n");
    reconfigure(&sandbox, "test = \"true\"", "test = \"touch test-ran\"");
    passed(&sandbox, &a, "test");
    std::fs::remove_file(a.join("test-ran")).unwrap();

    reconfigure(&sandbox, "; true", "; echo broken-deps; exit 7");
    let output = at(&sandbox, &a, &["verify", "run", "test"]);
    assert_eq!(output.code, 2, "{}", output.stdout);
    let record = output.json();
    assert_eq!(record["status"], "error");
    assert_eq!(record["command"], "test");
    let error = record["error"].as_str().unwrap();
    assert!(
        error.contains("worktree_setup failed") && error.contains("exit code 7"),
        "{error}"
    );
    assert!(error.contains("broken-deps"), "{error}");
    assert!(!a.join("test-ran").exists());
    // The older pass does not go on counting.
    let status = at(&sandbox, &a, &["verify", "status", "test"]);
    assert_eq!(status.code, 1, "{}", status.stdout);
    // And the next run tries again.
    at(&sandbox, &a, &["verify", "run", "test"]);
    assert_eq!(lines(&log), 3);
}

/// A setup that stays until the file `go` appears.
fn held_setup(end: &str) -> (Sandbox, PathBuf, PathBuf, PathBuf) {
    let (sandbox, a, log) = with_setup("true");
    let go = sandbox.base().join("go");
    reconfigure(
        &sandbox,
        "; true",
        &format!(
            "; while [ ! -e '{}' ]; do sleep 0.02; done; {end}",
            go.display()
        ),
    );
    (sandbox, a, log, go)
}

/// Starts a run and returns once it says that it waits for another one.
fn start_waiting(sandbox: &Sandbox, dir: &Path) -> (Child, std::thread::JoinHandle<()>) {
    let (child, rest, line) = start_and_read_a_line(sandbox, dir);
    assert!(line.contains("waiting for another run"), "{line}");
    (child, rest)
}

/// Starts a run and returns the first line of what it says on stderr as well.
fn start_and_read_a_line(
    sandbox: &Sandbox,
    dir: &Path,
) -> (Child, std::thread::JoinHandle<()>, String) {
    let mut child = start(sandbox, dir, "test");
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    let rest = std::thread::spawn(move || {
        std::io::copy(&mut stderr, &mut std::io::sink()).unwrap();
    });
    (child, rest, line)
}

#[test]
fn runs_in_one_worktree_at_the_same_time_set_it_up_once() {
    for (end, status) in [("true", "passed"), ("exit 1", "error")] {
        let (sandbox, a, log, go) = held_setup(end);
        let first = start(&sandbox, &a, "test");
        wait_until("the setup did not start", || lines(&log) == 1);
        let (second, rest) = start_waiting(&sandbox, &a);
        std::fs::write(&go, "").unwrap();
        assert_eq!(finished(first)["status"], status);
        assert_eq!(finished(second)["status"], status);
        rest.join().unwrap();
        assert_eq!(lines(&log), 1, "{end}");
    }
}

#[test]
fn a_wait_for_the_setup_ends_when_its_owner_dies() {
    let (sandbox, a, log, go) = held_setup("true");
    let mut first = start(&sandbox, &a, "test");
    wait_until("the setup did not start", || lines(&log) == 1);
    let (second, rest) = start_waiting(&sandbox, &a);
    first.kill().unwrap();
    first.wait().unwrap();
    wait_until("the waiting run did not take over", || lines(&log) == 2);
    // Also ends the command the killed run left.
    std::fs::write(&go, "").unwrap();
    assert_eq!(finished(second)["status"], "passed");
    rest.join().unwrap();
}

/// Runs `test` with a time limit, which has to be hit.
fn timed_out(sandbox: &Sandbox, dir: &Path, seconds: &str) -> Value {
    let output = at(
        sandbox,
        dir,
        &["verify", "run", "test", "--timeout", seconds],
    );
    assert_eq!(output.code, 3, "{}{}", output.stdout, output.stderr);
    let record = output.json();
    assert_eq!(record["status"], "timed_out");
    record
}

// SPEC-VFY-002: the limit is for the whole run.
#[test]
fn the_time_the_setup_takes_counts_against_the_limit() {
    // Each fits by itself; both together do not. Where the setup alone runs out
    // of time, the machine is too loaded for these times and gets longer ones.
    for scale in [1, 5, 20] {
        let (sandbox, a, log) = with_setup(&format!("sleep {}", 2 * scale));
        let test = format!("test = \"sleep {}\"", 4 * scale);
        reconfigure(&sandbox, "test = \"true\"", &test);
        let limit = (5 * scale).to_string();
        let output = at(
            &sandbox,
            &a,
            &["verify", "run", "test", "--timeout", &limit],
        );
        if output.json()["status"] == "error" && scale < 20 {
            continue;
        }
        assert_eq!(output.code, 3, "{}{}", output.stdout, output.stderr);
        assert_eq!(output.json()["status"], "timed_out");
        assert_eq!(lines(&log), 1);
        return;
    }
}

#[test]
fn a_wait_for_the_setup_of_another_run_ends_at_the_time_limit() {
    let (sandbox, a, log, go) = held_setup("true");
    reconfigure(&sandbox, "test = \"true\"", "test = \"echo x >> test-ran\"");
    // Its own limit, so that a wait without an end fails here instead of hanging.
    let holder = ["verify", "run", "test", "--timeout", "600"];
    let first = spawn(command(&sandbox, &a, &holder));
    wait_until("the setup did not start", || lines(&log) == 1);

    let record = timed_out(&sandbox, &a, "1");
    let error = record["error"].as_str().unwrap();
    assert!(error.contains("waiting for another run"), "{error}");
    assert!(!a.join("test-ran").exists());
    let prepare = ["verify", "run", "worktree_setup", "--timeout", "1"];
    let refused = at(&sandbox, &a, &prepare);
    assert_eq!(refused.code, 2, "{}", refused.stdout);
    assert_eq!(lines(&log), 1);

    std::fs::write(&go, "").unwrap();
    assert_eq!(finished(first)["status"], "passed");
}

#[test]
fn a_setup_that_ran_out_of_time_is_tried_again_by_a_waiting_run() {
    // The second run has to come while the first one still has time.
    for seconds in ["3", "20", "90"] {
        let (sandbox, a, log, go) = held_setup("true");
        let limited = ["verify", "run", "test", "--timeout", seconds];
        let mut first = spawn(command(&sandbox, &a, &limited));
        let start = Instant::now();
        while lines(&log) == 0 && first.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < PATIENCE, "the setup did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let (second, rest, line) = start_and_read_a_line(&sandbox, &a);
        if !line.contains("waiting for another run") && seconds != "90" {
            std::fs::write(&go, "").unwrap();
            finished(first);
            finished(second);
            rest.join().unwrap();
            continue;
        }
        assert!(line.contains("waiting for another run"), "{line}");
        assert_eq!(finished(first)["status"], "error");
        wait_until("the waiting run did not try", || lines(&log) == 2);
        std::fs::write(&go, "").unwrap();
        assert_eq!(finished(second)["status"], "passed");
        rest.join().unwrap();
        return;
    }
}

// ---- verify isolation ---------------------------------------------------------

/// Every file and link below the sandbox, with what it holds.
fn everything(sandbox: &Sandbox) -> Vec<(PathBuf, Vec<u8>)> {
    let mut seen = Vec::new();
    let mut stack = vec![sandbox.base().to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let metadata = path.symlink_metadata().unwrap();
            if metadata.is_dir() {
                seen.push((path.clone(), Vec::new()));
                stack.push(path);
            } else if metadata.is_file() {
                seen.push((path.clone(), std::fs::read(&path).unwrap()));
            } else {
                seen.push((path, b"link".to_vec()));
            }
        }
    }
    seen.sort();
    seen
}

/// The answer of `verify isolation` in `dir`, having checked that it wrote
/// nothing.
fn isolation(sandbox: &Sandbox, dir: &Path) -> Value {
    let before = everything(sandbox);
    let output = at(sandbox, dir, &["verify", "isolation"]);
    assert_eq!(before, everything(sandbox), "isolation writes nothing");
    let report = output.json();
    let expected = i32::from(report["verdict"] == "shared");
    assert_eq!(output.code, expected, "{}", output.stdout);
    report
}

/// A Cargo project whose untracked configuration sets `target`.
fn cargo_project(commands: &str) -> Sandbox {
    let sandbox = project(commands);
    sandbox.write("Cargo.toml", "[package]\nname = \"x\"\n");
    commit(&sandbox.project);
    sandbox
}

// SPEC-VFY-008 AC1, AC2, AC4
#[test]
fn an_untracked_absolute_target_dir_is_shared_until_a_slot_moves_it() {
    let sandbox = cargo_project("[commands]\ntest = \"touch ran\"\n");
    let shared = sandbox.base().join("shared-target");
    sandbox.write(
        ".cargo/config.toml",
        &format!("[build]\ntarget-dir = \"{}\"\n", shared.display()),
    );
    let report = isolation(&sandbox, &sandbox.project);
    assert_eq!(report["verdict"], "shared");
    assert_eq!(report["reasons"][0]["source"], "cargo_config");
    assert_eq!(report["reasons"][0]["path"], json!(shared));
    assert!(report["reasons"][0]["detail"]
        .as_str()
        .unwrap()
        .contains(".cargo/config.toml"));

    sandbox.append_config("[commands.worktree_env]\nCARGO_TARGET_DIR = \"{slot_dir}/target\"\n");
    let report = isolation(&sandbox, &sandbox.project);
    assert_eq!(report["verdict"], "separate", "{report}");
    assert!(!sandbox.project.join("ran").exists());
}

#[test]
fn a_relative_target_dir_is_shared_only_when_git_does_not_copy_the_file() {
    let sandbox = cargo_project("");
    sandbox.write(".cargo/config.toml", "[build]\ntarget-dir = \"out\"\n");
    let report = isolation(&sandbox, &sandbox.project);
    assert_eq!(report["verdict"], "shared", "untracked: {report}");
    assert_eq!(
        report["reasons"][0]["path"],
        json!(sandbox.project.join("out"))
    );

    commit(&sandbox.project);
    let report = isolation(&sandbox, &sandbox.project);
    assert_eq!(report["verdict"], "unverified", "tracked: {report}");

    // `config` wins over `config.toml`; asked from a worktree, too.
    let elsewhere = sandbox.base().join("elsewhere");
    sandbox.write(
        ".cargo/config",
        &format!("[build]\ntarget-dir = \"{}\"\n", elsewhere.display()),
    );
    commit(&sandbox.project);
    let a = worktree(&sandbox, "a");
    let report = isolation(&sandbox, &a);
    assert_eq!(report["reasons"][0]["path"], json!(elsewhere), "{report}");
}

#[test]
fn cargo_home_counts_last_and_an_unreadable_file_is_no_proof() {
    let sandbox = cargo_project("[commands]\ntest = \"true\"\n");
    std::fs::create_dir_all(sandbox.home.join(".cargo")).unwrap();
    std::fs::write(
        sandbox.home.join(".cargo/config.toml"),
        "[build]\ntarget-dir = \"cache/t\"\n",
    )
    .unwrap();
    let report = isolation(&sandbox, &sandbox.project);
    assert_eq!(report["verdict"], "shared");
    assert_eq!(
        report["reasons"][0]["path"],
        json!(sandbox.home.join("cache/t"))
    );

    std::fs::remove_file(sandbox.home.join(".cargo/config.toml")).unwrap();
    sandbox.write(".cargo/config.toml", "[build\n");
    sandbox.append_config("[commands.worktree_env]\nOUT = \"{slot_dir}/o\"\n");
    let report = isolation(&sandbox, &sandbox.project);
    assert_eq!(report["verdict"], "unverified", "{report}");
    assert_eq!(report["warnings"].as_array().unwrap().len(), 1, "{report}");
}

// SPEC-VFY-008 AC3
#[test]
fn what_is_declared_and_what_the_environment_says() {
    let sandbox = project("[commands]\ntest = \"true\"\n");
    let report = isolation(&sandbox, &sandbox.project);
    assert_eq!(report["verdict"], "unverified");
    assert_eq!(report["reasons"], json!([]));

    let shared = sandbox.base().join("shared");
    let output = Sandbox::output(
        command(&sandbox, &sandbox.project, &["verify", "isolation"])
            .env("CARGO_TARGET_DIR", &shared),
    );
    assert_eq!(output.code, 1);
    assert_eq!(output.json()["reasons"][0]["source"], "environment");

    // A value that climbs out of the worktree, and one that is the same text.
    for value in ["{worktree}/../shared", "/var/tmp/fixed"] {
        sandbox.append_config(&format!("[commands.worktree_env]\nOUT = \"{value}\"\n"));
        assert_eq!(
            isolation(&sandbox, &sandbox.project)["verdict"],
            "shared",
            "{value}"
        );
        reconfigure(
            &sandbox,
            &format!("[commands.worktree_env]\nOUT = \"{value}\"\n"),
            "",
        );
    }
    sandbox.append_config("[commands.env]\nCARGO_BUILD_TARGET_DIR = \"/var/tmp/t\"\n");
    assert_eq!(isolation(&sandbox, &sandbox.project)["verdict"], "shared");
}

#[test]
fn a_worktree_is_judged_without_getting_a_link_to_the_state() {
    let sandbox = project("[commands]\ntest = \"true\"\n");
    let a = worktree(&sandbox, "a");
    assert_eq!(isolation(&sandbox, &a)["verdict"], "unverified");
    assert!(a.join(".handoff").symlink_metadata().is_err());
    let broken = sandbox.project.join(".handoff/config.toml");
    std::fs::write(broken, "[commands]\nworktree_parallel = \"no\"\n").unwrap();
    let output = at(&sandbox, &a, &["verify", "isolation"]);
    assert_eq!(output.code, 2, "{}", output.stdout);
}

#[test]
fn a_layout_that_git_cannot_tell_is_no_proof_of_separation() {
    let sandbox = project("");
    let bare = sandbox.base().join("bare.git");
    let tree = sandbox.base().join("of-bare");
    sandbox.git(&["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
    git(
        &bare,
        &["worktree", "add", "-q", tree.to_str().unwrap(), "work"],
    );
    let init = at(&sandbox, &tree, &["init", "--project-name", "bare"]);
    assert_eq!(init.code, 0, "{}{}", init.stdout, init.stderr);
    let config = tree.join(".handoff/config.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("\n[commands.worktree_env]\nOUT = \"{slot_dir}/o\"\n");
    std::fs::write(config, text).unwrap();

    let report = at(&sandbox, &tree, &["verify", "isolation"]).json();
    assert_eq!(report["verdict"], "unverified", "{report}");
    let warning = report["warnings"][0].as_str().unwrap();
    assert!(warning.contains("primary working tree"), "{report}");
}

// ---- cleanup -------------------------------------------------------------------

/// Two places a command writes to: the slot's directory, and one the user
/// chose.
fn with_outputs() -> (Sandbox, PathBuf) {
    let sandbox = project("");
    let own = sandbox.base().join("own-output");
    std::fs::create_dir(&own).unwrap();
    sandbox.append_config(&format!(
        "[commands]\ntest = \"echo x > \\\"$SLOT_OUT\\\" && echo x > \\\"$OWN_OUT/file\\\"\"\n\n\
         [commands.worktree_env]\nSLOT_OUT = \"{{slot_dir}}/file\"\nOWN_OUT = \"{}\"\n",
        own.display()
    ));
    (sandbox, own)
}

fn merge(sandbox: &Sandbox, branch: &str) -> Value {
    let output = at(
        sandbox,
        &sandbox.project,
        &["worktree", "merge", "--branch", branch, "--into", "work"],
    );
    assert_eq!(output.code, 0, "{}{}", output.stdout, output.stderr);
    output.json()["cleanup"].clone()
}

// SPEC-VFY-010 AC1
#[test]
fn merging_a_worktree_away_frees_its_slot_and_removes_its_directory() {
    let (sandbox, own) = with_outputs();
    let (a, b) = (worktree(&sandbox, "a"), worktree(&sandbox, "b"));
    passed(&sandbox, &a, "test");
    passed(&sandbox, &b, "test");
    let dirs = slot_dirs(&sandbox);
    commit(&a);
    let cleanup = merge(&sandbox, "a");
    assert_eq!(cleanup["removed"], true, "{cleanup}");
    assert_eq!(cleanup["note"], Value::Null);
    assert!(!dirs[0].exists() && dirs[1].join("file").exists());
    assert!(own.join("file").exists());
    assert_eq!(slot_numbers(&sandbox), [2]);
}

#[test]
fn a_merge_called_from_the_worktree_it_removes_frees_the_slot_too() {
    let (sandbox, _own) = with_outputs();
    let a = worktree(&sandbox, "a");
    passed(&sandbox, &a, "test");
    commit(&a);
    let dir = slot_dirs(&sandbox)[0].clone();
    let output = at(
        &sandbox,
        &a,
        &["worktree", "merge", "--branch", "a", "--into", "work"],
    );
    assert_eq!(output.code, 0, "{}{}", output.stdout, output.stderr);
    assert_eq!(
        output.json()["cleanup"]["removed"],
        true,
        "{}",
        output.stdout
    );
    assert!(!dir.exists());
}

// SPEC-VFY-010 AC3
#[test]
fn a_worktree_that_is_kept_keeps_its_slot() {
    let (sandbox, _own) = with_outputs();
    let a = worktree(&sandbox, "a");
    passed(&sandbox, &a, "test");
    commit(&a);
    std::fs::write(a.join("only-here"), "x").unwrap();
    let cleanup = merge(&sandbox, "a");
    assert_eq!(cleanup["removed"], false, "{cleanup}");
    assert!(slot_dirs(&sandbox)[0].join("file").exists());
    assert_eq!(slot_numbers(&sandbox), [1]);
}

// SPEC-VFY-010 AC2
#[test]
fn a_directory_without_the_marker_stays_and_the_merge_stands() {
    let (sandbox, _own) = with_outputs();
    let a = worktree(&sandbox, "a");
    passed(&sandbox, &a, "test");
    commit(&a);
    let dir = slot_dirs(&sandbox)[0].clone();
    std::fs::remove_file(dir.join(".handoff-mcp-slot")).unwrap();
    let refused = at(&sandbox, &a, &["verify", "run", "test"]);
    assert_eq!(refused.code, 2, "{}", refused.stdout);

    let cleanup = merge(&sandbox, "a");
    assert_eq!(
        (&cleanup["removed"], &cleanup["branch_deleted"]),
        (&json!(true), &json!(true))
    );
    let note = cleanup["note"].as_str().unwrap();
    assert!(note.contains("slot"), "{note}");
    assert!(dir.join("file").exists());
}
