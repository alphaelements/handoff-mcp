//! `--key value` flags to tool arguments.
//!
//! The tool's own input schema decides everything about a flag: whether it
//! exists, where its value goes, and what type it has. A flag the schema does
//! not know, or a value that is not of its type, is an error raised before the
//! tool runs. Neither may be dropped or guessed at: handlers read a value of
//! the wrong type as absent, so a guess turns a mistyped command into a wider
//! or an emptier one that reports success.

use anyhow::{bail, Result};
use serde_json::{json, Map, Value};

const UPDATE_TASK: &str = "handoff_update_task";
const TRACE_TREE: &str = "handoff_trace_tree";
const TRACE_TASKS: &str = "handoff_trace_tasks";
const ROADMAP: &str = "handoff_roadmap";

/// Flags given as `name=value`, as often as needed, that fill one object
/// argument: (tool, flag, argument). The value `null` is JSON null.
const PAIR_FLAGS: &[(&str, &str, &str)] = &[
    (ROADMAP, "set", "settings"),
    (ROADMAP, "override", "overrides"),
];

/// List flags that may be repeated, each time adding to the list.
const REPEATABLE_LISTS: &[(&str, &str)] = &[(ROADMAP, "reset")];

/// Free-text flags whose value is always the next argument, even when it
/// starts with `--`.
const VALUE_REQUIRED_FLAGS: &[&str] = &["reason"];

/// Flags every command has or the command line adds to a tool (`dispatch` takes
/// the latter out again before the tool is called). All of them are text.
fn is_cli_only(tool_name: &str, key: &str) -> bool {
    match key {
        // A global option: the project is resolved before the tool runs.
        "project_dir" => true,
        "agent_id" => super::claim::takes_identity(tool_name),
        "body_file" => tool_name == "handoff_doc_save",
        "format" => tool_name == TRACE_TREE || tool_name == ROADMAP,
        _ => false,
    }
}

/// Tools that replace a stored list with the one they are given.
fn replaces_stored_lists(tool_name: &str) -> bool {
    matches!(
        tool_name,
        UPDATE_TASK
            | "handoff_doc_save"
            | "handoff_update_labels"
            | "handoff_update_milestone"
            | "handoff_update_assignee"
            | "handoff_update_calendar"
    )
}

/// Parses `--key value` flags into the arguments of `tool_name`.
///
/// - Dashes in a key are underscores in the argument name (`--project-dir`).
/// - A list takes one value, a comma-separated list, or a JSON array.
/// - An object takes JSON.
/// - `--key=value` takes the value verbatim; `--key -- <value>` takes the next
///   argument even when it starts with `--`, and `--reason` always does.
/// - A flag without a value is `true`, and only a boolean flag may go without.
/// - Some arguments are nested (`handoff_update_task` takes `{"task": {...}}`);
///   their fields are flags of their own (see [`route`]).
pub(super) fn parse_flags(args: &[String], tool_name: &str) -> Result<Value> {
    let schema = tool_schema(tool_name)?;
    let mut map = Map::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let Some(flag) = arg.strip_prefix("--") else {
            bail!("Unexpected positional argument: {arg}");
        };
        let next = args.get(i + 1);
        let (name, raw) = if let Some((name, value)) = flag.split_once('=') {
            (name, Some(value))
        } else if VALUE_REQUIRED_FLAGS.contains(&flag) {
            i += usize::from(next.is_some());
            (flag, next.map(String::as_str))
        } else if next.is_some_and(|n| n == "--") && args.get(i + 2).is_some() {
            i += 2;
            (flag, Some(args[i].as_str()))
        } else if let Some(value) = next.filter(|n| !n.starts_with("--")) {
            i += 1;
            (flag, Some(value.as_str()))
        } else {
            (flag, None)
        };
        i += 1;

        let key = name.replace('-', "_");
        let Some(target) = route(&schema, tool_name, &key) else {
            bail!(
                "Unknown flag --{name}. Accepted flags: {}",
                accepted_flags(&schema, tool_name).join(", ")
            );
        };
        let value = match raw {
            Some(raw) if is_pair_flag(tool_name, &key) => parse_pair(raw, name)?,
            Some(raw) => parse_value(raw, name, &target.schema)?,
            None if target.accepts("boolean") => Value::Bool(true),
            None => {
                bail!("--{name} needs a value (write --{name}=<value> for one that starts with --)")
            }
        };
        if raw.is_some_and(|r| r.trim() == "null") && target.is_only("array") {
            bail!("--{name} needs a list (got null); pass '[]' for an empty one");
        }
        let clears_list = value.as_array().is_some_and(Vec::is_empty)
            && !raw.is_some_and(|r| r.trim_start().starts_with('['));
        if clears_list && replaces_stored_lists(tool_name) {
            bail!(
                "--{name} needs at least one value: an empty one would clear the whole list. \
                 Pass '[]' to clear it on purpose."
            );
        }
        if REPEATABLE_LISTS.contains(&(tool_name, key.as_str())) {
            let list = append_to(map.get(&target.key), value);
            map.insert(target.key, list);
        } else {
            insert(&mut map, &target, name, value)?;
        }
    }
    Ok(Value::Object(map))
}

