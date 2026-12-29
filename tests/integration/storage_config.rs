use handoff_mcp::storage::config::{
    read_config, write_config, Config, SessionLoopConfig, SESSION_LOOP_PROFILES,
};
use std::fs;
use tempfile::TempDir;

fn setup() -> TempDir {
    tempfile::tempdir().expect("failed to create temp dir")
}

#[test]
fn write_and_read_config() {
    let dir = setup();
    let path = dir.path().join("config.toml");

    let config = Config::new("test-project", "A test project");
    write_config(&path, &config).unwrap();

    let read_back = read_config(&path).unwrap();
    assert_eq!(read_back.project.name, "test-project");
    assert_eq!(
        read_back.project.description.as_deref(),
        Some("A test project")
    );
}

#[test]
fn config_has_correct_defaults() {
    let dir = setup();
    let path = dir.path().join("config.toml");

    let config = Config::new("proj", "");
    write_config(&path, &config).unwrap();

    let read_back = read_config(&path).unwrap();
    // t439.7: neither key is written by default; session pruning is opt-in.
    assert_eq!(read_back.settings.history_limit, None);
    assert_eq!(read_back.settings.session_prune_limit, None);
    let raw = fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("history_limit"), "config.toml:\n{raw}");
    assert!(!raw.contains("session_prune_limit"), "config.toml:\n{raw}");
    assert_eq!(read_back.settings.done_task_limit, 10);
    assert!(read_back.settings.auto_git_summary);
    assert!(read_back.settings.context_files.is_empty());
    assert_eq!(read_back.dashboard.scan_dirs, vec!["~/pro/"]);
    assert!(read_back.dashboard.exclude_patterns.is_empty());
    assert!(read_back.project.description.is_none());
}

#[test]
fn compact_task_limit_defaults_to_forty_when_the_key_is_absent() {
    let dir = setup();
    let path = dir.path().join("config.toml");

    // A config.toml written before the key existed.
    fs::write(
        &path,
        "[project]\nname = \"old\"\n\n[settings]\ndone_task_limit = 5\n",
    )
    .unwrap();
    assert_eq!(read_config(&path).unwrap().settings.compact_task_limit, 40);

    fs::write(
        &path,
        "[project]\nname = \"new\"\n\n[settings]\ncompact_task_limit = 12\n",
    )
    .unwrap();
    assert_eq!(read_config(&path).unwrap().settings.compact_task_limit, 12);
}

#[test]
fn config_with_custom_values() {
    let dir = setup();
    let path = dir.path().join("config.toml");

    let toml_content = r#"
[project]
name = "custom-proj"
description = "Custom"

[settings]
history_limit = 50
done_task_limit = 5
auto_git_summary = false
context_files = ["README.md", "CLAUDE.md"]

[dashboard]
scan_dirs = ["~/work/", "~/projects/"]
exclude_patterns = ["*/target", "*/node_modules"]
"#;
    fs::write(&path, toml_content).unwrap();

    let config = read_config(&path).unwrap();
    assert_eq!(config.project.name, "custom-proj");
    assert_eq!(config.settings.history_limit, Some(50));
    assert_eq!(config.settings.session_prune_limit, None);
    assert_eq!(config.settings.done_task_limit, 5);
    assert!(!config.settings.auto_git_summary);
    assert_eq!(config.settings.context_files.len(), 2);
    assert_eq!(config.dashboard.scan_dirs.len(), 2);
    assert_eq!(config.dashboard.exclude_patterns.len(), 2);
}

#[test]
fn config_missing_file_returns_error() {
    let dir = setup();
    let path = dir.path().join("nonexistent.toml");
    assert!(read_config(&path).is_err());
}

#[test]
fn config_invalid_toml_returns_error() {
    let dir = setup();
    let path = dir.path().join("bad.toml");
    fs::write(&path, "this is not valid toml [[[").unwrap();
    assert!(read_config(&path).is_err());
}

#[test]
fn config_partial_toml_uses_defaults() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        r#"
[project]
name = "minimal"
"#,
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    assert_eq!(config.project.name, "minimal");
    assert_eq!(config.settings.history_limit, None);
    assert_eq!(config.dashboard.scan_dirs, vec!["~/pro/"]);
}

/// Existing `config.toml` files predate the `[worktree]` section entirely.
/// `serde(default)` on `Config::worktree` must let them parse without error,
/// and `auto_link` must default to `true` per spec §3.1.3.
#[test]
fn worktree_section_absent_uses_defaults() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        r#"
[project]
name = "legacy"
"#,
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    assert_eq!(config.worktree.handoff_root, None);
    assert!(config.worktree.auto_link);
}

