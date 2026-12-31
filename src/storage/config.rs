use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result};
use serde::de::{self, SeqAccess};
use serde::{Deserialize, Deserializer, Serialize};

use super::roadmap_settings::Setting;

/// Convert a weekday name to its number (0=Sun..6=Sat).
pub fn weekday_to_num(s: &str) -> Option<u32> {
    match s.to_lowercase().as_str() {
        "sun" | "sunday" => Some(0),
        "mon" | "monday" => Some(1),
        "tue" | "tuesday" => Some(2),
        "wed" | "wednesday" => Some(3),
        "thu" | "thursday" => Some(4),
        "fri" | "friday" => Some(5),
        "sat" | "saturday" => Some(6),
        _ => None,
    }
}

fn deserialize_weekdays<'de, D>(deserializer: D) -> std::result::Result<Vec<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    struct WeekdayVisitor;

    impl<'de> de::Visitor<'de> for WeekdayVisitor {
        type Value = Vec<u32>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an array of weekday numbers (0-6) or names (\"sun\"..\"sat\")")
        }

        fn visit_seq<A>(self, mut seq: A) -> std::result::Result<Vec<u32>, A::Error>
        where
            A: SeqAccess<'de>,
        {
            let mut vals = Vec::new();
            while let Some(elem) = seq.next_element::<toml::Value>()? {
                match &elem {
                    toml::Value::Integer(n) => {
                        let n = *n as u32;
                        if n > 6 {
                            return Err(de::Error::custom(format!(
                                "weekday number {n} out of range 0-6"
                            )));
                        }
                        vals.push(n);
                    }
                    toml::Value::String(s) => {
                        let n = weekday_to_num(s).ok_or_else(|| {
                            de::Error::custom(format!("unknown weekday name: \"{s}\""))
                        })?;
                        vals.push(n);
                    }
                    _ => {
                        return Err(de::Error::custom(
                            "closed_weekdays elements must be integers or strings",
                        ));
                    }
                }
            }
            Ok(vals)
        }
    }

    deserializer.deserialize_seq(WeekdayVisitor)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub project: ProjectConfig,
    #[serde(default)]
    pub settings: SettingsConfig,
    #[serde(default)]
    pub dashboard: DashboardConfig,
    /// Project-level start timestamp (pre-start mode). RFC3339 string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// Scheduling mode: "manual" or "auto".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_mode: Option<String>,
    /// Project-level label vocabulary.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "CalendarConfig::is_empty")]
    pub calendar: CalendarConfig,
    /// Team members keyed by stable assignee key.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub assignees: HashMap<String, AssigneeConfig>,
    /// Milestones keyed by milestone name.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub milestones: HashMap<String, MilestoneConfig>,
    #[serde(default, skip_serializing_if = "GanttViewConfig::is_empty")]
    pub gantt_view: GanttViewConfig,
    #[serde(default, skip_serializing_if = "EffortBudgetConfig::is_empty")]
    pub effort_budget: EffortBudgetConfig,
    /// Multi-worktree `.handoff/` sharing settings (spec §3.1.3). `serde(default)`
    /// keeps every config.toml written before this field existed parsing
    /// cleanly, with `auto_link` defaulting to `true`.
    #[serde(default)]
    pub worktree: WorktreeConfig,
    /// V-model layer/trace settings (wiki/220-vmodel-integration-design.md
    /// §2.1, M1 t360.4): `[trace] layers = [...]` (which of the 6 built-in
    /// layers are "in use"; omitted means auto-detect once M2's parsing
    /// lands — t360.4 only stores the config value) and
    /// `[trace.id_prefixes]` (project-added ID prefixes per layer, appended
    /// to the built-in defaults, never replacing them — §2.1).
    #[serde(default, skip_serializing_if = "TraceConfig::is_empty")]
    pub trace: TraceConfig,
    /// GUI verification settings (REQ-GUI-CFG-001): `[gui]` with the project's
    /// `default_capture_method` and `[gui.capture_methods.<name>]` commands.
    /// `serde(default)` + `skip_serializing_if` keep every config.toml written
    /// before this section existed parsing and re-serializing unchanged.
    #[serde(default, skip_serializing_if = "GuiConfig::is_empty")]
    pub gui: GuiConfig,
    /// Test settings: `[test.environments]` (named test environments).
    /// `serde(default)` + `skip_serializing_if` keep every config.toml written
    /// before this section existed parsing and re-serializing unchanged.
    #[serde(default, skip_serializing_if = "TestConfig::is_empty")]
    pub test: TestConfig,
    /// Session-loop settings: `[session_loop] profile` (SPEC-ELITE-031), the
    /// project's default pipeline profile. Not the multi-WT
    /// `[worktree.session_loop]` section, which is a different thing.
    /// `serde(default)` + `skip_serializing_if` keep every config.toml written
    /// before this section existed parsing and re-serializing unchanged.
    #[serde(default, skip_serializing_if = "SessionLoopConfig::is_empty")]
    pub session_loop: SessionLoopConfig,
    /// Project commands: `[commands]` (SPEC-ONB-001), the source of truth for
    /// the install / build / test / check commands. `serde(default)` +
    /// `skip_serializing_if` keep every config.toml written before this
    /// section existed parsing and re-serializing unchanged.
    #[serde(default, skip_serializing_if = "CommandsConfig::is_empty")]
    pub commands: CommandsConfig,
    /// Guidance and checks for first-time users: `[onboarding]`
    /// (SPEC-ONB-091), all off by default. `serde(default)` +
    /// `skip_serializing_if` keep every config.toml written before this
    /// section existed parsing and re-serializing unchanged.
    #[serde(default, skip_serializing_if = "OnboardingConfig::is_empty")]
    pub onboarding: OnboardingConfig,
    /// Pre-release checks: `[release]` (SPEC-ONB-040). `serde(default)` +
    /// `skip_serializing_if` keep every config.toml written before this
    /// section existed parsing and re-serializing unchanged.
    #[serde(default, skip_serializing_if = "ReleaseConfig::is_empty")]
    pub release: ReleaseConfig,
    /// Project-wide roadmap settings: `[roadmap]` (SPEC-RMAP-010).
    /// `serde(default)` + `skip_serializing_if` keep every config.toml written
    /// before this section existed parsing and re-serializing unchanged.
    #[serde(default, skip_serializing_if = "RoadmapConfig::is_empty")]
    pub roadmap: RoadmapConfig,
}

/// `[commands] test_scoped`: the test command for some targets only.
pub const TEST_SCOPED: &str = "test_scoped";

/// Keys of the `[commands]` section, in the order they are listed to users.
pub const COMMAND_KEYS: &[&str] = &[
    "install",
    "build",
    "test",
    "lint",
    "format",
    "typecheck",
    "smoke",
    "audit",
];

/// `[commands]` section (SPEC-ONB-001): the project's install, build, test and
/// check commands, each a free-form shell command line.
///
/// This section is the source of truth for those commands. `handoff-mcp setup`
/// fills it from the project's manifests and copies the values into the
/// `Build & Test` section of `CLAUDE.md`; the readiness and release checks
/// read it. handoff-mcp's MCP server never runs these commands: it hands them
/// to the agent. Only the CLI executes them (`setup --check --run`,
/// `release-check --run`, `verify run`).
///
/// Any string is accepted, so a project whose layout the inference does not
/// know works once the user writes the commands by hand (SPEC-ONB-093).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CommandsConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typecheck: Option<String>,
    /// One command that shows the application still starts and works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoke: Option<String>,
    /// Dependency audit command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit: Option<String>,
    /// Every other key. They are kept so that rewriting config.toml never
    /// drops a command the project (or a newer handoff-mcp) defined. Only
    /// `handoff-mcp verify` reads them (`crate::verify::plan`): `test_scoped`,
    /// `env`, and commands of the project's own.
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

impl CommandsConfig {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// The command for one of [`COMMAND_KEYS`], or `None` when it is not
    /// defined. A blank value counts as not defined: that is what clearing a
    /// key through `handoff_update_config` leaves behind.
    pub fn get(&self, key: &str) -> Option<&str> {
        let value = match key {
            "install" => &self.install,
            "build" => &self.build,
            "test" => &self.test,
            "lint" => &self.lint,
            "format" => &self.format,
            "typecheck" => &self.typecheck,
            "smoke" => &self.smoke,
            "audit" => &self.audit,
            _ => return None,
        };
        value
            .as_deref()
            .filter(|command| !command.trim().is_empty())
    }
}

/// Presets `handoff_init` / `handoff_update_config` accept (SPEC-ONB-010).
pub const ONBOARDING_PRESETS: &[&str] = &["beginner"];

/// Values `[onboarding] preflight` accepts.
pub const PREFLIGHT_MODES: &[&str] = &["off", "check", "run"];

/// Values `[onboarding] release_guard` accepts.
pub const RELEASE_GUARD_MODES: &[&str] = &["off", "warn", "block"];

/// Seconds a `[commands]` command may run in a readiness check before it is
/// stopped, unless `[onboarding] command_timeout_sec` says otherwise.
pub const DEFAULT_COMMAND_TIMEOUT_SEC: u64 = 600;

/// The value every `[onboarding]` mode key reads as when it is unset.
const ONBOARDING_MODE_OFF: &str = "off";

/// File names that usually hold secrets (SPEC-ONB-050), matched against the
/// files Git tracks unless `[onboarding] secret_file_patterns` replaces the
/// list. `*` stands for any run of characters and `?` for one.
pub const DEFAULT_SECRET_FILE_PATTERNS: &[&str] = &[
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "id_rsa",
    "id_ed25519",
    "credentials.json",
    "secrets.*",
];

/// File names that match a secrets pattern but are templates meant to be
/// committed. They are never reported, whatever the patterns are.
pub const SECRET_FILE_EXCLUSIONS: &[&str] = &[".env.example", ".env.sample", ".env.template"];

/// `[onboarding]` section (SPEC-ONB-010, SPEC-ONB-091): switches for the
/// guidance and checks aimed at first-time users.
///
/// Every key is off unless the project sets it, so a config.toml written
/// before this section existed behaves exactly as it did; the `beginner`
/// preset turns them on together. handoff-mcp only stores and validates these
/// values here: the session-loop and requirement-loop skills read them
/// through `handoff_get_config`.
///
/// Fields are `Option`s so that a value written explicitly, even one equal to
/// the default, survives a rewrite as written. Mode strings are lenient on
/// parse (a hand-edited bad value must not make the whole `config.toml`
/// unreadable; the accessor reads it as off) and strict in
/// [`Self::validate`], which the config write path calls.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OnboardingConfig {
    /// Name of the preset last applied (see [`ONBOARDING_PRESETS`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Readiness check before a session is planned (see [`PREFLIGHT_MODES`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight: Option<String>,
    /// Add the recommended next step to `handoff_load_context`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_step: Option<bool>,
    /// Run `[commands] smoke` before implementation starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoke_check: Option<bool>,
    /// Pre-release check when a milestone is released (see
    /// [`RELEASE_GUARD_MODES`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_guard: Option<String>,
    /// Require a decision on the minimum security requirements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_min_nfr: Option<bool>,
    /// Seconds a `[commands]` command may run in a readiness check
    /// (default [`DEFAULT_COMMAND_TIMEOUT_SEC`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_timeout_sec: Option<u64>,
    /// Seconds `[commands] smoke` may run in the smoke check of the session
    /// loop before it is stopped (SPEC-ONB-030). handoff-mcp never runs the
    /// smoke check: the session-loop command reads this key through
    /// `handoff_get_config` and applies its default of 120 seconds when the
    /// key is unset. It is typed here so that a value that is not a positive
    /// number of seconds is rejected when it is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoke_timeout_sec: Option<u64>,
    /// File-name patterns of secrets files, replacing
    /// [`DEFAULT_SECRET_FILE_PATTERNS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_file_patterns: Option<Vec<String>>,
    /// Keys this version does not know. They are kept so that rewriting
    /// config.toml never drops a setting a newer handoff-mcp wrote; nothing
    /// here reads them.
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

impl OnboardingConfig {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// The applied preset, if it is one this version knows.
    pub fn preset(&self) -> Option<&str> {
        self.preset
            .as_deref()
            .filter(|preset| ONBOARDING_PRESETS.contains(preset))
    }

    /// `"off"` (default) | `"check"` | `"run"`.
    pub fn preflight(&self) -> &str {
        known_mode(self.preflight.as_deref(), PREFLIGHT_MODES)
    }

    pub fn next_step(&self) -> bool {
        self.next_step.unwrap_or(false)
    }

    pub fn smoke_check(&self) -> bool {
        self.smoke_check.unwrap_or(false)
    }

    /// `"off"` (default) | `"warn"` | `"block"`.
    pub fn release_guard(&self) -> &str {
        known_mode(self.release_guard.as_deref(), RELEASE_GUARD_MODES)
    }

    pub fn security_min_nfr(&self) -> bool {
        self.security_min_nfr.unwrap_or(false)
    }

    /// Seconds a `[commands]` command may run in a readiness check. Zero
    /// would fail every command at once, so it reads as the default.
    pub fn command_timeout_sec(&self) -> u64 {
        self.command_timeout_sec
            .filter(|seconds| *seconds > 0)
            .unwrap_or(DEFAULT_COMMAND_TIMEOUT_SEC)
    }

    /// The file-name patterns the secrets check matches: the configured
    /// list, or [`DEFAULT_SECRET_FILE_PATTERNS`] when none is configured. A
    /// blank entry matches nothing and is left out. An explicitly empty list
    /// stays empty: the project asked for no patterns.
    pub fn secret_file_patterns(&self) -> Vec<&str> {
        match &self.secret_file_patterns {
            Some(patterns) => patterns
                .iter()
                .map(|pattern| pattern.trim())
                .filter(|pattern| !pattern.is_empty())
                .collect(),
            None => DEFAULT_SECRET_FILE_PATTERNS.to_vec(),
        }
    }

