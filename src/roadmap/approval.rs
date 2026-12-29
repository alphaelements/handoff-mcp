//! What a session records about the roadmap, and the judgement of an
//! approval (SPEC-RMAP-012): whether it still holds and which tasks it
//! covers. `save_context`, `load_context` and `handoff_roadmap` ask here, so
//! they cannot disagree. Pure: callers read the sessions, the plan documents,
//! the settings and the task tree.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::selector::{ScopePart, ScopeRef};
use super::settings::{Resolved, Setting, SETTINGS};
use super::{Roadmap, TaskKind};
use crate::storage::tasks::TaskIndex;

/// The values `track` takes: what a session worked on.
pub const TRACKS: [&str; 3] = ["main", "bugs", "both"];
/// `approval` value under which a recorded approval counts.
const PER_PLAN: &str = "per_plan";
/// Values of `found_bugs` / `found_improvements` under which later issues of
/// that kind need no approval of their own.
const UNASKED: [&str; 3] = ["parallel", "first", "after"];

/// Items of one plan in a recorded scope.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeEntry {
    pub doc_id: String,
    /// Plan item ids; empty for the whole plan.
    #[serde(default)]
    pub items: Vec<String>,
}

impl ScopeEntry {
    /// Whether every item `other` stands for is one this entry stands for.
    fn includes(&self, other: &ScopeEntry) -> bool {
        self.doc_id == other.doc_id
            && (self.items.is_empty()
                || (!other.items.is_empty() && other.items.iter().all(|i| self.items.contains(i))))
    }
}

/// What the user approved, and the terms in force at that time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub approved_at: String,
    /// Unfinished counted tasks of the scope that needed no sorting out.
    #[serde(default)]
    pub task_ids: Vec<String>,
    /// Unfinished items that had no task yet.
    #[serde(default)]
    pub item_ids: Vec<String>,
    /// Per plan document id, a hash of its settings and guidance.
    #[serde(default)]
    pub hashes: BTreeMap<String, String>,
    /// The git branch of the first approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
}

/// The `roadmap` key of a session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRoadmap {
    /// In the order of priority of the plans.
    #[serde(default)]
    pub scope: Vec<ScopeEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Approval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
}

impl SessionRoadmap {
    /// Reads the stored key. An absent key is an empty record.
    pub fn parse(stored: Option<&Value>) -> Result<Self, String> {
        match stored {
            None | Some(Value::Null) => Ok(Self::default()),
            Some(value) => Self::deserialize(value).map_err(|e| e.to_string()),
        }
    }

    /// The value to store; `None` when there is nothing to record.
    pub fn to_value(&self) -> Option<Value> {
        (*self != Self::default()).then(|| json!(self))
    }

    /// The scope as the selector takes it.
    pub fn refs(&self) -> Vec<ScopeRef> {
        self.scope
            .iter()
            .map(|entry| ScopeRef {
                doc: entry.doc_id.clone(),
                items: entry.items.clone(),
            })
            .collect()
    }

    /// Replaces the scope. An approval survives only a scope that is no wider
    /// than the old one; returns the approval that was cleared.
    pub fn set_scope(&mut self, scope: Vec<ScopeEntry>) -> Option<Approval> {
        let scope = union(&scope);
        let narrower = !scope.is_empty()
            && scope
                .iter()
                .all(|new| self.scope.iter().any(|old| old.includes(new)));
        self.scope = scope;
        if narrower {
            None
        } else {
            self.approval.take()
        }
    }
}

/// Entries of the same plan made one, in the order of first mention.
pub fn union<'a>(entries: impl IntoIterator<Item = &'a ScopeEntry>) -> Vec<ScopeEntry> {
    // `None` once an entry asked for the whole plan.
    let mut plans: Vec<(&str, Option<Vec<String>>)> = Vec::new();
    for entry in entries {
        let index = match plans.iter().position(|(doc, _)| *doc == entry.doc_id) {
            Some(index) => index,
            None => {
                plans.push((&entry.doc_id, Some(Vec::new())));
                plans.len() - 1
            }
        };
        let items = &mut plans[index].1;
        if entry.items.is_empty() {
            *items = None;
        } else if let Some(items) = items {
            for item in &entry.items {
                if !items.contains(item) {
                    items.push(item.clone());
                }
            }
        }
    }
    plans
        .into_iter()
        .map(|(doc, items)| ScopeEntry {
            doc_id: doc.to_string(),
            items: items.unwrap_or_default(),
        })
        .collect()
}

