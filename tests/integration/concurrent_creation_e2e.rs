//! Records created at the same moment must all be kept. Their file names come
//! from the clock, so two creations can ask for the same one.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Barrier;

use serde_json::Value;

use crate::support::onboarding_e2e::Sandbox;

fn json_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .expect("read dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect()
}

fn ids(files: &[PathBuf]) -> HashSet<String> {
    files
        .iter()
        .map(|p| {
            let text = std::fs::read_to_string(p).expect("read record");
            let record: Value = serde_json::from_str(&text).expect("a complete record");
            record["id"].as_str().expect("id").to_string()
        })
        .collect()
}

#[test]
fn memories_saved_by_several_processes_at_once_are_all_kept() {
    const WRITERS: usize = 8;
    const ROUNDS: usize = 12;
    let sandbox = Sandbox::initialized("");
    let barrier = Barrier::new(WRITERS);

    let reported: Vec<String> = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let (sandbox, barrier) = (&sandbox, &barrier);
                scope.spawn(move || {
                    let mut saved = Vec::new();
                    for round in 0..ROUNDS {
                        barrier.wait();
                        let text = format!("writer {writer} round {round}");
                        let out =
                            sandbox.cli(&["memory", "save", "--text", &text, "--force", "true"]);
                        assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
                        let reply: Value = serde_json::from_str(&out.stdout).expect("JSON reply");
                        assert_eq!(reply["status"], "saved", "{reply}");
                        saved.push(reply["id"].as_str().expect("id").to_string());
                    }
                    saved
                })
            })
            .collect();
        writers
            .into_iter()
            .flat_map(|w| w.join().expect("writer"))
            .collect()
    });

    let files = json_files(&sandbox.project.join(".handoff/memory"));
    assert_eq!(files.len(), WRITERS * ROUNDS, "a saved memory is missing");
    assert_eq!(ids(&files), reported.into_iter().collect::<HashSet<_>>());
}

#[test]
fn sessions_with_the_same_summary_in_the_same_second_are_all_kept() {
    const SESSIONS: usize = 6;
    let sandbox = Sandbox::initialized("");
    let dir = sandbox.project.join(".handoff/sessions");
    let before = json_files(&dir).len();

    std::thread::scope(|scope| {
        for _ in 0..SESSIONS {
            scope.spawn(|| {
                let out = sandbox.cli(&["session", "save", "--summary", "same work"]);
                assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
            });
        }
    });

    let files = json_files(&dir);
    assert_eq!(files.len() - before, SESSIONS, "{files:?}");
}

#[test]
fn reports_generated_at_once_are_all_kept_with_their_own_version() {
    const REPORTS: usize = 6;
    let sandbox = Sandbox::initialized("");

    std::thread::scope(|scope| {
        for _ in 0..REPORTS {
            scope.spawn(|| {
                let out = sandbox.cli(&["report", "generate", "--report-type", "weekly"]);
                assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
            });
        }
    });

    let files = json_files(&sandbox.handoff().join("reports"));
    let mut versions: Vec<u64> = files
        .iter()
        .map(|p| {
            let meta: Value =
                serde_json::from_str(&std::fs::read_to_string(p).unwrap()).expect("metadata");
            meta["version"].as_u64().expect("version")
        })
        .collect();
    versions.sort_unstable();
    assert_eq!(versions, (1..=REPORTS as u64).collect::<Vec<_>>());
}