    /// Rejects a value the readers would not honor. An empty string is what a
    /// `null` update writes and means "unset", so it passes.
    pub fn validate(&self) -> Result<(), String> {
        for (key, value, accepted) in [
            ("preset", &self.preset, ONBOARDING_PRESETS),
            ("preflight", &self.preflight, PREFLIGHT_MODES),
            ("release_guard", &self.release_guard, RELEASE_GUARD_MODES),
        ] {
            match value.as_deref() {
                None | Some("") => {}
                Some(value) if accepted.contains(&value) => {}
                Some(value) => {
                    return Err(format!(
                        "invalid onboarding.{key} '{value}': expected one of {}",
                        accepted.join("/")
                    ))
                }
            }
        }
        for (key, seconds) in [
            ("command_timeout_sec", self.command_timeout_sec),
            ("smoke_timeout_sec", self.smoke_timeout_sec),
        ] {
            if seconds == Some(0) {
                return Err(format!(
                    "invalid onboarding.{key} 0: expected a number of seconds >= 1"
                ));
            }
        }
        if self
            .secret_file_patterns
            .iter()
            .flatten()
            .any(|pattern| pattern.trim().is_empty())
        {
            return Err(
                "invalid onboarding.secret_file_patterns: a pattern is blank. Give file-name \
                 patterns such as \".env\" or \"*.pem\", or an empty list for none"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// `[release]` section (SPEC-ONB-040): what the pre-release check of a
/// milestone asks for beyond what it can judge from the project's data.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReleaseConfig {
    /// Names of the items a person confirms before a release
    /// (`docs_updated`, ...). Each becomes the check `manual:<name>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_checks: Option<Vec<String>>,
    /// Keys this version does not know. They are kept so that rewriting
    /// config.toml never drops a setting a newer handoff-mcp wrote; nothing
    /// here reads them.
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

impl ReleaseConfig {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// The manual check names in the order they are configured, each once. A
    /// blank entry names nothing and is left out.
    pub fn manual_checks(&self) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        for name in self.manual_checks.iter().flatten().map(|name| name.trim()) {
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    /// Rejects a list the readers would silently reduce.
    pub fn validate(&self) -> Result<(), String> {
        let mut seen: Vec<&str> = Vec::new();
        for name in self.manual_checks.iter().flatten().map(|name| name.trim()) {
            if name.is_empty() {
                return Err(
                    "invalid release.manual_checks: a name is blank. Give names such as \
                     \"docs_updated\""
                        .to_string(),
                );
            }
            if seen.contains(&name) {
                return Err(format!(
                    "invalid release.manual_checks: '{name}' is listed more than once"
                ));
            }
            seen.push(name);
        }
        Ok(())
    }
}

/// `[roadmap] task_gate`: what happens to a new task that would be on no plan
/// item while a plan is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskGate {
    /// It is refused.
    Block,
    /// It is made, and the response says that it is on no item.
    Warn,
    /// It is made, and nothing is said.
    Off,
}

/// Values of `[roadmap] auto_place`, the default first.
pub const AUTO_PLACE_MODES: &[&str] = &["auto", "suggest", "off"];

const ROADMAP_AUTO_PLACE: &str = "auto_place";
/// Values of `[roadmap] task_gate`, the default first.
pub const TASK_GATE_MODES: &[&str] = &["block", "warn", "off"];
const ROADMAP_TASK_GATE: &str = "task_gate";
const ROADMAP_DEFAULTS: &str = "defaults";

/// `[roadmap]` section (SPEC-RMAP-010): `auto_place`, and `[roadmap.defaults]`
/// for the plan settings a project wants unless a plan says otherwise.
///
/// Kept as written: a bad hand-edited value must not make the whole
/// `config.toml` unreadable, and a rewrite must not drop keys this version
/// does not know. [`Self::problems`] says what is wrong; the config write path
/// rejects it. An empty string, which a `null` update writes, means unset.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RoadmapConfig(pub Option<toml::Value>);

fn is_unset(value: &toml::Value) -> bool {
    value.as_str() == Some("")
}

impl RoadmapConfig {
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// `[roadmap] auto_place` as written, when it is a string.
    pub fn auto_place(&self) -> Option<&str> {
        self.0.as_ref()?.get(ROADMAP_AUTO_PLACE)?.as_str()
    }

    /// `[roadmap] task_gate`; an unknown value counts as the default.
    pub fn task_gate(&self) -> TaskGate {
        let value = self.0.as_ref().and_then(|v| v.get(ROADMAP_TASK_GATE));
        match value.and_then(toml::Value::as_str) {
            Some("warn") => TaskGate::Warn,
            Some("off") => TaskGate::Off,
            _ => TaskGate::Block,
        }
    }

    /// Why `task_gate` as written is ignored, when it is.
    pub fn task_gate_problem(&self) -> Option<String> {
        self.mode_problem(ROADMAP_TASK_GATE, TASK_GATE_MODES)
    }

    /// `[roadmap.defaults] <name>` as written.
    pub fn default_value(&self, name: &str) -> Option<&toml::Value> {
        self.0.as_ref()?.get(ROADMAP_DEFAULTS)?.get(name)
    }

    /// Why `auto_place` as written is ignored, when it is.
    pub fn auto_place_problem(&self) -> Option<String> {
        self.mode_problem(ROADMAP_AUTO_PLACE, AUTO_PLACE_MODES)
    }

    fn mode_problem(&self, key: &str, modes: &[&str]) -> Option<String> {
        let value = self.0.as_ref()?.get(key)?;
        let known = value.as_str().is_some_and(|v| modes.contains(&v));
        (!known && !is_unset(value)).then(|| {
            format!(
                "invalid roadmap.{key} {value}: expected one of {}",
                modes.join(", ")
            )
        })
    }

    /// Everything in the section a reader ignores, one message each.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let Some(section) = self.0.as_ref().filter(|v| !is_unset(v)) else {
            return problems;
        };
        let Some(table) = section.as_table() else {
            return vec![format!("[roadmap] is not a table: {section}")];
        };
        for (key, value) in table.iter().filter(|(_, v)| !is_unset(v)) {
            match key.as_str() {
                ROADMAP_AUTO_PLACE => problems.extend(self.auto_place_problem()),
                ROADMAP_TASK_GATE => problems.extend(self.task_gate_problem()),
                ROADMAP_DEFAULTS => match value.as_table() {
                    Some(defaults) => problems.extend(
                        defaults
                            .iter()
                            .filter(|(_, v)| !is_unset(v))
                            .filter_map(|(name, v)| default_problem(name, v)),
                    ),
                    None => problems.push(format!("[roadmap.defaults] is not a table: {value}")),
                },
                other => problems.push(format!(
                    "unknown key roadmap.{other}: [roadmap] holds auto_place, task_gate and defaults"
                )),
            }
        }
        problems
    }
}

/// What is wrong with one `[roadmap.defaults]` entry.
fn default_problem(name: &str, value: &toml::Value) -> Option<String> {
    let setting = match Setting::from_name(name) {
        Ok(setting) => setting,
        Err(e) => return Some(format!("roadmap.defaults.{name}: {e}")),
    };
    if setting.in_session_loop() {
        return Some(format!(
            "roadmap.defaults.{name} is not read: write {name} in [session_loop]"
        ));
    }
    match value.as_str() {
        Some(v) => setting
            .check(Some(v))
            .err()
            .map(|e| format!("roadmap.defaults: {e}")),
        None => Some(format!("roadmap.defaults.{name} must be a string: {value}")),
    }
}

/// `value` when it is one of `accepted`, otherwise off.
fn known_mode<'a>(value: Option<&'a str>, accepted: &[&str]) -> &'a str {
    value
        .filter(|mode| accepted.contains(mode))
        .unwrap_or(ONBOARDING_MODE_OFF)
}

/// Pipeline profiles `[session_loop] profile` accepts, cheapest first. This
/// restates `PROFILES` in `plugin-task-loop/workflows/lib/profile.js` — the
/// source of truth, since the workflow's `resolveProfile` is what finally
/// accepts or rejects the value; `tests/integration/storage_config.rs` fails if the two
/// drift apart.
pub const SESSION_LOOP_PROFILES: &[&str] = &["express", "standard", "full", "elite"];

/// `[session_loop]` section (SPEC-ELITE-031). handoff-mcp only stores and
/// validates the value: the session-loop skill reads it through
/// `handoff_get_config` and passes the resolved profile to the
/// session-execute workflow, which never reads config.toml itself.
///
/// The section has to be known here even though `handoff_get_config` serves
/// the raw TOML: every write that re-serializes [`Config`] drops a section
/// `Config` does not model, which would silently undo a persistent
/// `profile = "elite"`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionLoopConfig {
    /// Default pipeline profile (see [`SESSION_LOOP_PROFILES`]). Unset — or
    /// empty, which is what a `null` update writes — means "no configured
    /// profile": the skill chooses one from the session's tasks, and never
    /// chooses `elite` on its own.
    ///
    /// Lenient on parse (a hand-edited bad value must not make the whole
    /// `config.toml` unreadable) and strict in [`Self::validate`], which the
    /// config write path calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// How design decisions are handled: `board` or `ask` (SPEC-RMAP-010).
    /// Held as written, so that a bad value of any type leaves the config
    /// readable; readers take it as `ask`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_mode: Option<toml::Value>,
}

impl SessionLoopConfig {
    pub fn is_empty(&self) -> bool {
        self.profile.is_none() && self.decision_mode.is_none()
    }

    /// Rejects a `decision_mode` that is not one of the two.
    fn validate_decision_mode(&self) -> Result<(), String> {
        let Some(value) = self.decision_mode.as_ref().filter(|v| !is_unset(v)) else {
            return Ok(());
        };
        let checked = match value.as_str() {
            Some(v) => Setting::DecisionMode.check(Some(v)),
            None => Err(format!(
                "invalid decision_mode {value}: expected board, ask"
            )),
        };
        checked.map_err(|e| format!("invalid session_loop.decision_mode: {e}"))
    }

    /// Rejects a `profile` the session-execute workflow would refuse, and an
    /// unknown `decision_mode`.
    ///
    /// Only the canonical lowercase names pass, although `resolveProfile`
    /// itself trims and lowercases: the stored value is what the skill hands
    /// on, so it is kept in one spelling.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_decision_mode()?;
        match self.profile.as_deref() {
            None | Some("") => Ok(()),
            Some(profile) if SESSION_LOOP_PROFILES.contains(&profile) => Ok(()),
            Some(profile) => Err(format!(
                "invalid session_loop.profile '{profile}': expected one of {}",
                SESSION_LOOP_PROFILES.join("/")
            )),
        }
    }
}

/// `[gui]` section (REQ-GUI-CFG-001). handoff-mcp only stores and exposes
/// these values; running a capture is the job of skills (e.g. `gui-vrt`) and
/// project scripts. Method names and `default_capture_method` are free
/// strings (platform-neutral, not an enum).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuiConfig {
    /// Fallback `capture_method` for GUI requirements that declare none. No
    /// default: unset means "no capture method" (the consuming skill decides).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_capture_method: Option<String>,
    /// Capture methods keyed by name (`[gui.capture_methods.<name>]`). A
    /// `BTreeMap` so a rewritten config.toml lists them in a stable order.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub capture_methods: BTreeMap<String, CaptureMethodConfig>,
}

impl GuiConfig {
    pub fn is_empty(&self) -> bool {
        self.default_capture_method.is_none() && self.capture_methods.is_empty()
    }
}

/// `[test]` section. handoff-mcp only stores these values (so a rewritten
/// config.toml keeps them); consuming them is the job of skills and scripts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestConfig {
    /// Named test environments (`[test.environments]`). A `BTreeMap` so a
    /// rewritten config.toml lists them in a stable order.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub environments: BTreeMap<String, String>,
}

impl TestConfig {
    pub fn is_empty(&self) -> bool {
        self.environments.is_empty()
    }
}

/// One `[gui.capture_methods.<name>]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureMethodConfig {
    /// Shell command that performs the capture. Required: an entry with no
    /// command cannot do anything, so a missing one is a config error.
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectConfig {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsConfig {
    /// Deprecated (v0.47.3): no longer prunes anything. Still read so an old
    /// `config.toml` (including the `20` that `handoff_init` used to write)
    /// parses, and `load_context` warns while it is set. `init` never writes
    /// it; `handoff_update_config` can delete it with `null`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_limit: Option<u32>,
    /// Opt-in cap on closed sessions kept on disk. `None` (the default) keeps
    /// every session; `0` is treated the same as `None`. Heads are never
    /// pruned (see `storage::sessions::prune_closed_sessions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_prune_limit: Option<u32>,
    #[serde(default = "default_done_task_limit")]
    pub done_task_limit: u32,
    /// How many tasks beyond the active ones the compact `task_tree` of
    /// `handoff_load_context` adds (previous-session, sibling, unblocked,
    /// branch, milestone and priority tasks together).
    #[serde(default = "default_compact_task_limit")]
    pub compact_task_limit: u32,
    #[serde(default = "default_auto_git_summary")]
    pub auto_git_summary: bool,
    /// Require `estimate_hours` when creating/updating leaf tasks. Default true.
    #[serde(default = "default_require_estimate_hours")]
    pub require_estimate_hours: bool,
    /// Multiplier applied to AI-entered `estimate_hours` at **reporting/aggregation
    /// time only** (metrics, capacity views). NOT used by `handoff_auto_schedule`,
    /// which schedules tasks using raw `estimate_hours` directly. Default 0.2.
    #[serde(default = "default_ai_estimate_multiplier")]
    pub ai_estimate_multiplier: f64,
    /// Hours `handoff_auto_schedule` assumes for a task with no
    /// `estimate_hours`. Unset = 8.0 (one working day). Must be > 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_estimate_hours: Option<f64>,
    /// Whether `handoff_update_task` / `handoff_doc_save` tell the caller to
    /// re-run `handoff_auto_schedule` (`schedule_stale: true`) after a change
    /// that moves the schedule. Set `false` in projects that do not use
    /// auto-scheduling. Default true.
    #[serde(default = "default_schedule_stale_notice")]
    pub schedule_stale_notice: bool,
    /// Whether `handoff_doc_save` warns with `DIAG-D001` when a layer-capable
    /// document is saved without a V-model `layer`. Set `false` for projects
    /// that keep plain documents on purpose. Default true.
    #[serde(default = "default_layer_missing_notice")]
    pub layer_missing_notice: bool,
    #[serde(default)]
    pub context_files: Vec<String>,
    /// Master switch for the memory feature (save/query/cleanup). Default true.
    #[serde(default = "default_memory_enabled")]
    pub memory_enabled: bool,
    /// Jaccard threshold above which `memory_save` treats a save as a
    /// near-duplicate `conflict` for the AI to merge. Default 0.72.
    #[serde(default = "default_memory_dup_threshold")]
    pub memory_dup_threshold: f64,
    /// BM25 relevance floor for `memory_query`; scores below are not returned.
    /// Default 2.0.
    #[serde(default = "default_memory_query_min_score")]
    pub memory_query_min_score: f64,
    /// Relative threshold (0.0–1.0) for `memory_query`: after the absolute
    /// `min_score` floor, a candidate is dropped unless its score is at least
    /// `top_score × relative_threshold`. Prevents low-relevance "tail" matches
    /// from riding a strong top hit. 0.0 disables (keep everything above
    /// `min_score`). Default 0.3.
    #[serde(default = "default_memory_query_relative_threshold")]
    pub memory_query_relative_threshold: f64,
    /// Maximum number of memories `memory_query` returns per call. Default 5.
    #[serde(default = "default_memory_query_limit")]
    pub memory_query_limit: u32,
    /// Days since a memory's `updated_at` after which `memory_cleanup` lists it
    /// as a review candidate (`stale`). A display aid only: nothing is deleted.
    /// Default 60.
    #[serde(default = "default_memory_stale_days")]
    pub memory_stale_days: i64,
    /// Age (days) past which `memory_cleanup` garbage-collects a per-session
    /// `injected/` sidecar. Default 14; `0` = never delete injection records.
    #[serde(default = "default_memory_injected_gc_days")]
    pub memory_injected_gc_days: i64,
    /// Timer provider mode: "auto" (authority-based), "vscode" (always delegate),
    /// "mcp" (always internal), "off" (disabled). Default "auto".
    #[serde(default = "default_timer_provider")]
    pub timer_provider: String,
    /// Heartbeat staleness threshold in seconds for authority.json. Default 30.
    #[serde(default = "default_timer_authority_ttl_secs")]
    pub timer_authority_ttl_secs: u64,
    /// Idle timeout in minutes for MCP fallback timer. Default 10.
    #[serde(default = "default_timer_idle_timeout_minutes")]
    pub timer_idle_timeout_minutes: u64,
    /// Allow multiple active sessions simultaneously. Default false (single-active).
    #[serde(default)]
    pub multi_session: bool,
    #[serde(default)]
    pub custom_fields: HashMap<String, toml::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardConfig {
    #[serde(default = "default_scan_dirs")]
    pub scan_dirs: Vec<String>,
    #[serde(default)]
    pub exclude_patterns: Vec<String>,
    /// Maximum directory depth for recursive scanning. Default 5 (mirrors VSCode side).
    #[serde(default = "default_max_depth")]
    pub max_depth: usize,
}

/// Project-wide working calendar. Mirrors VSCode `CalendarConfig`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CalendarConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_hours_per_day: Option<f64>,
    /// Weekday numbers (0=Sun..6=Sat) that are non-working.
    /// Accepts integers or weekday names ("sun", "sat", etc.) in TOML.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_weekdays"
    )]
    pub closed_weekdays: Vec<u32>,
    /// Specific YYYY-MM-DD dates that are non-working (override weekdays).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed_dates: Vec<String>,
    /// Specific YYYY-MM-DD dates that are working even if normally closed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_dates: Vec<String>,
    /// Per-weekday / per-date working-hour overrides. Key = weekday name or YYYY-MM-DD.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub day_hours: HashMap<String, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overwork_limit_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_utilization: Option<f64>,
    /// Start of the working day (hour, 0-23). Display only; unset = 8.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_start_hour: Option<u32>,
    /// End of the working day (hour, 1-24, after `work_start_hour`). Display only; unset = 20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_end_hour: Option<u32>,
    /// Maximum tasks scheduled concurrently per assignee (>= 1). Unset = 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel_tasks: Option<u32>,
}

