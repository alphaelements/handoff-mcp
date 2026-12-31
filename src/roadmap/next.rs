//! What to do next in a scope of the roadmap (FR-RMAP-006, SPEC-RMAP-002,
//! SPEC-RMAP-008): where each unfinished task stands, what can be started
//! now, and the state that follows. Pure: callers read the task tree, the
//! sessions, the review board and the settings, and pass the time in.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::{json, Map, Value};

use super::health::stranded_issues;
use super::selector::ScopePart;
use super::settings::{Resolved, Setting};
use super::{OffRoadmap, OutsideTask, PlanState, Roadmap, RoadmapTask, TaskKind};
use crate::storage::natural::natural_order;
use crate::storage::review_autosync::AWAITING_MERGE_LABEL;
use crate::storage::tasks::{is_terminal_status, TaskIndex, TaskLock, UNKNOWN_IDENTITY};

/// Status of a task whose file cannot be read; the caller puts it in the tree.
pub const UNREADABLE_STATUS: &str = "unreadable";
/// Batch size per track when the caller does not give one.
pub const DEFAULT_LIMIT: usize = 5;
/// The largest batch size a caller may ask for.
pub const MAX_LIMIT: usize = 20;
/// Entries of `waiting`, `blocked` and `discovered` in a response, and ids of
/// `unapproved_task_ids`.
const LIST_MAX: usize = 20;
/// Ids of queued tasks in a response.
const QUEUED_IDS_MAX: usize = 5;
/// Entries of `item_heads` in a response.
const ITEM_HEADS_MAX: usize = 10;
/// A session not updated for this long no longer holds the tasks it names.
const SESSION_LIVE_HOURS: i64 = 24;

pub(super) const USER_ACTION_LABEL: &str = "user-action";

/// Where a plan wants the issues of one kind (`found_bugs`,
/// `found_improvements`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Parallel,
    First,
    After,
    Ask,
}

impl Placement {
    fn named(value: Option<&str>, otherwise: Self) -> Self {
        match value {
            Some("parallel") => Self::Parallel,
            Some("first") => Self::First,
            Some("after") => Self::After,
            Some("ask") => Self::Ask,
            _ => otherwise,
        }
    }
}

/// The settings of one plan that place its issues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IssueSettings {
    pub bugs: Placement,
    pub improvements: Placement,
}

impl Default for IssueSettings {
    fn default() -> Self {
        Self {
            bugs: Placement::Parallel,
            improvements: Placement::Ask,
        }
    }
}

impl IssueSettings {
    pub fn of(resolved: &Resolved) -> Self {
        let builtin = Self::default();
        let of = |setting, otherwise| {
            Placement::named(resolved.get(setting).value.as_deref(), otherwise)
        };
        Self {
            bugs: of(Setting::FoundBugs, builtin.bugs),
            improvements: of(Setting::FoundImprovements, builtin.improvements),
        }
    }

    /// Whether the plan has issues to be done beside its own work.
    fn has_bugs_track(&self) -> bool {
        [self.bugs, self.improvements]
            .iter()
            .any(|p| matches!(p, Placement::Parallel | Placement::Ask))
    }

    fn placement(&self, kind: TaskKind) -> Option<Placement> {
        match kind {
            TaskKind::Bug => Some(self.bugs),
            TaskKind::Improvement => Some(self.improvements),
            TaskKind::Mainline | TaskKind::Rework => None,
        }
    }
}

/// An active session, as far as it holds tasks.
#[derive(Debug, Clone)]
pub struct ActiveSession {
    pub id: String,
    /// When it was last saved; `None` counts as just now.
    pub updated_at: Option<DateTime<Utc>>,
    pub related_task_ids: Vec<String>,
}

/// Whether a plan of `scope` has a bugs track, so that the answer has one.
pub fn has_bugs_track(scope: &[ScopePart], settings: &BTreeMap<usize, IssueSettings>) -> bool {
    scope.iter().any(|part| {
        settings
            .get(&part.plan)
            .copied()
            .unwrap_or_default()
            .has_bugs_track()
    })
}

/// What [`next`] judges.
#[derive(Clone, Copy)]
pub struct Inputs<'a> {
    pub roadmap: &'a Roadmap,
    /// The tree `roadmap` was built from.
    pub tree: &'a [TaskIndex],
    /// In the order of priority of the plans.
    pub scope: &'a [ScopePart],
    /// Per plan index; a plan without an entry has the built-in values.
    pub settings: &'a BTreeMap<usize, IssueSettings>,
    /// The tasks a valid approval covers, as indexes into
    /// [`Roadmap::tasks`]; `None` when no plan of the run has one.
    pub covered: Option<&'a BTreeSet<usize>>,
    /// While `covered` is given, the tasks of the plans whose approval does
    /// not hold: they are asked about with their batch. A task in neither is
    /// held back by the approval of its plan until the user says to do it.
    pub unjudged: &'a BTreeSet<usize>,
    /// Every active session, the caller's included.
    pub sessions: &'a [ActiveSession],
    /// The caller's session id, when it can be told.
    pub caller: Option<&'a str>,
    /// Ids of closed sessions that leases name: those leases ended with them.
    pub ended_sessions: &'a HashSet<String>,
    /// Ids of unresolved review board items per task id.
    pub review_items: &'a HashMap<String, Vec<String>>,
    /// Ids of tasks whose file cannot be read.
    pub unreadable: &'a [String],
    pub now: DateTime<Utc>,
    /// Batch size per track, 1 to [`MAX_LIMIT`].
    pub limit: usize,
    /// The `track` recorded by the newest session that worked on the scope.
    pub last_track: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Ready,
    MergeNeeded,
    ApprovalNeeded,
    Waiting,
    Blocked,
    Discovered,
    Complete,
    Closed,
    NoPlan,
}

/// One of the two sides the work runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackName {
    Main,
    Bugs,
}

/// A task that can be worked on now.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    pub id: String,
    pub title: String,
    /// The plan item it is ordered by.
    pub item: String,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate_hours: Option<f64>,
    /// The session that was working on it and is no longer live.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_session_id: Option<String>,
    /// Nothing but its title says what is to be done. Set by the caller, which
    /// reads the task files.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub needs_detail: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Track {
    pub resume: Vec<Entry>,
    pub batch: Vec<Entry>,
    /// Every queued task, in order.
    pub queued: Vec<String>,
    /// An approval covers every task of `resume` and `batch`.
    pub covered: bool,
}

impl Track {
    /// Whether there is something to go on with or to start.
    fn has_work(&self) -> bool {
        !self.resume.is_empty() || !self.batch.is_empty()
    }

    fn to_json(&self) -> Value {
        json!({
            "resume": self.resume,
            "batch": self.batch,
            "queued": {
                "count": self.queued.len(),
                "ids": head(&self.queued, QUEUED_IDS_MAX),
            },
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum WaitReason {
    /// Finished on a branch that is not merged yet.
    Merge,
    Review,
    UserAction,
    /// Another session holds a valid lease on it.
    Leased {
        agent_id: String,
        session_id: String,
        lease_expires_at: String,
    },
    /// Another live session works on it without a lease.
    OtherSession {
        session_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Waiting {
    pub id: String,
    pub title: String,
    #[serde(flatten)]
    pub reason: WaitReason,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// An unfinished or missing task another one depends on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Dependency {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub missing: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub awaiting_merge: bool,
    /// Its subtasks are all finished; only its own status is left.
    #[serde(skip_serializing_if = "is_false")]
    pub children_done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum BlockReason {
    /// Its status is `blocked`.
    Status {
        #[serde(skip_serializing_if = "Vec::is_empty")]
        review_ids: Vec<String>,
    },
    Dependency {
        dependencies: Vec<Dependency>,
    },
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Blocked {
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(flatten)]
    pub reason: BlockReason,
}

/// An issue that waits to be sorted out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Discovered {
    pub id: String,
    pub title: String,
    pub kind: &'static str,
    /// Unfinished work of the plan that depends on it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<String>,
    /// Why no run over the open items reaches it
    /// ([`super::OffRoadmap::as_str`]); absent for one that an item of the
    /// scope holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub off_roadmap: Option<&'static str>,
}

/// An unfinished plan item with work that no task of it stands for: it has no
/// task at all, or requirements it covers are `missing` one, or have theirs
/// elsewhere (`outside_tasks`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unlinked {
    pub id: String,
    pub title: String,
    pub doc_id: String,
    /// Make its tasks before starting the batch.
    #[serde(skip_serializing_if = "is_false")]
    pub before_batch: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outside_tasks: Vec<OutsideTask>,
}

/// Unfinished tasks of the scope by kind; rework counts as mainline.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Remaining {
    pub total: usize,
    pub mainline: usize,
    pub bug: usize,
    pub improvement: usize,
}

/// The next work of one open item of a scope that holds several: what [`next`]
/// offers first for that item alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemHead {
    pub doc_id: String,
    pub item: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
    /// Says why there is no task.
    pub state: State,
    /// Unfinished tasks of the item.
    pub remaining: usize,
}

/// The `item_heads` of a response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemHeads {
    /// The first [`ITEM_HEADS_MAX`] of them, in the order of the plans and items.
    pub list: Vec<ItemHead>,
    /// How many open items there are.
    pub total: usize,
}

impl ItemHeads {
    /// Adds nothing for a scope without several open items.
    pub fn insert_into(&self, out: &mut Map<String, Value>) {
        if self.list.is_empty() {
            return;
        }
        out.insert("item_heads".to_string(), json!(self.list));
        if self.total > self.list.len() {
            out.insert("item_heads_total".to_string(), json!(self.total));
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Next {
    pub state: State,
    pub main: Track,
    /// `None` when no plan of the scope has a bugs track.
    pub bugs: Option<Track>,
    /// The track to take up next, when there are two.
    pub suggested_track: Option<TrackName>,
    pub waiting: Vec<Waiting>,
    pub blocked: Vec<Blocked>,
    pub discovered: Vec<Discovered>,
    pub unlinked_items: Vec<Unlinked>,
    /// Tasks that could be started if the approval covered them.
    pub unapproved: Vec<String>,
    /// Something is blocked until a finished task is merged.
    pub merge_recommended: bool,
    pub remaining: Remaining,
}

impl Next {
    /// Every task the response tells to work on.
    pub fn entries_mut(&mut self) -> impl Iterator<Item = &mut Entry> {
        std::iter::once(&mut self.main)
            .chain(self.bugs.as_mut())
            .flat_map(|track| track.resume.iter_mut().chain(track.batch.iter_mut()))
    }

    pub fn empty(state: State) -> Self {
        Self {
            state,
            main: Track::default(),
            bugs: None,
            suggested_track: None,
            waiting: Vec::new(),
            blocked: Vec::new(),
            discovered: Vec::new(),
            unlinked_items: Vec::new(),
            unapproved: Vec::new(),
            merge_recommended: false,
            remaining: Remaining::default(),
        }
    }

    /// The part of a response that lists the work, within the output limits.
    pub fn to_json(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("state".to_string(), json!(self.state));
        let mut tracks = json!({ "main": self.main.to_json() });
        if let Some(bugs) = &self.bugs {
            tracks["bugs"] = bugs.to_json();
        }
        out.insert("tracks".to_string(), tracks);
        if let Some(track) = self.suggested_track {
            out.insert("suggested_track".to_string(), json!(track));
        }
        out.insert(
            "merge_recommended".to_string(),
            json!(self.merge_recommended),
        );
        limited(&mut out, "waiting", &self.waiting);
        limited(&mut out, "blocked", &self.blocked);
        limited(&mut out, "discovered", &self.discovered);
        out.insert("unlinked_items".to_string(), json!(self.unlinked_items));
        out.insert("remaining".to_string(), json!(self.remaining));
        out
    }

    /// The task to take up first: of `main`, else of the bugs track.
    fn head(&self) -> Option<&Entry> {
        std::iter::once(&self.main)
            .chain(&self.bugs)
            .find_map(|track| track.resume.first().or_else(|| track.batch.first()))
    }

    /// `approval.batch_covered` of a response: per track, whether an approval
    /// covers all of its `resume` and `batch`.
    pub fn batch_covered(&self) -> Value {
        let mut out = json!({ "main": self.main.covered });
        if let Some(bugs) = &self.bugs {
            out["bugs"] = json!(bugs.covered);
        }
        out
    }

    /// `approval.unapproved_task_ids` of a response.
    pub fn unapproved_head(&self) -> &[String] {
        head(&self.unapproved, LIST_MAX)
    }
}

fn head<T>(list: &[T], max: usize) -> &[T] {
    &list[..list.len().min(max)]
}

fn limited<T: Serialize>(out: &mut Map<String, Value>, name: &str, list: &[T]) {
    out.insert(name.to_string(), json!(head(list, LIST_MAX)));
    if list.len() > LIST_MAX {
        out.insert(format!("{name}_total"), json!(list.len()));
    }
}

/// The groups of the order of `main`, front first, then the bugs track, which
/// has an order of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Rework,
    First,
    Mainline,
    After,
    Bugs,
}

/// Where a plan item stands in the order of the work: the plan's place in the
/// scope, the item's `order` (none comes last), and its place in the document.
type ItemKey = (usize, u32, usize);

/// One unfinished task with what orders and places it.
struct Candidate<'a> {
    task: &'a RoadmapTask,
    /// Its index in [`Roadmap::tasks`].
    index: usize,
    node: &'a TaskIndex,
    /// The front one of its items in the scope.
    item: usize,
    key: ItemKey,
    group: Group,
    /// Unfinished work on the main track depends on it.
    needed_by_main: bool,
}

impl Candidate<'_> {
    fn priority_rank(&self) -> u8 {
        match self.node.priority.as_deref() {
            Some("high") => 0,
            Some("medium") => 1,
            Some("low") => 2,
            _ => 3,
        }
    }

    fn compare(&self, other: &Self) -> Ordering {
        let order = |c: &Self| c.node.order.unwrap_or(u32::MAX);
        self.group
            .cmp(&other.group)
            .then_with(|| match self.group {
                // Issues go by how urgent they are before the order of the plan.
                // What holds up the main track first. Items do not bound the
                // track, so their place in the document does not count.
                Group::Bugs => other
                    .needed_by_main
                    .cmp(&self.needed_by_main)
                    .then_with(|| self.priority_rank().cmp(&other.priority_rank()))
                    .then_with(|| (self.key.0, self.key.1).cmp(&(other.key.0, other.key.1)))
                    .then_with(|| order(self).cmp(&order(other))),
                _ => self
                    .key
                    .cmp(&other.key)
                    .then_with(|| order(self).cmp(&order(other)))
                    .then_with(|| self.priority_rank().cmp(&other.priority_rank())),
            })
            .then_with(|| natural_order(&self.task.id, &other.task.id))
            .then_with(|| self.task.id.cmp(&other.task.id))
    }

    fn entry(&self, roadmap: &Roadmap, previous_session_id: Option<String>) -> Entry {
        Entry {
            id: self.task.id.clone(),
            title: self.task.title.clone(),
            item: roadmap.items[self.item].id.clone(),
            kind: kind_name(self.task.kind),
            priority: self.node.priority.clone(),
            estimate_hours: self.node.schedule.as_ref().and_then(|s| s.estimate_hours),
            previous_session_id,
            needs_detail: false,
        }
    }

    fn labelled(&self, label: &str) -> bool {
        has_label(self.node, label)
    }
}

fn kind_name(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Mainline => "mainline",
        TaskKind::Rework => "rework",
        TaskKind::Bug => "bug",
        TaskKind::Improvement => "improvement",
    }
}

fn has_label(node: &TaskIndex, label: &str) -> bool {
    node.labels.iter().any(|l| l == label)
}

fn index_tree<'a>(tree: &'a [TaskIndex], out: &mut HashMap<&'a str, &'a TaskIndex>) {
    for task in tree {
        out.entry(task.id.as_str()).or_insert(task);
        index_tree(&task.children, out);
    }
}

