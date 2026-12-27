//! From what a person calls a plan to the plan items meant (SPEC-RMAP-007).

use std::collections::BTreeSet;

use unicode_normalization::UnicodeNormalization;

use super::{PlanState, Roadmap};

/// Items of one plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopePart {
    /// Index into [`Roadmap::plans`].
    pub plan: usize,
    /// Indexes into [`Roadmap::items`]; `None` for the whole plan, including
    /// items added to it later.
    pub items: Option<BTreeSet<usize>>,
}

/// A scope as a session records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeRef {
    /// The plan document's id or slug.
    pub doc: String,
    /// Plan item ids; empty for the whole plan.
    pub items: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedBy {
    /// The selector alone.
    Selector,
    /// The selector, and among its matches the recorded scope.
    Resume,
    /// No selector: the caller's session.
    Session,
    /// No selector: the session this one continues.
    PreviousSession,
    /// No selector: there is only one active plan.
    OnlyPlan,
}

impl ResolvedBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Selector => "selector",
            Self::Resume => "resume",
            Self::Session => "session",
            Self::PreviousSession => "previous_session",
            Self::OnlyPlan => "only_plan",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Scope {
        parts: Vec<ScopePart>,
        by: ResolvedBy,
    },
    /// Several things are meant equally well. Nobody but the user can choose.
    Ambiguous(Vec<ScopePart>),
    /// No selector, and no plan with open work.
    NoPlan,
}

/// The scopes recorded for the caller.
#[derive(Debug, Clone, Default)]
pub struct Recorded {
    pub session: Vec<ScopeRef>,
    pub previous_session: Vec<ScopeRef>,
}

/// Nothing carries the name that was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoMatch;

impl Roadmap {
    /// The items a part stands for now.
    pub fn part_items(&self, part: &ScopePart) -> BTreeSet<usize> {
        match &part.items {
            Some(items) => items.clone(),
            None => self.plans[part.plan].items.clone().collect(),
        }
    }

    /// A recorded scope as it stands now. Plans and items that are gone are
    /// left out; a part all of whose items are gone does not become the whole
    /// plan.
    pub fn recorded_scope(&self, refs: &[ScopeRef]) -> Vec<ScopePart> {
        refs.iter()
            .filter_map(|r| {
                let plan = self
                    .plans
                    .iter()
                    .position(|p| p.doc_id == r.doc || p.slug == r.doc)?;
                if r.items.is_empty() {
                    return Some(ScopePart { plan, items: None });
                }
                let items: BTreeSet<usize> = self.plans[plan]
                    .items
                    .clone()
                    .filter(|&i| r.items.contains(&self.items[i].id))
                    .collect();
                (!items.is_empty()).then_some(ScopePart {
                    plan,
                    items: Some(items),
                })
            })
            .collect()
    }

    /// Whether open work is left in a scope, or why there is none.
    pub fn scope_state(&self, parts: &[ScopePart]) -> PlanState {
        self.state_of(parts.iter().flat_map(|p| self.part_items(p)))
    }

    fn is_open_work(&self, item: usize) -> bool {
        self.items[item].open && !self.items[item].complete
    }

    /// The items `selector` names, or without one the scope the caller was
    /// working on.
    pub fn resolve(
        &self,
        selector: Option<&str>,
        recorded: &Recorded,
    ) -> Result<Resolution, NoMatch> {
        let session = self.recorded_scope(&recorded.session);
        let previous = self.recorded_scope(&recorded.previous_session);
        let Some(selector) = selector else {
            return Ok(self.resolve_unnamed(session, previous));
        };
        let base = if session.is_empty() {
            previous
        } else {
            session
        };
        let name = normalized(selector.trim());

        if let Some(found) = self.by_exact_name(&name) {
            return Ok(found);
        }
        if let Some(found) = self.by_plan_title(&name, &base) {
            return Ok(found);
        }
        if let Some(found) = self.by_item(&name, &base) {
            return Ok(found);
        }
        let parts = self.finished_with_name(&name);
        if parts.is_empty() {
            return Err(NoMatch);
        }
        Ok(Resolution::Scope {
            parts,
            by: ResolvedBy::Selector,
        })
    }