fn tool_schema(tool_name: &str) -> Result<Value> {
    crate::mcp::tools::all_tool_definitions()
        .into_iter()
        .find(|t| t.name == tool_name)
        .map(|t| t.input_schema)
        .ok_or_else(|| anyhow::anyhow!("{tool_name} has no definition"))
}

/// Where a flag's value goes, and what it may be.
struct Target {
    /// The objects the argument is nested in, outermost first.
    parents: &'static [&'static str],
    key: String,
    schema: Value,
}

impl Target {
    fn is_only(&self, type_name: &str) -> bool {
        alternatives(&self.schema)
            .iter()
            .all(|a| type_of(a) == type_name)
    }

    fn accepts(&self, type_name: &str) -> bool {
        alternatives(&self.schema)
            .iter()
            .any(|a| type_of(a) == type_name)
    }
}

/// The nested objects whose fields are flags of their own. An object listed
/// first wins a name found in several.
fn nested_objects(tool_name: &str) -> &'static [&'static [&'static str]] {
    match tool_name {
        UPDATE_TASK => &[&["task"], &["task", "schedule"]],
        TRACE_TREE => &[&["filter"]],
        TRACE_TASKS => &[&["select"]],
        _ => &[],
    }
}

fn is_pair_flag(tool_name: &str, key: &str) -> bool {
    PAIR_FLAGS
        .iter()
        .any(|(tool, flag, _)| (*tool, *flag) == (tool_name, key))
}

/// `name=value` as a one-entry object.
fn parse_pair(raw: &str, name: &str) -> Result<Value> {
    match raw.split_once('=') {
        Some((key, value)) if !key.is_empty() => {
            let value = match value {
                "null" => Value::Null,
                text => json!(text),
            };
            Ok(Value::Object(Map::from_iter([(key.to_string(), value)])))
        }
        _ => bail!("--{name} needs name=value (got {raw:?})"),
    }
}

/// The list `added` behind what is already `there`.
fn append_to(there: Option<&Value>, added: Value) -> Value {
    match (there, added) {
        (Some(Value::Array(there)), Value::Array(added)) => {
            Value::Array(there.iter().cloned().chain(added).collect())
        }
        (_, added) => added,
    }
}

/// The argument name behind a flag that is spelled differently.
fn argument_name<'a>(tool_name: &str, key: &'a str) -> &'a str {
    if let Some((.., argument)) = PAIR_FLAGS
        .iter()
        .find(|(tool, flag, _)| (*tool, *flag) == (tool_name, key))
    {
        return argument;
    }
    match (tool_name, key) {
        // `task get` and the others name the task with `--task-id`.
        (UPDATE_TASK, "task_id") => "id",
        ("handoff_trace_matrix", "output") => "output_file",
        // The plain names would read as the tool's own arguments.
        (TRACE_TREE, "filter_state") => "state",
        (TRACE_TREE, "filter_priority") => "priority",
        (TRACE_TREE, "filter_suspect") => "suspect",
        (TRACE_TREE, "filter_kind") => "kind",
        _ => key,
    }
}