/// For each unfinished task that work of the plan itself depends on, directly
/// or through others, that work.
fn needed_by<'a>(
    work: impl Iterator<Item = &'a str>,
    nodes: &HashMap<&'a str, &'a TaskIndex>,
) -> HashMap<&'a str, Vec<String>> {
    let mut needed: HashMap<&str, Vec<String>> = HashMap::new();
    for root in work {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut open: Vec<&str> = vec![root];
        while let Some(id) = open.pop() {
            let Some(node) = nodes.get(id) else { continue };
            for dep in node.dependencies.iter().map(String::as_str) {
                let unfinished = nodes
                    .get(dep)
                    .is_some_and(|d| !is_terminal_status(&d.status));
                if unfinished && seen.insert(dep) {
                    needed.entry(dep).or_default().push(root.to_string());
                    open.push(dep);
                }
            }
        }
    }
    for by in needed.values_mut() {
        by.sort_by(|a, b| natural_order(a, b));
    }
    needed
}

/// The unfinished tasks of the scope, those of `main` in their order and then
/// those of the bugs track in theirs.
fn candidates<'a>(
    inputs: &Inputs<'a>,
    nodes: &HashMap<&'a str, &'a TaskIndex>,
    needed: &HashMap<&str, Vec<String>>,
    keys: &HashMap<usize, ItemKey>,
    tasks: &[usize],
) -> Vec<Candidate<'a>> {
    let roadmap = inputs.roadmap;
    let mut out: Vec<Candidate<'a>> = tasks
        .iter()
        .filter_map(|&index| {
            let task = &roadmap.tasks[index];
            let node = *nodes.get(task.id.as_str())?;
            let (key, item) = task
                .items
                .iter()
                .filter_map(|&i| Some((*keys.get(&i)?, i)))
                .min()?;
            let settings = inputs
                .settings
                .get(&roadmap.items[item].plan)
                .copied()
                .unwrap_or_default();
            let placement = settings.placement(task.kind);
            let group = match placement {
                None if task.kind == TaskKind::Rework => Group::Rework,
                None => Group::Mainline,
                // What the plan's own work depends on cannot wait behind it.
                Some(Placement::After) if needed.contains_key(task.id.as_str()) => Group::First,
                Some(Placement::First) => Group::First,
                Some(Placement::After) => Group::After,
                Some(Placement::Parallel | Placement::Ask) => Group::Bugs,
            };
            Some(Candidate {
                task,
                index,
                node,
                item,
                key,
                group,
                needed_by_main: false,
            })
        })
        .collect();
    let main = out.iter().filter(|c| c.group != Group::Bugs);
    let holds_up_main = needed_by(main.map(|c| c.task.id.as_str()), nodes);
    for c in &mut out {
        c.needed_by_main = holds_up_main.contains_key(c.task.id.as_str());
    }
    out.sort_by(|a, b| a.compare(b));
    out
}

/// Whether the claim on a task still holds: it has not run out and the session
/// it was made for has not ended.
fn lease_holds(lock: &TaskLock, inputs: &Inputs<'_>) -> bool {
    let running = DateTime::parse_from_rfc3339(&lock.lease_expires_at)
        .is_ok_and(|expires| inputs.now < expires.with_timezone(&Utc));
    let ended =
        lock.session_id != UNKNOWN_IDENTITY && inputs.ended_sessions.contains(&lock.session_id);
    running && !ended
}

/// How the other active sessions stand to a task they name.
enum Held {
    No,
    /// A live session works on it.
    By(String),
    /// Only sessions that are no longer live name it: the latest of them.
    Left(String),
}

fn held_by(id: &str, inputs: &Inputs<'_>) -> Held {
    let names = |s: &&ActiveSession| s.related_task_ids.iter().any(|t| t == id);
    let is_caller = |s: &&ActiveSession| inputs.caller == Some(s.id.as_str());
    let live = |s: &&ActiveSession| {
        s.updated_at
            .is_none_or(|at| inputs.now - at <= Duration::hours(SESSION_LIVE_HOURS))
    };
    let others = || {
        inputs
            .sessions
            .iter()
            .filter(|s| !is_caller(s))
            .filter(names)
    };
    if let Some(session) = others().find(live) {
        return Held::By(session.id.clone());
    }
    let caller_names = inputs.sessions.iter().filter(is_caller).any(|s| names(&s));
    match others().max_by_key(|s| s.updated_at) {
        Some(session) if !caller_names => Held::Left(session.id.clone()),
        _ => Held::No,
    }
}

/// Why `node` cannot start because of what it depends on.
fn unfinished_dependencies(node: &TaskIndex, nodes: &HashMap<&str, &TaskIndex>) -> Vec<Dependency> {
    node.dependencies
        .iter()
        .filter_map(|id| {
            let found = nodes.get(id.as_str());
            if found.is_some_and(|d| is_terminal_status(&d.status)) {
                return None;
            }
            Some(Dependency {
                id: id.clone(),
                status: found.map(|d| d.status.clone()),
                missing: found.is_none(),
                awaiting_merge: found
                    .is_some_and(|d| d.status == "review" && has_label(d, AWAITING_MERGE_LABEL)),
                children_done: found.is_some_and(|d| {
                    !d.children.is_empty()
                        && d.children.iter().all(|c| is_terminal_status(&c.status))
                }),
            })
        })
        .collect()
}

/// Where a task stands, before the batch is chosen.
enum Place {
    Waiting(WaitReason),
    Blocked(BlockReason),
    Discovered,
    /// In progress and free to go on with.
    Resume(Option<String>),
    /// It could be started.
    Ready,
}

/// The first row of the table of SPEC-RMAP-008 that applies.
fn place(c: &Candidate<'_>, inputs: &Inputs<'_>, nodes: &HashMap<&str, &TaskIndex>) -> Place {
    let status = c.task.status.as_str();
    if status == UNREADABLE_STATUS {
        return Place::Blocked(BlockReason::Unreadable);
    }
    if status == "review" {
        return Place::Waiting(if c.labelled(AWAITING_MERGE_LABEL) {
            WaitReason::Merge
        } else {
            WaitReason::Review
        });
    }
    if c.labelled(USER_ACTION_LABEL) {
        return Place::Waiting(WaitReason::UserAction);
    }
    let lease = c.node.lock.as_ref().filter(|l| lease_holds(l, inputs));
    let own = |lock: &TaskLock| {
        lock.session_id != UNKNOWN_IDENTITY && inputs.caller == Some(lock.session_id.as_str())
    };
    if let Some(lock) = lease.filter(|l| !own(l)) {
        return Place::Waiting(WaitReason::Leased {
            agent_id: lock.agent_id.clone(),
            session_id: lock.session_id.clone(),
            lease_expires_at: lock.lease_expires_at.clone(),
        });
    }
    let mut previous = None;
    if status == "in_progress" && lease.is_none() {
        match held_by(&c.task.id, inputs) {
            Held::No => {}
            Held::By(session_id) => return Place::Waiting(WaitReason::OtherSession { session_id }),
            Held::Left(session_id) => previous = Some(session_id),
        }
    }
    if status == "blocked" {
        return Place::Blocked(BlockReason::Status {
            review_ids: inputs
                .review_items
                .get(&c.task.id)
                .cloned()
                .unwrap_or_default(),
        });
    }
    if status == "in_progress" {
        return Place::Resume(previous);
    }
    if c.task.awaits_triage {
        return Place::Discovered;
    }
    let dependencies = unfinished_dependencies(c.node, nodes);
    if !dependencies.is_empty() {
        return Place::Blocked(BlockReason::Dependency { dependencies });
    }
    Place::Ready
}