/// What a session takes over from the sessions it continues or absorbs: the
/// scope, and the approval only when there is one source to take it from.
pub fn inherit(from: &[SessionRoadmap]) -> SessionRoadmap {
    let sources: Vec<&SessionRoadmap> = from.iter().filter(|r| !r.scope.is_empty()).collect();
    match sources.as_slice() {
        [only] => SessionRoadmap {
            scope: only.scope.clone(),
            approval: only.approval.clone(),
            track: None,
        },
        _ => SessionRoadmap {
            scope: union(sources.iter().flat_map(|r| &r.scope)),
            ..SessionRoadmap::default()
        },
    }
}

/// What the settings and guidance of one plan say about approvals now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanTerms {
    /// `approval` is `per_plan`.
    pub per_plan: bool,
    /// Bugs found later need no approval of their own.
    pub bugs_covered: bool,
    pub improvements_covered: bool,
    pub hash: String,
}

/// A text as it is hashed: line endings and trailing blanks say nothing.
fn normalized(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    lines.join("\n").trim().to_string()
}

impl PlanTerms {
    /// `resolved` must come from a resolution without overrides. The hash
    /// covers the values in force and the `rules` and `stop` texts; where a
    /// value comes from and when it was confirmed are left out.
    pub fn of(resolved: &Resolved, rules: &str, stop: &str) -> Self {
        let value = |setting| resolved.get(setting).value.as_deref();
        let is_unasked = |setting| value(setting).is_some_and(|v| UNASKED.contains(&v));
        let settings: BTreeMap<&str, Option<&str>> =
            SETTINGS.into_iter().map(|s| (s.name(), value(s))).collect();
        let hashed = json!({
            "settings": settings,
            "rules": normalized(rules),
            "stop": normalized(stop),
        });
        Self {
            per_plan: value(Setting::Approval) == Some(PER_PLAN),
            bugs_covered: is_unasked(Setting::FoundBugs),
            improvements_covered: is_unasked(Setting::FoundImprovements),
            hash: lexsim::fnv1a_hex(hashed.to_string().as_bytes()),
        }
    }
}

/// [`PlanTerms`] per plan document id.
pub type Terms = BTreeMap<String, PlanTerms>;

fn items_of(roadmap: &Roadmap, scope: &[ScopePart]) -> BTreeSet<usize> {
    scope.iter().flat_map(|p| roadmap.part_items(p)).collect()
}

/// Calls `visit` for every task of the tree with the ids of its ancestors.
fn walk<'t>(
    tree: &'t [TaskIndex],
    above: &mut Vec<&'t str>,
    visit: &mut impl FnMut(&'t TaskIndex, &[&'t str]),
) {
    for task in tree {
        visit(task, above);
        above.push(&task.id);
        walk(&task.children, above, visit);
        above.pop();
    }
}

/// The approval of the work of `scope` as it is now.
pub fn record(
    roadmap: &Roadmap,
    scope: &[ScopePart],
    terms: &Terms,
    approved_at: &str,
    base_branch: Option<String>,
) -> Approval {
    let items: Vec<usize> = items_of(roadmap, scope).into_iter().collect();
    Approval {
        approved_at: approved_at.to_string(),
        task_ids: roadmap
            .unfinished_tasks(&items)
            .into_iter()
            .map(|t| &roadmap.tasks[t])
            .filter(|task| !task.has_triage_label)
            .map(|task| task.id.clone())
            .collect(),
        item_ids: items
            .iter()
            .map(|&i| &roadmap.items[i])
            .filter(|item| item.open && item.is_unlinked())
            .map(|item| item.id.clone())
            .collect(),
        hashes: scope
            .iter()
            .map(|part| &roadmap.plans[part.plan].doc_id)
            .filter_map(|doc| Some((doc.clone(), terms.get(doc)?.hash.clone())))
            .collect(),
        base_branch,
    }
}

