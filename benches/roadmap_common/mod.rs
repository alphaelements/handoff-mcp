//! The setup and the measuring of the roadmap bench: the synthetic project, its
//! plan and sessions, and the median time of a command run as a new process.

#[path = "../../tests/integration/support/perf_fixture.rs"]
mod perf_fixture;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use perf_fixture::{generate, FixtureOpts, Lang};

pub const RUNS: usize = 21;
const PLAN_ITEMS: usize = 40;
/// Tasks on the plan besides the one [`add_plan`] puts there.
const PLACED_TASKS: usize = 80;
/// Closed sessions that had the plan in their scope, as a project in use has.
const CLOSED_SESSIONS: usize = 30;

/// The binary under test, and the one to compare it with when
/// `HANDOFF_BASELINE_BIN` names it.
pub fn binaries() -> (PathBuf, Option<PathBuf>) {
    (
        PathBuf::from(env!("CARGO_BIN_EXE_handoff-mcp")),
        std::env::var_os("HANDOFF_BASELINE_BIN").map(PathBuf::from),
    )
}

pub fn run(bin: &Path, project: &Path, args: &[&str]) -> String {
    let output = Command::new(bin)
        .args(args)
        .current_dir(project)
        .env("HOME", project)
        .env_remove("CLAUDE_PROJECT_DIR")
        .stdin(Stdio::null())
        .output()
        .expect("failed to run handoff-mcp");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "{args:?}: {text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    text
}

/// The median time of `RUNS` calls with the arguments `args` gives each; each
/// response must contain `expected`.
pub fn median(
    bin: &Path,
    project: &Path,
    args: impl Fn(usize) -> Vec<String>,
    expected: &str,
) -> Duration {
    let mut times: Vec<Duration> = (0..RUNS)
        .map(|n| {
            let args = args(n);
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let start = Instant::now();
            let text = run(bin, project, &args);
            let time = start.elapsed();
            assert!(text.contains(expected), "no {expected:?} in {text}");
            time
        })
        .collect();
    times.sort_unstable();
    times[RUNS / 2]
}

pub fn report(label: &str, time: Duration) {
    println!("{label}: {time:?} (median of {RUNS})");
}

/// A project of 200 documents and 1,200 tasks under `dir`.
pub fn fixture(dir: &Path) -> PathBuf {
    let project = dir.join("proj");
    let opts = FixtureOpts {
        tasks: 1_200,
        docs: 200,
        subitems: 2_500,
        children: 9,
        seed: 1,
        lang: Lang::En,
    };
    generate(&project, &opts).expect("generate fixture");
    project
}

/// Saves a plan of [`PLAN_ITEMS`] items and puts the task `t1` on its first.
pub fn add_plan(bin: &Path, project: &Path) {
    let mut body = String::from("# Bench plan\n");
    for n in 1..=PLAN_ITEMS {
        body.push_str(&format!("\n## PL-{n:03} Item {n}\n\nBody.\n"));
    }
    let file = project.join("plan.md");
    std::fs::write(&file, body).expect("write plan body");
    run(
        bin,
        project,
        &[
            "doc",
            "save",
            "--slug",
            "bench-plan",
            "--title",
            "Bench plan",
            "--doc-type",
            "plan",
            "--layer",
            "requirement",
            "--body-file",
            file.to_str().expect("utf-8 path"),
        ],
    );
    run(
        bin,
        project,
        &["task", "update", "--id", "t1", "--plan-items", "PL-001"],
    );
}

/// Puts more tasks on the plan of [`add_plan`], closes sessions that had it in
/// scope and leaves one active, so that `load_context` has work to resume and
/// the status has sessions to list.
pub fn work_on_the_plan(bin: &Path, project: &Path) {
    for n in 0..PLACED_TASKS {
        let id = format!("placed{n}");
        let item = format!("PL-{:03}", n % PLAN_ITEMS + 1);
        let task = ["task", "update", "--id", &id, "--title", "Bench"];
        run(
            bin,
            project,
            &[&task[..], &["--plan-items", &item]].concat(),
        );
    }
    let save = |summary: &str, status: &str| {
        run(
            bin,
            project,
            &[
                "session",
                "save",
                "--summary",
                summary,
                "--session-status",
                status,
                "--plan-scope",
                r#"[{"doc_id":"bench-plan"}]"#,
            ],
        );
    };
    for n in 0..CLOSED_SESSIONS {
        save(&format!("closed {n}"), "active");
        save(&format!("closed {n}"), "closed");
    }
    save("active", "active");
}
