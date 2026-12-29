//! The check of a call's arguments against the `input_schema` its tool
//! declares, for every tool and before it runs.
//!
//! A handler reads an argument it does not know, or one of another type, as
//! absent. Without this check a misspelled `dry_run` turns a preview into a
//! write, `status_filter: ["done"]` lists every task, and `decisions: "..."`
//! is dropped under "Session saved". The accepted keys come from the schema
//! itself, so they can never drift from what the tool advertises.
//!
//! JSON null counts as absent. An object the schema describes without
//! `properties` (`environment`, the `ops` of `handoff_trace_update`) is free:
//! what is in it is the business of the handler.

use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

use anyhow::{bail, Result};
use serde_json::{Map, Value};

/// `name -> input_schema` for every tool, built once: the definitions carry
/// multi-kilobyte descriptions and are not worth rebuilding per call.
fn all_schemas() -> &'static HashMap<String, Value> {
    static SCHEMAS: OnceLock<HashMap<String, Value>> = OnceLock::new();
    SCHEMAS.get_or_init(|| {
        crate::mcp::tools::all_tool_definitions()
            .into_iter()
            .map(|t| (t.name, t.input_schema))
            .collect()
    })
}

/// Errors when `arguments` has a key the tool's schema does not declare, or a
/// value that is not what it declares, at any level. All of them are named.
pub fn check_arguments(tool: &str, arguments: &Value) -> Result<()> {
    let Some(root) = all_schemas().get(tool) else {
        return Ok(());
    };
    // Every tool reads it, before it runs, to find the project.
    let own = arguments.as_object().map(|all| {
        let kept = all.iter().filter(|(key, _)| *key != "project_dir");
        Value::Object(kept.map(|(k, v)| (k.clone(), v.clone())).collect())
    });
    if let Some(dir) = arguments.get("project_dir") {
        if !dir.is_string() && !dir.is_null() {
            bail!("{tool}: 'project_dir' must be a string (got {dir}).");
        }
    }
    let mut check = Check::new(root, false);
    check.value(root, own.as_ref().unwrap_or(arguments), "");
    match check.report() {
        Some(problems) => bail!("{tool}: {problems}"),
        None => Ok(()),
    }
}

/// The same for `arguments[field]` alone, and also for a list entry in it that
/// is null or lacks a key it requires, which the handler would skip.
pub fn reject_undeclared(tool: &str, field: &str, arguments: &Value) -> Result<()> {
    let (Some(root), Some(value)) = (all_schemas().get(tool), arguments.get(field)) else {
        return Ok(());
    };
    let mut check = Check::new(root, true);
    check.value(&root["properties"][field], value, field);
    match check.report() {
        Some(problems) => bail!("{problems} Nothing was changed."),
        None => Ok(()),
    }
}

/// The known name `given` was most likely meant to be.
pub(super) fn closest<'a>(given: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (given.chars().count() / 3).clamp(1, 3);
    known
        .map(|name| (strsim::damerau_levenshtein(given, name), name))
        .filter(|(distance, _)| *distance <= limit)
        .min()
        .map(|(_, name)| name)
}

struct Check<'a> {
    root: &'a Value,
    /// Whether list entries need what they require.
    whole_entries: bool,
    unknown: Vec<String>,
    /// Where an unknown key belongs.
    hints: Vec<String>,
    /// The keys accepted where an unknown one was found.
    accepted: BTreeSet<String>,
    wrong: Vec<String>,
}

impl<'a> Check<'a> {
    fn new(root: &'a Value, whole_entries: bool) -> Self {
        Self {
            root,
            whole_entries,
            unknown: Vec::new(),
            hints: Vec::new(),
            accepted: BTreeSet::new(),
            wrong: Vec::new(),
        }
    }

    fn report(&self) -> Option<String> {
        let mut parts = Vec::new();
        if !self.unknown.is_empty() {
            parts.push(format!("unknown argument(s): {}.", self.unknown.join(", ")));
            parts.extend(self.hints.iter().cloned());
            let accepted: Vec<&str> = self.accepted.iter().map(String::as_str).collect();
            parts.push(format!("Accepted at that level: {}.", accepted.join(" | ")));
        }
        parts.extend(self.wrong.iter().map(|problem| format!("{problem}.")));
        (!parts.is_empty()).then(|| parts.join(" "))
    }

