//! What putting a new task on the roadmap costs (NFR-RMAP-001 AC1): the median
//! time of creating a task from the command line, in a project of 200
//! documents and 1,200 tasks. Every run is a new process, so nothing is cached.
//! Manual only:
//!
//! ```text
//! cargo bench --bench placement
//! HANDOFF_BASELINE_BIN=/path/to/older/handoff-mcp cargo bench --bench placement
//! ```

#[path = "../tests/integration/support/perf_fixture.rs"]
mod perf_fixture;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use perf_fixture::{generate, FixtureOpts, Lang};

const RUNS: usize = 21;
const PLAN_ITEMS: usize = 40;

fn run(bin: &Path, project: &Path, args: &[&str]) -> String {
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

/// The median time of `RUNS` task creations with `extra` arguments; each
/// response must contain `expected`.
fn median(bin: &Path, project: &Path, id: &str, extra: &[&str], expected: &str) -> Duration {
    let mut times: Vec<Duration> = (0..RUNS)
        .map(|n| {
            let id = format!("{id}{n}");
            let mut args = vec!["task", "update", "--id", &id, "--title", "Bench"];
            args.extend_from_slice(extra);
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

fn fixture(dir: &Path) -> PathBuf {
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

fn add_plan(bin: &Path, project: &Path) {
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

fn main() {
    let current = PathBuf::from(env!("CARGO_BIN_EXE_handoff-mcp"));
    let baseline = std::env::var_os("HANDOFF_BASELINE_BIN").map(PathBuf::from);
    let tmp = tempfile::tempdir().expect("tempdir");

    let report = |label: &str, time: Duration| println!("{label}: {time:?} (median of {RUNS})");

    let project = fixture(&tmp.path().join("plain"));
    if let Some(older) = &baseline {
        report(
            "older binary, no plan",
            median(older, &project, "old", &[], "Created task"),
        );
    }
    report(
        "no plan",
        median(&current, &project, "new", &[], "Created task"),
    );

    let project = fixture(&tmp.path().join("planned"));
    add_plan(&current, &project);
    if let Some(older) = &baseline {
        report(
            "older binary, with plan",
            median(older, &project, "old", &[], "Created task"),
        );
    }
    report(
        "with plan, not placed",
        median(&current, &project, "un", &[], "\"placed\":false"),
    );
    report(
        "with plan, linked through the origin",
        median(
            &current,
            &project,
            "or",
            &["--origin-task-id", "t1"],
            "\"placed\":true",
        ),
    );
}
