//! `handoff_doc_query`'s on-disk index (`.handoff/docs/index_cache/`),
//! exercised through the real binary. Every CLI call is a new process, so
//! nothing can be answered from memory: what a call reuses, it read from disk.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

fn run(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_handoff-mcp"))
        .args(args)
        .arg("--project-dir")
        .arg(dir)
        .output()
        .expect("run handoff-mcp");
    assert!(
        out.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("UTF-8 output")
}

const DOCS: [(&str, &str, &str); 3] = [
    (
        "restart",
        "Dev Server Restart",
        "# Restart\n\nPlease restart the development server after changing the configuration file.\n",
    ),
    (
        "backup",
        "バックアップ手順",
        "# 手順\n\nデータベースのバックアップは毎晩実行します。\n\n## 復元\n\n復元する前にサービスを停止します。\n",
    ),
    (
        "promises",
        "JavaScript Promises",
        "# Promises\n\nA promise settles once, with a value or a reason.\n",
    ),
];

const QUERIES: [&str; 3] = [
    "restart the development server",
    "バックアップの復元",
    "設定ファイルを変更したら開発サーバーを再起動してください",
];

fn project() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("temp dir");
    let dir = tmp.path().join("proj");
    std::fs::create_dir_all(dir.join(".handoff/docs")).unwrap();
    std::fs::write(
        dir.join(".handoff/config.toml"),
        "[project]\nname = \"index\"\n",
    )
    .unwrap();
    for (slug, title, body) in DOCS {
        run(
            &dir,
            &[
                "doc", "save", "--slug", slug, "--title", title, "--body", body,
            ],
        );
    }
    (tmp, dir)
}

fn query(dir: &Path, text: &str) -> Value {
    serde_json::from_str(&run(dir, &["doc", "query", "--text", text])).expect("JSON output")
}

fn query_all(dir: &Path) -> Vec<Value> {
    QUERIES.iter().map(|q| query(dir, q)).collect()
}

fn cache_dir(dir: &Path) -> PathBuf {
    dir.join(".handoff/docs/index_cache")
}

/// Every index file; they are in a directory per engine.
fn cache_files(dir: &Path) -> Vec<PathBuf> {
    let list = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|entries| entries.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default()
    };
    let mut files: Vec<PathBuf> = list(&cache_dir(dir)).iter().flat_map(|d| list(d)).collect();
    files.sort();
    files
}

fn state(path: &Path) -> (Vec<u8>, SystemTime) {
    let modified = std::fs::metadata(path).unwrap().modified().unwrap();
    (std::fs::read(path).unwrap(), modified)
}

#[test]
fn a_query_leaves_one_index_file_per_document_and_ignores_them_in_git() {
    let (_tmp, dir) = project();
    query(&dir, QUERIES[0]);

    assert_eq!(cache_files(&dir).len(), DOCS.len());
    let ignored = std::fs::read_to_string(dir.join(".handoff/.gitignore")).unwrap();
    assert!(
        ignored.lines().any(|l| l == "/docs/index_cache/"),
        "{ignored}"
    );
}

#[test]
fn results_are_the_same_with_and_without_the_index() {
    let (_tmp, dir) = project();
    let cold: Vec<Value> = QUERIES
        .iter()
        .map(|q| {
            let _ = std::fs::remove_dir_all(cache_dir(&dir));
            query(&dir, q)
        })
        .collect();
    assert_eq!(cache_files(&dir).len(), DOCS.len());

    assert_eq!(query_all(&dir), cold);
    for result in &cold {
        assert_ne!(result["injected_count"], 0, "{result}");
    }
}

#[test]
fn a_second_process_does_not_rewrite_the_index() {
    let (_tmp, dir) = project();
    query(&dir, QUERIES[0]);
    let before: Vec<_> = cache_files(&dir).iter().map(|p| state(p)).collect();
    assert_eq!(before.len(), DOCS.len());

    query_all(&dir);

    let after: Vec<_> = cache_files(&dir).iter().map(|p| state(p)).collect();
    assert!(before == after, "a warm query wrote to the index");
}

#[test]
fn editing_a_document_updates_only_its_own_index_file() {
    let (_tmp, dir) = project();
    query(&dir, QUERIES[0]);
    let files = cache_files(&dir);
    assert_eq!(files.len(), DOCS.len());
    let before: Vec<_> = files.iter().map(|p| state(p)).collect();

    // Written by an editor, not through handoff.
    let path = dir.join(".handoff/docs/_doc.promises.md");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("\n## Zeppelin\n\nThe zeppelin hangar opens at dawn.\n");
    std::fs::write(&path, text).unwrap();

    let found = query(&dir, "zeppelin hangar");
    assert_eq!(found["documents"][0]["heading"], "Zeppelin", "{found}");

    assert_eq!(cache_files(&dir), files);
    for (path, old) in files.iter().zip(before) {
        let edited = path.to_string_lossy().contains("promises");
        assert_eq!(state(path) != old, edited, "{}", path.display());
    }
}

