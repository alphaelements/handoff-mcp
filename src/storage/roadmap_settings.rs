//! How a plan wants its work done, and where each value comes from
//! (SPEC-RMAP-010). `configure`, `next`, `status` and `load_context` resolve
//! settings here, so they cannot disagree. Pure: callers read the plan
//! document and `config.toml`.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::storage::config::{Config, SESSION_LOOP_PROFILES};

/// Key of the date the user confirmed a value, or the whole plan.
const CONFIRMED_AT: &str = "confirmed_at";
const VALUE: &str = "value";

const PARALLEL: &str = "parallel";
const ASK: &str = "ask";
const BOARD: &str = "board";
const WORKTREE: &str = "worktree";
const PER_SESSION: &str = "per_session";
const PER_PLAN: &str = "per_plan";
/// The most expensive profile: only used when the user asked for it.
pub const ELITE_PROFILE: &str = "elite";

/// Code of the warning about a value that changes nothing.
pub const UNUSED_WARNING: &str = "ROADMAP_SETTING_UNUSED";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Setting {
    FoundBugs,
    FoundImprovements,
    TrackMode,
    IntegrationBranch,
    Approval,
    DecisionMode,
    Profile,
}

/// Every setting, in the order they are listed to users. `setting as usize`
/// indexes it.
pub const SETTINGS: [Setting; 7] = [
    Setting::FoundBugs,
    Setting::FoundImprovements,
    Setting::TrackMode,
    Setting::IntegrationBranch,
    Setting::Approval,
    Setting::DecisionMode,
    Setting::Profile,
];

/// What a setting may hold.
enum Domain {
    OneOf(&'static [&'static str]),
    BranchName,
}

/// A value of each named setting; `None` is the explicit "none".
pub type Assignments = BTreeMap<Setting, Option<String>>;

impl Setting {
    pub fn name(self) -> &'static str {
        match self {
            Self::FoundBugs => "found_bugs",
            Self::FoundImprovements => "found_improvements",
            Self::TrackMode => "track_mode",
            Self::IntegrationBranch => "integration_branch",
            Self::Approval => "approval",
            Self::DecisionMode => "decision_mode",
            Self::Profile => "profile",
        }
    }

    pub fn from_name(name: &str) -> Result<Self, String> {
        SETTINGS
            .into_iter()
            .find(|s| s.name() == name)
            .ok_or_else(|| {
                format!(
                    "unknown setting '{name}': the settings are {}",
                    SETTINGS.map(Self::name).join(", ")
                )
            })
    }

    fn domain(self) -> Domain {
        use Domain::{BranchName, OneOf};
        match self {
            Self::FoundBugs => OneOf(&[PARALLEL, "first", "after", ASK]),
            Self::FoundImprovements => OneOf(&[ASK, PARALLEL, "first", "after"]),
            Self::TrackMode => OneOf(&["alternate", "agents", WORKTREE]),
            Self::IntegrationBranch => BranchName,
            Self::Approval => OneOf(&[PER_SESSION, PER_PLAN]),
            Self::DecisionMode => OneOf(&[BOARD, ASK]),
            Self::Profile => OneOf(SESSION_LOOP_PROFILES),
        }
    }

    /// The built-in value.
    pub fn builtin(self) -> Option<&'static str> {
        match self {
            Self::IntegrationBranch | Self::Profile => None,
            _ => match self.domain() {
                Domain::OneOf(values) => values.first().copied(),
                Domain::BranchName => None,
            },
        }
    }

    /// Whether "none" is a value of its own, which overrides a lower source.
    pub fn nullable(self) -> bool {
        matches!(self, Self::IntegrationBranch | Self::Profile)
    }

    /// Whether `config.toml` holds it in `[session_loop]` rather than in
    /// `[roadmap.defaults]`.
    pub fn in_session_loop(self) -> bool {
        matches!(self, Self::DecisionMode | Self::Profile)
    }

    /// The value taken when a bad one cannot be ignored: leaving it to a
    /// lower source could widen what runs without asking.
    fn safe_value(self) -> Option<&'static str> {
        match self {
            Self::DecisionMode => Some(ASK),
            Self::Approval => Some(PER_SESSION),
            _ => None,
        }
    }

    fn expected(self) -> String {
        let values = match self.domain() {
            Domain::OneOf(values) => values.join(", "),
            Domain::BranchName => {
                "a git branch name without spaces that does not start with '-'".to_string()
            }
        };
        if self.nullable() {
            format!("{values}, or null for none")
        } else {
            values
        }
    }

    /// The JSON Schema of the values a caller may give.
    pub fn schema(self) -> Value {
        let kind = if self.nullable() {
            json!(["string", "null"])
        } else {
            json!("string")
        };
        match self.domain() {
            Domain::OneOf(values) => {
                let none = self.nullable().then_some(Value::Null);
                let allowed: Vec<Value> = values.iter().map(|v| json!(v)).chain(none).collect();
                json!({ "type": kind, "enum": allowed })
            }
            Domain::BranchName => json!({ "type": kind, "description": self.expected() }),
        }
    }

    /// Accepts `value` or says what would be accepted.
    pub fn check(self, value: Option<&str>) -> Result<(), String> {
        let ok = match (value, self.domain()) {
            (None, _) => self.nullable(),
            (Some(v), Domain::OneOf(values)) => values.contains(&v),
            // Skills hand the name to git, where a leading '-' is an option.
            (Some(v), Domain::BranchName) => {
                !v.is_empty()
                    && !v.starts_with('-')
                    && !v.chars().any(|c| c.is_whitespace() || c.is_control())
            }
        };
        if ok {
            return Ok(());
        }
        let shown = value.map_or_else(|| "null".to_string(), |v| format!("'{v}'"));
        Err(format!(
            "invalid {} {shown}: expected {}",
            self.name(),
            self.expected()
        ))
    }

    /// Reads a value written as JSON or YAML.
    fn parse_value(self, value: &Value) -> Result<Option<String>, String> {
        let value = match value {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            other => {
                return Err(format!(
                    "invalid {} {other}: expected {}",
                    self.name(),
                    self.expected()
                ))
            }
        };
        self.check(value.as_deref())?;
        Ok(value)
    }
}