/// The plans of `current` whose approval holds for this run, as indexes into
/// [`Roadmap::plans`] (SPEC-RMAP-012). Each plan is judged on its own: its part
/// of the run stays inside what was approved in `saved`, it is approved per
/// plan, and it is unchanged since. Another plan of the run takes nothing from
/// it.
pub fn valid_plans(
    approval: &Approval,
    roadmap: &Roadmap,
    saved: &[ScopePart],
    current: &[ScopePart],
    terms: &Terms,
) -> BTreeSet<usize> {
    let approved = items_of(roadmap, saved);
    current
        .iter()
        .filter(|part| {
            let doc = &roadmap.plans[part.plan].doc_id;
            roadmap.part_items(part).is_subset(&approved)
                && terms
                    .get(doc)
                    .is_some_and(|t| t.per_plan && approval.hashes.get(doc) == Some(&t.hash))
        })
        .map(|part| part.plan)
        .collect()
}

/// Whether the approval holds for every plan of a run over `current`.
pub fn is_valid(
    approval: &Approval,
    roadmap: &Roadmap,
    saved: &[ScopePart],
    current: &[ScopePart],
    terms: &Terms,
) -> bool {
    let valid = valid_plans(approval, roadmap, saved, current, terms);
    !current.is_empty() && current.iter().all(|part| valid.contains(&part.plan))
}

/// The plan a task follows: of its items in the run and the approved scope,
/// that of the plan that comes first in the run, else in the approved scope.
/// `None` for a task with no item there.
pub fn deciding_plan<'a>(
    roadmap: &'a Roadmap,
    saved: &[ScopePart],
    current: &[ScopePart],
) -> impl Fn(usize) -> Option<usize> + 'a {
    let mut rank: HashMap<usize, usize> = HashMap::new();
    let mut scope = BTreeSet::new();
    for part in current.iter().chain(saved) {
        let next = rank.len();
        rank.entry(part.plan).or_insert(next);
        scope.extend(roadmap.part_items(part));
    }
    move |task| {
        roadmap.tasks[task]
            .items
            .iter()
            .filter(|i| scope.contains(i))
            .map(|&i| roadmap.items[i].plan)
            .min_by_key(|plan| rank.get(plan))
    }
}

/// The unfinished tasks of `saved` that `approval` covers, as indexes into
/// [`Roadmap::tasks`]: only tasks of a plan whose approval holds (see
/// [`valid_plans`]). `current` orders the plans; `has_origin` says whether a
/// task was found while working on another (`origin_task_id`).
pub fn covered_tasks(
    approval: &Approval,
    roadmap: &Roadmap,
    tree: &[TaskIndex],
    saved: &[ScopePart],
    current: &[ScopePart],
    terms: &Terms,
    has_origin: impl Fn(&str) -> bool,
) -> BTreeSet<usize> {
    let valid = valid_plans(approval, roadmap, saved, current, terms);
    let plan_of = deciding_plan(roadmap, saved, current);
    let approved: HashSet<&str> = approval.task_ids.iter().map(String::as_str).collect();
    // Tasks approved by name, and everything split from them.
    let mut below_approved: HashSet<&str> = HashSet::new();
    walk(tree, &mut Vec::new(), &mut |task, above| {
        if above.iter().any(|id| approved.contains(id)) {
            below_approved.insert(&task.id);
        }
    });
    let scope = items_of(roadmap, saved);
    let items: Vec<usize> = scope.iter().copied().collect();

    roadmap
        .unfinished_tasks(&items)
        .into_iter()
        .filter(|&t| {
            let task = &roadmap.tasks[t];
            let id = task.id.as_str();
            let Some(plan) = plan_of(t).filter(|plan| valid.contains(plan)) else {
                return false;
            };
            if approved.contains(id) {
                return true;
            }
            let plan_terms = || terms.get(&roadmap.plans[plan].doc_id);
            match task.kind {
                TaskKind::Rework => true,
                TaskKind::Mainline => {
                    !has_origin(id)
                        && (below_approved.contains(id)
                            || task.items.iter().any(|&i| {
                                scope.contains(&i)
                                    && approval.item_ids.contains(&roadmap.items[i].id)
                            }))
                }
                TaskKind::Bug => plan_terms().is_some_and(|t| t.bugs_covered),
                TaskKind::Improvement => plan_terms().is_some_and(|t| t.improvements_covered),
            }
        })
        .collect()
}