impl CalendarConfig {
    pub fn is_empty(&self) -> bool {
        self.work_hours_per_day.is_none()
            && self.closed_weekdays.is_empty()
            && self.closed_dates.is_empty()
            && self.open_dates.is_empty()
            && self.day_hours.is_empty()
            && self.schedule_mode.is_none()
            && self.overwork_limit_percent.is_none()
            && self.max_utilization.is_none()
            && self.work_start_hour.is_none()
            && self.work_end_hour.is_none()
            && self.max_parallel_tasks.is_none()
    }
}

/// A single team member's configuration. Mirrors VSCode `AssigneeConfig`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AssigneeConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_hours_per_day: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_weekdays"
    )]
    pub closed_weekdays: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed_dates: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_dates: Vec<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub day_hours: HashMap<String, f64>,
    /// Per-assignee work start hour (valid 0-23).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_start_hour: Option<u32>,
    /// Per-assignee work end hour (valid 1-24).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_end_hour: Option<u32>,
}

/// A milestone definition. Mirrors VSCode `MilestoneConfig`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MilestoneConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Semantic version string this milestone ships (REQ-MS-CFG-001).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Lifecycle status, one of [`MILESTONE_STATUSES`]. `None` means
    /// [`MILESTONE_DEFAULT_STATUS`] so legacy definitions stay valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Display order; lower first, unordered milestones last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i64>,
    /// Names of milestones this one depends on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
}

/// Valid `[milestones.<name>] status` values, in lifecycle order. The first
/// five form the forward chain
/// `planning -> active -> completed -> frozen -> released`; `cancelled` is
/// reachable from any status.
pub const MILESTONE_STATUSES: [&str; 6] = [
    "planning",
    "active",
    "completed",
    "frozen",
    "released",
    "cancelled",
];

/// Terminal status that has no forward move out of it.
pub const MILESTONE_CANCELLED_STATUS: &str = "cancelled";

/// Status of a milestone that declares none.
pub const MILESTONE_DEFAULT_STATUS: &str = "planning";

/// Status that gates new task assignment with a warning.
pub const MILESTONE_FROZEN_STATUS: &str = "frozen";

/// Status of a milestone that shipped. Moving a milestone to it is what the
/// release guard (`[onboarding] release_guard`) checks.
pub const MILESTONE_RELEASED_STATUS: &str = "released";

impl MilestoneConfig {
    /// The effective lifecycle status (`planning` when unset).
    pub fn effective_status(&self) -> &str {
        self.status.as_deref().unwrap_or(MILESTONE_DEFAULT_STATUS)
    }
}

/// Whether moving a milestone from `from` to `to` is a permitted lifecycle
/// transition without `force`: staying put, moving forward along
/// `planning -> active -> completed -> frozen -> released` (skipping steps is
/// allowed),
/// or cancelling from any status. Leaving `cancelled`, or moving backward, is
/// not. Both arguments must be valid [`MILESTONE_STATUSES`] values.
pub fn is_forward_milestone_transition(from: &str, to: &str) -> bool {
    if from == to || to == MILESTONE_CANCELLED_STATUS {
        return true;
    }
    let rank = |s: &str| MILESTONE_STATUSES.iter().position(|v| *v == s);
    match (rank(from), rank(to)) {
        // `cancelled` has no forward move out of it.
        (Some(_), Some(_)) if from == MILESTONE_CANCELLED_STATUS => false,
        (Some(f), Some(t)) => f < t,
        _ => false,
    }
}

/// Gantt view UI settings. Mirrors VSCode `GanttViewSettings`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GanttViewConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_by_milestone: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_by_assignee: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_workload: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload_view: Option<String>,
}

impl GanttViewConfig {
    pub fn is_empty(&self) -> bool {
        self.sort.is_none()
            && self.zoom.is_none()
            && self.mode.is_none()
            && self.group_by_milestone.is_none()
            && self.group_by_assignee.is_none()
            && self.show_workload.is_none()
            && self.filter_assignee.is_none()
            && self.workload_view.is_none()
    }
}

/// Effort budget. Mirrors VSCode `budgetTotalHours`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EffortBudgetConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_hours: Option<f64>,
}

impl EffortBudgetConfig {
    pub fn is_empty(&self) -> bool {
        self.total_hours.is_none()
    }
}

/// Multi-worktree `.handoff/` sharing settings. Mirrors spec §3.1.3.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeConfig {
    /// Explicit override for where the shared `.handoff/` lives, taking
    /// precedence over auto-detection via the primary worktree. Supports a
    /// leading `~/` (expanded via [`crate::storage::expand_tilde`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_root: Option<String>,
    /// Whether `resolve_handoff_dir` should automatically create a symlink
    /// from a secondary worktree back to the shared `.handoff/`. Default
    /// `true`.
    #[serde(default = "default_auto_link")]
    pub auto_link: bool,
    /// The retired multi-worktree settings of the session loop. Still parsed,
    /// so that an old config is no error; nothing reads them, and values that
    /// differ from the defaults are reported (see
    /// [`Config::retired_settings_warning`]).
    #[serde(default, skip_serializing_if = "WorktreeSessionLoopConfig::is_default")]
    pub session_loop: WorktreeSessionLoopConfig,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            handoff_root: None,
            auto_link: default_auto_link(),
            session_loop: WorktreeSessionLoopConfig::default(),
        }
    }
}

fn default_auto_link() -> bool {
    true
}

/// The retired `[worktree.session_loop]` section: worktrees are now the ones the
/// agent runtime makes itself, and how a plan runs its tracks is the roadmap
/// setting `track_mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeSessionLoopConfig {
    /// Whether the manager should automatically assign tasks to worktrees.
    /// Default `false` (backward compatible with single-WT flow).
    #[serde(default)]
    pub auto_assign: bool,
    /// Default merge strategy used when consolidating WT branches:
    /// `"rebase-merge"` | `"merge-commit"` | `"squash-merge"`. Default
    /// `"merge-commit"`.
    #[serde(default = "default_merge_strategy")]
    pub merge_strategy: String,
    /// Maximum number of concurrently active worktrees. Default `4`.
    #[serde(default = "default_max_concurrent_wts")]
    pub max_concurrent_wts: u32,
    /// Whether to automatically remove a worktree after its branch is
    /// merged, without prompting the user. Default `false`.
    #[serde(default)]
    pub auto_cleanup: bool,
}

impl Default for WorktreeSessionLoopConfig {
    fn default() -> Self {
        Self {
            auto_assign: false,
            merge_strategy: default_merge_strategy(),
            max_concurrent_wts: default_max_concurrent_wts(),
            auto_cleanup: false,
        }
    }
}

impl WorktreeSessionLoopConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The keys a project set to something else than the default. Earlier
    /// versions of `init` wrote the defaults into every config.toml, so a key
    /// at its default says nothing about what the project wants.
    fn changed_keys(&self) -> Vec<&'static str> {
        let default = Self::default();
        [
            ("auto_assign", self.auto_assign != default.auto_assign),
            (
                "merge_strategy",
                self.merge_strategy != default.merge_strategy,
            ),
            (
                "max_concurrent_wts",
                self.max_concurrent_wts != default.max_concurrent_wts,
            ),
            ("auto_cleanup", self.auto_cleanup != default.auto_cleanup),
        ]
        .into_iter()
        .filter_map(|(key, changed)| changed.then_some(key))
        .collect()
    }
}

fn default_merge_strategy() -> String {
    "merge-commit".to_string()
}

fn default_max_concurrent_wts() -> u32 {
    4
}

/// `[trace]` config (wiki/220-vmodel-integration-design.md §2.1, M1
/// t360.4): the "used layers"/"extra ID prefixes" settings the built-in
/// 6-layer table (`storage::docs::layer::BUILTIN_LAYERS`) reads. Layer
/// *parsing* is t360.5's concern — this struct only stores the config
/// value, so it's independently testable and reviewable.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TraceConfig {
    /// Layer ids considered "in use" (wiki/220 §2.1: "使用中の層"). Empty
    /// (the default, and TOML-omitted) means "not explicitly configured" —
    /// once M2 body parsing lands, an empty value falls back to
    /// auto-detecting which layers have at least one item; t360.4 itself
    /// makes no such determination.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    /// Project-added ID prefixes per layer id (`[trace.id_prefixes]`),
    /// appended to that layer's built-in defaults — never replacing them
    /// (wiki/220 §2.1: "既定に追加される").
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub id_prefixes: HashMap<String, Vec<String>>,
    /// `[[trace.layer]]` project-defined layers (wiki/260-vmodel-m2-design.md
    /// §2.1, M2-01, FR-101 residual) — validated into a
    /// `storage::docs::layer::LayerRegistry` by every consumer, never used
    /// raw.
    #[serde(default, skip_serializing_if = "Vec::is_empty", rename = "layer")]
    pub layer: Vec<super::docs::layer::CustomLayerConfig>,
    /// Project default profile name (`[trace] profile`, wiki/260 §2.1):
    /// one of the 4 built-in profiles (`minimal`/`standard`/`full`/`bugfix`)
    /// or a key in `profiles`. Omitted/empty means "auto" (M1's own
    /// used-layers auto-detection, unchanged — §2.1's priority: `layers` >
    /// `profile` > auto).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// `[trace] done_guard` (wiki/260 §3.4, wiki/430 §3.6): either the bare
    /// mode string (`done_guard = "block"`) or a `[trace.done_guard]` table
    /// that also carries the `check_*` switches. See [`DoneGuardConfig`].
    #[serde(default, skip_serializing_if = "DoneGuardConfig::is_default")]
    pub done_guard: DoneGuardConfig,
    /// `[trace] orphan_guard` (REQ-TRC-002): what a `review`/`done`
    /// transition of an orphan task (no requirement link, see
    /// `crate::trace::orphan`) does. One of [`ORPHAN_GUARD_MODES`]; unset
    /// means [`DEFAULT_ORPHAN_GUARD_MODE`]. Stored as written — read it
    /// through [`TraceConfig::orphan_guard_mode`]. Independent of
    /// `done_guard`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphan_guard: Option<String>,
    /// `[trace] suspect_notice` (SPEC-SUS-002): which suspects are reported
    /// unasked. One of [`SUSPECT_NOTICE_MODES`], stored as written; read it
    /// through [`TraceConfig::notices_all_suspects`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspect_notice: Option<String>,
    /// `[trace.profiles.<name>]` project-defined profiles (wiki/260 §2.1).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub profiles: HashMap<String, TraceProfileConfig>,
    /// `[trace.lint]` (wiki/260 §4.3): per-rule severity overrides and
    /// policy (`require`) rules. Evaluation is M2-08's scope — this struct
    /// only stores the setting so every M2 config key lives here (M2-01's
    /// done_criteria).
    #[serde(default, skip_serializing_if = "TraceLintConfig::is_empty")]
    pub lint: TraceLintConfig,
    /// `[trace] auto_layer` (t391.1, REQ-VGAP-007): when `true`, `doc_save`
    /// infers a V-model `layer` from `doc_type` (see [`Self::infer_layer`])
    /// for documents saved without a `layer` argument. Default `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_layer: bool,
    /// `[trace] plan_default_layer` (REQ-PLA-002): the layer `auto_layer`
    /// assigns to `plan` documents. Unset or empty means the built-in
    /// [`DEFAULT_PLAN_LAYER`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_default_layer: Option<String>,
    /// `[trace.requirement_gate]` (SPEC-RQ-010): the quality-gate settings the
    /// requirement-execute workflow reads (via `handoff_get_config`) to decide
    /// when a requirement document passes. This struct only stores and
    /// validates the setting; the gate decision itself lives in the workflow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirement_gate: Option<RequirementGateConfig>,
}

/// Check names `[trace.requirement_gate]`'s `required_checks`/`skip_checks`
/// may reference — the `check_types` the requirement-checker agent runs.
pub const REQUIREMENT_GATE_CHECKS: &[&str] = &["iso29148", "nfr", "completeness"];

/// Severities `[trace.requirement_gate] fail_on` accepts.
pub const REQUIREMENT_GATE_FAIL_ON: &[&str] = &["error", "warning"];

fn default_gate_fail_on() -> String {
    "error".to_string()
}

/// `[trace.requirement_gate]` (SPEC-RQ-010). Fields are lenient on parse
/// (a bad value must not make the whole `config.toml` unreadable) and strict
/// in [`RequirementGateConfig::validate`], which every write path and
/// `trace_lint` call.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequirementGateConfig {
    /// Severity that fails the gate: `"error"` (default) | `"warning"`.
    #[serde(default = "default_gate_fail_on")]
    pub fail_on: String,
    /// Checks that must run (see [`REQUIREMENT_GATE_CHECKS`]).
    #[serde(default)]
    pub required_checks: Vec<String>,
    /// Checks the gate skips (see [`REQUIREMENT_GATE_CHECKS`]).
    #[serde(default)]
    pub skip_checks: Vec<String>,
}

impl Default for RequirementGateConfig {
    fn default() -> Self {
        RequirementGateConfig {
            fail_on: default_gate_fail_on(),
            required_checks: Vec::new(),
            skip_checks: Vec::new(),
        }
    }
}

impl RequirementGateConfig {
    /// Rejects an unknown `fail_on`, an unknown check name, or a check that
    /// is both required and skipped.
    pub fn validate(&self) -> Result<(), String> {
        if !REQUIREMENT_GATE_FAIL_ON.contains(&self.fail_on.as_str()) {
            return Err(format!(
                "[trace.requirement_gate] fail_on {:?} is invalid (expected one of {:?})",
                self.fail_on, REQUIREMENT_GATE_FAIL_ON
            ));
        }
        for (key, checks) in [
            ("required_checks", &self.required_checks),
            ("skip_checks", &self.skip_checks),
        ] {
            if let Some(bad) = checks
                .iter()
                .find(|c| !REQUIREMENT_GATE_CHECKS.contains(&c.as_str()))
            {
                return Err(format!(
                    "[trace.requirement_gate] {key} has unknown check {bad:?} (expected one of {REQUIREMENT_GATE_CHECKS:?})"
                ));
            }
        }
        if let Some(dup) = self
            .required_checks
            .iter()
            .find(|c| self.skip_checks.contains(c))
        {
            return Err(format!(
                "[trace.requirement_gate] check {dup:?} is in both required_checks and skip_checks"
            ));
        }
        Ok(())
    }
}

