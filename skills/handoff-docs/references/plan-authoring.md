# Plan authoring guide

How to write a `doc_type: plan` document that the Roadmap, `handoff_dashboard`
and `handoff_auto_schedule` can read. A plan answers WHEN and in what ORDER the
work is done; it refers to requirement and spec ids instead of restating them.

## Where a plan comes from (lifecycle)

The order is fixed:

1. `/brainstorm-loop` — what to build and for whom (brainstorm report), and
   **the plan document** with the steps, still without requirements
2. `/spec-loop` — optional; only when behaviour needs a specification first
3. `/requirement-loop` — the requirements of the item that is next, named in its
   `covers`; without a plan document, it writes one in Phase 5
4. `/session-loop` takes up one item after the other and makes the
   tasks of an item when it is started

`/session-loop` works without a plan document: when `handoff_doc_list(doc_type="plan")`
is empty, Step 2e is skipped and tasks are ordered by their own `schedule.order`
and dependencies. A project that has milestones but never ran `/requirement-loop`
can still create a plan by hand with the procedure in
[milestones.md](../../handoff/references/milestones.md#plan-document-procedure).

## Plan vs requirement vs spec

| document | one-sentence role | typical items |
|---|---|---|
| requirement (`spec` doc, layer `requirement`) | defines WHAT must be true: functional and non-functional requirements with acceptance criteria | `FR-001`, `NFR-001` |
| spec (`basic_spec` / `detailed_spec`) | makes a requirement concrete: how it behaves externally (interfaces, behaviour) | `SPEC-001` |
| plan (`plan`) | the implementation roadmap: phases, order, milestones and which requirements each phase carries out | `PL-001` |

A plan item points at requirement/spec ids in its text; it never copies their
acceptance criteria.

## Recommended heading structure

| level | content |
|---|---|
| H1 | plan title (one per document) |
| H2 | overview: purpose and scope (exactly one, no id) |
| H2 | one per Phase/Item, heading starts with `PL-<NUMBER>`: `## PL-001 Phase 1: <name>` |
| H3 | under each item: `### Content` (what is done) and `### Completion criteria` |

Ids are unique in the project, so with more than one plan put a short name of
the plan into them (`PL-AUTH-001`, `PL-PAY-001`).

The `PL-` prefix is a built-in requirement-layer id prefix. A heading that
starts with `PL-<NUMBER>` becomes a SubItem with a `stable_id`; the dashboard
`plan_subitems` Roadmap mode needs exactly that. A plan without such headings
leaves the Roadmap in `milestone_fallback` mode.

## Attribute lines

Write `- <name>: <value>` lines directly under the `PL-` heading, before any H3:

| line | value | purpose |
|---|---|---|
| `- order: 1` | number | order in the Roadmap and of the work; `handoff_auto_schedule` dates the linked tasks in this order (it never writes the `order` of a task, and a task that has one of its own keeps it) |
| `- milestone: v0.51.0` | string | a `[milestones.<name>]` key of config.toml. Set it once for the whole document with the `milestone` argument of `doc_save`, or per item |
| `- priority: P1` | `P0` / `P1` / `P2` | priority of the phase |
| `- covers: FR-001, FR-002` | requirement ids, several lines possible | what the item is there to carry out. It stays unfinished while one of them has no task (`missing` in `unlinked_items` of `handoff_roadmap`). A requirement with children stands for its leaves. An id that is no requirement is warned about (`PLAN_COVERS_UNKNOWN`) |

**`dev_stage` and `depends_on` are NOT body attribute lines.** Do not write them
under a heading:

- `dev_stage` (`not_started` / `in_progress` / `implemented` / `tested` /
  `verified`) is not authored. It advances by task completion propagation (a
  linked task with role `implements` moving to done) and by
  `handoff_doc_verify(action="set_dev_stage")`. The Roadmap `item_progress`
  counts are derived from it.
- `depends_on` (stable_ids an item waits for) is reserved for a future feature.
  It cannot be written in the body yet; express ordering with `order` (and task
  `dependencies`).

## Example

```markdown
# Release 0.51 Roadmap

## Overview

Ship plan management. Scope: PL- items, dashboard progress, skills.
Refines FR-PLA-001..013.

## PL-001 Phase 1: Server foundations
- order: 1
- milestone: v0.51.0
- priority: P0
- covers: FR-PLA-001, FR-PLA-002, FR-PLA-003

### Content
PL- prefix, DIAG-D004 validation, dashboard `item_progress` (FR-PLA-001..005).

### Completion criteria
`handoff_dashboard` reports `roadmap.source = plan_subitems`.

## PL-002 Phase 2: Skills and migration
- order: 2
- milestone: v0.51.0
- priority: P1

### Content
Plan authoring guide, milestones procedure, doctor check (FR-PLA-010..021).

### Completion criteria
`scripts/sync-plugin-skills.sh --check` exits 0.
```

## Sections of guidance

What is true for the whole plan, and is not work to do, goes under a heading of
its own with a `- section:` line in the first bullet list below it.
`handoff_roadmap(action="next")` returns these texts as `guidance`, one entry
per plan of the scope.

| line | write there |
|---|---|
| `- section: rules` | how the work is done: conventions, checks to run at the start |
| `- section: decisions` | what has been decided and is not to be asked again |
| `- section: stop` | when to stop and ask the user |
| `- section: done` | what must be true for the whole plan to be finished |

```markdown
## How we work

- section: rules

Write the failing test first.

### Parallel work

At most two lanes.

## When to stop

- section: stop

Stop before changing a public interface.
```

- A section runs to the next heading of the same or a higher level, or to the
  next plan item, so its subsections belong to it. Sections of one kind are
  joined in document order.
- A `PL-` heading is never a section, a line inside a code block or after prose
  is not read, and documents of another `doc_type` are not interpreted.
- Another value is warned about on save (`UNKNOWN_PLAN_SECTION`) and the text
  is left out.
- All plans of an answer together hold 8 KB. Beyond that `decisions`, then
  `done`, then `rules` are cut; `stop` never is. An entry that was cut lists
  `truncated_sections: [{section, doc_id, seq}]`: read each with
  `handoff_doc_get(doc_id, format="section", seq)` before starting the work.
- Changing `rules` or `stop` ends a recorded plan approval; `decisions` and
  `done` do not.
- Choices with a fixed set of answers (approval, how found bugs are handled and
  so on) are settings of the plan, not text:
  `handoff_roadmap(action="configure")`.

## Saving it

```
handoff_doc_save(
  slug="release-0-51-roadmap",
  title="Release 0.51 Roadmap",
  doc_type="plan",
  layer="requirement",
  milestone="v0.51.0",        # optional: document-level default for items without a milestone line
  body="# Release 0.51 Roadmap\n\n## Overview\n...\n## PL-001 Phase 1: ...\n- order: 1\n..."
)
```

Pass `layer="requirement"` explicitly: the `PL-` ids are requirement-layer ids,
and `auto_layer` alone would infer `detailed_spec` for a plan (default
`[trace] plan_default_layer`). Save a layer-less plan only if you do not need
the Roadmap to read it (it then adds `DIAG-D003`).

## Notifications from a plan save

Nothing is applied automatically; each is a suggestion:

| field | meaning | do |
|---|---|---|
| `scaffold_suggestions` | `PL-` items no task links to yet | nothing until the item is started; link a task that exists already with `plan_items` |
| `schedule_stale` | task links changed; dates should be recomputed | `handoff_auto_schedule(dry_run: true)`, then apply |
| `DIAG-D004` (warning, with `affected_items`) | a plan item has no `order`, or no milestone (own or document-level) | add the missing line (or the `milestone` argument); the save is never blocked |
| `UNKNOWN_PLAN_SECTION` (warning) | a `- section:` value is not `rules`, `decisions`, `stop` or `done` | fix the value; until then the text is not part of the guidance |

`orphaned_tasks` is also returned when a save removed items that tasks were
linked to. See "Plan lifecycle notifications" in the `handoff-docs` skill.

## After saving

Make no tasks yet, except for the item that is started now: what is learned on
the way changes the later ones. When an item is up,
`handoff_trace_tasks(mode="propose", plan_item="PL-001")` gathers what its
tasks need; write one per deliverable.

To drop a requirement, take it out of `covers` and write the reason into the text
of the item.

Link tasks that exist already with `handoff_update_task(task={id, plan_items: ["PL-001"]})`, which
leaves the links to requirements (`requirement_ids`) alone,
run `handoff_auto_schedule`, and check `handoff_dashboard` (`roadmap.source`
should be `plan_subitems`). Full steps: [milestones.md](../../handoff/references/milestones.md#plan-document-procedure).

Before the plan is approved, ask the user how it is to be worked and record the
answer: [plan-settings.md](../../handoff/references/plan-settings.md).
