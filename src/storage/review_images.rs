//! Turns the image path a caller gives for a review board item into the path
//! the board stores (FR-RMAP-023).
//!
//! The board stores every path relative to `.handoff/`, because the item is
//! read from `.handoff/review_board.md`. A caller gives a path relative to the
//! project directory, or an absolute one; the older forms seen from
//! `.handoff/` (`review_board_assets/x.png`, `../design/x.png`) are accepted
//! too. An image outside `.handoff/` is copied into [`ASSETS_DIR`], so the item
//! still shows it after a linked worktree is removed or a test run has written
//! a new picture to the same place.
//!
//! Resolving only reads. The copies are written by [`store_copies`], which the
//! board calls after everything else about the item was accepted.

use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use super::review_assets::{ensure_assets_ignored, ASSETS_DIR};

/// Largest image that is accepted.
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

/// How much of an SVG file is searched for its root element.
const SVG_PROBE_BYTES: usize = 4096;

/// Longest part of the original file name kept in the name of a copy.
const MAX_STEM_CHARS: usize = 60;

/// An image to be written into [`ASSETS_DIR`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageCopy {
    /// Path relative to `.handoff/`.
    pub path: String,
    bytes: Vec<u8>,
}

/// One image path, resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedImage {
    /// The path as the caller gave it.
    pub given: String,
    /// The path as the board stores it.
    pub written: String,
    /// The copy `written` names; `None` when the board can use the file as is.
    pub copy: Option<ImageCopy>,
    pub warning: Option<String>,
}

/// Resolves image paths for one call.
pub struct ImageResolver<'a> {
    project_dir: &'a Path,
    handoff_dir: &'a Path,
}

impl<'a> ImageResolver<'a> {
    pub fn new(project_dir: &'a Path, handoff_dir: &'a Path) -> Self {
        Self {
            project_dir,
            handoff_dir,
        }
    }

