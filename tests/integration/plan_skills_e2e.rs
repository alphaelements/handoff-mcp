//! Plan management skills (SPEC-PLA-010..014, t-plan.3 + t479): the plan
//! authoring guide, the lifecycle wording in the loop commands, the
//! milestones procedure and the optional getting-started step.
//!
//! The skills are prose an agent follows; these tests keep the promises the
//! spec makes about them, and that the committed plugin copy is identical.

use std::path::Path;

use serde_json::{json, Value};

use crate::support::onboarding_e2e::Sandbox;

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(repo().join(relative))
        .unwrap_or_else(|e| panic!("cannot read {relative}: {e}"))
}

const GUIDE: &str = "skills/handoff-docs/references/plan-authoring.md";
const MIGRATION: &str = "skills/handoff/references/plan-migration.md";
const PROGRESS_HEADING: &str = "## Moving a progress file to a plan document";

/// The procedure for progress files, up to the next heading of its level.
fn progress_procedure() -> String {
    let text = read(MIGRATION);
    let start = text
        .find(PROGRESS_HEADING)
        .unwrap_or_else(|| panic!("`{PROGRESS_HEADING}` missing from {MIGRATION}"));
    let mut fenced = false;
    let mut out = String::new();
    for (i, line) in text[start..].lines().enumerate() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        if i > 0 && !fenced && line.starts_with("## ") {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The sentence-level text of a markdown block that mentions `needle`.
fn lines_with<'a>(text: &'a str, needle: &str) -> Vec<&'a str> {
    text.lines().filter(|l| l.contains(needle)).collect()
}

#[test]
fn spec_pla_010_guide_defines_structure_example_and_notifications() {
    let guide = read(GUIDE);
    // AC1: heading structure.
    assert!(guide.contains("| H1 |") && guide.contains("| H2 |") && guide.contains("| H3 |"));
    assert!(guide.contains("## PL-001 Phase 1:"));
    // AC2: an example whose PL- headings carry attribute lines.
    assert!(
        guide.contains("## PL-001 Phase 1: Server foundations\n- order: 1\n- milestone: v0.51.0")
    );
    // AC3: the three document roles.
    for role in ["requirement (", "spec (", "plan ("] {
        assert!(guide.contains(role), "role row `{role}` missing");
    }
    // AC4: the doc_save example.
    assert!(guide.contains("doc_type=\"plan\"") && guide.contains("layer=\"requirement\""));
    // AC5: notifications.
    for n in ["scaffold_suggestions", "schedule_stale", "DIAG-D004"] {
        assert!(guide.contains(n), "notification `{n}` missing");
    }
    // The docs skill links the guide.
    assert!(read("skills/handoff-docs/SKILL.md").contains("references/plan-authoring.md"));
}

#[test]
fn spec_pla_011_dev_stage_and_depends_on_are_not_body_attributes() {
    let guide = read(GUIDE);
    // AC1: the three real attribute lines, each with a format and a purpose.
    for attr in ["`- order: 1`", "`- milestone: v0.51.0`", "`- priority: P1`"] {
        assert!(guide.contains(attr), "attribute line {attr} missing");
    }
    // AC2: each of the two non-attributes is explicitly declared not a body attribute.
    assert!(guide.contains("`dev_stage` and `depends_on` are NOT body attribute lines"));
    // AC3: depends_on is reserved for a future feature.
    assert!(lines_with(&guide, "depends_on")
        .iter()
        .any(|l| l.contains("reserved for a future feature")));
    // AC4: dev_stage is set by task propagation and doc_verify.
    assert!(guide.contains("task completion propagation"));
    assert!(guide.contains("handoff_doc_verify"));
    // No example line presents either as an attribute line to write.
    assert!(!guide.contains("- dev_stage:") && !guide.contains("- depends_on:"));
}

