//! `handoff-mcp verify isolation`: whether worktrees that are used at the same
//! time write their build output to different places (SPEC-VFY-008).
//!
//! It runs no command of the project and writes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;

use super::{checkout, plan, slots};
use crate::storage::config::read_config;
use crate::storage::paths::canonicalize;
use crate::worktree::git;

/// The variables that move Cargo's build output, the stronger one first.
const CARGO_TARGET_VARIABLES: &[&str] = &["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"];
/// The names of a Cargo configuration file; the first wins over the second.
const CARGO_CONFIG_NAMES: &[&str] = &["config", "config.toml"];
/// The two worktrees that are compared: where the agent runtime makes them.
const WORKTREES: [&str; 2] = ["handoff-slot-a", "handoff-slot-b"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Shared,
    Separate,
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Declared,
    Environment,
    CargoConfig,
}

/// Why the output is shared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reason {
    pub source: Source,
    pub detail: String,
    /// The place both worktrees write to.
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Isolation {
    pub verdict: Verdict,
    pub reasons: Vec<Reason>,
    pub warnings: Vec<String>,
}

/// The project in the primary worktree, and in two worktrees of it that do not
/// exist.
struct Layout {
    /// The top of the tree at hand.
    top: PathBuf,
    /// The project below the top.
    project: PathBuf,
    /// The tops of the two worktrees.
    trees: [PathBuf; 2],
}

impl Layout {
    fn of(project_dir: &Path, warnings: &mut Vec<String>) -> Result<Self> {
        let dir = canonicalize(project_dir)
            .with_context(|| format!("cannot resolve {}", project_dir.display()))?;
        let (top, primary) = if checkout::in_repository(&dir) {
            let top = canonicalize(Path::new(&git::line(
                &dir,
                &["rev-parse", "--show-toplevel"],
            )?))?;
            // Without a primary tree (a bare repository, for one) the
            // worktrees are taken to lie below this one, and that is said.
            let primary = match crate::worktree::worktrees(&dir) {
                Ok(worktrees) => worktrees
                    .first()
                    .map_or_else(|| top.clone(), |first| checkout::real_path(&first.path)),
                Err(e) => {
                    warnings.push(format!(
                        "cannot tell the primary working tree, so the worktrees are taken to lie \
                         below {}: {e:#}",
                        top.display()
                    ));
                    top.clone()
                }
            };
            (top, primary)
        } else {
            (dir.clone(), dir.clone())
        };
        let project = dir
            .strip_prefix(&top)
            .unwrap_or(Path::new(""))
            .to_path_buf();
        let trees = WORKTREES.map(|name| primary.join(".claude").join("worktrees").join(name));
        Ok(Self {
            top,
            project,
            trees,
        })
    }

    /// The directory a command runs in, in each of the two worktrees.
    fn working_directories(&self) -> [PathBuf; 2] {
        self.trees.clone().map(|tree| tree.join(&self.project))
    }
}

/// Looks at the project `project_dir`, whose state is in `handoff`.
pub fn check(project_dir: &Path, handoff: &Path) -> Result<Isolation> {
    let commands = read_config(&handoff.join("config.toml"))?.commands;
    let parallel = plan::worktree_parallel(&commands)?;
    let env = plan::environment(&commands)?;
    let worktree_env = plan::worktree_environment(&commands)?;
    let mut warnings = Vec::new();
    let layout = Layout::of(project_dir, &mut warnings)?;
    let mut reasons = Vec::new();
    if parallel == Some(false) {
        reasons.push(Reason {
            source: Source::Declared,
            detail: "[commands] worktree_parallel is false".to_string(),
            path: None,
        });
    }

    // What each of the two worktrees would get.
    let cache = if worktree_env
        .values()
        .any(|value| value.contains(slots::SLOT_DIR))
    {
        slots::project_cache(&slots::cache_base()?, &checkout::project_name(handoff)?)
    } else {
        PathBuf::new()
    };
    let mut filled = [BTreeMap::new(), BTreeMap::new()];
    for (index, values) in filled.iter_mut().enumerate() {
        let slot = if index == 0 { 1 } else { 2 };
        let slot_dir = cache.join(slot.to_string());
        let with = slots::Values {
            slot,
            slot_dir: &slot_dir.to_string_lossy(),
            worktree: &layout.trees[index].to_string_lossy(),
        };
        for (name, value) in &worktree_env {
            values.insert(name.as_str(), slots::substitute(value, &with)?);
        }
    }

    let mut own_place = false;
    let mut shared: BTreeSet<&str> = BTreeSet::new();
    for name in worktree_env.keys() {
        let [first, second] = [0, 1].map(|index| Path::new(&filled[index][name.as_str()]));
        if !first.is_absolute() || !second.is_absolute() {
            continue;
        }
        let (first, second) = (checkout::real_path(first), checkout::real_path(second));
        if first != second {
            own_place = true;
            continue;
        }
        shared.insert(name);
        reasons.push(Reason {
            source: Source::Environment,
            detail: format!("[commands.worktree_env] {name} is the same in every worktree"),
            path: Some(first.to_string_lossy().into_owned()),
        });
    }

    // Cargo takes the first of its variables that is set, and its
    // configuration only without one.
    let directories = layout.working_directories();
    let cargo_variable = CARGO_TARGET_VARIABLES.iter().find_map(|name| {
        let (from, values) = if worktree_env.contains_key(*name) {
            (
                "[commands.worktree_env]",
                [0, 1].map(|i| filled[i][name].clone()),
            )
        } else if let Some(value) = env.get(*name) {
            ("[commands.env]", [value.clone(), value.clone()])
        } else {
            let value = std::env::var_os(name)?.to_string_lossy().into_owned();
            ("the environment", [value.clone(), value])
        };
        (!values[0].is_empty()).then_some((*name, from, values))
    });
    match &cargo_variable {
        Some((name, from, values)) => {
            // A relative one counts from the directory the command runs in.
            let [first, second] =
                [0, 1].map(|i| checkout::real_path(&directories[i].join(&values[i])));
            if first == second && !shared.contains(name) {
                reasons.push(Reason {
                    source: Source::Environment,
                    detail: format!("{name} from {from} is the same in every worktree"),
                    path: Some(first.to_string_lossy().into_owned()),
                });
            }
        }
        None if is_cargo_project(&layout, project_dir)? => {
            let tracked = tracked_cargo_configs(&layout)?;
            let home = cargo_home(project_dir);
            let [first, second] = [0, 1]
                .map(|i| configured_target(&layout, i, &tracked, home.as_deref(), &mut warnings));
            if let (Some((first, file)), Some((second, _))) = (first, second) {
                if first == second {
                    reasons.push(Reason {
                        source: Source::CargoConfig,
                        detail: format!("build.target-dir in {}", file.display()),
                        path: Some(first.to_string_lossy().into_owned()),
                    });
                }
            }
        }
        None => {}
    }

    // Both worktrees read most files, so the same one is named twice.
    warnings.sort();
    warnings.dedup();
    let verdict = if !reasons.is_empty() {
        Verdict::Shared
    } else if own_place && warnings.is_empty() {
        Verdict::Separate
    } else {
        Verdict::Unverified
    };
    Ok(Isolation {
        verdict,
        reasons,
        warnings,
    })
}

