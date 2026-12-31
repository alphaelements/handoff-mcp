//! What `verify run <name>` runs: the command of `[commands]`, the scoped
//! test with its targets put in, and the environment (SPEC-VFY-001).

use std::collections::BTreeMap;

use anyhow::{bail, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::settings::{self, VERIFICATION};
use super::slots;
use crate::setup::runner::CommandLine;
use crate::storage::config::{CommandsConfig, COMMAND_KEYS};

/// `[commands] test_scoped`: the test command for some targets only.
pub const TEST_SCOPED: &str = "test_scoped";
/// `[commands.env]`: variables every command gets.
pub const ENV: &str = "env";
/// `[commands.worktree_env]`: more variables, in a linked worktree only.
pub const WORKTREE_ENV: &str = "worktree_env";
/// `[commands] worktree_setup`: what prepares a linked worktree.
pub const WORKTREE_SETUP: &str = "worktree_setup";
/// `[commands] worktree_parallel`: `false` when worktrees cannot run together.
const WORKTREE_PARALLEL: &str = "worktree_parallel";
/// The names `[commands]` holds that are not commands.
const NOT_COMMANDS: &[&str] = &[ENV, WORKTREE_ENV, WORKTREE_PARALLEL, VERIFICATION];
/// Stands for one target; the command runs once for each.
const EACH_TARGET: &str = "{target}";
/// Stands for all targets, each an argument of its own.
const ALL_TARGETS: &str = "{targets}";
/// What runs in place of a command that is not defined.
const SUBSTITUTES: &[(&str, &str)] = &[(TEST_SCOPED, "test"), ("typecheck", "lint")];

/// A command as `[commands]` defines it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Shell(String),
    Args(Vec<String>),
}

impl Line {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Shell(text) => json!(text),
            Self::Args(args) => json!(args),
        }
    }

    pub(super) fn as_command(&self) -> CommandLine<'_> {
        match self {
            Self::Shell(text) => CommandLine::Shell(text),
            Self::Args(args) => CommandLine::Args(args),
        }
    }
}

/// A command that can be run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The name of the command that runs.
    pub command: String,
    /// The name that was asked for, when another command runs in its place.
    pub substituted_for: Option<String>,
    /// The command as defined, before the targets are put in.
    pub defined: Line,
    /// What to start, one after the other, each with the target it is for.
    pub runs: Vec<(Option<String>, Line)>,
    /// `[commands.env]`.
    pub env: BTreeMap<String, String>,
    /// `[commands.worktree_env]` before the placeholders are filled in; empty
    /// outside a linked worktree.
    pub worktree_env: BTreeMap<String, String>,
}

impl Plan {
    /// Identifies the definition, so that a later change of the command or of
    /// a variable shows. The values themselves are not kept.
    pub fn definition(&self) -> String {
        definition(&self.defined, &self.env, &self.worktree_env)
    }
}

fn definition(
    line: &Line,
    env: &BTreeMap<String, String>,
    worktree_env: &BTreeMap<String, String>,
) -> String {
    let mut parts = json!({ "line": line.to_json(), "env": env });
    // Left out when there is none, so that older records stay comparable.
    if !worktree_env.is_empty() {
        parts["worktree_env"] = json!(worktree_env);
    }
    short_hash(&parts.to_string())
}

