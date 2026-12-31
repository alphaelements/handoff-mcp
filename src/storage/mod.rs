pub mod agents;
pub mod approvals;
pub mod baselines;
pub mod clears;
pub mod config;
pub mod config_preset;
pub mod deltas;
pub(crate) mod derived_write;
pub mod docs;
pub mod events;
pub mod git;
pub mod git_index;
pub mod gitignore;
pub mod layer_status;
pub mod lineage;
pub mod memory;
pub mod metrics_snapshots;
pub(crate) mod natural;
pub mod paths;
pub mod plan_links;
pub mod referrals;
pub mod review_assets;
pub mod review_autosync;
pub mod review_board;
pub mod review_board_items;
pub mod review_decisions;
pub mod review_images;
pub mod review_lock;
pub mod review_scan;
pub mod review_section;
pub mod roadmap_settings;
pub mod runs;
pub mod session_roadmap;
pub mod session_target;
pub mod sessions;
pub mod task_scope;
pub mod tasks;
pub mod test_results;
pub mod test_runs;
pub mod time_log;
pub mod trace_profile;
pub(crate) mod wait_lock;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Monotonic counter making temp file names unique per *call*, not just per
/// process — two threads writing the same file concurrently would otherwise
/// pick the same temp path and corrupt each other's payload.
static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many times to retry a rename that failed with a transient sharing
/// violation. Windows denies a replace while another process has the target
/// open without `FILE_SHARE_DELETE`; the VSCode extension polls `.handoff/`, so
/// this is a normal, short-lived collision rather than a real error.
#[cfg(windows)]
const RENAME_RETRIES: u32 = 10;

/// Rename `tmp` over `dest`, replacing it.
///
/// `std::fs::rename` maps to `MoveFileExW`/`SetFileInformationByHandle` on
/// Windows and does replace an existing file, so no separate remove-then-rename
/// dance is needed. What it does *not* guarantee on Windows is success while a
/// reader holds the destination open — that surfaces as `PermissionDenied`
/// (ERROR_ACCESS_DENIED / ERROR_SHARING_VIOLATION). See rust-lang/rust#123985.
#[cfg(windows)]
fn replace_file(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    // 10 attempts, each failure followed by a sleep that doubles up to a 64ms
    // cap: 1+2+4+8+16+32+64*4 = 319ms of backoff in the worst case.
    let mut delay = std::time::Duration::from_millis(1);
    let mut last_err = None;

    for _ in 0..RENAME_RETRIES {
        match std::fs::rename(tmp, dest) {
            Ok(()) => return Ok(()),
            // Retry only transient contention; anything else (a missing
            // directory, a read-only file) will not fix itself.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                last_err = Some(e);
                std::thread::sleep(delay);
                delay = (delay * 2).min(std::time::Duration::from_millis(64));
            }
            Err(e) => return Err(e),
        }
    }

    // Retries exhausted: surface the last contention error rather than
    // panicking, so the caller reports a normal write failure.
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "rename retries exhausted",
        )
    }))
}

/// On POSIX a same-directory rename is atomic and never blocked by open
/// readers, so a single call suffices.
#[cfg(not(windows))]
fn replace_file(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::rename(tmp, dest)
}