#[test]
fn a_damaged_index_is_replaced_and_never_changes_the_results() {
    let (_tmp, dir) = project();
    let expected = query_all(&dir);
    let files = cache_files(&dir);
    assert_eq!(files.len(), DOCS.len());
    let good: Vec<Vec<u8>> = files.iter().map(|p| std::fs::read(p).unwrap()).collect();

    type Damage = fn(&[u8]) -> Vec<u8>;
    let damage: [Damage; 4] = [
        |_| Vec::new(),
        |b| b[..b.len() / 2].to_vec(),
        |_| b"not an index".to_vec(),
        |b| {
            let mut b = b.to_vec();
            let middle = b.len() / 2;
            b[middle] ^= 0xff;
            b
        },
    ];
    for (n, damage) in damage.iter().enumerate() {
        for (path, bytes) in files.iter().zip(&good) {
            std::fs::write(path, damage(bytes)).unwrap();
        }
        assert_eq!(query_all(&dir), expected, "damage {n}");
        for (path, bytes) in files.iter().zip(&good) {
            assert!(&std::fs::read(path).unwrap() == bytes, "damage {n}: kept");
        }
    }
}

#[test]
fn a_query_works_when_the_index_cannot_be_written() {
    let (_tmp, dir) = project();
    let expected = query_all(&dir);
    std::fs::remove_dir_all(cache_dir(&dir)).unwrap();
    std::fs::write(cache_dir(&dir), "a file where the directory belongs").unwrap();

    assert_eq!(query_all(&dir), expected);
}

#[test]
fn the_index_of_a_removed_document_goes_away() {
    let (_tmp, dir) = project();
    query(&dir, QUERIES[0]);
    assert_eq!(cache_files(&dir).len(), DOCS.len());

    // Removed by hand; the next query that writes to the index cleans up.
    std::fs::remove_file(dir.join(".handoff/docs/_doc.promises.md")).unwrap();
    let path = dir.join(".handoff/docs/_doc.backup.md");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("毎晩", "毎朝")).unwrap();
    query(&dir, QUERIES[0]);

    let left: Vec<String> = cache_files(&dir)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(!left.iter().any(|n| n.contains("promises")), "{left:?}");
}

struct Server {
    process: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: std::io::Lines<BufReader<std::process::ChildStdout>>,
}

impl Server {
    fn start(dir: &Path, limits: &[(&str, &str)]) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_handoff-mcp"))
            .current_dir(dir)
            .envs(limits.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the server");
        Server {
            stdin: process.stdin.take().unwrap(),
            lines: BufReader::new(process.stdout.take().unwrap()).lines(),
            process,
        }
    }

    fn query(&mut self) -> Value {
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": "handoff_doc_query",
                "arguments": { "text": QUERIES[0], "session_id": "s1" }
            }
        });
        writeln!(self.stdin, "{request}").unwrap();
        let response: Value = serde_json::from_str(&self.lines.next().unwrap().unwrap()).unwrap();
        assert!(response["error"].is_null(), "{response}");
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn stop(mut self) {
        drop(self.stdin);
        self.process.wait().unwrap();
    }
}

/// The server answers a hook from what is indexed so far, says how much is
/// missing, and goes on indexing in the background.
#[test]
fn the_server_does_not_wait_for_the_index_and_catches_up() {
    let (_tmp, dir) = project();
    // Large enough that it cannot be indexed before the first answer.
    let large: String = (0..400)
        .map(|i| {
            format!(
                "## Part {i}\n\nMeasurement {i} of the turbine was archived in cabinet {i}.\n\n"
            )
        })
        .collect();
    let body = dir.join("large.md");
    std::fs::write(&body, large).unwrap();
    run(
        &dir,
        &[
            "doc",
            "save",
            "--slug",
            "large",
            "--title",
            "Turbine Measurements",
            "--body-file",
            body.to_str().unwrap(),
        ],
    );
    // Only the wait for the index is cut short: a slow machine must not turn
    // the answer into `timed_out`.
    let mut server = Server::start(
        &dir,
        &[
            ("HANDOFF_MCP_INDEX_BUDGET_MS", "0"),
            ("HANDOFF_MCP_QUERY_BUDGET_MS", "60000"),
        ],
    );
    let mut answer = server.query();
    let pending = answer["index_pending"]
        .as_u64()
        .expect("nothing is indexed");
    assert!((1..=DOCS.len() as u64 + 1).contains(&pending), "{answer}");

    let mut titles = Vec::new();
    let started = Instant::now();
    loop {
        for document in answer["documents"].as_array().unwrap() {
            titles.push(document["title"].as_str().unwrap().to_string());
        }
        if answer.get("index_pending").is_none() {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(60), "{answer}");
        std::thread::sleep(Duration::from_millis(50));
        answer = server.query();
    }
    assert!(
        titles.contains(&"Dev Server Restart".to_string()),
        "{titles:?}"
    );
    // Delivered sections are recorded: the session does not get them again.
    // (The large document has more sections than one answer holds, so later
    // answers may still bring others of its sections.)
    let answer = server.query();
    let repeated = answer["documents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|document| document["title"] == "Dev Server Restart");
    assert!(!repeated, "{answer}");
    server.stop();
}

/// Whatever takes the time, the answer comes. An answer that came too late was
/// not seen, so its sections must not count as injected.
#[test]
fn a_query_that_takes_too_long_is_answered_empty_and_records_nothing() {
    let (_tmp, dir) = project();
    let mut server = Server::start(&dir, &[("HANDOFF_MCP_QUERY_BUDGET_MS", "0")]);
    let answer = server.query();
    assert_eq!(answer["timed_out"], true, "{answer}");
    assert_eq!(answer["injected_count"], 0);

    // The index is completed all the same.
    let started = Instant::now();
    while cache_files(&dir).len() < DOCS.len() {
        assert!(started.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(50));
    }
    server.stop();
    assert!(!dir.join(".handoff/docs/injected").exists());
}
