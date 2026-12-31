//! Command inference for `handoff-mcp setup` (SPEC-ONB-001, SPEC-ONB-093).
//!
//! Reads the project's build manifests and proposes values for the
//! `[commands]` section of `.handoff/config.toml`. A proposal is only made for
//! a key the manifest actually declares, so a wrong guess never reaches the
//! config: a key with no evidence stays unset and the user fills it in.
//!
//! Layouts this module does not know (a `Makefile`, a Gradle build, ...) are
//! not an error. They simply yield no proposal, and a manifest that cannot be
//! parsed is skipped with a note.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value as JsonValue;

use crate::storage::config::TEST_SCOPED;

/// What [`infer_commands`] found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Inference {
    /// Proposed command per `[commands]` key.
    pub commands: BTreeMap<&'static str, String>,
    /// `[commands] test_scoped`, for the proposed `test` only.
    pub test_scoped: Option<Vec<String>>,
    /// What in which manifest a proposal rests on, by key.
    pub basis: BTreeMap<&'static str, &'static str>,
    /// One line per manifest that exists but could not be used.
    pub notes: Vec<String>,
}

/// `package.json` script names that map one-to-one onto a `[commands]` key.
const PACKAGE_JSON_SCRIPT_KEYS: &[(&str, &str)] = &[
    ("build", "scripts.build of package.json"),
    ("test", "scripts.test of package.json"),
    ("lint", "scripts.lint of package.json"),
    ("format", "scripts.format of package.json"),
    (TYPECHECK, "scripts.typecheck of package.json"),
];

const TYPECHECK: &str = "typecheck";

/// The `test` script `npm init` writes. It always exits 1, so it says "no
/// tests yet", not "this is the test command".
const NPM_INIT_TEST_PLACEHOLDER: &str = "no test specified";

/// Proposes `[commands]` values from the manifests in `project_dir`.
///
/// Sources are consulted in a fixed order (`package.json`, `Cargo.toml`,
/// `pyproject.toml`) and the first one that declares a key wins it.
pub(crate) fn infer_commands(project_dir: &Path) -> Inference {
    let mut inference = Inference::default();
    let sources: [(&str, ManifestReader); 3] = [
        ("package.json", from_package_json),
        ("Cargo.toml", from_cargo_toml),
        ("pyproject.toml", from_pyproject_toml),
    ];
    let certain = !has_several_projects(project_dir);
    for (file_name, read) in sources {
        let path = project_dir.join(file_name);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                inference
                    .notes
                    .push(format!("{file_name}: could not be read, ignored ({e})"));
                continue;
            }
        };
        match read(&text, project_dir) {
            Ok(found) => inference.take(found, certain),
            Err(reason) => inference.notes.push(format!(
                "{file_name}: could not be parsed, ignored ({reason})"
            )),
        }
    }
    inference
}