/// Reads `{name: value}` as given by a caller. Every name and value must be
/// known.
pub fn parse_assignments(given: &Map<String, Value>) -> Result<Assignments, String> {
    given
        .iter()
        .map(|(name, value)| {
            let setting = Setting::from_name(name)?;
            Ok((setting, setting.parse_value(value)?))
        })
        .collect()
}

/// Where an effective value comes from, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Overrides,
    Plan,
    Config,
    Default,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Overrides => "overrides",
            Self::Plan => "plan",
            Self::Config => "config",
            Self::Default => "default",
        }
    }
}

struct PlanEntry {
    /// `Err` says what is wrong with a hand-written value.
    value: Result<Option<String>, String>,
    confirmed: bool,
}

/// The `roadmap` key of a plan document's frontmatter.
#[derive(Default)]
pub struct PlanSettings {
    /// When the user answered the questions about the whole plan.
    pub confirmed_at: Option<String>,
    entries: BTreeMap<Setting, PlanEntry>,
    problems: Vec<String>,
    /// The settings cannot be read at all.
    unreadable: bool,
}

fn confirmation(node: &Map<String, Value>) -> Option<String> {
    node.get(CONFIRMED_AT)
        .and_then(Value::as_str)
        .filter(|date| !date.is_empty())
        .map(str::to_string)
}

impl PlanSettings {
    pub fn parse(stored: Option<&Value>) -> Self {
        let mut plan = Self::default();
        let map = match stored {
            None | Some(Value::Null) => return plan,
            Some(Value::Object(map)) => map,
            Some(other) => {
                plan.unreadable = true;
                plan.problems
                    .push(format!("`roadmap` is not a mapping: {other}"));
                return plan;
            }
        };
        plan.confirmed_at = confirmation(map);
        for (name, node) in map {
            if name == CONFIRMED_AT {
                continue;
            }
            let Ok(setting) = Setting::from_name(name) else {
                plan.problems
                    .push(format!("unknown setting '{name}' is ignored"));
                continue;
            };
            let entry = match node.as_object().and_then(|n| Some((n, n.get(VALUE)?))) {
                Some((node, value)) => PlanEntry {
                    value: setting.parse_value(value),
                    confirmed: confirmation(node).is_some(),
                },
                None => PlanEntry {
                    value: Err(format!(
                        "invalid {name} {node}: expected a mapping with a `value` key"
                    )),
                    confirmed: false,
                },
            };
            plan.entries.insert(setting, entry);
        }
        plan
    }
}

