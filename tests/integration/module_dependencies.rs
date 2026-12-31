//! The top-level modules of `src/` depend on each other in one direction
//! (NFR-V0540-102), so that they can be split into crates.
//!
//! `LAYERS` is the order: a module uses only modules listed before it, tests
//! included. The sources are read as text without comments and literals; every
//! `crate::<module>` counts, also inside `use crate::{...}` and when `super::`
//! leads up to the root, and so do the macros of `output` and a source file that
//! is included. What would hide the module (`crate::*`, `crate as`) is refused.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// From the bottom up. A new top-level module has to be placed here.
const LAYERS: &[&str] = &[
    "output",
    "semantic",
    "storage",
    "worktree",
    "scheduling",
    "charts",
    "context",
    "roadmap",
    "trace",
    "report",
    "setup",
    "verify",
    "release",
    "mcp",
    "cli",
];
/// Names at the root of the crate that belong to a module.
const ROOT_ITEMS: &[(&str, &str)] = &[
    ("out", "output"),
    ("outln", "output"),
    ("errln", "output"),
    ("semantic_model", "semantic"),
];
/// The roots of the crate, which name every module.
const ROOTS: &[&str] = &["lib.rs", "main.rs"];

/// Where a module uses another: `file:line`, per (user, used).
type Uses = BTreeMap<(String, String), Vec<String>>;

fn source_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// `text` with comments, strings and character literals blanked, line breaks
/// kept.
fn code_only(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    let mut code = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        let in_word = i > 0 && (at(i - 1).is_alphanumeric() || at(i - 1) == '_');
        match at(i) {
            '/' if at(i + 1) == '/' => {
                while i < chars.len() && at(i) != '\n' {
                    i += 1;
                }
            }
            '/' if at(i + 1) == '*' => {
                let mut depth = 0;
                loop {
                    match (at(i), at(i + 1)) {
                        ('/', '*') => (depth, i) = (depth + 1, i + 2),
                        ('*', '/') => (depth, i) = (depth - 1, i + 2),
                        _ => i += 1,
                    }
                    if depth == 0 || i >= chars.len() {
                        break;
                    }
                }
            }
            'r' if !in_word || at(i - 1) == 'b' => {
                let hashes = (i + 1..).take_while(|&j| at(j) == '#').count();
                if at(i + 1 + hashes) != '"' {
                    code.push('r');
                    i += 1;
                    continue;
                }
                i += hashes + 2;
                let closes = |i: usize| at(i) == '"' && (1..=hashes).all(|n| at(i + n) == '#');
                while i < chars.len() && !closes(i) {
                    i += 1;
                }
                i += 1 + hashes;
            }
            '"' => {
                i += 1;
                while i < chars.len() && at(i) != '"' {
                    i += if at(i) == '\\' { 2 } else { 1 };
                }
                i += 1;
            }
            '\'' if at(i + 1) == '\\' => {
                i += 3;
                while i < chars.len() && at(i) != '\'' {
                    i += 1;
                }
                i += 1;
            }
            '\'' if at(i + 2) == '\'' => i += 3,
            other => {
                code.push(other);
                i += 1;
                continue;
            }
        }
        code.push(' ');
        let end = i.min(chars.len());
        code.extend(chars[start..end].iter().filter(|&&c| c == '\n'));
    }
    code
}

/// The name that stands for a use which does not say of what.
const HIDDEN: &str = "*";

