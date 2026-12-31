//! Path forms shared by every place that resolves a project directory.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer};

/// Longest path Windows accepts without the verbatim prefix (`MAX_PATH`,
/// which counts the terminating NUL).
const MAX_PLAIN_LEN: usize = 259;

/// [`std::fs::canonicalize`] in the form users and other programs write.
///
/// On Windows the standard function returns verbatim paths (`\\?\C:\dir`).
/// Such a path never equals the `C:\dir` that Claude Code, git or a user
/// writes for the same directory, and some programs refuse it, so the prefix
/// is dropped where the plain form means the same.
pub fn canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)?;
    if cfg!(windows) {
        if let Some(plain) = canonical.to_str().and_then(strip_verbatim_drive) {
            return Ok(PathBuf::from(plain));
        }
    }
    Ok(canonical)
}

/// Canonicalize a project path while preserving the caller's prefix on macOS.
///
/// `std::fs::canonicalize` resolves every symlink, which on macOS turns
/// `/var/folders/…` into `/private/var/folders/…` (because `/var` →
/// `/private/var`). That is technically correct but breaks round-trip
/// equality: the caller passes `/var/…`, the tool writes `/private/var/…`
/// into the session file, and a later comparison fails.
///
/// This function canonicalizes for correctness (absolute path, `..`
/// resolved, existence verified) but strips the `/private` prefix that
/// macOS adds when the *input* did not have it. On Windows the result has no
/// `\\?\` prefix (see [`canonicalize`]).
pub(crate) fn normalize_project_path(raw: &Path) -> Result<PathBuf> {
    let canon =
        canonicalize(raw).with_context(|| format!("Invalid project path: {}", raw.display()))?;

    #[cfg(target_os = "macos")]
    {
        let raw_str = raw.to_string_lossy();
        let canon_str = canon.to_string_lossy();
        if !raw_str.starts_with("/private/") && canon_str.starts_with("/private/") {
            return Ok(PathBuf::from(&canon_str["/private".len()..]));
        }
    }

    Ok(canon)
}

/// `C:\dir` for `\\?\C:\dir`; `None` for every other form, including verbatim
/// UNC paths and paths the plain form cannot express: too long ones, and names
/// ending in a dot or a space, which Windows would cut off.
fn strip_verbatim_drive(path: &str) -> Option<&str> {
    let plain = path.strip_prefix(r"\\?\")?;
    let bytes = plain.as_bytes();
    let on_drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == br":\";
    let expressible = plain.encode_utf16().count() <= MAX_PLAIN_LEN
        && !plain.split('\\').any(|name| name.ends_with(['.', ' ']));
    (on_drive && expressible).then_some(plain)
}

/// `path` without the verbatim prefix, or unchanged when it has to keep it.
pub(crate) fn plain(path: &str) -> &str {
    strip_verbatim_drive(path).unwrap_or(path)
}

/// The keys another program may have stored the directory `path` under: as it
/// is and, for a Windows drive path, with forward slashes. `~/.claude.json`
/// holds both for the same project.
pub(crate) fn spellings(path: &str) -> Vec<String> {
    let mut found = vec![path.to_string()];
    if path.as_bytes().get(1..3) == Some(br":\") {
        found.push(path.replace('\\', "/"));
    }
    found
}

/// Reads a stored `worktree`. Files written on Windows before v0.51.3 hold the
/// verbatim form; read as is, their session would look like another worktree's.
pub(crate) fn deserialize_worktree<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let stored = Option::<String>::deserialize(deserializer)?;
    Ok(stored.map(|path| plain(&path).to_string()))
}

/// Removes a symlink to a directory, whether or not its target still exists.
/// Windows removes a directory symlink with `remove_dir`, a file symlink with
/// `remove_file`; neither touches the target.
pub(crate) fn remove_dir_symlink(link: &Path) -> std::io::Result<()> {
    if cfg!(windows) && std::fs::remove_dir(link).is_ok() {
        return Ok(());
    }
    std::fs::remove_file(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verbatim_prefix_is_dropped_from_drive_paths_only() {
        assert_eq!(strip_verbatim_drive(r"\\?\C:\a b\c"), Some(r"C:\a b\c"));
        assert_eq!(strip_verbatim_drive(r"\\?\d:\"), Some(r"d:\"));
        for unchanged in [
            r"C:\a",
            "/home/a",
            r"\\?\UNC\srv\share\a",
            r"\\?\Volume{0}\a",
            r"\\?\C:",
            r"\\?\",
            r"\\?\日本:\a",
            r"\\?\C:\a.\b",
            r"\\?\C:\a ",
        ] {
            assert_eq!(strip_verbatim_drive(unchanged), None, "{unchanged}");
        }
    }

    #[test]
    fn a_drive_path_is_also_looked_up_with_forward_slashes() {
        assert_eq!(spellings(r"C:\a\b"), [r"C:\a\b", "C:/a/b"]);
        assert_eq!(spellings(r"/a/b\c"), [r"/a/b\c"]);
        assert_eq!(spellings(""), [""]);
    }

    #[test]
    fn a_path_too_long_for_the_plain_form_keeps_the_prefix() {
        let path = |len: usize| format!(r"\\?\C:\{}", "a".repeat(len - 3));
        assert!(strip_verbatim_drive(&path(MAX_PLAIN_LEN)).is_some());
        assert!(strip_verbatim_drive(&path(MAX_PLAIN_LEN + 1)).is_none());
    }

    #[test]
    fn canonicalize_returns_no_verbatim_prefix_and_names_the_same_directory() {
        let dir = tempfile::tempdir().unwrap();
        let got = canonicalize(dir.path()).unwrap();
        assert!(!got.to_string_lossy().starts_with(r"\\?\"), "{got:?}");
        assert_eq!(
            std::fs::canonicalize(&got).unwrap(),
            std::fs::canonicalize(dir.path()).unwrap()
        );
        assert!(canonicalize(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn a_stored_verbatim_worktree_is_read_in_the_plain_form() {
        #[derive(Deserialize)]
        struct Stored {
            #[serde(default, deserialize_with = "deserialize_worktree")]
            worktree: Option<String>,
        }
        let read = |json: &str| serde_json::from_str::<Stored>(json).unwrap().worktree;
        assert_eq!(
            read(r#"{"worktree":"\\\\?\\C:\\p"}"#).as_deref(),
            Some(r"C:\p")
        );
        assert_eq!(read(r#"{"worktree":"/p"}"#).as_deref(), Some("/p"));
        assert_eq!(read(r#"{"worktree":null}"#), None);
        assert_eq!(read("{}"), None);
    }
}