/// Layer `auto_layer` gives a `plan` document unless
/// `[trace] plan_default_layer` overrides it.
pub const DEFAULT_PLAN_LAYER: &str = "detailed_spec";

/// Accepted `[trace] done_guard` values.
pub const DONE_GUARD_MODES: &[&str] = &["off", "warn", "block"];

/// Accepted `[trace] orphan_guard` values.
pub const ORPHAN_GUARD_MODES: &[&str] = &["off", "warn", "block"];

/// Accepted `[trace] suspect_notice` values, the default first.
pub const SUSPECT_NOTICE_MODES: &[&str] = &["actionable", "all"];

/// `[trace] orphan_guard` when the key is not set.
pub const DEFAULT_ORPHAN_GUARD_MODE: &str = "warn";

/// `[trace] done_guard` (wiki/260 §3.4, wiki/430 §3.6).
///
/// Two accepted TOML shapes:
/// - `done_guard = "warn"` (legacy): the mode alone, every `check_*` on;
/// - `[trace.done_guard]` table: `mode` (default `"warn"`) plus the
///   `check_suspects` / `check_profile_layers` / `check_code_drift` switches
///   (each default `true`).
///
/// `mode` is stored as written; readers fall back to `"warn"` for an
/// unrecognized value (`resolve_done_guard`). Serialization emits the bare
/// string whenever every switch is on, so legacy configs round-trip as-is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoneGuardConfig {
    /// `"warn"` (default) | `"block"` | `"off"`.
    pub mode: String,
    /// Outstanding task/link suspects count as blockers.
    pub check_suspects: bool,
    /// A layer the effective profile requires (`missing_profile_layer`) but
    /// no item provides, for the task's linked items, counts as a blocker.
    pub check_profile_layers: bool,
    /// A changed `impl_refs`/`test_refs` file (`code_drift`) behind one of
    /// the task's linked items counts as a blocker.
    pub check_code_drift: bool,
}

impl Default for DoneGuardConfig {
    fn default() -> Self {
        DoneGuardConfig {
            mode: "warn".to_string(),
            check_suspects: true,
            check_profile_layers: true,
            check_code_drift: true,
        }
    }
}

impl DoneGuardConfig {
    /// A config with only the `mode` set; every `check_*` on.
    pub fn with_mode(mode: impl Into<String>) -> Self {
        DoneGuardConfig {
            mode: mode.into(),
            ..Self::default()
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    fn all_checks_on(&self) -> bool {
        self.check_suspects && self.check_profile_layers && self.check_code_drift
    }
}

fn default_true() -> bool {
    true
}

fn default_done_guard_mode() -> String {
    DoneGuardConfig::default().mode
}

/// The `[trace.done_guard]` table shape. Unknown keys are rejected so a
/// typo'd switch (`check_suspect`) fails loudly instead of silently staying on.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DoneGuardTable {
    #[serde(default = "default_done_guard_mode")]
    mode: String,
    #[serde(default = "default_true")]
    check_suspects: bool,
    #[serde(default = "default_true")]
    check_profile_layers: bool,
    #[serde(default = "default_true")]
    check_code_drift: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum DoneGuardRepr {
    Mode(String),
    Table(DoneGuardTable),
}

impl<'de> Deserialize<'de> for DoneGuardConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match DoneGuardRepr::deserialize(deserializer)? {
            DoneGuardRepr::Mode(mode) => DoneGuardConfig::with_mode(mode),
            DoneGuardRepr::Table(t) => DoneGuardConfig {
                mode: t.mode,
                check_suspects: t.check_suspects,
                check_profile_layers: t.check_profile_layers,
                check_code_drift: t.check_code_drift,
            },
        })
    }
}

impl Serialize for DoneGuardConfig {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.all_checks_on() {
            return serializer.serialize_str(&self.mode);
        }
        DoneGuardTable {
            mode: self.mode.clone(),
            check_suspects: self.check_suspects,
            check_profile_layers: self.check_profile_layers,
            check_code_drift: self.check_code_drift,
        }
        .serialize(serializer)
    }
}

/// One `[trace.profiles.<name>]` entry (wiki/260 §2.1's example: `extends`,
/// `layers`, `implicit_acceptance`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TraceProfileConfig {
    /// A built-in profile (`minimal`/`standard`/`full`/`bugfix`) or another
    /// project profile this one extends. Resolution/cycle-detection is a
    /// consumer concern (§2.1); this struct only stores the raw value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implicit_acceptance: Option<bool>,
    /// NFR-006 (wiki/270-vmodel-m3-design.md §2.7): an additional safety-net
    /// cap on how many items `handoff_trace_scaffold`/`handoff_trace_tasks`
    /// may generate in one `mode="apply"` call under this profile. Generation
    /// itself is still controlled by each tool's own `limit` argument; this
    /// is only a warning when that count also exceeds this configured value.
    /// `None` (default) means no cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_generated_per_call: Option<u32>,
    /// FR-202 (wiki/270-vmodel-m3-design.md §2.1): `<layer id> -> [required
    /// layer id, ...]` — the coverage this profile requires for an item on
    /// that layer whose own `SubItem.needs` is `None` (unset). `None`
    /// (default, and TOML-omitted) means "derive naturally from `layers`"
    /// (`src/storage/trace_profile.rs`'s `natural_default_needs`): a left-side layer
    /// requires verify-coverage from its `pair` layer when that pair is also
    /// in `layers`, and from the next-deeper left-side layer in `layers`
    /// (for vertical/refine coverage) when one exists. A layer with no
    /// entry here is **not gated**: any verifier counts, as before
    /// `default_needs` existed. To exempt a layer from coverage write it with
    /// an empty list (`requirement = []`, the same effect as an item
    /// authoring `- needs:` with an empty value).
    ///
    /// Scope: only the project default profile's (`[trace] profile`, or the
    /// profile it `extends`) `default_needs` is ever consulted. A document's
    /// own `trace_profile` override picks the layers and implicit acceptance
    /// for that document but its `default_needs` is ignored; items under it
    /// fall back to the project default's map, and a per-item `- needs:`
    /// attribute is the way to differ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_needs: Option<BTreeMap<String, Vec<String>>>,
}

/// `[trace.lint]` (wiki/260 §4.3).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TraceLintConfig {
    /// Per-rule severity override (`"error"|"warning"|"info"|"off"`), keyed
    /// by rule id (`[trace.lint.rules]`).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub rules: HashMap<String, String>,
    /// `[[trace.lint.require]]` policy rules (§4.3's `p0-needs-verification`
    /// example).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub require: Vec<TraceLintRequireRule>,
}

impl TraceLintConfig {
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.require.is_empty()
    }
}

/// One `[[trace.lint.require]]` policy rule (§4.3). `id`/`need` are
/// `#[serde(default)]` (empty string) for the same fail-safe reason as
/// `CustomLayerConfig`'s fields (`storage::docs::layer`, M2-01 rework): a
/// `[[trace.lint.require]]` entry missing either must still deserialize, so
/// evaluation (M2-08's scope) can reject it as one invalid rule rather than
/// `toml::from_str` failing the whole `config.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TraceLintRequireRule {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub when: TraceLintRequireWhen,
    /// `verified_by | refined_by | implemented_by_task | passing |
    /// no_suspect | auto_test`.
    #[serde(default)]
    pub need: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
}

/// `[[trace.lint.require]]`'s `when` selector (§4.3: "使えるキー: layer,
/// priority, method, doc, approval"). A field being `None`/empty means "no
/// filter on this key".
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TraceLintRequireWhen {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub priority: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    /// M3-05 (wiki/270-vmodel-m3-design.md §2.3/§4.3, FR-406): `None` means
    /// "no filter on this key"; `Some(values)` matches an item whose
    /// resolved `approval` is any one of `values` (e.g. `["review",
    /// "approved"]`). Backward compat: a single TOML string (the pre-M3-05
    /// `Option<String>` shape, `when.approval = "approved"`) deserializes as
    /// a 1-element `Vec` via [`deserialize_approval_values`].
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_approval_values"
    )]
    pub approval: Option<Vec<String>>,
}

/// Accepts either a single TOML string or an array of strings for
/// `when.approval` (M3-05) — `#[serde(untagged)]` on a helper enum, the
/// standard serde idiom for "one value or many" (same shape as
/// `deserialize_weekdays` above, but via an enum since TOML strings/arrays
/// are both straightforward `Deserialize` targets here, unlike that
/// function's int-or-name per-element parsing).
fn deserialize_approval_values<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Vec<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }

    Ok(
        Option::<OneOrMany>::deserialize(deserializer)?.map(|v| match v {
            OneOrMany::One(s) => vec![s],
            OneOrMany::Many(v) => v,
        }),
    )
}

impl TraceConfig {
    /// The effective `[trace] orphan_guard` mode. Any value other than one
    /// of [`ORPHAN_GUARD_MODES`] (a typo in a hand-edited file, a future
    /// mode) reads as the default — never silently stricter, never silently
    /// disabled, the same fail-safe as `done_guard`.
    pub fn orphan_guard_mode(&self) -> &str {
        match self.orphan_guard.as_deref() {
            Some(mode) if ORPHAN_GUARD_MODES.contains(&mode) => mode,
            _ => DEFAULT_ORPHAN_GUARD_MODE,
        }
    }

    /// Whether suspects that are only for information are reported like those
    /// that call for something. Any `[trace] suspect_notice` but `all` reads
    /// as the default.
    pub fn notices_all_suspects(&self) -> bool {
        self.suspect_notice.as_deref() == Some("all")
    }

    /// What to say about a `[trace] suspect_notice` that is not a known mode.
    pub fn suspect_notice_warning(&self) -> Option<String> {
        let mode = self.suspect_notice.as_deref()?;
        (!SUSPECT_NOTICE_MODES.contains(&mode)).then(|| {
            format!(
                "unknown [trace] suspect_notice {mode:?} is read as \"actionable\" (expected {})",
                SUSPECT_NOTICE_MODES.join("/")
            )
        })
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
            && self.id_prefixes.is_empty()
            && self.layer.is_empty()
            && self.profile.is_none()
            && self.done_guard.is_default()
            && self.orphan_guard.is_none()
            && self.suspect_notice.is_none()
            && self.profiles.is_empty()
            && self.lint.is_empty()
            && !self.auto_layer
            && self.plan_default_layer.is_none()
            && self.requirement_gate.is_none()
    }

    /// `doc_type` -> `layer` inference table for `[trace] auto_layer`.
    /// `None` when `auto_layer` is off or the `doc_type` takes no layer
    /// (`adr`/`guide`/`note`/unknown). `plan` maps to
    /// `[trace] plan_default_layer` (default [`DEFAULT_PLAN_LAYER`]).
    pub fn infer_layer(&self, doc_type: &str) -> Option<String> {
        if !self.auto_layer {
            return None;
        }
        match doc_type {
            "spec" => Some("requirement".to_string()),
            "design" => Some("detailed_spec".to_string()),
            "plan" => Some(
                self.plan_default_layer
                    .as_deref()
                    .filter(|l| !l.is_empty())
                    .unwrap_or(DEFAULT_PLAN_LAYER)
                    .to_string(),
            ),
            _ => None,
        }
    }
}

fn default_done_task_limit() -> u32 {
    10
}

fn default_compact_task_limit() -> u32 {
    40
}

fn default_auto_git_summary() -> bool {
    true
}

fn default_schedule_stale_notice() -> bool {
    true
}

fn default_layer_missing_notice() -> bool {
    true
}

fn default_require_estimate_hours() -> bool {
    true
}

fn default_ai_estimate_multiplier() -> f64 {
    0.2
}

fn default_memory_enabled() -> bool {
    true
}

fn default_memory_dup_threshold() -> f64 {
    0.72
}

fn default_memory_query_min_score() -> f64 {
    2.0
}

fn default_memory_query_relative_threshold() -> f64 {
    0.3
}

fn default_memory_query_limit() -> u32 {
    5
}

fn default_memory_stale_days() -> i64 {
    60
}

fn default_memory_injected_gc_days() -> i64 {
    14
}

fn default_timer_provider() -> String {
    "auto".to_string()
}

fn default_timer_authority_ttl_secs() -> u64 {
    30
}

fn default_timer_idle_timeout_minutes() -> u64 {
    10
}

fn default_scan_dirs() -> Vec<String> {
    vec!["~/pro/".to_string()]
}

fn default_max_depth() -> usize {
    5
}

impl Default for SettingsConfig {
    fn default() -> Self {
        Self {
            history_limit: None,
            session_prune_limit: None,
            done_task_limit: default_done_task_limit(),
            compact_task_limit: default_compact_task_limit(),
            auto_git_summary: default_auto_git_summary(),
            require_estimate_hours: default_require_estimate_hours(),
            ai_estimate_multiplier: default_ai_estimate_multiplier(),
            default_estimate_hours: None,
            schedule_stale_notice: default_schedule_stale_notice(),
            layer_missing_notice: default_layer_missing_notice(),
            context_files: Vec::new(),
            memory_enabled: default_memory_enabled(),
            memory_dup_threshold: default_memory_dup_threshold(),
            memory_query_min_score: default_memory_query_min_score(),
            memory_query_relative_threshold: default_memory_query_relative_threshold(),
            memory_query_limit: default_memory_query_limit(),
            memory_stale_days: default_memory_stale_days(),
            memory_injected_gc_days: default_memory_injected_gc_days(),
            timer_provider: default_timer_provider(),
            timer_authority_ttl_secs: default_timer_authority_ttl_secs(),
            timer_idle_timeout_minutes: default_timer_idle_timeout_minutes(),
            multi_session: false,
            custom_fields: HashMap::new(),
        }
    }
}

impl Default for DashboardConfig {
    fn default() -> Self {
        Self {
            scan_dirs: default_scan_dirs(),
            exclude_patterns: Vec::new(),
            max_depth: default_max_depth(),
        }
    }
}

impl Config {
    pub fn new(name: &str, description: &str) -> Self {
        let settings = SettingsConfig {
            multi_session: true,
            ..SettingsConfig::default()
        };
        Self {
            project: ProjectConfig {
                name: name.to_string(),
                description: if description.is_empty() {
                    None
                } else {
                    Some(description.to_string())
                },
            },
            settings,
            dashboard: DashboardConfig::default(),
            started_at: None,
            schedule_mode: None,
            labels: Vec::new(),
            calendar: CalendarConfig::default(),
            assignees: HashMap::new(),
            milestones: HashMap::new(),
            gantt_view: GanttViewConfig::default(),
            effort_budget: EffortBudgetConfig::default(),
            worktree: WorktreeConfig::default(),
            trace: TraceConfig::default(),
            gui: GuiConfig::default(),
            test: TestConfig::default(),
            session_loop: SessionLoopConfig::default(),
            commands: CommandsConfig::default(),
            onboarding: OnboardingConfig::default(),
            release: ReleaseConfig::default(),
            roadmap: RoadmapConfig::default(),
        }
    }
}