/// The names that follow the root of the crate in `code`, with their line: after
/// `crate::`, and after as many `super::` as lead out of a file `depth` modules
/// below the root.
fn names_at_root(code: &str, depth: usize) -> Vec<(String, usize)> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let first_word = |text: &str| -> String {
        let text = text.trim_start();
        if text.starts_with('*') {
            return HIDDEN.to_string();
        }
        text.chars().take_while(|c| is_word(*c)).collect()
    };
    let after = |text: &str, token: &str| -> Option<usize> {
        let rest = text.trim_start().strip_prefix(token)?;
        Some(text.len() - rest.len())
    };
    let mut names = Vec::new();
    let mut position = 0;
    while let Some(found) = code[position..].find(|c: char| is_word(c)) {
        let start = position + found;
        let word: String = code[start..].chars().take_while(|c| is_word(*c)).collect();
        position = start + word.len();
        let line = code[..start].matches('\n').count() + 1;
        if word == "crate" {
            let renamed = code[position..].trim_start().strip_prefix("as ");
            if renamed.is_some() && !code[..start].trim_end().ends_with("extern") {
                names.push((HIDDEN.to_string(), line));
            }
        } else if word != "super" {
            continue;
        }
        let Some(colons) = after(&code[position..], "::") else {
            continue;
        };
        position += colons;
        if word == "super" {
            let mut steps = 1;
            while let Some(more) = after(&code[position..], "super")
                .and_then(|n| Some(n + after(&code[position + n..], "::")?))
            {
                steps += 1;
                position += more;
            }
            if steps < depth {
                continue;
            }
        }
        let path = code[position..].trim_start();
        let Some(group) = path.strip_prefix('{') else {
            names.push((first_word(path), line));
            continue;
        };
        // The first word of every entry of the outer braces.
        let (mut braces, mut entry_starts) = (1, vec![0]);
        for (i, c) in group.char_indices() {
            match c {
                '{' => braces += 1,
                '}' => braces -= 1,
                ',' if braces == 1 => entry_starts.push(i + 1),
                _ => {}
            }
            if braces == 0 {
                break;
            }
        }
        // Nothing follows a trailing comma.
        let entries = entry_starts.into_iter().map(|i| first_word(&group[i..]));
        names.extend(
            entries
                .filter(|name| !name.is_empty())
                .map(|name| (name, line)),
        );
    }
    names
}

/// How many modules a file lies below the root of the crate.
fn depth_of(relative: &Path) -> usize {
    let is_mod = relative.file_name().is_some_and(|name| name == "mod.rs");
    relative.components().count() - usize::from(is_mod)
}

/// The Rust sources a file includes, relative to `src/`, with their line.
fn included_sources(text: &str, relative: &Path) -> Vec<(PathBuf, usize)> {
    let mut included = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let names_a_file = line.contains("include") || line.contains("#[path");
        if !names_a_file || line.trim_start().starts_with("//") {
            continue;
        }
        for literal in line.split('"').skip(1).step_by(2) {
            let mut path = relative.parent().unwrap().to_path_buf();
            let mut outside = false;
            for part in literal.split('/') {
                match part {
                    ".." => outside |= !path.pop(),
                    "." => {}
                    part => path.push(part),
                }
            }
            if !outside && path.extension().is_some_and(|e| e == "rs") {
                included.push((path, i + 1));
            }
        }
    }
    included
}

fn module_of(relative: &Path) -> String {
    let first = relative.components().next().unwrap();
    let first = Path::new(first.as_os_str());
    first.file_stem().unwrap().to_string_lossy().into_owned()
}

fn collect(dir: &Path, root: &Path, uses: &mut Uses, modules: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, root, uses, modules);
            continue;
        }
        let relative = path.strip_prefix(root).unwrap();
        let is_root = ROOTS.iter().any(|name| relative == Path::new(name));
        if path.extension().is_none_or(|e| e != "rs") || is_root {
            continue;
        }
        let user = module_of(relative);
        modules.insert(user.clone());
        let text = std::fs::read_to_string(&path).unwrap();
        let depth = depth_of(relative);
        let mut names = names_at_root(&code_only(&text), depth);
        // From a module below, `super::` may also lead to a neighbour.
        let known =
            |name: &str| LAYERS.contains(&name) || ROOT_ITEMS.iter().any(|(item, _)| *item == name);
        names.retain(|(name, line)| {
            let text = text.lines().nth(line - 1).unwrap_or_default();
            known(name) || text.contains("crate")
        });
        names.extend(
            included_sources(&text, relative)
                .into_iter()
                .map(|(file, line)| (module_of(&file), line)),
        );
        for (name, line) in names {
            let used = ROOT_ITEMS
                .iter()
                .find(|(item, _)| *item == name)
                .map_or(name.as_str(), |(_, module)| module);
            if used != user {
                uses.entry((user.clone(), used.to_string()))
                    .or_default()
                    .push(format!("{}:{line}", relative.display()));
            }
        }
    }
}

/// The shortest way from `from` back to `to`.
fn path_between(uses: &Uses, from: &str, to: &str) -> Option<Vec<String>> {
    let mut ways = std::collections::VecDeque::from([vec![from.to_string()]]);
    let mut seen = BTreeSet::from([from.to_string()]);
    while let Some(way) = ways.pop_front() {
        let last = way.last().unwrap();
        if last == to {
            return Some(way);
        }
        for (_, next) in uses.keys().filter(|(user, _)| user == last) {
            if seen.insert(next.clone()) {
                ways.push_back([way.clone(), vec![next.clone()]].concat());
            }
        }
    }
    None
}