/// Fails unless a file can be created in `dir`, which [`atomic_write`] into it
/// needs. Leaves nothing behind.
pub fn check_dir_writable(dir: &Path) -> Result<()> {
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let probe = dir.join(format!(".write-check.tmp.{}.{seq}", std::process::id()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .and_then(|_| std::fs::remove_file(&probe))
        .with_context(|| format!("Cannot write to {}", dir.display()))
}

/// Write `content` to `path` atomically: write to a sibling temp file, fsync,
/// then rename over the target. A reader therefore observes either the old or
/// the new contents, never a partially-written file.
///
/// Used by every handoff write path (tasks, config, sessions, referrals) so that
/// the VSCode extension — which writes the same files — never reads torn data.
///
/// Both platforms replace an existing target; on Windows the rename is retried
/// briefly because a concurrent reader can make it fail transiently. See
/// [`replace_file`].
pub fn atomic_write(path: impl AsRef<Path>, content: &[u8]) -> Result<()> {
    let path = path.as_ref();
    let tmp_path = write_temp_sibling(path, content)?;
    replace_file(&tmp_path, path).map_err(|e| {
        // Best-effort cleanup so a failed rename doesn't leave a stray temp file.
        let _ = std::fs::remove_file(&tmp_path);
        anyhow::Error::new(e).context(format!(
            "Failed to rename {} -> {}",
            tmp_path.display(),
            path.display()
        ))
    })?;
    Ok(())
}

/// Create `path` with `content` unless something is there already. Returns
/// `false`, with nothing changed, when the name is taken: the caller picks
/// another one. Of several processes creating one name, exactly one gets
/// `true`, and a reader never sees a partial file.
pub fn atomic_create(path: &Path, content: &[u8]) -> Result<bool> {
    let tmp_path = write_temp_sibling(path, content)?;
    // Unlike a rename, a hard link never replaces an existing file.
    let linked = std::fs::hard_link(&tmp_path, path);
    let _ = std::fs::remove_file(&tmp_path);
    match linked {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        // A filesystem without hard links (FAT, some network mounts).
        Err(_) => create_new_file(path, content),
    }
}

/// [`atomic_create`] without hard links: still exclusive, but a reader can see
/// the file while it is being written.
fn create_new_file(path: &Path, content: &[u8]) -> Result<bool> {
    use std::io::Write;

    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => {
            return Err(e).with_context(|| format!("Failed to create {}", path.display()));
        }
    };
    if let Err(e) = file.write_all(content).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(e).with_context(|| format!("Failed to write {}", path.display()));
    }
    Ok(true)
}

/// Open the lock file at `path`, creating it when it is missing.
///
/// Creating and opening are two steps on purpose. On the shared folders of
/// Docker Desktop, processes that create one file at the same time get handles
/// that do not exclude each other; handles opened on an existing file do.
pub fn open_lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    if !path.exists() {
        drop(options.clone().create(true).truncate(false).open(path)?);
    }
    options.open(path)
}

/// Write `content` to a new hidden file next to `path` and sync it.
fn write_temp_sibling(path: &Path, content: &[u8]) -> Result<PathBuf> {
    use std::io::Write;

    let dir = path.parent().ok_or_else(|| {
        anyhow::anyhow!("Cannot determine parent directory for {}", path.display())
    })?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow::anyhow!("Invalid file name for {}", path.display()))?;

    // Unique per process *and* per call, in the same directory so the rename
    // stays within one filesystem.
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_name = format!(".{file_name}.tmp.{}.{seq}", std::process::id());
    let tmp_path = dir.join(tmp_name);

    let mut f = std::fs::File::create(&tmp_path)
        .with_context(|| format!("Failed to create temp file {}", tmp_path.display()))?;
    f.write_all(content)
        .with_context(|| format!("Failed to write temp file {}", tmp_path.display()))?;
    f.sync_all()
        .with_context(|| format!("Failed to sync temp file {}", tmp_path.display()))?;
    Ok(tmp_path)
}

/// Resolve the user's home directory.
///
/// `HOME` is the POSIX variable; Windows does not set it and uses `USERPROFILE`
/// instead. Mirrors the same fallback order as [`crate::setup`] so a `~/` path
/// resolves identically whether it came from `config.toml` or from setup.
pub(crate) fn home_dir() -> Option<String> {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()
        .filter(|h| !h.is_empty())
}

