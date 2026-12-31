//! `handoff-mcp verify session`: how long the checks of a session took, from
//! the records of `verify run` (SPEC-VFY-021), and whether the other
//! verification mode is worth a thought (SPEC-VFY-022). A workflow script has
//! no clock, so whoever runs the session says when it starts and ends.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::record::{self, Record, Status};
use super::settings::{self, Mode, Red};

const FILE: &str = "sessions.jsonl";
const DECLINED: &str = "declined.json";
const LOCK: &str = "sessions.lock";
/// How many sessions are kept.
const KEPT: usize = 50;
/// How many sessions a suggestion rests on.
const NEEDED: usize = 3;
/// A session that was not ended counts as running for this long.
const ABANDONED_AFTER: Duration = Duration::hours(24);

/// How much less time than `duration_ms` may lie between the start and the end
/// of a run: the two are not taken at the same moment.
const CLOCK_TOLERANCE: Duration = Duration::seconds(1);

/// The runs of one command in a session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runs {
    pub runs: usize,
    pub duration_ms: u64,
    /// Runs that did not finish: how long they took is not known.
    pub unknown: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub name: String,
    pub worktree: String,
    pub started_at: DateTime<Utc>,
    /// Identifies the commands as they were at the start.
    #[serde(default)]
    pub definitions: String,
    /// `None` until the session was ended.
    #[serde(flatten)]
    pub measured: Option<Measured>,
}

/// What `verify session end` found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measured {
    pub ended_at: DateTime<Utc>,
    pub mode: Mode,
    /// Identifies the commands and the RED policy it ran with.
    pub settings: String,
    /// When the last check ended.
    pub verified_at: Option<DateTime<Utc>>,
    /// From the start to `verified_at`; `None` when it is not known.
    pub elapsed_ms: Option<u64>,
    /// How long at least one check was running.
    pub check_ms: Option<u64>,
    /// Fixes of the verifying agents and work sent back; `None`: not told.
    pub rework: Option<u64>,
    pub commands: BTreeMap<String, Runs>,
    /// Good enough to base a suggestion on; `problems` says why not.
    pub usable: bool,
    pub problems: Vec<String>,
}

/// The other mode, for the user to decide about.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Suggestion {
    pub mode: Mode,
    pub reason: String,
    /// The part of the time from the start to the last check in which a check
    /// was running.
    pub check_share: f64,
    pub sessions: Vec<String>,
    pub elapsed_ms: u64,
    pub check_ms: u64,
}

fn file(handoff: &Path, name: &str) -> PathBuf {
    handoff.join(record::DIR).join(name)
}