fn properties_at<'a>(schema: &'a Value, parents: &[&str]) -> Option<&'a Map<String, Value>> {
    let mut node = schema;
    for parent in parents {
        node = node.get("properties")?.get(parent)?;
    }
    node.get("properties")?.as_object()
}

/// The argument `key` names, or `None` when the tool has no such flag.
fn route(schema: &Value, tool_name: &str, key: &str) -> Option<Target> {
    if is_cli_only(tool_name, key) {
        return Some(Target {
            parents: &[],
            key: key.to_string(),
            schema: json!({"type": "string"}),
        });
    }
    let name = argument_name(tool_name, key);
    // `trace tree --state` would be a second spelling of `--filter-state`.
    if tool_name == TRACE_TREE && matches!(key, "state" | "priority" | "suspect" | "kind") {
        return None;
    }
    std::iter::once(&[] as &'static [&'static str])
        .chain(nested_objects(tool_name).iter().copied())
        .find_map(|parents| {
            properties_at(schema, parents)?.get(name).map(|s| Target {
                parents,
                key: name.to_string(),
                schema: s.clone(),
            })
        })
}

/// Whether the tool has the flag `name` (without its dashes in front).
#[cfg(test)]
pub(super) fn accepts_flag(tool_name: &str, name: &str) -> bool {
    let schema = tool_schema(tool_name).unwrap();
    route(&schema, tool_name, &name.replace('-', "_")).is_some()
}

/// Every flag of the tool, as written on the command line.
fn accepted_flags(schema: &Value, tool_name: &str) -> Vec<String> {
    let mut keys: Vec<String> = std::iter::once(&[] as &[&str])
        .chain(nested_objects(tool_name).iter().copied())
        .filter_map(|parents| properties_at(schema, parents))
        .flat_map(|props| props.keys().cloned())
        .chain(
            [
                "project_dir",
                "agent_id",
                "body_file",
                "format",
                "filter_state",
                "filter_priority",
                "filter_suspect",
                "filter_kind",
            ]
            .map(String::from),
        )
        .filter(|key| route(schema, tool_name, key).is_some())
        .collect();
    keys.sort();
    keys.dedup();
    keys.iter()
        .map(|k| format!("--{}", k.replace('_', "-")))
        .collect()
}

/// Puts `value` at `target`. An object given as JSON and the flags for its
/// fields add up in any order, and one field may not be given two values.
fn insert(map: &mut Map<String, Value>, target: &Target, name: &str, value: Value) -> Result<()> {
    let mut node = map;
    for parent in target.parents {
        node = node
            .entry(parent.to_string())
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("--{name}: '{parent}' must be a JSON object"))?;
    }
    merge(node, &target.key, name, value)
}

fn merge(map: &mut Map<String, Value>, key: &str, name: &str, value: Value) -> Result<()> {
    match (map.get_mut(key), value) {
        (Some(Value::Object(existing)), Value::Object(added)) => {
            for (k, v) in added {
                merge(existing, &k, name, v)?;
            }
        }
        (Some(existing), value) if *existing != value => {
            bail!("--{name}: '{key}' is given twice with different values")
        }
        (_, value) => {
            map.insert(key.to_string(), value);
        }
    }
    Ok(())
}

/// The types a schema allows: the branches of a `oneOf`, or the schema itself.
fn alternatives(schema: &Value) -> Vec<&Value> {
    match schema.get("oneOf").and_then(Value::as_array) {
        Some(branches) => branches.iter().collect(),
        None => vec![schema],
    }
}