    fn is_clean(&self) -> bool {
        self.unknown.is_empty() && self.wrong.is_empty()
    }

    fn take(&mut self, other: Self) {
        self.unknown.extend(other.unknown);
        self.hints.extend(other.hints);
        self.accepted.extend(other.accepted);
        self.wrong.extend(other.wrong);
    }

    /// `schema`, or the definition its `$ref` names.
    fn resolve(&self, schema: &'a Value) -> &'a Value {
        schema
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.strip_prefix("#/$defs/"))
            .and_then(|name| self.root.get("$defs")?.get(name))
            .unwrap_or(schema)
    }

    fn value(&mut self, schema: &'a Value, value: &Value, path: &str) {
        if value.is_null() {
            return;
        }
        let schema = self.resolve(schema);
        self.alternatives(schema, value, path);
        if schema.get("type").is_some_and(|t| !has_type(t, value)) || self.is_mixed(schema, value) {
            self.wrong
                .push(format!("'{path}' must be {} (got {value})", noun(schema)));
            return;
        }
        if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
            if !allowed.contains(value) {
                self.wrong.push(format!(
                    "'{path}' must be {} (got {value})",
                    choices(allowed)
                ));
            }
        }
        let below = |least: &f64| value.as_f64().is_some_and(|n| n < *least);
        if schema["minimum"].as_f64().filter(below).is_some() {
            self.wrong
                .push(format!("'{path}' must be {} (got {value})", noun(schema)));
        }
        if let (Some(entries), Some(entry)) = (value.as_array(), schema.get("items")) {
            self.entries(self.resolve(entry), entries, path);
        }
        if let Some(object) = value.as_object() {
            self.object(schema, object, path);
        }
    }

    /// Whether `value` is a list with an entry of another type than declared:
    /// then the list as a whole is not what it has to be.
    fn is_mixed(&self, schema: &'a Value, value: &Value) -> bool {
        let entry = schema.get("items").map(|entry| self.resolve(entry));
        let (Some(declared), Some(entries)) =
            (entry.and_then(|entry| entry.get("type")), value.as_array())
        else {
            return false;
        };
        entries
            .iter()
            .any(|entry| !entry.is_null() && !has_type(declared, entry))
    }

    /// A value described by a list of alternatives has to fit one of them.
    /// Those that only say which keys go together are left to the handler.
    fn alternatives(&mut self, schema: &'a Value, value: &Value, path: &str) {
        let branches: Vec<&'a Value> = ["oneOf", "anyOf"]
            .iter()
            .filter_map(|key| schema.get(*key)?.as_array())
            .flatten()
            .map(|branch| self.resolve(branch))
            .collect();
        if branches.is_empty() || branches.iter().any(|b| b.get("type").is_none()) {
            return;
        }
        let judged = branches.iter().map(|&branch| {
            let mut one = Check::new(self.root, self.whole_entries);
            one.value(branch, value, path);
            (branch, one)
        });
        let judged: Vec<_> = judged.collect();
        if judged.iter().any(|(_, one)| one.is_clean()) {
            return;
        }
        // The problem inside the alternative that was meant says more than
        // the list of all of them.
        let mut meant = judged
            .into_iter()
            .filter(|(branch, _)| has_type(&branch["type"], value));
        match (meant.next(), meant.next()) {
            (Some((_, one)), None) => self.take(one),
            _ => {
                let nouns: Vec<String> = branches.iter().map(|b| noun(b)).collect();
                self.wrong.push(format!(
                    "'{path}' must be {} (got {value})",
                    nouns.join(" or ")
                ));
            }
        }
    }

    fn entries(&mut self, schema: &'a Value, entries: &[Value], path: &str) {
        let required = schema.get("required").and_then(Value::as_array);
        for (i, entry) in entries.iter().enumerate() {
            let path = format!("{path}[{i}]");
            self.value(schema, entry, &path);
            if !self.whole_entries {
                continue;
            }
            if entry.is_null() {
                self.wrong.push(format!("'{path}' is null"));
            } else if entry.is_object() {
                for key in required.into_iter().flatten().filter_map(Value::as_str) {
                    if entry.get(key).is_none_or(Value::is_null) {
                        self.wrong.push(format!("'{path}' needs '{key}'"));
                    }
                }
            }
        }
    }

    fn object(&mut self, schema: &'a Value, object: &Map<String, Value>, path: &str) {
        let props = schema.get("properties").and_then(Value::as_object);
        // What keys without a declaration of their own hold.
        let others = schema.get("additionalProperties");
        for (key, child) in object {
            let child_path = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            if let Some(declared) = props.and_then(|props| props.get(key)) {
                self.value(declared, child, &child_path);
            } else if let Some(declared) = others.filter(|o| o.is_object()) {
                self.value(declared, child, &child_path);
            } else if let Some(props) = props.filter(|_| others != Some(&Value::Bool(true))) {
                self.hint(key, props, &child_path, path);
                let mut names: Vec<&str> = props.keys().map(String::as_str).collect();
                names.sort_unstable();
                self.accepted.insert(names.join("/"));
                self.unknown.push(child_path);
            }
        }
    }

    /// Says where the unknown `key` was meant to be, if that can be told.
    fn hint(&mut self, key: &str, props: &Map<String, Value>, child_path: &str, path: &str) {
        let has = |schema: &Value, key: &str| schema["properties"].get(key).is_some();
        let nested = props.iter().find_map(|(name, schema)| {
            if has(schema, key) {
                return Some(name.clone());
            }
            let deeper = schema["properties"].as_object()?;
            let (inner, _) = deeper.iter().find(|(_, schema)| has(schema, key))?;
            Some(format!("{name}.{inner}"))
        });
        let hint = if let Some(parent) = nested {
            let parent = if path.is_empty() {
                parent
            } else {
                format!("{path}.{parent}")
            };
            format!("Put '{key}' inside '{parent}'.")
        } else if !path.is_empty() && has(self.root, key) {
            format!("'{key}' is an argument of its own, not part of '{path}'.")
        } else if let Some(known) = closest(key, props.keys().map(String::as_str)) {
            format!("Did you mean '{known}' instead of '{child_path}'?")
        } else {
            return;
        };
        self.hints.push(hint);
    }
}