/// The values `config.toml` sets.
#[derive(Default)]
pub struct ConfigSettings {
    values: BTreeMap<Setting, Result<Option<String>, String>>,
    /// The file exists and cannot be read.
    unreadable: bool,
}

impl ConfigSettings {
    pub fn unreadable() -> Self {
        Self {
            unreadable: true,
            ..Self::default()
        }
    }

    pub fn of(config: &Config) -> Self {
        let mut values = BTreeMap::new();
        for setting in SETTINGS {
            let raw = match setting {
                Setting::DecisionMode => config.session_loop.decision_mode.as_ref(),
                Setting::Profile => {
                    if let Some(profile) = config
                        .session_loop
                        .profile
                        .as_deref()
                        .filter(|p| !p.is_empty())
                    {
                        let value = setting
                            .check(Some(profile))
                            .map(|()| Some(profile.to_string()));
                        values.insert(setting, value);
                    }
                    continue;
                }
                _ => config.roadmap.default_value(setting.name()),
            };
            // An empty string is what a `null` update writes: not set.
            match raw {
                None => {}
                Some(toml::Value::String(s)) if s.is_empty() => {}
                Some(toml::Value::String(s)) => {
                    let value = setting.check(Some(s)).map(|()| Some(s.clone()));
                    values.insert(setting, value);
                }
                Some(other) => {
                    values.insert(setting, Err(format!("invalid {} {other}", setting.name())));
                }
            }
        }
        Self {
            values,
            unreadable: false,
        }
    }
}

/// The value in force for one setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    pub setting: Setting,
    pub value: Option<String>,
    pub source: Source,
    /// The user confirmed the plan's value.
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// One per setting, in the order of [`SETTINGS`].
    pub values: Vec<Effective>,
    pub warnings: Vec<String>,
}

impl Resolved {
    pub fn get(&self, setting: Setting) -> &Effective {
        &self.values[setting as usize]
    }

    fn is(&self, setting: Setting, value: &str) -> bool {
        self.get(setting).value.as_deref() == Some(value)
    }

    /// One entry of the `settings` list of a response.
    pub fn to_json(&self, doc_id: &str, plan_confirmed_at: Option<&str>) -> Value {
        let mut out = Map::new();
        out.insert("doc_id".to_string(), json!(doc_id));
        if let Some(date) = plan_confirmed_at {
            out.insert(CONFIRMED_AT.to_string(), json!(date));
        }
        for e in &self.values {
            out.insert(
                e.setting.name().to_string(),
                json!({ "value": e.value, "source": e.source.as_str(), "confirmed": e.confirmed }),
            );
        }
        Value::Object(out)
    }
}

/// Why the plan's own value may not be used (SPEC-RMAP-010, the safe side).
fn refusal(
    setting: Setting,
    value: Option<&str>,
    confirmed: bool,
    config: &ConfigSettings,
) -> Option<&'static str> {
    if confirmed {
        return None;
    }
    // A bad `decision_mode` in the config counts as `ask`.
    let config_asks = || match config.values.get(&Setting::DecisionMode) {
        Some(Ok(mode)) => mode.as_deref() == Some(ASK),
        Some(Err(_)) => true,
        None => false,
    };
    match (setting, value) {
        (Setting::Approval, Some(PER_PLAN)) => {
            Some("approval per_plan is not used until the user confirms it")
        }
        (Setting::Profile, Some(ELITE_PROFILE)) => {
            Some("profile elite is not used until the user confirms it")
        }
        (Setting::DecisionMode, Some(BOARD)) if config_asks() => Some(
            "decision_mode board is not used until the user confirms it, because the config says ask",
        ),
        _ => None,
    }
}