/// Expand a leading `~/` against the user's home directory.
///
/// Returns `path` unchanged when it has no `~/` prefix or when no home
/// directory can be determined — callers treat a still-tilde'd path as a
/// directory that does not exist and skip it, which is the safe outcome.
///
/// Only a `~/` (or `~\`) prefix is expanded; bare `~` and `~user/…` are left
/// alone. The remainder is assumed relative — `Path::join` discards the home
/// prefix if it is not (`~//etc` yields `/etc`), which is acceptable because
/// this only reads `scan_dirs` the user configured and the result is used
/// solely to test existence and enumerate directories.
pub fn expand_tilde(path: &str) -> String {
    // Accept both separators: `config.toml` is hand-edited and a Windows user
    // may well write `~\pro`.
    let rest = path.strip_prefix("~/").or_else(|| path.strip_prefix(r"~\"));

    if let Some(rest) = rest {
        if let Some(home) = home_dir() {
            // Join via `Path` so the platform separator is used rather than a
            // hardcoded `/`.
            return Path::new(&home).join(rest).to_string_lossy().into_owned();
        }
    }
    path.to_string()
}

/// Describes the git worktree relationship of `project_dir`, when it is one.
///
/// `primary_dir` is the checkout that owns the shared `.git` directory (the
/// worktree `git worktree add` was run *from*, or the original clone).
/// `common_dir` is the raw `--git-common-dir` output resolved to an absolute
/// path — for the primary worktree itself this is `primary_dir/.git`; for a
/// linked worktree it is the same shared `.git`, reached via
/// `<primary>/.git/worktrees/<name>`'s `commondir` file.
#[derive(Debug, Clone)]
pub struct WorktreeInfo {
    pub is_worktree: bool,
    pub primary_dir: PathBuf,
    pub common_dir: PathBuf,
}

/// Detect whether `project_dir` is inside a git worktree checkout, and if
/// so, locate the primary worktree that owns the shared `.git` directory.
///
/// Returns `None` for a non-git directory, and also for a *regular* (non-
/// worktree) git repository — `--git-common-dir` reports a `.git` directory
/// local to the repo itself in that case, so there is no "primary" to
/// redirect to; the caller already has everything it needs at
/// `project_dir`.
pub fn detect_worktree(project_dir: &Path) -> Option<WorktreeInfo> {
    // A git submodule's `.git` is also a *file* pointing at an external
    // gitdir (`gitdir: ../../.git/modules/<name>`), the same shape a linked
    // worktree's `.git` file has. `--git-common-dir` alone cannot tell them
    // apart, so check `--show-superproject-working-tree` first: it only
    // produces output when `project_dir` is a submodule of some superproject,
    // never for a linked worktree.
    if project_dir.join(".git").is_file() {
        let superproject = std::process::Command::new("git")
            .args(["rev-parse", "--show-superproject-working-tree"])
            .current_dir(project_dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .ok();
        if let Some(out) = superproject {
            if out.status.success() && !out.stdout.is_empty() {
                return None;
            }
        }
    }

    let output = std::process::Command::new("git")
        .args(["rev-parse", "--git-common-dir"])
        .current_dir(project_dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let common_dir_raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if common_dir_raw.is_empty() {
        return None;
    }

    // `--git-common-dir` is relative to `project_dir` unless it is already
    // absolute (older/newer git versions differ here).
    let common_dir = {
        let p = Path::new(&common_dir_raw);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            project_dir.join(p)
        }
    };

    // A regular (non-worktree) repo's common dir is its own `.git`, i.e. a
    // direct child of `project_dir`. A linked worktree's common dir lives
    // under the *primary* checkout instead, so comparing parents tells them
    // apart without needing `--git-dir` as a second data point.
    let common_parent = common_dir.parent()?;
    let project_dir_canon = std::fs::canonicalize(project_dir).ok();
    let common_parent_canon = std::fs::canonicalize(common_parent).ok();

    let is_worktree = match (&project_dir_canon, &common_parent_canon) {
        (Some(a), Some(b)) => a != b,
        // If either side fails to canonicalize, fall back to a direct
        // (non-canonicalized) comparison rather than guessing.
        _ => project_dir != common_parent,
    };

    if !is_worktree {
        return None;
    }

    Some(WorktreeInfo {
        is_worktree: true,
        primary_dir: common_parent.to_path_buf(),
        common_dir,
    })
}

/// Create a symlink at `link` pointing at `target`, directory-style on both
/// platforms (`.handoff/` is always a directory). Unix has one call for
/// both files and directories; Windows distinguishes a "junction-like"
/// directory symlink (`symlink_dir`) from a file symlink, and `.handoff/`
/// is always the former.
#[cfg(unix)]
fn create_dir_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_dir_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

#[cfg(not(any(unix, windows)))]
fn create_dir_symlink(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "symlinks are not supported on this platform",
    ))
}

/// Best-effort split-brain guard (spec §3.1.4): a `[worktree] handoff_root` can
/// point a repository at the state of another project. That is reported when
/// the project name of the shared state differs from the one in the
/// repository's own config. A worktree of the repository itself shares its own
/// state, whatever its directory is called, and is not reported (SPEC-RMAP-017).
/// A warning only: a false positive (a renamed project) must not block work.
fn split_brain_warning(shared_handoff: &Path, repository_handoff: &Path) -> Option<String> {
    if shared_handoff == repository_handoff {
        return None;
    }
    // A config that cannot be read names no project to compare.
    let name = |handoff: &Path| {
        let config = config::read_config(&handoff.join("config.toml")).ok()?;
        Some(config.project.name)
    };
    let (shared, own) = (name(shared_handoff)?, name(repository_handoff)?);
    if shared == own {
        return None;
    }

    Some(format!(
        "handoff-mcp: split-brain warning — the shared .handoff/ at {} belongs to project \
         '{shared}', but this repository is '{own}'. If these are different projects, set \
         [worktree] handoff_root or auto_link = false in config.toml to stop sharing state.",
        shared_handoff.display()
    ))
}

/// Auto-create (or repair) the symlink `project_dir/.handoff -> primary_handoff`,
/// honoring `[worktree] auto_link` in the primary's config.toml (default
/// `true`) and warning — never erroring — on a detected split-brain.
/// Symlink-creation failures are also non-fatal: the caller already has a
/// working `primary_handoff` path to return, so a permissions or platform
/// issue here should degrade to "no local symlink" rather than blocking
/// resolution.
fn auto_link_symlink(project_dir: &Path, primary_handoff: &Path, repository_handoff: &Path) {
    let auto_link = config::read_config(&primary_handoff.join("config.toml"))
        .map(|c| c.worktree.auto_link)
        .unwrap_or(true);
    if !auto_link {
        return;
    }

    if let Some(warning) = split_brain_warning(primary_handoff, repository_handoff) {
        eprintln!("{warning}");
    }

    let link = project_dir.join(".handoff");
    // Re-check right before writing: a concurrent process (or a prior Step
    // 1/1.5 branch) may have already created a live link or a real
    // directory here, in which case creating a new symlink would fail with
    // `AlreadyExists` — silently skip rather than surfacing that as noise.
    if link.symlink_metadata().is_ok() {
        return;
    }

    if let Err(e) = create_dir_symlink(primary_handoff, &link) {
        eprintln!(
            "handoff-mcp: could not create .handoff symlink at {} -> {}: {e}",
            link.display(),
            primary_handoff.display()
        );
    }
}

/// Resolve the actual `.handoff/` directory for `project_dir`, following the
/// multi-worktree redirection rules (spec §3.1.1/§3.1.2/§3.1.3/§3.1.4):
///
/// - Step 1: `project_dir/.handoff` already exists (directory, or a live
///   symlink) → use it as-is.
/// - Step 1.5: `project_dir/.handoff` is a *broken* symlink (stale from a
///   worktree that was removed/moved) → warn, remove it, and fall through.
/// - Step 2: no local `.handoff/` and `project_dir` is a linked git worktree
///   → look for `.handoff/` in the primary worktree. Found → auto-create a
///   symlink back (unless `[worktree] auto_link = false`), warn on a
///   detected split-brain (§3.1.4), and return that path. Not found →
///   error, asking the caller to run `handoff_init` on the primary.
/// - Step 3: otherwise (no local `.handoff/`, not a worktree, or a regular
///   repo) → return `project_dir/.handoff`, the pre-init placeholder path
///   callers already expect.
pub fn resolve_handoff_dir(project_dir: &Path) -> Result<PathBuf> {
    let local = project_dir.join(".handoff");

    match local.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => {
            // Distinguish a live symlink (Step 1) from a broken one (Step
            // 1.5) by trying to resolve what it points at.
            if local.exists() {
                return Ok(local);
            }
            eprintln!(
                "handoff-mcp: removing broken .handoff symlink at {}",
                local.display()
            );
            paths::remove_dir_symlink(&local).with_context(|| {
                format!(
                    "Failed to remove broken .handoff symlink at {}",
                    local.display()
                )
            })?;
            // Fall through to Step 2 so a broken link (stale, or pointing at
            // a primary that moved) gets re-created against a live target
            // instead of leaving the worktree without a `.handoff` entry.
        }
        Ok(_) => {
            // A real directory (or file) already at `.handoff` — use as-is.
            return Ok(local);
        }
        Err(_) => {
            // Nothing at `.handoff` yet; fall through to worktree detection.
        }
    }

    if let Some(info) = detect_worktree(project_dir) {
        let primary_handoff = info.primary_dir.join(".handoff");
        if primary_handoff.exists() {
            // Step 3 (spec §3.1.3): the primary's own config.toml may
            // redirect sharing to an explicit `handoff_root` (e.g. a
            // network share or a path outside any worktree's default
            // layout) instead of `<primary>/.handoff` itself.
            if let Some(root) = worktree_handoff_root_override(&primary_handoff) {
                auto_link_symlink(project_dir, &root, &primary_handoff);
                return Ok(root);
            }
            auto_link_symlink(project_dir, &primary_handoff, &primary_handoff);
            return Ok(primary_handoff);
        }
        anyhow::bail!(
            ".handoff/ not found in this worktree or in the primary worktree ({}). \
             Run handoff_init in the primary worktree first.",
            info.primary_dir.display()
        );
    }

    Ok(local)
}