#[test]
fn spec_pla_012_lifecycle_is_documented_in_guide_and_loop_commands() {
    let guide = read(GUIDE);
    let order = [
        "brainstorm-loop",
        "spec-loop",
        "requirement-loop",
        "plan document",
    ];
    let mut at = 0;
    for step in order {
        let found = guide[at..]
            .find(step)
            .unwrap_or_else(|| panic!("lifecycle step `{step}` out of order or missing"));
        at += found;
    }
    // AC2: the plan document is an output of the roadmap phase of requirement-loop.
    let req = read("plugin-task-loop/commands/requirement-loop.md");
    assert!(req.contains("**Roadmap document**") && req.contains("an output of this loop"));
    assert!(req.contains("handoff_doc_save(doc_type=\"plan\", layer=\"requirement\""));
    // AC3 + AC4: Step 2e states who creates the plan and that it is optional.
    let session = read("plugin-task-loop/commands/session-loop.md");
    let step = &session[session.find("### 2e.").expect("Step 2e")..];
    let step = &step[..step.find("### 2f.").expect("Step 2f")];
    assert!(step.contains("created by `/requirement-loop`"));
    assert!(step.contains("without one the loop proceeds"));
}

#[test]
fn spec_pla_013_milestones_has_a_five_step_procedure() {
    let ms = read("skills/handoff/references/milestones.md");
    let section = &ms[ms.find("## Plan document procedure").expect("section")..];
    let section = &section[..section.find("## Milestone workflow").expect("next section")];
    let steps = section
        .lines()
        .filter(|l| l.len() > 2 && l.as_bytes()[0].is_ascii_digit() && l[1..].starts_with(". "))
        .count();
    assert!(steps >= 5, "expected >= 5 numbered steps, found {steps}");
    for needle in [
        "handoff_doc_save",
        "order",
        "milestone",
        "plan_items",
        "handoff_auto_schedule",
        "handoff_dashboard",
        "plan_subitems",
        "stable_id",
        "milestone_fallback",
        "plan-authoring.md",
    ] {
        assert!(
            section.contains(needle),
            "`{needle}` missing from the procedure"
        );
    }
}

#[test]
fn spec_pla_014_getting_started_has_an_optional_plan_step_between_6_and_7() {
    let gs = read("skills/handoff-getting-started/SKILL.md");
    let req = gs.find("## Step 6: `/requirement-loop`").expect("step 6");
    let plan = gs
        .find("### Optional after step 6: a plan document")
        .expect("plan step");
    let session = gs.find("## Step 7: `/session-loop`").expect("step 7");
    assert!(req < plan && plan < session);
    let block = &gs[plan..session];
    assert!(block.contains("optional") && block.contains("runs without a plan document"));
    assert!(block.contains("handoff-docs/references/plan-authoring.md"));
}

#[test]
fn spec_pla_010_ac6_plugin_skills_copy_is_in_sync() {
    for rel in [
        "handoff-docs/SKILL.md",
        "handoff-docs/references/plan-authoring.md",
        "handoff/references/milestones.md",
        "handoff/references/plan-migration.md",
        "handoff/references/plan-settings.md",
        "handoff-getting-started/SKILL.md",
    ] {
        assert_eq!(
            read(&format!("skills/{rel}")),
            read(&format!("plugin/skills/{rel}")),
            "plugin/skills/{rel} differs from skills/{rel}"
        );
    }
}

#[test]
fn fr_rmap_013_progress_file_procedure_says_where_each_section_goes() {
    let procedure = progress_procedure();
    for needle in [
        // Sections of guidance.
        "- section: done",
        "- section: rules",
        "- section: decisions",
        "- section: stop",
        // Order of the work.
        "one plan item per lane",
        "plan_items",
        "dependencies",
        "`order`",
        "mainline",
        // Waiting on the user.
        "user-action",
        "due_date",
        // What is not moved, and where the rest goes.
        "handoff_roadmap(action=\"status\"",
        "handoff_memory_save",
        "plan-settings.md",
        "notes_append",
        // Work already on another plan, tasks under way, tasks on no item.
        "pass both",
        "in progress",
        "off_roadmap",
        // The check, the scope to go on with and the old file.
        "handoff_roadmap(action=\"next\"",
        "plan_scope",
        "never delete",
    ] {
        assert!(
            procedure.contains(needle),
            "`{needle}` missing from the procedure"
        );
    }
}

#[test]
fn spec_rmap_016_after_saving_a_plan_its_settings_are_asked() {
    let guide = read(GUIDE);
    let after = &guide[guide.find("## After saving").expect("After saving")..];
    assert!(after.contains("(../../handoff/references/plan-settings.md)"));
}