/// The value in force for one setting, from the strongest source that may be
/// used.
fn pick(
    setting: Setting,
    plan: &PlanSettings,
    config: &ConfigSettings,
    overrides: &Assignments,
    warnings: &mut Vec<String>,
) -> Effective {
    let effective = |value: Option<&str>, source, confirmed| Effective {
        setting,
        value: value.map(str::to_string),
        source,
        confirmed,
    };
    if plan.unreadable || config.unreadable {
        if let Some(safe) = setting.safe_value() {
            return effective(Some(safe), Source::Default, false);
        }
    }
    if let Some(value) = overrides.get(&setting) {
        if setting == Setting::Approval && value.as_deref() == Some(PER_PLAN) {
            warnings.push(
                "approval per_plan cannot be given for one run: approval is judged by what was \
                 recorded"
                    .to_string(),
            );
        } else {
            return effective(value.as_deref(), Source::Overrides, false);
        }
    }
    if let Some(entry) = plan.entries.get(&setting) {
        match &entry.value {
            Ok(value) => match refusal(setting, value.as_deref(), entry.confirmed, config) {
                Some(reason) => warnings.push(reason.to_string()),
                None => return effective(value.as_deref(), Source::Plan, entry.confirmed),
            },
            Err(problem) => {
                warnings.push(problem.clone());
                if let Some(safe) = setting.safe_value() {
                    return effective(Some(safe), Source::Plan, false);
                }
            }
        }
    }
    match config.values.get(&setting) {
        // Every plan has to be approved by name, so the config cannot do it.
        Some(Ok(Some(value))) if setting == Setting::Approval && value == PER_PLAN => warnings
            .push(
                "approval per_plan in [roadmap.defaults] is not used: confirm it on the plan"
                    .into(),
            ),
        Some(Ok(value)) => return effective(value.as_deref(), Source::Config, false),
        Some(Err(_)) => {
            if let Some(safe) = setting.safe_value() {
                return effective(Some(safe), Source::Config, false);
            }
        }
        None => {}
    }
    effective(setting.builtin(), Source::Default, false)
}

/// Warnings about values that are stored or configured and change nothing.
fn unused(resolved: &Resolved) -> Vec<&'static str> {
    let bugs_track = [Setting::FoundBugs, Setting::FoundImprovements]
        .into_iter()
        .any(|s| resolved.is(s, PARALLEL) || resolved.is(s, ASK));
    let mut unused = Vec::new();
    if !bugs_track && resolved.get(Setting::TrackMode).source != Source::Default {
        unused.push(
            "track_mode has no effect: neither found_bugs nor found_improvements is parallel or \
             ask, so there is no bugs track",
        );
    }
    if resolved.get(Setting::IntegrationBranch).value.is_some()
        && !resolved.is(Setting::TrackMode, WORKTREE)
    {
        unused.push("integration_branch has no effect unless track_mode is worktree");
    }
    unused
}

/// Resolves every setting of the plan called `label`. `overrides` apply to
/// this call only. What is wrong with the config itself is not repeated here
/// (see [`Config::roadmap_problems`]).
pub fn resolve(
    label: &str,
    plan: &PlanSettings,
    config: &ConfigSettings,
    overrides: &Assignments,
) -> Resolved {
    let mut warnings = plan.problems.clone();
    if plan.unreadable || config.unreadable {
        warnings.push(
            "the settings cannot be read, so decision_mode is ask and approval is per_session"
                .to_string(),
        );
    }
    let values = SETTINGS
        .into_iter()
        .map(|setting| pick(setting, plan, config, overrides, &mut warnings))
        .collect();
    let mut resolved = Resolved {
        values,
        warnings: Vec::new(),
    };
    let unused = unused(&resolved);
    resolved.warnings = warnings
        .into_iter()
        .map(|w| format!("plan '{label}': {w}"))
        .chain(
            unused
                .into_iter()
                .map(|w| format!("Warning [{UNUSED_WARNING}]: plan '{label}': {w}")),
        )
        .collect();
    resolved
}

/// One `configure` call.
#[derive(Debug, Default)]
pub struct Change {
    pub set: Assignments,
    pub reset: Vec<Setting>,
    /// The user confirmed the values of `set`.
    pub confirmed: bool,
    /// The user answered the questions about the whole plan.
    pub questionnaire: bool,
}

impl Change {
    fn writes(&self) -> bool {
        !self.set.is_empty() || !self.reset.is_empty() || self.questionnaire
    }
}

/// The stored settings after a [`Change`].
#[derive(Debug)]
pub struct Applied {
    /// `None` when nothing is left to store.
    pub after: Option<Value>,
    /// Keys whose stored entry differs, with the entry before and after
    /// (`null` when there is none).
    pub changes: Vec<(String, Value, Value)>,
}