pub(super) fn short_hash(text: &str) -> String {
    let hash = Sha256::digest(text.as_bytes());
    hash.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// The definition of `name` as `[commands]` holds it now; `None` when it is
/// not defined any more. `linked`: in a linked worktree.
pub fn current_definition(
    commands: &CommandsConfig,
    name: &str,
    linked: bool,
) -> Result<Option<String>> {
    let env = environment(commands)?;
    let worktree_env = if linked {
        worktree_environment(commands)?
    } else {
        BTreeMap::new()
    };
    Ok(line_of(commands, name)?.map(|line| definition(&line, &env, &worktree_env)))
}

/// Whether `[commands]` says something about linked worktrees that a run or a
/// check has to look for.
pub fn has_worktree_settings(commands: &CommandsConfig) -> bool {
    [WORKTREE_ENV, WORKTREE_SETUP]
        .iter()
        .any(|name| set(commands, name).is_some())
}

/// Whether `verify run <name>` would accept the definition of `name` itself,
/// with no other command in its place. An error says why a definition cannot
/// be used. `linked`: in a linked worktree.
pub(super) fn accepts(commands: &CommandsConfig, name: &str, linked: bool) -> Result<bool> {
    if line_of(commands, name)?.is_none() {
        return Ok(false);
    }
    environment(commands)?;
    if linked {
        worktree_environment(commands)?;
        if has_setup(commands) {
            line_of(commands, WORKTREE_SETUP)?;
        }
    }
    Ok(true)
}

/// The value of a key of the project's own, unless it was cleared.
pub(super) fn set<'a>(commands: &'a CommandsConfig, name: &str) -> Option<&'a toml::Value> {
    commands.extra.get(name).filter(|value| !is_blank(value))
}

/// Whether a setup of linked worktrees is configured.
pub fn has_setup(commands: &CommandsConfig) -> bool {
    set(commands, WORKTREE_SETUP).is_some()
}

/// Works out what `name` runs for `targets`. `linked`: in a linked worktree.
pub fn resolve(
    commands: &CommandsConfig,
    name: &str,
    targets: &[String],
    linked: bool,
) -> Result<Plan> {
    if name == TEST_SCOPED {
        if targets.is_empty() {
            bail!("name what to test: `verify run {TEST_SCOPED} --target <target>`");
        }
        targets.iter().try_for_each(|target| check_target(target))?;
    } else if !targets.is_empty() {
        bail!("only `{TEST_SCOPED}` takes targets, not `{name}`");
    }
    let env = environment(commands)?;
    let worktree_env = if linked {
        worktree_environment(commands)?
    } else {
        BTreeMap::new()
    };
    let (command, defined) = match line_of(commands, name)? {
        Some(line) => (name, line),
        None => {
            let substitute = SUBSTITUTES
                .iter()
                .find(|(missing, _)| *missing == name)
                .map(|(_, substitute)| *substitute);
            match substitute {
                Some(other) => match line_of(commands, other)? {
                    Some(line) => (other, line),
                    None => bail!("neither {} nor {} is defined", key(name), key(other)),
                },
                None => bail!(
                    "{} is not defined (defined: {})",
                    key(name),
                    defined_names(commands)
                ),
            }
        }
    };
    let runs = if command == TEST_SCOPED {
        match &defined {
            Line::Args(args) => with_targets(args, targets),
            Line::Shell(_) => unreachable!("line_of gives {TEST_SCOPED} as arguments"),
        }
    } else {
        vec![(None, defined.clone())]
    };
    Ok(Plan {
        command: command.to_string(),
        substituted_for: (command != name).then(|| name.to_string()),
        defined,
        runs,
        env,
        worktree_env,
    })
}

fn key(name: &str) -> String {
    format!("`[commands] {name}`")
}

fn defined_names(commands: &CommandsConfig) -> String {
    let own = commands
        .extra
        .iter()
        .filter(|(name, value)| !NOT_COMMANDS.contains(&name.as_str()) && !is_blank(value))
        .map(|(name, _)| name.as_str());
    let names: Vec<&str> = COMMAND_KEYS
        .iter()
        .copied()
        .filter(|name| commands.get(name).is_some())
        .chain(own)
        .collect();
    if names.is_empty() {
        "none".to_string()
    } else {
        names.join(", ")
    }
}

/// What clearing a key leaves behind.
pub(super) fn is_blank(value: &toml::Value) -> bool {
    value.as_str().is_some_and(|text| text.trim().is_empty())
}