/// What one manifest declares.
#[derive(Debug, Default)]
struct Found {
    /// Key, command, and what of the manifest says so.
    commands: Vec<(&'static str, String, &'static str)>,
    /// What is only right when the directory holds this one project: the light
    /// check, and `test_scoped` for the `test` above.
    typecheck: Option<(String, &'static str)>,
    test_scoped: Option<(Vec<String>, &'static str)>,
}

impl Inference {
    /// Takes over what no earlier manifest declared. `certain`: the directory
    /// holds a single project.
    fn take(&mut self, found: Found, certain: bool) {
        let typecheck = found.typecheck.filter(|_| certain);
        let commands = found
            .commands
            .into_iter()
            .chain(typecheck.map(|(command, basis)| (TYPECHECK, command, basis)));
        for (key, command, basis) in commands {
            if let std::collections::btree_map::Entry::Vacant(entry) = self.commands.entry(key) {
                entry.insert(command);
                self.basis.insert(key, basis);
            }
        }
        if let Some((args, basis)) = found.test_scoped.filter(|_| certain) {
            self.test_scoped = Some(args);
            self.basis.insert(TEST_SCOPED, basis);
        }
    }
}

/// Signs of several projects, or of a build this module cannot read, beside
/// the manifests: what fits one of them may be wrong for the whole.
const OTHER_PROJECT_FILES: &[&str] = &[
    "pnpm-workspace.yaml",
    "lerna.json",
    "nx.json",
    "turbo.json",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "go.mod",
    "go.work",
    "Gemfile",
    "composer.json",
    "mix.exs",
    "Package.swift",
    "pubspec.yaml",
    "deno.json",
    "CMakeLists.txt",
];
/// The same, by the end of the name.
const OTHER_PROJECT_ENDINGS: &[&str] = &[".sln", ".slnx", ".csproj", ".fsproj", ".vbproj"];

fn has_several_projects(project_dir: &Path) -> bool {
    let present = |name: &&&str| project_dir.join(name).exists();
    let manifests = ["package.json", "Cargo.toml", "pyproject.toml"];
    let root = |name: &str| std::fs::read_to_string(project_dir.join(name)).unwrap_or_default();
    let declares = |manifest: Option<toml::Value>, key: &str| {
        manifest.is_some_and(|manifest| manifest.get(key).is_some())
    };
    manifests.iter().filter(present).count() > 1
        || OTHER_PROJECT_FILES.iter().any(|name| present(&name))
        || serde_json::from_str::<JsonValue>(&root("package.json"))
            .is_ok_and(|manifest| manifest.get("workspaces").is_some())
        || declares(toml::from_str(&root("Cargo.toml")).ok(), "workspace")
        || toml::from_str::<toml::Value>(&root("pyproject.toml"))
            .ok()
            .and_then(|manifest| manifest.get("tool")?.get("uv")?.get("workspace").cloned())
            .is_some()
        || std::fs::read_dir(project_dir).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                OTHER_PROJECT_ENDINGS.iter().any(|end| name.ends_with(end))
            })
        })
}

type ManifestReader = fn(&str, &Path) -> Result<Found, String>;

fn from_package_json(text: &str, project_dir: &Path) -> Result<Found, String> {
    let manifest: JsonValue = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let Some(scripts) = manifest.get("scripts").and_then(JsonValue::as_object) else {
        return Ok(Found::default());
    };
    let runner = node_package_manager(&manifest, project_dir);
    let mut found = Found::default();
    for (key, basis) in PACKAGE_JSON_SCRIPT_KEYS {
        let Some(script) = scripts.get(*key).and_then(JsonValue::as_str) else {
            continue;
        };
        if script.trim().is_empty() {
            continue;
        }
        if *key == "test" && script.contains(NPM_INIT_TEST_PLACEHOLDER) {
            continue;
        }
        found
            .commands
            .push((key, format!("{runner} run {key}"), basis));
        if *key == "test" && takes_test_files(script) {
            // npm keeps arguments for itself without the `--`.
            let separator: &[&str] = if runner == "npm" { &["--"] } else { &[] };
            let args = [&[runner, "run", key], separator, &["{targets}"]].concat();
            found.test_scoped = Some((args.into_iter().map(String::from).collect(), basis));
        }
    }
    Ok(found)
}

/// Whether what is added to `script` limits it to some test files. Known of
/// these runners only, and only when nothing in the script may already name
/// files or take the added argument as its value.
fn takes_test_files(script: &str) -> bool {
    // On or off, never with a value of their own.
    const JEST_FLAGS: &[&str] = &[
        "--ci",
        "--coverage",
        "--passWithNoTests",
        "--runInBand",
        "-i",
        "--silent",
        "--verbose",
    ];
    let words: Vec<&str> = script.split_whitespace().collect();
    match words.as_slice() {
        // Some options of vitest take a value when one follows (`--silent`).
        ["vitest", "run"] => true,
        ["jest", options @ ..] => options.iter().all(|option| JEST_FLAGS.contains(option)),
        _ => false,
    }
}