    fn resolve_unnamed(&self, session: Vec<ScopePart>, previous: Vec<ScopePart>) -> Resolution {
        if !session.is_empty() {
            return Resolution::Scope {
                parts: session,
                by: ResolvedBy::Session,
            };
        }
        if self.scope_state(&previous) == PlanState::Active {
            return Resolution::Scope {
                parts: previous,
                by: ResolvedBy::PreviousSession,
            };
        }
        let mut active: Vec<ScopePart> = self.active_plans().map(whole).collect();
        match active.len() {
            0 => Resolution::NoPlan,
            1 => Resolution::Scope {
                parts: vec![active.remove(0)],
                by: ResolvedBy::OnlyPlan,
            },
            _ => Resolution::Ambiguous(active),
        }
    }

    /// A document's id or slug, an item's id, or a milestone.
    fn by_exact_name(&self, name: &str) -> Option<Resolution> {
        let is = |text: &str| normalized(text) == name;
        let mut found: Vec<Vec<ScopePart>> = Vec::new();
        for (p, plan) in self.plans.iter().enumerate() {
            if is(&plan.doc_id) || is(&plan.slug) {
                found.push(vec![whole(p)]);
            }
        }
        let named: Vec<usize> = (0..self.items.len())
            .filter(|&i| is(&self.items[i].id))
            .collect();
        found.extend(named.iter().map(|&i| self.parts_of([i])));
        let of_milestone = self.parts_of(
            (0..self.items.len()).filter(|&i| self.items[i].milestone.as_deref().is_some_and(is)),
        );
        if !of_milestone.is_empty() {
            found.push(of_milestone);
        }

        let first = found.first()?;
        let all_items = |parts: &[ScopePart]| -> BTreeSet<usize> {
            parts.iter().flat_map(|p| self.part_items(p)).collect()
        };
        if found.iter().all(|f| all_items(f) == all_items(first)) {
            return Some(Resolution::Scope {
                parts: found.swap_remove(0),
                by: ResolvedBy::Selector,
            });
        }
        let mut candidates: Vec<ScopePart> = Vec::new();
        for part in found.into_iter().flatten() {
            if !candidates.contains(&part) {
                candidates.push(part);
            }
        }
        Some(Resolution::Ambiguous(candidates))
    }

    fn by_plan_title(&self, name: &str, base: &[ScopePart]) -> Option<Resolution> {
        let mut matching: Vec<usize> = self
            .active_plans()
            .filter(|&p| contains_word(&normalized(&self.plans[p].title), name))
            .collect();
        match matching.len() {
            0 => None,
            1 => Some(Resolution::Scope {
                parts: vec![whole(matching.remove(0))],
                by: ResolvedBy::Selector,
            }),
            _ => Some(match only_recorded(&matching, base) {
                Some(plan) => Resolution::Scope {
                    parts: vec![whole(plan)],
                    by: ResolvedBy::Resume,
                },
                None => Resolution::Ambiguous(matching.into_iter().map(whole).collect()),
            }),
        }
    }

    /// Open items by a word of their title (T) or by their priority (P).
    fn by_item(&self, name: &str, base: &[ScopePart]) -> Option<Resolution> {
        let open: Vec<usize> = (0..self.items.len())
            .filter(|&i| self.is_open_work(i))
            .collect();
        let mut by_title = self.titled(&open, name);
        let mut by_priority = self.prioritized(&open, name);
        let mut by = ResolvedBy::Selector;

        let plans: BTreeSet<usize> = by_title
            .union(&by_priority)
            .map(|&i| self.items[i].plan)
            .collect();
        if plans.is_empty() {
            return None;
        }
        if plans.len() > 1 {
            let plans: Vec<usize> = plans.into_iter().collect();
            let Some(plan) = only_recorded(&plans, base) else {
                return Some(self.either(by_title, by_priority));
            };
            by_title.retain(|&i| self.items[i].plan == plan);
            by_priority.retain(|&i| self.items[i].plan == plan);
            by = ResolvedBy::Resume;
        }
        if by_title.is_empty() || by_priority.is_empty() || by_title == by_priority {
            let items: BTreeSet<usize> = by_title.union(&by_priority).copied().collect();
            return Some(Resolution::Scope {
                parts: self.parts_of(items),
                by,
            });
        }

        // Both name items of one plan, but not the same ones. What is left of
        // the recorded scope tells which was meant the last time.
        let plan = self.items[*by_title.first()?].plan;
        let left: BTreeSet<usize> = base
            .iter()
            .filter(|part| part.plan == plan)
            .flat_map(|part| self.part_items(part))
            .filter(|&i| !self.items[i].complete)
            .collect();
        let covers = |set: &BTreeSet<usize>| !left.is_empty() && left.is_subset(set);
        let meant = if left == by_title {
            Some(&by_title)
        } else if left == by_priority {
            Some(&by_priority)
        } else {
            match (covers(&by_title), covers(&by_priority)) {
                (true, false) => Some(&by_title),
                (false, true) => Some(&by_priority),
                (true, true) if by_title.len() < by_priority.len() => Some(&by_title),
                (true, true) if by_priority.len() < by_title.len() => Some(&by_priority),
                _ => None,
            }
        };
        Some(match meant {
            Some(items) => Resolution::Scope {
                parts: self.parts_of(items.iter().copied()),
                by: ResolvedBy::Resume,
            },
            None => self.either(by_title, by_priority),
        })
    }

