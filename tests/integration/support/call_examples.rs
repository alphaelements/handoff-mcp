//! Reads the calls that texts show as examples, such as
//! `handoff_update_task(task={id, plan_items: ["PL-001"]})`, into the
//! arguments they stand for.
//!
//! The notation is the loose one of prose: `key=value` or `key: value`, object
//! keys with or without quotes, `key?` in signatures, `a | b` for
//! alternatives. What stands for a value the reader fills in (`<id>`, `...`,
//! a bare word, `"a"|"b"`) becomes JSON null, so that only its key is judged;
//! a list entry of that kind is left out.

use serde_json::{Map, Value};

/// One `handoff_x(...)` found in a text.
pub struct Call {
    pub tool: String,
    /// The arguments it shows, or why they cannot be read.
    pub arguments: Result<Value, String>,
    /// Line of the text it starts on, from 1.
    pub line: usize,
}

/// Every `handoff_<name>(` of `text`, with its arguments.
pub fn calls(text: &str) -> Vec<Call> {
    const PREFIX: &str = "handoff_";
    let mut found = Vec::new();
    for (start, _) in text.match_indices(PREFIX) {
        let before = text[..start].chars().next_back();
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let name_end = text[start..]
            .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
            .map_or(text.len(), |n| start + n);
        if !text[name_end..].starts_with('(') {
            continue;
        }
        let arguments = match closing(&text[name_end..]) {
            Some(end) => arguments_of(&text[name_end + 1..name_end + end]),
            None => Err("the parentheses are not closed".to_string()),
        };
        found.push(Call {
            tool: text[start..name_end].to_string(),
            arguments,
            line: text[..start].matches('\n').count() + 1,
        });
    }
    found
}

/// Whether the quote at `at` opens a string: an apostrophe inside a word
/// (`task's`) does not.
fn opens_string(text: &str, at: usize, quote: char) -> bool {
    quote == '"'
        || quote == '`'
        || (quote == '\''
            && !text[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric))
}

/// Calls `visit` with every character of `text` that is outside a string, with
/// the bracket depth after it. Stops when `visit` returns `true`.
fn scan(text: &str, mut visit: impl FnMut(usize, char, i32) -> bool) {
    let mut depth = 0;
    let mut quote = None;
    let mut escaped = false;
    for (at, c) in text.char_indices() {
        if let Some(open) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == open {
                quote = None;
            }
            continue;
        }
        if opens_string(text, at, c) {
            quote = Some(c);
            continue;
        }
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        if visit(at, c, depth) {
            return;
        }
    }
}

/// Where the bracket `text` starts with is closed.
fn closing(text: &str) -> Option<usize> {
    let mut end = None;
    scan(text, |at, _, depth| {
        if depth == 0 {
            end = Some(at);
        }
        depth == 0
    });
    end
}

/// The parts of `text` between the separators that are in no bracket.
fn split(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut from = 0;
    scan(text, |at, c, depth| {
        if c == separator && depth == 0 {
            parts.push(&text[from..at]);
            from = at + c.len_utf8();
        }
        false
    });
    parts.push(&text[from..]);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// `text` without the `# ...` comments of code blocks.
fn without_comments(text: &str) -> String {
    text.lines()
        .map(|line| {
            let mut cut = line.len();
            scan(line, |at, c, _| {
                let starts = c == '#'
                    && line[..at].ends_with(char::is_whitespace)
                    && line[at + 1..].starts_with(' ');
                if starts {
                    cut = at;
                }
                starts
            });
            &line[..cut]
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn arguments_of(text: &str) -> Result<Value, String> {
    let text = without_comments(text);
    let parts = split(&text, ',');
    // `handoff_review_read({id: "R-001"})`: the object is the arguments.
    if let [only] = parts[..] {
        if only.starts_with('{') && only.ends_with('}') {
            return Ok(value_of(only).unwrap_or(Value::Object(Map::new())));
        }
    }
    let mut arguments = Map::new();
    for part in parts {
        entry(part, &mut arguments)?;
    }
    Ok(Value::Object(arguments))
}

/// Puts one `key=value`, `key: value`, shorthand key or placeholder into
/// `object`.
fn entry(part: &str, object: &mut Map<String, Value>) -> Result<(), String> {
    if is_placeholder_text(part) {
        return Ok(());
    }
    // `item [+ proposed | proposed_file]`: what is in brackets is optional.
    if let Some((first, rest)) = part.split_once(" [") {
        if is_key(first.trim()) && rest.ends_with(']') {
            entry(first.trim(), object)?;
            for key in rest.trim_end_matches(']').split(['+', '|', ',']) {
                if !key.trim().is_empty() {
                    entry(key.trim(), object)?;
                }
            }
            return Ok(());
        }
    }
    let mut assignment = None;
    scan(part, |at, c, depth| {
        if depth == 0 && (c == '=' || c == ':') {
            assignment = Some(at);
        }
        assignment.is_some()
    });
    let (key, value) = match assignment {
        Some(at) => (part[..at].trim(), Some(part[at + 1..].trim())),
        None => (part, None),
    };
    // `task_id | item`: either of the two.
    let keys: Vec<&str> = key.split('|').map(str::trim).collect();
    for key in keys {
        let key = key.trim_matches(['"', '\'']).trim_end_matches('?');
        if is_placeholder_text(key) {
            continue;
        }
        if !is_key(key) {
            return Err(format!("cannot read the argument {part:?}"));
        }
        let value = value.and_then(value_of).unwrap_or(Value::Null);
        object.insert(key.to_string(), value);
    }
    Ok(())
}

fn is_key(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn is_placeholder_text(text: &str) -> bool {
    let text = text.trim();
    text.starts_with("...")
        || text.starts_with('…')
        || (text.starts_with('<') && text.ends_with('>'))
        || text.starts_with("${")
}

/// The value `text` shows; `None` when the reader has to fill it in.
fn value_of(text: &str) -> Option<Value> {
    let text = text.trim();
    let first = text.chars().next()?;
    if is_placeholder_text(text) {
        return None;
    }
    match first {
        '{' => {
            let inner = whole(text)?;
            let mut object = Map::new();
            for part in split(inner, ',') {
                entry(part, &mut object).ok()?;
            }
            Some(Value::Object(object))
        }
        '[' => Some(Value::Array(
            split(whole(text)?, ',')
                .into_iter()
                .filter_map(value_of)
                .collect(),
        )),
        '"' | '\'' | '`' => string_of(text),
        _ => match text {
            "true" => Some(Value::Bool(true)),
            "false" => Some(Value::Bool(false)),
            _ => text
                .parse::<i64>()
                .map(Value::from)
                .ok()
                .or_else(|| text.parse::<f64>().map(Value::from).ok()),
        },
    }
}

/// What is inside the brackets when they enclose all of `text`.
fn whole(text: &str) -> Option<&str> {
    (closing(text)? == text.len() - 1).then(|| &text[1..text.len() - 1])
}

/// The one string literal `text` is, with `\n` and friends decoded.
fn string_of(text: &str) -> Option<Value> {
    let quote = text.chars().next()?;
    let mut out = String::new();
    let mut chars = text[1..].chars();
    loop {
        match chars.next()? {
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            c if c == quote => break,
            c => out.push(c),
        }
    }
    // Something behind it (`"a"|"b"`) makes it a choice to make.
    if !chars.as_str().trim().is_empty() {
        return None;
    }
    let fill_in = (out.contains('<') && out.contains('>') && !out.contains('\n'))
        || out == "..."
        || out == "…"
        || out.contains("${");
    (!fill_in).then(|| Value::String(out))
}