/// The `.handoff/` that [`ensure_handoff_exists`] would give, without creating
/// or removing a link: for a check that must write nothing.
pub fn find_handoff_dir(project_dir: &Path) -> Result<PathBuf> {
    let local = project_dir.join(".handoff");
    if local.exists() {
        return Ok(local);
    }
    let primary = detect_worktree(project_dir).map(|info| info.primary_dir.join(".handoff"));
    match primary.filter(|primary| primary.exists()) {
        Some(primary) => Ok(worktree_handoff_root_override(&primary).unwrap_or(primary)),
        None => anyhow::bail!(
            ".handoff/ directory not found in {}. Run handoff_init first.",
            project_dir.display()
        ),
    }
}

/// Classify `project_dir` into a session scope (spec §4.1 FR-2.1): `"primary"`
/// for the checkout that owns the shared `.git`/`.handoff` (including a
/// plain, non-worktree repo), `"worktree"` for a linked git worktree
/// checkout, and `"ephemeral"` for anything else (e.g. a non-git directory,
/// or a git relationship `detect_worktree` cannot classify, such as a
/// submodule). Scope is always inferred this way — callers never pass it in
/// directly — so the same detection this module already uses for
/// `.handoff/` redirection also drives which scope a session is tagged
/// with.
pub fn detect_session_scope(project_dir: &Path) -> &'static str {
    if !project_dir.join(".git").exists() {
        return "ephemeral";
    }
    match detect_worktree(project_dir) {
        Some(info) if info.is_worktree => "worktree",
        _ => "primary",
    }
}

