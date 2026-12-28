//! Real-binary E2E for the sections of guidance of a plan document
//! (FR-RMAP-008, SPEC-RMAP-011): what `next` returns per plan, the byte limit
//! over all plans, the warning about an unknown value, and that reading the
//! sections changes neither approvals nor documents.

use serde_json::{json, Value};

use crate::support::onboarding_e2e::{Sandbox, Server};

const TOOL: &str = "handoff_roadmap";
const WARNING: &str = "UNKNOWN_PLAN_SECTION";
/// Bytes of guidance text one answer holds over all plans.
const LIMIT: usize = 8 * 1024;
const KINDS: [&str; 4] = ["rules", "decisions", "stop", "done"];

fn section(kind: &str, text: &str) -> String {
    format!("## About {kind}\n\n- section: {kind}\n\n{text}\n\n")
}

/// A plan with one item, `PL-{prefix}-1`, after the given sections.
fn plan_body(prefix: &str, sections: &str) -> String {
    format!(
        "# Plan {prefix}\n\n{sections}## PL-{prefix}-1 Build\n\n- priority: P1\n- order: 1\n\n\
         Body.\n"
    )
}

struct Project {
    sandbox: Sandbox,
    server: Server,
}

impl Project {
    fn new() -> Self {
        let sandbox = Sandbox::initialized("");
        let server = sandbox.server();
        Self { sandbox, server }
    }

    /// Creates the plan `slug` with one task on its item; the response.
    fn plan(&mut self, slug: &str, prefix: &str, sections: &str) -> Value {
        let saved = self.server.call(
            "handoff_doc_save",
            json!({ "slug": slug, "title": format!("Plan {prefix}"), "doc_type": "plan",
                    "layer": "requirement", "body": plan_body(prefix, sections) }),
        );
        self.server.ok(
            "handoff_update_task",
            json!({ "task": { "id": format!("t{prefix}"), "title": "work",
                              "plan_items": [format!("PL-{prefix}-1")] } }),
        );
        saved
    }

    fn resave(&mut self, saved: &Value, prefix: &str, sections: &str) -> Value {
        self.server.call(
            "handoff_doc_save",
            json!({ "doc_id": saved["doc_id"], "body": plan_body(prefix, sections) }),
        )
    }

    /// A session whose scope is the whole of each plan.
    fn session(&mut self, slugs: &[&str], extra: Value) {
        let scope: Vec<Value> = slugs.iter().map(|s| json!({ "doc_id": s })).collect();
        let mut args = json!({ "summary": "work", "session_status": "active",
                               "plan_scope": scope });
        for (key, value) in extra.as_object().expect("object") {
            args[key.as_str()] = value.clone();
        }
        self.server.ok("handoff_save_context", args);
    }

    fn next(&mut self) -> Value {
        self.server.call(TOOL, json!({ "action": "next" }))
    }

