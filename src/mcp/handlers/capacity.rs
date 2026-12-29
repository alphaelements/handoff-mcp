use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde_json::{json, Value};

use super::HandlerContext;
use crate::scheduling::calendar::{parse_calendar_for, Calendar};
use crate::storage::config::read_config;
use crate::storage::tasks::{build_task_index, is_terminal_status, TaskIndex};

pub fn handle(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;
    let config_path = handoff.join("config.toml");
    let tasks_dir = handoff.join("tasks");

    let start_date_str = arguments
        .get("start_date")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'start_date' parameter is required (YYYY-MM-DD)"))?;
    let end_date_str = arguments
        .get("end_date")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'end_date' parameter is required (YYYY-MM-DD)"))?;
    let assignee_filter = arguments.get("assignee").and_then(|v| v.as_str());

    let start = NaiveDate::parse_from_str(start_date_str, "%Y-%m-%d")
        .with_context(|| format!("Invalid start_date: {start_date_str}"))?;
    let end = NaiveDate::parse_from_str(end_date_str, "%Y-%m-%d")
        .with_context(|| format!("Invalid end_date: {end_date_str}"))?;

    if end < start {
        anyhow::bail!("end_date must be >= start_date");
    }

    let calendar = parse_calendar_for(&config_path, assignee_filter)?;

    let mut days: Vec<Value> = Vec::new();
    let mut total_hours: f64 = 0.0;
    let mut work_days: u32 = 0;

    let mut date = start;
    while date <= end {
        let hours = calendar.capacity_for(&date);
        if hours > 0.0 {
            work_days += 1;
            total_hours += hours;
        }
        days.push(json!({
            "date": date.format("%Y-%m-%d").to_string(),
            "capacity_hours": hours,
            "overwork_limit_hours": calendar.overwork_limit_hours(&date),
            "allocated_hours": 0.0,
        }));
        date += chrono::Duration::days(1);
    }

    // Calculate allocated hours from tasks
    let multiplier = read_config(&config_path)
        .map(|c| c.settings.ai_estimate_multiplier)
        .unwrap_or(0.2);
    if tasks_dir.exists() {
        let (tree, _) = build_task_index(&tasks_dir, u32::MAX)?;
        allocate_task_hours(
            &tree,
            assignee_filter,
            &calendar,
            &start,
            &end,
            &mut days,
            multiplier,
        );
    }

    let allocated_hours: f64 = days
        .iter()
        .filter_map(|d| d.get("allocated_hours").and_then(|v| v.as_f64()))
        .sum();

    let result = json!({
        "work_days": work_days,
        "overwork_limit_percent": calendar.overwork_limit_percent,
        "total_hours": total_hours,
        "allocated_hours": allocated_hours,
        "available_hours": (total_hours - allocated_hours).max(0.0),
        "days": days,
    });

    serde_json::to_string_pretty(&result).map_err(Into::into)
}