/// Name of the checkout for comparing sessions across machines: `main` for a
/// primary checkout, the `.git/worktrees/<name>` name for a linked worktree,
/// `None` outside git. The absolute `worktree` path differs between a Mac host
/// and a container; this does not.
///
/// Reads the `.git` entry only (no `git` process): a directory is a primary
/// checkout, a file holds `gitdir: <path>` and a linked worktree's path ends in
/// `worktrees/<name>` (a submodule's points under `modules/` and counts as a
/// primary checkout of its own repository).
pub fn worktree_key(project_dir: &Path) -> Option<String> {
    let dot_git = project_dir.join(".git");
    if dot_git.is_dir() {
        return Some("main".to_string());
    }
    let content = std::fs::read_to_string(&dot_git).ok()?;
    let gitdir = Path::new(content.trim().strip_prefix("gitdir:")?.trim());
    match (
        gitdir.parent().and_then(Path::file_name),
        gitdir.file_name(),
    ) {
        (Some(parent), Some(name)) if parent == "worktrees" => {
            Some(name.to_string_lossy().to_string())
        }
        _ => Some("main".to_string()),
    }
}

/// Read `[worktree] handoff_root` from `primary_handoff/config.toml`, if
/// present, expand a leading `~/`, and return it as the actual shared
/// `.handoff/` path to use instead of `primary_handoff`. Returns `None`
/// when there is no config, no override set, or the override path does not
/// exist — an override to a location that is not there yet is treated the
/// same as "no override" rather than silently creating it.
pub(crate) fn worktree_handoff_root_override(primary_handoff: &Path) -> Option<PathBuf> {
    let config = config::read_config(&primary_handoff.join("config.toml")).ok()?;
    let root = config.worktree.handoff_root?;
    let expanded = PathBuf::from(expand_tilde(&root));
    if expanded.exists() {
        Some(expanded)
    } else {
        None
    }
}