    fn doc_file(&self, slug: &str) -> String {
        let path = self
            .sandbox
            .handoff()
            .join("docs")
            .join(format!("_doc.{slug}.md"));
        let text = std::fs::read_to_string(path).expect("document file");
        text.lines()
            .filter(|l| !l.trim_start().starts_with("updated_at:"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn warnings(response: &Value) -> String {
    response["warnings"]
        .as_array()
        .map(|list| list.iter().map(Value::to_string).collect::<Vec<_>>())
        .unwrap_or_default()
        .join("\n")
}

fn guidance(response: &Value) -> &Vec<Value> {
    response["guidance"].as_array().expect("guidance")
}

fn text<'a>(entry: &'a Value, kind: &str) -> &'a str {
    entry[kind]
        .as_str()
        .unwrap_or_else(|| panic!("no text of {kind} in {entry}"))
}

fn total_bytes(response: &Value) -> usize {
    guidance(response)
        .iter()
        .flat_map(|entry| KINDS.map(|kind| text(entry, kind).len()))
        .sum()
}

/// The `(section, seq)` pairs of `truncated_sections` of a plan's entry.
fn cut(entry: &Value) -> Vec<(String, u64)> {
    entry["truncated_sections"]
        .as_array()
        .map(|list| {
            list.iter()
                .map(|cut| {
                    assert_eq!(cut["doc_id"], entry["doc_id"], "{cut}");
                    (
                        cut["section"].as_str().expect("section").to_string(),
                        cut["seq"].as_u64().expect("seq"),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn cut_kinds(entry: &Value) -> Vec<String> {
    cut(entry).into_iter().map(|(kind, _)| kind).collect()
}

/// `bytes` of text ending in a mark that shows whether all of it arrived.
fn long(tag: &str, bytes: usize) -> String {
    format!("{}END-{tag}", "x".repeat(bytes))
}

#[test]
fn next_returns_the_sections_of_each_plan_apart() {
    let mut p = Project::new();
    let mut ids = Vec::new();
    for (slug, prefix) in [("alpha", "A"), ("beta", "B")] {
        let sections = format!(
            "## How\n\n- section: rules\n\nRules of {prefix}.\n\n### Parallel\n\nOne lane.\n\n\
             {}{}{}",
            section("decisions", &format!("Decisions of {prefix}.")),
            section("stop", &format!("Stop of {prefix}.")),
            section("done", &format!("Done of {prefix}.")),
        );
        ids.push(p.plan(slug, prefix, &sections)["doc_id"].clone());
    }
    p.session(&["alpha", "beta"], json!({}));

    let got = p.next();
    let entries = guidance(&got);
    assert_eq!(entries.len(), 2, "{got}");
    for ((entry, id), prefix) in entries.iter().zip(&ids).zip(["A", "B"]) {
        assert_eq!(&entry["doc_id"], id);
        assert_eq!(
            text(entry, "rules"),
            format!("Rules of {prefix}.\n\n### Parallel\n\nOne lane.")
        );
        for kind in ["decisions", "stop", "done"] {
            let mut capital = kind.to_string();
            capital[..1].make_ascii_uppercase();
            assert_eq!(text(entry, kind), format!("{capital} of {prefix}."));
        }
        assert!(entry.get("truncated_sections").is_none(), "{entry}");
    }
}

#[test]
fn a_plan_without_sections_or_with_one_in_a_code_block_has_no_guidance() {
    for sections in [
        "",
        "## How\n\nJust prose.\n\n",
        "## How\n\n```md\n- section: rules\nNot a rule.\n```\n\n",
    ] {
        let mut p = Project::new();
        p.plan("alpha", "A", sections);
        let got = p.next();
        assert_eq!(got["scope"][0]["slug"], "alpha");
        assert_eq!(got["guidance"], json!([]), "{sections:?}");
    }
}

#[test]
fn an_unknown_value_warns_on_each_way_of_saving_and_is_no_guidance() {
    let mut p = Project::new();
    let bad = section("later", "Not guidance.");
    let saved = p.plan("alpha", "A", &bad);
    let text = warnings(&saved);
    assert!(text.contains(WARNING), "{saved}");
    assert!(
        text.contains("later") && text.contains("About later"),
        "{text}"
    );
    assert_eq!(p.next()["guidance"], json!([]));

    // Saving metadata only warns as long as the value is there.
    let retitled = p.server.call(
        "handoff_doc_save",
        json!({ "doc_id": saved["doc_id"], "title": "Renamed" }),
    );
    assert!(warnings(&retitled).contains(WARNING), "{retitled}");

    let toc = p.server.call(
        "handoff_doc_get",
        json!({ "doc_id": saved["doc_id"], "format": "meta" }),
    );
    let seq = toc["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .find(|s| s["heading"] == json!("About later"))
        .unwrap_or_else(|| panic!("no section in {toc}"))["seq"]
        .clone();
    let updated = p.server.call(
        "handoff_doc_update_section",
        json!({ "doc_id": saved["doc_id"], "seq": seq,
                "new_content": section("Rules", "Still unknown.") }),
    );
    assert!(warnings(&updated).contains(WARNING), "{updated}");
    let fixed = p.server.call(
        "handoff_doc_update_section",
        json!({ "doc_id": saved["doc_id"], "seq": seq,
                "new_content": section("rules", "Now a rule.") }),
    );
    assert!(!warnings(&fixed).contains(WARNING), "{fixed}");

    let imported = p.server.call(
        "handoff_doc_import",
        json!({ "analyzed": { "auto_resolved": [
            { "file": "plan.md", "title": "Imported", "doc_type": "plan",
              "body": format!("# Imported\n\n{bad}") },
            { "file": "note.md", "title": "Note", "doc_type": "note",
              "body": format!("# Note\n\n{bad}") },
        ] } }),
    );
    let found = imported["warnings"].as_array().expect("warnings");
    assert_eq!(found.len(), 1, "{imported}");
    let found = found[0].as_str().expect("text");
    assert!(
        found.contains(WARNING) && found.contains("imported"),
        "{found}"
    );
}

#[test]
fn other_documents_are_not_warned_about() {
    let mut p = Project::new();
    for doc_type in ["spec", "note", "design"] {
        let saved = p.server.call(
            "handoff_doc_save",
            json!({ "slug": doc_type, "title": doc_type, "doc_type": doc_type,
                    "body": format!("# {doc_type}\n\n{}", section("later", "text")) }),
        );
        assert!(!warnings(&saved).contains(WARNING), "{saved}");
    }
}

#[test]
fn guidance_over_the_limit_keeps_every_stop_and_says_how_to_read_the_rest() {
    let mut p = Project::new();
    let mut ids = Vec::new();
    for (slug, prefix) in [("alpha", "A"), ("beta", "B")] {
        let sections = [
            section("rules", &long(&format!("rules-{prefix}"), 2500)),
            section("decisions", &long(&format!("decisions-{prefix}"), 2500)),
            section("stop", &long(&format!("stop-{prefix}"), 2500)),
            section("done", &long(&format!("done-{prefix}"), 2500)),
        ]
        .concat();
        ids.push(p.plan(slug, prefix, &sections)["doc_id"].clone());
    }
    p.session(&["alpha", "beta"], json!({}));

    let got = p.next();
    assert!(total_bytes(&got) <= LIMIT, "{}", total_bytes(&got));
    assert!(total_bytes(&got) > LIMIT - 4, "{}", total_bytes(&got));
    let entries = guidance(&got);
    for (entry, prefix) in entries.iter().zip(["A", "B"]) {
        assert!(text(entry, "stop").ends_with(&format!("END-stop-{prefix}")));
    }
    // 20 KB against 8 KB: all decisions and done texts go, then the rules of
    // the later plan alone are enough.
    assert_eq!(cut_kinds(&entries[0]), ["decisions", "done"], "{got}");
    assert_eq!(
        cut_kinds(&entries[1]),
        ["decisions", "done", "rules"],
        "{got}"
    );
    assert!(text(&entries[0], "rules").ends_with("END-rules-A"));

    // Every entry names a section that holds the whole text.
    for entry in entries {
        for (kind, seq) in cut(entry) {
            let section = p.server.call(
                "handoff_doc_get",
                json!({ "doc_id": entry["doc_id"], "format": "section", "seq": seq }),
            );
            let body = section["body"].as_str().expect("body");
            assert!(body.contains(&format!("- section: {kind}")), "{body}");
            assert!(body.contains(&format!("END-{kind}-")), "{body}");
        }
    }
}

#[test]
fn decisions_are_cut_first_then_done_then_rules_at_a_character_boundary() {
    let mut p = Project::new();
    // Three bytes to a character, so most limits fall inside one.
    let decisions = "あ".repeat(1000);
    let sections = [
        section("rules", &long("rules", 3000)),
        section("decisions", &decisions),
        section("done", &long("done", 3000)),
    ]
    .concat();
    let saved = p.plan("alpha", "A", &sections);

    let got = p.next();
    let entry = &guidance(&got)[0];
    assert_eq!(cut_kinds(entry), ["decisions"], "{entry}");
    assert!(decisions.starts_with(text(entry, "decisions")), "{entry}");
    assert!(total_bytes(&got) <= LIMIT && total_bytes(&got) > LIMIT - 3);

    // More than all of `decisions` over the limit: `done` goes next, and the
    // rules stay whole.
    let sections = [
        section("rules", &long("rules", 5000)),
        section("decisions", &long("decisions", 1000)),
        section("done", &long("done", 5000)),
    ]
    .concat();
    p.resave(&saved, "A", &sections);
    let got = p.next();
    let entry = &guidance(&got)[0];
    assert_eq!(cut_kinds(entry), ["decisions", "done"], "{entry}");
    assert_eq!(text(entry, "decisions"), "");
    assert!(text(entry, "rules").ends_with("END-rules"));
    assert_eq!(total_bytes(&got), LIMIT);
}

#[test]
fn stop_alone_over_the_limit_is_not_cut() {
    let mut p = Project::new();
    let sections = [
        section("stop", &long("stop", 10_000)),
        section("rules", "Short."),
    ]
    .concat();
    p.plan("alpha", "A", &sections);

    let got = p.next();
    let entry = &guidance(&got)[0];
    assert!(text(entry, "stop").ends_with("END-stop"));
    assert_eq!(text(entry, "rules"), "");
    assert_eq!(cut_kinds(entry), ["rules"]);
}

#[test]
fn only_rules_and_stop_end_an_approval_cut_or_not() {
    let mut p = Project::new();
    let body = |rules: &str, other: &str| {
        [
            section("rules", &long(rules, 9000)),
            section("stop", "Stop."),
            section("decisions", &long(other, 3000)),
            section("done", &long(other, 3000)),
        ]
        .concat()
    };
    let saved = p.plan("alpha", "A", &body("first", "first"));
    p.server.ok(
        TOOL,
        json!({ "action": "configure", "doc_id": "alpha", "confirmed": true,
                "settings": { "approval": "per_plan" } }),
    );
    p.session(&["alpha"], json!({ "plan_approval": "record" }));
    assert_eq!(p.next()["approval"]["valid"], true);

    p.resave(&saved, "A", &body("first", "second"));
    let got = p.next();
    assert!(!cut_kinds(&guidance(&got)[0]).is_empty());
    assert_eq!(got["approval"]["valid"], true, "{got}");

    // A change past what fits into the answer still counts.
    let changed = body("first", "second").replace("END-first", "END-changed");
    p.resave(&saved, "A", &changed);
    assert_eq!(p.next()["approval"]["valid"], false);
}

#[test]
fn saving_a_plan_again_changes_no_item_and_no_hash() {
    let mut p = Project::new();
    let sections = [
        section("rules", "Rule."),
        section("done", "All green."),
        section("later", "Unknown."),
    ]
    .concat();
    let saved = p.plan("alpha", "A", &sections);
    let before = p.doc_file("alpha");
    assert!(before.contains("def_hash"), "{before}");

    let again = p.resave(&saved, "A", &sections);
    assert_eq!(again["content_hash"], saved["content_hash"]);
    p.next();
    assert_eq!(p.doc_file("alpha"), before);
}