/// The package manager that runs this project's scripts: the manifest's own
/// `packageManager` field, else whichever lockfile is present, else `npm`.
fn node_package_manager(manifest: &JsonValue, project_dir: &Path) -> &'static str {
    const KNOWN: &[&str] = &["pnpm", "yarn", "bun", "npm"];
    if let Some(declared) = manifest.get("packageManager").and_then(JsonValue::as_str) {
        let name = declared.split('@').next().unwrap_or("");
        if let Some(known) = KNOWN.iter().find(|k| **k == name) {
            return known;
        }
    }
    const LOCKFILES: &[(&str, &str)] = &[
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lockb", "bun"),
        ("bun.lock", "bun"),
    ];
    LOCKFILES
        .iter()
        .find(|(lockfile, _)| project_dir.join(lockfile).exists())
        .map_or("npm", |(_, manager)| manager)
}

fn from_cargo_toml(text: &str, _project_dir: &Path) -> Result<Found, String> {
    let manifest: toml::Value = toml::from_str(text).map_err(|e| single_line(&e.to_string()))?;
    if manifest.get("package").is_none() && manifest.get("workspace").is_none() {
        return Ok(Found::default());
    }
    const BASIS: &str = "Cargo.toml";
    let scoped = ["cargo", "test", "{target}"].map(String::from).to_vec();
    Ok(Found {
        commands: vec![
            ("build", "cargo build".to_string(), BASIS),
            ("test", "cargo test".to_string(), BASIS),
            ("lint", "cargo clippy".to_string(), BASIS),
            ("format", "cargo fmt".to_string(), BASIS),
        ],
        typecheck: Some(("cargo check".to_string(), BASIS)),
        test_scoped: Some((scoped, BASIS)),
    })
}

fn from_pyproject_toml(text: &str, project_dir: &Path) -> Result<Found, String> {
    let manifest: toml::Value = toml::from_str(text).map_err(|e| single_line(&e.to_string()))?;
    let prefix = python_runner_prefix(project_dir);
    let mut found = Found::default();
    if python_tool_declared(&manifest, "pytest") {
        const BASIS: &str = "pytest in pyproject.toml";
        let command = format!("{prefix}pytest");
        let args = command.split_whitespace().chain(["{targets}"]);
        found.test_scoped = Some((args.map(String::from).collect(), BASIS));
        found.commands.push(("test", command, BASIS));
    }
    if python_tool_declared(&manifest, "ruff") {
        const BASIS: &str = "ruff in pyproject.toml";
        found
            .commands
            .push(("lint", format!("{prefix}ruff check ."), BASIS));
        found
            .commands
            .push(("format", format!("{prefix}ruff format ."), BASIS));
    }
    // `[tool.pyright]` alone may only be there for an editor.
    if python_tool_required(&manifest, "pyright") {
        found.typecheck = Some((format!("{prefix}pyright"), "pyright in pyproject.toml"));
    }
    Ok(found)
}

/// `uv run ` / `poetry run ` when the project is locked by that tool, so the
/// command runs inside the project's environment; empty otherwise.
fn python_runner_prefix(project_dir: &Path) -> &'static str {
    if project_dir.join("uv.lock").exists() {
        "uv run "
    } else if project_dir.join("poetry.lock").exists() {
        "poetry run "
    } else {
        ""
    }
}

/// Does `pyproject.toml` configure `tool` (a `[tool.<tool>]` table) or list it
/// as a dependency in any of the standard places?
fn python_tool_declared(manifest: &toml::Value, tool: &str) -> bool {
    manifest.get("tool").and_then(|t| t.get(tool)).is_some() || python_tool_required(manifest, tool)
}