fn allocate_task_hours(
    tree: &[TaskIndex],
    assignee_filter: Option<&str>,
    calendar: &Calendar,
    start: &NaiveDate,
    end: &NaiveDate,
    days: &mut [Value],
    multiplier: f64,
) {
    for node in tree {
        if is_terminal_status(&node.status) {
            continue;
        }

        let matches_assignee = match assignee_filter {
            Some(f) => node.assignee.as_deref() == Some(f),
            None => true,
        };

        if matches_assignee {
            if let Some(ref sched) = node.schedule {
                if let (Some(ref sd), Some(ref dd)) = (&sched.start_date, &sched.due_date) {
                    if let (Ok(task_start), Ok(task_end)) = (
                        NaiveDate::parse_from_str(sd, "%Y-%m-%d"),
                        NaiveDate::parse_from_str(dd, "%Y-%m-%d"),
                    ) {
                        // remaining_hours is already actual AI-effort progress, so it
                        // is used as-is; the raw estimate is human-effort and gets the
                        // AI multiplier applied to derive AI-effort allocation.
                        let est = match sched.remaining_hours {
                            Some(rem) => rem,
                            None => sched.estimate_hours.unwrap_or(0.0) * multiplier,
                        };
                        let overlap_start = (*start).max(task_start);
                        let overlap_end = (*end).min(task_end);
                        if overlap_start <= overlap_end {
                            // Both ends belong to the task. Its hours go to its
                            // work days, or to all days when it has none.
                            let span = || task_start.iter_days().take_while(|d| *d <= task_end);
                            let work_days =
                                span().filter(|d| calendar.capacity_for(d) > 0.0).count();
                            let shares = if work_days > 0 {
                                work_days
                            } else {
                                span().count()
                            };
                            let hours_per_day = est / shares as f64;

                            let mut date = overlap_start;
                            while date <= overlap_end {
                                if work_days > 0 && calendar.capacity_for(&date) <= 0.0 {
                                    date += chrono::Duration::days(1);
                                    continue;
                                }
                                let idx = (date - *start).num_days() as usize;
                                if idx < days.len() {
                                    if let Some(obj) = days[idx].as_object_mut() {
                                        let cur = obj
                                            .get("allocated_hours")
                                            .and_then(|v| v.as_f64())
                                            .unwrap_or(0.0);
                                        obj.insert(
                                            "allocated_hours".to_string(),
                                            json!(cur + hours_per_day),
                                        );
                                    }
                                }
                                date += chrono::Duration::days(1);
                            }
                        }
                    }
                }
            }
        }

        allocate_task_hours(
            &node.children,
            assignee_filter,
            calendar,
            start,
            end,
            days,
            multiplier,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capacity(config: &str, args: Value) -> Value {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff_dir).unwrap();
        std::fs::write(handoff_dir.join("config.toml"), config).unwrap();
        let ctx = HandlerContext {
            agent_id: None,
            project_dir: tmp.path().to_path_buf(),
            handoff_dir,
        };
        serde_json::from_str(&handle(&ctx, &args).unwrap()).unwrap()
    }

    fn week() -> Value {
        // 2026-06-22 is a Monday; the range covers Monday..Sunday.
        json!({ "start_date": "2026-06-22", "end_date": "2026-06-28" })
    }

    #[test]
    fn overwork_limit_defaults_to_150_percent_of_capacity() {
        let v = capacity("[project]\nname = \"p\"\n", week());
        assert_eq!(v["overwork_limit_percent"], 150.0);
        assert_eq!(v["days"][0]["capacity_hours"], 8.0);
        assert_eq!(v["days"][0]["overwork_limit_hours"], 12.0);
        // Sunday is closed: no capacity, so no overwork headroom either.
        assert_eq!(v["days"][6]["overwork_limit_hours"], 0.0);
    }

    #[test]
    fn overwork_limit_percent_from_config_is_reported() {
        let v = capacity("[calendar]\noverwork_limit_percent = 200\n", week());
        assert_eq!(v["overwork_limit_percent"], 200.0);
        assert_eq!(v["days"][0]["overwork_limit_hours"], 16.0);
    }

    #[test]
    fn capacity_totals_ignore_max_utilization() {
        let v = capacity("[calendar]\nmax_utilization = 50\n", week());
        assert_eq!(v["total_hours"], 40.0);
    }

    /// `allocated_hours` per day of `week()` for one open task with 10 hours
    /// left between the two dates.
    fn allocation(start: &str, due: &str) -> (Vec<f64>, f64) {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = HandlerContext {
            agent_id: None,
            project_dir: tmp.path().to_path_buf(),
            handoff_dir: tmp.path().join(".handoff"),
        };
        let call = |tool: &str, args: Value| {
            let result = super::super::handle_tool_call(&ctx, tool, &args)
                .result
                .unwrap();
            assert_ne!(result["isError"], json!(true), "{tool}: {result}");
        };
        call("handoff_init", json!({ "project_name": "p" }));
        call(
            "handoff_update_task",
            json!({ "task": { "title": "T", "schedule": {
                "start_date": start, "due_date": due, "remaining_hours": 10.0 } } }),
        );
        let v: Value = serde_json::from_str(&handle(&ctx, &week()).unwrap()).unwrap();
        let hours = |d: &Value| d["allocated_hours"].as_f64().unwrap();
        (
            v["days"].as_array().unwrap().iter().map(hours).collect(),
            hours(&v),
        )
    }

    #[test]
    fn a_task_is_allocated_its_hours_once() {
        // One day, two days, a whole week, and a start before the range.
        assert_eq!(allocation("2026-06-22", "2026-06-22").1, 10.0);
        let (days, total) = allocation("2026-06-22", "2026-06-23");
        assert_eq!(days[..3], [5.0, 5.0, 0.0]);
        assert_eq!(total, 10.0);
        assert_eq!(
            allocation("2026-06-22", "2026-06-28").0,
            [2.0, 2.0, 2.0, 2.0, 2.0, 0.0, 0.0]
        );
        // Friday before the range and its Monday: half of it lies outside.
        assert_eq!(allocation("2026-06-19", "2026-06-22").1, 5.0);
    }

    #[test]
    fn a_task_on_closed_days_only_still_counts() {
        let (days, total) = allocation("2026-06-27", "2026-06-28");
        assert_eq!(days[5..], [5.0, 5.0]);
        assert_eq!(total, 10.0);
    }
}