    /// The candidates of an ambiguous name, one per plan and way to match.
    fn either(&self, by_title: BTreeSet<usize>, by_priority: BTreeSet<usize>) -> Resolution {
        let mut candidates = self.parts_of(by_title);
        for part in self.parts_of(by_priority) {
            if !candidates.contains(&part) {
                candidates.push(part);
            }
        }
        Resolution::Ambiguous(candidates)
    }

    /// Finished plans and items of that name: there is nothing left to do,
    /// which is another answer than a name nobody knows.
    fn finished_with_name(&self, name: &str) -> Vec<ScopePart> {
        let plans: Vec<ScopePart> = (0..self.plans.len())
            .filter(|&p| self.plans[p].state == PlanState::Complete)
            .filter(|&p| contains_word(&normalized(&self.plans[p].title), name))
            .map(whole)
            .collect();
        if !plans.is_empty() {
            return plans;
        }
        let finished: Vec<usize> = (0..self.items.len())
            .filter(|&i| self.items[i].open && self.items[i].complete)
            .collect();
        let items = &self.titled(&finished, name) | &self.prioritized(&finished, name);
        self.parts_of(items)
    }

    fn titled(&self, among: &[usize], name: &str) -> BTreeSet<usize> {
        let matches = |&&i: &&usize| contains_word(&normalized(&self.items[i].title), name);
        among.iter().filter(matches).copied().collect()
    }

    fn prioritized(&self, among: &[usize], name: &str) -> BTreeSet<usize> {
        let matches = |&&i: &&usize| {
            let priority = self.items[i].priority.as_deref();
            priority.is_some_and(|p| normalized(p) == name)
        };
        among.iter().filter(matches).copied().collect()
    }

    /// `items` by plan, in the order of the plans. All items of a plan are the
    /// plan, so that what is added to it later belongs too.
    fn parts_of(&self, items: impl IntoIterator<Item = usize>) -> Vec<ScopePart> {
        let mut parts: std::collections::BTreeMap<usize, BTreeSet<usize>> = Default::default();
        for item in items {
            parts.entry(self.items[item].plan).or_default().insert(item);
        }
        parts
            .into_iter()
            .map(|(plan, items)| ScopePart {
                plan,
                items: (items.len() < self.plans[plan].items.len()).then_some(items),
            })
            .collect()
    }
}

fn whole(plan: usize) -> ScopePart {
    ScopePart { plan, items: None }
}

/// The one plan of `plans` that the recorded scope is about.
fn only_recorded(plans: &[usize], base: &[ScopePart]) -> Option<usize> {
    let mut recorded = plans
        .iter()
        .copied()
        .filter(|p| base.iter().any(|part| part.plan == *p));
    let only = recorded.next()?;
    recorded.next().is_none().then_some(only)
}

fn normalized(text: &str) -> String {
    text.nfkc().collect::<String>().to_lowercase()
}

/// Whether `word` stands in `text` by itself: `p0` is not in `p01` and `v0.5`
/// not in `v0.5.1`, but both are in a sentence without spaces around them, as
/// in Japanese. Both must be [`normalized`].
fn contains_word(text: &str, word: &str) -> bool {
    let alnum = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let (first, last) = (word.chars().next(), word.chars().next_back());
    text.char_indices().any(|(at, _)| {
        let Some(rest) = text[at..].strip_prefix(word) else {
            return false;
        };
        let left = text[..at].chars().next_back();
        let mut after = rest.chars();
        let (right, right2) = (after.next(), after.next());
        let cut_left = alnum(first) && (alnum(left) || (left == Some('.') && digit(first)));
        let cut_right = alnum(last) && (alnum(right) || (right == Some('.') && digit(right2)));
        !word.is_empty() && !cut_left && !cut_right
    })
}