/// The command `name`, or `None` when it is not defined.
fn line_of(commands: &CommandsConfig, name: &str) -> Result<Option<Line>> {
    if name == TEST_SCOPED {
        return Ok(test_scoped(commands)?.map(Line::Args));
    }
    if let Some(command) = commands.get(name) {
        return Ok(Some(Line::Shell(command.to_string())));
    }
    match commands.extra.get(name).filter(|value| !is_blank(value)) {
        Some(toml::Value::String(text)) => Ok(Some(Line::Shell(text.clone()))),
        Some(_) => bail!("{} is not a command (a string is needed)", key(name)),
        None => Ok(None),
    }
}

/// `[commands] test_scoped`, checked. It is read here and not by the type of
/// the section: 0.53 let a project use the name for any command of its own,
/// and that must not make the whole config.toml unreadable.
fn test_scoped(commands: &CommandsConfig) -> Result<Option<Vec<String>>> {
    let Some(value) = commands
        .extra
        .get(TEST_SCOPED)
        .filter(|value| !is_blank(value))
    else {
        return Ok(None);
    };
    let example = r#"for example ["npm", "test", "--", "{targets}"]"#;
    let args: Option<Vec<String>> = value.as_array().and_then(|items| {
        items
            .iter()
            .map(|item| item.as_str().map(String::from))
            .collect()
    });
    let Some(args) = args.filter(|args| args.first().is_some_and(|p| !p.trim().is_empty())) else {
        bail!(
            "{} must be a list of strings, the program first, {example}",
            key(TEST_SCOPED)
        );
    };
    let all = args.iter().any(|arg| arg.contains(ALL_TARGETS));
    let each = args.iter().any(|arg| arg.contains(EACH_TARGET));
    if all == each {
        bail!(
            "{} must hold either {ALL_TARGETS} or {EACH_TARGET}, {example}",
            key(TEST_SCOPED)
        );
    }
    if all
        && args
            .iter()
            .any(|arg| arg != ALL_TARGETS && arg.contains(ALL_TARGETS))
    {
        bail!(
            "{}: {ALL_TARGETS} must be an argument of its own; use {EACH_TARGET} inside a \
             longer one",
            key(TEST_SCOPED)
        );
    }
    if args[0].contains(EACH_TARGET) || args[0] == ALL_TARGETS {
        bail!("{}: a target cannot be the program", key(TEST_SCOPED));
    }
    if let Some(program) = program_reading_a_target(&args) {
        bail!(
            "{}: {program} would run a target as part of its script; write the script without it \
             and pass the target as an argument, for example \
             [\"sh\", \"-c\", \"npm test -- \\\"$1\\\"\", \"sh\", \"{EACH_TARGET}\"]",
            key(TEST_SCOPED)
        );
    }
    Ok(Some(args))
}

/// Programs that run an argument as code, by the start of their name.
const INTERPRETERS: &[&str] = &["python", "node", "perl", "ruby", "php"];