impl Config {
    /// Roadmap-related values a reader ignores or takes as their safe side
    /// (`[roadmap]` and `[session_loop]`).
    pub fn roadmap_problems(&self) -> Vec<String> {
        let mut problems = self.roadmap.problems();
        problems.extend(self.session_loop.validate().err());
        problems
    }

    /// What to say about settings that are written but no longer used.
    pub fn retired_settings_warning(&self) -> Option<String> {
        let keys = self.worktree.session_loop.changed_keys();
        (!keys.is_empty()).then(|| {
            format!(
                "config.toml [worktree.session_loop] ({}) is no longer used: parallel work runs \
                 in the agent runtime's own worktrees, and the roadmap setting track_mode says \
                 how the tracks of a plan run (handoff_roadmap action=configure, or \
                 [roadmap.defaults] track_mode). Remove the section; [worktree] handoff_root and \
                 auto_link still apply.",
                keys.join(", ")
            )
        })
    }
}

pub fn read_config(path: &Path) -> Result<Config> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read config: {}", path.display()))?;
    let config: Config = toml::from_str(&content)
        .with_context(|| format!("Failed to parse config: {}", path.display()))?;
    Ok(config)
}

/// Why a `config.toml` that exists could not be used: the message
/// [`read_config_lenient`] hands back so callers can surface it in a
/// response's `warnings[]`.
///
/// The message is kept on a single line: several callers fold warnings through
/// line-oriented channels (e.g. a task-creation message split on `\n`), where
/// toml's multi-line parse diagnostics would shatter into fragments.
fn config_load_warning(error: &anyhow::Error) -> String {
    let detail = format!("{error:#}")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "config.toml could not be loaded ({detail}); defaults are used instead \
         (`[trace]` layers, profile, id_prefixes, auto_layer and assignee settings are ignored)."
    )
}

/// Reads `<handoff_dir>/config.toml`, falling back to defaults without ever
/// failing: a **missing** file is "nothing configured yet" (`None`, no
/// warning), while a file that **exists but cannot be read or parsed** also
/// yields `None` but is reported through the returned warning, so a broken
/// hand-edit never silently turns trace settings off. Use this instead of
/// `read_config(..).unwrap_or_default()`-style calls on paths that must keep
/// working (read/sync paths); paths that must reject a broken config outright
/// (`trace_lint`) keep using `read_config` directly.
pub fn read_config_lenient(handoff_dir: &Path) -> (Option<Config>, Option<String>) {
    let path = handoff_dir.join("config.toml");
    match read_config(&path) {
        Ok(config) => (Some(config), None),
        Err(_) if !path.exists() => (None, None),
        Err(e) => (None, Some(config_load_warning(&e))),
    }
}

/// `[settings] schedule_stale_notice` (default and fallback `true`: a missing
/// or unreadable config keeps the advisory on, which is today's behaviour).
pub fn schedule_stale_notice_enabled(handoff_dir: &Path) -> bool {
    read_config_lenient(handoff_dir)
        .0
        .is_none_or(|c| c.settings.schedule_stale_notice)
}

/// `[settings] layer_missing_notice` (default and fallback `true`, as above).
pub fn layer_missing_notice_enabled(handoff_dir: &Path) -> bool {
    read_config_lenient(handoff_dir)
        .0
        .is_none_or(|c| c.settings.layer_missing_notice)
}

/// [`read_config_lenient`] narrowed to the `[trace]` table.
pub fn read_trace_config_lenient(handoff_dir: &Path) -> (TraceConfig, Option<String>) {
    let (config, warning) = read_config_lenient(handoff_dir);
    (config.map(|c| c.trace).unwrap_or_default(), warning)
}

/// Appends `warning` (if any) to `warnings` unless an identical entry is
/// already there — a single request typically reads the config from several
/// places, and the user should see the problem once.
pub fn push_config_warning(warnings: &mut Vec<String>, warning: Option<String>) {
    if let Some(w) = warning {
        if !warnings.contains(&w) {
            warnings.push(w);
        }
    }
}

/// Serializes `config` to the TOML text [`write_config`] would write, without
/// touching the disk (lets callers validate a whole batch before any write).
pub fn render_config(config: &Config) -> Result<String> {
    toml::to_string_pretty(config).context("Failed to serialize config")
}

pub fn write_config(path: &Path, config: &Config) -> Result<()> {
    let content = render_config(config)?;
    crate::storage::atomic_write(path, content.as_bytes())
        .with_context(|| format!("Failed to write config: {}", path.display()))?;
    Ok(())
}

/// For code that edits `config.toml` in place (keeping its comments and
/// layout) instead of re-serializing [`Config`]: the table stored at `key` of
/// `parent`, created when there is none (or when
/// `key` holds a plain value, which the dotted key being written replaces).
/// A section written inline (`key = { ... }`, which is how a whole-object
/// update is stored) is kept and extended: replacing it with a fresh table
/// would drop every key it already holds.
pub(crate) fn ensure_table_like<'a>(
    parent: &'a mut dyn toml_edit::TableLike,
    key: &str,
) -> Result<&'a mut dyn toml_edit::TableLike> {
    if !parent.get(key).is_some_and(toml_edit::Item::is_table_like) {
        parent.insert(key, toml_edit::Item::Table(toml_edit::Table::new()));
    }
    parent
        .get_mut(key)
        .and_then(toml_edit::Item::as_table_like_mut)
        .ok_or_else(|| anyhow::anyhow!("{key} is not a table"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_config(toml_str: &str) -> Config {
        toml::from_str(toml_str).unwrap()
    }

    /// REQ-MS-CFG-001 AC1/AC5: the extended milestone fields parse, and a
    /// legacy definition keeps parsing, defaulting to `planning`.
    #[test]
    fn milestone_extended_fields_parse_and_legacy_definition_is_unchanged() {
        let cfg = parse_config(
            r##"
[project]
name = "test"

[milestones.v1]
date = "2026-11-01"
version = "1.0.0"
status = "frozen"
order = 2
depends_on = ["base"]

[milestones.old]
date = "2026-08-01"
color = "#fff"
description = "d"
"##,
        );
        let v1 = &cfg.milestones["v1"];
        assert_eq!(v1.version.as_deref(), Some("1.0.0"));
        assert_eq!(v1.effective_status(), "frozen");
        assert_eq!(v1.order, Some(2));
        assert_eq!(v1.depends_on, vec!["base".to_string()]);

        let old = &cfg.milestones["old"];
        assert_eq!(old.effective_status(), MILESTONE_DEFAULT_STATUS);
        assert!(old.version.is_none() && old.order.is_none() && old.depends_on.is_empty());
        let back = toml::to_string(old).unwrap();
        assert!(
            !back.contains("status") && !back.contains("depends_on"),
            "{back}"
        );
    }

    /// REQ-MS-CFG-001 AC6: forward-only lifecycle, cancelled from anywhere.
    #[test]
    fn milestone_transition_rules() {
        let forward = [
            ("planning", "active"),
            ("active", "frozen"),
            ("active", "completed"),
            ("completed", "frozen"),
            ("completed", "released"),
            ("planning", "completed"),
            ("frozen", "released"),
            ("planning", "released"),
            ("planning", "planning"),
        ];
        for (from, to) in forward {
            assert!(is_forward_milestone_transition(from, to), "{from}->{to}");
        }
        for from in MILESTONE_STATUSES {
            assert!(
                is_forward_milestone_transition(from, "cancelled"),
                "{from}->cancelled"
            );
        }
        let backward = [
            ("active", "planning"),
            ("released", "frozen"),
            ("frozen", "active"),
            ("frozen", "completed"),
            ("completed", "active"),
            ("completed", "planning"),
            ("cancelled", "planning"),
            ("cancelled", "released"),
        ];
        for (from, to) in backward {
            assert!(!is_forward_milestone_transition(from, to), "{from}->{to}");
        }
    }

    /// A `completed` milestone parses, serializes and parses back unchanged.
    #[test]
    fn completed_milestone_status_round_trips() {
        let cfg =
            parse_config("[project]\nname = \"test\"\n[milestones.v1]\nstatus = \"completed\"\n");
        let v1 = &cfg.milestones["v1"];
        assert_eq!(v1.effective_status(), "completed");
        assert!(MILESTONE_STATUSES.contains(&"completed"));

        let toml = toml::to_string(&cfg).expect("serialize");
        assert!(toml.contains("status = \"completed\""), "toml:\n{toml}");
        let back = parse_config(&toml);
        assert_eq!(back.milestones["v1"].effective_status(), "completed");
    }

    #[test]
    fn trace_auto_layer_defaults_false_and_deserializes() {
        let cfg = parse_config("[project]\nname = \"test\"\n");
        assert!(!cfg.trace.auto_layer);
        let cfg = parse_config("[project]\nname = \"test\"\n[trace]\nauto_layer = true\n");
        assert!(cfg.trace.auto_layer);
        assert!(!cfg.trace.is_empty());
    }

    #[test]
    fn trace_auto_layer_infers_layer_from_doc_type() {
        let on = TraceConfig {
            auto_layer: true,
            ..TraceConfig::default()
        };
        assert_eq!(on.infer_layer("spec"), Some("requirement".to_string()));
        assert_eq!(on.infer_layer("design"), Some("detailed_spec".to_string()));
        assert_eq!(on.infer_layer("plan"), Some("detailed_spec".to_string()));
        for doc_type in ["adr", "guide", "note", "unknown"] {
            assert_eq!(on.infer_layer(doc_type), None, "{doc_type}");
        }
        assert_eq!(TraceConfig::default().infer_layer("spec"), None);
        assert_eq!(TraceConfig::default().infer_layer("plan"), None);
    }

    #[test]
    fn trace_plan_default_layer_overrides_plan_inference() {
        let cfg = parse_config(
            "[project]\nname = \"test\"\n[trace]\nauto_layer = true\nplan_default_layer = \"requirement\"\n",
        );
        assert_eq!(cfg.trace.plan_default_layer.as_deref(), Some("requirement"));
        assert!(!cfg.trace.is_empty());
        assert_eq!(
            cfg.trace.infer_layer("plan"),
            Some("requirement".to_string())
        );
        // The override only affects `plan`.
        assert_eq!(
            cfg.trace.infer_layer("design"),
            Some("detailed_spec".to_string())
        );
        // An empty override falls back to the built-in default.
        let cfg = parse_config(
            "[project]\nname = \"test\"\n[trace]\nauto_layer = true\nplan_default_layer = \"\"\n",
        );
        assert_eq!(
            cfg.trace.infer_layer("plan"),
            Some("detailed_spec".to_string())
        );
        // Absent by default.
        let cfg = parse_config("[project]\nname = \"test\"\n");
        assert_eq!(cfg.trace.plan_default_layer, None);
    }

    #[test]
    fn closed_weekdays_string_names() {
        let cfg = parse_config(
            r#"
[project]
name = "test"
[calendar]
closed_weekdays = ["sun", "sat"]
"#,
        );
        assert_eq!(cfg.calendar.closed_weekdays, vec![0, 6]);
    }

    #[test]
    fn closed_weekdays_integer_values() {
        let cfg = parse_config(
            r#"
[project]
name = "test"
[calendar]
closed_weekdays = [0, 6]
"#,
        );
        assert_eq!(cfg.calendar.closed_weekdays, vec![0, 6]);
    }

    #[test]
    fn closed_weekdays_mixed() {
        let cfg = parse_config(
            r#"
[project]
name = "test"
[calendar]
closed_weekdays = ["sun", 6]
"#,
        );
        assert_eq!(cfg.calendar.closed_weekdays, vec![0, 6]);
    }

    #[test]
    fn closed_weekdays_empty() {
        let cfg = parse_config(
            r#"
[project]
name = "test"
"#,
        );
        assert!(cfg.calendar.closed_weekdays.is_empty());
    }

    /// M1 t360.4 (wiki/220-vmodel-integration-design.md §2.1): `[trace]
    /// layers` and `[trace.id_prefixes]` parse into `TraceConfig`.
    #[test]
    fn trace_config_parses_layers_and_id_prefixes() {
        let cfg = parse_config(
            r#"
[project]
name = "test"
[trace]
layers = ["requirement", "basic_spec", "acceptance", "system_test"]
[trace.id_prefixes]
requirement = ["UC"]
"#,
        );
        assert_eq!(
            cfg.trace.layers,
            vec!["requirement", "basic_spec", "acceptance", "system_test"]
        );
        assert_eq!(
            cfg.trace.id_prefixes.get("requirement"),
            Some(&vec!["UC".to_string()])
        );
    }

    /// No `[trace]` section at all must parse cleanly to an empty
    /// `TraceConfig` (NFR-001/002: every pre-M1 `config.toml` still parses).
    #[test]
    fn trace_config_defaults_to_empty_when_section_absent() {
        let cfg = parse_config(
            r#"
[project]
name = "test"
"#,
        );
        assert!(cfg.trace.layers.is_empty());
        assert!(cfg.trace.id_prefixes.is_empty());
    }

    /// NFR-004 (no spurious diff): a `Config` with no `[trace]` settings
    /// must round-trip through `toml::to_string` without gaining a `[trace]`
    /// section — otherwise every existing `config.toml` would show a diff
    /// the first time handoff-mcp re-writes it, even though nothing was
    /// configured.
    #[test]
    fn trace_section_is_absent_from_serialized_config_when_empty() {
        let cfg = Config::new("test", "");
        let toml_str = toml::to_string(&cfg).unwrap();
        assert!(
            !toml_str.contains("[trace]"),
            "empty TraceConfig must not appear in serialized config: {toml_str}"
        );
    }

    /// The inverse of the above: once `layers`/`id_prefixes` are set, they
    /// must round-trip through a full serialize/parse cycle.
    #[test]
    fn trace_section_round_trips_when_set() {
        let mut cfg = Config::new("test", "");
        cfg.trace.layers = vec!["requirement".to_string(), "acceptance".to_string()];
        cfg.trace
            .id_prefixes
            .insert("requirement".to_string(), vec!["UC".to_string()]);
        let toml_str = toml::to_string(&cfg).unwrap();
        let back: Config = toml::from_str(&toml_str).unwrap();
        assert_eq!(back.trace.layers, cfg.trace.layers);
        assert_eq!(back.trace.id_prefixes, cfg.trace.id_prefixes);
    }

    /// REQ-GUI-CFG-001 AC1-AC3: `[gui]` parses, `default_capture_method` is a
    /// free string, and several `[gui.capture_methods.<name>]` tables each
    /// expose their `command`.
    #[test]
    fn gui_section_parses_default_capture_method_and_multiple_capture_methods() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[gui]
default_capture_method = "gui-playwright"

[gui.capture_methods.gui-playwright]
command = "npx playwright test --update-snapshots"
description = "Browser screenshots"

[gui.capture_methods.gui-flutter]
command = "flutter test --update-goldens"
"#,
        );
        assert_eq!(
            cfg.gui.default_capture_method.as_deref(),
            Some("gui-playwright")
        );
        assert_eq!(cfg.gui.capture_methods.len(), 2);
        assert_eq!(
            cfg.gui.capture_methods["gui-playwright"].command,
            "npx playwright test --update-snapshots"
        );
        assert_eq!(
            cfg.gui.capture_methods["gui-playwright"]
                .description
                .as_deref(),
            Some("Browser screenshots")
        );
        assert_eq!(
            cfg.gui.capture_methods["gui-flutter"].command,
            "flutter test --update-goldens"
        );
        assert_eq!(cfg.gui.capture_methods["gui-flutter"].description, None);
    }

    /// REQ-GUI-CFG-001 AC4: a config.toml without `[gui]` still parses (empty
    /// defaults), and an empty `Config` serializes without a `[gui]` section
    /// (no spurious diff on rewrite).
    #[test]
    fn gui_section_is_optional_and_absent_from_serialized_config_when_empty() {
        let cfg = parse_config("[project]\nname = \"test\"\n");
        assert_eq!(cfg.gui.default_capture_method, None);
        assert!(cfg.gui.capture_methods.is_empty());
        let toml_str = toml::to_string(&Config::new("test", "")).unwrap();
        assert!(!toml_str.contains("gui"), "{toml_str}");
    }

    /// `[gui]` round-trips through serialize/parse, and a bare `[gui]` table
    /// (no keys) is valid.
    #[test]
    fn gui_section_round_trips_and_bare_table_is_valid() {
        let mut cfg = Config::new("test", "");
        cfg.gui.default_capture_method = Some("manual".to_string());
        cfg.gui.capture_methods.insert(
            "manual".to_string(),
            CaptureMethodConfig {
                command: "scripts/shot.sh".to_string(),
                description: None,
            },
        );
        let back: Config = toml::from_str(&toml::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back.gui, cfg.gui);

        let bare = parse_config("[project]\nname = \"t\"\n[gui]\n");
        assert!(bare.gui.is_empty());
    }

    /// A capture method without a `command` is a config error, not a silent
    /// empty command.
    #[test]
    fn gui_capture_method_requires_command() {
        let res: std::result::Result<Config, _> = toml::from_str(
            "[project]\nname = \"t\"\n[gui.capture_methods.x]\ndescription = \"d\"\n",
        );
        assert!(res.is_err());
    }

    #[test]
    fn closed_weekdays_full_names() {
        let cfg = parse_config(
            r#"
[project]
name = "test"
[calendar]
closed_weekdays = ["sunday", "saturday"]
"#,
        );
        assert_eq!(cfg.calendar.closed_weekdays, vec![0, 6]);
    }

    #[test]
    fn assignee_closed_weekdays_strings() {
        let cfg = parse_config(
            r#"
[project]
name = "test"
[assignees.alice]
closed_weekdays = ["mon", "fri"]
"#,
        );
        let alice = cfg.assignees.get("alice").unwrap();
        assert_eq!(alice.closed_weekdays, vec![1, 5]);
    }

    #[test]
    fn assignee_work_hours_parse_and_default_to_none() {
        let cfg = parse_config(
            r#"
[project]
name = "test"
[assignees.alice]
work_start_hour = 9
work_end_hour = 18
[assignees.bob]
display_name = "Bob"
"#,
        );
        let alice = cfg.assignees.get("alice").unwrap();
        assert_eq!(alice.work_start_hour, Some(9));
        assert_eq!(alice.work_end_hour, Some(18));
        let bob = cfg.assignees.get("bob").unwrap();
        assert_eq!(bob.work_start_hour, None);
        assert_eq!(bob.work_end_hour, None);
    }

    #[test]
    fn closed_weekdays_invalid_name() {
        let result = toml::from_str::<Config>(
            r#"
[project]
name = "test"
[calendar]
closed_weekdays = ["funday"]
"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn closed_weekdays_out_of_range() {
        let result = toml::from_str::<Config>(
            r#"
[project]
name = "test"
[calendar]
closed_weekdays = [7]
"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn round_trip_preserves_integer_format() {
        let cfg = parse_config(
            r#"
[project]
name = "test"
[calendar]
closed_weekdays = ["sun", "sat"]
"#,
        );
        let serialized = toml::to_string_pretty(&cfg).unwrap();
        let re_parsed = parse_config(&serialized);
        assert_eq!(re_parsed.calendar.closed_weekdays, vec![0, 6]);
    }

    // -- [trace.requirement_gate] (SPEC-RQ-010) --

    #[test]
    fn requirement_gate_absent_by_default_and_trace_stays_empty() {
        let cfg = parse_config("[project]\nname = \"test\"\n");
        assert!(cfg.trace.requirement_gate.is_none());
        assert!(cfg.trace.is_empty());
    }

    #[test]
    fn requirement_gate_parses_all_fields() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[trace.requirement_gate]
fail_on = "warning"
required_checks = ["iso29148", "nfr"]
skip_checks = ["completeness"]
"#,
        );
        let gate = cfg.trace.requirement_gate.as_ref().expect("gate parsed");
        assert_eq!(gate.fail_on, "warning");
        assert_eq!(gate.required_checks, vec!["iso29148", "nfr"]);
        assert_eq!(gate.skip_checks, vec!["completeness"]);
        assert!(gate.validate().is_ok());
        assert!(!cfg.trace.is_empty());
    }

    #[test]
    fn requirement_gate_partial_table_uses_defaults() {
        let cfg = parse_config("[project]\nname = \"t\"\n[trace.requirement_gate]\n");
        let gate = cfg.trace.requirement_gate.unwrap();
        assert_eq!(gate.fail_on, "error");
        assert!(gate.required_checks.is_empty());
        assert!(gate.skip_checks.is_empty());
        assert!(gate.validate().is_ok());
    }

    #[test]
    fn requirement_gate_round_trips_through_toml() {
        let cfg = parse_config(
            "[project]\nname = \"t\"\n[trace.requirement_gate]\nfail_on = \"warning\"\nrequired_checks = [\"nfr\"]\n",
        );
        let again = parse_config(&toml::to_string_pretty(&cfg).unwrap());
        assert_eq!(again.trace.requirement_gate, cfg.trace.requirement_gate);
    }

    #[test]
    fn requirement_gate_validate_rejects_bad_values() {
        let bad_fail_on = RequirementGateConfig {
            fail_on: "info".to_string(),
            ..Default::default()
        };
        assert!(bad_fail_on.validate().unwrap_err().contains("fail_on"));

        let unknown_check = RequirementGateConfig {
            required_checks: vec!["bogus".to_string()],
            ..Default::default()
        };
        assert!(unknown_check.validate().unwrap_err().contains("bogus"));

        let unknown_skip = RequirementGateConfig {
            skip_checks: vec!["bogus".to_string()],
            ..Default::default()
        };
        assert!(unknown_skip.validate().unwrap_err().contains("skip_checks"));

        let both = RequirementGateConfig {
            required_checks: vec!["nfr".to_string()],
            skip_checks: vec!["nfr".to_string()],
            ..Default::default()
        };
        assert!(both.validate().unwrap_err().contains("both"));
    }

    // -- [trace] M2 config keys (wiki/260 §2.1/§3.4/§4.3, M2-01) --

    #[test]
    fn trace_config_default_done_guard_is_warn() {
        let cfg = parse_config(
            r#"
[project]
name = "test"
"#,
        );
        assert_eq!(cfg.trace.done_guard.mode, "warn");
        assert!(
            cfg.trace.is_empty(),
            "an all-default [trace] must stay 'empty' (no spurious diff, NFR-004)"
        );
    }

    #[test]
    fn trace_config_parses_custom_layer_declarations() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[[trace.layer]]
