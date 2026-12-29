//! Image files for the review board tests.

use std::path::Path;

/// Writes a file that passes for a PNG at `dir/relative`. The content differs
/// per path, as real pictures do.
pub fn put_png(dir: &Path, relative: &str) {
    let path = dir.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bytes = [b"\x89PNG\r\n\x1a\n".as_slice(), relative.as_bytes()].concat();
    std::fs::write(path, bytes).unwrap();
}