/// The JSON type of one alternative. Only objects are declared by `$ref`.
fn type_of(schema: &Value) -> &str {
    match schema.get("type").and_then(Value::as_str) {
        Some(t) => t,
        None if schema.get("$ref").is_some() => "object",
        None => "",
    }
}

/// Reads `raw` as one of the types `schema` allows. The specific types come
/// first, since any text is a string.
fn parse_value(raw: &str, name: &str, schema: &Value) -> Result<Value> {
    let allowed = alternatives(schema);
    let find = |t: &str| allowed.iter().find(|a| type_of(a) == t);
    let json = || serde_json::from_str::<Value>(raw).ok();

    if find("null").is_some() && raw.trim() == "null" {
        return Ok(Value::Null);
    }
    if find("object").is_some() {
        if let Some(object) = json().filter(Value::is_object) {
            return Ok(object);
        }
    }
    let array = find("array");
    // With a scalar alternative, one value without a comma is that scalar.
    let is_list = allowed.len() == 1 || raw.contains(',') || raw.trim_start().starts_with('[');
    if let Some(array) = array.filter(|_| is_list) {
        return parse_list(raw, name, array.get("items").unwrap_or(&Value::Null));
    }
    for alternative in &allowed {
        let scalar = match type_of(alternative) {
            "integer" => raw.trim().parse::<u64>().ok().map(|n| json!(n)),
            "number" => parse_number(raw.trim()),
            "boolean" => raw.trim().parse::<bool>().ok().map(Value::Bool),
            _ => None,
        };
        if let Some(value) = scalar {
            return Ok(value);
        }
    }
    if find("string").is_some() {
        return Ok(Value::String(raw.to_string()));
    }
    if let Some(array) = array {
        return parse_list(raw, name, array.get("items").unwrap_or(&Value::Null));
    }
    let expected: Vec<&str> = allowed.iter().map(|a| describe(type_of(a))).collect();
    bail!("--{name} needs {} (got {raw:?})", expected.join(" or "))
}

fn parse_number(raw: &str) -> Option<Value> {
    if let Ok(n) = raw.parse::<i64>() {
        return Some(json!(n));
    }
    let number = serde_json::Number::from_f64(raw.parse().ok()?)?;
    Some(Value::Number(number))
}

fn describe(type_name: &str) -> &'static str {
    match type_name {
        "integer" => "a whole number",
        "number" => "a number",
        "boolean" => "true or false",
        "object" => "a JSON object",
        "array" => "a list",
        "null" => "null",
        _ => "text",
    }
}

