//! Plan management skills (SPEC-PLA-010..014, t-plan.3 + t479): the plan
//! authoring guide, the lifecycle wording in the loop commands, the
//! milestones procedure and the optional getting-started step.
//!
//! The skills are prose an agent follows; these tests keep the promises the
//! spec makes about them, and that the committed plugin copy is identical.

use std::path::Path;

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(repo().join(relative))
        .unwrap_or_else(|e| panic!("cannot read {relative}: {e}"))
}

const GUIDE: &str = "skills/handoff-docs/references/plan-authoring.md";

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
        "requirement_ids",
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
        "handoff-getting-started/SKILL.md",
    ] {
        assert_eq!(
            read(&format!("skills/{rel}")),
            read(&format!("plugin/skills/{rel}")),
            "plugin/skills/{rel} differs from skills/{rel}"
        );
    }
}