fn read(handoff: &Path) -> Result<Vec<Session>> {
    let path = file(handoff, FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    // A line that cannot be read is a session nothing is known about.
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

/// Changes the sessions while nobody else does.
fn change<T>(handoff: &Path, edit: impl FnOnce(&mut Vec<Session>) -> Result<T>) -> Result<T> {
    record::prepare_dir(handoff)?;
    let _lock = record::lock(
        &file(handoff, LOCK),
        crate::storage::wait_lock::patience(record::LOCK_WAIT),
    )?;
    let mut sessions = read(handoff)?;
    let done = edit(&mut sessions)?;
    let mut text = String::new();
    for session in &sessions[sessions.len().saturating_sub(KEPT)..] {
        text.push_str(&serde_json::to_string(session)?);
        text.push('\n');
    }
    crate::storage::atomic_write(file(handoff, FILE), text.as_bytes())?;
    Ok(done)
}

/// Remembers that the session `name` starts now. The first start of a name
/// stays.
pub fn start(project_dir: &Path, name: &str) -> Result<Session> {
    super::baseline::check_name("session", name)?;
    let handoff = crate::storage::find_handoff_dir(project_dir)?;
    let definitions = definitions_id(project_dir)?;
    change(&handoff, |sessions| {
        if let Some(known) = sessions.iter().find(|s| s.name == name) {
            return Ok(known.clone());
        }
        let session = Session {
            name: name.to_string(),
            worktree: project_dir.to_string_lossy().into_owned(),
            started_at: Utc::now(),
            definitions,
            measured: None,
        };
        sessions.push(session.clone());
        Ok(session)
    })
}

/// What only the one who ran the session knows about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    /// The mode that really ran.
    pub mode: Mode,
    /// The RED policy, when it was not that of the configuration.
    pub red: Option<Red>,
    pub rework: Option<u64>,
    /// Why the session says nothing about the choice between the modes.
    pub not_comparable: Option<String>,
}

const OVERLAP: &str = "another session ran at the same time";

/// Measures the session `name` from what was recorded since its start. The
/// first end of a session stays.
pub fn end(project_dir: &Path, name: &str, told: Told) -> Result<Session> {
    let handoff = crate::storage::find_handoff_dir(project_dir)?;
    let known = read(&handoff)?.into_iter().find(|s| s.name == name);
    match known {
        None => anyhow::bail!(
            "no session '{name}' was started: `verify session start --name {name}` comes first"
        ),
        Some(session) if session.measured.is_some() => return Ok(session),
        Some(_) => {}
    }
    let red = match told.red {
        Some(red) => red,
        None => settings::red_for(&handoff, told.mode)?,
    };
    let definitions = definitions_id(project_dir)?;
    let (records, unreadable) = record::read(&handoff)?;
    change(&handoff, |sessions| {
        let at = sessions
            .iter()
            .position(|s| s.name == name)
            .with_context(|| format!("the session '{name}' is gone"))?;
        let ended_at = Utc::now();
        let mut measured = measure(&sessions[at], ended_at, &records, unreadable);
        if sessions[at].definitions != definitions {
            measured
                .problems
                .push("a command was defined anew in between".to_string());
        }
        measured.problems.extend(told.not_comparable);
        let others = overlapping(sessions, at, ended_at);
        if !others.is_empty() {
            measured.problems.push(OVERLAP.to_string());
        }
        // One that ended before may not have known of this one.
        for other in others {
            if let Some(measured) = &mut sessions[other].measured {
                measured.usable = false;
                if !measured.problems.iter().any(|problem| problem == OVERLAP) {
                    measured.problems.push(OVERLAP.to_string());
                }
            }
        }
        measured.usable = measured.problems.is_empty();
        measured.mode = told.mode;
        measured.settings = settings_id(&definitions, red);
        measured.rework = told.rework;
        sessions[at].measured = Some(measured);
        Ok(sessions[at].clone())
    })
}

/// The sessions that ran at some time between the start of `at` and `ended_at`.
fn overlapping(sessions: &[Session], at: usize, ended_at: DateTime<Utc>) -> Vec<usize> {
    let this = &sessions[at];
    let overlaps = |i: usize, other: &Session| {
        let until = match &other.measured {
            Some(measured) => measured.ended_at,
            // Whoever starts anew in a worktree has most likely given up the
            // one before; if not, its own end tells.
            None if other.worktree == this.worktree && i < at => other.started_at,
            None => other.started_at + ABANDONED_AFTER,
        };
        i != at && other.started_at < ended_at && until > this.started_at
    };
    (0..sessions.len())
        .filter(|i| overlaps(*i, &sessions[*i]))
        .collect()
}

fn time(text: &str) -> Option<DateTime<Utc>> {
    Some(DateTime::parse_from_rfc3339(text).ok()?.to_utc())
}

fn millis(duration: Duration) -> u64 {
    duration.num_milliseconds().try_into().unwrap_or(0)
}

/// Sums up the records of `session`. The mode and what else the caller knows
/// is left to it.
fn measure(
    session: &Session,
    ended_at: DateTime<Utc>,
    records: &[Record],
    unreadable: usize,
) -> Measured {
    let mut commands: BTreeMap<String, Runs> = BTreeMap::new();
    let mut spans = Vec::new();
    let (mut unknown, mut elsewhere, mut clock) = (0, 0, 0);
    for record in records {
        let Some(start) = time(&record.started_at) else {
            continue;
        };
        if start < session.started_at || start > ended_at {
            // Records are in the order they were made: one of before the start
            // cannot follow one of the session.
            if !commands.is_empty() && start + CLOCK_TOLERANCE < session.started_at {
                clock += 1;
            }
            continue;
        }
        let runs = commands.entry(record.command.clone()).or_default();
        runs.runs += 1;
        elsewhere += usize::from(record.worktree != session.worktree);
        let end = record.finished_at.as_deref().and_then(time);
        match end.filter(|_| record.status != Status::Running) {
            // `duration_ms` comes from a clock that cannot be set.
            Some(end)
                if end < start || millis(end - start + CLOCK_TOLERANCE) < record.duration_ms =>
            {
                runs.duration_ms += record.duration_ms;
                clock += 1;
            }
            Some(end) => {
                runs.duration_ms += record.duration_ms;
                spans.push((start, end));
            }
            None => {
                runs.unknown += 1;
                unknown += 1;
            }
        }
    }
    let mut problems = Vec::new();
    if unknown > 0 {
        problems.push(format!("{unknown} run(s) did not finish"));
    }
    if clock > 0 {
        problems.push(format!(
            "the clock was set back before the end of {clock} run(s)"
        ));
        spans.clear();
    }
    if elsewhere > 0 {
        problems.push(format!(
            "{elsewhere} run(s) were in another directory or worktree"
        ));
    }
    if spans.is_empty() {
        problems.push("no finished check was recorded".to_string());
    }
    // The oldest records are dropped: those of this session may be among them.
    let oldest = records.first().and_then(|first| time(&first.started_at));
    if records.len() + unreadable >= record::KEPT && oldest.is_none_or(|t| t > session.started_at) {
        problems.push("older records of the session may have been dropped".to_string());
    }
    if unreadable > 0 {
        problems.push(format!("{unreadable} record(s) cannot be read"));
    }
    let verified_at = spans.iter().map(|(_, end)| *end).max();
    Measured {
        ended_at,
        mode: Mode::PerDeveloper,
        settings: String::new(),
        verified_at,
        elapsed_ms: verified_at.map(|end| millis(end - session.started_at)),
        check_ms: verified_at.map(|_| covered(spans)),
        rework: None,
        commands,
        usable: false,
        problems,
    }
}

/// How long at least one of `spans` was going on.
fn covered(mut spans: Vec<(DateTime<Utc>, DateTime<Utc>)>) -> u64 {
    spans.sort();
    let mut total = Duration::zero();
    let mut until: Option<DateTime<Utc>> = None;
    for (start, end) in spans {
        let from = until.map_or(start, |until| until.max(start));
        if end > from {
            total += end - from;
            until = Some(end);
        }
    }
    millis(total)
}

fn definitions_id(project_dir: &Path) -> Result<String> {
    let definitions = settings::definitions(project_dir)?;
    Ok(super::plan::short_hash(&json!(definitions).to_string()))
}

/// Identifies what the measurements depend on besides the mode.
fn settings_id(definitions: &str, red: Red) -> String {
    super::plan::short_hash(&json!({ "red": red, "definitions": definitions }).to_string())
}

/// The newest [`NEEDED`] sessions of `mode`, when all of them can be used:
/// their names, the time with a check running, and the whole time.
fn newest(sessions: &[Session], mode: Mode, settings: &str) -> Option<(Vec<String>, u64, u64)> {
    let mut found = (Vec::new(), 0, 0);
    let measured = sessions
        .iter()
        .rev()
        .filter_map(|session| Some((session, session.measured.as_ref()?)))
        .filter(|(_, m)| m.mode == mode && m.settings == settings)
        .take(NEEDED);
    for (session, measured) in measured {
        if !measured.usable {
            return None;
        }
        found.0.push(session.name.clone());
        found.1 += measured.check_ms?;
        found.2 += measured.elapsed_ms?;
    }
    (found.0.len() == NEEDED && found.2 > 0).then_some(found)
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Declined {
    mode: Mode,
    settings: String,
}

/// The other mode, when checks were running for more than half of the time in
/// the newest sessions. `batched_works`: the project has what `batched` needs.
/// Writes nothing.
pub(super) fn suggest(
    project_dir: &Path,
    mode: Mode,
    red: Red,
    batched_works: bool,
) -> Result<Option<Suggestion>> {
    let other = mode.other();
    if other == Mode::Batched && !batched_works {
        return Ok(None);
    }
    let handoff = crate::storage::find_handoff_dir(project_dir)?;
    let sessions = read(&handoff)?;
    if sessions.is_empty() {
        return Ok(None);
    }
    let definitions = definitions_id(project_dir)?;
    let settings = settings_id(&definitions, red);
    let Some((names, check_ms, elapsed_ms)) = newest(&sessions, mode, &settings) else {
        return Ok(None);
    };
    if check_ms * 2 <= elapsed_ms {
        return Ok(None);
    }
    // The RED policy may follow the mode.
    let others = settings_id(&definitions, settings::red_for(&handoff, other)?);
    if let Some((_, check, elapsed)) = newest(&sessions, other, &others) {
        // check / elapsed >= check_ms / elapsed_ms, without rounding.
        if u128::from(check) * u128::from(elapsed_ms) >= u128::from(check_ms) * u128::from(elapsed)
        {
            return Ok(None);
        }
    }
    let declined = Declined { mode, settings };
    if std::fs::read_to_string(file(&handoff, DECLINED))
        .ok()
        .and_then(|text| serde_json::from_str::<Declined>(&text).ok())
        .is_some_and(|known| known == declined)
    {
        return Ok(None);
    }
    let check_share = check_ms as f64 / elapsed_ms as f64;
    Ok(Some(Suggestion {
        mode: other,
        reason: format!(
            "in the last {NEEDED} sessions a check was running for {:.0}% of the time from the \
             start to the last check. {}",
            check_share * 100.0,
            match other {
                Mode::Batched =>
                    "With `batched` one agent runs the checks for all developers. In the one \
                     comparison made (one sample, 3 sessions each) it took about as long as \
                     `per_developer`, ran the checks for less than half the time in total, and \
                     cost about a quarter more",
                Mode::PerDeveloper =>
                    "With `per_developer` the developers run the checks of their own scope side by \
                     side. In the one comparison made (one sample, 3 sessions each) it took about \
                     as long as `batched`, ran the checks for more than twice the time in total, \
                     and cost about a fifth less",
            }
        ),
        check_share: (check_share * 1000.0).round() / 1000.0,
        sessions: names,
        elapsed_ms,
        check_ms,
    }))
}

/// Remembers that the user does not want the other mode with the settings as
/// they are now.
pub fn decline(project_dir: &Path) -> Result<serde_json::Value> {
    let handoff = crate::storage::find_handoff_dir(project_dir)?;
    let plan = settings::resolve(project_dir, &settings::Given::default(), &[], &|_| {
        anyhow::bail!("no task was named")
    })?;
    let declined = Declined {
        mode: plan.mode.value,
        settings: settings_id(&definitions_id(project_dir)?, plan.red.value),
    };
    record::prepare_dir(&handoff)?;
    let text = serde_json::to_string(&declined)? + "\n";
    crate::storage::atomic_write(file(&handoff, DECLINED), text.as_bytes())?;
    Ok(json!({ "declined": declined.mode.other(), "while_mode_is": declined.mode }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + second, 0).unwrap()
    }

    fn run(command: &str, from: i64, to: Option<i64>) -> Record {
        Record {
            command: command.into(),
            started_at: at(from).to_rfc3339(),
            finished_at: to.map(|to| at(to).to_rfc3339()),
            duration_ms: to.map_or(0, |to| (to - from).max(0) as u64 * 1000),
            status: to.map_or(Status::Running, |_| Status::Passed),
            ..record::sample(0)
        }
    }

    fn session(name: &str, start: i64) -> Session {
        Session {
            name: name.into(),
            worktree: "/w".into(),
            started_at: at(start),
            definitions: String::new(),
            measured: None,
        }
    }

    // SPEC-VFY-021 AC1, AC2
    #[test]
    fn runs_are_summed_and_an_overlap_counts_once() {
        let records = [
            run("test", -20, Some(-10)),
            run("test", 10, Some(30)),
            run("lint", 20, Some(40)),
            run("test", 50, Some(60)),
            run("test", 200, Some(210)),
        ];
        let m = measure(&session("s", 0), at(100), &records, 0);
        assert_eq!(m.commands["test"].runs, 2);
        assert_eq!(m.commands["test"].duration_ms, 30_000);
        assert_eq!(m.commands["lint"].duration_ms, 20_000);
        assert_eq!(m.check_ms, Some(40_000));
        assert_eq!(m.elapsed_ms, Some(60_000));
        assert_eq!(m.verified_at, Some(at(60)));
        assert!(m.problems.is_empty(), "{:?}", m.problems);
    }

    // SPEC-VFY-021 AC3
    #[test]
    fn what_is_not_known_is_no_zero_and_no_ground() {
        let m = measure(&session("s", 0), at(100), &[run("test", 5, None)], 0);
        assert_eq!((m.elapsed_ms, m.check_ms), (None, None));
        assert_eq!(m.commands["test"].unknown, 1);
        assert_eq!(m.problems.len(), 2, "{:?}", m.problems);

        let full: Vec<Record> = (0..record::KEPT as i64)
            .map(|n| run("test", 10 + n, Some(11 + n)))
            .collect();
        let m = measure(&session("s", 0), at(1000), &full, 0);
        assert!(m.problems[0].contains("dropped"), "{:?}", m.problems);
        let m = measure(&session("s", 20), at(1000), &full, 0);
        assert!(m.problems.is_empty(), "{:?}", m.problems);
        let m = measure(&session("s", 0), at(100), &[run("test", 5, Some(6))], 1);
        assert_eq!(m.problems.len(), 1, "{:?}", m.problems);

        // The clock was set back during a run too short for the tolerance.
        let mut short = run("test", 5, Some(5));
        short.finished_at = Some((at(5) - Duration::milliseconds(500)).to_rfc3339());
        short.duration_ms = 300;
        let m = measure(&session("s", 0), at(100), &[short], 0);
        assert_eq!((m.elapsed_ms, m.check_ms), (None, None));
        assert!(m.problems[0].contains("clock"), "{:?}", m.problems);

        // Between two runs: the second seems to be older than the session.
        let records = [run("lint", 5, Some(6)), run("test", -3000, Some(-2990))];
        let m = measure(&session("s", 0), at(100), &records, 0);
        assert!(m.problems[0].contains("clock"), "{:?}", m.problems);
        assert_eq!(m.check_ms, None);

        // The clock was set back during the run.
        let mut back = run("test", 5, Some(5));
        back.duration_ms = 60_000;
        let m = measure(
            &session("s", 0),
            at(100),
            &[back, run("lint", 6, Some(9))],
            0,
        );
        assert_eq!((m.elapsed_ms, m.check_ms), (None, None));
        assert!(m.problems[0].contains("clock"), "{:?}", m.problems);

        let mut other = run("test", 5, Some(9));
        other.worktree = "/other".into();
        let m = measure(&session("s", 0), at(100), &[other], 0);
        assert_eq!(m.check_ms, Some(4000));
        assert!(m.problems[0].contains("another directory"));
    }

    // SPEC-VFY-021 AC5
    #[test]
    fn sessions_overlap_unless_one_was_over_or_given_up() {
        let ended = |mut s: Session, end: i64| {
            s.measured = Some(measure(&s, at(end), &[], 0));
            s
        };
        let elsewhere = |mut s: Session| {
            s.worktree = "/other".into();
            s
        };
        let this = || session("this", 100);
        let check = |others: Vec<Session>, expected: bool| {
            let mut all = others;
            all.push(this());
            let last = all.len() - 1;
            let found = !overlapping(&all, last, at(200)).is_empty();
            assert_eq!(found, expected, "{all:?}");
        };
        check(vec![], false);
        check(vec![ended(session("a", 0), 90)], false);
        check(vec![ended(session("a", 0), 110)], true);
        check(vec![session("a", 0)], false);
        check(vec![elsewhere(session("a", 0))], true);
        check(vec![elsewhere(session("a", -100_000))], false);
        check(vec![elsewhere(session("a", 300))], false);
    }

    fn measured(mode: Mode, check: u64, elapsed: u64, usable: bool) -> Session {
        let mut s = session("s", 0);
        let mut m = measure(&s, at(1), &[], 0);
        (m.mode, m.check_ms, m.elapsed_ms, m.usable) = (mode, Some(check), Some(elapsed), usable);
        m.settings = "x".into();
        s.measured = Some(m);
        s
    }

    // SPEC-VFY-022 AC2
    #[test]
    fn a_suggestion_needs_the_newest_three_of_the_mode_to_be_usable() {
        let good = || measured(Mode::Batched, 1, 2, true);
        let bad = || measured(Mode::Batched, 1, 2, false);
        let other = || measured(Mode::PerDeveloper, 9, 9, true);
        let sums = |list: &[Session], settings| {
            newest(list, Mode::Batched, settings)
                .map(|(names, check, all)| (names.len(), check, all))
        };
        assert_eq!(sums(&[good(), good()], "x"), None);
        assert_eq!(
            sums(&[good(), other(), good(), good()], "x"),
            Some((3, 3, 6))
        );
        assert_eq!(sums(&[good(), good(), good(), bad()], "x"), None);
        assert_eq!(sums(&[bad(), good(), good(), good()], "x"), Some((3, 3, 6)));
        assert_eq!(sums(&[good(), good(), good()], "y"), None);
    }
}