/// Does `pyproject.toml` list `tool` as a dependency?
fn python_tool_required(manifest: &toml::Value, tool: &str) -> bool {
    let mut requirement_lists: Vec<&toml::Value> = Vec::new();
    if let Some(project) = manifest.get("project") {
        requirement_lists.extend(project.get("dependencies"));
        if let Some(groups) = project
            .get("optional-dependencies")
            .and_then(toml::Value::as_table)
        {
            requirement_lists.extend(groups.values());
        }
    }
    if let Some(groups) = manifest
        .get("dependency-groups")
        .and_then(toml::Value::as_table)
    {
        requirement_lists.extend(groups.values());
    }
    requirement_lists.extend(
        manifest
            .get("tool")
            .and_then(|t| t.get("uv"))
            .and_then(|uv| uv.get("dev-dependencies")),
    );
    let in_requirement_list = requirement_lists
        .iter()
        .filter_map(|list| list.as_array())
        .flatten()
        .filter_map(toml::Value::as_str)
        .any(|requirement| requirement_name(requirement) == tool);
    if in_requirement_list {
        return true;
    }

    // Poetry keeps dependencies as table keys instead of requirement strings.
    let Some(poetry) = manifest.get("tool").and_then(|t| t.get("poetry")) else {
        return false;
    };
    let mut poetry_tables: Vec<&toml::Value> = Vec::new();
    poetry_tables.extend(poetry.get("dependencies"));
    poetry_tables.extend(poetry.get("dev-dependencies"));
    if let Some(groups) = poetry.get("group").and_then(toml::Value::as_table) {
        poetry_tables.extend(groups.values().filter_map(|g| g.get("dependencies")));
    }
    poetry_tables
        .iter()
        .filter_map(|table| table.as_table())
        .any(|table| table.keys().any(|name| requirement_name(name) == tool))
}

/// The distribution name of a PEP 508 requirement (`pytest>=8 ; python_version
/// > "3.9"` → `pytest`), normalized the way package indexes compare names.
fn requirement_name(requirement: &str) -> String {
    requirement
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .map(|c| match c {
            '_' | '.' => '-',
            other => other.to_ascii_lowercase(),
        })
        .collect()
}