fn has_type(declared: &Value, value: &Value) -> bool {
    match declared {
        Value::Array(types) => types.iter().any(|t| has_type(t, value)),
        Value::String(name) => match name.as_str() {
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            "null" => value.is_null(),
            _ => true,
        },
        _ => true,
    }
}

/// `one of a, b`: the values of an enum.
fn choices(allowed: &[Value]) -> String {
    let names: Vec<String> = allowed.iter().map(plain).collect();
    format!("one of {}", names.join(", "))
}

/// `a string`, `an array of strings`, ... for a schema.
fn noun(schema: &Value) -> String {
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
        return choices(allowed);
    }
    if let Some(least) = schema.get("minimum").and_then(Value::as_u64) {
        let name = schema["type"].as_str().unwrap_or("number");
        let article = if name == "integer" { "an" } else { "a" };
        return format!("{article} {name} >= {least}");
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("array") => match schema["items"]["type"].as_str() {
            Some(of @ ("string" | "integer" | "number" | "object")) => {
                format!("an array of {of}s")
            }
            _ => "an array".to_string(),
        },
        Some(name @ ("integer" | "object")) => format!("an {name}"),
        Some(name) => format!("a {name}"),
        None => "of another type".to_string(),
    }
}

/// An enum value without the quotes of a string.
fn plain(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn known_arguments_pass() {
        assert!(check_arguments(
            "handoff_trace_test_run",
            &json!({"action": "create", "scope": {"layers": ["a"], "kinds": []}, "label": "x"})
        )
        .is_ok());
    }

    #[test]
    fn unknown_top_level_argument_is_rejected_and_named() {
        let err = check_arguments("handoff_trace_lint", &json!({"dryrun": true}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("dryrun"), "{err}");
        assert!(err.contains("handoff_trace_lint"), "{err}");
    }

    #[test]
    fn unknown_scope_key_is_rejected_with_its_path() {
        let err = check_arguments(
            "handoff_trace_test_run",
            &json!({"action": "create", "scope": {"item": ["A-1"]}}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("scope.item"), "{err}");
    }

    fn error(tool: &str, arguments: Value) -> String {
        check_arguments(tool, &arguments).unwrap_err().to_string()
    }

    #[test]
    fn every_tool_refuses_an_unknown_argument() {
        for name in all_schemas().keys() {
            let text = error(name, json!({ "zzz_unknown": 1 }));
            assert!(text.contains("unknown argument(s): zzz_unknown."), "{text}");
            check_arguments(name, &json!({ "project_dir": "/p" })).unwrap();
        }
    }

    /// One wrong value for every declared argument of every tool.
    #[test]
    fn every_tool_refuses_a_value_of_another_type() {
        let mut checked = 0;
        for (name, schema) in all_schemas() {
            for (key, declared) in schema["properties"].as_object().into_iter().flatten() {
                let Some(declared) = declared.get("type").and_then(Value::as_str) else {
                    continue;
                };
                let wrong = match declared {
                    "string" => json!(["x"]),
                    "array" => json!("x"),
                    _ => json!("no"),
                };
                let text = error(name, json!({ (key.as_str()): wrong }));
                assert!(text.contains(&format!("'{key}' must be ")), "{text}");
                check_arguments(name, &json!({ (key.as_str()): null })).unwrap();
                checked += 1;
            }
        }
        assert!(checked > 400, "only {checked} arguments were checked");
    }

    #[test]
    fn a_misplaced_or_misspelled_key_is_told_where_it_belongs() {
        for (tool, arguments, hint) in [
            (
                "handoff_update_task",
                json!({ "requirement_ids": ["REQ-1"] }),
                "Put 'requirement_ids' inside 'task'.",
            ),
            (
                "handoff_update_task",
                json!({ "due_date": "2026-01-01" }),
                "Put 'due_date' inside 'task.schedule'.",
            ),
            (
                "handoff_update_task",
                json!({ "task": { "due_date": "2026-01-01" } }),
                "Put 'due_date' inside 'task.schedule'.",
            ),
            (
                "handoff_update_task",
                json!({ "task": { "move_to": "t1" } }),
                "'move_to' is an argument of its own, not part of 'task'.",
            ),
            (
                "handoff_list_tasks",
                json!({ "status_filer": "done" }),
                "Did you mean 'status_filter' instead of 'status_filer'?",
            ),
        ] {
            let text = error(tool, arguments);
            assert!(text.contains(hint), "{text}");
        }
    }

    #[test]
    fn wrong_values_are_named_at_every_level() {
        for (tool, arguments, problem) in [
            (
                "handoff_save_context",
                json!({ "decisions": "use JSON" }),
                "'decisions' must be an array of objects (got \"use JSON\")",
            ),
            (
                "handoff_save_context",
                json!({ "decisions": [{ "decision": "x", "confidence": "sure" }] }),
                "'decisions[0].confidence' must be one of confirmed, estimated, unverified",
            ),
            (
                "handoff_list_tasks",
                json!({ "status_filter": ["done"] }),
                "'status_filter' must be one of todo, in_progress, review, done, blocked, skipped (got [\"done\"])",
            ),
            (
                "handoff_list_tasks",
                json!({ "status_filter": "finished" }),
                "'status_filter' must be one of todo, in_progress",
            ),
            (
                "handoff_list_tasks",
                json!({ "limit": 0 }),
                "'limit' must be an integer >= 1 (got 0)",
            ),
            (
                "handoff_memory_save",
                json!({ "scope_paths": "src" }),
                "'scope_paths' must be an array of strings",
            ),
            (
                "handoff_doc_verify",
                json!({ "fragment_seq": "one" }),
                "'fragment_seq' must be an integer >= 0 or an array of integers",
            ),
            (
                "handoff_import_context",
                json!({ "tasks": [{ "title": "a", "children": [{ "titel": "b" }] }] }),
                "tasks[0].children[0].titel",
            ),
            (
                "handoff_trace_test_run",
                json!({ "evidence": { "path": "a.png", "vrt": { "tool": 3 } } }),
                "'evidence.vrt.tool' must be a string",
            ),
            (
                "handoff_update_calendar",
                json!({ "day_hours": { "2026-01-01": "x" } }),
                "'day_hours.2026-01-01' must be a number",
            ),
        ] {
            let text = error(tool, arguments);
            assert!(text.contains(problem), "{text}");
        }
    }

    #[test]
    fn free_objects_and_alternatives_are_accepted() {
        for (tool, arguments) in [
            (
                "handoff_save_context",
                json!({ "summary": "s", "environment": { "any": { "thing": [1] } } }),
            ),
            (
                "handoff_trace_update",
                json!({ "ops": [{ "op": "set", "item": "A", "unknown": 1 }] }),
            ),
            ("handoff_doc_verify", json!({ "fragment_seq": 1 })),
            (
                "handoff_doc_verify",
                json!({ "fragment_seq": [1, 2], "priority": null }),
            ),
            ("handoff_report", json!({ "charts": "none" })),
            (
                "handoff_roadmap",
                json!({ "settings": { "profile": null } }),
            ),
            (
                "handoff_update_task",
                json!({ "task": { "requirement_roles": { "REQ-1": "executes" } } }),
            ),
        ] {
            check_arguments(tool, &arguments).unwrap_or_else(|e| panic!("{e}"));
        }
    }

    #[test]
    fn a_list_entry_without_what_it_requires_is_refused_on_request() {
        let given = json!({ "tasks": [{ "status": "todo" }, null] });
        check_arguments("handoff_import_context", &given).unwrap();
        let text = reject_undeclared("handoff_import_context", "tasks", &given)
            .unwrap_err()
            .to_string();
        assert!(text.contains("'tasks[0]' needs 'title'"), "{text}");
        assert!(text.contains("'tasks[1]' is null"), "{text}");
    }

    /// `handoff_doctor` answers `ready`. A misspelled `results` that was
    /// dropped would make it answer for a run it never judged.
    #[test]
    fn the_doctor_is_checked_too() {
        let err = check_arguments("handoff_doctor", &json!({"result": []}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown argument(s): result."), "{err}");
        assert!(
            err.contains("results"),
            "the accepted keys are named: {err}"
        );

        let err = check_arguments(
            "handoff_doctor",
            &json!({"results": [{"id": "cmd_test", "command": "x", "exitCode": 0}]}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("results[0].exitCode"), "{err}");

        assert!(check_arguments(
            "handoff_doctor",
            &json!({
                "project_dir": "/p",
                "checks": ["cmd_test"],
                "results": [{
                    "id": "cmd_test", "command": "x", "exit_code": 0,
                    "duration_ms": 1, "output_tail": "", "error": "e"
                }]
            })
        )
        .is_ok());
    }

    /// `handoff_release_check` answers `ok` and records what it is given: a
    /// misspelled `results` or `confirm` must not be dropped.
    #[test]
    fn the_release_check_is_checked_too() {
        for (arguments, unknown) in [
            (json!({"milestone": "v1", "result": []}), "result"),
            (json!({"milestone": "v1", "confirmed": []}), "confirmed"),
            (json!({"milestones": "v1"}), "milestones"),
            (
                json!({"milestone": "v1", "results": [{"id": "tests_pass", "command": "x", "exitCode": 0}]}),
                "results[0].exitCode",
            ),
        ] {
            let err = check_arguments("handoff_release_check", &arguments)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains(&format!("unknown argument(s): {unknown}.")),
                "{arguments}: {err}"
            );
        }
        assert!(check_arguments(
            "handoff_release_check",
            &json!({
                "project_dir": "/p",
                "milestone": "v1",
                "confirm": ["manual:docs_updated"],
                "results": [{
                    "id": "tests_pass", "command": "x", "exit_code": 0,
                    "duration_ms": 1, "output_tail": "", "error": "e"
                }]
            })
        )
        .is_ok());
    }

    /// `handoff_next_step` answers for the whole project and nothing else.
    #[test]
    fn the_next_step_takes_only_the_project() {
        let err = check_arguments("handoff_next_step", &json!({"milestone": "v1"}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown argument(s): milestone."), "{err}");
        assert!(check_arguments("handoff_next_step", &json!({})).is_ok());
        assert!(check_arguments("handoff_next_step", &json!({"project_dir": "/p"})).is_ok());
    }

    #[test]
    fn dispatcher_refuses_an_unknown_trace_argument_before_running_the_tool() {
        let tmp = tempfile::tempdir().unwrap();
        let handoff_dir = tmp.path().join(".handoff");
        std::fs::create_dir_all(&handoff_dir).unwrap();
        let ctx = super::super::HandlerContext {
            agent_id: None,
            project_dir: tmp.path().to_path_buf(),
            handoff_dir,
        };
        let resp =
            super::super::handle_tool_call(&ctx, "handoff_trace_lint", &json!({"dryrun": true}));
        let result = resp.result.expect("tool result");
        assert_eq!(result["isError"], true, "{result}");
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("unknown argument"), "{text}");
        assert!(text.contains("dryrun"), "{text}");
    }
}