#[test]
fn spec_rmap_002_procedures_that_make_a_plan_label_a_planned_bug_fix_mainline() {
    let requirement_loop = read("plugin-task-loop/commands/requirement-loop.md");
    let roadmap = &requirement_loop[requirement_loop
        .find("**Roadmap document**")
        .expect("roadmap step")..];
    let roadmap = &roadmap[..roadmap.find("**Gate #5").expect("gate 5")];
    let milestones = read("skills/handoff/references/milestones.md");
    let by_hand = &milestones[milestones
        .find("## Plan document procedure")
        .expect("section")..];
    let by_hand = &by_hand[..by_hand
        .find("## Roadmap settings of a plan")
        .expect("next section")];
    let migration = read(MIGRATION);
    let from_tasks = &migration[..migration
        .find(PROGRESS_HEADING)
        .expect("progress procedure")];
    for (name, text) in [
        ("requirement-loop phase 5", roadmap),
        ("milestones procedure", by_hand),
        ("migration from milestones", from_tasks),
        (
            "migration from a progress file",
            progress_procedure().as_str(),
        ),
    ] {
        assert!(
            text.contains("`mainline`"),
            "{name} does not label a planned bug fix `mainline`"
        );
    }
}

/// FR-RMAP-013 AC1+AC2: the lane skeleton of the procedure, followed with the
/// built binary, gives each lane its own next work and the sections of
/// guidance.
#[test]
fn fr_rmap_013_lane_skeleton_gives_each_lane_its_next_work() {
    let procedure = progress_procedure();
    let skeleton = procedure
        .split("```markdown\n")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .expect("a ```markdown skeleton in the procedure");
    let skeleton: String = skeleton
        .lines()
        .map(|l| format!("{}\n", l.strip_prefix("   ").unwrap_or(l)))
        .collect();

    let sandbox = Sandbox::initialized("[milestones.\"v0.1.0\"]\nstatus = \"active\"\n");
    let mut server = sandbox.server();
    let saved = server.call(
        "handoff_doc_save",
        json!({ "slug": "acme-lanes", "title": "Acme lanes", "doc_type": "plan",
                "layer": "requirement", "body": skeleton }),
    );
    // New items are announced (info); nothing of the skeleton is wrong.
    let problems: Vec<&Value> = saved["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w["severity"] != "info")
        .collect();
    assert!(problems.is_empty(), "{saved}");

    // Lane A (PL-001): the file names t12 before t11. Lane B (PL-002): a bug
    // fix that is planned work, then an improvement that was filed during work.
    for (id, labels, item, order) in [
        ("t11", json!([]), "PL-001", 2),
        ("t12", json!([]), "PL-001", 1),
        ("t21", json!(["bug", "mainline"]), "PL-002", 1),
        ("t22", json!(["found-during-loop", "mainline"]), "PL-002", 2),
    ] {
        server.ok(
            "handoff_update_task",
            json!({ "task": { "id": id, "title": format!("work {id}"), "labels": labels,
                              "plan_items": [item], "order": order } }),
        );
    }

    for (item, head) in [("PL-001", "t12"), ("PL-002", "t21")] {
        let next = server.call(
            "handoff_roadmap",
            json!({ "action": "next", "selector": item }),
        );
        let batch: Vec<&str> = next["tracks"]["main"]["batch"]
            .as_array()
            .unwrap_or_else(|| panic!("no batch: {next}"))
            .iter()
            .filter_map(|e| e["id"].as_str())
            .collect();
        assert_eq!(batch.first(), Some(&head), "{item}: {next}");
        assert_eq!(batch.len(), 2, "{item}: {next}");
        let guidance: &Value = &next["guidance"][0];
        for kind in ["rules", "decisions", "stop", "done"] {
            assert!(guidance[kind].is_string(), "no {kind}: {next}");
        }
    }
}

/// FR-RMAP-013 AC2 and SPEC-RMAP-001: a task that keeps its phase item beside
/// its lane leaves the phase unfinished, and the recorded scope lets a session
/// that names no plan read the sections of guidance, though two plans have
/// work.
#[test]
fn fr_rmap_013_a_kept_phase_stays_open_and_the_scope_leads_back_to_the_lanes() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    for (slug, body) in [
        (
            "acme-phases",
            "# Acme phases\n\n## PL-001 Export\n\n- order: 1\n",
        ),
        (
            "acme-lanes",
            "# Acme lanes\n\n## How we work\n\n- section: rules\n\nTest first.\n\n\
             ## PL-002 Lane A\n\n- order: 1\n",
        ),
    ] {
        server.call(
            "handoff_doc_save",
            json!({ "slug": slug, "title": slug, "doc_type": "plan",
                    "layer": "requirement", "body": body }),
        );
    }
    server.ok(
        "handoff_update_task",
        json!({ "task": { "id": "t31", "title": "write the export",
                          "plan_items": ["PL-001", "PL-002"] } }),
    );
    server.ok(
        "handoff_save_context",
        json!({ "summary": "migrated", "session_status": "active",
                "plan_scope": [{ "doc_id": "acme-lanes" }] }),
    );

    let status = server.call(
        "handoff_roadmap",
        json!({ "action": "status", "selector": "acme-phases" }),
    );
    let phase = &status["plans"][0]["items"][0];
    assert_eq!(phase["complete"], false, "{status}");
    assert_eq!(phase["counts"]["todo"], 1, "{status}");

    let next = server.call("handoff_roadmap", json!({ "action": "next" }));
    assert_eq!(next["scope"][0]["slug"], "acme-lanes", "{next}");
    assert_eq!(next["tracks"]["main"]["batch"][0]["id"], "t31", "{next}");
    assert_eq!(next["guidance"][0]["rules"], "Test first.", "{next}");
}

