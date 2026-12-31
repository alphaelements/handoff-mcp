//! The `roadmap` key of a session: the plans it works on and what the user
//! approved of them (SPEC-RMAP-012). Whether an approval still holds is judged
//! in `roadmap::approval`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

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