/// The shell or interpreter among `args` that would read a placeholder as code, if any.
fn program_reading_a_target(args: &[String]) -> Option<&str> {
    let holds = |arg: &String| arg.contains(EACH_TARGET) || arg.contains(ALL_TARGETS);
    args.iter().enumerate().find_map(|(index, arg)| {
        let name = arg.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
        let rest = &args[index + 1..];
        let after = |is_flag: &dyn Fn(&str) -> bool| {
            let flag = rest.iter().position(|a| is_flag(&a.to_ascii_lowercase()))?;
            Some(&rest[flag + 1..])
        };
        let read_as_code = match name.strip_suffix(".exe").unwrap_or(&name) {
            // Only the script; what follows it are its arguments. More options
            // may stand between the flag and the script.
            "sh" | "bash" | "dash" | "zsh" | "ksh" | "fish" | "ash" => {
                after(&|a| a.starts_with('-') && !a.starts_with("--") && a.contains('c'))
                    .is_some_and(|code| {
                        code.iter().find(|a| !a.starts_with('-')).is_some_and(holds)
                    })
            }
            // These put everything that follows together again.
            "cmd" => after(&|a| a == "/c" || a == "/k").is_some_and(|code| code.iter().any(holds)),
            "powershell" | "pwsh" => after(&|a| a.starts_with("-c") || a.starts_with("-e"))
                .is_some_and(|code| code.iter().any(holds)),
            // `python3 -c <code>`, `node -e <code>`, `perl -ne <code>`, ...
            // After `-m <module>` the options are the module's.
            other if INTERPRETERS.iter().any(|name| other.starts_with(name)) => {
                let own: Vec<&String> = rest.iter().take_while(|a| *a != "-m").collect();
                own.windows(2).any(|pair| {
                    let short = pair[0].starts_with('-') && !pair[0].starts_with("--");
                    let is_code = short && pair[0].ends_with(['c', 'e', 'E', 'r', 'p'])
                        || pair[0] == "--eval"
                        || pair[0] == "--print";
                    is_code && holds(pair[1])
                }) || own.iter().any(|a| a.starts_with("--eval=") && holds(a))
            }
            _ => false,
        };
        read_as_code.then_some(arg.as_str())
    })
}

/// `[commands.env]`, checked.
pub(super) fn environment(commands: &CommandsConfig) -> Result<BTreeMap<String, String>> {
    variables(commands, ENV)
}

/// `[commands.worktree_env]`, checked, its placeholders still in place.
pub(super) fn worktree_environment(commands: &CommandsConfig) -> Result<BTreeMap<String, String>> {
    let variables = variables(commands, WORKTREE_ENV)?;
    for (name, value) in &variables {
        slots::check_placeholders(value)
            .map_err(|e| anyhow::anyhow!("`[commands.{WORKTREE_ENV}] {name}`: {e}"))?;
    }
    Ok(variables)
}

/// `[commands] worktree_parallel`, checked.
pub(super) fn worktree_parallel(commands: &CommandsConfig) -> Result<Option<bool>> {
    match set(commands, WORKTREE_PARALLEL) {
        None => Ok(None),
        Some(toml::Value::Boolean(parallel)) => Ok(Some(*parallel)),
        Some(_) => bail!("{} must be true or false", key(WORKTREE_PARALLEL)),
    }
}

/// The table of variables `section`.
fn variables(commands: &CommandsConfig, section: &str) -> Result<BTreeMap<String, String>> {
    let Some(value) = set(commands, section) else {
        return Ok(BTreeMap::new());
    };
    let Some(table) = value.as_table() else {
        bail!("`[commands.{section}]` must be a table of variables");
    };
    table
        .iter()
        .map(|(name, value)| {
            if name.is_empty() || name.contains(['=', '\0']) {
                bail!("`[commands.{section}]`: '{name}' is no name for a variable");
            }
            match value.as_str() {
                Some(text) if !text.contains('\0') => Ok((name.clone(), text.to_string())),
                _ => bail!("`[commands.{section}] {name}` must be a string"),
            }
        })
        .collect()
}

/// A target is data. One that starts with `-` would be an option of the
/// program instead, and options can start other commands
/// (`cargo --config target.x.runner=...`).
fn check_target(target: &str) -> Result<()> {
    if target.trim().is_empty() {
        bail!("a target is empty");
    }
    if target.contains('\0') {
        bail!("a target contains a NUL character");
    }
    if target.starts_with('-') {
        bail!("the target '{target}' starts with '-', which the program would take as an option");
    }
    Ok(())
}