id = "ux_spec"
display_name = "UX 仕様"
side = "left"
level = 2
pair = "usability_test"
id_prefixes = ["UX"]

[[trace.layer]]
id = "usability_test"
side = "right"
level = 2
pair = "ux_spec"
"#,
        );
        assert_eq!(cfg.trace.layer.len(), 2);
        assert_eq!(cfg.trace.layer[0].id, "ux_spec");
        assert_eq!(cfg.trace.layer[0].display_name.as_deref(), Some("UX 仕様"));
        assert_eq!(cfg.trace.layer[0].id_prefixes, vec!["UX".to_string()]);
        assert_eq!(cfg.trace.layer[1].display_name, None);
    }

    /// wiki/360 §9.1: the brainstorm origin layer, written exactly as the
    /// spec shows it (`name`, `position`), parses inside a full config, builds
    /// into a valid registry entry, and survives a write/read round trip.
    #[test]
    fn trace_layer_brainstorm_origin_layer_parses_builds_and_round_trips() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[[trace.layer]]
id = "brainstorm"
name = "ブレインストーミング"
side = "left"
position = 0
level = 0
verification = false
id_prefixes = ["BS"]
"#,
        );
        assert_eq!(cfg.trace.layer.len(), 1);
        let l = &cfg.trace.layer[0];
        assert_eq!(l.display_name.as_deref(), Some("ブレインストーミング"));
        assert!(!l.verification);

        let registry = crate::storage::docs::layer::LayerRegistry::build(&cfg.trace.layer);
        assert!(registry.warnings.is_empty(), "{:?}", registry.warnings);
        assert!(registry.get("brainstorm").is_some());

        let rendered = toml::to_string(&cfg).unwrap();
        let reparsed = parse_config(&rendered);
        assert_eq!(reparsed.trace.layer, cfg.trace.layer);
    }

    /// A `[[trace.layer]]` entry missing `id` (e.g. a typo'd or half-written
    /// entry) must still deserialize the *whole* `config.toml` — `id` is
    /// `LayerRegistry::build`'s validation concern (it already warns+skips
    /// empty ids at `layer.rs`'s `build`), not `toml::from_str`'s. Before the
    /// M2-01 rework fix, `id: String` had no `#[serde(default)]` so a missing
    /// `id` failed `toml::from_str` for the entire file, silently discarding
    /// every other `[trace]` setting (id_prefixes, profile, profiles, lint,
    /// done_guard) for the whole project — the same fail-open class already
    /// fixed for `side`/`level`/`pair` in round 2.
    #[test]
    fn trace_layer_entry_missing_id_still_parses_whole_config() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[[trace.layer]]
side = "left"
level = 2
pair = "usability_test"

[trace]
done_guard = "error"
"#,
        );
        assert_eq!(cfg.trace.layer.len(), 1);
        assert_eq!(cfg.trace.layer[0].id, "");
        assert_eq!(cfg.trace.layer[0].side, "left");
        // The rest of [trace] must not be discarded by the malformed entry.
        assert_eq!(cfg.trace.done_guard.mode, "error");
    }

    fn done_guard_of(toml_str: &str) -> DoneGuardConfig {
        parse_config(&format!("[project]\nname = \"t\"\n{toml_str}"))
            .trace
            .done_guard
    }

    /// wiki/430 §3.6: the legacy string form keeps parsing, with every
    /// `check_*` switched on.
    #[test]
    fn done_guard_string_form_enables_all_checks() {
        let g = done_guard_of("[trace]\ndone_guard = \"block\"\n");
        assert_eq!(g, DoneGuardConfig::with_mode("block"));
        assert!(g.check_suspects && g.check_profile_layers && g.check_code_drift);
    }

    #[test]
    fn done_guard_table_form_parses_and_defaults_missing_keys() {
        let g = done_guard_of(
            "[trace.done_guard]\nmode = \"block\"\ncheck_suspects = false\ncheck_code_drift = false\n",
        );
        assert_eq!(g.mode, "block");
        assert!(!g.check_suspects);
        assert!(g.check_profile_layers);
        assert!(!g.check_code_drift);

        // A table without `mode` keeps the default mode.
        let g = done_guard_of("[trace.done_guard]\ncheck_profile_layers = false\n");
        assert_eq!(g.mode, "warn");
        assert!(!g.check_profile_layers && g.check_suspects);
    }

    #[test]
    fn done_guard_table_rejects_unknown_keys() {
        let r: Result<Config, _> =
            toml::from_str("[project]\nname = \"t\"\n[trace.done_guard]\ncheck_suspect = false\n");
        assert!(r.is_err());
    }

    #[test]
    fn done_guard_round_trips_in_both_shapes() {
        for src in [
            "[trace]\ndone_guard = \"block\"\n",
            "[trace.done_guard]\nmode = \"block\"\ncheck_suspects = false\ncheck_profile_layers = true\ncheck_code_drift = true\n",
        ] {
            let cfg = parse_config(&format!("[project]\nname = \"t\"\n{src}"));
            let back = parse_config(&render_config(&cfg).unwrap());
            assert_eq!(back.trace.done_guard, cfg.trace.done_guard, "{src}");
        }
        // All checks on -> the legacy bare string; default -> omitted.
        let cfg = parse_config("[project]\nname = \"t\"\n[trace]\ndone_guard = \"block\"\n");
        assert!(render_config(&cfg)
            .unwrap()
            .contains("done_guard = \"block\""));
        let cfg = parse_config("[project]\nname = \"t\"\n");
        assert!(!render_config(&cfg).unwrap().contains("done_guard"));
    }

    // -- [trace] orphan_guard (REQ-TRC-002, SPEC-TRC-003) --

    fn trace_of(toml_str: &str) -> TraceConfig {
        parse_config(&format!("[project]\nname = \"t\"\n{toml_str}")).trace
    }

    #[test]
    fn orphan_guard_defaults_to_warn_and_keeps_an_empty_trace_empty() {
        let trace = trace_of("");
        assert_eq!(trace.orphan_guard, None);
        assert_eq!(trace.orphan_guard_mode(), "warn");
        assert!(trace.is_empty());
        // A config without the key is rendered without it.
        let cfg = parse_config("[project]\nname = \"t\"\n[trace]\nprofile = \"standard\"\n");
        assert!(!render_config(&cfg).unwrap().contains("orphan_guard"));
    }

    #[test]
    fn orphan_guard_reads_each_mode_and_round_trips() {
        for mode in ORPHAN_GUARD_MODES {
            let src = format!("[trace]\norphan_guard = \"{mode}\"\n");
            let trace = trace_of(&src);
            assert_eq!(trace.orphan_guard_mode(), *mode);
            assert!(!trace.is_empty(), "{mode}: an explicit value is a setting");
            let cfg = parse_config(&format!("[project]\nname = \"t\"\n{src}"));
            let rendered = render_config(&cfg).unwrap();
            assert!(
                rendered.contains(&format!("orphan_guard = \"{mode}\"")),
                "{rendered}"
            );
            assert_eq!(parse_config(&rendered).trace.orphan_guard_mode(), *mode);
        }
        assert_eq!(ORPHAN_GUARD_MODES, &["off", "warn", "block"]);
    }

    /// A hand-edited value the guard does not know reads as `warn`: never
    /// silently stricter, never silently disabled. It is kept as written.
    #[test]
    fn orphan_guard_unknown_value_falls_back_to_warn() {
        let trace = trace_of("[trace]\norphan_guard = \"strict\"\n");
        assert_eq!(trace.orphan_guard.as_deref(), Some("strict"));
        assert_eq!(trace.orphan_guard_mode(), "warn");
    }

    #[test]
    fn orphan_guard_and_done_guard_are_independent() {
        let trace = trace_of("[trace]\ndone_guard = \"block\"\norphan_guard = \"off\"\n");
        assert_eq!(trace.done_guard.mode, "block");
        assert_eq!(trace.orphan_guard_mode(), "off");

        let trace = trace_of("[trace]\ndone_guard = \"off\"\n");
        assert_eq!(trace.orphan_guard_mode(), "warn");
        let trace = trace_of("[trace]\norphan_guard = \"block\"\n");
        assert_eq!(trace.done_guard.mode, "warn");
    }

    #[test]
    fn trace_config_parses_profile_and_profiles() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[trace]