/// `[worktree] handoff_root` overrides where the shared `.handoff/` lives.
#[test]
fn worktree_handoff_root_override_is_parsed() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        r#"
[project]
name = "custom-root"

[worktree]
handoff_root = "~/shared/handoff"
"#,
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    assert_eq!(
        config.worktree.handoff_root.as_deref(),
        Some("~/shared/handoff")
    );
    assert!(config.worktree.auto_link);
}

/// `[worktree] auto_link = false` disables automatic symlink creation.
#[test]
fn worktree_auto_link_false_is_parsed() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        r#"
[project]
name = "no-autolink"

[worktree]
auto_link = false
"#,
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    assert!(!config.worktree.auto_link);
}

/// Round trip: writing a default `Config` and reading it back preserves
/// `worktree.auto_link = true` and omits `handoff_root`.
#[test]
fn worktree_config_round_trips_through_write_config() {
    let dir = setup();
    let path = dir.path().join("config.toml");

    let config = Config::new("roundtrip", "");
    write_config(&path, &config).unwrap();

    let read_back = read_config(&path).unwrap();
    assert!(read_back.worktree.auto_link);
    assert_eq!(read_back.worktree.handoff_root, None);
}

/// Existing `config.toml` files predate the `[worktree.session_loop]`
/// sub-section entirely (and even predate `[worktree]` itself). All fields
/// must default per spec §3.6: `auto_assign=false`,
/// `merge_strategy="merge-commit"`, `max_concurrent_wts=4`,
/// `auto_cleanup=false`.
#[test]
fn worktree_session_loop_section_absent_uses_defaults() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        r#"
[project]
name = "legacy"
"#,
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    assert!(!config.worktree.session_loop.auto_assign);
    assert_eq!(config.worktree.session_loop.merge_strategy, "merge-commit");
    assert_eq!(config.worktree.session_loop.max_concurrent_wts, 4);
    assert!(!config.worktree.session_loop.auto_cleanup);
}

/// `[worktree]` present but `session_loop` sub-section absent still uses
/// defaults for the sub-section, without disturbing `auto_link`.
#[test]
fn worktree_present_session_loop_absent_uses_defaults() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        r#"
[project]
name = "partial"

[worktree]
auto_link = false
"#,
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    assert!(!config.worktree.auto_link);
    assert!(!config.worktree.session_loop.auto_assign);
    assert_eq!(config.worktree.session_loop.merge_strategy, "merge-commit");
    assert_eq!(config.worktree.session_loop.max_concurrent_wts, 4);
    assert!(!config.worktree.session_loop.auto_cleanup);
}

/// `[worktree.session_loop]` with custom values for every field parses
/// correctly.
#[test]
fn worktree_session_loop_custom_values_are_parsed() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        r#"
[project]
name = "custom-loop"

[worktree]
auto_link = true

[worktree.session_loop]
auto_assign = true
merge_strategy = "rebase-merge"
max_concurrent_wts = 8
auto_cleanup = true
"#,
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    assert!(config.worktree.session_loop.auto_assign);
    assert_eq!(config.worktree.session_loop.merge_strategy, "rebase-merge");
    assert_eq!(config.worktree.session_loop.max_concurrent_wts, 8);
    assert!(config.worktree.session_loop.auto_cleanup);
}

/// Write -> read round trip preserves custom `session_loop` values.
#[test]
fn worktree_session_loop_round_trips_through_write_config() {
    let dir = setup();
    let path = dir.path().join("config.toml");

    let mut config = Config::new("loop-roundtrip", "");
    config.worktree.session_loop.auto_assign = true;
    config.worktree.session_loop.merge_strategy = "squash-merge".to_string();
    config.worktree.session_loop.max_concurrent_wts = 2;
    config.worktree.session_loop.auto_cleanup = true;
    write_config(&path, &config).unwrap();

    let read_back = read_config(&path).unwrap();
    assert!(read_back.worktree.session_loop.auto_assign);
    assert_eq!(
        read_back.worktree.session_loop.merge_strategy,
        "squash-merge"
    );
    assert_eq!(read_back.worktree.session_loop.max_concurrent_wts, 2);
    assert!(read_back.worktree.session_loop.auto_cleanup);
}

/// t439.7: `session_prune_limit` is the opt-in replacement for the deprecated
/// `history_limit`; both are optional and round-trip independently.
#[test]
fn session_prune_limit_round_trips_and_is_independent_of_history_limit() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        "[project]\nname = \"p\"\n\n[settings]\nhistory_limit = 20\nsession_prune_limit = 7\n",
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    assert_eq!(config.settings.history_limit, Some(20));
    assert_eq!(config.settings.session_prune_limit, Some(7));

    write_config(&path, &config).unwrap();
    let back = read_config(&path).unwrap();
    assert_eq!(back.settings.history_limit, Some(20));
    assert_eq!(back.settings.session_prune_limit, Some(7));
}

