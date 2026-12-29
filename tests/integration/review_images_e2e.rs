//! Images of review board items through the MCP tools (RB-010, FR-RMAP-023):
//! every way to write a path, the copies in `review_board_assets/`, what is
//! refused, and the `.handoff/.gitignore` entry (NFR-RB-SEC-001).

use crate::support::images::put_png;

use serde_json::{json, Value};
use tempfile::TempDir;

fn call(name: &str, arguments: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });
    let out =
        handoff_mcp::mcp::protocol::process_line(&req.to_string()).expect("should return response");
    serde_json::from_str(&out).expect("response should be valid JSON")
}

fn json_of(resp: &Value) -> Value {
    assert!(
        !resp["result"]["isError"].as_bool().unwrap_or(false),
        "{resp}"
    );
    serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn project() -> (TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let pd = dir.path().to_string_lossy().to_string();
    call(
        "handoff_init",
        json!({ "project_dir": pd, "project_name": "review-images" }),
    );
    (dir, pd)
}

fn add(pd: &str, title: &str, paths: Value) -> String {
    let v = json_of(&call(
        "handoff_review_add",
        json!({ "project_dir": pd, "title": title, "category": "その他", "image_paths": paths }),
    ));
    v["id"].as_str().unwrap().to_string()
}

fn gitignore_count(dir: &TempDir) -> usize {
    std::fs::read_to_string(dir.path().join(".handoff/.gitignore"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.trim() == "review_board_assets/")
        .count()
}

fn read(pd: &str, id: &str) -> Value {
    json_of(&call(
        "handoff_review_read",
        json!({ "project_dir": pd, "id": id }),
    ))
}

fn error_of(resp: &Value) -> String {
    assert_eq!(resp["result"]["isError"], true, "{resp}");
    resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Every file below `.handoff/`, with its content.
fn snapshot(dir: &TempDir) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut open = vec![dir.path().join(".handoff")];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else {
                files.push((path.clone(), std::fs::read(path).unwrap()));
            }
        }
    }
    files.sort();
    files
}

#[test]
fn every_way_to_write_a_path_is_stored_alike_and_opens_from_the_board() {
    let (dir, pd) = project();
    put_png(dir.path(), "design/my mockup.png");
    put_png(dir.path(), ".handoff/review_board_assets/shot.png");
    let absolute = dir.path().join("design/my mockup.png");
    let reply = json_of(&call(
        "handoff_review_add",
        json!({
            "project_dir": pd, "title": "Mixed", "category": "その他",
            "image_paths": [
                "design/my mockup.png",
                absolute.to_str().unwrap(),
                "../design/my mockup.png",
                ".handoff/review_board_assets/shot.png",
                "review_board_assets/shot.png",
            ],
            "expected_image": "design/my mockup.png",
        }),
    ));
    let images = reply["images"].as_array().unwrap();
    assert_eq!(images.len(), 6, "{reply}");
    let copy = images[0]["written"].as_str().unwrap();
    assert!(
        copy.starts_with("review_board_assets/my-mockup-"),
        "{reply}"
    );
    for (i, image) in images.iter().enumerate() {
        let from_project = !matches!(i, 3 | 4);
        assert_eq!(image["copied"], from_project, "{image}");
        let expected = if from_project {
            copy
        } else {
            "review_board_assets/shot.png"
        };
        assert_eq!(image["written"], expected, "{image}");
    }
    assert_eq!(images[5]["field"], "expected_image");
    assert_eq!(reply["warnings"], json!([]));

    // The original goes away, as with a removed worktree.
    let original = std::fs::read(&absolute).unwrap();
    std::fs::remove_dir_all(dir.path().join("design")).unwrap();
    let item = read(&pd, "R-001");
    assert_eq!(item["expected_image"], copy);
    let stored = dir
        .path()
        .join(".handoff")
        .join(item["images"][0].as_str().unwrap());
    assert_eq!(std::fs::read(stored).unwrap(), original);
    let list = json_of(&call("handoff_review_list", json!({ "project_dir": pd })));
    assert_eq!(list["items"][0]["has_images"], true);
}