/// What is wrong with the uses, one line each.
fn problems(uses: &Uses, layers: &[&str]) -> Vec<String> {
    let layer = |module: &str| layers.iter().position(|name| *name == module);
    let mut problems = Vec::new();
    for ((user, used), places) in uses {
        let places = places.join(", ");
        match (layer(user), layer(used)) {
            (Some(above), Some(below)) if below < above => {}
            (Some(_), Some(_)) => {
                let cycle = path_between(uses, used, user).map_or_else(
                    || "against the order of LAYERS".to_string(),
                    |way| format!("cycle: {user} -> {}", way.join(" -> ")),
                );
                problems.push(format!("{user} uses {used} ({cycle}) at {places}"));
            }
            _ => problems.push(format!(
                "{user} uses {used}: a name that is not in LAYERS, at {places}"
            )),
        }
    }
    problems
}

#[test]
fn modules_depend_in_one_direction() {
    let (mut uses, mut modules) = (Uses::new(), BTreeSet::new());
    let root = source_dir();
    collect(&root, &root, &mut uses, &mut modules);
    let placed: BTreeSet<String> = LAYERS.iter().map(|name| name.to_string()).collect();
    assert_eq!(modules, placed, "LAYERS has to list the modules of src/");
    // The reading works: these are known to be there.
    for (user, used) in [("cli", "mcp"), ("mcp", "storage"), ("trace", "storage")] {
        assert!(
            uses.contains_key(&(user.into(), used.into())),
            "{user} -> {used} was not found"
        );
    }
    let problems = problems(&uses, LAYERS);
    assert!(
        problems.is_empty(),
        "move what is shared to the lower module:\n{}",
        problems.join("\n")
    );
}

#[test]
fn a_cycle_is_reported_with_its_path() {
    let layers = ["a", "b", "c"];
    let edge = |user: &str, used: &str| {
        (
            (user.to_string(), used.to_string()),
            vec![format!("{user}.rs:1")],
        )
    };
    let mut uses = Uses::from([edge("b", "a"), edge("c", "b")]);
    assert_eq!(problems(&uses, &layers), Vec::<String>::new());
    uses.extend([edge("a", "c")]);
    assert_eq!(
        problems(&uses, &layers),
        ["a uses c (cycle: a -> c -> b -> a) at a.rs:1"]
    );
}

#[test]
fn only_paths_in_code_count() {
    let code = code_only(
        r####"
// crate::one
/* crate::two /* nested */ crate::two */
const S: &str = "crate::three \" crate::three";
const R: &str = r#"crate::four " "#;
const C: [char; 3] = ['"', '\'', '\u{22}'];
fn f<'a>(x: &'a str) { crate::five::g(x); mycrate::six(); }
use crate::{
    seven::{self, eight::Nine},
    ten,
};
pub(crate) fn g() {}
"####,
    );
    let names = names_at_root(&code, 1);
    assert_eq!(
        names,
        [
            ("five".to_string(), 7),
            ("seven".to_string(), 8),
            ("ten".to_string(), 8)
        ]
    );
}

#[test]
fn other_ways_to_the_root_count_too() {
    let names = |code: &str, depth| -> Vec<String> {
        let names = names_at_root(code, depth);
        names.into_iter().map(|(name, _)| name).collect()
    };
    let up = "use super::super::mcp::x; fn f() { super :: super::{cli, setup::y}; }";
    assert_eq!(names(up, 2), ["mcp", "cli", "setup"]);
    assert_eq!(names(up, 3), Vec::<String>::new());
    assert_eq!(names("use super::mcp;", 1), ["mcp"]);
    for hidden in ["use crate::*;", "use crate::{*};", "use crate as root;"] {
        assert_eq!(names(hidden, 1), [HIDDEN], "{hidden}");
    }
    assert_eq!(depth_of(Path::new("setup.rs")), 1);
    assert_eq!(depth_of(Path::new("trace/mod.rs")), 1);
    assert_eq!(depth_of(Path::new("setup/doctor.rs")), 2);

    let text =
        "include_str!(\"../mcp/tools.rs\")\ninclude_str!(\"../../README.md\")\n#[path = \"x.rs\"]";
    assert_eq!(
        included_sources(text, Path::new("setup/doctor.rs")),
        [
            (PathBuf::from("mcp/tools.rs"), 1),
            (PathBuf::from("setup/x.rs"), 3)
        ]
    );
}