/// The files git tracks among `patterns`, relative to the top.
fn tracked(top: &Path, patterns: &[&str], others: bool) -> Result<Vec<PathBuf>> {
    let mut command = git::command(top);
    command.args(["ls-files", "-z", "--cached"]);
    if others {
        command.args(["--others", "--exclude-standard"]);
    }
    command.arg("--").args(patterns);
    let listing = git::checked(&mut command)?;
    Ok(git::records(&listing).map(git::path).collect())
}

fn is_cargo_project(layout: &Layout, project_dir: &Path) -> Result<bool> {
    let mut up = project_dir.ancestors();
    if up.any(|dir| dir.join("Cargo.toml").is_file()) {
        return Ok(true);
    }
    // A package in a directory of its own.
    if !checkout::in_repository(&layout.top) {
        return Ok(false);
    }
    let found = tracked(project_dir, &["Cargo.toml", "*/Cargo.toml"], true)?;
    Ok(!found.is_empty())
}

/// The Cargo configuration files every worktree gets a copy of.
fn tracked_cargo_configs(layout: &Layout) -> Result<BTreeSet<PathBuf>> {
    if !checkout::in_repository(&layout.top) {
        return Ok(BTreeSet::new());
    }
    let patterns = [":(glob)**/.cargo/config", ":(glob)**/.cargo/config.toml"];
    Ok(tracked(&layout.top, &patterns, false)?
        .into_iter()
        .collect())
}

fn cargo_home(project_dir: &Path) -> Option<PathBuf> {
    let variable = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let home = variable("CARGO_HOME").map(PathBuf::from).or_else(|| {
        let user = variable("HOME").or_else(|| variable("USERPROFILE"))?;
        Some(PathBuf::from(user).join(".cargo"))
    })?;
    Some(project_dir.join(home))
}

/// The `build.target-dir` Cargo would use in the worktree `index`, as a real
/// path, and the file that sets it.
fn configured_target(
    layout: &Layout,
    index: usize,
    tracked: &BTreeSet<PathBuf>,
    home: Option<&Path>,
    warnings: &mut Vec<String>,
) -> Option<(PathBuf, PathBuf)> {
    let tree = &layout.trees[index];
    // Per directory: where the file would be, and where it is read from.
    let mut places: Vec<Vec<(PathBuf, PathBuf)>> = Vec::new();
    for dir in layout.working_directories()[index].ancestors() {
        let candidates = CARGO_CONFIG_NAMES.iter().filter_map(|name| {
            let file = dir.join(".cargo").join(name);
            match dir.strip_prefix(tree) {
                // In the worktree there is what git checks out.
                Ok(below) => {
                    let relative = below.join(".cargo").join(name);
                    tracked
                        .contains(&relative)
                        .then(|| (file, layout.top.join(&relative)))
                }
                Err(_) => Some((file.clone(), file)),
            }
        });
        places.push(candidates.collect());
    }
    if let Some(home) = home {
        let in_home = CARGO_CONFIG_NAMES.iter().map(|name| home.join(name));
        places.push(in_home.map(|file| (file.clone(), file)).collect());
    }

    for candidates in places {
        let Some((file, read_from)) = candidates
            .into_iter()
            .find(|(_, read_from)| read_from.symlink_metadata().is_ok())
        else {
            continue;
        };
        match target_of(&read_from) {
            Ok(Some(target)) => {
                // A relative path counts from the parent of the directory the
                // file is in.
                let base = file.parent().and_then(Path::parent)?;
                return Some((checkout::real_path(&base.join(target)), read_from));
            }
            Ok(None) => {}
            Err(e) => warnings.push(format!("cannot read {}: {e:#}", read_from.display())),
        }
    }
    None
}

fn target_of(file: &Path) -> Result<Option<String>> {
    let text = std::fs::read_to_string(file)?;
    let config: toml::Table = toml::from_str(&text)?;
    match config
        .get("build")
        .and_then(|build| build.get("target-dir"))
    {
        None => Ok(None),
        Some(toml::Value::String(target)) => Ok(Some(target.clone())),
        Some(_) => anyhow::bail!("build.target-dir is not a string"),
    }
}
