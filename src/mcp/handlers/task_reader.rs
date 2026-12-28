//! The tolerant reader of the task tree, shared by everything that has to
//! answer about the tasks even when one of their files is broken:
//! `handoff_roadmap` reads through it, and automatic placement falls back to it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, FixedOffset};
use serde_json::Value;

use crate::roadmap::next::UNREADABLE_STATUS;
use crate::storage::tasks::{read_task, TaskData, TaskIndex};

/// Key of a task that names the task it was found while working on.
pub(crate) const ORIGIN_TASK_ID: &str = "origin_task_id";
/// Key of a task that names the session it was created in.
pub(crate) const CREATED_BY_SESSION: &str = "created_by_session";

/// The task tree as the roadmap reads it: whole, and with a placeholder for a
/// task whose file cannot be read instead of failing the call.
#[derive(Default)]
pub(crate) struct Tasks {
    pub(crate) tree: Vec<TaskIndex>,
    /// Ids of unreadable tasks, with why. Until the whole tree is read, the
    /// name of the directory stands in for the id.
    pub(crate) unreadable: Vec<(String, String)>,
    /// When each task was last changed or finished.
    pub(crate) updated: HashMap<String, DateTime<FixedOffset>>,
    /// Tasks that were found while working on another.
    pub(crate) with_origin: HashSet<String>,
}

impl Tasks {
    pub(crate) fn read(tasks_dir: &Path) -> Result<Self> {
        let mut tasks = Self::default();
        tasks.tree = tasks.read_level(tasks_dir)?;
        tasks.name_unreadable();
        Ok(tasks)
    }

    /// Give each unreadable task its id. Only the directory name is left of
    /// it, `{id}-{slug}`, and both parts may hold hyphens.
    fn name_unreadable(&mut self) {
        if self.unreadable.is_empty() {
            return;
        }
        let mut readable = HashSet::new();
        let mut referred = BTreeSet::new();
        referred_ids(&self.tree, &mut readable, &mut referred);
        let mut ids: HashMap<String, String> = self
            .unreadable
            .iter()
            .map(|(name, _)| (name.clone(), id_of_dir(name, &readable, &referred)))
            .collect();
        // One id for several directories would not say which is meant.
        let mut uses: HashMap<String, usize> = HashMap::new();
        for id in ids.values() {
            *uses.entry(id.clone()).or_default() += 1;
        }
        ids.retain(|_, id| uses[id.as_str()] == 1);
        rename_unreadable(&mut self.tree, &ids);
        for (name, _) in &mut self.unreadable {
            if let Some(id) = ids.get(name) {
                name.clone_from(id);
            }
        }
    }

    fn read_level(&mut self, dir: &Path) -> Result<Vec<TaskIndex>> {
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let entries = std::fs::read_dir(dir)
            .with_context(|| format!("Failed to read task dir: {}", dir.display()))?;
        let mut dirs: Vec<PathBuf> = Vec::new();
        for entry in entries {
            let entry = entry?;
            let hidden = entry.file_name().to_string_lossy().starts_with('.');
            if !hidden && entry.file_type()?.is_dir() {
                dirs.push(entry.path());
            }
        }
        dirs.sort();
        let mut level = Vec::new();
        for dir in dirs {
            let task = match read_task(&dir) {
                Ok(Some((data, status))) => Ok((data, status)),
                // A directory without a task file is no task; one with a file
                // of a status nobody knows is a task that cannot be read.
                Ok(None) if !has_task_file(&dir)? => continue,
                Ok(None) => Err("its status is not one of the task statuses".to_string()),
                Err(e) => Err(format!("{e:#}")),
            };
            let children = self.read_level(&dir)?;
            level.push(match task {
                Ok((data, status)) => self.node(data, status, children),
                Err(why) => {
                    let name = dir_name(&dir);
                    self.unreadable.push((name.clone(), why));
                    TaskIndex {
                        id: name,
                        title: String::new(),
                        status: UNREADABLE_STATUS.to_string(),
                        schedule: None,
                        dependencies: Vec::new(),
                        order: None,
                        assignee: None,
                        priority: None,
                        lock: None,
                        task_links: Vec::new(),
                        labels: Vec::new(),
                        children,
                    }
                }
            });
        }
        Ok(level)
    }