#[cfg(test)]
mod tests {
    use super::super::fixture::*;
    use super::*;
    use crate::storage::docs::DocMetadata;

    /// `scope: a[PL-001 PL-002] b` / `ambiguous: ...` / `none` / `no match`
    fn shown(roadmap: &Roadmap, result: &Result<Resolution, NoMatch>) -> String {
        let show = |parts: &[ScopePart]| -> String {
            let one = |part: &ScopePart| {
                let slug = &roadmap.plans[part.plan].slug;
                match &part.items {
                    None => slug.clone(),
                    Some(items) => {
                        let ids: Vec<&str> = items
                            .iter()
                            .map(|&i| roadmap.items[i].id.as_str())
                            .collect();
                        format!("{slug}[{}]", ids.join(" "))
                    }
                }
            };
            parts.iter().map(one).collect::<Vec<_>>().join(" ")
        };
        match result {
            Ok(Resolution::Scope { parts, by }) => format!("{}: {}", by.as_str(), show(parts)),
            Ok(Resolution::Ambiguous(parts)) => format!("ambiguous: {}", show(parts)),
            Ok(Resolution::NoPlan) => "no plan".to_string(),
            Err(NoMatch) => "no match".to_string(),
        }
    }

    /// `a` is the whole plan, `a:PL-001,PL-002` some items of it.
    fn refs(text: &str) -> Vec<ScopeRef> {
        text.split_whitespace()
            .map(|part| {
                let (doc, items) = part.split_once(':').unwrap_or((part, ""));
                let items = items.split(',').filter(|i| !i.is_empty());
                ScopeRef {
                    doc: doc.to_string(),
                    items: items.map(str::to_string).collect(),
                }
            })
            .collect()
    }

    /// An empty `selector` is none.
    fn resolve(roadmap: &Roadmap, selector: &str, previous: &str) -> String {
        let recorded = Recorded {
            previous_session: refs(previous),
            ..Default::default()
        };
        let selector = (!selector.is_empty()).then_some(selector);
        shown(roadmap, &roadmap.resolve(selector, &recorded))
    }

    #[test]
    fn words_end_at_ascii_letters_digits_and_version_dots() {
        for (text, word, found) in [
            ("p0 計画", "p0", true),
            ("第p0段階", "p0", true),
            ("p01 準備", "p0", false),
            ("xp0", "p0", false),
            ("p0-a", "p0", true),
            ("p01 と p0", "p0", true),
            ("v0.5.1 計画", "v0.5", false),
            ("v0.5. おわり", "v0.5", true),
            ("v0.5", "5", false),
            ("計画書", "計画", true),
            ("1.p0 基盤", "p0", true),
            ("x1-1-1", "1-1", true),
            ("anything", "", false),
        ] {
            assert_eq!(contains_word(text, word), found, "{text} / {word}");
        }
    }

    /// Two plans with a P0 item each; `b` also has one with P0 in its title.
    fn two_plans() -> Vec<DocMetadata> {
        vec![
            plan(
                "a",
                "KiCad 連携",
                &[
                    "PL-101 出力 | priority=P0 | milestone=v1",
                    "PL-102 仕上げ | priority=P1",
                ],
            ),
            plan(
                "b",
                "検査",
                &[
                    "PL-201 P0 基盤 | priority=P1",
                    "PL-202 本体 | priority=P0 | milestone=v1",
                ],
            ),
        ]
    }

    #[test]
    fn exact_names_come_first() {
        let r = roadmap(&two_plans(), &[], "");
        for (selector, expected) in [
            ("a", "selector: a"),
            ("d-b", "selector: b"),
            ("  A ", "selector: a"),
            ("pl-201", "selector: b[PL-201]"),
            ("v1", "selector: a[PL-101] b[PL-202]"),
            ("ｖ１", "selector: a[PL-101] b[PL-202]"),
            ("KiCad", "selector: a"),
            ("検査", "selector: b"),
            ("本体", "selector: b[PL-202]"),
            ("P1", "ambiguous: a[PL-102] b[PL-201]"),
            ("nothing", "no match"),
        ] {
            assert_eq!(resolve(&r, selector, ""), expected, "{selector}");
        }
    }

