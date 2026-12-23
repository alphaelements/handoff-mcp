//! REQ-PDF-050: the bundled compiler reads the font files once. After the
//! first use a compile must not touch the fonts on disk again, and it must be
//! fast. The byte counter is process-wide and this module shares its test
//! binary with every other integration test, so the measurement runs in a child
//! process that runs nothing else.
#![cfg(all(feature = "bundled-typst", target_os = "linux"))]

use std::time::{Duration, Instant};

use handoff_mcp::storage::docs::pdf::bundled::{compile_pdf, font_families, font_store};

const MAIN: &str = "/main.typ";

const CJK_SOURCE: &str = "\
= こんにちは世界

日本語のテスト文書です。漢字、ひらがな、カタカナ、ABC xyz 0123456789。

#table(columns: 2, [項目], [値], [テスト], [100])

$ x^2 + y^2 = z^2 $

#lorem(200)
";

/// Bytes this process has asked the kernel to read (`rchar` in /proc/self/io).
fn bytes_read() -> u64 {
    std::fs::read_to_string("/proc/self/io")
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("rchar:"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

/// Marks the child process that does the measuring.
const CHILD_ENV: &str = "HANDOFF_TEST_FONT_CACHE_CHILD";

#[test]
fn after_the_first_use_a_compile_does_not_read_fonts_again() {
    if std::env::var_os(CHILD_ENV).is_some() {
        return measure();
    }
    // The test's name as the harness knows it: the module path without the
    // crate, then the function.
    let (_, module) = module_path!().split_once("::").unwrap();
    let name = format!("{module}::after_the_first_use_a_compile_does_not_read_fonts_again");
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name.as_str(), "--exact", "--test-threads=1"])
        .env(CHILD_ENV, "1")
        .output()
        .unwrap();

    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    assert!(child.status.success(), "{output}");
    // A name that matched nothing would also exit successfully.
    assert!(output.contains("1 passed"), "{output}");
}

fn measure() {
    let root = tempfile::tempdir().unwrap();

    // First use: loads every font once. AC1 asks for 5 s on an idle machine;
    // the bound is doubled so a busy CI host does not flake.
    let start = Instant::now();
    let store = font_store();
    let first = compile_pdf(CJK_SOURCE, MAIN, root.path()).unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "first use took {:?}",
        start.elapsed()
    );
    assert!(first.starts_with(b"%PDF-"));

    // Later uses (AC2, AC3): fast, and (almost) no file reads.
    let before = bytes_read();
    let start = Instant::now();
    let second = compile_pdf(CJK_SOURCE, MAIN, root.path()).unwrap();
    let elapsed = start.elapsed();
    let read = bytes_read() - before;
    assert!(second.starts_with(b"%PDF-"));
    assert!(
        elapsed < Duration::from_secs(1),
        "second compile took {elapsed:?}"
    );
    assert!(
        read < 1024 * 1024,
        "the second compile read {read} bytes; fonts are being re-read"
    );

    // AC4: font detection reuses the same store.
    let before = bytes_read();
    assert_eq!(font_families().unwrap(), store.families());
    assert!(bytes_read() - before < 1024 * 1024);
}