/// A list: a JSON array, one JSON object where the items are objects, or
/// comma-separated values. Text that merely starts with `[` is not JSON and is
/// split like any other.
fn parse_list(raw: &str, name: &str, items: &Value) -> Result<Value> {
    match serde_json::from_str::<Value>(raw) {
        Ok(list @ Value::Array(_)) => return Ok(list),
        Ok(object @ Value::Object(_)) if type_of(items) == "object" => return Ok(json!([object])),
        Ok(Value::Object(_)) => bail!("--{name} needs a JSON array or comma-separated values"),
        _ => {}
    }
    if type_of(items) == "object" {
        bail!("--{name} needs a JSON array of objects (got {raw:?})");
    }
    raw.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| match (type_of(items), part.parse::<i64>()) {
            // A weekday, say, is a number or a name.
            ("integer" | "", Ok(n)) => Ok(json!(n)),
            ("integer", Err(_)) => bail!("--{name} needs whole numbers (got {part:?})"),
            _ => Ok(json!(part)),
        })
        .collect::<Result<Vec<Value>>>()
        .map(Value::Array)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(tool: &str, args: &[&str]) -> Result<Value> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        parse_flags(&args, tool)
    }

    fn error(tool: &str, args: &[&str]) -> String {
        parse(tool, args).unwrap_err().to_string()
    }

    #[test]
    fn one_value_of_a_list_flag_is_a_one_element_list() {
        for flag in [
            "labels",
            "links",
            "dependencies",
            "scope-paths",
            "requirement-ids",
        ] {
            let args = parse(UPDATE_TASK, &["--id", "t1", &format!("--{flag}"), "z"]).unwrap();
            assert_eq!(
                args,
                json!({"task": {"id": "t1", flag.replace('-', "_"): ["z"]}})
            );
        }
        assert_eq!(
            parse("handoff_update_labels", &["--labels", "a"]).unwrap(),
            json!({"labels": ["a"]})
        );
    }

    #[test]
    fn text_is_never_reinterpreted() {
        for raw in ["a,b", "true", "42", "[1]", "{\"a\":1}", "null"] {
            let args = parse("handoff_doc_save", &["--body", raw]).unwrap();
            assert_eq!(args, json!({"body": raw}));
        }
    }

    #[test]
    fn values_follow_the_declared_type() {
        let args = parse(
            "handoff_doc_verify",
            &["--fragment-seq", "1,2", "--sub-item-index", "0"],
        );
        assert_eq!(
            args.unwrap(),
            json!({"fragment_seq": [1, 2], "sub_item_index": 0})
        );
        let args = parse("handoff_doc_verify", &["--fragment-seq", "3"]);
        assert_eq!(args.unwrap(), json!({"fragment_seq": 3}));
        let args = parse("handoff_doc_verify", &["--priority", "null"]);
        assert_eq!(args.unwrap(), json!({"priority": null}));
        let args = parse("handoff_doc_repair_task_ids", &["--task-id", "t1, t2"]);
        assert_eq!(args.unwrap(), json!({"task_id": ["t1", "t2"]}));
        let args = parse("handoff_doc_repair_task_ids", &["--task-id", "42"]);
        assert_eq!(args.unwrap(), json!({"task_id": "42"}));
        let args = parse(
            "handoff_update_calendar",
            &[
                "--closed-weekdays",
                "0,sat",
                "--closed-dates",
                "2026-01-01",
                "--max-utilization",
                "0.5",
            ],
        );
        assert_eq!(
            args.unwrap(),
            json!({
                "closed_weekdays": [0, "sat"], "closed_dates": ["2026-01-01"],
                "max_utilization": 0.5
            })
        );
        let args = parse(
            "handoff_bulk_update_tasks",
            &["--updates", "{\"id\":\"t1\"}"],
        );
        assert_eq!(args.unwrap(), json!({"updates": [{"id": "t1"}]}));
        let evidence = parse(
            "handoff_trace_test_run",
            &["--evidence", "{\"path\":\"a\"}"],
        );
        assert_eq!(evidence.unwrap(), json!({"evidence": {"path": "a"}}));
    }

    #[test]
    fn a_number_may_be_written_as_people_write_it() {
        for (raw, expected) in [
            (".5", json!(0.5)),
            ("1.", json!(1.0)),
            ("+2", json!(2)),
            ("08", json!(8)),
            ("0.25", json!(0.25)),
        ] {
            let args = parse("handoff_log_time", &["--hours", raw]).unwrap();
            assert_eq!(args, json!({ "hours": expected }), "{raw}");
        }
    }

    #[test]
    fn a_value_of_the_wrong_type_is_an_error() {
        for (tool, args) in [
            ("handoff_doc_verify", ["--sub-item-index", "abc"]),
            ("handoff_doc_verify", ["--sub-item-index", "-1"]),
            ("handoff_doc_verify", ["--fragment-seq", "abc"]),
            ("handoff_doc_verify", ["--fragment-seq", "1,x"]),
            ("handoff_trace_update", ["--dry-run", "yes"]),
            ("handoff_trace_update", ["--ops", "nonsense"]),
            ("handoff_log_time", ["--hours", "soon"]),
            ("handoff_log_time", ["--hours", "inf"]),
            ("handoff_doc_save", ["--task-ids", "null"]),
            ("handoff_doc_save", ["--tags", "{\"a\":1}"]),
            ("handoff_update_config", ["--updates", "a=b"]),
        ] {
            let err = error(tool, &args);
            assert!(err.contains(args[0]) && err.contains("needs"), "{err}");
        }
    }

    #[test]
    fn a_flag_without_a_value_must_be_a_boolean() {
        for (tool, flag) in [
            ("handoff_doc_verify", "--sub-item-id"),
            (UPDATE_TASK, "--labels"),
            (UPDATE_TASK, "--title"),
        ] {
            let err = error(tool, &[flag, "--project-dir", "/p"]);
            assert!(err.contains(&format!("{flag} needs a value")), "{err}");
        }
    }

    #[test]
    fn an_unknown_flag_is_an_error_that_lists_the_known_ones() {
        let err = error(UPDATE_TASK, &["--id", "t1", "--lables", "z"]);
        assert!(err.contains("Unknown flag --lables"), "{err}");
        assert!(
            err.contains("--labels") && err.contains("--milestone"),
            "{err}"
        );
        assert!(err.contains("--agent-id"), "{err}");
        for (tool, flag) in [
            ("handoff_get_task", "--agent-id"),
            ("handoff_trace_tree", "--state"),
            ("handoff_trace_lint", "--body-file"),
        ] {
            assert!(error(tool, &[flag, "x"]).contains("Unknown flag"), "{tool}");
        }
    }

    #[test]
    fn task_id_names_the_task_to_update() {
        assert_eq!(
            parse(UPDATE_TASK, &["--task-id", "t1", "--title", "x"]).unwrap(),
            json!({"task": {"id": "t1", "title": "x"}})
        );
        let err = error(UPDATE_TASK, &["--task-id", "t1", "--id", "t2"]);
        assert!(err.contains("given twice"), "{err}");
    }

    #[test]
    fn a_json_object_and_the_flags_of_its_fields_add_up_in_any_order() {
        let expected = json!({"task": {
            "id": "t1", "status": "done", "schedule": {"estimate_hours": 2, "milestone": "m"}
        }});
        let json_task = ["--task", r#"{"id":"t1","schedule":{"estimate_hours":2}}"#];
        let flat = ["--status", "done", "--milestone", "m"];
        for args in [
            [&json_task[..], &flat].concat(),
            [&flat[..], &json_task].concat(),
        ] {
            assert_eq!(parse(UPDATE_TASK, &args).unwrap(), expected);
        }
        let err = error(UPDATE_TASK, &["--task", "t1", "--status", "done"]);
        assert!(err.contains("--task needs a JSON object"), "{err}");
    }

    #[test]
    fn a_blank_value_does_not_clear_a_stored_list() {
        for (tool, flag) in [
            (UPDATE_TASK, "--labels"),
            (UPDATE_TASK, "--dependencies"),
            ("handoff_doc_save", "--tags"),
            ("handoff_update_labels", "--labels"),
        ] {
            for raw in ["", " , "] {
                assert!(error(tool, &[flag, raw]).contains("clear"), "{tool} {flag}");
            }
            assert!(parse(tool, &[flag, "[]"]).is_ok(), "{tool} {flag}");
        }
    }

    /// A type this module does not know would be read as text.
    #[test]
    fn every_declared_type_is_known() {
        for tool in crate::mcp::tools::all_tool_definitions() {
            let nested = nested_objects(&tool.name).iter().copied();
            for parents in std::iter::once(&[] as &[&str]).chain(nested) {
                let props = properties_at(&tool.input_schema, parents).unwrap();
                for (key, schema) in props {
                    for alternative in alternatives(schema) {
                        let known = [
                            "string", "integer", "number", "boolean", "object", "array", "null",
                        ];
                        assert!(
                            known.contains(&type_of(alternative)),
                            "{}.{key}: {alternative}",
                            tool.name
                        );
                    }
                }
            }
        }
    }
}