    #[test]
    fn a_name_of_two_different_things_is_ambiguous() {
        let docs = [plan("alpha", "A", &["PL-1 x | milestone=alpha", "PL-2 y"])];
        let r = roadmap(&docs, &[], "");
        assert_eq!(
            resolve(&r, "alpha", "alpha"),
            "ambiguous: alpha alpha[PL-1]"
        );
        let docs = [
            plan("alpha", "A", &["PL-1 x | milestone=alpha"]),
            plan("beta", "B", &["PL-2 y | milestone=alpha", "PL-3 z"]),
        ];
        let r = roadmap(&docs, &[], "");
        assert_eq!(resolve(&r, "alpha", ""), "ambiguous: alpha beta[PL-2]");
        // Both mean the same items.
        let docs = [plan("alpha", "A", &["PL-1 x | milestone=alpha"])];
        assert_eq!(
            resolve(&roadmap(&docs, &[], ""), "alpha", ""),
            "selector: alpha"
        );
    }

    #[test]
    fn the_recorded_scope_settles_which_plan_is_meant() {
        let r = roadmap(&two_plans(), &[], "");
        for (previous, expected) in [
            ("", "ambiguous: b[PL-201] a[PL-101] b[PL-202]"),
            ("a", "resume: a[PL-101]"),
            ("a:PL-102", "resume: a[PL-101]"),
            ("a b", "ambiguous: b[PL-201] a[PL-101] b[PL-202]"),
            // Within b, the title and the priority name different items.
            ("b", "ambiguous: b[PL-201] b[PL-202]"),
            ("b:PL-202", "resume: b[PL-202]"),
            ("b:PL-201", "resume: b[PL-201]"),
        ] {
            assert_eq!(resolve(&r, "P0", previous), expected, "{previous}");
        }
        let titles = [
            plan("x", "P0 one", &["PL-1 a"]),
            plan("y", "P0 two", &["PL-2 b"]),
        ];
        let r = roadmap(&titles, &[], "");
        assert_eq!(resolve(&r, "P0", ""), "ambiguous: x y");
        assert_eq!(resolve(&r, "P0", "y:PL-2"), "resume: y");
    }

    /// SPEC-RMAP-007 AC4, AC8, AC9 and the rules (i) to (iii).
    #[test]
    fn what_is_left_of_the_recorded_scope_settles_title_against_priority() {
        let one_of_both = [plan(
            "a",
            "A",
            &[
                "PL-1 P0 基盤 | priority=P0",
                "PL-2 x | priority=P0",
                "PL-3 y",
            ],
        )];
        for (previous, expected) in [
            ("", "ambiguous: a[PL-1] a[PL-1 PL-2]"),
            ("a:PL-1", "resume: a[PL-1]"),
            ("a:PL-1,PL-2", "resume: a[PL-1 PL-2]"),
            ("a:PL-2", "resume: a[PL-1 PL-2]"),
            ("a:PL-3", "ambiguous: a[PL-1] a[PL-1 PL-2]"),
            ("a", "ambiguous: a[PL-1] a[PL-1 PL-2]"),
        ] {
            let r = roadmap(&one_of_both, &[], "");
            assert_eq!(resolve(&r, "P0", previous), expected, "{previous}");
        }

        let docs = [plan(
            "a",
            "A",
            &[
                "PL-1 P0 基盤 | priority=P0",
                "PL-2 P0 拡張 | priority=P0",
                "PL-3 x | priority=P0",
            ],
        )];
        let r = roadmap(&docs, &[], "t1 done PL-1");
        assert_eq!(
            resolve(&r, "P0", "a:PL-1,PL-2,PL-3"),
            "resume: a[PL-2 PL-3]"
        );

        let docs = [plan("a", "A", &["PL-1 P0 x", "PL-2 y | priority=P0"])];
        let r = roadmap(&docs, &[], "");
        assert_eq!(
            resolve(&r, "P0", "a:PL-1,PL-2"),
            "ambiguous: a[PL-1] a[PL-2]"
        );
    }