#[test]
fn an_image_that_cannot_be_used_is_refused_and_nothing_is_written() {
    let (dir, pd) = project();
    put_png(dir.path(), "good.png");
    std::fs::write(dir.path().join("notes.png"), "text").unwrap();
    let other = tempfile::tempdir().unwrap();
    put_png(other.path(), "a.png");
    let outside = other.path().join("a.png");
    add(&pd, "First", json!([]));
    let hash = read(&pd, "R-001")["content_hash"].clone();
    let before = snapshot(&dir);
    for (path, reason) in [
        ("missing.png", "Tried: "),
        ("notes.png", "is not a PNG"),
        (outside.to_str().unwrap(), "outside the project"),
    ] {
        for field in ["expected_image", "actual_image", "diff_image"] {
            let mut args = json!({ "project_dir": pd, "title": "A", "category": "その他",
                "image_paths": ["good.png"] });
            args[field] = json!(path);
            let err = error_of(&call("handoff_review_add", args));
            assert!(err.contains(reason) && err.contains(field), "{err}");
            let err = error_of(&call(
                "handoff_review_update",
                json!({ "project_dir": pd, "id": "R-001", "expected_hash": hash,
                    "updates": { "images": ["good.png"], field: path } }),
            ));
            assert!(err.contains(reason) && err.contains(field), "{err}");
        }
        let err = error_of(&call(
            "handoff_review_add",
            json!({ "project_dir": pd, "title": "A", "category": "その他",
                "image_paths": ["good.png", path] }),
        ));
        assert!(err.contains(reason) && err.contains("image_paths"), "{err}");
    }
    // An update refused for another reason leaves no copy behind either.
    error_of(&call(
        "handoff_review_update",
        json!({ "project_dir": pd, "id": "R-001", "expected_hash": "stale",
            "updates": { "images": ["good.png"] } }),
    ));
    error_of(&call(
        "handoff_review_add",
        json!({ "project_dir": pd, "title": "A", "category": "その他",
            "body": "## heading", "image_paths": ["good.png"] }),
    ));
    assert_eq!(snapshot(&dir), before);
}

#[test]
fn images_and_comparison_are_changed_by_an_update() {
    let (dir, pd) = project();
    for name in ["old.png", "new.png", "golden.png"] {
        put_png(dir.path(), name);
    }
    add(&pd, "A", json!(["old.png"]));
    let first = read(&pd, "R-001");
    let update = |hash: &Value, updates: Value| {
        json_of(&call(
            "handoff_review_update",
            json!({ "project_dir": pd, "id": "R-001", "expected_hash": hash, "updates": updates }),
        ))
    };
    // The stored paths a read returns are accepted as they are.
    let kept = first["images"][0].clone();
    let done = update(
        &first["content_hash"],
        json!({ "images": [kept, "new.png"], "expected_image": "golden.png",
            "actual_image": "new.png" }),
    );
    assert_eq!(
        done["updated"],
        json!(["images", "expected_image", "actual_image"])
    );
    assert_eq!(done["images"][0]["written"], kept);
    let item = read(&pd, "R-001");
    assert_eq!(item["images"][0], kept);
    assert_eq!(item["images"][1], item["actual_image"]);
    assert_eq!(item["expected_image"], done["images"][2]["written"]);
    for path in [&item["images"][1], &item["expected_image"]] {
        assert!(dir
            .path()
            .join(".handoff")
            .join(path.as_str().unwrap())
            .is_file());
    }
    update(&done["content_hash"], json!({ "actual_image": "" }));
    assert!(read(&pd, "R-001")["actual_image"].is_null());
}

#[test]
fn a_link_in_the_text_that_leads_nowhere_is_a_warning() {
    let (dir, pd) = project();
    put_png(dir.path(), "design/a.png");
    let reply = json_of(&call(
        "handoff_review_add",
        json!({ "project_dir": pd, "title": "A", "category": "その他",
            "body": "![a](../design/a.png)\n![b](design/a.png)\n\n```\n![c](nowhere.png)\n```" }),
    ));
    let warnings = reply["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{reply}");
    let text = warnings[0].as_str().unwrap();
    assert!(
        text.contains("\"design/a.png\"") && text.contains("image_paths"),
        "{text}"
    );
}

#[test]
fn a_copied_image_ignores_the_assets_dir_exactly_once() {
    let (dir, pd) = project();
    for name in ["a.png", "b.png"] {
        put_png(dir.path(), name);
    }
    assert_eq!(gitignore_count(&dir), 0);
    let before = std::fs::read_to_string(dir.path().join(".handoff/.gitignore")).unwrap();
    add(&pd, "A", json!(["a.png"]));
    add(&pd, "B", json!(["b.png"]));
    assert_eq!(gitignore_count(&dir), 1);
    let after = std::fs::read_to_string(dir.path().join(".handoff/.gitignore")).unwrap();
    assert!(after.starts_with(&before), "existing entries are kept");
}

