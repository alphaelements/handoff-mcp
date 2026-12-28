//! The sync scripts write over generated files, so a mistyped option (`--help`
//! among them) must be refused instead of running the sync. Each script runs
//! here as a copy in a directory of its own, never on this repository.
//!
//! Unix only: the scripts are bash scripts.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

/// What a script that was refused its arguments ends with.
const USAGE_ERROR: i32 = 2;

fn write(root: &Path, file: &str, content: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    std::fs::write(path, content).expect("write");
}

#[test]
fn every_sync_script_refuses_an_unknown_argument_and_writes_nothing() {
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts");
    let names: Vec<String> = std::fs::read_dir(&scripts)
        .expect("scripts")
        .filter_map(|entry| entry.expect("entry").file_name().into_string().ok())
        .filter(|name| name.starts_with("sync-") && name.ends_with(".sh"))
        .collect();
    assert!(names.len() >= 3, "{names:?}");

    let refused: &[&[&str]] = &[
        &["--help"],
        &["--chek"],
        &[""],
        &["--check", "--help"],
        &["--check", "--check"],
    ];
    // Files that a sync of one of the scripts would replace.
    let generated = [
        ("plugin/skills/only-here.md", "kept\n"),
        ("plugin/plugin.json", "{\n  \"version\": \"0.0.1\"\n}\n"),
    ];
    for name in &names {
        for arguments in refused {
            let dir = TempDir::new().expect("tempdir");
            let root = dir.path();
            let script = format!("scripts/{name}");
            write(
                root,
                &script,
                &std::fs::read_to_string(scripts.join(name)).expect("script"),
            );
            write(root, "package.json", "{\n  \"version\": \"9.9.9\"\n}\n");
            write(root, "skills/a.md", "a\n");
            for (file, content) in generated {
                write(root, file, content);
            }

            let output = Command::new("bash")
                .arg(root.join(&script))
                .args(*arguments)
                .current_dir(root)
                .output()
                .expect("bash");
            let printed = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                output.status.code(),
                Some(USAGE_ERROR),
                "{name} {arguments:?}: {printed}"
            );
            assert!(printed.contains("usage:"), "{name}: {printed}");
            for (file, content) in generated {
                let now = std::fs::read_to_string(root.join(file)).expect(file);
                assert_eq!(now, content, "{name} {arguments:?}");
            }
            assert!(!root.join("plugin/skills/a.md").exists(), "{name}");
        }
    }
}