fn with_targets(args: &[String], targets: &[String]) -> Vec<(Option<String>, Line)> {
    if args.iter().any(|arg| arg == ALL_TARGETS) {
        let args = args
            .iter()
            .flat_map(|arg| match arg == ALL_TARGETS {
                true => targets.to_vec(),
                false => vec![arg.clone()],
            })
            .collect();
        return vec![(None, Line::Args(args))];
    }
    targets
        .iter()
        .map(|target| {
            let args = args
                .iter()
                .map(|arg| arg.replace(EACH_TARGET, target))
                .collect();
            (Some(target.clone()), Line::Args(args))
        })
        .collect()
}

/// What is wrong with the settings only `verify` reads, for the reply of the
/// tool that saves them.
pub fn config_warnings(commands: &CommandsConfig) -> Vec<String> {
    let problems = [
        ("INVALID_TEST_SCOPED", test_scoped(commands).err()),
        ("INVALID_COMMANDS_ENV", environment(commands).err()),
        ("INVALID_WORKTREE_ENV", worktree_environment(commands).err()),
        (
            "INVALID_WORKTREE_SETUP",
            line_of(commands, WORKTREE_SETUP).err(),
        ),
        (
            "INVALID_WORKTREE_PARALLEL",
            worktree_parallel(commands).err(),
        ),
    ];
    let verification = settings::problems(commands)
        .into_iter()
        .map(|problem| format!("Warning [INVALID_VERIFICATION]: {problem}"));
    problems
        .into_iter()
        .filter_map(|(code, problem)| Some(format!("Warning [{code}]: {}", problem?)))
        .chain(verification)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(text: &str) -> CommandsConfig {
        toml::from_str(text).unwrap()
    }

    fn targets(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn args(plan: &Plan) -> Vec<Vec<String>> {
        plan.runs
            .iter()
            .map(|(_, line)| match line {
                Line::Args(args) => args.clone(),
                Line::Shell(text) => vec![text.clone()],
            })
            .collect()
    }

    // FR-V0540-002 AC4
    #[test]
    fn every_target_is_one_argument() {
        let odd = targets(&["a b", "$(x)", "c; rm -rf /"]);
        let all = commands(r#"test_scoped = ["t", "--", "{targets}", "-q"]"#);
        let plan = resolve(&all, TEST_SCOPED, &odd, false).unwrap();
        assert_eq!(
            args(&plan),
            [["t", "--", "a b", "$(x)", "c; rm -rf /", "-q"]]
        );

        let each = commands(r#"test_scoped = ["t", "--only={target}"]"#);
        let plan = resolve(&each, TEST_SCOPED, &odd, false).unwrap();
        assert_eq!(
            args(&plan),
            [
                ["t", "--only=a b"],
                ["t", "--only=$(x)"],
                ["t", "--only=c; rm -rf /"]
            ]
        );
    }

    #[test]
    fn a_target_that_names_a_placeholder_is_not_expanded_again() {
        let each = commands(r#"test_scoped = ["t", "{target}", "{target}"]"#);
        let plan = resolve(&each, TEST_SCOPED, &targets(&["{target}x"]), false).unwrap();
        assert_eq!(args(&plan), [["t", "{target}x", "{target}x"]]);
    }

    #[test]
    fn unusable_targets_are_refused() {
        let all = commands(r#"test_scoped = ["t", "{targets}"]"#);
        for bad in [
            vec![],
            vec![""],
            vec!["ok", " "],
            vec!["--config=x"],
            vec!["-x"],
            vec!["a\0"],
        ] {
            assert!(
                resolve(&all, TEST_SCOPED, &targets(&bad), false).is_err(),
                "{bad:?}"
            );
        }
        let test = commands(r#"test = "t""#);
        assert!(resolve(&test, "test", &targets(&["a"]), false).is_err());
        // The same rules hold when `test` runs instead.
        assert!(resolve(&test, TEST_SCOPED, &targets(&["-x"]), false).is_err());
    }

    // FR-V0540-002 AC3
    #[test]
    fn a_command_that_is_not_defined_is_substituted() {
        let both = commands("test = \"t\"\nlint = \"l\"");
        let plan = resolve(&both, TEST_SCOPED, &targets(&["a"]), false).unwrap();
        assert_eq!(plan.command, "test");
        assert_eq!(plan.substituted_for.as_deref(), Some(TEST_SCOPED));
        assert_eq!(plan.runs, [(None, Line::Shell("t".into()))]);
        let plan = resolve(&both, "typecheck", &[], false).unwrap();
        assert_eq!(plan.command, "lint");
        // Cleared through the tool.
        let cleared = commands("test = \"t\"\ntest_scoped = \"\"");
        assert_eq!(
            resolve(&cleared, TEST_SCOPED, &targets(&["a"]), false)
                .unwrap()
                .command,
            "test"
        );
        for name in [TEST_SCOPED, "typecheck", "build", "nope", ENV] {
            let given = if name == TEST_SCOPED {
                targets(&["a"])
            } else {
                vec![]
            };
            assert!(
                resolve(&commands(""), name, &given, false).is_err(),
                "{name}"
            );
        }
    }

    // FR-V0540-002 AC2
    #[test]
    fn a_wrong_definition_is_an_error_and_a_warning() {
        for bad in [
            r#""cargo test {target}""#,
            "[]",
            r#"["t"]"#,
            r#"["t", 1, "{target}"]"#,
            r#"["t", "{target}", "{targets}"]"#,
            r#"["t", "x{targets}"]"#,
            r#"["{target}"]"#,
            r#"["{targets}"]"#,
            r#"[" ", "{target}"]"#,
            r#"["sh", "-c", "test {target}"]"#,
            r#"["env", "/bin/bash", "-e", "-lc", "{target}"]"#,
            r#"["sh", "-c", "-e", "test {target}"]"#,
            r#"["python3", "-c", "print('{target}')"]"#,
            r#"["node", "--test", "-e", "run('{target}')"]"#,
            r#"["cmd.exe", "/C", "test", "{targets}"]"#,
            r#"["pwsh", "-NoProfile", "-Command", "test {target}"]"#,
        ] {
            let config = commands(&format!("test = \"t\"\ntest_scoped = {bad}"));
            assert!(
                resolve(&config, TEST_SCOPED, &targets(&["a"]), false).is_err(),
                "{bad}"
            );
            let warnings = config_warnings(&config);
            assert_eq!(warnings.len(), 1, "{bad}: {warnings:?}");
            assert!(
                warnings[0].contains("[INVALID_TEST_SCOPED]"),
                "{warnings:?}"
            );
            // The other commands still work.
            assert!(resolve(&config, "test", &[], false).is_ok(), "{bad}");
        }
        for bad in [
            "env = \"x\"",
            "env = { A = 1 }",
            "env = { \"A=B\" = \"x\" }",
        ] {
            let config = commands(&format!("test = \"t\"\n{bad}"));
            assert!(resolve(&config, "test", &[], false).is_err(), "{bad}");
            assert!(config_warnings(&config)[0].contains("[INVALID_COMMANDS_ENV]"));
        }
        for good in [
            r#"["sh", "-c", "test \"$1\"", "sh", "{target}"]"#,
            r#"["sh", "run-tests.sh", "{targets}"]"#,
            r#"["python3", "-m", "pytest", "-c", "{targets}"]"#,
            r#"["node", "--test", "{targets}"]"#,
            r#"["python3", "-c", "import sys", "{targets}"]"#,
            r#"["pwsh", "-File", "t.ps1", "{targets}"]"#,
        ] {
            let warnings = config_warnings(&commands(&format!("test_scoped = {good}")));
            assert!(warnings.is_empty(), "{good}: {warnings:?}");
        }
        let good = commands("test_scoped = [\"t\", \"{targets}\"]\nenv = { A = \"1\" }");
        assert!(config_warnings(&good).is_empty());
        assert!(config_warnings(&commands("")).is_empty());
    }

    // FR-V0540-012 AC8
    #[test]
    fn the_definition_changes_with_the_command_and_the_variables() {
        let of = |text: &str| {
            current_definition(&commands(text), "test", false)
                .unwrap()
                .unwrap()
        };
        let first = of("test = \"t\"\nenv = { A = \"1\" }");
        assert_eq!(first, of("env = { A = \"1\" }\ntest = \"t\"\nlint = \"l\""));
        assert_ne!(first, of("test = \"t2\"\nenv = { A = \"1\" }"));
        assert_ne!(first, of("test = \"t\"\nenv = { A = \"2\" }"));
        assert_ne!(first, of("test = \"t\""));
        assert_eq!(
            current_definition(&commands(""), "test", false).unwrap(),
            None
        );
        let plan = resolve(
            &commands("test = \"t\"\nenv = { A = \"1\" }"),
            "test",
            &[],
            false,
        )
        .unwrap();
        assert_eq!(plan.definition(), first);
    }

    #[test]
    fn a_command_of_the_projects_own_can_be_run() {
        let plan = resolve(&commands("e2e = \"npm run e2e\""), "e2e", &[], false).unwrap();
        assert_eq!(plan.runs, [(None, Line::Shell("npm run e2e".into()))]);
        assert!(resolve(&commands("e2e = [\"npm\"]"), "e2e", &[], false).is_err());
    }

    // SPEC-VFY-006 AC4
    #[test]
    fn worktree_settings_that_cannot_work_are_warnings() {
        for (bad, code) in [
            (r#"worktree_env = "x""#, "INVALID_WORKTREE_ENV"),
            ("worktree_env = { A = 1 }", "INVALID_WORKTREE_ENV"),
            (
                r#"worktree_env = { A = "{slots}" }"#,
                "INVALID_WORKTREE_ENV",
            ),
            (r#"worktree_env = { A = "${X}" }"#, "INVALID_WORKTREE_ENV"),
            (r#"worktree_env = { "A=B" = "x" }"#, "INVALID_WORKTREE_ENV"),
            ("worktree_setup = [\"make\"]", "INVALID_WORKTREE_SETUP"),
            (r#"worktree_parallel = "no""#, "INVALID_WORKTREE_PARALLEL"),
        ] {
            let config = commands(&format!("test = \"t\"\n{bad}"));
            let warnings = config_warnings(&config);
            assert_eq!(warnings.len(), 1, "{bad}: {warnings:?}");
            assert!(warnings[0].contains(code), "{warnings:?}");
            // Outside a linked worktree nothing reads them.
            assert!(resolve(&config, "test", &[], false).is_ok(), "{bad}");
        }
        let good = commands(
            "worktree_setup = \"make deps\"\nworktree_parallel = false\n\
             worktree_env = { A = \"{slot_dir}/{slot}:{worktree}\", B = \"\" }",
        );
        assert!(config_warnings(&good).is_empty());
    }

    #[test]
    fn the_worktree_variables_count_in_a_linked_worktree_only() {
        let of = |text: &str, linked: bool| {
            current_definition(&commands(text), "test", linked)
                .unwrap()
                .unwrap()
        };
        let none = "test = \"t\"";
        let one = "test = \"t\"\nworktree_env = { A = \"{slot}\" }";
        let two = "test = \"t\"\nworktree_env = { A = \"x{slot}\" }";
        assert_eq!(of(one, false), of(none, false));
        assert_eq!(of(none, true), of(none, false));
        assert_ne!(of(one, true), of(none, true));
        assert_ne!(of(one, true), of(two, true));
        let plan = resolve(&commands(one), "test", &[], true).unwrap();
        assert_eq!(plan.definition(), of(one, true));
    }

    #[test]
    fn a_setting_is_not_listed_as_a_command() {
        let config = commands("worktree_env = { A = \"1\" }\nworktree_parallel = false");
        let error = resolve(&config, "nope", &[], false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("(defined: none)"), "{error}");
    }
}