/// The open items of `scope`, each with its place in the order of the work. A
/// closed item gives its tasks no place in it.
fn item_keys(roadmap: &Roadmap, scope: &[ScopePart]) -> HashMap<usize, ItemKey> {
    let mut keys = HashMap::new();
    for (rank, part) in scope.iter().enumerate() {
        let items = roadmap.part_items(part).into_iter();
        for i in items.filter(|&i| roadmap.items[i].open) {
            let order = roadmap.items[i].order.unwrap_or(u32::MAX);
            keys.entry(i).or_insert((rank, order, i));
        }
    }
    keys
}

/// How an approval stands to a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// An approval that holds covers it.
    Covered,
    /// No approval speaks of it: it is asked about with its batch.
    Asked,
    /// The approval of its plan holds and does not cover it: it is not taken
    /// up before the user says so.
    Held,
}

fn standing(inputs: &Inputs<'_>, task: usize) -> Standing {
    match inputs.covered {
        None => Standing::Asked,
        Some(covered) if covered.contains(&task) => Standing::Covered,
        Some(_) if inputs.unjudged.contains(&task) => Standing::Asked,
        Some(_) => Standing::Held,
    }
}

/// How the task one side of the work would take up first stands: of those to
/// go on with, else of those to start. `resume` and `batch` of that side hold
/// only tasks that stand the same way, so that one answer about approval fits
/// all of them.
fn lead(
    inputs: &Inputs<'_>,
    judged: &[(Candidate<'_>, Place)],
    beside: bool,
    gated: bool,
) -> Option<Standing> {
    let first = |resumed: bool| {
        judged
            .iter()
            .filter(|(c, _)| (c.group == Group::Bugs) == beside)
            .filter(|(c, place)| match place {
                Place::Resume(_) => resumed,
                Place::Ready => !resumed && !(c.group == Group::After && gated),
                _ => false,
            })
            .map(|(c, _)| standing(inputs, c.index))
            .find(|&found| found != Standing::Held)
    };
    first(true).or_else(|| first(false))
}

/// Where every unfinished task of the scope stands and what comes next. Each
/// of them is in exactly one of the resume, batch and queued of one track,
/// discovered, waiting and blocked. `discovered` also lists the put-off issues
/// that no scope holds ([`stranded_issues`]), so that a plan is not reported
/// finished while one is left.
pub fn next(inputs: &Inputs<'_>) -> Next {
    judge(inputs, stranded_issues(inputs.roadmap))
}

/// [`next`] with `stranded` as the put-off issues from outside the open items.
fn judge(inputs: &Inputs<'_>, stranded: Vec<(&RoadmapTask, OffRoadmap)>) -> Next {
    let roadmap = inputs.roadmap;
    let mut nodes = HashMap::new();
    index_tree(inputs.tree, &mut nodes);

    let keys = item_keys(roadmap, inputs.scope);
    let items: Vec<usize> = keys.keys().copied().collect();
    let tasks = roadmap.unfinished_tasks(&items);
    let work = tasks
        .iter()
        .map(|&t| &roadmap.tasks[t])
        .filter(|t| matches!(t.kind, TaskKind::Mainline | TaskKind::Rework));
    let needed = needed_by(work.clone().map(|t| t.id.as_str()), &nodes);

    let mut unlinked: Vec<(ItemKey, usize)> = keys
        .iter()
        .filter(|(&i, _)| roadmap.items[i].is_unlinked())
        .map(|(&i, &key)| (key, i))
        .collect();
    unlinked.sort_unstable();
    // `after` waits while anything of the plan itself is left to do or to plan.
    let gated = !unlinked.is_empty() || work.clone().next().is_some();

    let mut out = Next::empty(State::Complete);
    let mut bugs = Track::default();
    // The front item of the work of `main` that can be started.
    let mut batch_key: Option<ItemKey> = None;
    let mut batch_head: Option<(Group, usize)> = None;
    let judged: Vec<(Candidate<'_>, Place)> = candidates(inputs, &nodes, &needed, &keys, &tasks)
        .into_iter()
        .map(|c| {
            let place = place(&c, inputs, &nodes);
            (c, place)
        })
        .collect();
    let main_lead = lead(inputs, &judged, false, gated);
    let bugs_lead = lead(inputs, &judged, true, gated);
    for (c, place) in judged {
        out.remaining.total += 1;
        match c.task.kind {
            TaskKind::Mainline | TaskKind::Rework => out.remaining.mainline += 1,
            TaskKind::Bug => out.remaining.bug += 1,
            TaskKind::Improvement => out.remaining.improvement += 1,
        }
        let id = c.task.id.clone();
        let title = c.task.title.clone();
        let beside = c.group == Group::Bugs;
        let track = if beside { &mut bugs } else { &mut out.main };
        let standing = standing(inputs, c.index);
        // Held tasks are never the lead, so they are never offered.
        let offered = Some(standing) == if beside { bugs_lead } else { main_lead };
        match place {
            Place::Waiting(reason) => out.waiting.push(Waiting { id, title, reason }),
            Place::Blocked(reason) => {
                if let BlockReason::Dependency { dependencies } = &reason {
                    out.merge_recommended |= dependencies.iter().any(|d| d.awaiting_merge);
                }
                out.blocked.push(Blocked { id, title, reason });
            }
            Place::Discovered => out.discovered.push(Discovered {
                blocks: needed.get(c.task.id.as_str()).cloned().unwrap_or_default(),
                kind: kind_name(c.task.kind),
                id,
                title,
                off_roadmap: None,
            }),
            Place::Resume(previous) if offered => track.resume.push(c.entry(roadmap, previous)),
            Place::Ready if c.group == Group::After && gated => track.queued.push(id),
            Place::Ready if offered => {
                // The bugs track is bounded by the limit alone. On `main` only
                // the tasks of the head's group are taken, and for the plan's
                // own work only those of its item.
                let fits = beside || {
                    let (group, item) = *batch_head.get_or_insert((c.group, c.item));
                    let same_item =
                        !matches!(group, Group::Mainline | Group::After) || c.item == item;
                    c.group == group && same_item
                };
                if fits && track.batch.len() < inputs.limit {
                    if !beside {
                        batch_key = Some(batch_key.map_or(c.key, |k| k.min(c.key)));
                    }
                    track.batch.push(c.entry(roadmap, None));
                } else {
                    track.queued.push(id);
                }
            }
            Place::Resume(_) | Place::Ready => {
                if standing == Standing::Held {
                    out.unapproved.push(id.clone());
                }
                track.queued.push(id);
            }
        }
    }
    out.discovered
        .extend(stranded.into_iter().map(|(task, why)| Discovered {
            id: task.id.clone(),
            title: task.title.clone(),
            kind: kind_name(task.kind),
            blocks: needed.get(task.id.as_str()).cloned().unwrap_or_default(),
            off_roadmap: Some(why.as_str()),
        }));
    let approved = inputs.covered.is_some();
    let all_covered =
        |lead: Option<Standing>| approved && lead.is_none_or(|found| found == Standing::Covered);
    out.main.covered = all_covered(main_lead);
    bugs.covered = all_covered(bugs_lead);
    if has_bugs_track(inputs.scope, inputs.settings) {
        out.suggested_track = Some(suggested(inputs.last_track, &out.main, &bugs));
        out.bugs = Some(bugs);
    }

    let listed: HashSet<&str> = out.blocked.iter().map(|b| b.id.as_str()).collect();
    let unreadable: Vec<Blocked> = inputs
        .unreadable
        .iter()
        .filter(|id| !listed.contains(id.as_str()))
        .map(|id| Blocked {
            id: id.clone(),
            title: String::new(),
            reason: BlockReason::Unreadable,
        })
        .collect();
    out.blocked.extend(unreadable);

    let idle = batch_key.is_none() && out.main.resume.is_empty();
    out.unlinked_items = unlinked
        .iter()
        .enumerate()
        .map(|(n, &(key, i))| {
            let item = &roadmap.items[i];
            Unlinked {
                id: item.id.clone(),
                title: item.title.clone(),
                doc_id: roadmap.plans[item.plan].doc_id.clone(),
                before_batch: match batch_key {
                    Some(batch) => key < batch,
                    None => idle && n == 0,
                },
                covers: item.covers.clone(),
                missing: item.missing.clone(),
                outside_tasks: item.outside_tasks.clone(),
            }
        })
        .collect();

    out.state = state(inputs, &out);
    out
}

/// The next work of each open unfinished item of the scope, when it has two or
/// more: a batch holds the work of one item only, so the others would not show.
/// `covered` gives [`Inputs::covered`] for a run over one of the items. Such a
/// run has one plan, so nothing in it is [`Inputs::unjudged`]: its approval
/// either holds or covers nothing.
pub fn item_heads(
    inputs: &Inputs<'_>,
    covered: impl Fn(&[ScopePart]) -> Option<BTreeSet<usize>>,
) -> ItemHeads {
    let roadmap = inputs.roadmap;
    let mut open: Vec<(ItemKey, usize)> = item_keys(roadmap, inputs.scope)
        .into_iter()
        .filter(|&(i, _)| !roadmap.items[i].complete)
        .map(|(i, key)| (key, i))
        .collect();
    if open.len() < 2 {
        return ItemHeads::default();
    }
    open.sort_unstable();
    let unjudged = BTreeSet::new();
    let list = open
        .iter()
        .take(ITEM_HEADS_MAX)
        .map(|&(_, i)| {
            let item = &roadmap.items[i];
            let scope = [ScopePart {
                plan: item.plan,
                items: Some([i].into()),
            }];
            let covered = covered(&scope);
            let alone = judge(
                &Inputs {
                    scope: &scope,
                    covered: covered.as_ref(),
                    unjudged: &unjudged,
                    ..*inputs
                },
                Vec::new(),
            );
            let head = alone.head();
            ItemHead {
                doc_id: roadmap.plans[item.plan].doc_id.clone(),
                item: item.id.clone(),
                title: item.title.clone(),
                task_id: head.map(|e| e.id.clone()),
                task_title: head.map(|e| e.title.clone()),
                state: alone.state,
                remaining: alone.remaining.total,
            }
        })
        .collect();
    ItemHeads {
        list,
        total: open.len(),
    }
}

/// The other track than the last one taken, unless only the last one has
/// something to do.
fn suggested(last: Option<&str>, main: &Track, bugs: &Track) -> TrackName {
    let (turn, other) = if last == Some("main") {
        ((TrackName::Bugs, bugs), (TrackName::Main, main))
    } else {
        ((TrackName::Main, main), (TrackName::Bugs, bugs))
    };
    if !turn.1.has_work() && other.1.has_work() {
        other.0
    } else {
        turn.0
    }
}

/// The first state of SPEC-RMAP-008 that applies.
fn state(inputs: &Inputs<'_>, next: &Next) -> State {
    let merge = |w: &Waiting| w.reason == WaitReason::Merge;
    if next.main.has_work()
        || next.bugs.as_ref().is_some_and(Track::has_work)
        || !next.unlinked_items.is_empty()
    {
        State::Ready
    } else if next.waiting.iter().any(merge) {
        State::MergeNeeded
    } else if inputs.covered.is_some() && !next.unapproved.is_empty() {
        State::ApprovalNeeded
    } else if !next.waiting.is_empty() {
        State::Waiting
    } else if !next.blocked.is_empty() {
        State::Blocked
    } else if !next.discovered.is_empty() {
        State::Discovered
    } else {
        match inputs.roadmap.scope_state(inputs.scope) {
            PlanState::Complete => State::Complete,
            PlanState::Closed => State::Closed,
            // Unfinished work that is listed nowhere must not read as done.
            PlanState::Active => State::Blocked,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

    use super::*;
    use crate::context::next_step::{ready_tasks, TaskFact};
    use crate::roadmap::fixture;
    use crate::roadmap::selector::Recorded;
    use crate::storage::config::MilestoneConfig;
    use crate::storage::docs::DocMetadata;

    const NOW: &str = "2026-12-28T12:00:00Z";

    /// An item with `milestone=old` is closed.
    fn milestones() -> HashMap<String, MilestoneConfig> {
        let released = MilestoneConfig {
            status: Some("released".to_string()),
            ..Default::default()
        };
        [("old".to_string(), released)].into()
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    /// Everything a run is judged with, changed by the tests.
    struct World {
        docs: Vec<DocMetadata>,
        tree: String,
        settings: IssueSettings,
        covered: Option<Vec<&'static str>>,
        /// Tasks of plans the approval says nothing about.
        unjudged: Vec<&'static str>,
        sessions: Vec<ActiveSession>,
        caller: Option<&'static str>,
        ended: Vec<&'static str>,
        reviews: Vec<(&'static str, &'static str)>,
        limit: usize,
        last_track: Option<&'static str>,
    }

    fn world(items: &[&str], tree: &str) -> World {
        World {
            docs: vec![fixture::plan("a", "A", items)],
            tree: tree.to_string(),
            settings: IssueSettings::default(),
            covered: None,
            unjudged: Vec::new(),
            sessions: Vec::new(),
            caller: Some("me"),
            ended: Vec::new(),
            reviews: Vec::new(),
            limit: DEFAULT_LIMIT,
            last_track: None,
        }
    }

    const TWO: [&str; 2] = ["PL-1 One | order=1", "PL-2 Two | order=2"];

    fn session(id: &str, updated_at: &str, tasks: &[&str]) -> ActiveSession {
        ActiveSession {
            id: id.to_string(),
            updated_at: Some(at(updated_at)),
            related_task_ids: tasks.iter().map(|t| t.to_string()).collect(),
        }
    }

    impl World {
        fn run(&self) -> Next {
            self.judge(None, next)
        }

        /// Judges the whole plans, or the item `only` alone, with `with`.
        fn judge<T>(&self, only: Option<&str>, with: impl FnOnce(&Inputs<'_>) -> T) -> T {
            let tree = fixture::tasks(&self.tree);
            let roadmap =
                Roadmap::build(&self.docs, &milestones(), || Ok::<_, ()>(&tree[..])).unwrap();
            let scope: Vec<ScopePart> = match only {
                Some(id) => {
                    let item = roadmap.items.iter().position(|i| i.id == id).unwrap();
                    vec![ScopePart {
                        plan: roadmap.items[item].plan,
                        items: Some([item].into()),
                    }]
                }
                None => (0..roadmap.plans.len())
                    .map(|plan| ScopePart { plan, items: None })
                    .collect(),
            };
            let settings: BTreeMap<usize, IssueSettings> = (0..roadmap.plans.len())
                .map(|plan| (plan, self.settings))
                .collect();
            let indexes = |ids: &[&str]| -> BTreeSet<usize> {
                (0..roadmap.tasks.len())
                    .filter(|&t| ids.contains(&roadmap.tasks[t].id.as_str()))
                    .collect()
            };
            let covered = self.covered.as_ref().map(|ids| indexes(ids));
            let unjudged = indexes(&self.unjudged);
            let ended: HashSet<String> = self.ended.iter().map(|s| s.to_string()).collect();
            let mut review_items: HashMap<String, Vec<String>> = HashMap::new();
            for (task, id) in &self.reviews {
                review_items
                    .entry(task.to_string())
                    .or_default()
                    .push(id.to_string());
            }
            with(&Inputs {
                roadmap: &roadmap,
                tree: &tree,
                scope: &scope,
                settings: &settings,
                covered: covered.as_ref(),
                unjudged: &unjudged,
                sessions: &self.sessions,
                caller: self.caller,
                ended_sessions: &ended,
                review_items: &review_items,
                unreadable: &[],
                now: at(NOW),
                limit: self.limit,
                last_track: self.last_track,
            })
        }
    }

    fn ids(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.id.as_str()).collect()
    }

    /// `t1:review t2:leased`
    fn waiting(next: &Next) -> String {
        next.waiting
            .iter()
            .map(|w| {
                let reason = serde_json::to_value(&w.reason).unwrap();
                format!("{}:{}", w.id, reason["reason"].as_str().unwrap())
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// `t1:status t2:dependency(t9,t8)`
    fn blocked(next: &Next) -> String {
        next.blocked
            .iter()
            .map(|b| match &b.reason {
                BlockReason::Status { review_ids } if review_ids.is_empty() => {
                    format!("{}:status", b.id)
                }
                BlockReason::Status { review_ids } => {
                    format!("{}:status[{}]", b.id, review_ids.join(","))
                }
                BlockReason::Dependency { dependencies } => {
                    let deps: Vec<&str> = dependencies.iter().map(|d| d.id.as_str()).collect();
                    format!("{}:dependency({})", b.id, deps.join(","))
                }
                BlockReason::Unreadable => format!("{}:unreadable", b.id),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn bugs(next: &Next) -> &Track {
        next.bugs.as_ref().expect("a bugs track")
    }

    fn unlinked(next: &Next) -> Vec<(&str, bool)> {
        next.unlinked_items
            .iter()
            .map(|u| (u.id.as_str(), u.before_batch))
            .collect()
    }

    #[test]
    fn the_batch_holds_the_tasks_of_the_first_item_only() {
        let got = world(&TWO, "t1 todo PL-2\nt2 todo PL-1\nt3 todo PL-1").run();
        assert_eq!(ids(&got.main.batch), ["t2", "t3"]);
        assert_eq!(got.main.queued, ["t1"]);
        assert_eq!(got.state, State::Ready);
        assert_eq!(got.main.batch[0].item, "PL-1");
        assert_eq!(got.main.batch[0].kind, "mainline");
    }

    #[test]
    fn the_batch_is_ordered_by_task_order_priority_and_natural_id() {
        let got = world(
            &TWO,
            "
t10 todo PL-1
t2 todo PL-1
t3 todo PL-1 pri=low
t4 todo PL-1 pri=high
t5 todo PL-1 order=2 pri=low
t6 todo PL-1 order=1",
        )
        .run();
        assert_eq!(ids(&got.main.batch), ["t6", "t5", "t4", "t3", "t2"]);
        assert_eq!(got.main.queued, ["t10"]);
    }

    #[test]
    fn a_task_of_two_items_is_ordered_by_the_front_one() {
        let got = world(&TWO, "t1 todo PL-2\nt2 todo PL-2 PL-1").run();
        assert_eq!(ids(&got.main.batch), ["t2"]);
        assert_eq!(got.main.batch[0].item, "PL-1");
    }

    #[test]
    fn a_closed_item_gives_a_task_no_place_in_the_order() {
        let items = [
            "PL-1 Shipped | order=1 | milestone=old",
            "PL-2 Two | order=2",
            "PL-3 Three | order=3",
        ];
        let got = world(&items, "a1 todo PL-2\nboth todo PL-1 PL-3").run();
        assert_eq!(ids(&got.main.batch), ["a1"]);
        assert_eq!(got.main.queued, ["both"]);
        // The item shown, and whose plan gives the settings, is the open one.
        let got = world(&items, "both todo PL-1 PL-3").run();
        assert_eq!(got.main.batch[0].item, "PL-3");
    }

    #[test]
    fn the_limit_cuts_the_batch_and_the_rest_is_queued() {
        let tree: String = (1..=7).map(|i| format!("t{i} todo PL-1\n")).collect();
        let got = world(&TWO, &tree).run();
        assert_eq!(got.main.batch.len(), 5);
        assert_eq!(got.main.queued, ["t6", "t7"]);
        let mut one = world(&TWO, &tree);
        one.limit = 1;
        assert_eq!(one.run().main.queued.len(), 6);
    }

    #[test]
    fn unfinished_and_missing_dependencies_block() {
        let got = world(
            &TWO,
            "
t1 todo PL-1 after=t9,x1
t2 todo PL-1 after=x2,x3
x1 review
x2 done
x3 skipped",
        )
        .run();
        assert_eq!(ids(&got.main.batch), ["t2"]);
        assert_eq!(blocked(&got), "t1:dependency(t9,x1)");
        let BlockReason::Dependency { dependencies } = &got.blocked[0].reason else {
            panic!("dependency");
        };
        assert!(dependencies[0].missing && dependencies[0].status.is_none());
        assert_eq!(dependencies[1].status.as_deref(), Some("review"));
        assert!(!got.merge_recommended);
    }

    #[test]
    fn a_parent_whose_subtasks_are_finished_says_so() {
        let got = world(
            &TWO,
            "
t1 todo PL-1 after=x1
x1 todo
  x1.1 done
  x1.2 skipped
t2 done PL-2",
        )
        .run();
        let BlockReason::Dependency { dependencies } = &got.blocked[0].reason else {
            panic!("dependency");
        };
        assert!(dependencies[0].children_done);
        assert_eq!(got.state, State::Blocked);
    }

    #[test]
    fn circular_dependencies_are_all_blocked() {
        let got = world(
            &TWO,
            "t1 todo PL-1 after=t2\nt2 todo PL-1 after=t1 #bug\nt3 done PL-2",
        )
        .run();
        // The bugs track is listed after the main one.
        assert_eq!(blocked(&got), "t1:dependency(t2) t2:dependency(t1)");
        assert_eq!(got.state, State::Blocked);
    }

    #[test]
    fn reviews_and_user_actions_wait_and_merges_come_first() {
        let got = world(
            &TWO,
            "
t1 review PL-1 #user-action
t2 todo PL-1 #user-action
t3 review PL-1
t4 done PL-2",
        )
        .run();
        assert_eq!(waiting(&got), "t1:review t2:user_action t3:review");
        assert_eq!(got.state, State::Waiting);
        assert!(got.main.batch.is_empty() && got.main.resume.is_empty());

        let got = world(
            &TWO,
            "t1 review PL-1 #awaiting-merge\nt2 todo PL-1 after=t1\nt3 review PL-1\nt4 done PL-2",
        )
        .run();
        assert_eq!(waiting(&got), "t1:merge t3:review");
        assert_eq!(got.state, State::MergeNeeded);
        assert!(got.merge_recommended);
    }

    #[test]
    fn a_status_of_blocked_names_its_open_review_items() {
        let mut w = world(&TWO, "t1 blocked PL-1\nt2 blocked PL-1 after=t1");
        w.reviews = vec![("t1", "R-050")];
        let got = w.run();
        assert_eq!(blocked(&got), "t1:status[R-050] t2:status");
    }

    #[test]
    fn only_the_callers_lease_is_its_own() {
        let tree = "t1 in_progress PL-1 lease=me\nt2 in_progress PL-1 lease=other\n\
                    t3 todo PL-1 lease=other\nt4 in_progress PL-1 lease=unknown\n\
                    t5 in_progress PL-1 expired=other\nt6 in_progress PL-1 lease=gone";
        let mut w = world(&TWO, tree);
        w.ended = vec!["gone"];
        let got = w.run();
        assert_eq!(ids(&got.main.resume), ["t1", "t5", "t6"]);
        assert_eq!(waiting(&got), "t2:leased t3:leased t4:leased");

        // Without a session nothing is the caller's, not even `unknown`.
        w.caller = None;
        let got = w.run();
        assert_eq!(ids(&got.main.resume), ["t5", "t6"]);
        assert_eq!(waiting(&got), "t1:leased t2:leased t3:leased t4:leased");
        assert_eq!(got.state, State::Ready);
    }

    #[test]
    fn a_lease_says_who_holds_it_until_when() {
        let got = world(&TWO, "t1 todo PL-1 lease=other\nt2 done PL-2").run();
        assert_eq!(
            got.waiting[0].reason,
            WaitReason::Leased {
                agent_id: "agent-of-other".to_string(),
                session_id: "other".to_string(),
                lease_expires_at: "2999-01-01T00:00:00Z".to_string(),
            }
        );
        assert_eq!(got.state, State::Waiting);
    }

    #[test]
    fn another_live_session_holds_its_tasks_and_a_stale_one_does_not() {
        let mut w = world(
            &TWO,
            "t1 in_progress PL-1\nt2 in_progress PL-1\nt3 in_progress PL-1",
        );
        w.sessions = vec![
            session("live", "2026-12-28T00:00:00Z", &["t1"]),
            session("older", "2026-12-25T00:00:00Z", &["t2", "t3"]),
            session("old", "2026-12-26T00:00:00Z", &["t2"]),
            session("me", "2026-12-28T11:00:00Z", &["t3"]),
        ];
        let got = w.run();
        assert_eq!(waiting(&got), "t1:other_session");
        assert_eq!(ids(&got.main.resume), ["t2", "t3"]);
        assert_eq!(
            got.main.resume[0].previous_session_id.as_deref(),
            Some("old")
        );
        // The caller names it too, so nobody else was working on it alone.
        assert_eq!(got.main.resume[1].previous_session_id, None);
    }

    #[test]
    fn my_own_task_with_an_unfinished_dependency_is_resumed() {
        let got = world(&TWO, "t1 in_progress PL-1 lease=me after=t2\nt2 todo PL-1").run();
        assert_eq!(ids(&got.main.resume), ["t1"]);
    }

    #[test]
    fn issues_to_sort_out_are_discovered_and_name_what_they_block() {
        let mut w = world(
            &TWO,
            "
t1 todo PL-1 #found-during-loop #triage pri=high
t2 todo PL-2
t3 todo PL-2 after=t4
t4 todo PL-2 #bug
t5 todo PL-1 #bug #triage",
        );
        let got = w.run();
        let found: Vec<&str> = got.discovered.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(found, ["t1", "t5"]);
        assert!(got.discovered.iter().all(|d| d.blocks.is_empty()));
        // `t3` needs the bug `t4`, which therefore leads the bugs track.
        assert_eq!(ids(&got.main.batch), ["t2"]);
        assert!(got.main.queued.is_empty());
        assert_eq!(ids(&bugs(&got).batch), ["t4"]);

        w.settings.bugs = Placement::Ask;
        w.tree.push_str("\nt6 todo PL-2 after=t5");
        let got = w.run();
        let found: Vec<(&str, &str, Vec<String>)> = got
            .discovered
            .iter()
            .map(|d| (d.id.as_str(), d.kind, d.blocks.clone()))
            .collect();
        assert_eq!(
            found,
            [
                ("t5", "bug", vec!["t6".to_string()]),
                ("t1", "improvement", vec![]),
            ]
        );
    }

    /// SPEC-RMAP-002: `triage` holds back every bug and improvement, however
    /// the plan places its kind, and never the plan's own work.
    #[test]
    fn triage_holds_back_every_issue_whatever_the_setting() {
        let tree = "
t1 todo PL-1 #bug #triage
t2 todo PL-1 #review-followup #triage
t3 todo PL-1 #mainline #bug #triage
t4 todo PL-1 #rework #triage
t5 todo PL-1 #triage";
        for placement in [
            Placement::Parallel,
            Placement::First,
            Placement::After,
            Placement::Ask,
        ] {
            let mut w = world(&TWO, tree);
            w.settings = IssueSettings {
                bugs: placement,
                improvements: placement,
            };
            let got = w.run();
            let found: Vec<&str> = got.discovered.iter().map(|d| d.id.as_str()).collect();
            assert_eq!(found, ["t1", "t2"], "{placement:?}");
            // The rework leads, so the plan's other work is queued behind it.
            assert_eq!(ids(&got.main.batch), ["t4"], "{placement:?}");
            assert_eq!(got.main.queued, ["t3", "t5"], "{placement:?}");
        }
    }

    /// A bug the plan's work depends on says what it holds up, whatever place
    /// its setting gives it.
    #[test]
    fn a_needed_bug_to_sort_out_names_what_it_blocks() {
        for placement in [
            Placement::Parallel,
            Placement::First,
            Placement::After,
            Placement::Ask,
        ] {
            let mut w = world(&TWO, "t1 todo PL-1 #bug #triage\nt2 todo PL-1 after=t1");
            w.settings.bugs = placement;
            let got = w.run();
            assert_eq!(got.discovered[0].id, "t1", "{placement:?}");
            assert_eq!(got.discovered[0].blocks, ["t2"], "{placement:?}");
            assert_eq!(blocked(&got), "t2:dependency(t1)", "{placement:?}");
        }
    }

    #[test]
    fn only_issues_to_sort_out_give_discovered() {
        let got = world(&TWO, "t1 todo PL-1 #review-followup #triage\nt2 done PL-2").run();
        assert_eq!(got.state, State::Discovered);
    }

    /// `t1 t2:closed_item`: what `discovered` lists and why an entry is on
    /// no open item.
    fn found(next: &Next) -> String {
        let entry = |d: &Discovered| match d.off_roadmap {
            Some(why) => format!("{}:{why}", d.id),
            None => d.id.clone(),
        };
        next.discovered
            .iter()
            .map(entry)
            .collect::<Vec<_>>()
            .join(" ")
    }

    const SHIPPED_THEN_TWO: [&str; 3] = [
        "PL-0 Shipped | order=0 | milestone=old",
        "PL-1 One | order=1",
        "PL-2 Two | order=2",
    ];

    /// FR-RMAP-011: the plan is not finished while a put-off issue is left,
    /// even when all else is done.
    #[test]
    fn a_put_off_issue_keeps_the_scope_from_being_complete() {
        let got = world(&TWO, "t1 done PL-1\nt2 todo PL-2 #bug #triage").run();
        assert_eq!(found(&got), "t2");
        assert_eq!(got.state, State::Discovered);
    }

    /// A put-off issue on an item whose milestone takes no more work is listed,
    /// by a run over the whole plan and by one over another item of it.
    #[test]
    fn a_put_off_issue_left_on_a_closed_item_is_discovered() {
        let w = world(
            &SHIPPED_THEN_TWO,
            "t1 todo PL-0 #bug #triage\nt2 done PL-1\nt3 done PL-2\nt4 todo PL-0 #bug",
        );
        for got in [w.run(), w.judge(Some("PL-1"), next)] {
            assert_eq!(found(&got), "t1:closed_item");
            assert_eq!(got.state, State::Discovered);
            // It is not work of the open items.
            assert_eq!(got.remaining.total, 0);
        }
    }

    #[test]
    fn a_put_off_issue_left_on_a_closed_plan_is_discovered() {
        let got = world(
            &["PL-0 Shipped | milestone=old"],
            "t1 blocked PL-0 #review-followup #triage",
        )
        .run();
        assert_eq!(found(&got), "t1:closed_item");
        assert_eq!(got.state, State::Discovered);
    }

    #[test]
    fn a_put_off_issue_on_no_item_or_kept_off_is_discovered_after_the_others() {
        let got = world(
            &TWO,
            "t1 todo #bug #triage\nt2 todo PL-1 #bug #triage #no-roadmap\n\
             t3 todo PL-1 #bug #triage\nt4 todo PL-1 after=t1\nt5 done #bug #triage",
        )
        .run();
        assert_eq!(found(&got), "t3 t1:unlinked t2:no_roadmap");
        // What the plan's own work waits for says so, wherever it is.
        let t1 = got.discovered.iter().find(|d| d.id == "t1").expect("t1");
        assert_eq!(t1.blocks, ["t4"]);
    }

    /// The head of an item says what its own work waits for, not what is left
    /// elsewhere.
    #[test]
    fn an_item_head_does_not_take_over_stranded_issues() {
        let w = world(
            &TWO,
            "t1 todo #bug #triage\nt2 todo PL-1\nt3 todo PL-2 after=t2",
        );
        let heads = w.judge(None, |inputs| item_heads(inputs, |_| None));
        assert_eq!(heads.list[1].state, State::Blocked);
        assert_eq!(heads.list[1].remaining, 1);
    }

    #[test]
    fn rework_leads_and_first_comes_before_the_mainline() {
        let mut w = world(
            &TWO,
            "t1 todo PL-1\nt2 todo PL-2 #rework\nt3 todo PL-2 #bug",
        );
        w.settings.bugs = Placement::First;
        let got = w.run();
        assert_eq!(ids(&got.main.batch), ["t2"]);
        assert_eq!(got.main.queued, ["t3", "t1"]);
    }

    #[test]
    fn after_waits_for_all_mainline_work_unless_it_is_needed() {
        let mut w = world(&TWO, "t1 review PL-1\nt2 todo PL-1 #bug\nt9 done PL-2");
        w.settings.bugs = Placement::After;
        let got = w.run();
        assert!(got.main.batch.is_empty());
        assert_eq!(got.main.queued, ["t2"]);
        assert_eq!(got.state, State::Waiting);

        // t1 needs t2, which needs t3: both come before the mainline.
        w.tree = "t1 todo PL-1 after=t2\nt2 todo PL-1 after=t3\nt3 todo PL-2 #bug\n\
                  t4 todo PL-1\nt5 todo PL-1 #bug"
            .to_string();
        let got = w.run();
        assert_eq!(ids(&got.main.batch), ["t3"]);
        assert_eq!(got.main.queued, ["t4", "t5"]);
        assert_eq!(blocked(&got), "t1:dependency(t2) t2:dependency(t3)");

        // Nothing of the mainline is left.
        w.tree = "t1 done PL-1\nt2 todo PL-1 #bug\nt3 done PL-2".to_string();
        assert_eq!(ids(&w.run().main.batch), ["t2"]);
    }

    #[test]
    fn after_waits_for_items_without_tasks() {
        let mut w = world(&TWO, "t1 todo PL-1 #bug");
        w.settings.bugs = Placement::After;
        let got = w.run();
        assert!(got.main.batch.is_empty());
        assert_eq!(got.main.queued, ["t1"]);
        assert_eq!(unlinked(&got), [("PL-2", true)]);
        assert_eq!(got.state, State::Ready);
    }

    #[test]
    fn bugs_and_improvements_to_be_done_beside_the_plan_are_a_track_of_their_own() {
        let w = world(
            &TWO,
            "t1 todo PL-1 #bug\nt2 todo PL-2\nt3 todo PL-2 #found-during-loop\n\
             t4 todo PL-2 #bug #mainline",
        );
        let got = w.run();
        assert_eq!(ids(&got.main.batch), ["t2", "t4"]);
        assert!(got.main.queued.is_empty());
        assert_eq!(ids(&bugs(&got).batch), ["t1", "t3"]);
        assert_eq!(bugs(&got).batch[0].kind, "bug");
        assert_eq!(bugs(&got).batch[0].item, "PL-1");
        assert_eq!(bugs(&got).batch[1].kind, "improvement");
        assert_eq!(got.state, State::Ready);
    }

    #[test]
    fn the_bugs_track_goes_by_need_priority_and_the_order_of_the_plan() {
        let three = [
            "PL-1 One | order=1",
            "PL-2 Two | order=2",
            "PL-3 Also two | order=2",
        ];
        let mut w = world(
            &three,
            "
t1 todo PL-2 #bug
t2 todo PL-1 #bug
t3 todo PL-2 #bug pri=high
t4 todo PL-2 #bug pri=low
t5 todo PL-1 after=t4
t6 todo PL-3 #bug order=1",
        );
        let got = w.run();
        // Needed, then priority, then the item's order; items of the same
        // order are told apart by the task's order, not by the document.
        assert_eq!(ids(&bugs(&got).batch), ["t4", "t3", "t2", "t6", "t1"]);
        assert!(got.main.batch.is_empty());
        assert_eq!(blocked(&got), "t5:dependency(t4)");

        // The batch is not bounded by items, only by the limit.
        w.limit = 2;
        let got = w.run();
        assert_eq!(ids(&bugs(&got).batch), ["t4", "t3"]);
        assert_eq!(bugs(&got).queued, ["t2", "t6", "t1"]);
    }

    #[test]
    fn what_an_issue_on_main_needs_leads_the_bugs_track() {
        let mut w = world(
            &TWO,
            "t1 todo PL-1 #bug after=t3\nt2 todo PL-1 #review-followup pri=high\n\
             t3 todo PL-1 #review-followup",
        );
        w.settings = IssueSettings {
            bugs: Placement::First,
            improvements: Placement::Parallel,
        };
        assert_eq!(ids(&bugs(&w.run()).batch), ["t3", "t2"]);
    }

    /// SPEC-RMAP-002: `ask` holds an issue back by its `triage` label only.
    /// One without the label is offered beside the plan's work, as with
    /// `parallel`; whether it may start is up to the approval.
    #[test]
    fn ask_offers_an_issue_that_has_no_triage_label() {
        let tree = "t1 todo PL-1\nt2 todo PL-1 #review-followup\nt3 todo PL-1 #bug";
        for placement in [Placement::Ask, Placement::Parallel] {
            let mut w = world(&TWO, tree);
            w.settings = IssueSettings {
                bugs: placement,
                improvements: placement,
            };
            let got = w.run();
            let mut offered = ids(&bugs(&got).batch);
            offered.sort_unstable();
            assert_eq!(offered, ["t2", "t3"], "{placement:?}");
            assert!(got.discovered.is_empty(), "{placement:?}");
        }
    }

    #[test]
    fn a_bugs_track_is_there_only_when_a_plan_of_the_scope_has_one() {
        let mut w = world(&TWO, "t1 todo PL-1 #bug");
        for (bug_setting, improvements, there) in [
            (Placement::Parallel, Placement::First, true),
            (Placement::Ask, Placement::First, true),
            (Placement::First, Placement::Parallel, true),
            (Placement::After, Placement::Ask, true),
            (Placement::First, Placement::After, false),
            (Placement::After, Placement::First, false),
        ] {
            w.settings = IssueSettings {
                bugs: bug_setting,
                improvements,
            };
            let got = w.run();
            let context = format!("{bug_setting:?} {improvements:?}");
            assert_eq!(got.bugs.is_some(), there, "{context}");
            assert_eq!(got.suggested_track.is_some(), there, "{context}");
            let json = Value::Object(got.to_json());
            assert_eq!(json["tracks"].get("bugs").is_some(), there, "{context}");
            assert_eq!(json.get("suggested_track").is_some(), there, "{context}");
        }
    }

    #[test]
    fn the_suggested_track_follows_the_last_one_and_has_work() {
        let mut w = world(&TWO, "t1 todo PL-1\nt2 todo PL-1 #bug");
        for (last, suggested) in [
            (None, TrackName::Main),
            (Some("main"), TrackName::Bugs),
            (Some("bugs"), TrackName::Main),
            (Some("both"), TrackName::Main),
        ] {
            w.last_track = last;
            assert_eq!(w.run().suggested_track, Some(suggested), "{last:?}");
        }
        let json = Value::Object(w.run().to_json());
        assert_eq!(json["suggested_track"], "main");

        // The side whose turn it is has nothing to do.
        w.tree = "t1 review PL-1\nt2 todo PL-1 #bug\nt3 done PL-2".to_string();
        w.last_track = None;
        assert_eq!(w.run().suggested_track, Some(TrackName::Bugs));
        w.tree = "t1 in_progress PL-1\nt2 review PL-1 #bug\nt3 done PL-2".to_string();
        w.last_track = Some("main");
        assert_eq!(w.run().suggested_track, Some(TrackName::Main));
        // Neither has: the turn stands.
        w.tree = "t1 review PL-1\nt2 review PL-1 #bug\nt3 done PL-2".to_string();
        assert_eq!(w.run().suggested_track, Some(TrackName::Bugs));
    }

    /// SPEC-RMAP-008: with plans an approval speaks of and plans it does not,
    /// a batch holds only tasks that stand as its first one does.
    #[test]
    fn a_batch_never_mixes_covered_tasks_with_tasks_still_to_be_asked_about() {
        let tree = "t1 todo PL-1 order=1\nt2 todo PL-1 order=2\nt3 todo PL-1 order=3";
        let mut w = world(&TWO, tree);
        for (covered, unjudged, batch, queued, batch_covered) in [
            (
                &["t2", "t3"][..],
                &["t1"][..],
                &["t1"][..],
                &["t2", "t3"][..],
                false,
            ),
            (&["t1", "t3"], &["t2"], &["t1", "t3"], &["t2"], true),
        ] {
            w.covered = Some(covered.to_vec());
            w.unjudged = unjudged.to_vec();
            let got = w.run();
            assert_eq!(ids(&got.main.batch), batch);
            assert_eq!(got.main.queued, queued);
            assert_eq!(got.batch_covered()["main"], batch_covered);
            // They are asked about with their batch, not one by one.
            assert!(got.unapproved.is_empty(), "{got:?}");
            assert_eq!(got.state, State::Ready);
        }
    }

    #[test]
    fn a_task_the_approval_of_its_plan_holds_back_never_leads_a_batch() {
        let mut w = world(&TWO, "t1 todo PL-1\nt2 todo PL-1\nt3 todo PL-1");
        w.covered = Some(vec!["t3"]);
        w.unjudged = vec!["t2"];
        let got = w.run();
        assert_eq!(ids(&got.main.batch), ["t2"]);
        assert_eq!(got.main.queued, ["t1", "t3"]);
        assert_eq!(got.unapproved, ["t1"]);
    }

    #[test]
    fn work_in_progress_decides_what_a_batch_holds() {
        let tree = "t1 todo PL-1 order=1\nt2 in_progress PL-1 order=2";
        let mut w = world(&TWO, tree);
        for (covered, unjudged, batch_covered) in [("t1", "t2", false), ("t2", "t1", true)] {
            w.covered = Some(vec![covered]);
            w.unjudged = vec![unjudged];
            let got = w.run();
            assert_eq!(ids(&got.main.resume), ["t2"]);
            assert!(got.main.batch.is_empty());
            assert_eq!(got.main.queued, ["t1"]);
            assert_eq!(got.batch_covered()["main"], batch_covered);
        }
    }

    #[test]
    fn each_track_says_whether_the_approval_covers_what_it_offers() {
        let mut w = world(&TWO, "t1 todo PL-1\nt2 todo PL-1 #bug");
        // Without an approval nothing is covered.
        assert_eq!(
            w.run().batch_covered(),
            json!({"main": false, "bugs": false})
        );
        w.covered = Some(vec!["t1"]);
        w.unjudged = vec!["t2"];
        assert_eq!(
            w.run().batch_covered(),
            json!({"main": true, "bugs": false})
        );
        // A track with nothing to offer has nothing to ask about.
        let mut w = world(&TWO, "t1 todo PL-1");
        w.covered = Some(vec!["t1"]);
        assert_eq!(w.run().batch_covered(), json!({"main": true, "bugs": true}));
        w.settings = IssueSettings {
            bugs: Placement::First,
            improvements: Placement::First,
        };
        assert_eq!(w.run().batch_covered(), json!({"main": true}));
    }

    #[test]
    fn an_approval_picks_from_each_track_apart() {
        let mut w = world(
            &TWO,
            "t1 todo PL-1\nt2 todo PL-1 #bug\nt3 todo PL-1 #bug\nt4 done PL-2",
        );
        w.covered = Some(vec!["t3"]);
        let got = w.run();
        assert!(got.main.batch.is_empty());
        assert_eq!(got.main.queued, ["t1"]);
        assert_eq!(ids(&bugs(&got).batch), ["t3"]);
        assert_eq!(bugs(&got).queued, ["t2"]);
        assert_eq!(got.unapproved, ["t1", "t2"]);
        assert_eq!(got.state, State::Ready);
    }

    #[test]
    fn items_without_tasks_say_when_to_make_them() {
        let three = [
            "PL-1 One | order=1",
            "PL-2 Two | order=2",
            "PL-3 Three | order=3",
        ];
        let got = world(&three, "").run();
        assert_eq!(got.state, State::Ready);
        assert_eq!(
            unlinked(&got),
            [("PL-1", true), ("PL-2", false), ("PL-3", false)]
        );
        let got = world(&three, "t1 todo PL-2").run();
        assert_eq!(unlinked(&got), [("PL-1", true), ("PL-3", false)]);
        // Only resumed work: nothing has to be made before it.
        let got = world(&three, "t1 in_progress PL-2").run();
        assert_eq!(unlinked(&got), [("PL-1", false), ("PL-3", false)]);
        // Only blocked work: the first one.
        let got = world(&three, "t1 blocked PL-2").run();
        assert_eq!(unlinked(&got), [("PL-1", true), ("PL-3", false)]);
    }

    #[test]
    fn an_item_with_only_missing_requirements_is_ready_to_be_started() {
        let mut w = world(
            &[
                "PL-1 One | order=1 | covers=FR-1,FR-2",
                "PL-2 Two | order=2",
            ],
            "t1 done PL-1 FR-1\nt2 done PL-2",
        );
        w.docs
            .push(fixture::doc("spec", "r", "R", &["FR-1 F", "FR-2 G"]));
        let got = w.run();
        assert_eq!(got.state, State::Ready);
        assert_eq!(unlinked(&got), [("PL-1", true)]);
        let first = &got.to_json()["unlinked_items"][0];
        assert_eq!(first["missing"], json!(["FR-2"]));
        assert_eq!(first["covers"], json!(["FR-1", "FR-2"]));
        assert!(first.get("outside_tasks").is_none());
    }

    #[test]
    fn a_bug_does_not_count_as_the_batch_of_main() {
        let mut w = world(&TWO, "t1 todo PL-1 #bug");
        assert_eq!(unlinked(&w.run()), [("PL-2", true)]);
        w.settings.bugs = Placement::First;
        assert_eq!(unlinked(&w.run()), [("PL-2", false)]);
    }

    #[test]
    fn an_approval_limits_resume_and_batch_to_what_it_covers() {
        let tree: String = (1..=5)
            .map(|i| format!("t{i} todo PL-1\n"))
            .chain((6..=8).map(|i| format!("t{i} todo PL-2\n")))
            .collect();
        let mut w = world(&TWO, &tree);
        w.covered = Some(vec!["t6", "t7", "t8"]);
        let got = w.run();
        assert_eq!(ids(&got.main.batch), ["t6", "t7", "t8"]);
        assert_eq!(got.unapproved, ["t1", "t2", "t3", "t4", "t5"]);
        assert_eq!(got.main.queued, ["t1", "t2", "t3", "t4", "t5"]);
        assert_eq!(got.state, State::Ready);

        w.covered = Some(Vec::new());
        let got = w.run();
        assert!(got.main.batch.is_empty());
        assert_eq!(got.state, State::ApprovalNeeded);

        // Without a valid approval nothing is held back.
        w.covered = None;
        let got = w.run();
        assert_eq!(got.main.batch.len(), 5);
        assert!(got.unapproved.is_empty());
    }

    #[test]
    fn an_uncovered_task_in_progress_is_not_resumed() {
        let mut w = world(&TWO, "t1 in_progress PL-1 #found-during-loop\nt2 done PL-2");
        w.covered = Some(Vec::new());
        let got = w.run();
        assert!(bugs(&got).resume.is_empty());
        assert_eq!(bugs(&got).queued, ["t1"]);
        assert_eq!(got.unapproved, ["t1"]);
        assert_eq!(got.state, State::ApprovalNeeded);
    }

    #[test]
    fn a_merge_comes_before_asking_for_approval() {
        let mut w = world(
            &TWO,
            "t1 review PL-1 #bug #awaiting-merge\nt2 todo PL-1 after=t1\nt3 todo PL-2",
        );
        w.covered = Some(vec!["t2"]);
        let got = w.run();
        assert_eq!(got.unapproved, ["t3"]);
        assert_eq!(got.state, State::MergeNeeded);
    }

    #[test]
    fn what_is_left_of_a_finished_scope_says_complete_or_closed() {
        let got = world(&TWO, "t1 done PL-1\nt2 done PL-2").run();
        assert_eq!(got.state, State::Complete);
        let closed = ["PL-1 One | milestone=old"];
        let mut w = world(&closed, "t1 todo PL-1");
        w.tree = "t1 todo PL-1".to_string();
        let tree = fixture::tasks(&w.tree);
        let roadmap = Roadmap::build(&w.docs, &milestones(), || Ok::<_, ()>(&tree[..])).unwrap();
        let scope = [ScopePart {
            plan: 0,
            items: None,
        }];
        let got = next(&Inputs {
            roadmap: &roadmap,
            tree: &tree,
            scope: &scope,
            settings: &BTreeMap::new(),
            covered: None,
            unjudged: &BTreeSet::new(),
            sessions: &[],
            caller: None,
            ended_sessions: &HashSet::new(),
            review_items: &HashMap::new(),
            unreadable: &[],
            now: at(NOW),
            limit: DEFAULT_LIMIT,
            last_track: None,
        });
        assert_eq!(got.state, State::Closed);
        assert_eq!(got.remaining.total, 0);
    }

    #[test]
    fn a_task_that_cannot_be_read_keeps_the_scope_from_being_complete() {
        let w = world(&TWO, "t1 done PL-1\nt2 done PL-2\nt3 unreadable PL-1");
        let got = w.run();
        assert_eq!(blocked(&got), "t3:unreadable");
        assert_eq!(got.state, State::Blocked);

        // One that belongs to nothing still says so.
        let tree = fixture::tasks("t1 done PL-1\nt2 done PL-2");
        let roadmap = Roadmap::build(&w.docs, &HashMap::new(), || Ok::<_, ()>(&tree[..])).unwrap();
        let scope = [ScopePart {
            plan: 0,
            items: None,
        }];
        let unreadable = ["t9".to_string()];
        let got = next(&Inputs {
            roadmap: &roadmap,
            tree: &tree,
            scope: &scope,
            settings: &BTreeMap::new(),
            covered: None,
            unjudged: &BTreeSet::new(),
            sessions: &[],
            caller: None,
            ended_sessions: &HashSet::new(),
            review_items: &HashMap::new(),
            unreadable: &unreadable,
            now: at(NOW),
            limit: DEFAULT_LIMIT,
            last_track: None,
        });
        assert_eq!(blocked(&got), "t9:unreadable");
        assert_eq!(got.state, State::Blocked);
    }

    #[test]
    fn what_remains_is_counted_by_kind() {
        let got = world(
            &TWO,
            "t1 todo PL-1\nt2 todo PL-1 #rework\nt3 review PL-1 #bug\n\
             t4 todo PL-2 #review-followup\nt5 done PL-2",
        )
        .run();
        assert_eq!(
            got.remaining,
            Remaining {
                total: 4,
                mainline: 2,
                bug: 1,
                improvement: 1
            }
        );
    }

    #[test]
    fn a_response_lists_no_more_than_its_limits() {
        let tree: String = (1..=23)
            .map(|i| format!("t{i} review PL-1\n"))
            .chain((24..=35).map(|i| format!("t{i} todo PL-1\n")))
            .collect();
        let json = Value::Object(world(&TWO, &tree).run().to_json());
        assert_eq!(json["waiting"].as_array().unwrap().len(), 20);
        assert_eq!(json["waiting_total"], 23);
        assert_eq!(json["tracks"]["main"]["queued"]["count"], 7);
        assert_eq!(
            json["tracks"]["main"]["queued"]["ids"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
        assert!(json.get("blocked_total").is_none());
    }

    /// A small generator of arbitrary projects (xorshift).
    struct Random(u64);

    impl Random {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }

        fn pick<'a>(&mut self, list: &[&'a str]) -> &'a str {
            list[self.below(list.len() as u64) as usize]
        }

        fn chance(&mut self, percent: u64) -> bool {
            self.below(100) < percent
        }
    }

    const STATUSES: [&str; 7] = [
        "todo",
        "todo",
        "in_progress",
        "review",
        "done",
        "blocked",
        "skipped",
    ];
    const LABELS: [&str; 7] = [
        "awaiting-merge",
        "user-action",
        "triage",
        "bug",
        "rework",
        "found-during-loop",
        "mainline",
    ];
    const LEASES: [&str; 4] = ["lease=me", "lease=other", "expired=other", "lease=unknown"];

    /// FR-RMAP-006 AC8: whatever the statuses, dependencies, leases and
    /// labels, every unfinished task of the scope is in exactly one place, the
    /// state is one that fits, and the tasks offered as ready are ready for
    /// `handoff_next_step` too.
    #[test]
    fn every_unfinished_task_is_in_exactly_one_place() {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        for round in 0..3000 {
            let count = random.below(9) + 1;
            let mut lines = String::new();
            for i in 1..=count {
                let status = random.pick(&STATUSES);
                lines.push_str(&format!("t{i} {status}"));
                if random.chance(85) {
                    lines.push_str(random.pick(&[
                        " PL-1",
                        " PL-2",
                        " PL-1 PL-2",
                        " PL-0",
                        " PL-0 PL-2",
                    ]));
                }
                for label in LABELS {
                    if random.chance(10) {
                        lines.push_str(&format!(" #{label}"));
                    }
                }
                if random.chance(25) {
                    lines.push_str(&format!(" {}", random.pick(&LEASES)));
                }
                if random.chance(40) {
                    let other = random.below(count + 2) + 1;
                    lines.push_str(&format!(" after=t{other}"));
                }
                lines.push('\n');
            }
            let shipped_first = [
                "PL-0 Shipped | order=0 | milestone=old",
                "PL-1 One | order=1",
                "PL-2 Two | order=2",
            ];
            let mut w = world(&shipped_first, &lines);
            w.limit = random.below(3) as usize + 1;
            let placements = [
                Placement::Parallel,
                Placement::First,
                Placement::After,
                Placement::Ask,
            ];
            w.settings = IssueSettings {
                bugs: placements[random.below(4) as usize],
                improvements: placements[random.below(4) as usize],
            };
            if random.chance(40) {
                w.covered = Some(
                    ["t1", "t2", "t3", "t4", "t5"]
                        .into_iter()
                        .filter(|_| random.chance(50))
                        .collect(),
                );
                w.unjudged = ["t1", "t2", "t3", "t4", "t5", "t6", "t7"]
                    .into_iter()
                    .filter(|t| !w.covered.as_ref().unwrap().contains(t))
                    .filter(|_| random.chance(40))
                    .collect();
            }
            let held: Vec<&str> = ["t1", "t2", "t3"]
                .into_iter()
                .filter(|_| random.chance(30))
                .collect();
            let day = random.pick(&["2026-12-28T11:00:00Z", "2026-12-01T00:00:00Z"]);
            w.sessions = vec![session("other", day, &held)];

            let tree = fixture::tasks(&lines);
            let roadmap =
                Roadmap::build(&w.docs, &milestones(), || Ok::<_, ()>(&tree[..])).unwrap();
            let items: Vec<usize> = (0..roadmap.items.len()).collect();
            let expected: BTreeSet<&str> = roadmap
                .unfinished_tasks(&items)
                .into_iter()
                .map(|t| roadmap.tasks[t].id.as_str())
                .collect();

            w.last_track = [None, Some("main"), Some("bugs")][random.below(3) as usize];
            let got = w.run();
            let tracks: Vec<&Track> = std::iter::once(&got.main).chain(&got.bugs).collect();
            let mut placed: Vec<&str> = Vec::new();
            for track in &tracks {
                placed.extend(ids(&track.resume));
                placed.extend(ids(&track.batch));
                placed.extend(track.queued.iter().map(String::as_str));
            }
            placed.extend(got.waiting.iter().map(|e| e.id.as_str()));
            placed.extend(got.blocked.iter().map(|e| e.id.as_str()));
            let stranded: BTreeSet<&str> = crate::roadmap::health::stranded_issues(&roadmap)
                .into_iter()
                .map(|(task, _)| task.id.as_str())
                .collect();
            placed.extend(
                got.discovered
                    .iter()
                    .filter(|e| e.off_roadmap.is_none())
                    .map(|e| e.id.as_str()),
            );
            let elsewhere: BTreeSet<&str> = got
                .discovered
                .iter()
                .filter(|e| e.off_roadmap.is_some())
                .map(|e| e.id.as_str())
                .collect();
            let context = format!("round {round}:\n{lines}{got:#?}");
            assert_eq!(placed.len(), expected.len(), "{context}");
            assert_eq!(
                placed.into_iter().collect::<BTreeSet<_>>(),
                expected,
                "{context}"
            );
            assert_eq!(elsewhere, stranded, "{context}");
            let offered: Vec<&Entry> = tracks
                .iter()
                .flat_map(|t| t.resume.iter().chain(&t.batch))
                .collect();
            let batched: Vec<&Entry> = tracks.iter().flat_map(|t| &t.batch).collect();
            for track in &tracks {
                assert!(track.batch.len() <= w.limit, "{context}");
            }
            for entry in &offered {
                assert_ne!(entry.item, "PL-0", "{context}");
            }
            let beside = |p| matches!(p, Placement::Parallel | Placement::Ask);
            assert_eq!(
                got.bugs.is_some(),
                beside(w.settings.bugs) || beside(w.settings.improvements),
                "{context}"
            );
            // Only the issues a plan puts beside its work go to the bugs track.
            if let Some(track) = &got.bugs {
                for entry in track.resume.iter().chain(&track.batch) {
                    let placement = match entry.kind {
                        "bug" => w.settings.bugs,
                        "improvement" => w.settings.improvements,
                        other => panic!("{other} on the bugs track: {context}"),
                    };
                    assert!(beside(placement), "{context}");
                }
            }
            assert_eq!(got.remaining.total, expected.len(), "{context}");

            // SPEC-RMAP-002: the setting of a kind never lets a labelled bug
            // or improvement through, and the plan's own work is never held.
            let held_for_triage = |id: &str| {
                let task = roadmap.tasks.iter().find(|t| t.id == id).expect("task");
                let line = lines
                    .lines()
                    .find(|l| l.split(' ').next() == Some(id))
                    .expect("line");
                line.contains(" #triage")
                    && matches!(task.kind, TaskKind::Bug | TaskKind::Improvement)
            };
            for entry in &batched {
                assert!(!held_for_triage(&entry.id), "{context}");
            }
            for found in &got.discovered {
                assert!(held_for_triage(&found.id), "{context}");
            }

            // A track offers tasks the approval covers or tasks still to be
            // asked about, never both, and never one that is held back.
            let approved = |id: &str| w.covered.as_ref().is_some_and(|c| c.contains(&id));
            let held = |id: &str| w.covered.is_some() && !approved(id) && !w.unjudged.contains(&id);
            for (name, track) in ["main", "bugs"].iter().zip(&tracks) {
                let entries: Vec<&Entry> = track.resume.iter().chain(&track.batch).collect();
                assert!(entries.iter().all(|e| !held(&e.id)), "{context}");
                let covered = entries.iter().filter(|e| approved(&e.id)).count();
                assert!(covered == 0 || covered == entries.len(), "{context}");
                assert_eq!(
                    got.batch_covered()[name],
                    w.covered.is_some() && covered == entries.len(),
                    "{context}"
                );
            }
            assert!(got.unapproved.iter().all(|id| held(id)), "{context}");

            let has_work = !offered.is_empty() || !got.unlinked_items.is_empty();
            assert_eq!(
                got.suggested_track.is_some(),
                got.bugs.is_some(),
                "{context}"
            );
            assert_eq!(got.state == State::Ready, has_work, "{context}");
            let finished =
                expected.is_empty() && got.unlinked_items.is_empty() && stranded.is_empty();
            // Unfinished work of the closed item alone leaves the scope closed.
            let over = matches!(got.state, State::Complete | State::Closed);
            assert_eq!(over, finished, "{context}");
            // Gated or uncovered work alone would leave no reason to give.
            if !has_work && !(expected.is_empty() && stranded.is_empty()) {
                assert!(
                    !got.waiting.is_empty()
                        || !got.blocked.is_empty()
                        || !got.discovered.is_empty()
                        || !got.unapproved.is_empty(),
                    "{context}"
                );
            }

            let facts: Vec<TaskFact> = tree
                .iter()
                .map(|t| TaskFact {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    status: t.status.clone(),
                    dependencies: t.dependencies.clone(),
                })
                .collect();
            let ready: HashSet<&str> = ready_tasks(&facts).iter().map(|t| t.id.as_str()).collect();
            for entry in &batched {
                assert!(ready.contains(entry.id.as_str()), "{context}");
            }
            for blocked in &got.blocked {
                assert!(!ready.contains(blocked.id.as_str()), "{context}");
            }
        }
    }

    #[test]
    fn the_scope_is_what_the_selector_gave() {
        // A task of another item of the plan is not listed.
        let docs = [fixture::plan("a", "A", &TWO)];
        let tree = fixture::tasks("t1 todo PL-1\nt2 todo PL-2");
        let roadmap = Roadmap::build(&docs, &HashMap::new(), || Ok::<_, ()>(&tree[..])).unwrap();
        let Ok(crate::roadmap::selector::Resolution::Scope { parts, .. }) =
            roadmap.resolve(Some("PL-2"), &Recorded::default())
        else {
            panic!("scope");
        };
        let got = next(&Inputs {
            roadmap: &roadmap,
            tree: &tree,
            scope: &parts,
            settings: &BTreeMap::new(),
            covered: None,
            unjudged: &BTreeSet::new(),
            sessions: &[],
            caller: None,
            ended_sessions: &HashSet::new(),
            review_items: &HashMap::new(),
            unreadable: &[],
            now: at(NOW),
            limit: DEFAULT_LIMIT,
            last_track: None,
        });
        assert_eq!(ids(&got.main.batch), ["t2"]);
        assert_eq!(got.remaining.total, 1);
    }

    fn item_heads_of(w: &World) -> ItemHeads {
        w.judge(None, |inputs| {
            item_heads(inputs, |_| inputs.covered.cloned())
        })
    }

    /// `PL-1:t1:ready:2 PL-2:-:waiting:1`
    fn heads(found: &ItemHeads) -> String {
        found
            .list
            .iter()
            .map(|h| {
                let state = serde_json::to_value(h.state).unwrap();
                format!(
                    "{}:{}:{}:{}",
                    h.item,
                    h.task_id.as_deref().unwrap_or("-"),
                    state.as_str().unwrap(),
                    h.remaining
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    const LANES: [&str; 3] = [
        "PL-1 Lane A | order=1",
        "PL-2 Lane B | order=2",
        "PL-3 Lane C | order=3",
    ];

    #[test]
    fn item_heads_name_the_next_work_of_every_lane() {
        let w = world(
            &LANES,
            "
a1 todo PL-1 order=1
a2 todo PL-1 order=2
b1 todo PL-2 order=2
b2 in_progress PL-2 order=3
c1 todo PL-3 #bug",
        );
        // The batch holds the first lane only.
        assert_eq!(ids(&w.run().main.batch), ["a1", "a2"]);
        let got = item_heads_of(&w);
        // What is in progress comes before what could be started, and a lane
        // with nothing on `main` names the head of its bugs track.
        assert_eq!(
            heads(&got),
            "PL-1:a1:ready:2 PL-2:b2:ready:2 PL-3:c1:ready:1"
        );
        assert_eq!(got.total, 3);
        let first = &got.list[0];
        assert_eq!(first.doc_id, "d-a");
        assert_eq!(first.title, "Lane A");
        assert_eq!(first.task_title.as_deref(), Some("a1"));
    }

    #[test]
    fn item_heads_without_a_task_say_why() {
        let items = [
            "PL-1 One | order=1",
            "PL-2 Two | order=2",
            "PL-3 Three | order=3",
            "PL-4 Four | order=4",
        ];
        let w = world(
            &items,
            "t1 review PL-1\nt2 todo PL-2 after=t1\nt3 blocked PL-3",
        );
        assert_eq!(
            heads(&item_heads_of(&w)),
            "PL-1:-:waiting:1 PL-2:-:blocked:1 PL-3:-:blocked:1 PL-4:-:ready:0"
        );
        let mut out = Map::new();
        item_heads_of(&w).insert_into(&mut out);
        assert!(out["item_heads"][0].get("task_id").is_none());
        assert!(out["item_heads"][0].get("task_title").is_none());
        assert!(out.get("item_heads_total").is_none());
    }

    #[test]
    fn item_heads_are_only_given_for_several_open_unfinished_items() {
        // The other items are finished or closed.
        let items = [
            "PL-1 One | order=1",
            "PL-2 Two | order=2",
            "PL-3 Shipped | order=3 | milestone=old",
        ];
        let w = world(&items, "t1 done PL-1\nt2 todo PL-2\nt3 todo PL-3");
        assert_eq!(item_heads_of(&w), ItemHeads::default());
        let mut out = Map::new();
        item_heads_of(&w).insert_into(&mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn item_heads_are_cut_at_their_limit_and_counted() {
        let items: Vec<String> = (1..=12)
            .map(|i| format!("PL-{i} Lane | order={}", 13 - i))
            .collect();
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        let got = item_heads_of(&world(&items, "t1 todo PL-1"));
        let listed: Vec<&str> = got.list.iter().map(|h| h.item.as_str()).collect();
        // By the order of the items, not by their place in the document.
        assert_eq!(listed.first(), Some(&"PL-12"));
        assert_eq!(listed.last(), Some(&"PL-3"));
        assert_eq!((got.list.len(), got.total), (ITEM_HEADS_MAX, 12));
        let mut out = Map::new();
        got.insert_into(&mut out);
        assert_eq!(out["item_heads_total"], 12);
    }

    #[test]
    fn item_heads_follow_the_approval_given_for_each_item() {
        let mut w = world(&TWO, "t1 todo PL-1\nt2 todo PL-1\nt3 todo PL-2");
        w.covered = Some(vec!["t2"]);
        assert_eq!(
            heads(&item_heads_of(&w)),
            "PL-1:t2:ready:2 PL-2:-:approval_needed:1"
        );
    }

    #[test]
    fn a_run_over_one_item_has_nothing_of_plans_the_approval_says_nothing_about() {
        let mut w = world(&TWO, "t1 todo PL-1\nt2 todo PL-1\nt3 todo PL-2");
        w.covered = Some(vec!["t2", "t3"]);
        // Said of the whole run, where another plan may come first for t1.
        w.unjudged = vec!["t1"];
        assert_eq!(heads(&item_heads_of(&w)), "PL-1:t2:ready:2 PL-2:t3:ready:1");
    }

    /// SPEC-RMAP-008 AC16: whatever the tasks of the lanes are, the head of an
    /// item is what `next` offers first for that item alone.
    #[test]
    fn every_item_head_is_the_head_of_next_for_that_item_alone() {
        let mut random = Random(0x2545_f491_4f6c_dd1d);
        let mut compared = 0;
        for round in 0..1500 {
            let count = random.below(9) + 1;
            let mut lines = String::new();
            for i in 1..=count {
                lines.push_str(&format!("t{i} {}", random.pick(&STATUSES)));
                lines.push_str(random.pick(&[" PL-1", " PL-2", " PL-3", " PL-1 PL-3", ""]));
                for label in LABELS {
                    if random.chance(10) {
                        lines.push_str(&format!(" #{label}"));
                    }
                }
                if random.chance(25) {
                    lines.push_str(&format!(" {}", random.pick(&LEASES)));
                }
                if random.chance(30) {
                    let other = random.below(count + 2) + 1;
                    lines.push_str(&format!(" after=t{other}"));
                }
                lines.push('\n');
            }
            let mut w = world(&LANES, &lines);
            w.limit = random.below(3) as usize + 1;
            let placements = [
                Placement::Parallel,
                Placement::First,
                Placement::After,
                Placement::Ask,
            ];
            w.settings = IssueSettings {
                bugs: placements[random.below(4) as usize],
                improvements: placements[random.below(4) as usize],
            };
            if random.chance(30) {
                w.covered = Some(vec!["t1", "t3", "t5", "t7"]);
            }
            let got = item_heads_of(&w);
            for head in &got.list {
                let context = format!("round {round} {}:\n{lines}{head:#?}", head.item);
                let alone = w.judge(Some(&head.item), next);
                let first = |t: &Track| t.resume.first().or(t.batch.first()).cloned();
                let offered = first(&alone.main).or_else(|| alone.bugs.as_ref().and_then(first));
                assert_eq!(
                    head.task_id,
                    offered.as_ref().map(|e| e.id.clone()),
                    "{context}"
                );
                assert_eq!(head.task_title, offered.map(|e| e.title), "{context}");
                assert_eq!(head.state, alone.state, "{context}");
                assert_eq!(head.remaining, alone.remaining.total, "{context}");
                compared += 1;
            }
        }
        assert!(compared > 1500, "only {compared} heads were compared");
    }
}