profile = "web"
done_guard = "block"

[trace.profiles.web]
extends = "standard"
layers = ["requirement", "ux_spec", "acceptance", "usability_test"]
implicit_acceptance = false
"#,
        );
        assert_eq!(cfg.trace.profile.as_deref(), Some("web"));
        assert_eq!(cfg.trace.done_guard.mode, "block");
        let web = cfg.trace.profiles.get("web").unwrap();
        assert_eq!(web.extends.as_deref(), Some("standard"));
        assert_eq!(web.layers.len(), 4);
        assert_eq!(web.implicit_acceptance, Some(false));
    }

    /// NFR-006 (wiki/270 §2.7): `max_generated_per_call` round-trips through
    /// TOML (deserialize) and is omitted from re-serialization when unset
    /// (`skip_serializing_if = "Option::is_none"`, same convention as every
    /// other optional field on this struct).
    #[test]
    fn trace_profile_config_parses_max_generated_per_call() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[trace.profiles.test]
max_generated_per_call = 2
"#,
        );
        let test_profile = cfg.trace.profiles.get("test").unwrap();
        assert_eq!(test_profile.max_generated_per_call, Some(2));
    }

    #[test]
    fn trace_profile_config_max_generated_per_call_defaults_to_none() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[trace.profiles.test]
layers = ["requirement"]
"#,
        );
        let test_profile = cfg.trace.profiles.get("test").unwrap();
        assert_eq!(test_profile.max_generated_per_call, None);
    }

    #[test]
    fn trace_profile_config_omits_max_generated_per_call_when_none_on_serialize() {
        let profile = TraceProfileConfig {
            max_generated_per_call: None,
            ..Default::default()
        };
        let toml_str = toml::to_string(&profile).unwrap();
        assert!(
            !toml_str.contains("max_generated_per_call"),
            "expected no max_generated_per_call key, got: {toml_str}"
        );
    }

    #[test]
    fn trace_profile_config_serializes_max_generated_per_call_when_set() {
        let profile = TraceProfileConfig {
            max_generated_per_call: Some(5),
            ..Default::default()
        };
        let toml_str = toml::to_string(&profile).unwrap();
        assert!(toml_str.contains("max_generated_per_call = 5"));
    }

    /// FR-202 (wiki/270 §2.1): `default_needs` round-trips through TOML as a
    /// `<layer id> -> [layer id, ...]` table.
    #[test]
    fn trace_profile_config_parses_default_needs() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[trace.profiles.test]
layers = ["requirement", "acceptance"]

[trace.profiles.test.default_needs]
requirement = ["acceptance"]
"#,
        );
        let test_profile = cfg.trace.profiles.get("test").unwrap();
        assert_eq!(
            test_profile
                .default_needs
                .as_ref()
                .and_then(|m| m.get("requirement")),
            Some(&vec!["acceptance".to_string()])
        );
    }

    #[test]
    fn trace_profile_config_default_needs_defaults_to_none() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[trace.profiles.test]
layers = ["requirement"]
"#,
        );
        let test_profile = cfg.trace.profiles.get("test").unwrap();
        assert_eq!(test_profile.default_needs, None);
    }

    #[test]
    fn trace_profile_config_omits_default_needs_when_none_on_serialize() {
        let profile = TraceProfileConfig {
            default_needs: None,
            ..Default::default()
        };
        let toml_str = toml::to_string(&profile).unwrap();
        assert!(
            !toml_str.contains("default_needs"),
            "expected no default_needs key, got: {toml_str}"
        );
    }

    #[test]
    fn trace_profile_config_serializes_default_needs_when_set() {
        let mut default_needs = BTreeMap::new();
        default_needs.insert("requirement".to_string(), vec!["acceptance".to_string()]);
        let profile = TraceProfileConfig {
            default_needs: Some(default_needs),
            ..Default::default()
        };
        let toml_str = toml::to_string(&profile).unwrap();
        assert!(toml_str.contains("[default_needs]"));
        assert!(toml_str.contains("requirement = [\"acceptance\"]"));
    }

    #[test]
    fn trace_config_parses_lint_rules_and_require() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[trace.lint.rules]
unbaselined = "off"

[[trace.lint.require]]
id = "p0-needs-verification"
need = "verified_by"
severity = "error"

[trace.lint.require.when]
layer = "requirement"
priority = ["P0", "P1"]
"#,
        );
        assert_eq!(
            cfg.trace.lint.rules.get("unbaselined").map(String::as_str),
            Some("off")
        );
        assert_eq!(cfg.trace.lint.require.len(), 1);
        let rule = &cfg.trace.lint.require[0];
        assert_eq!(rule.id, "p0-needs-verification");
        assert_eq!(rule.need, "verified_by");
        assert_eq!(rule.severity.as_deref(), Some("error"));
        assert_eq!(rule.when.layer.as_deref(), Some("requirement"));
        assert_eq!(rule.when.priority, vec!["P0".to_string(), "P1".to_string()]);
    }

    /// M3-05 (wiki/270-vmodel-m3-design.md §2.3/§4.3, FR-406): `when.approval`
    /// accepts a TOML array of approval values (`["review", "approved"]`),
    /// matching either.
    #[test]
    fn trace_lint_require_when_approval_parses_an_array() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[[trace.lint.require]]
id = "needs-approval"
need = "no_suspect"

[trace.lint.require.when]
approval = ["review", "approved"]
"#,
        );
        assert_eq!(
            cfg.trace.lint.require[0].when.approval,
            Some(vec!["review".to_string(), "approved".to_string()])
        );
    }

    /// Backward compat (§2.3): a single string `when.approval = "approved"`
    /// (the pre-M3-05 `Option<String>` shape) is read as a 1-element array.
    #[test]
    fn trace_lint_require_when_approval_parses_a_single_string_for_backward_compat() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[[trace.lint.require]]
id = "needs-approval"
need = "no_suspect"

[trace.lint.require.when]
approval = "approved"
"#,
        );
        assert_eq!(
            cfg.trace.lint.require[0].when.approval,
            Some(vec!["approved".to_string()])
        );
    }

    /// Omitted `when.approval` stays `None` (no filter on the approval axis).
    #[test]
    fn trace_lint_require_when_approval_defaults_to_none_when_omitted() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[[trace.lint.require]]
id = "needs-verification"
need = "verified_by"

[trace.lint.require.when]
layer = "requirement"
"#,
        );
        assert_eq!(cfg.trace.lint.require[0].when.approval, None);
    }

    /// The array form must round-trip through re-serialization unchanged.
    #[test]
    fn trace_lint_require_when_approval_array_round_trips_through_serialize() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[[trace.lint.require]]
id = "needs-approval"
need = "no_suspect"

[trace.lint.require.when]
approval = ["review", "approved"]
"#,
        );
        let serialized = toml::to_string_pretty(&cfg).unwrap();
        let re_parsed = parse_config(&serialized);
        assert_eq!(
            re_parsed.trace.lint.require[0].when.approval,
            Some(vec!["review".to_string(), "approved".to_string()])
        );
    }

    /// A `[[trace.lint.require]]` entry missing `id`/`need` must still parse
    /// (M2-01 rework, same fail-safe rationale as `[[trace.layer]]`'s
    /// missing-field handling) — evaluation of the rule is M2-08's scope,
    /// not this struct's.
    #[test]
    fn trace_lint_require_rule_with_missing_id_and_need_still_parses() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[[trace.lint.require]]