    /// Resolves `given`, the value of the argument `field`. Writes nothing.
    pub fn resolve(&self, field: &str, given: &str) -> Result<ResolvedImage> {
        let path = given.trim();
        if path.is_empty() {
            bail!("'{field}': an image path must not be empty");
        }
        if path
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>'))
        {
            bail!(
                "'{field}': an image path must be a single line without '<' or '>' (got {path:?})"
            );
        }
        if is_url(path) {
            return Ok(ResolvedImage {
                given: given.to_string(),
                written: path.to_string(),
                copy: None,
                warning: Some(format!(
                    "'{field}': {path} is a web address: it was stored as it is and not checked. \
                     Save the image in the project to keep it with the item."
                )),
            });
        }

        let roots = self.roots()?;
        let mut tried: Vec<PathBuf> = Vec::new();
        let mut found: Vec<PathBuf> = Vec::new();
        let mut outside = None;
        for candidate in self.candidates(path) {
            if let Ok(real) = candidate.canonicalize() {
                if roots.iter().any(|root| real.starts_with(root)) {
                    if !found.contains(&real) {
                        found.push(real);
                    }
                } else if outside.is_none() {
                    outside = Some(real);
                }
            }
            let shown = without_dots(&candidate);
            if !tried.contains(&shown) {
                tried.push(shown);
            }
        }
        let Some(file) = found.first() else {
            return Err(match outside {
                Some(real) => anyhow::anyhow!(
                    "'{field}': {} is outside the project ({}). Copy the image into the project \
                     first. Nothing was written.",
                    real.display(),
                    self.project_dir.display()
                ),
                None => anyhow::anyhow!(
                    "'{field}': no image at {given:?}. Tried: {}. Give the path relative to the \
                     project directory, or an absolute path. Create the file first, or file the \
                     item without it and add it later with handoff_review_update. Nothing was \
                     written.",
                    tried
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            });
        };
        let warning = found.get(1).map(|other| {
            format!(
                "'{field}': {path:?} names two files; used {}, not {}.",
                file.display(),
                other.display()
            )
        });

        let (bytes, extension) = read_image(field, file)?;
        // Compared by real path: `.handoff/` itself may be a link.
        let inside = file.strip_prefix(&roots[0]).ok().and_then(slashed);
        let (written, copy) = match inside {
            Some(relative) => (relative, None),
            None => {
                let path = self.copy_path(file, &bytes, extension);
                let copy = ImageCopy {
                    path: path.clone(),
                    bytes,
                };
                (path, Some(copy))
            }
        };
        if written.contains(['<', '>']) {
            bail!("'{field}': the image path must not contain '<' or '>' ({written:?})");
        }
        Ok(ResolvedImage {
            given: given.to_string(),
            written,
            copy,
            warning,
        })
    }

    /// Where in `.handoff/` the copy goes: under a name that is free or already
    /// holds this very content. The user may have drawn on an earlier copy.
    fn copy_path(&self, file: &Path, bytes: &[u8], extension: &str) -> String {
        let (stem, hash) = copy_name(file, bytes);
        let mut name = format!("{stem}-{hash}");
        let mut number = 1;
        loop {
            let path = format!("{ASSETS_DIR}/{name}.{extension}");
            let target = self.handoff_dir.join(&path);
            let free = std::fs::symlink_metadata(&target)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
            if free || std::fs::read(&target).is_ok_and(|there| there == bytes) {
                return path;
            }
            number += 1;
            name = format!("{stem}-{hash}-{number}");
        }
    }

    /// The real directories an image may be in, `.handoff/` first. The project
    /// of a linked worktree also reaches into its primary checkout, which holds
    /// `.handoff/`.
    fn roots(&self) -> Result<Vec<PathBuf>> {
        let real = |dir: &Path| {
            dir.canonicalize()
                .with_context(|| format!("Failed to resolve {}", dir.display()))
        };
        let mut roots = vec![real(self.handoff_dir)?, real(self.project_dir)?];
        if let Some(primary) = self.handoff_dir.parent().filter(|p| p.is_dir()) {
            roots.push(real(primary)?);
        }
        Ok(roots)
    }

    /// The files `path` may mean, in the order they are preferred.
    fn candidates(&self, path: &str) -> Vec<PathBuf> {
        if Path::new(path).is_absolute() {
            return vec![PathBuf::from(path)];
        }
        let mut candidates = vec![self.project_dir.join(path), self.handoff_dir.join(path)];
        // `.handoff/` need not be in the project directory: see `roots`.
        if let Some(rest) = path
            .strip_prefix("./")
            .unwrap_or(path)
            .strip_prefix(".handoff/")
        {
            candidates.push(self.handoff_dir.join(rest));
        }
        candidates
    }

    /// Warnings for the image links in the text of an item that lead nowhere.
    /// The text is stored as it is, so its links are read from `.handoff/`.
    pub fn check_links(&self, links: &[String]) -> Vec<String> {
        links
            .iter()
            .filter(|link| !is_url(link) && !link.starts_with("data:"))
            .filter(|link| {
                let decoded = link.replace("%20", " ");
                !self.handoff_dir.join(link).is_file() && !self.handoff_dir.join(decoded).is_file()
            })
            .map(|link| {
                format!(
                    "'body': the image link {link:?} does not lead to a file: a link in the text \
                     is read from .handoff/. Give the image in `image_paths` (with \
                     handoff_review_update: `images`) instead; it is then checked and linked for \
                     you."
                )
            })
            .collect()
    }
}

/// Writes `copies` into `.handoff/` and keeps them out of Git. A copy that is
/// already there is left alone, and a file with other content is never replaced.
pub fn store_copies(handoff_dir: &Path, copies: &[ImageCopy]) -> Result<()> {
    let paths: Vec<&str> = copies.iter().map(|c| c.path.as_str()).collect();
    // First, so that the images are never visible to Git.
    ensure_assets_ignored(handoff_dir, &paths)?;
    for copy in copies {
        let target = handoff_dir.join(&copy.path);
        if std::fs::read(&target).is_ok_and(|there| there == copy.bytes) {
            continue;
        }
        if std::fs::symlink_metadata(&target).is_ok() {
            bail!(
                "{} was written meanwhile with other content; it was left as it is. Call again",
                target.display()
            );
        }
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("Failed to create {}", dir.display()))?;
        }
        super::atomic_write(&target, &copy.bytes)
            .with_context(|| format!("Failed to write {}", target.display()))?;
    }
    Ok(())
}

/// Deletes the copies among `paths` (as the board stores them) that nothing in
/// `.handoff/` names any more, and returns them. The caller holds the board
/// lock and has already written the board without the item.
///
/// Only files [`store_copies`] made and nobody changed since are deleted: the
/// name carries the hash of the content. What cannot be read or checked stays.
pub fn remove_unused_copies(handoff_dir: &Path, paths: &[&str]) -> Vec<String> {
    let mut copies: Vec<(&str, String)> = paths
        .iter()
        .filter_map(|path| Some((*path, untouched_copy(handoff_dir, path)?)))
        .collect();
    copies.sort_unstable();
    copies.dedup();
    if copies.is_empty() || drop_named_copies(handoff_dir, &mut copies).is_err() {
        return Vec::new();
    }
    copies
        .into_iter()
        .filter(|(path, _)| std::fs::remove_file(handoff_dir.join(path)).is_ok())
        .map(|(path, _)| path.to_string())
        .collect()
}

