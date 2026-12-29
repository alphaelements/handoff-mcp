//! Warnings about evidence that names a file nobody can open.
//!
//! Evidence is recorded all the same: a CI job may record a result before the
//! file is copied into place, and an entry may be any text (a test name, a web
//! address), so only what is clearly a path is looked at.

use std::path::Path;

use super::HandlerContext;
use crate::storage::paths::canonicalize;

/// Extensions that make a bare name a file. Test names and versions have dots
/// too (`com.example.LoginTest`, `v1.2.rc1`), so any other name needs a
/// directory in front.
const EVIDENCE_EXTENSIONS: [&str; 19] = [
    "png", "jpg", "jpeg", "gif", "webp", "svg", "pdf", "txt", "log", "md", "json", "jsonl", "xml",
    "html", "csv", "zip", "mp4", "webm", "har",
];

/// The file `text` names, without a `:line` or `#anchor` behind it; `None`
/// when it does not read like a path.
fn as_path(text: &str) -> Option<&str> {
    let text = text.trim();
    if text.is_empty() || text.contains("://") || text.contains("::") {
        return None;
    }
    if text.chars().any(char::is_whitespace) {
        return None;
    }
    let mut path = text.split('#').next().unwrap_or(text);
    while let Some((head, tail)) = path.rsplit_once(':') {
        if tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            break;
        }
        path = head;
    }
    let extension = Path::new(path).extension()?.to_str()?;
    let named = (1..=5).contains(&extension.len())
        && extension.bytes().all(|b| b.is_ascii_alphanumeric())
        && extension.bytes().any(|b| b.is_ascii_alphabetic());
    let known = EVIDENCE_EXTENSIONS
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known));
    (known || named && path.contains(['/', '\\'])).then_some(path)
}

/// Why the file `evidence` names cannot be opened by a reader of the record;
/// `None` when it can, or when `evidence` is not a path.
pub(super) fn warning(ctx: &HandlerContext, field: &str, evidence: &str) -> Option<String> {
    let path = as_path(evidence)?;
    let file = super::resolve_project_path(&ctx.project_dir, path);
    if !file.exists() {
        return Some(format!(
            "{field}: {evidence:?} was recorded, but there is no file {}. Give the path relative \
             to the project directory, and put the file there",
            file.display()
        ));
    }
    let real = |path: &Path| canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let handoff_dir = real(&ctx.handoff_dir);
    // In a linked worktree `.handoff/` lies in the primary one, whose files
    // are as good.
    let primary = handoff_dir.parent().unwrap_or(&handoff_dir);
    let file = real(&file);
    let inside = file.starts_with(real(&ctx.project_dir)) || file.starts_with(primary);
    (!inside).then(|| {
        format!(
            "{field}: {evidence:?} was recorded, but it lies outside the project, where other \
             people and later reports cannot open it. Copy the file into the project and give its \
             path relative to the project directory"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_file_names_are_paths() {
        for (text, path) in [
            ("shots/a.png", Some("shots/a.png")),
            ("src/a.rs:12", Some("src/a.rs")),
            ("src/a.rs:12-20", Some("src/a.rs")),
            ("docs/a.md#part", Some("docs/a.md")),
            ("module::test_name", None),
            ("https://example.com/a.png", None),
            ("cargo test a.rs", None),
            ("12 passed", None),
            ("v0.53", None),
            ("login.PNG", Some("login.PNG")),
            ("com.example.LoginTest", None),
            ("LoginTest.run", None),
            ("alice@example.com", None),
            ("v1.2.rc1", None),
            ("10.5s", None),
            ("ci/1234", None),
            ("", None),
        ] {
            assert_eq!(as_path(text), path, "{text:?}");
        }
    }

    #[test]
    fn missing_and_outside_files_are_named() {
        let tmp = tempfile::tempdir().unwrap();
        let project_dir = tmp.path().join("p");
        std::fs::create_dir_all(project_dir.join("shots")).unwrap();
        std::fs::write(project_dir.join("shots/a.png"), "x").unwrap();
        std::fs::write(tmp.path().join("b.png"), "x").unwrap();
        let ctx = HandlerContext {
            agent_id: None,
            handoff_dir: project_dir.join(".handoff"),
            project_dir,
        };
        let told = |text: &str| warning(&ctx, "evidence", text).unwrap_or_default();
        assert_eq!(told("shots/a.png"), "");
        assert_eq!(told("shots/../shots/a.png"), "");
        assert_eq!(told("just a note"), "");
        assert!(told("shots/none.png").contains("no file"));
        assert!(told("../b.png").contains("outside the project"));
        let outside = tmp.path().join("b.png");
        assert!(told(outside.to_str().unwrap()).contains("outside the project"));
    }
}