/// TOML parse errors span several lines; notes are printed one per line.
fn single_line(message: &str) -> String {
    message.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in files {
            std::fs::write(dir.path().join(name), content).unwrap();
        }
        dir
    }

    fn commands(dir: &tempfile::TempDir) -> BTreeMap<&'static str, String> {
        infer_commands(dir.path()).commands
    }

    #[test]
    fn package_json_scripts_map_to_run_commands_only_for_declared_keys() {
        let dir = project(&[(
            "package.json",
            r#"{"scripts": {"test": "vitest run", "build": "tsc -p .", "dev": "vite"}}"#,
        )]);
        let found = commands(&dir);
        assert_eq!(found.get("test").map(String::as_str), Some("npm run test"));
        assert_eq!(
            found.get("build").map(String::as_str),
            Some("npm run build")
        );
        assert_eq!(
            found.keys().copied().collect::<Vec<_>>(),
            vec!["build", "test"],
            "a script with no [commands] counterpart (dev) and undeclared keys propose nothing"
        );
    }

    #[test]
    fn package_json_covers_all_five_script_keys() {
        let dir = project(&[(
            "package.json",
            r#"{"scripts": {"build":"b","test":"t","lint":"l","format":"f","typecheck":"c"}}"#,
        )]);
        let found = commands(&dir);
        for key in ["build", "test", "lint", "format", "typecheck"] {
            assert_eq!(found.get(key), Some(&format!("npm run {key}")), "{key}");
        }
        assert_eq!(found.len(), 5, "install / smoke / audit are never inferred");
    }

    #[test]
    fn npm_init_placeholder_test_script_is_not_a_test_command() {
        let dir = project(&[(
            "package.json",
            r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#,
        )]);
        assert!(commands(&dir).is_empty());
    }

    #[test]
    fn empty_or_non_string_scripts_propose_nothing() {
        let dir = project(&[(
            "package.json",
            r#"{"scripts": {"test": "  ", "build": 3, "lint": null}}"#,
        )]);
        assert!(commands(&dir).is_empty());
        let no_scripts = project(&[("package.json", r#"{"name": "x"}"#)]);
        assert!(commands(&no_scripts).is_empty());
        let scripts_not_object = project(&[("package.json", r#"{"scripts": ["test"]}"#)]);
        assert!(commands(&scripts_not_object).is_empty());
    }

    #[test]
    fn package_manager_follows_the_lockfile() {
        for (lockfile, manager) in [
            ("pnpm-lock.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
            ("bun.lockb", "bun"),
            ("bun.lock", "bun"),
        ] {
            let dir = project(&[
                ("package.json", r#"{"scripts": {"test": "t"}}"#),
                (lockfile, ""),
            ]);
            assert_eq!(
                commands(&dir).get("test"),
                Some(&format!("{manager} run test")),
                "{lockfile}"
            );
        }
    }

    #[test]
    fn package_manager_field_wins_over_the_lockfile() {
        let dir = project(&[
            (
                "package.json",
                r#"{"packageManager": "pnpm@9.1.0", "scripts": {"test": "t"}}"#,
            ),
            ("yarn.lock", ""),
        ]);
        assert_eq!(
            commands(&dir).get("test").map(String::as_str),
            Some("pnpm run test")
        );
        let unknown = project(&[(
            "package.json",
            r#"{"packageManager": "deno@2", "scripts": {"test": "t"}}"#,
        )]);
        assert_eq!(
            commands(&unknown).get("test").map(String::as_str),
            Some("npm run test"),
            "an unknown manager falls back instead of producing a command that cannot run"
        );
    }

    #[test]
    fn cargo_toml_proposes_build_test_lint_format() {
        let dir = project(&[(
            "Cargo.toml",
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
        )]);
        let found = commands(&dir);
        assert_eq!(found.get("build").map(String::as_str), Some("cargo build"));
        assert_eq!(found.get("test").map(String::as_str), Some("cargo test"));
        assert_eq!(found.get("lint").map(String::as_str), Some("cargo clippy"));
        assert_eq!(found.get("format").map(String::as_str), Some("cargo fmt"));
        assert_eq!(
            found.get("typecheck").map(String::as_str),
            Some("cargo check")
        );
        assert_eq!(found.len(), 5);

        let workspace = project(&[("Cargo.toml", "[workspace]\nmembers = [\"a\"]\n")]);
        assert_eq!(commands(&workspace).len(), 4);
    }

    #[test]
    fn cargo_toml_without_package_or_workspace_proposes_nothing() {
        let dir = project(&[("Cargo.toml", "[profile.release]\nlto = true\n")]);
        assert!(commands(&dir).is_empty());
    }

    #[test]
    fn pyproject_proposes_only_the_tools_it_declares() {
        let pytest_only = project(&[(
            "pyproject.toml",
            "[tool.pytest.ini_options]\ntestpaths = [\"tests\"]\n",
        )]);
        let found = commands(&pytest_only);
        assert_eq!(found.get("test").map(String::as_str), Some("pytest"));
        assert_eq!(found.len(), 1);

        let ruff_only = project(&[("pyproject.toml", "[tool.ruff]\nline-length = 100\n")]);
        let found = commands(&ruff_only);
        assert_eq!(found.get("lint").map(String::as_str), Some("ruff check ."));
        assert_eq!(
            found.get("format").map(String::as_str),
            Some("ruff format .")
        );
        assert_eq!(found.len(), 2);

        let neither = project(&[("pyproject.toml", "[project]\nname = \"x\"\n")]);
        assert!(commands(&neither).is_empty());
    }

    #[test]
    fn pyproject_finds_tools_listed_as_dependencies() {
        for manifest in [
            "[project]\nname = \"x\"\ndependencies = [\"pytest>=8\"]\n",
            "[project]\nname = \"x\"\n[project.optional-dependencies]\ndev = [\"PyTest ; python_version > '3.9'\"]\n",
            "[dependency-groups]\ndev = [\"pytest\"]\n",
            "[tool.uv]\ndev-dependencies = [\"pytest==8.3\"]\n",
            "[tool.poetry.group.dev.dependencies]\npytest = \"^8\"\n",
            "[tool.poetry.dev-dependencies]\npytest = \"^8\"\n",
        ] {
            let dir = project(&[("pyproject.toml", manifest)]);
            assert_eq!(
                commands(&dir).get("test").map(String::as_str),
                Some("pytest"),
                "{manifest}"
            );
        }
        // A plugin is not the tool itself.
        let plugin_only = project(&[(
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = [\"pytest-cov\", \"ruff_helper\"]\n",
        )]);
        assert!(commands(&plugin_only).is_empty());
    }

    #[test]
    fn python_commands_run_through_the_locking_tool() {
        let uv = project(&[
            ("pyproject.toml", "[tool.pytest]\n[tool.ruff]\n"),
            ("uv.lock", ""),
        ]);
        let found = commands(&uv);
        assert_eq!(found.get("test").map(String::as_str), Some("uv run pytest"));
        assert_eq!(
            found.get("lint").map(String::as_str),
            Some("uv run ruff check .")
        );
        let poetry = project(&[("pyproject.toml", "[tool.pytest]\n"), ("poetry.lock", "")]);
        assert_eq!(
            commands(&poetry).get("test").map(String::as_str),
            Some("poetry run pytest")
        );
    }

    #[test]
    fn first_source_that_declares_a_key_wins_it() {
        let dir = project(&[
            ("package.json", r#"{"scripts": {"test": "vitest"}}"#),
            ("Cargo.toml", "[package]\nname = \"x\"\n"),
            ("pyproject.toml", "[tool.pytest]\n[tool.ruff]\n"),
        ]);
        let found = commands(&dir);
        assert_eq!(found.get("test").map(String::as_str), Some("npm run test"));
        assert_eq!(found.get("build").map(String::as_str), Some("cargo build"));
        assert_eq!(found.get("lint").map(String::as_str), Some("cargo clippy"));
    }

    #[test]
    fn no_manifest_and_unsupported_layouts_propose_nothing_without_notes() {
        let empty = project(&[]);
        assert_eq!(infer_commands(empty.path()), Inference::default());
        let makefile = project(&[
            ("Makefile", "test:\n\ttrue\n"),
            ("build.gradle", "plugins {}\n"),
        ]);
        assert_eq!(infer_commands(makefile.path()), Inference::default());
    }

    #[test]
    fn malformed_manifests_are_skipped_with_a_note_and_others_still_apply() {
        let dir = project(&[
            ("package.json", "{ not json"),
            ("Cargo.toml", "[package\nname = "),
            ("pyproject.toml", "[tool.pytest]\n"),
        ]);
        let inference = infer_commands(dir.path());
        assert_eq!(
            inference.commands.get("test").map(String::as_str),
            Some("pytest")
        );
        assert_eq!(inference.commands.len(), 1);
        assert_eq!(inference.notes.len(), 2, "{:?}", inference.notes);
        assert!(inference.notes[0].starts_with("package.json: could not be parsed"));
        assert!(inference.notes[1].starts_with("Cargo.toml: could not be parsed"));
        assert!(
            inference.notes.iter().all(|n| !n.contains('\n')),
            "notes are printed one per line: {:?}",
            inference.notes
        );
    }

    #[test]
    fn a_manifest_that_is_a_directory_is_skipped_with_a_note() {
        let dir = project(&[]);
        std::fs::create_dir(dir.path().join("package.json")).unwrap();
        let inference = infer_commands(dir.path());
        assert!(inference.commands.is_empty());
        assert_eq!(inference.notes.len(), 1);
        assert!(inference.notes[0].starts_with("package.json: could not be read"));
    }

    fn scoped(files: &[(&str, &str)]) -> Option<String> {
        let found = infer_commands(project(files).path());
        assert_eq!(
            found.test_scoped.is_some(),
            found.basis.contains_key(TEST_SCOPED)
        );
        assert!(found
            .commands
            .keys()
            .all(|key| found.basis.contains_key(key)));
        found.test_scoped.map(|args| args.join(" "))
    }

    fn node(script: &str) -> String {
        serde_json::json!({ "scripts": { "test": script } }).to_string()
    }

    // SPEC-VFY-023 AC1
    #[test]
    fn a_single_project_gets_the_scoped_test_of_its_runner() {
        let cargo = ("Cargo.toml", "[package]\nname = \"x\"\n");
        assert_eq!(scoped(&[cargo]).unwrap(), "cargo test {target}");
        for script in ["vitest run", "jest", "jest --ci --coverage"] {
            let manifest = node(script);
            let package = ("package.json", manifest.as_str());
            assert_eq!(scoped(&[package]).unwrap(), "npm run test -- {targets}");
            let locked = scoped(&[package, ("pnpm-lock.yaml", "")]);
            assert_eq!(locked.unwrap(), "pnpm run test {targets}");
        }
        let python = (
            "pyproject.toml",
            "[tool.pytest]\n[dependency-groups]\ndev = [\"pyright\"]\n",
        );
        assert_eq!(scoped(&[python]).unwrap(), "pytest {targets}");
        let locked = [python, ("uv.lock", "")];
        assert_eq!(scoped(&locked).unwrap(), "uv run pytest {targets}");
        assert_eq!(commands(&project(&locked))["typecheck"], "uv run pyright");
        let editor = ("pyproject.toml", "[tool.pytest]\n[tool.pyright]\n");
        assert!(!commands(&project(&[editor])).contains_key("typecheck"));
    }

    // SPEC-VFY-023 AC4
    #[test]
    fn a_script_that_may_not_take_test_files_gives_no_scoped_test() {
        for script in [
            "vitest",
            "vitest run src",
            "vitest run --silent",
            "tsc && vitest run",
            "vitest run && tsc",
            "jest --config other.js",
            "jest --config",
            "jest --testPathPattern=a",
            "jest --watch",
            "mocha",
            "node --test",
            "make test",
        ] {
            assert_eq!(scoped(&[("package.json", &node(script))]), None, "{script}");
        }
    }

    // SPEC-VFY-023 AC3
    #[test]
    fn several_projects_or_a_jvm_build_give_no_new_guess() {
        let cargo = ("Cargo.toml", "[package]\nname = \"x\"\n");
        let jest = node("jest");
        let package = ("package.json", jest.as_str());
        for files in [
            vec![("Cargo.toml", "[package]\nname = \"x\"\n[workspace]\n")],
            vec![cargo, package],
            vec![(
                "package.json",
                r#"{"workspaces": ["a"], "scripts": {"test": "jest"}}"#,
            )],
            vec![package, ("pnpm-workspace.yaml", "")],
            vec![package, ("nx.json", "{}")],
            vec![package, ("go.mod", "")],
            vec![package, ("App.csproj", "")],
            vec![("pyproject.toml", "[tool.pytest]\n[tool.uv.workspace]\n")],
            vec![package, ("build.gradle.kts", "")],
            vec![
                ("pyproject.toml", "[tool.pytest]\n[tool.pyright]\n"),
                ("pom.xml", ""),
            ],
        ] {
            assert_eq!(scoped(&files), None, "{files:?}");
            let found = commands(&project(&files));
            assert!(found.contains_key("test"), "{files:?}");
            assert!(!found.contains_key("typecheck"), "{files:?}");
        }
        // Declared in so many words, it stays.
        let declared = r#"{"workspaces": ["a"], "scripts": {"typecheck": "tsc"}}"#;
        assert!(commands(&project(&[("package.json", declared)])).contains_key("typecheck"));
    }
}
