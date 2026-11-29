//! Real-binary E2E: `handoff_get_metrics` returns a `roadmap` section when
//! milestones are defined (same schema as `handoff_dashboard`'s per-project
//! roadmap), and omits it when none are.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{json, Value};

fn binary() -> PathBuf {
    let mut path = std::env::current_exe()
        .expect("current_exe")
        .parent()
        .expect("parent")
        .parent()
        .expect("parent")
        .to_path_buf();
    path.push("handoff-mcp");
    path
}

struct Server {
    child: Child,
    stdin: std::process::ChildStdin,
    lines: Receiver<String>,
    next_id: u64,
}

impl Server {
    fn spawn() -> Self {
        let mut cmd = Command::new(binary());
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("failed to spawn handoff-mcp server");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut buf = String::new();
                match reader.read_line(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => {
                        if tx.send(buf.trim_end().to_string()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        Server {
            child,
            stdin,
            lines: rx,
            next_id: 1,
        }
    }

    fn call_raw(&mut self, name: &str, arguments: Value) -> String {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        });
        writeln!(self.stdin, "{req}").expect("write to server stdin");
        self.stdin.flush().expect("flush server stdin");

        let line = self
            .lines
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("no response for {name} within 10s"));
        let resp: Value = serde_json::from_str(&line).expect("valid JSON-RPC response");
        assert_eq!(resp["id"], id, "response id must match request id");
        assert!(
            !resp["result"]["isError"].as_bool().unwrap_or(false),
            "{name} failed: {resp}"
        );
        resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let text = self.call_raw(name, arguments);
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn project(name: &str) -> (tempfile::TempDir, PathBuf, Server) {
    let tmp = tempfile::tempdir().expect("temp dir");
    let dir = tmp.path().join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    let mut server = Server::spawn();
    server.call(
        "handoff_init",
        json!({ "project_dir": dir.to_string_lossy(), "project_name": name }),
    );
    (tmp, dir, server)
}

fn create_task(server: &mut Server, dir: &Path, title: &str, milestone: &str) -> String {
    let created = server.call_raw(
        "handoff_update_task",
        json!({
            "project_dir": dir.to_string_lossy(),
            "task": { "title": title, "schedule": { "estimate_hours": 1.0, "milestone": milestone } },
        }),
    );
    let id = created
        .trim_start_matches("Created task ")
        .split(':')
        .next()
        .unwrap_or_default()
        .to_string();
    assert!(!id.is_empty(), "could not extract task id from: {created}");
    id
}

#[test]
fn metrics_roadmap_present_with_milestones() {
    let (_tmp, dir, mut server) = project("roadmap-test");
    let pd = dir.to_string_lossy().to_string();

    server.call(
        "handoff_add_milestone",
        json!({ "project_dir": pd, "name": "v1", "date": "2027-06-01", "order": 1 }),
    );

    let t1 = create_task(&mut server, &dir, "Feature A", "v1");
    server.call_raw(
        "handoff_update_task",
        json!({ "project_dir": pd, "task": { "id": t1, "status": "done" } }),
    );
    create_task(&mut server, &dir, "Feature B", "v1");

    let metrics = server.call("handoff_get_metrics", json!({ "project_dir": pd }));

    let roadmap = &metrics["roadmap"];
    assert!(
        !roadmap.is_null(),
        "roadmap must be present when milestones are defined: {metrics}"
    );
    assert_eq!(roadmap["source"], "milestone_fallback");
    assert_eq!(roadmap["migration_available"], true);

    let ms = &roadmap["milestones"];
    assert_eq!(ms.as_array().unwrap().len(), 1);
    assert_eq!(ms[0]["name"], "v1");
    assert_eq!(ms[0]["progress"]["done"], 1);
    assert_eq!(ms[0]["progress"]["total"], 2);

    let tasks = ms[0]["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
}

#[test]
fn metrics_roadmap_absent_without_milestones() {
    let (_tmp, dir, mut server) = project("no-milestone-test");
    let pd = dir.to_string_lossy().to_string();

    create_task(&mut server, &dir, "Some task", "");

    let metrics = server.call("handoff_get_metrics", json!({ "project_dir": pd }));
    assert!(
        metrics.get("roadmap").is_none() || metrics["roadmap"].is_null(),
        "roadmap must be absent when no milestones: {metrics}"
    );
}
