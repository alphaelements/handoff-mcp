//! What the roadmap costs (NFR-RMAP-001, SPEC-RMAP-018): the median time of
//! creating a task, of importing several at once, of `load_context` with its
//! `roadmap_resume` and `roadmap_health` (and the size of its response) and of
//! the roadmap status, from the command line, in a project of 200 documents
//! and 1,200 tasks. Every run is a new process, so nothing is cached.
//! Manual only:
//!
//! ```text
//! cargo bench --bench placement
//! HANDOFF_BASELINE_BIN=/path/to/older/handoff-mcp cargo bench --bench placement
//! ```

mod roadmap_common;

use std::path::Path;

use roadmap_common::{add_plan, binaries, fixture, median, report, run, work_on_the_plan, RUNS};

const IMPORTED: usize = 20;

/// The same arguments `args` for every run.
fn same<'a>(args: &'a [&'a str]) -> impl Fn(usize) -> Vec<String> + 'a {
    move |_| args.iter().map(|a| a.to_string()).collect()
}

/// Creating the task `<id><n>` with `extra` arguments.
fn creation<'a>(id: &'a str, extra: &'a [&'a str]) -> impl Fn(usize) -> Vec<String> + 'a {
    move |n| {
        let id = format!("{id}{n}");
        let args = ["task", "update", "--id", &id, "--title", "Bench"];
        args.iter().chain(extra).map(|a| a.to_string()).collect()
    }
}

/// Importing `IMPORTED` tasks titled after `id`, each with the JSON members
/// `extra`.
fn import(id: &str, extra: &str) -> impl Fn(usize) -> Vec<String> {
    let (id, extra) = (id.to_string(), extra.to_string());
    move |n| {
        let tasks: Vec<String> = (0..IMPORTED)
            .map(|i| format!(r#"{{"title":"Bench {id} {n} {i}"{extra}}}"#))
            .collect();
        vec![
            "task".to_string(),
            "import".to_string(),
            "--source".to_string(),
            r#"{"description":"bench"}"#.to_string(),
            "--tasks".to_string(),
            format!("[{}]", tasks.join(",")),
        ]
    }
}

fn main() {
    let (current, baseline) = binaries();
    let tmp = tempfile::tempdir().expect("tempdir");

    // Each binary creates tasks under its own ids.
    let binaries: Vec<(&str, &str, &Path)> = baseline
        .iter()
        .map(|older| ("older binary", "old", older.as_path()))
        .chain([("this binary", "new", current.as_path())])
        .collect();

    let project = fixture(&tmp.path().join("plain"));
    for (name, id, bin) in &binaries {
        report(
            &format!("{name}, no plan"),
            median(bin, &project, creation(id, &[]), "Created task"),
        );
    }

    let project = fixture(&tmp.path().join("planned"));
    add_plan(&current, &project);
    work_on_the_plan(&current, &project);
    // The read paths come first, before the creation runs add tasks. An older
    // binary has neither `roadmap_health` nor the status.
    const LOAD: &[&str] = &["session", "load"];
    for (name, _, bin) in &binaries {
        let expected = if *bin == current.as_path() {
            "roadmap_resume"
        } else {
            "project"
        };
        report(
            &format!("{name}, load_context with plan"),
            median(bin, &project, same(LOAD), expected),
        );
        let bytes = run(bin, &project, LOAD).len();
        println!("{name}, load_context response: {bytes} bytes");
    }
    report(
        "this binary, roadmap status of all plans",
        median(
            &current,
            &project,
            same(&["roadmap", "status", "--all", "--format", "json"]),
            "\"plans\"",
        ),
    );
    // An older binary puts no task on a plan, so only plain creation compares.
    if let Some(older) = &baseline {
        report(
            "older binary, with plan",
            median(older, &project, creation("oldun", &[]), "Created task"),
        );
    }
    let creations: [(&str, &str, &[&str], &str); 3] = [
        ("not placed", "newun", &[], "\"placed\":false"),
        (
            "linked through the origin",
            "newor",
            &["--origin-task-id", "t1"],
            "\"placed\":true",
        ),
        (
            "linked by --plan-items",
            "newex",
            &["--plan-items", "PL-002"],
            "\"placed\":true",
        ),
    ];
    for (label, id, extra, expected) in creations {
        report(
            &format!("this binary, with plan, {label}"),
            median(&current, &project, creation(id, extra), expected),
        );
    }

    // Each kind of import and binary gets a project of its own, so that both
    // binaries are timed on the same tasks.
    let origin = r#","origin_task_id":"t1""#;
    let named = r#","plan_items":["PL-003"]"#;
    for (label, id, extra, expected) in [
        ("not placed", "newi", "", "ROADMAP_UNPLACED"),
        (
            "linked through the origin",
            "newo",
            origin,
            "\"reason\":\"origin\"",
        ),
        (
            "linked by plan_items",
            "newp",
            named,
            "\"reason\":\"explicit\"",
        ),
    ] {
        for (name, prefix, bin) in &binaries {
            let project = fixture(&tmp.path().join(format!("{prefix}-{id}")));
            add_plan(&current, &project);
            work_on_the_plan(&current, &project);
            let label = format!("{name}, import of {IMPORTED} tasks, {label}");
            let tasks = import(id, extra);
            let mut expected = expected;
            if *bin != current.as_path() {
                if extra.is_empty() {
                    expected = "Import complete";
                }
                // An older binary may ignore what would place the tasks.
                let args = tasks(RUNS);
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                if !run(bin, &project, &args).contains(expected) {
                    println!("{label}: not supported");
                    continue;
                }
            }
            report(&label, median(bin, &project, tasks, expected));
        }
    }
}