    #[test]
    fn a_plan_of_that_name_comes_before_items_of_that_priority() {
        let docs = [
            plan("a", "Ｐ０ 計画", &["PL-1 x | priority=P1"]),
            plan("b", "B", &["PL-2 y | priority=P0", "PL-3 z"]),
        ];
        assert_eq!(resolve(&roadmap(&docs, &[], ""), "P0", ""), "selector: a");
    }

    #[test]
    fn titles_match_by_word() {
        for (title, expected) in [
            ("P01 準備", "no match"),
            ("第P0段階", "selector: a[PL-1]"),
            ("第Ｐ０段階", "selector: a[PL-1]"),
            ("1.P0 基盤", "selector: a[PL-1]"),
        ] {
            let docs = [plan("a", "A", &[&format!("PL-1 {title}"), "PL-2 y"])];
            let r = roadmap(&docs, &[], "");
            assert_eq!(resolve(&r, "P0", ""), expected, "{title}");
        }
    }

    #[test]
    fn an_empty_name_names_nothing() {
        let r = roadmap(&two_plans(), &[], "");
        for selector in ["", "  ", "\u{3000}"] {
            let got = r.resolve(Some(selector), &Recorded::default());
            assert_eq!(got, Err(NoMatch), "{selector:?}");
        }
    }

    /// What is added to the plan later belongs to the scope too.
    #[test]
    fn a_milestone_of_the_whole_plan_means_the_plan() {
        let docs = [plan(
            "a",
            "A",
            &["PL-1 x | milestone=v2", "PL-2 y | milestone=v2"],
        )];
        assert_eq!(resolve(&roadmap(&docs, &[], ""), "v2", ""), "selector: a");
    }

    #[test]
    fn the_state_of_a_finished_scope_tells_why_nothing_is_left() {
        let docs = [plan(
            "a",
            "A",
            &["PL-1 x | milestone=v1", "PL-2 y | milestone=v1"],
        )];
        for (tree, state) in [
            ("t1 done PL-1", PlanState::Closed),
            ("t1 done PL-1 PL-2", PlanState::Complete),
        ] {
            let r = roadmap(&docs, &[("v1", "released")], tree);
            let Ok(Resolution::Scope { parts, .. }) = r.resolve(Some("a"), &Recorded::default())
            else {
                panic!("{tree}");
            };
            assert_eq!(r.scope_state(&parts), state, "{tree}");
        }
    }

    #[test]
    fn closed_items_are_not_meant_and_finished_ones_are_complete() {
        let docs = [
            plan("old", "Old", &["PL-1 x | priority=P1 | milestone=v1"]),
            plan(
                "new",
                "New",
                &["PL-2 y | priority=P1", "PL-3 z | priority=P0"],
            ),
        ];
        let released = [("v1", "released")];
        let r = roadmap(&docs, &released, "t1 todo PL-1\nt3 done PL-3");
        assert_eq!(resolve(&r, "P1", ""), "selector: new[PL-2]");
        assert_eq!(resolve(&r, "P0", ""), "selector: new[PL-3]");
        assert_eq!(resolve(&r, "Old", ""), "selector: old", "its slug");
        let r = roadmap(&docs, &released, "t2 done PL-2\nt3 done PL-3");
        assert_eq!(resolve(&r, "", ""), "no plan");
    }

    #[test]
    fn without_a_name_the_work_goes_on_where_it_was() {
        let r = roadmap(&two_plans(), &[], "");
        assert_eq!(resolve(&r, "", ""), "ambiguous: a b");
        assert_eq!(resolve(&r, "", "b:PL-202"), "previous_session: b[PL-202]");
        let recorded = Recorded {
            session: refs("a"),
            previous_session: refs("b"),
        };
        assert_eq!(shown(&r, &r.resolve(None, &recorded)), "session: a");

        // What the last session worked on is finished, or gone.
        let r = roadmap(&two_plans(), &[], "t1 done PL-201 PL-202");
        for previous in ["b", "gone", "a:PL-999"] {
            assert_eq!(resolve(&r, "", previous), "only_plan: a", "{previous}");
        }
        // The caller's own finished scope does not turn into another plan.
        let recorded = Recorded {
            session: refs("b"),
            ..Default::default()
        };
        assert_eq!(shown(&r, &r.resolve(None, &recorded)), "session: b");
    }
}