/// The end of the file name of `path` from its hash on, when `path` is directly
/// in [`ASSETS_DIR`] and still holds the content its name was made from.
fn untouched_copy(handoff_dir: &Path, path: &str) -> Option<String> {
    let name = path.strip_prefix(ASSETS_DIR)?.strip_prefix('/')?;
    if name.contains(['/', '\\']) {
        return None;
    }
    let file = handoff_dir.join(path);
    if !std::fs::symlink_metadata(&file).ok()?.is_file() {
        return None;
    }
    let (_, hash) = copy_name(&file, &std::fs::read(&file).ok()?);
    // `<stem>-<hash>.<extension>` or `<stem>-<hash>-<number>.<extension>`.
    let start = name.rfind(&format!("-{hash}"))? + 1;
    let (rest, _) = name[start + hash.len()..].rsplit_once('.')?;
    let numbered = rest
        .strip_prefix('-')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    (rest.is_empty() || numbered).then(|| name[start..].to_string())
}

/// Files that hold no text naming an image. Everything else is searched.
const NOT_SEARCHED: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "pdf", "lock", "ttf"];

/// Takes out of `copies` each one that a file below `.handoff/` names. Only the
/// end of the name is looked for: it is plain ASCII, so it is the same in a
/// link, in JSON and in every Unicode form. A directory behind a link is not
/// entered; it is an error, since what it names is not known.
fn drop_named_copies(handoff_dir: &Path, copies: &mut Vec<(&str, String)>) -> std::io::Result<()> {
    let mut directories = vec![handoff_dir.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                let name = entry.file_name();
                if name != ".git" && name != ASSETS_DIR {
                    directories.push(path);
                }
                continue;
            }
            let skipped = path.extension().is_some_and(|extension| {
                NOT_SEARCHED
                    .iter()
                    .any(|other| extension.eq_ignore_ascii_case(other))
            });
            if skipped {
                continue;
            }
            let bytes = match std::fs::metadata(&path) {
                Ok(meta) if meta.is_dir() => {
                    return Err(std::io::Error::other("a directory behind a link"))
                }
                // Such as a socket, which a read could wait for.
                Ok(meta) if !meta.is_file() => continue,
                Ok(_) => std::fs::read(&path),
                Err(e) => Err(e),
            };
            let text = match bytes {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                // Written anew by another process under another name.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            copies.retain(|(_, end)| !text.contains(end.as_str()));
            if copies.is_empty() {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn is_url(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// The content of an image file and the extension that goes with it.
fn read_image(field: &str, file: &Path) -> Result<(Vec<u8>, &'static str)> {
    let meta =
        std::fs::metadata(file).with_context(|| format!("Failed to read {}", file.display()))?;
    if !meta.is_file() {
        bail!(
            "'{field}': {} is not a file. Nothing was written.",
            file.display()
        );
    }
    if meta.len() > MAX_IMAGE_BYTES {
        bail!(
            "'{field}': {} is larger than {} MB. Make it smaller first. Nothing was written.",
            file.display(),
            MAX_IMAGE_BYTES / 1024 / 1024
        );
    }
    let bytes =
        std::fs::read(file).with_context(|| format!("Failed to read {}", file.display()))?;
    let Some(extension) = image_type(file, &bytes) else {
        bail!(
            "'{field}': {} is not a PNG, JPEG, GIF, WebP or SVG image. Nothing was written.",
            file.display()
        );
    };
    Ok((bytes, extension))
}

/// The usual extension of the image type `bytes` have; an SVG, which is plain
/// text, is told by its extension and its root element.
fn image_type(file: &Path, bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("png");
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("jpg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP".as_slice()) {
        return Some("webp");
    }
    let named_svg = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
    let probe = &bytes[..bytes.len().min(SVG_PROBE_BYTES)];
    (named_svg && String::from_utf8_lossy(probe).contains("<svg")).then_some("svg")
}

/// The parts of `<name of the file>-<hash of its content>`.
fn copy_name(file: &Path, bytes: &[u8]) -> (String, String) {
    let stem: String = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .take(MAX_STEM_CHARS)
        .collect();
    let digest = Sha256::digest(bytes);
    let hash = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    (stem, hash)
}

/// `path` with `/` between its parts; `None` when it is not valid Unicode.
fn slashed(path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path.iter().map(|p| p.to_str()).collect();
    Some(parts?.join("/"))
}

/// `path` without `.` and `..`, for messages.
fn without_dots(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\none";
    const OTHER_PNG: &[u8] = b"\x89PNG\r\n\x1a\ntwo";

    fn put(path: PathBuf, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let handoff = project.join(".handoff");
        std::fs::create_dir_all(&handoff).unwrap();
        (tmp, project, handoff)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn every_way_to_write_a_path_gives_the_same_stored_path() {
        let (_tmp, project, handoff) = project();
        put(handoff.join("review_board_assets/a.png"), PNG);
        put(project.join("design/b.png"), PNG);
        let resolver = ImageResolver::new(&project, &handoff);
        let absolute = |p: &str| project.join(p).to_string_lossy().into_owned();

        for given in [
            "review_board_assets/a.png",
            ".handoff/review_board_assets/a.png",
            "./.handoff/review_board_assets/a.png",
            &absolute(".handoff/review_board_assets/a.png"),
        ] {
            let image = resolver.resolve("image_paths", given).unwrap();
            assert_eq!(image.written, "review_board_assets/a.png", "{given}");
            assert_eq!(
                (image.copy, image.warning, image.given.as_str()),
                (None, None, given)
            );
        }
        let written: Vec<String> = ["design/b.png", "../design/b.png", &absolute("design/b.png")]
            .iter()
            .map(|given| {
                let image = resolver.resolve("image_paths", given).unwrap();
                assert_eq!(image.copy.unwrap().path, image.written);
                image.written
            })
            .collect();
        assert!(
            written[0].starts_with("review_board_assets/b-"),
            "{written:?}"
        );
        assert!(written.iter().all(|w| *w == written[0]), "{written:?}");
        // Resolving wrote nothing.
        assert_eq!(names(&handoff.join("review_board_assets")), ["a.png"]);
    }

    #[test]
    fn a_missing_file_names_every_place_that_was_tried() {
        let (_tmp, project, handoff) = project();
        let err = ImageResolver::new(&project, &handoff)
            .resolve("actual_image", "out/x.png")
            .unwrap_err()
            .to_string();
        for part in [
            "'actual_image'".to_string(),
            project.join("out").join("x.png").display().to_string(),
            handoff.join("out").join("x.png").display().to_string(),
            "handoff_review_update".to_string(),
        ] {
            assert!(err.contains(&part), "{part}: {err}");
        }
    }

    #[test]
    fn files_that_are_no_image_of_the_project_are_refused() {
        let (tmp, project, handoff) = project();
        put(tmp.path().join("secret.png"), PNG);
        put(project.join("notes.png"), b"not an image");
        put(project.join("page.svg"), b"<html></html>");
        put(project.join("picture.txt"), b"<svg></svg>");
        std::fs::create_dir(project.join("dir.png")).unwrap();
        let big = std::fs::File::create(project.join("big.png")).unwrap();
        big.set_len(MAX_IMAGE_BYTES + 1).unwrap();
        let outside = tmp.path().join("secret.png").to_string_lossy().into_owned();
        let resolver = ImageResolver::new(&project, &handoff);
        for (given, reason) in [
            (outside.as_str(), "outside the project"),
            ("../secret.png", "outside the project"),
            ("notes.png", "is not a PNG"),
            ("page.svg", "is not a PNG"),
            ("picture.txt", "is not a PNG"),
            ("dir.png", "is not a file"),
            ("big.png", "larger than 10 MB"),
            ("", "must not be empty"),
            ("a\nb.png", "single line"),
            ("<a>.png", "single line"),
        ] {
            let err = resolver
                .resolve("image_paths", given)
                .unwrap_err()
                .to_string();
            assert!(err.contains(reason), "{given:?}: {err}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leaves_the_project_is_refused() {
        let (tmp, project, handoff) = project();
        put(tmp.path().join("secret.png"), PNG);
        std::os::unix::fs::symlink(tmp.path().join("secret.png"), project.join("link.png"))
            .unwrap();
        let err = ImageResolver::new(&project, &handoff)
            .resolve("image_paths", "link.png")
            .unwrap_err()
            .to_string();
        assert!(err.contains("outside the project"), "{err}");
    }

    #[test]
    fn the_project_directory_wins_when_a_path_names_two_files() {
        let (_tmp, project, handoff) = project();
        put(project.join("shots/a.png"), PNG);
        put(handoff.join("shots/a.png"), OTHER_PNG);
        let image = ImageResolver::new(&project, &handoff)
            .resolve("image_paths", "shots/a.png")
            .unwrap();
        assert_eq!(image.copy.unwrap().bytes, PNG);
        assert!(image.warning.unwrap().contains("names two files"));
    }

    #[test]
    fn an_image_of_a_linked_worktree_outlives_it() {
        let (tmp, _project, handoff) = project();
        let worktree = tmp.path().join("worktree");
        put(worktree.join("out/a.png"), PNG);
        put(handoff.join("review_board_assets/old.png"), PNG);
        let resolver = ImageResolver::new(&worktree, &handoff);
        let image = resolver.resolve("image_paths", "out/a.png").unwrap();
        store_copies(&handoff, &[image.copy.unwrap()]).unwrap();
        std::fs::remove_dir_all(worktree.join("out")).unwrap();
        assert_eq!(std::fs::read(handoff.join(&image.written)).unwrap(), PNG);
        // `.handoff/` is in the primary checkout, not in the worktree.
        let old = resolver
            .resolve("image_paths", ".handoff/review_board_assets/old.png")
            .unwrap();
        assert_eq!(old.written, "review_board_assets/old.png");
    }

    #[test]
    fn a_copy_is_stored_once_and_a_new_picture_gets_a_new_name() {
        let (_tmp, project, handoff) = project();
        let resolver = ImageResolver::new(&project, &handoff);
        let store = |bytes: &[u8]| {
            put(project.join("my shots/a (1).PNG"), bytes);
            let image = resolver.resolve("f", "my shots/a (1).PNG").unwrap();
            store_copies(&handoff, &[image.copy.unwrap()]).unwrap();
            image.written
        };
        let first = store(PNG);
        assert_eq!(first, store(PNG));
        let second = store(OTHER_PNG);
        assert_ne!(first, second);
        assert!(first.starts_with("review_board_assets/a--1--") && first.ends_with(".png"));
        assert_eq!(names(&handoff.join(ASSETS_DIR)).len(), 2);
        assert_eq!(std::fs::read(handoff.join(&first)).unwrap(), PNG);
        let ignored = std::fs::read_to_string(handoff.join(".gitignore")).unwrap();
        assert_eq!(ignored, "review_board_assets/\n");
    }

    /// The user may draw on the stored copy to show what they mean.
    #[test]
    fn a_copy_that_was_edited_is_never_replaced() {
        let (_tmp, project, handoff) = project();
        let resolver = ImageResolver::new(&project, &handoff);
        put(project.join("shot.png"), PNG);
        let store = || {
            let image = resolver.resolve("f", "shot.png").unwrap();
            store_copies(&handoff, &[image.copy.unwrap()]).unwrap();
            image.written
        };
        let first = store();
        std::fs::write(handoff.join(&first), OTHER_PNG).unwrap();
        let second = store();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(handoff.join(&first)).unwrap(), OTHER_PNG);
        assert_eq!(std::fs::read(handoff.join(&second)).unwrap(), PNG);
        assert_eq!(second, store(), "the same content is stored once");

        let late = ImageCopy {
            path: first.clone(),
            bytes: PNG.to_vec(),
        };
        assert!(store_copies(&handoff, &[late]).is_err());
        assert_eq!(std::fs::read(handoff.join(&first)).unwrap(), OTHER_PNG);
    }

    #[test]
    fn image_types_are_told_by_content() {
        let name = Path::new("x.svg");
        for (bytes, expected) in [
            (PNG, Some("png")),
            (b"\xff\xd8\xff\xe0", Some("jpg")),
            (b"GIF89a..", Some("gif")),
            (b"RIFF\0\0\0\0WEBPVP8 ", Some("webp")),
            (b"RIFF\0\0\0\0WAVE", None),
            (b"<?xml version=\"1.0\"?><svg/>", Some("svg")),
            (b"", None),
        ] {
            assert_eq!(image_type(name, bytes), expected, "{bytes:?}");
        }
    }

    #[test]
    fn a_web_address_is_kept_with_a_warning() {
        let (_tmp, project, handoff) = project();
        let image = ImageResolver::new(&project, &handoff)
            .resolve("image_paths", "https://example.com/a.png")
            .unwrap();
        assert_eq!(image.written, "https://example.com/a.png");
        assert!(image.copy.is_none() && image.warning.unwrap().contains("not checked"));
    }

    #[test]
    fn links_in_the_text_are_checked_from_the_handoff_directory() {
        let (_tmp, project, handoff) = project();
        put(project.join("design/b 1.png"), PNG);
        let links = [
            "../design/b 1.png",
            "../design/b%201.png",
            "design/b 1.png",
            "https://example.com/a.png",
        ]
        .map(String::from);
        let warnings = ImageResolver::new(&project, &handoff).check_links(&links);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("\"design/b 1.png\""), "{warnings:?}");
    }
}
