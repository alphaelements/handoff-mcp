//! The plans in the `roadmap` section of `handoff_dashboard` and
//! `handoff_get_metrics` (SPEC-RMAP-009, FR-RMAP-012). The judging and the
//! counting are [`crate::roadmap`], so both show the numbers of
//! `handoff_roadmap status`; this module reads the tasks for it.

use std::cell::OnceCell;
use std::collections::HashMap;

use anyhow::Result;
use serde_json::{json, Value};

use super::task_reader::Tasks;
use crate::roadmap::selector::ScopePart;
use crate::roadmap::status::{off_roadmap, plan_summary, OffRoadmapSummary, PlanSummary};
use crate::roadmap::{Roadmap, PLAN_DOC_TYPE};
use crate::storage::config::MilestoneConfig;
use crate::storage::docs::model::{DocMetadata, UNSET_DEV_STAGE};

/// Every plan of one project.
pub(super) struct Plans {
    roadmap: Roadmap,
    /// The `dev_stage` of the plan items that have one, by id.
    stages: HashMap<String, String>,
    off_roadmap: OffRoadmapSummary,
}

impl Plans {
    /// `read_tasks` is called only when there is a plan item. It must give the
    /// whole tree, with a placeholder for a task that cannot be read.
    pub(super) fn build(
        docs: &[DocMetadata],
        milestones: &HashMap<String, MilestoneConfig>,
        read_tasks: impl FnOnce() -> Result<Tasks>,
    ) -> Result<Self> {
        let read = OnceCell::<Tasks>::new();
        let roadmap = Roadmap::build(docs, milestones, || {
            let tasks = read_tasks()?;
            Ok::<_, anyhow::Error>(read.get_or_init(|| tasks).tree.as_slice())
        })?;
        // Not read means no plan item, so there is no roadmap to be off.
        let unreadable: Vec<String> = read
            .get()
            .into_iter()
            .flat_map(|tasks| &tasks.unreadable)
            .map(|(id, _)| id.clone())
            .collect();
        let stages = docs
            .iter()
            .filter(|d| d.doc_type == PLAN_DOC_TYPE)
            .flat_map(|d| d.verification.iter().flat_map(|v| &v.items))
            .flat_map(|item| &item.sub_items)
            .filter_map(|sub| Some((sub.stable_id.clone()?, sub.dev_stage.clone()?)))
            .collect();
        Ok(Self {
            off_roadmap: off_roadmap(&roadmap, &unreadable),
            roadmap,
            stages,
        })
    }

    /// The `dev_stage` of every item, of any plan, whose effective milestone is
    /// `milestone`.
    pub(super) fn item_stages<'a>(&'a self, milestone: &'a str) -> impl Iterator<Item = &'a str> {
        self.roadmap
            .items
            .iter()
            .filter(move |item| item.milestone.as_deref() == Some(milestone))
            .map(|item| {
                self.stages
                    .get(&item.id)
                    .map_or(UNSET_DEV_STAGE, String::as_str)
            })
    }

    /// Adds `plans` and `off_roadmap`; nothing when no plan has an item.
    pub(super) fn add_to(&self, section: &mut Value) {
        if self.roadmap.is_empty() {
            return;
        }
        let plans: Vec<PlanSummary> = (0..self.roadmap.plans.len())
            .map(|plan| plan_summary(&self.roadmap, &ScopePart { plan, items: None }))
            .collect();
        section["plans"] = json!(plans);
        section["off_roadmap"] = json!(self.off_roadmap);
    }
}