/// The unfinished tasks of `current` whose plan has no approval that holds for
/// this run. The approval says nothing about them: they are asked about with
/// the batch that holds them, not one by one.
pub fn unjudged_tasks(
    approval: &Approval,
    roadmap: &Roadmap,
    saved: &[ScopePart],
    current: &[ScopePart],
    terms: &Terms,
) -> BTreeSet<usize> {
    let valid = valid_plans(approval, roadmap, saved, current, terms);
    let plan_of = deciding_plan(roadmap, saved, current);
    let items: Vec<usize> = items_of(roadmap, current).into_iter().collect();
    roadmap
        .unfinished_tasks(&items)
        .into_iter()
        .filter(|&t| plan_of(t).is_some_and(|plan| !valid.contains(&plan)))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::*;
    use crate::roadmap::fixture;
    use crate::roadmap::settings::{resolve, Assignments, ConfigSettings, PlanSettings};
    use crate::storage::config::Config;
    use crate::storage::docs::DocMetadata;

    const DATE: &str = "2026-12-28T05:00:00Z";

    fn entry(doc: &str, items: &[&str]) -> ScopeEntry {
        ScopeEntry {
            doc_id: doc.to_string(),
            items: items.iter().map(|i| i.to_string()).collect(),
        }
    }

    /// `"d-a d-b:PL-1,PL-2"`
    fn scope(text: &str) -> Vec<ScopeEntry> {
        text.split_whitespace()
            .map(|part| match part.split_once(':') {
                Some((doc, items)) => entry(doc, &items.split(',').collect::<Vec<_>>()),
                None => entry(part, &[]),
            })
            .collect()
    }

    fn approval() -> Approval {
        Approval {
            approved_at: DATE.to_string(),
            ..Approval::default()
        }
    }

    fn record_of(text: &str) -> SessionRoadmap {
        SessionRoadmap {
            scope: scope(text),
            approval: Some(approval()),
            track: Some("main".to_string()),
        }
    }

    #[test]
    fn the_stored_key_is_read_back_and_absent_when_empty() {
        let full = record_of("d-a:PL-1 d-b");
        let value = full.to_value().expect("stored");
        assert_eq!(SessionRoadmap::parse(Some(&value)).unwrap(), full);
        assert_eq!(
            value["scope"][0],
            json!({"doc_id": "d-a", "items": ["PL-1"]})
        );
        assert_eq!(value["approval"]["approved_at"], DATE);

        assert_eq!(SessionRoadmap::default().to_value(), None);
        let only_track = SessionRoadmap {
            track: Some("bugs".to_string()),
            ..SessionRoadmap::default()
        };
        assert_eq!(
            only_track.to_value(),
            Some(json!({"scope": [], "track": "bugs"}))
        );
        for nothing in [None, Some(&Value::Null)] {
            assert_eq!(
                SessionRoadmap::parse(nothing).unwrap(),
                SessionRoadmap::default()
            );
        }
        assert!(SessionRoadmap::parse(Some(&json!("d-a"))).is_err());
        assert!(SessionRoadmap::parse(Some(&json!({"scope": "d-a"}))).is_err());
    }

    #[test]
    fn growing_the_scope_clears_the_approval_and_shrinking_keeps_it() {
        for (before, after, kept) in [
            ("d-a", "d-a", true),
            ("d-a d-b", "d-b d-a", true),
            ("d-a d-b", "d-a", true),
            ("d-a", "d-a:PL-1", true),
            ("d-a:PL-1,PL-2", "d-a:PL-2", true),
            ("d-a:PL-1,PL-2", "d-a:PL-2,PL-1", true),
            ("d-a:PL-1", "d-a:PL-1,PL-2", false),
            ("d-a:PL-1", "d-a", false),
            ("d-a", "d-a d-b", false),
            ("d-a", "d-b", false),
            // An empty scope drops everything.
            ("d-a", "", false),
        ] {
            let mut record = record_of(before);
            let cleared = record.set_scope(scope(after));
            assert_eq!(record.approval.is_some(), kept, "{before} -> {after}");
            assert_eq!(cleared.is_some(), !kept, "{before} -> {after}");
            assert_eq!(record.scope, scope(after), "{before} -> {after}");
            assert_eq!(record.track.as_deref(), Some("main"));
        }
    }

    #[test]
    fn entries_of_one_plan_are_united() {
        for (given, expected) in [
            ("d-a:PL-1 d-b d-a:PL-2,PL-1", "d-a:PL-1,PL-2 d-b"),
            ("d-a:PL-1 d-a", "d-a"),
            ("d-a d-a:PL-1", "d-a"),
            ("d-a:PL-1,PL-1", "d-a:PL-1"),
        ] {
            assert_eq!(union(&scope(given)), scope(expected), "{given}");
        }
    }

    #[test]
    fn one_source_hands_over_its_approval_and_several_do_not() {
        let none = SessionRoadmap::default();
        let a = record_of("d-a:PL-1");
        let b = record_of("d-b");
        let taken = inherit(&[none.clone(), a.clone()]);
        assert_eq!(
            (taken.scope, taken.approval),
            (a.scope.clone(), a.approval.clone())
        );
        // The track is what one session did, not what the next will do.
        assert_eq!(taken.track, None);
        let united = inherit(&[a, b]);
        assert_eq!(united.scope, scope("d-a:PL-1 d-b"));
        assert_eq!(united.approval, None);
        assert_eq!(inherit(&[none]), SessionRoadmap::default());
    }

    fn terms_of(plan: Value, config: &str, rules: &str, stop: &str) -> PlanTerms {
        let config: Config = toml::from_str(&format!("[project]\nname = \"t\"\n{config}")).unwrap();
        let resolved = resolve(
            "p",
            &PlanSettings::parse(Some(&plan)),
            &ConfigSettings::of(&config),
            &Assignments::new(),
        );
        PlanTerms::of(&resolved, rules, stop)
    }

    fn per_plan(extra: &[(&str, &str)]) -> Value {
        let mut plan = json!({"approval": {"value": "per_plan", "confirmed_at": DATE}});
        for (name, value) in extra {
            plan[*name] = json!({"value": value, "confirmed_at": DATE});
        }
        plan
    }

    #[test]
    fn the_terms_change_with_a_value_or_a_text_and_not_with_a_date() {
        let base = terms_of(per_plan(&[]), "", "r", "s");
        assert!(base.per_plan);
        assert!(base.bugs_covered && !base.improvements_covered);
        let mut redated = per_plan(&[]);
        redated["approval"]["confirmed_at"] = json!("2027-01-01T00:00:00Z");
        redated["confirmed_at"] = json!(DATE);
        assert_eq!(terms_of(redated, "", "r", "s"), base);
        // Line endings are not a change.
        assert_eq!(terms_of(per_plan(&[]), "", "r\r\n", "s "), base);
        // A value given the same way it would have been by default.
        let same = per_plan(&[("found_bugs", "parallel")]);
        assert_eq!(terms_of(same, "", "r", "s").hash, base.hash);

        for other in [
            terms_of(per_plan(&[]), "", "r2", "s"),
            terms_of(per_plan(&[]), "", "r", "s2"),
            // The two texts do not run into each other.
            terms_of(per_plan(&[]), "", "rs", ""),
            terms_of(per_plan(&[("found_bugs", "first")]), "", "r", "s"),
            terms_of(
                per_plan(&[]),
                "[roadmap.defaults]\nfound_improvements = \"after\"\n",
                "r",
                "s",
            ),
        ] {
            assert_ne!(other.hash, base.hash);
        }
        let none = terms_of(json!({}), "", "r", "s");
        assert!(!none.per_plan);
    }

    /// Two plans; `PL-004` of the first has no task.
    fn docs() -> Vec<DocMetadata> {
        vec![
            fixture::plan("a", "A", &["PL-001 One", "PL-002 Two", "PL-004 Four"]),
            fixture::plan("b", "B", &["PL-101 Other"]),
        ]
    }

    const AT_APPROVAL: &str = "
t1 todo PL-001
  t1.1 todo
t2 todo PL-001 #triage
t3 done PL-001
t4 todo PL-002 #found-during-loop
t5 todo PL-101";

    struct Project {
        roadmap: Roadmap,
        tree: Vec<TaskIndex>,
    }

    fn project(tree: &str) -> Project {
        let parsed = fixture::tasks(tree);
        let roadmap =
            Roadmap::build(&docs(), &HashMap::new(), || Ok::<_, ()>(&parsed[..])).unwrap();
        Project {
            roadmap,
            tree: parsed,
        }
    }

    impl Project {
        fn scope(&self, text: &str) -> Vec<ScopePart> {
            self.roadmap.recorded_scope(
                &SessionRoadmap {
                    scope: scope(text),
                    ..SessionRoadmap::default()
                }
                .refs(),
            )
        }

        fn ids(&self, tasks: &BTreeSet<usize>) -> Vec<&str> {
            tasks
                .iter()
                .map(|&t| self.roadmap.tasks[t].id.as_str())
                .collect()
        }
    }

    fn terms(bugs: bool, improvements: bool) -> Terms {
        ["d-a", "d-b"]
            .into_iter()
            .map(|doc| {
                let terms = PlanTerms {
                    per_plan: true,
                    bugs_covered: bugs,
                    improvements_covered: improvements,
                    hash: format!("h-{doc}"),
                };
                (doc.to_string(), terms)
            })
            .collect()
    }

    fn approve(project: &Project, text: &str) -> Approval {
        record(
            &project.roadmap,
            &project.scope(text),
            &terms(true, false),
            DATE,
            Some("main".to_string()),
        )
    }

    #[test]
    fn an_approval_records_the_open_work_and_the_items_without_tasks() {
        let p = project(AT_APPROVAL);
        let approval = approve(&p, "a");
        assert_eq!(approval.task_ids, ["t1.1", "t4"]);
        assert_eq!(approval.item_ids, ["PL-004"]);
        assert_eq!(
            approval.hashes,
            BTreeMap::from([("d-a".to_string(), "h-d-a".to_string())])
        );
        assert_eq!(approval.approved_at, DATE);
        assert_eq!(approval.base_branch.as_deref(), Some("main"));
        // SPEC-RMAP-012: a `triage` task is never approved by name, whatever
        // its kind, even one that would be run without waiting.
        let p_own = project(
            "t1 todo PL-001 #triage\nt2 todo PL-001 #rework #triage\n\
             t3 todo PL-001 #mainline #bug #triage\nt4 todo PL-001 #bug #triage\n\
             t5 todo PL-001 #review-followup #triage",
        );
        assert!(approve(&p_own, "a").task_ids.is_empty());
        // Only the items of the scope.
        let approval = approve(&p, "a:PL-002 b");
        assert_eq!(approval.task_ids, ["t4", "t5"]);
        assert!(approval.item_ids.is_empty());
    }

    #[test]
    fn an_approval_holds_for_its_scope_with_unchanged_per_plan_terms() {
        let p = project(AT_APPROVAL);
        let approval = approve(&p, "a:PL-001,PL-002");
        let saved = p.scope("a:PL-001,PL-002");
        let holds = |current: &str, terms: &Terms| {
            is_valid(&approval, &p.roadmap, &saved, &p.scope(current), terms)
        };
        let now = terms(true, false);
        assert!(holds("a:PL-001,PL-002", &now));
        assert!(holds("a:PL-002", &now));
        // Items or plans beyond the approved ones.
        assert!(!holds("a", &now));
        assert!(!holds("b", &now));
        assert!(!holds("a:PL-001 b", &now));
        assert!(!holds("", &now));
        for (name, change) in [
            (
                "hash",
                (|t: &mut PlanTerms| t.hash.push('!')) as fn(&mut PlanTerms),
            ),
            ("per_session", |t| t.per_plan = false),
        ] {
            let mut changed = now.clone();
            change(changed.get_mut("d-a").unwrap());
            assert!(!holds("a:PL-001", &changed), "{name}");
        }
        assert!(!holds("a:PL-001", &Terms::new()), "no terms");

        // Approved for plan A only: plan B needs its own, even within a
        // saved scope that has both.
        let approval = approve(&p, "a");
        let both = p.scope("a b");
        assert!(!is_valid(&approval, &p.roadmap, &both, &p.scope("b"), &now));
    }

    /// Plan A runs on an approval given once, plan B asks every time.
    fn only_a_per_plan() -> Terms {
        let mut terms = terms(true, true);
        terms.get_mut("d-b").unwrap().per_plan = false;
        terms
    }

    /// SPEC-RMAP-012 (R-086): each plan of a run is judged on its own.
    #[test]
    fn each_plan_of_a_run_is_judged_on_its_own() {
        let p = project(AT_APPROVAL);
        let now = only_a_per_plan();
        let approval = record(&p.roadmap, &p.scope("a b"), &now, DATE, None);
        let saved = p.scope("a b");
        let valid = |current: &str, terms: &Terms| {
            let found = valid_plans(&approval, &p.roadmap, &saved, &p.scope(current), terms);
            found
                .iter()
                .map(|&plan| p.roadmap.plans[plan].doc_id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(valid("a b", &now), ["d-a"]);
        assert_eq!(valid("b a", &now), ["d-a"]);
        assert_eq!(valid("b", &now), Vec::<&str>::new());
        assert!(!is_valid(
            &approval,
            &p.roadmap,
            &saved,
            &p.scope("a b"),
            &now
        ));
        assert!(is_valid(&approval, &p.roadmap, &saved, &p.scope("a"), &now));

        // A change of one plan ends the approval of that plan only.
        let mut changed = terms(true, true);
        changed.get_mut("d-b").unwrap().hash.push('!');
        assert_eq!(valid("a b", &changed), ["d-a"]);

        // Nor does a plan the run stretches beyond take the others with it.
        let approval = record(&p.roadmap, &p.scope("a:PL-001 b"), &now, DATE, None);
        let saved = p.scope("a:PL-001 b");
        let both = terms(true, true);
        let approval_b = record(&p.roadmap, &saved, &both, DATE, None);
        let found = valid_plans(&approval_b, &p.roadmap, &saved, &p.scope("a b"), &both);
        assert_eq!(found, BTreeSet::from([p.scope("b")[0].plan]));
        assert!(valid_plans(&approval, &p.roadmap, &saved, &p.scope(""), &now).is_empty());
    }

    #[test]
    fn work_of_a_plan_without_an_approval_is_neither_covered_nor_held_by_it() {
        let p = project(AT_APPROVAL);
        let now = only_a_per_plan();
        let approval = record(&p.roadmap, &p.scope("a b"), &now, DATE, None);
        assert!(approval.task_ids.contains(&"t5".to_string()));
        let saved = p.scope("a b");
        let covered = covered_tasks(&approval, &p.roadmap, &p.tree, &saved, &saved, &now, |_| {
            false
        });
        // t5 is work of plan B: approved by name once, but B asks every time.
        assert_eq!(p.ids(&covered), ["t1.1", "t4"]);
        let unjudged = unjudged_tasks(&approval, &p.roadmap, &saved, &saved, &now);
        assert_eq!(p.ids(&unjudged), ["t5"]);
        // What plan A's approval holds back stays with plan A: t2 is neither.
        assert!(!p.ids(&unjudged).contains(&"t2"));
    }

    #[test]
    fn a_task_of_two_plans_is_approved_by_the_plan_that_comes_first() {
        let p = project("t1 todo PL-001 PL-101");
        let now = only_a_per_plan();
        let mut approval = record(&p.roadmap, &p.scope("a b"), &now, DATE, None);
        approval.task_ids = vec!["t1".to_string()];
        for (current, covered, unjudged) in [("a b", 1, 0), ("b a", 0, 1), ("b", 0, 1)] {
            let saved = p.scope("a b");
            let current_parts = p.scope(current);
            let found = covered_tasks(
                &approval,
                &p.roadmap,
                &p.tree,
                &saved,
                &current_parts,
                &now,
                |_| false,
            );
            assert_eq!(found.len(), covered, "{current}");
            let found = unjudged_tasks(&approval, &p.roadmap, &saved, &current_parts, &now);
            assert_eq!(found.len(), unjudged, "{current}");
        }
    }

    /// The tasks of `tree` covered by an approval of plan A given at
    /// [`AT_APPROVAL`].
    fn covered(tree: &str, origin: &[&str], terms: &Terms) -> Vec<String> {
        let approval = approve(&project(AT_APPROVAL), "a");
        let p = project(tree);
        let scope = p.scope("a");
        let found = covered_tasks(
            &approval,
            &p.roadmap,
            &p.tree,
            &scope,
            &scope,
            terms,
            |id| origin.contains(&id),
        );
        p.ids(&found).into_iter().map(str::to_string).collect()
    }

    #[test]
    fn work_split_from_approved_work_is_covered_unless_it_was_found_on_the_way() {
        let tree = "
t1 todo PL-001
  t1.1 todo
    t1.1.1 todo
    t1.1.2 todo
t2 todo PL-001
t4 todo PL-002 #found-during-loop
t6 todo PL-004
t7 todo PL-001
t8 todo PL-002 #rework
t9 todo PL-004
t10 todo PL-101";
        // t2 was waiting to be sorted out; t4 was approved by name; t7 is new
        // in an item that had tasks; t10 is outside the scope.
        assert_eq!(
            covered(tree, &[], &terms(false, false)),
            ["t1.1.1", "t1.1.2", "t4", "t6", "t8", "t9"]
        );
        assert_eq!(
            covered(tree, &["t1.1.2", "t9", "t4", "t8"], &terms(false, false)),
            ["t1.1.1", "t4", "t6", "t8"]
        );
    }

    #[test]
    fn the_setting_of_their_kind_decides_for_later_bugs_and_improvements() {
        let tree = "
t4 todo PL-002 #found-during-loop
t7 todo PL-001 #bug
t8 todo PL-001 #review-followup
t9 todo PL-004 #bug";
        for (bugs, improvements, expected) in [
            // t4 was approved by name.
            (false, false, &["t4"][..]),
            (true, false, &["t4", "t7", "t9"]),
            (false, true, &["t4", "t8"]),
            (true, true, &["t4", "t7", "t8", "t9"]),
        ] {
            // Where it came from and whether it was sorted make no difference.
            assert_eq!(
                covered(tree, &["t7"], &terms(bugs, improvements)),
                expected,
                "{bugs} {improvements}"
            );
        }
        assert_eq!(
            covered("t7 todo PL-001 #bug #triage", &[], &terms(true, true)),
            ["t7"]
        );
    }

    /// SPEC-RMAP-012 AC10: the approval does not reach a task that carried
    /// `triage` when it was given, also after the label is removed.
    #[test]
    fn removing_the_label_after_the_approval_does_not_approve_the_task() {
        // t2 of `AT_APPROVAL` was labelled `triage`; here the label is gone.
        for bugs_and_improvements in [false, true] {
            let terms = terms(bugs_and_improvements, bugs_and_improvements);
            assert!(covered("t2 todo PL-001", &[], &terms).is_empty());
        }
        // A bug or an improvement is covered by the setting of its kind, not
        // by name, so only that setting reaches it.
        let tree = "t2 todo PL-001 #review-followup";
        assert!(covered(tree, &[], &terms(true, false)).is_empty());
        assert_eq!(covered(tree, &[], &terms(true, true)), ["t2"]);
    }

    #[test]
    fn a_task_of_two_plans_takes_the_setting_of_the_one_that_comes_first() {
        let p = project("t1 todo PL-001 PL-101 #bug");
        let approval = approve(&project(""), "a b");
        let mut mixed = terms(false, false);
        mixed.get_mut("d-b").unwrap().bugs_covered = true;
        for (current, covered) in [("a b", false), ("b a", true), ("b", true)] {
            let found = covered_tasks(
                &approval,
                &p.roadmap,
                &p.tree,
                &p.scope("a b"),
                &p.scope(current),
                &mixed,
                |_| false,
            );
            assert_eq!(!found.is_empty(), covered, "{current}");
        }
    }
}