severity = "error"
"#,
        );
        assert_eq!(cfg.trace.lint.require.len(), 1);
        assert_eq!(cfg.trace.lint.require[0].id, "");
        assert_eq!(cfg.trace.lint.require[0].need, "");
    }

    #[test]
    fn trace_config_round_trips_through_serialize() {
        let cfg = parse_config(
            r#"
[project]
name = "test"

[trace]
profile = "web"

[[trace.layer]]
id = "ux_spec"
side = "left"
level = 2
pair = "usability_test"
"#,
        );
        let serialized = toml::to_string_pretty(&cfg).unwrap();
        let re_parsed = parse_config(&serialized);
        assert_eq!(re_parsed.trace.profile.as_deref(), Some("web"));
        assert_eq!(re_parsed.trace.layer.len(), 1);
        assert_eq!(re_parsed.trace.layer[0].id, "ux_spec");
    }

    #[test]
    fn lenient_read_missing_config_is_default_without_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, warning) = read_config_lenient(tmp.path());
        assert!(cfg.is_none());
        assert!(warning.is_none());
    }

    #[test]
    fn lenient_read_unparsable_config_is_default_with_warning() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("config.toml"), "= not toml [").unwrap();
        let (trace, warning) = read_trace_config_lenient(tmp.path());
        assert!(trace.layer.is_empty());
        let warning = warning.expect("broken config must warn");
        assert!(
            warning.contains("config.toml could not be loaded"),
            "{warning}"
        );
    }

    #[test]
    fn lenient_read_valid_config_returns_it_without_warning() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("config.toml"),
            "[project]\nname = \"x\"\n\n[trace]\nprofile = \"web\"\n",
        )
        .unwrap();
        let (trace, warning) = read_trace_config_lenient(tmp.path());
        assert_eq!(trace.profile.as_deref(), Some("web"));
        assert!(warning.is_none());
    }

    #[test]
    fn push_config_warning_dedups_identical_entries() {
        let mut warnings = Vec::new();
        push_config_warning(&mut warnings, Some("w".into()));
        push_config_warning(&mut warnings, Some("w".into()));
        push_config_warning(&mut warnings, None);
        assert_eq!(warnings, vec!["w".to_string()]);
    }

    #[test]
    fn default_estimate_hours_round_trips_through_settings() {
        let cfg =
            parse_config("[project]\nname = \"x\"\n\n[settings]\ndefault_estimate_hours = 2.5\n");
        assert_eq!(cfg.settings.default_estimate_hours, Some(2.5));
        let rendered = render_config(&cfg).unwrap();
        assert!(
            rendered.contains("default_estimate_hours = 2.5"),
            "{rendered}"
        );
        let back = parse_config(&rendered);
        assert_eq!(back.settings.default_estimate_hours, Some(2.5));
    }

    #[test]
    fn default_estimate_hours_unset_is_none_and_not_serialized() {
        let cfg = parse_config("[project]\nname = \"x\"\n");
        assert_eq!(cfg.settings.default_estimate_hours, None);
        let rendered = render_config(&cfg).unwrap();
        assert!(!rendered.contains("default_estimate_hours"), "{rendered}");
    }
    #[test]
    fn calendar_work_hours_and_parallel_round_trip() {
        let cfg = parse_config(
            "[project]\nname = \"x\"\n\n[calendar]\nwork_start_hour = 9\nwork_end_hour = 18\nmax_parallel_tasks = 3\n",
        );
        assert_eq!(cfg.calendar.work_start_hour, Some(9));
        assert_eq!(cfg.calendar.work_end_hour, Some(18));
        assert_eq!(cfg.calendar.max_parallel_tasks, Some(3));
        assert!(!cfg.calendar.is_empty());
        let rendered = render_config(&cfg).unwrap();
        assert!(rendered.contains("work_start_hour = 9"), "{rendered}");
        assert!(rendered.contains("work_end_hour = 18"), "{rendered}");
        assert!(rendered.contains("max_parallel_tasks = 3"), "{rendered}");
        let back = parse_config(&rendered);
        assert_eq!(back.calendar.work_start_hour, Some(9));
        assert_eq!(back.calendar.work_end_hour, Some(18));
        assert_eq!(back.calendar.max_parallel_tasks, Some(3));
    }

    #[test]
    fn calendar_is_empty_considers_each_new_field() {
        for field in ["work_start_hour", "work_end_hour", "max_parallel_tasks"] {
            let cfg = parse_config(&format!(
                "[project]\nname = \"x\"\n\n[calendar]\n{field} = 1\n"
            ));
            assert!(!cfg.calendar.is_empty(), "{field}");
        }
        assert!(CalendarConfig::default().is_empty());
    }

    #[test]
    fn calendar_new_fields_unset_are_not_serialized() {
        let cfg = parse_config("[project]\nname = \"x\"\n\n[calendar]\nwork_hours_per_day = 7\n");
        let rendered = render_config(&cfg).unwrap();
        for field in ["work_start_hour", "work_end_hour", "max_parallel_tasks"] {
            assert!(!rendered.contains(field), "{rendered}");
        }
    }

    /// t424: `[test.environments]` is stored in `Config` and survives a
    /// parse -> render -> re-parse round trip (write_config no longer drops it).
    #[test]
    fn test_config_preserves_test_environments() {
        let cfg = parse_config(
            "[project]\nname = \"test\"\n\n[test.environments]\n\
             ci = \"cargo test\"\nlocal = \"cargo test --features bundled-typst\"\n",
        );
        assert_eq!(cfg.test.environments.len(), 2);
        assert_eq!(cfg.test.environments["ci"], "cargo test");
        let rendered = render_config(&cfg).unwrap();
        assert!(rendered.contains("[test.environments]"), "{rendered}");
        let reparsed = parse_config(&rendered);
        assert_eq!(reparsed.test, cfg.test);
    }

    /// t424: a config.toml with no `[test]` section parses to an empty
    /// `TestConfig` and re-serializes without inventing one.
    #[test]
    fn test_config_without_test_section() {
        let cfg = parse_config("[project]\nname = \"test\"\n");
        assert!(cfg.test.is_empty());
        assert_eq!(cfg.test, TestConfig::default());
        let rendered = render_config(&cfg).unwrap();
        assert!(!rendered.contains("[test"), "{rendered}");
        assert_eq!(parse_config(&rendered).test, cfg.test);
    }

    // --- [commands] (SPEC-ONB-001, SPEC-ONB-093) ---

    #[test]
    fn commands_section_is_optional_and_absent_from_serialized_config_when_empty() {
        let cfg = parse_config("[project]\nname = \"x\"\n");
        assert!(cfg.commands.is_empty());
        assert_eq!(cfg.commands, CommandsConfig::default());
        for key in COMMAND_KEYS {
            assert_eq!(cfg.commands.get(key), None, "{key}");
        }
        let rendered = render_config(&cfg).unwrap();
        assert!(!rendered.contains("commands"), "{rendered}");
        assert!(
            !render_config(&Config::new("x", ""))
                .unwrap()
                .contains("commands"),
            "a freshly initialized config has no [commands]"
        );
    }

    #[test]
    fn commands_section_reads_every_known_key() {
        let body: String = COMMAND_KEYS
            .iter()
            .map(|key| format!("{key} = \"run {key}\"\n"))
            .collect();
        let cfg = parse_config(&format!("[project]\nname = \"x\"\n\n[commands]\n{body}"));
        assert!(!cfg.commands.is_empty());
        for key in COMMAND_KEYS {
            assert_eq!(
                cfg.commands.get(key),
                Some(format!("run {key}").as_str()),
                "{key}"
            );
        }
        assert_eq!(
            COMMAND_KEYS,
            &[
                "install",
                "build",
                "test",
                "lint",
                "format",
                "typecheck",
                "smoke",
                "audit"
            ]
        );
    }

    #[test]
    fn commands_accept_any_string_and_treat_blank_as_undefined() {
        let cfg = parse_config(
            "[project]\nname = \"x\"\n\n[commands]\n\
             test = \"make -C sub test | tee log && echo 'done' # 日本語\"\n\
             build = \"\"\nlint = \"   \"\n",
        );
        assert_eq!(
            cfg.commands.get("test"),
            Some("make -C sub test | tee log && echo 'done' # 日本語")
        );
        assert_eq!(cfg.commands.get("build"), None);
        assert_eq!(cfg.commands.get("lint"), None);
        assert_eq!(cfg.commands.get("no_such_key"), None);
    }

    /// A rewrite of config.toml (any tool that re-serializes `Config`) must not
    /// drop `[commands]`: it is the source of truth for the project's commands.
    #[test]
    fn commands_section_round_trips_including_keys_this_version_does_not_know() {
        let cfg = parse_config(
            "[project]\nname = \"x\"\n\n[commands]\ntest = \"cargo test\"\n\
             smoke = \"./smoke.sh\"\ne2e = \"npm run e2e\"\nretries = 3\n",
        );
        let rendered = render_config(&cfg).unwrap();
        assert!(rendered.contains("[commands]"), "{rendered}");
        let reparsed = parse_config(&rendered);
        assert_eq!(reparsed.commands, cfg.commands);
        assert_eq!(reparsed.commands.get("test"), Some("cargo test"));
        assert_eq!(reparsed.commands.get("smoke"), Some("./smoke.sh"));
        assert!(rendered.contains("e2e = \"npm run e2e\""), "{rendered}");
        assert!(rendered.contains("retries = 3"), "{rendered}");
        assert_eq!(
            reparsed.commands.get("e2e"),
            None,
            "an unknown key is preserved, not treated as a command"
        );
    }

    #[test]
    fn commands_known_key_must_be_a_string() {
        let err = toml::from_str::<Config>("[project]\nname = \"x\"\n\n[commands]\ntest = 1\n");
        assert!(err.is_err());
    }

    // --- [onboarding] (SPEC-ONB-010, SPEC-ONB-091) ---

    #[test]
    fn onboarding_section_absent_means_everything_is_off() {
        let cfg = parse_config("[project]\nname = \"x\"\n");
        let onboarding = &cfg.onboarding;
        assert!(onboarding.is_empty());
        assert_eq!(onboarding, &OnboardingConfig::default());
        assert_eq!(onboarding.preset(), None);
        assert_eq!(onboarding.preflight(), "off");
        assert!(!onboarding.next_step());
        assert!(!onboarding.smoke_check());
        assert_eq!(onboarding.release_guard(), "off");
        assert!(!onboarding.security_min_nfr());

        let rendered = render_config(&cfg).unwrap();
        assert!(!rendered.contains("onboarding"), "{rendered}");
        assert!(
            !render_config(&Config::new("x", ""))
                .unwrap()
                .contains("onboarding"),
            "a freshly initialized config has no [onboarding]"
        );
    }

    #[test]
    fn onboarding_section_reads_every_key() {
        let cfg = parse_config(
            "[project]\nname = \"x\"\n\n[onboarding]\npreset = \"beginner\"\n\
             preflight = \"run\"\nnext_step = true\nsmoke_check = true\n\
             release_guard = \"block\"\nsecurity_min_nfr = true\n",
        );
        let onboarding = &cfg.onboarding;
        assert!(!onboarding.is_empty());
        assert_eq!(onboarding.preset(), Some("beginner"));
        assert_eq!(onboarding.preflight(), "run");
        assert!(onboarding.next_step());
        assert!(onboarding.smoke_check());
        assert_eq!(onboarding.release_guard(), "block");
        assert!(onboarding.security_min_nfr());
        assert!(onboarding.validate().is_ok());
    }

    /// A value written explicitly, even one equal to the default, is kept as
    /// written, and keys this version does not know survive a rewrite.
    #[test]
    fn onboarding_section_round_trips_as_written() {
        let cfg = parse_config(
            "[project]\nname = \"x\"\n\n[onboarding]\npreflight = \"off\"\n\
             next_step = false\nsmoke_timeout_sec = 90\n\
             secret_file_patterns = [\".env\", \"*.pem\"]\n",
        );
        let rendered = render_config(&cfg).unwrap();
        assert!(rendered.contains("[onboarding]"), "{rendered}");
        assert!(rendered.contains("preflight = \"off\""), "{rendered}");
        assert!(rendered.contains("next_step = false"), "{rendered}");
        assert!(rendered.contains("smoke_timeout_sec = 90"), "{rendered}");
        assert!(rendered.contains("secret_file_patterns"), "{rendered}");
        assert!(!rendered.contains("smoke_check"), "{rendered}");
        assert_eq!(parse_config(&rendered).onboarding, cfg.onboarding);
    }

    #[test]
    fn onboarding_validate_names_the_accepted_values() {
        for (toml_line, key, accepted) in [
            (
                "preflight = \"sometimes\"",
                "onboarding.preflight",
                "off/check/run",
            ),
            (
                "release_guard = \"strict\"",
                "onboarding.release_guard",
                "off/warn/block",
            ),
            ("preset = \"expert\"", "onboarding.preset", "beginner"),
        ] {
            let cfg = parse_config(&format!(
                "[project]\nname = \"x\"\n\n[onboarding]\n{toml_line}\n"
            ));
            let err = cfg.onboarding.validate().unwrap_err();
            assert!(err.contains(key), "{toml_line}: {err}");
            assert!(err.contains(accepted), "{toml_line}: {err}");
        }
        for ok in [
            "preflight = \"check\"",
            "release_guard = \"warn\"",
            "preset = \"beginner\"",
            "preset = \"\"",
            "preflight = \"\"",
            "release_guard = \"\"",
        ] {
            let cfg = parse_config(&format!("[project]\nname = \"x\"\n\n[onboarding]\n{ok}\n"));
            assert!(cfg.onboarding.validate().is_ok(), "{ok}");
        }
    }

    /// A hand-edited bad mode must not make config.toml unreadable; the
    /// feature it names simply stays off.
    #[test]
    fn onboarding_unknown_modes_parse_and_read_as_off() {
        let cfg = parse_config(
            "[project]\nname = \"x\"\n\n[onboarding]\npreflight = \"sometimes\"\n\
             release_guard = \"\"\npreset = \"\"\n",
        );
        assert_eq!(cfg.onboarding.preflight(), "off");
        assert_eq!(cfg.onboarding.release_guard(), "off");
        assert_eq!(cfg.onboarding.preset(), None);
    }

    #[test]
    fn onboarding_switches_must_be_booleans() {
        for line in ["next_step = \"yes\"", "smoke_check = 1", "preflight = true"] {
            let parsed = toml::from_str::<Config>(&format!(
                "[project]\nname = \"x\"\n\n[onboarding]\n{line}\n"
            ));
            assert!(parsed.is_err(), "{line}");
        }
    }

    // --- [onboarding] command_timeout_sec (SPEC-ONB-002) ---

    #[test]
    fn command_timeout_defaults_to_ten_minutes() {
        let cfg = parse_config("[project]\nname = \"x\"\n");
        assert_eq!(cfg.onboarding.command_timeout_sec(), 600);
        assert_eq!(DEFAULT_COMMAND_TIMEOUT_SEC, 600);
        assert!(cfg.onboarding.is_empty());
    }

    #[test]
    fn command_timeout_is_read_and_round_trips() {
        let cfg =
            parse_config("[project]\nname = \"x\"\n\n[onboarding]\ncommand_timeout_sec = 45\n");
        assert_eq!(cfg.onboarding.command_timeout_sec(), 45);
        assert!(cfg.onboarding.validate().is_ok());
        let rendered = render_config(&cfg).unwrap();
        assert!(rendered.contains("command_timeout_sec = 45"), "{rendered}");
        assert_eq!(parse_config(&rendered).onboarding, cfg.onboarding);
    }

    /// A timeout of zero would fail every command at once; it is rejected on
    /// write and read as the default when hand-edited.
    #[test]
    fn command_timeout_of_zero_is_invalid_and_reads_as_the_default() {
        let cfg =
            parse_config("[project]\nname = \"x\"\n\n[onboarding]\ncommand_timeout_sec = 0\n");
        assert_eq!(cfg.onboarding.command_timeout_sec(), 600);
        let err = cfg.onboarding.validate().unwrap_err();
        assert!(err.contains("onboarding.command_timeout_sec"), "{err}");

        for bad in ["command_timeout_sec = -5", "command_timeout_sec = \"60\""] {
            let parsed = toml::from_str::<Config>(&format!(
                "[project]\nname = \"x\"\n\n[onboarding]\n{bad}\n"
            ));
            assert!(parsed.is_err(), "{bad}");
        }
    }

    // --- [onboarding] smoke_timeout_sec (SPEC-ONB-030) ---

    /// The key is typed, not one of the unknown keys that are only carried
    /// along, and an unset key leaves the section empty: the default (120
    /// seconds) is applied by its reader, session-loop Step 0c.
    #[test]
    fn smoke_timeout_is_read_and_round_trips() {
        let unset = parse_config("[project]\nname = \"x\"\n");
        assert_eq!(unset.onboarding.smoke_timeout_sec, None);
        assert!(unset.onboarding.is_empty());

        let cfg = parse_config("[project]\nname = \"x\"\n\n[onboarding]\nsmoke_timeout_sec = 45\n");
        assert_eq!(cfg.onboarding.smoke_timeout_sec, Some(45));
        assert!(
            cfg.onboarding.extra.is_empty(),
            "{:?}",
            cfg.onboarding.extra
        );
        assert!(cfg.onboarding.validate().is_ok());
        let rendered = render_config(&cfg).unwrap();
        assert!(rendered.contains("smoke_timeout_sec = 45"), "{rendered}");
        assert_eq!(parse_config(&rendered).onboarding, cfg.onboarding);
    }

    /// The smoke timeout and `command_timeout_sec` are independent keys.
    #[test]
    fn smoke_timeout_is_independent_of_the_command_timeout() {
        let cfg =
            parse_config("[project]\nname = \"x\"\n\n[onboarding]\ncommand_timeout_sec = 45\n");
        assert_eq!(cfg.onboarding.smoke_timeout_sec, None);
        let cfg = parse_config("[project]\nname = \"x\"\n\n[onboarding]\nsmoke_timeout_sec = 7\n");
        assert_eq!(cfg.onboarding.command_timeout_sec(), 600);
    }

    /// A timeout of zero would fail the smoke check at once; it is rejected
    /// on write. A value that is not a whole number of seconds does not parse.
    #[test]
    fn smoke_timeout_must_be_a_positive_number_of_seconds() {
        let cfg = parse_config("[project]\nname = \"x\"\n\n[onboarding]\nsmoke_timeout_sec = 0\n");
        let err = cfg.onboarding.validate().unwrap_err();
        assert!(err.contains("onboarding.smoke_timeout_sec"), "{err}");
        assert!(err.contains(">= 1"), "{err}");

        let one = parse_config("[project]\nname = \"x\"\n\n[onboarding]\nsmoke_timeout_sec = 1\n");
        assert!(one.onboarding.validate().is_ok());

        for bad in ["smoke_timeout_sec = -5", "smoke_timeout_sec = \"60\""] {
            let parsed = toml::from_str::<Config>(&format!(
                "[project]\nname = \"x\"\n\n[onboarding]\n{bad}\n"
            ));
            assert!(parsed.is_err(), "{bad}");
        }
    }

    // --- [onboarding] secret_file_patterns (SPEC-ONB-050) ---

    #[test]
    fn secret_file_patterns_default_to_the_documented_list() {
        let cfg = parse_config("[project]\nname = \"x\"\n");
        assert_eq!(
            cfg.onboarding.secret_file_patterns(),
            [
                ".env",
                ".env.*",
                "*.pem",
                "*.key",
                "id_rsa",
                "id_ed25519",
                "credentials.json",
                "secrets.*"
            ]
        );
        assert_eq!(
            SECRET_FILE_EXCLUSIONS,
            [".env.example", ".env.sample", ".env.template"]
        );
        assert!(cfg.onboarding.is_empty());
    }

    #[test]
    fn secret_file_patterns_are_read_and_round_trip() {
        let cfg = parse_config(
            "[project]\nname = \"x\"\n\n[onboarding]\nsecret_file_patterns = [\"*.tfstate\", \" token.txt \"]\n",
        );
        assert_eq!(
            cfg.onboarding.secret_file_patterns(),
            ["*.tfstate", "token.txt"]
        );
        assert!(cfg.onboarding.validate().is_ok());
        let rendered = render_config(&cfg).unwrap();
        assert_eq!(parse_config(&rendered).onboarding, cfg.onboarding);

        // An explicit empty list is kept as written: it means "no patterns".
        let none =
            parse_config("[project]\nname = \"x\"\n\n[onboarding]\nsecret_file_patterns = []\n");
        assert!(none.onboarding.secret_file_patterns().is_empty());
        assert!(render_config(&none)
            .unwrap()
            .contains("secret_file_patterns = []"));
    }

    #[test]
    fn a_blank_secret_file_pattern_is_invalid() {
        let cfg = parse_config(
            "[project]\nname = \"x\"\n\n[onboarding]\nsecret_file_patterns = [\".env\", \"  \"]\n",
        );
        let err = cfg.onboarding.validate().unwrap_err();
        assert!(err.contains("onboarding.secret_file_patterns"), "{err}");
        // Read leniently: the blank entry matches nothing and is dropped.
        assert_eq!(cfg.onboarding.secret_file_patterns(), [".env"]);

        let parsed = toml::from_str::<Config>(
            "[project]\nname = \"x\"\n\n[onboarding]\nsecret_file_patterns = \".env\"\n",
        );
        assert!(parsed.is_err(), "a string is not a list of patterns");
    }

    // --- [release] manual_checks (SPEC-ONB-040) ---

    #[test]
    fn release_section_absent_means_no_manual_checks() {
        let cfg = parse_config("[project]\nname = \"x\"\n");
        assert!(cfg.release.is_empty());
        assert!(cfg.release.manual_checks().is_empty());
        let rendered = render_config(&cfg).unwrap();
        assert!(!rendered.contains("release"), "{rendered}");
    }

    #[test]
    fn release_manual_checks_are_read_in_order_and_round_trip() {
        let cfg = parse_config(
            "[project]\nname = \"x\"\n\n[release]\nmanual_checks = [\"docs_updated\", \" changelog \", \"docs_updated\", \"\"]\nfuture_key = 1\n",
        );
        assert_eq!(cfg.release.manual_checks(), ["docs_updated", "changelog"]);
        let rendered = render_config(&cfg).unwrap();
        assert!(rendered.contains("[release]"), "{rendered}");
        assert!(
            rendered.contains("future_key = 1"),
            "a key this version does not know survives a rewrite: {rendered}"
        );
        assert_eq!(parse_config(&rendered).release, cfg.release);
    }

    #[test]
    fn release_validate_rejects_blank_and_duplicate_names() {
        for (body, expected) in [
            ("manual_checks = [\"a\", \" \"]", "blank"),
            ("manual_checks = [\"a\", \"a\"]", "more than once"),
        ] {
            let cfg = parse_config(&format!("[project]\nname = \"x\"\n\n[release]\n{body}\n"));
            let err = cfg.release.validate().unwrap_err();
            assert!(err.contains("release.manual_checks"), "{err}");
            assert!(err.contains(expected), "{err}");
        }
        let ok =
            parse_config("[project]\nname = \"x\"\n\n[release]\nmanual_checks = [\"a\", \"b\"]\n");
        assert!(ok.release.validate().is_ok());
    }
}