    fn node(&mut self, data: TaskData, status: String, children: Vec<TaskIndex>) -> TaskIndex {
        let last = [&data.updated_at, &data.completed_at]
            .into_iter()
            .flatten()
            .filter_map(|date| DateTime::parse_from_rfc3339(date).ok())
            .max();
        if let Some(last) = last {
            self.updated.insert(data.id.clone(), last);
        }
        let origin = data.extra.get(ORIGIN_TASK_ID).and_then(Value::as_str);
        if origin.is_some_and(|id| !id.is_empty()) {
            self.with_origin.insert(data.id.clone());
        }
        TaskIndex {
            id: data.id,
            title: data.title,
            status,
            schedule: data.schedule,
            dependencies: data.dependencies,
            order: data.order,
            assignee: data.assignee,
            priority: data.priority,
            lock: data.lock,
            task_links: data.task_links,
            labels: data.labels,
            children,
        }
    }
}

fn dir_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The ids of the readable tasks, and the ids they refer to: what they depend
/// on and the parents of subtasks.
fn referred_ids<'a>(
    tree: &'a [TaskIndex],
    readable: &mut HashSet<&'a str>,
    referred: &mut BTreeSet<&'a str>,
) {
    for task in tree {
        if task.status != UNREADABLE_STATUS {
            readable.insert(&task.id);
            referred.extend(task.dependencies.iter().map(String::as_str));
            referred.extend(task.id.rsplit_once('.').map(|(parent, _)| parent));
        }
        referred_ids(&task.children, readable, referred);
    }
}

/// The id of the unreadable task in the directory `name`: the one referred id
/// that the name starts with; without any, the head of the name if it is a
/// numbered id; and the whole name when neither settles it.
fn id_of_dir(name: &str, readable: &HashSet<&str>, referred: &BTreeSet<&str>) -> String {
    let mut known = referred.iter().copied().filter(|id| {
        !readable.contains(id)
            && name
                .strip_prefix(id)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    });
    let id = match (known.next(), known.next()) {
        (Some(id), None) => Some(id),
        (None, _) => name
            .split_once('-')
            .map(|(head, _)| head)
            .filter(|head| is_numbered_id(head) && !readable.contains(head)),
        (Some(_), Some(_)) => None,
    };
    id.unwrap_or(name).to_string()
}

/// Whether `id` has the numbered form, `t3` or `t3.1`, which holds no hyphen.
fn is_numbered_id(id: &str) -> bool {
    id.strip_prefix('t').is_some_and(|numbers| {
        numbers
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn rename_unreadable(tree: &mut [TaskIndex], ids: &HashMap<String, String>) {
    for task in tree {
        if task.status == UNREADABLE_STATUS {
            if let Some(id) = ids.get(&task.id) {
                task.id.clone_from(id);
            }
        }
        rename_unreadable(&mut task.children, ids);
    }
}

fn has_task_file(dir: &Path) -> Result<bool> {
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("_task.") && name.ends_with(".json") {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A task directory whose file is not JSON.
    fn broken(tasks: &Path, dir: &str) {
        let dir = tasks.join(dir);
        std::fs::create_dir_all(&dir).expect("task dir");
        std::fs::write(dir.join("_task.todo.json"), "not json").expect("task file");
    }

    fn unreadable_ids(tasks_dir: &Path) -> Vec<String> {
        let tasks = Tasks::read(tasks_dir).expect("the tree is read");
        tasks.unreadable.into_iter().map(|(id, _)| id).collect()
    }

    #[test]
    fn an_unreadable_task_is_named_by_the_id_in_its_directory_name() {
        let tmp = tempfile::tempdir().expect("temp dir");
        broken(tmp.path(), "t3-alpha");
        broken(tmp.path(), "t4-beta");

        assert_eq!(unreadable_ids(tmp.path()), ["t3", "t4"]);
    }

    #[test]
    fn directories_that_would_get_the_same_id_are_named_by_the_directory() {
        let tmp = tempfile::tempdir().expect("temp dir");
        broken(tmp.path(), "t3-alpha");
        broken(tmp.path(), "t3-beta");
        broken(tmp.path(), "t4-gamma");

        let tasks = Tasks::read(tmp.path()).expect("the tree is read");

        let tree: Vec<&str> = tasks.tree.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(tree, ["t3-alpha", "t3-beta", "t4"]);
        let unreadable: Vec<&str> = tasks.unreadable.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(unreadable, ["t3-alpha", "t3-beta", "t4"]);
    }
}