/// SPEC-ELITE-031 AC1 / SPEC-ELITE-035: `[session_loop] profile` is a known
/// key, read into `Config.session_loop.profile`.
#[test]
fn session_loop_profile_is_parsed() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        "[project]\nname = \"p\"\n\n[session_loop]\nprofile = \"elite\"\n",
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    assert_eq!(config.session_loop.profile.as_deref(), Some("elite"));
}

/// SPEC-ELITE-035 AC1 (persistence half): the profile survives a typed
/// rewrite. Every tool that writes `config.toml` through `write_config`
/// (assignees, milestones, typed settings) re-serializes `Config`, so a
/// section `Config` does not know is silently dropped.
#[test]
fn session_loop_profile_round_trips_through_write_config() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        "[project]\nname = \"p\"\n\n[session_loop]\nprofile = \"elite\"\n",
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    write_config(&path, &config).unwrap();

    let raw = fs::read_to_string(&path).unwrap();
    assert!(
        raw.contains("[session_loop]\nprofile = \"elite\""),
        "config.toml:\n{raw}"
    );
    let back = read_config(&path).unwrap();
    assert_eq!(back.session_loop.profile.as_deref(), Some("elite"));
}

/// SPEC-ELITE-031 AC3 / SPEC-ELITE-035 AC2: a config.toml without
/// `[session_loop]` loads as before and a rewrite does not invent the section.
#[test]
fn session_loop_section_absent_is_unset_and_not_emitted() {
    let dir = setup();
    let path = dir.path().join("config.toml");

    let config = Config::new("no-session-loop", "");
    assert_eq!(config.session_loop.profile, None);
    write_config(&path, &config).unwrap();

    let raw = fs::read_to_string(&path).unwrap();
    assert!(
        !raw.lines().any(|l| l.trim() == "[session_loop]"),
        "config.toml:\n{raw}"
    );
    assert!(!raw.contains("profile"), "config.toml:\n{raw}");
    assert_eq!(read_config(&path).unwrap().session_loop.profile, None);
}

/// SPEC-ELITE-035 AC3: `[session_loop]` (pipeline profile) and
/// `[worktree.session_loop]` (multi-WT settings) are separate sections that
/// do not read or overwrite each other.
#[test]
fn session_loop_and_worktree_session_loop_are_independent() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        "[project]\nname = \"p\"\n\n[session_loop]\nprofile = \"full\"\n\n\
         [worktree.session_loop]\nauto_assign = true\nmax_concurrent_wts = 2\n",
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    write_config(&path, &config).unwrap();
    let back = read_config(&path).unwrap();

    assert_eq!(back.session_loop.profile.as_deref(), Some("full"));
    assert!(back.worktree.session_loop.auto_assign);
    assert_eq!(back.worktree.session_loop.max_concurrent_wts, 2);
    assert_eq!(back.worktree.session_loop.merge_strategy, "merge-commit");
}

/// A hand-edited unknown profile must not make the whole config.toml
/// unreadable (every other tool reads it); `validate` is what reports it.
#[test]
fn session_loop_unknown_profile_parses_leniently_and_fails_validation() {
    let dir = setup();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        "[project]\nname = \"p\"\n\n[session_loop]\nprofile = \"fast\"\n",
    )
    .unwrap();

    let config = read_config(&path).unwrap();
    assert_eq!(config.session_loop.profile.as_deref(), Some("fast"));
    let err = config.session_loop.validate().unwrap_err();
    assert!(err.contains("fast"), "{err}");
    for known in SESSION_LOOP_PROFILES {
        assert!(err.contains(known), "error should list {known}: {err}");
    }
}

/// Every profile in the vocabulary validates, as does "unset" in both of its
/// spellings (no key, and the empty string a `null` update writes) — the
/// session-loop skill treats both as "no configured profile".
#[test]
fn session_loop_known_profiles_and_unset_pass_validation() {
    for profile in SESSION_LOOP_PROFILES {
        let cfg = SessionLoopConfig {
            profile: Some((*profile).to_string()),
            ..SessionLoopConfig::default()
        };
        assert_eq!(cfg.validate(), Ok(()), "{profile}");
    }
    assert_eq!(SessionLoopConfig::default().validate(), Ok(()));
    let empty = SessionLoopConfig {
        profile: Some(String::new()),
        ..SessionLoopConfig::default()
    };
    assert_eq!(empty.validate(), Ok(()));
    // Canonical spelling only: what is stored is what the skill passes on.
    let shouted = SessionLoopConfig {
        profile: Some("Elite".to_string()),
        ..SessionLoopConfig::default()
    };
    assert!(shouted.validate().is_err());
}