/// The procedure is found from the skill, its check of the other plans tells
/// old findings from new ones, and the questions about the settings take what
/// the progress file says as the recommendation, as the procedure does.
#[test]
fn fr_rmap_013_the_progress_file_procedure_agrees_with_what_leads_to_it() {
    let skill = read("skills/handoff/SKILL.md");
    assert!(lines_with(&skill, "references/plan-migration.md")
        .iter()
        .any(|l| l.contains("progress file")));
    let settings = read("skills/handoff/references/plan-settings.md");
    let recommendation = &settings[settings.find("## 2.").expect("section 2")..];
    let recommendation = &recommendation[..recommendation.find("## 3.").expect("section 3")];
    assert!(recommendation.contains("(plan-migration.md)"));
    assert!(progress_procedure().contains("the status of step 2"));
}

/// `handoff_auto_schedule` ranks tasks by the plan order and writes dates, never
/// the `order` of a task: the skills must not say that a task gets one from it.
#[test]
fn fr_rmap_013_the_skills_say_auto_schedule_writes_no_task_order() {
    for (path, about) in [
        (MIGRATION, "from an earlier `handoff_auto_schedule`"),
        (GUIDE, "propagates it to the linked tasks"),
        (
            "skills/handoff/references/milestones.md",
            "so task order and dates follow",
        ),
    ] {
        let text = read(path);
        assert!(!text.contains(about), "{path} still says `{about}`");
        assert!(
            lines_with(&text, "handoff_auto_schedule")
                .iter()
                .any(|l| l.contains("never writes the `order` of a task")),
            "{path} does not say that the schedule leaves `order` alone"
        );
    }
}

#[test]
fn a_later_change_away_from_ask_offers_to_release_triage_tasks() {
    let text = read("skills/handoff/references/plan-settings.md");
    let start = text.find("## 7. A later wish").expect("section 7");
    let section = &text[start..];
    for phrase in [
        "anything but `ask`",
        "label_filter=\"triage\"",
        "ask whether to remove",
    ] {
        assert!(section.contains(phrase), "section 7 lacks `{phrase}`");
    }
}

#[test]
fn the_trace_config_reference_tells_plans_to_name_their_layer() {
    let text = read("skills/handoff-trace/references/config.md");
    let start = text.find("## 6. `auto_layer`").expect("section 6");
    let end = text[start..].find("## 7.").expect("section 7") + start;
    assert!(
        text[start..end].contains("`layer: \"requirement\"`"),
        "section 6 does not say which layer a plan document takes"
    );
}