/// Whoever reads the schema learns which directory a path starts from.
#[test]
fn every_image_argument_says_where_its_path_starts() {
    let tools = handoff_mcp::mcp::tools::all_tool_definitions();
    let schema = |name: &str| {
        let tool = tools.iter().find(|t| t.name == name).unwrap();
        tool.input_schema["properties"].clone()
    };
    let add = schema("handoff_review_add");
    let update = schema("handoff_review_update")["updates"]["properties"].clone();
    for (fields, properties) in [
        (
            [
                "image_paths",
                "expected_image",
                "actual_image",
                "diff_image",
            ],
            &add,
        ),
        (
            ["images", "expected_image", "actual_image", "diff_image"],
            &update,
        ),
    ] {
        for field in fields {
            let text = properties[field]["description"].as_str().unwrap();
            assert!(
                text.contains("relative to the project directory") && text.contains("absolute"),
                "{field}: {text}"
            );
        }
    }
    assert!(add["image_paths"]["description"]
        .as_str()
        .unwrap()
        .contains("project_dir"));
}

fn resolve(pd: &str, id: &str, more: Value) -> Value {
    let mut arguments = json!({ "project_dir": pd, "id": id, "decision": "ok" });
    for (key, value) in more.as_object().unwrap() {
        arguments[key] = value.clone();
    }
    json_of(&call("handoff_review_resolve", arguments))
}

/// The copies made for an item go when it is resolved; what is still named
/// somewhere, was drawn on, or is no copy stays.
#[test]
fn copies_go_with_the_last_item_that_shows_them() {
    let (dir, pd) = project();
    let handoff = dir.path().join(".handoff");
    let there = |path: &str| handoff.join(path).exists();
    for name in ["a.png", "b.png", "c.png", "d.png"] {
        put_png(dir.path(), name);
    }
    let shown = |id: &str| read(&pd, id)["images"][0].as_str().unwrap().to_string();

    // Two items share one copy.
    let first = add(&pd, "First", json!(["a.png"]));
    let second = add(&pd, "Second", json!(["a.png"]));
    let copy = shown(&first);
    assert_eq!(copy, shown(&second));
    assert_eq!(resolve(&pd, &first, json!({}))["removed_images"], json!([]));
    assert!(there(&copy));
    assert_eq!(
        resolve(&pd, &second, json!({}))["removed_images"],
        json!([copy])
    );
    assert!(!there(&copy));
    assert!(dir.path().join("a.png").exists(), "the original stays");

    // The user drew on the copy.
    let id = add(&pd, "Drawn on", json!(["b.png"]));
    let copy = shown(&id);
    std::fs::write(handoff.join(&copy), b"\x89PNG\r\n\x1a\nmarked").unwrap();
    assert_eq!(resolve(&pd, &id, json!({}))["removed_images"], json!([]));
    assert!(there(&copy));

    // The task of an escalated item takes the links with it.
    let id = add(&pd, "Escalated", json!(["c.png"]));
    let copy = shown(&id);
    resolve(&pd, &id, json!({ "escalate": true }));
    assert!(there(&copy));

    // A file the user keeps in `.handoff/` is no copy.
    put_png(&handoff, "review_board_assets/own.png");
    let id = add(&pd, "Own", json!([".handoff/review_board_assets/own.png"]));
    resolve(&pd, &id, json!({}));
    assert!(there("review_board_assets/own.png"));
}

/// Whatever way a file in `.handoff/` writes the name, the image stays.
#[test]
fn a_copy_named_in_another_spelling_stays() {
    for (file, prefix) in [
        ("notes.html", "%E5%9B%B3-a"),
        ("data.json", "\\u56f3-a"),
        ("notes", "図-a"),
    ] {
        let (dir, pd) = project();
        std::fs::write(dir.path().join("図 a.png"), b"\x89PNG\r\n\x1a\nx").unwrap();
        let id = add(&pd, "Look", json!(["図 a.png"]));
        let assets = dir.path().join(".handoff/review_board_assets");
        let copy = std::fs::read_dir(&assets).unwrap().next().unwrap().unwrap();
        let name = copy.file_name().into_string().unwrap();
        let hash = name.rsplit_once('-').unwrap().1;
        let link = format!("{prefix}-{hash}");
        std::fs::write(dir.path().join(".handoff").join(file), link).unwrap();
        resolve(&pd, &id, json!({}));
        assert!(copy.path().exists(), "{file}");
    }
}