/// `SESSION_LOOP_PROFILES` restates the workflow's `PROFILES`
/// (plugin-task-loop/workflows/lib/profile.js, the single source of truth for
/// `resolveProfile`). The two must not drift: a profile the workflow accepts
/// but the config rejects could never be activated persistently.
#[test]
fn session_loop_profiles_match_the_workflow_profile_vocabulary() {
    let profile_js = fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("plugin-task-loop/workflows/lib/profile.js"),
    )
    .unwrap();
    let line = profile_js
        .lines()
        .find(|l| l.starts_with("const PROFILES = ["))
        .expect("profile.js must declare `const PROFILES = [...]` on one line");
    let list = &line[line.find('[').unwrap() + 1..line.rfind(']').unwrap()];
    let workflow_profiles: Vec<&str> = list
        .split(',')
        .map(|s| s.trim().trim_matches('\''))
        .filter(|s| !s.is_empty())
        .collect();

    assert_eq!(workflow_profiles, SESSION_LOOP_PROFILES);
}

// --- init with a preset (SPEC-ONB-010) ---

/// A preset that is rejected must leave nothing behind: the config text is
/// prepared before `.handoff/` is created.
#[test]
fn init_with_an_unknown_preset_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let err = handoff_mcp::storage::init_handoff_with_preset(dir.path(), "demo", "", Some("nope"))
        .unwrap_err();
    assert!(err.to_string().contains("beginner"), "{err}");
    assert!(!dir.path().join(".handoff").exists());
}

#[test]
fn init_with_the_beginner_preset_returns_what_it_set() {
    let dir = tempfile::tempdir().unwrap();
    let plan =
        handoff_mcp::storage::init_handoff_with_preset(dir.path(), "demo", "", Some("beginner"))
            .unwrap()
            .expect("a preset was applied");
    assert_eq!(plan.preset, "beginner");
    assert_eq!(plan.changes.len(), 9);
    let written = std::fs::read_to_string(dir.path().join(".handoff/config.toml")).unwrap();
    assert_eq!(written, plan.rendered);
    assert!(dir.path().join(".handoff/.gitignore").exists());

    let plain = tempfile::tempdir().unwrap();
    assert!(
        handoff_mcp::storage::init_handoff_with_preset(plain.path(), "demo", "", None)
            .unwrap()
            .is_none()
    );
    let other = tempfile::tempdir().unwrap();
    handoff_mcp::storage::init_handoff(other.path(), "demo", "").unwrap();
    assert_eq!(
        std::fs::read(plain.path().join(".handoff/config.toml")).unwrap(),
        std::fs::read(other.path().join(".handoff/config.toml")).unwrap()
    );
}

/// What `session load` and `config get` say about the retired
/// `[worktree.session_loop]` section of a project whose config ends with `tail`.
#[cfg(unix)]
fn retired_section_warnings(tail: &str) -> (String, String) {
    use crate::support::onboarding_e2e::Sandbox;

    let sandbox = Sandbox::initialized("");
    let path = sandbox.handoff().join("config.toml");
    if !tail.is_empty() {
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("[worktree.session_loop]"),
            "init writes a section nothing reads:\n{text}"
        );
        sandbox.append_config(tail);
    }
    let warnings = |args: &[&str]| {
        let out = sandbox.cli(args);
        assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
        out.json()["warnings"].to_string()
    };
    (warnings(&["session", "load"]), warnings(&["config", "get"]))
}

/// SPEC-RMAP-017 AC11: values written in the retired section are no error, and
/// both `load_context` and `get_config` say that nothing reads them.
#[cfg(unix)]
#[test]
fn a_retired_worktree_session_loop_value_is_reported() {
    let (load, config) = retired_section_warnings("[worktree.session_loop]\nauto_assign = true\n");
    for warnings in [load, config] {
        assert!(warnings.contains("worktree.session_loop"), "{warnings}");
        assert!(warnings.contains("auto_assign"), "{warnings}");
        assert!(warnings.contains("track_mode"), "{warnings}");
        assert!(!warnings.contains("max_concurrent_wts"), "{warnings}");
    }
}

/// Earlier versions of `init` wrote the section with its defaults into every
/// project: that is not a choice of the user, and says nothing.
#[cfg(unix)]
#[test]
fn the_default_values_that_init_used_to_write_are_not_reported() {
    let (load, config) = retired_section_warnings(
        "[worktree.session_loop]\nauto_assign = false\nmerge_strategy = \"merge-commit\"\n\
         max_concurrent_wts = 4\nauto_cleanup = false\n",
    );
    assert!(!load.contains("worktree.session_loop"), "{load}");
    assert!(!config.contains("worktree.session_loop"), "{config}");
}