/// Applies `change` to the stored `roadmap` key, dating what was confirmed
/// with `now`. Keys the change does not name are kept, known or not.
pub fn apply(stored: Option<&Value>, change: &Change, now: &str) -> Result<Applied, String> {
    let before = match stored {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(other) if !change.writes() => {
            return Ok(Applied {
                after: Some(other.clone()),
                changes: Vec::new(),
            })
        }
        // Writing would throw away what a person wrote there.
        Some(other) => {
            return Err(format!(
                "`roadmap` in the frontmatter is not a mapping ({other}): fix or remove it by \
                 hand first"
            ))
        }
    };
    let mut after = before.clone();
    after.retain(|key, _| !change.reset.iter().any(|s| s.name() == key));
    for (setting, value) in &change.set {
        let value = json!(value);
        let old = before.get(setting.name()).and_then(Value::as_object);
        let same_value = old.and_then(|o| o.get(VALUE)) == Some(&value);
        let mut entry = old.cloned().unwrap_or_default();
        entry.insert(VALUE.to_string(), value);
        if change.confirmed {
            entry.insert(CONFIRMED_AT.to_string(), json!(now));
        } else if !same_value {
            entry.retain(|key, _| key != CONFIRMED_AT);
        }
        after.insert(setting.name().to_string(), Value::Object(entry));
    }
    if change.questionnaire {
        after.insert(CONFIRMED_AT.to_string(), json!(now));
    }

    let added = after.keys().filter(|key| !before.contains_key(*key));
    let changes = before
        .keys()
        .chain(added)
        .filter(|key| before.get(*key) != after.get(*key))
        .map(|key| {
            let entry = |map: &Map<String, Value>| map.get(key).cloned().unwrap_or(Value::Null);
            (key.clone(), entry(&before), entry(&after))
        })
        .collect();
    Ok(Applied {
        after: (!after.is_empty()).then_some(Value::Object(after)),
        changes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATE: &str = "2026-12-28T05:00:00Z";

    fn config(text: &str) -> ConfigSettings {
        let config: Config = toml::from_str(&format!("[project]\nname = \"t\"\n{text}")).unwrap();
        ConfigSettings::of(&config)
    }

    fn assignments(value: Value) -> Assignments {
        parse_assignments(value.as_object().unwrap()).unwrap()
    }

    fn stored(value: &str) -> Value {
        json!({ "value": value })
    }

    fn confirmed(value: &str) -> Value {
        json!({ "value": value, "confirmed_at": DATE })
    }

    struct Case {
        name: &'static str,
        plan: Value,
        config: &'static str,
        overrides: Value,
        setting: Setting,
        expect: (Option<&'static str>, Source),
        /// Text a warning must hold; `None` for no warning at all.
        warning: Option<&'static str>,
    }

    fn case(name: &'static str, setting: Setting, expect: (Option<&'static str>, Source)) -> Case {
        Case {
            name,
            plan: json!({}),
            config: "",
            overrides: json!({}),
            setting,
            expect,
            warning: None,
        }
    }

    #[test]
    fn the_first_source_that_may_be_used_wins() {
        use Setting::*;
        use Source::{Config as Cfg, Default as Def, Overrides as Over, Plan};
        let defaults = "[roadmap.defaults]\nfound_bugs = \"first\"\n";
        let cases = vec![
            case("builtin bugs", FoundBugs, (Some("parallel"), Def)),
            case(
                "builtin improvements",
                FoundImprovements,
                (Some("ask"), Def),
            ),
            case("builtin track", TrackMode, (Some("alternate"), Def)),
            case("builtin branch", IntegrationBranch, (None, Def)),
            case("builtin approval", Approval, (Some("per_session"), Def)),
            case("builtin decision", DecisionMode, (Some("board"), Def)),
            case("builtin profile", Profile, (None, Def)),
            Case {
                config: defaults,
                ..case("config over default", FoundBugs, (Some("first"), Cfg))
            },
            Case {
                config: defaults,
                plan: json!({ "found_bugs": stored("after") }),
                ..case("plan over config", FoundBugs, (Some("after"), Plan))
            },
            Case {
                config: defaults,
                plan: json!({ "found_bugs": stored("after") }),
                overrides: json!({ "found_bugs": "ask" }),
                ..case("overrides over plan", FoundBugs, (Some("ask"), Over))
            },
            Case {
                config: "[session_loop]\ndecision_mode = \"ask\"\nprofile = \"express\"\n",
                ..case("session_loop decision", DecisionMode, (Some("ask"), Cfg))
            },
            Case {
                config: "[session_loop]\nprofile = \"express\"\n",
                ..case("session_loop profile", Profile, (Some("express"), Cfg))
            },
            Case {
                config: "[session_loop]\nprofile = \"express\"\n",
                plan: json!({ "profile": { "value": null } }),
                ..case("plan none over config", Profile, (None, Plan))
            },
            Case {
                config: "[roadmap.defaults]\nfound_bugs = \"\"\n",
                ..case("empty string is unset", FoundBugs, (Some("parallel"), Def))
            },
            // Safe side: per_plan needs a confirmation.
            Case {
                plan: json!({ "approval": stored("per_plan") }),
                warning: Some("per_plan"),
                ..case("unconfirmed per_plan", Approval, (Some("per_session"), Def))
            },
            Case {
                plan: json!({ "approval": confirmed("per_plan") }),
                ..case("confirmed per_plan", Approval, (Some("per_plan"), Plan))
            },
            Case {
                config: "[roadmap.defaults]\napproval = \"per_plan\"\n",
                warning: Some("per_plan"),
                ..case("config per_plan", Approval, (Some("per_session"), Def))
            },
            Case {
                overrides: json!({ "approval": "per_plan" }),
                warning: Some("per_plan"),
                ..case("override per_plan", Approval, (Some("per_session"), Def))
            },
            // Safe side: board does not loosen the config's ask unconfirmed.
            Case {
                config: "[session_loop]\ndecision_mode = \"ask\"\n",
                plan: json!({ "decision_mode": stored("board") }),
                warning: Some("board"),
                ..case("unconfirmed board", DecisionMode, (Some("ask"), Cfg))
            },
            Case {
                config: "[session_loop]\ndecision_mode = \"ask\"\n",
                plan: json!({ "decision_mode": confirmed("board") }),
                ..case("confirmed board", DecisionMode, (Some("board"), Plan))
            },
            Case {
                plan: json!({ "decision_mode": stored("board") }),
                ..case("board without ask", DecisionMode, (Some("board"), Plan))
            },
            Case {
                config: "[session_loop]\ndecision_mode = \"ask\"\n",
                overrides: json!({ "decision_mode": "board" }),
                ..case("override board", DecisionMode, (Some("board"), Over))
            },
            // Safe side: elite needs a confirmation in a plan.
            Case {
                config: "[session_loop]\nprofile = \"full\"\n",
                plan: json!({ "profile": stored("elite") }),
                warning: Some("elite"),
                ..case("unconfirmed elite", Profile, (Some("full"), Cfg))
            },
            Case {
                plan: json!({ "profile": confirmed("elite") }),
                ..case("confirmed elite", Profile, (Some("elite"), Plan))
            },
            Case {
                config: "[session_loop]\nprofile = \"elite\"\n",
                ..case("config elite", Profile, (Some("elite"), Cfg))
            },
            Case {
                overrides: json!({ "profile": "elite" }),
                ..case("override elite", Profile, (Some("elite"), Over))
            },
            // Hand-written bad values.
            Case {
                config: defaults,
                plan: json!({ "found_bugs": stored("frist") }),
                warning: Some("frist"),
                ..case("bad plan value is ignored", FoundBugs, (Some("first"), Cfg))
            },
            Case {
                plan: json!({ "found_bugs": "first" }),
                warning: Some("value"),
                ..case(
                    "bad plan shape is ignored",
                    FoundBugs,
                    (Some("parallel"), Def),
                )
            },
            Case {
                plan: json!({ "decision_mode": stored("bord") }),
                warning: Some("bord"),
                ..case("bad decision_mode asks", DecisionMode, (Some("ask"), Plan))
            },
            Case {
                plan: json!({ "approval": confirmed("always") }),
                warning: Some("always"),
                ..case("bad approval", Approval, (Some("per_session"), Plan))
            },
            Case {
                config: "[session_loop]\ndecision_mode = 1\n",
                ..case("bad config decision asks", DecisionMode, (Some("ask"), Cfg))
            },
            Case {
                config: "[session_loop]\ndecision_mode = \"x\"\n",
                plan: json!({ "decision_mode": stored("board") }),
                warning: Some("board"),
                ..case("bad config counts as ask", DecisionMode, (Some("ask"), Cfg))
            },
            Case {
                config: "[roadmap.defaults]\ntrack_mode = \"sideways\"\n",
                ..case("bad config value", TrackMode, (Some("alternate"), Def))
            },
            Case {
                plan: json!({ "found_bug": stored("first") }),
                warning: Some("found_bug'"),
                ..case("unknown plan key", FoundBugs, (Some("parallel"), Def))
            },
        ];
        for c in cases {
            let plan = PlanSettings::parse(Some(&c.plan));
            let resolved = resolve("p", &plan, &config(c.config), &assignments(c.overrides));
            let got = resolved.get(c.setting);
            assert_eq!(got.setting, c.setting, "{}", c.name);
            assert_eq!(
                (got.value.as_deref(), got.source),
                c.expect,
                "{}: {:?}",
                c.name,
                resolved.warnings
            );
            match c.warning {
                Some(text) => assert!(
                    resolved.warnings.iter().any(|w| w.contains(text)),
                    "{}: {:?}",
                    c.name,
                    resolved.warnings
                ),
                None => assert!(
                    resolved.warnings.is_empty(),
                    "{}: {:?}",
                    c.name,
                    resolved.warnings
                ),
            }
        }
    }

    #[test]
    fn only_the_plans_value_can_be_confirmed() {
        let plan = PlanSettings::parse(Some(&json!({ "found_bugs": confirmed("first") })));
        let resolved = resolve("p", &plan, &config(""), &Assignments::new());
        assert!(resolved.get(Setting::FoundBugs).confirmed);
        assert!(!resolved.get(Setting::TrackMode).confirmed);
        let over = assignments(json!({ "found_bugs": "first" }));
        let resolved = resolve("p", &plan, &config(""), &over);
        assert!(!resolved.get(Setting::FoundBugs).confirmed);
    }

    #[test]
    fn what_cannot_be_read_falls_to_the_safe_side() {
        let plan = PlanSettings::parse(Some(&json!({
            "decision_mode": confirmed("board"), "approval": confirmed("per_plan") })));
        let over = assignments(json!({ "decision_mode": "board" }));
        let cases = [
            resolve("p", &plan, &ConfigSettings::unreadable(), &over),
            resolve(
                "p",
                &PlanSettings::parse(Some(&json!("broken"))),
                &config(""),
                &over,
            ),
        ];
        for resolved in cases {
            assert_eq!(
                resolved.get(Setting::DecisionMode).value.as_deref(),
                Some("ask")
            );
            assert_eq!(
                resolved.get(Setting::Approval).value.as_deref(),
                Some("per_session")
            );
            assert!(!resolved.warnings.is_empty());
        }
    }

    #[test]
    fn a_value_without_effect_is_warned_about() {
        let cases = [
            // (plan, settings named by the warnings)
            (json!({}), vec![]),
            (json!({ "track_mode": stored("worktree") }), vec![]),
            (
                json!({ "found_bugs": stored("first"), "found_improvements": stored("after") }),
                vec![],
            ),
            (
                json!({ "found_bugs": stored("first"), "found_improvements": stored("after"),
                        "track_mode": stored("worktree") }),
                vec!["track_mode"],
            ),
            (
                json!({ "found_bugs": stored("first"), "found_improvements": stored("ask"),
                        "track_mode": stored("agents") }),
                vec![],
            ),
            (
                json!({ "integration_branch": stored("dev") }),
                vec!["integration_branch"],
            ),
            (
                json!({ "integration_branch": stored("dev"), "track_mode": stored("worktree") }),
                vec![],
            ),
            (json!({ "integration_branch": { "value": null } }), vec![]),
        ];
        for (plan, named) in cases {
            let resolved = resolve(
                "p",
                &PlanSettings::parse(Some(&plan)),
                &config(""),
                &Assignments::new(),
            );
            assert_eq!(
                resolved.warnings.len(),
                named.len(),
                "{plan}: {:?}",
                resolved.warnings
            );
            for (warning, name) in resolved.warnings.iter().zip(named) {
                assert!(
                    warning.contains(UNUSED_WARNING) && warning.contains(name),
                    "{warning}"
                );
            }
        }
    }

    #[test]
    fn assignments_are_checked_by_name_and_value() {
        for (given, needle) in [
            (json!({ "nope": "x" }), "found_bugs"),
            (json!({ "found_bugs": "x" }), "parallel"),
            (json!({ "approval": null }), "per_session"),
            (json!({ "track_mode": true }), "worktree"),
            (json!({ "integration_branch": "" }), "branch"),
            (json!({ "integration_branch": "a b" }), "branch"),
            (json!({ "integration_branch": "--force" }), "branch"),
        ] {
            let error = parse_assignments(given.as_object().unwrap()).unwrap_err();
            assert!(error.contains(needle), "{given}: {error}");
        }
        let got = assignments(json!({ "profile": null, "integration_branch": "feat/x" }));
        assert_eq!(got[&Setting::Profile], None);
        assert_eq!(got[&Setting::IntegrationBranch].as_deref(), Some("feat/x"));
    }

    fn change(set: Value) -> Change {
        Change {
            set: assignments(set),
            ..Change::default()
        }
    }

    #[test]
    fn a_change_keeps_what_it_does_not_name() {
        let before = json!({
            "confirmed_at": DATE,
            "approval": confirmed("per_plan"),
            "later_setting": { "value": 1 },
            "found_bugs": { "value": "first", "note": "kept" },
        });
        let applied = apply(
            Some(&before),
            &change(json!({ "found_bugs": "after" })),
            "now",
        )
        .unwrap();
        let after = applied.after.unwrap();
        assert_eq!(
            after["found_bugs"],
            json!({ "value": "after", "note": "kept" })
        );
        for key in ["confirmed_at", "approval", "later_setting"] {
            assert_eq!(after[key], before[key], "{key}");
        }
        assert_eq!(applied.changes.len(), 1);
        let (name, was, is) = &applied.changes[0];
        assert_eq!(name, "found_bugs");
        assert_eq!(was, &before["found_bugs"]);
        assert_eq!(is, &after["found_bugs"]);
        let order: Vec<&String> = after.as_object().unwrap().keys().collect();
        assert_eq!(
            order,
            ["confirmed_at", "approval", "later_setting", "found_bugs"]
        );
    }

    #[test]
    fn confirmation_follows_the_value() {
        let before = json!({ "found_bugs": confirmed("first") });
        let after = |change: &Change| apply(Some(&before), change, "now").unwrap().after.unwrap();

        // Unchanged and unconfirmed: the date stays.
        assert_eq!(after(&change(json!({ "found_bugs": "first" }))), before,);
        // Changed and unconfirmed: the date goes.
        assert_eq!(
            after(&change(json!({ "found_bugs": "after" }))),
            json!({ "found_bugs": { "value": "after" } })
        );
        // Confirmed: dated even when unchanged.
        let mut confirm = change(json!({ "found_bugs": "first" }));
        confirm.confirmed = true;
        assert_eq!(
            after(&confirm),
            json!({ "found_bugs": { "value": "first", "confirmed_at": "now" } })
        );
        confirm.questionnaire = true;
        assert_eq!(after(&confirm)["confirmed_at"], "now");
    }

    #[test]
    fn resetting_the_last_value_leaves_nothing_stored() {
        let before = json!({ "found_bugs": stored("first") });
        let reset = Change {
            reset: vec![Setting::FoundBugs, Setting::TrackMode],
            ..Change::default()
        };
        let applied = apply(Some(&before), &reset, "now").unwrap();
        assert_eq!(applied.after, None);
        assert_eq!(applied.changes.len(), 1);
        assert_eq!(applied.changes[0].2, Value::Null);
    }

    #[test]
    fn settings_that_are_not_a_mapping_are_not_overwritten() {
        let broken = json!("by hand");
        let error = apply(
            Some(&broken),
            &change(json!({ "found_bugs": "first" })),
            "now",
        );
        assert!(error.unwrap_err().contains("by hand"));
        let applied = apply(Some(&broken), &Change::default(), "now").unwrap();
        assert_eq!(applied.after, Some(broken));
        assert!(applied.changes.is_empty());
    }
}