/// Legacy, infallible accessor kept for call sites that only need a path to
/// check existence against (`hdir.exists()`) rather than a resolved,
/// guaranteed-initialized directory. Delegates to [`resolve_handoff_dir`]
/// and falls back to the plain `project_dir/.handoff` path — matching prior
/// behavior — whenever resolution fails (i.e. before `handoff_init`, or in a
/// worktree whose primary has not been initialized either).
pub fn handoff_dir(project_dir: &Path) -> PathBuf {
    resolve_handoff_dir(project_dir).unwrap_or_else(|_| project_dir.join(".handoff"))
}

pub fn ensure_handoff_exists(project_dir: &Path) -> Result<PathBuf> {
    let dir = resolve_handoff_dir(project_dir)?;
    if !dir.exists() {
        // `resolve_handoff_dir` found a *candidate* path but the target is
        // no longer there — this is a different failure mode than "never
        // initialized": a shared primary worktree that moved or was
        // deleted after a symlink/redirect was already established. Give a
        // targeted message rather than the generic "run handoff_init",
        // since blindly re-running init would create a disconnected local
        // `.handoff/` and silently fork state instead of restoring sharing.
        let is_worktree_redirect = detect_worktree(project_dir).is_some();
        if is_worktree_redirect {
            anyhow::bail!(
                "Shared .handoff/ at {} is no longer accessible. The primary worktree may \
                 have been moved or deleted. Re-run handoff_init or restore the primary \
                 worktree.",
                dir.display()
            );
        }
        anyhow::bail!(
            ".handoff/ directory not found in {}. Run handoff_init first.",
            project_dir.display()
        );
    }
    Ok(dir)
}

pub fn init_handoff(project_dir: &Path, project_name: &str, description: &str) -> Result<()> {
    init_handoff_with_preset(project_dir, project_name, description, None).map(|_| ())
}

/// [`init_handoff`] with an optional config preset (SPEC-ONB-010) applied to
/// the new `config.toml`. Returns what the preset set, `None` without one.
///
/// The config text is prepared before anything is created, so a preset that
/// is rejected leaves no half-initialized `.handoff/` behind. Without a
/// preset the file is exactly what `init_handoff` has always written.
pub fn init_handoff_with_preset(
    project_dir: &Path,
    project_name: &str,
    description: &str,
    preset: Option<&str>,
) -> Result<Option<config_preset::PresetPlan>> {
    let dir = handoff_dir(project_dir);
    if dir.exists() {
        anyhow::bail!(
            ".handoff/ already exists in {}. Project is already initialized.",
            project_dir.display()
        );
    }

    let default_text = config::render_config(&config::Config::new(project_name, description))?;
    let plan = preset
        .map(|name| config_preset::plan_preset(&default_text, name))
        .transpose()?;
    let config_text = plan.as_ref().map_or(&default_text, |plan| &plan.rendered);

    std::fs::create_dir_all(dir.join("sessions")).context("Failed to create .handoff/sessions/")?;
    std::fs::create_dir_all(dir.join("tasks")).context("Failed to create .handoff/tasks/")?;
    std::fs::create_dir_all(dir.join("memory")).context("Failed to create .handoff/memory/")?;

    let config_path = dir.join("config.toml");
    atomic_write(&config_path, config_text.as_bytes())
        .with_context(|| format!("Failed to write config: {}", config_path.display()))?;
    // Only `.handoff/.gitignore`; the project's own repo and `.gitignore` are
    // never touched.
    gitignore::ensure_recommended_gitignore(&dir)?;

    Ok(plan)
}

#[cfg(test)]
mod atomic_create_tests {
    use super::*;

    /// With hard links and on a filesystem without them.
    #[test]
    fn a_taken_name_is_reported_and_left_alone() {
        for create in [atomic_create, create_new_file] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("record.json");
            assert!(create(&path, b"first").unwrap());
            assert!(!create(&path, b"second").unwrap());
            assert_eq!(std::fs::read(&path).unwrap(), b"first");
            // No temporary file stays behind.
            assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn a_missing_directory_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        for create in [atomic_create, create_new_file] {
            assert!(create(&tmp.path().join("none/record.json"), b"x").is_err());
        }
    }
}
