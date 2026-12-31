# `[trace]` configuration reference

Everything the V-model traceability features read from the project's
`.handoff/config.toml`. Tool signatures are in `tools.md`; how coverage and
verification are computed is in `verification.md`; suspect/baseline handling
is in `change-management.md`. How to write the items themselves is the
separate `handoff-requirements` skill.

## 1. Where it lives, and the default state

All settings live under `[trace]` (and its sub-tables) in
`.handoff/config.toml`.

`handoff_init` writes **no `[trace]` section at all**. With nothing
configured, the effective behavior is:

| aspect | effective value with no `[trace]` |
|---|---|
| used layers | auto-detected: every registered layer that has at least one item |
| project profile | none (so no implicit acceptance items, no `default_needs` gating) |
| `done_guard` | `warn` |
| `orphan_guard` | `warn`, but silent until the project has a layer document other than a plan (§5) |
| `auto_layer` | `false` (documents only become layer documents when you pass `layer=`) |
| lint | every built-in rule at its default severity, no policy rules |

Nothing is "switched off", but very little happens until documents carry a
`layer`. When the used-layer set comes out empty, `trace_report` and similar
tools say so in `warnings` (codes `DIAG-T001`/`DIAG-T002`) instead of
returning a silently empty result.

### Turning the V-model on

Smallest useful setup: pick a profile, and optionally let `doc_save` infer
the layer from `doc_type`.

```toml
[trace]
profile = "standard"   # minimal | standard | full | bugfix | <your own>
auto_layer = true      # spec -> requirement, design/plan -> detailed_spec
```

`design`/`plan` documents are inferred as `detailed_spec`, which is not in
`minimal` or `standard`: their items then drop out as `layer_outside_profile`
and their parents stay `unrefined`. Under those profiles pass
`layer: "basic_spec"` explicitly for design documents, or set
`plan_default_layer`.

The same through the MCP tool (or `handoff-mcp config update --updates '{...}'`):

```
handoff_update_config(updates: {
  "trace.profile": "standard",
  "trace.auto_layer": true
})
```

`handoff_update_config` writes any dotted key up to **4 segments** deep
(`trace.lint.rules.unverified`). Values are converted from JSON: a string,
number, or bool becomes the same TOML scalar, an array becomes a TOML array,
and an object becomes an **inline table**. `null` is written as an empty
string. Values are written as given, without validation. Working examples:

```
handoff_update_config(updates: {
  "trace.layers": ["requirement", "basic_spec", "acceptance", "system_test"],
  "trace.done_guard": "block",
  "trace.plan_default_layer": "basic_spec",
  "trace.id_prefixes.requirement": ["UC"],
  "trace.lint.rules.unverified": "error",
  "trace.profiles.web": {"extends": "standard", "max_generated_per_call": 20},
  "trace.lint.require": [
    {"id": "p0-verified", "when": {"layer": "requirement", "priority": ["P0"]}, "need": "verified_by"}
  ]
})
```

Caveats:

- An array-valued key (`trace.lint.require`, `trace.layer`) is **replaced
  as a whole**: you cannot append one entry. Send the full list.
- An object becomes one inline table. Nested tables that are 5 or more keys
  deep cannot be written key by key, so pass them as an object at a
  shallower key instead (as with `trace.profiles.web` above).
- Updating one of the typed keys (`settings.*`, `dashboard.*`,
  `project.name`/`project.description`) rewrites the whole file through the
  config model. `[trace]` survives, but comments and hand formatting are
  lost and inline tables are expanded into regular tables.
- `[[trace.layer]]` declarations and long policy lists are easier to keep
  readable if you edit `config.toml` by hand.

`handoff_get_config` returns the whole file as JSON, `[trace]` included.

## 2. Which layers are "in use"

The project-wide used-layer set is resolved in this order. The first one that
yields a non-empty list wins:

1. `[trace] layers`: an explicit list.
2. The project default profile's `layers` (`[trace] profile`).
3. Auto-detection: every registered layer that has at least one item.

If both `layers` and `profile` are set, `layers` wins and every trace tool
reports `[trace] layers and [trace] profile = "<name>" are both set; [trace]
layers takes priority` in `warnings`. The profile's other effects
(`implicit_acceptance`, `default_needs`, `max_generated_per_call`) still
apply.

A document's own `trace_profile` (set with `doc_save(trace_profile=...)`)
overrides this for the requirement tree reachable from that document's
items (the stricter union applies where trees meet). See the `handoff-trace`
SKILL.md "Profiles in one paragraph".

An item whose layer is not in its effective used-layer set drops out of
coverage and state (lint `layer_outside_profile`, info).

## 3. Key reference

| key | type | default | effect | example |
|---|---|---|---|---|
| `[trace] layers` | array of layer ids | `[]` (auto) | explicit used-layer set (highest priority, §2) | `layers = ["requirement", "acceptance"]` |
| `[trace.id_prefixes]` `<layer> = [...]` | table of string arrays | `{}` | extra heading-ID prefixes for a layer. **Added to** the defaults, never replaces them. A prefix is an ASCII uppercase letter followed by uppercase letters or digits (`UC`, `RB2`); any other shape is saved with `Warning [UNPARSEABLE_ID_PREFIX]` and never matches a heading | `requirement = ["UC", "SYS"]` |
| `[[trace.layer]]` | array of tables | none | declares a custom layer (§4.2) | see §4.2 |
| `[trace] profile` | string | unset (auto) | project default profile: a built-in name or a `[trace.profiles.<name>]` key | `profile = "standard"` |
| `[trace] done_guard` | `"warn"` \| `"block"` \| `"off"`, or a `[trace.done_guard]` table (`mode`, `check_suspects`, `check_profile_layers`, `check_code_drift`) | `"warn"` | what happens when a task with outstanding verification moves to review/done (§5) | `done_guard = "block"` |
| `[trace] orphan_guard` | `"warn"` \| `"block"` \| `"off"` | `"warn"` | what happens when a task with no requirement link moves to review/done (§5) | `orphan_guard = "block"` |
| `[trace] suspect_notice` | `"actionable"` \| `"all"` | `"actionable"` | which suspects are reported unasked: those that affect work in progress or a recorded pass, or all of them | `suspect_notice = "all"` |
| `[trace.profiles.<name>]` | table | none | custom profile (§4.4) | `[trace.profiles.web]` |
| `[trace.lint.rules]` `<rule> = "<sev>"` | table of strings | `{}` | per-rule severity override (§7) | `unverified = "error"` |
| `[[trace.lint.require]]` | array of tables | none | project policy rules (§7) | see §7 |
| `[trace] auto_layer` | bool | `false` | `doc_save` without a `layer` argument infers one from `doc_type` (§6) — only when the document is created; an existing document's layer is never changed by `append_body` or a metadata update | `auto_layer = true` |
| `[trace] plan_default_layer` | string | `"detailed_spec"` | the layer `auto_layer` gives `plan` documents | `plan_default_layer = "basic_spec"` |
| `[trace.requirement_gate]` | table | unset | quality-gate settings for the requirement workflow (§9) | `[trace.requirement_gate]` |

`[trace.requirement_gate]` entry:

| key | type | default | meaning |
|---|---|---|---|
| `fail_on` | `"error"` \| `"warning"` | `"error"` | the finding severity that fails the gate |
| `required_checks` | string array | `[]` | checks that must run: `iso29148`, `nfr`, `completeness` |
| `skip_checks` | string array | `[]` | checks the gate skips (same names; a check cannot be in both lists) |

Two advisory switches live under `[settings]`, not `[trace]`; both are
booleans that default to `true`, and `handoff_update_config` rejects any
non-boolean value:

| key | effect when `false` |
|---|---|
| `[settings] layer_missing_notice` | `doc_save` no longer returns the `DIAG-D001` warning for a `spec`/`design` document saved without a `layer`. Nothing else about the save changes |
| `[settings] schedule_stale_notice` | `update_task` no longer ends its response with `schedule_stale: true`, and `doc_save` returns `schedule_stale: false`, for projects that do not run `handoff_auto_schedule` |

`[[trace.layer]]` entry:

| key | type | required | meaning |
|---|---|---|---|
| `id` | string | yes | layer id, used in `doc_save(layer=...)`, `- layer:` and every config key |
| `display_name` | string | no | name shown in reports and UI. Defaults to `id` |
| `side` | `"left"` \| `"right"` | yes | left = definition, right = verification |
| `level` | integer ≥ 1 | yes | depth within its side (1 = top). `0` is allowed only with `verification = false` |
| `pair` | layer id | yes, unless `verification = false` | the opposite-side layer it verifies or is verified by. Must point back. Must be empty/omitted when `verification = false` |
| `id_prefixes` | string array | no (but needed to write items) | default heading-ID prefixes (same shape as `[trace.id_prefixes]`: uppercase letter, then uppercase letters or digits) |
| `verification` | bool | no (default `true`) | `false` declares an origin layer with no verification pair (§4.2) |

`[trace.profiles.<name>]` entry:

| key | type | default | meaning |
|---|---|---|---|
| `extends` | profile name | none | inherit unset fields from a built-in or another custom profile |
| `layers` | layer-id array | inherited | this profile's used layers. Empty/omitted = inherit |
| `implicit_acceptance` | bool | inherited, else `false` | turn each acceptance criterion into its own verification item |
| `max_generated_per_call` | integer | none | warning threshold for generators (§4.6) |
| `default_needs` | table `<layer> = [layer, ...]` | derived from `layers` | coverage required per layer (§4.5) |

`[[trace.lint.require]]` entry:

| key | type | default | meaning |
|---|---|---|---|
| `id` | string | required | rule id that appears in `findings[].rule` |
| `when.layer` | layer id | any | only items on this layer |
| `when.priority` | string array | any | only items whose `priority` is one of these (`P0`…`P3`). Items without a priority never match |
| `when.method` | string | any | only items whose own `method` equals this (`manual`/`auto`/`visual`/`review`) |
| `when.doc` | document slug | any | only items owned by this document |
| `when.approval` | string or string array | any | only items whose approval is one of these (`draft`/`review`/`approved`) |
| `need` | string | required | what must hold (vocabulary in §7) |
| `severity` | `"error"` \| `"warning"` \| `"info"` | `"error"` | finding severity |

## 4. Layers and profiles

### 4.1 Built-in layers

| id | display name | side | level | pair | default prefixes |
|---|---|---|---|---|---|
| `requirement` | 要件 | left | 1 | `acceptance` | `REQ`, `FR`, `NFR` |
| `basic_spec` | 基本仕様 | left | 2 | `system_test` | `SPEC`, `BS` |
| `detailed_spec` | 詳細仕様 | left | 3 | `unit_test` | `DS` |
| `acceptance` | 受入検証 | right | 1 | `requirement` | `AT`, `AC` |
| `system_test` | システムテスト | right | 2 | `basic_spec` | `ST` |
| `unit_test` | ユニットテスト | right | 3 | `detailed_spec` | `UT` |

The display names are the Japanese built-in labels (English: Requirements, Basic spec,
Detailed spec, Acceptance verification, System test, Unit test).
The built-ins cannot be redefined or removed. To use fewer of them, choose a
profile or set `layers`.

### 4.2 Custom layers

```toml
[[trace.layer]]
id = "ux_spec"
display_name = "UX spec"
side = "left"
level = 2
pair = "usability_test"
id_prefixes = ["UX"]

[[trace.layer]]
id = "usability_test"
side = "right"
level = 2
pair = "ux_spec"
id_prefixes = ["UXT"]
```

An **origin layer** has no verification pair. Declare it with
`verification = false`: it must be on the left side, must not set `pair`, may
use `level = 0` (above `requirement`), and may reuse a prefix another layer
already owns (the document's `layer`, not the prefix, decides an item's layer).
Its items get no horizontal coverage (reported as `na`) and no implicit
acceptance items. The brainstorm report layer is one (its Japanese display name means "Brainstorming"):

```toml
[[trace.layer]]
id = "brainstorm"
display_name = "ブレインストーミング"
side = "left"
level = 0
verification = false
id_prefixes = ["BS"]
```

`brainstorm` is in no built-in profile, so bring its items into scope with a
custom profile that extends a built-in one and lists it in `layers`
(`[trace.profiles.with-brainstorm]`, `extends = "standard"`, `layers =
["brainstorm", "requirement", "basic_spec", "acceptance", "system_test"]`,
then `profile = "with-brainstorm"`). A requirement item
then traces back to the brainstorm with `- refines: BS-SCOPE-001`.

A declaration is **disabled with a warning** if any of the following is true.
The rest of the config keeps working:

- `id` is empty, or duplicates an existing layer (built-in or an earlier custom one)
- `side` is not `"left"` or `"right"`
- `level` is below 1 (below 0 with `verification = false`) or above 255
- `verification = false` with `side = "right"` or with a `pair` set
- `pair` names no known layer, the paired layer's `pair` does not point
  back, or both are on the same side
- one of its `id_prefixes` collides with another accepted layer's prefixes
- its partner was disabled for any of these reasons (the pair is dropped together)

The warnings look like `trace.layer 'ux_spec': pair "usability_test" does not
point back (not reciprocal), disabled`. They appear in the `warnings` of
`trace_report`, `trace_lint`, and the other trace tools.

### 4.3 Built-in profiles

| profile | layers | implicit_acceptance | display-name overrides |
|---|---|---|---|
| `minimal` | requirement, acceptance | `true` | none |
| `standard` | requirement, basic_spec, acceptance, system_test | `false` | none |
| `full` | all 6 built-ins | `false` | none |
| `bugfix` | requirement, acceptance | `true` | requirement → 再現条件, acceptance → 回帰テスト |

Built-in profiles set no `max_generated_per_call` and no lint behavior of
their own. Their `default_needs` is always derived from `layers` (§4.5).
`bugfix` differs from `minimal` only in its display names. Those names show
up where a document uses `trace_profile = "bugfix"` (`trace_report`'s
`profile.overrides[].display_names`). The layer ids do not change.

### 4.4 Custom profiles and `extends`

```toml
[trace]
profile = "web"

[trace.profiles.web]
extends = "standard"
layers = ["requirement", "ux_spec", "acceptance", "usability_test"]
implicit_acceptance = false
max_generated_per_call = 20

[trace.profiles.web.default_needs]
requirement = ["acceptance"]
ux_spec = ["usability_test"]
```

Resolution walks the `extends` chain starting at the named profile. For each
field (`layers`, `implicit_acceptance`, `max_generated_per_call`,
`default_needs`) the **first profile in the chain that sets it wins**. A
built-in ends the chain. These problems produce a warning and stop the walk,
keeping whatever was resolved so far:

- the chain loops back on itself (a cycle)
- the chain is more than 8 profiles deep
- `extends` names an unknown profile

Layer ids the registry does not know are dropped with a warning. If nothing
in the chain sets `layers`, the profile does not resolve, and the project
falls back to auto-detection.

A `[trace.profiles.<name>]` whose name matches a built-in (`minimal` etc.)
is ignored, because the built-in always wins; the resolver now says so in a warning (rename the entry and use `extends = "minimal"` to build on the built-in). Custom profiles cannot define
display-name overrides.

### 4.5 `default_needs` and per-item `needs`

`needs` decides **which layers count** toward a left-side item's coverage.
It applies to both axes: verifiers for horizontal coverage, refining
children for vertical coverage. It is resolved per item:

| item's `- needs:` line | effect |
|---|---|
| absent | fall back to the **project default profile's** `default_needs` entry for the item's layer |
| present, empty (`- needs:`) | no coverage required. The axis reports `waived` |
| present, listed (`- needs: acceptance, system_test`) | only verifiers or children on those layers count |

With the fallback:

- **No project profile** (`[trace] profile` unset): items are not gated.
  Every in-scope verifier counts, which is the classic behavior.
- **Profile set, but no explicit `default_needs`**: it is derived from the
  profile's `layers`. Each left-side layer needs its `pair` (if that pair is
  in `layers`) plus the next-deeper left-side layer (if one is in `layers`).
  For `standard` the result is `requirement = ["acceptance", "basic_spec"]`
  and `basic_spec = ["system_test"]`. Right-side layers get no entry.
- **Explicit `[trace.profiles.<name>.default_needs]`**: used as written.
  A layer with no entry there is not gated.

A verifier on a layer outside the item's needs is excluded from coverage and
reported by lint `unwanted_coverage` (info). Unknown layer ids in an item's
`needs:` are ignored with a warning. Only the project default profile
supplies `default_needs`. A document's `trace_profile` override does not
change it.

### 4.6 `max_generated_per_call`

This is a safety net, not a limit. When `trace_scaffold` or `trace_tasks`
in `mode="apply"` generates more items than this value, the response
carries the warning `Generated N items, exceeding profile limit of M`.
Nothing is truncated or undone, because the tool's own `limit` argument
still decides how much is generated. `trace_scaffold` uses the target
document's `trace_profile` if it has one, otherwise the project profile.
`trace_tasks` always uses the project profile.

## 5. `done_guard`

Applies when `handoff_update_task` moves a task to
`review` or `done` while the task has a requirement link with a blocker.
A blocker is a linked verifier that is not run, failing, blocked, or needs
re-verification, a stale task-link suspect, or a linked item whose approval
is still `draft` (`approval_draft`; `review` is not a blocker). The full
list and how to clear each: `verification.md` → done guard.

| value | behavior |
|---|---|
| `warn` (default) | the transition applies and the blockers are appended to the response text (`N outstanding blocker(s) …`) |
| `block` | the call is rejected unless `force: true` |
| `off` | no check |

Any other value is treated as `warn`. Tasks without requirement links are
never affected by `done_guard`; they are what `orphan_guard` below looks at.

`done_guard` also accepts a table that switches individual checks off
(each defaults to `true`; the bare-string form keeps them all on):

```toml
[trace.done_guard]
mode = "block"               # warn | block | off
check_suspects = true        # stale task-link suspects count as blockers
check_profile_layers = true  # a layer the profile requires but nobody provides
                             # (missing_profile_layer) for the linked items
check_code_drift = true      # impl_refs/test_refs file changed since its
                             # content_hash (code_drift) for the linked items
```

The guard does not judge links to plan items. The two spec-sync checks look
only at the task's linked items (and their decomposition descendants). `handoff_bulk_update_tasks` applies the same guard to every
update that moves a task into `review`/`done`: in `block` mode the update is
rejected into `errors[]` (the others still apply) unless the call carries
`force: true`; in `warn` mode it is applied and a `warnings[]` entry
(`{task_id, warning}`) is returned. Edits made outside the MCP tools — a UI
that writes task files directly — still bypass the guard.

### `orphan_guard`

Applies when `handoff_update_task` moves a task to `review` or `done`, or
creates one directly in either status, and the task is an **orphan**: it has
no requirement link (`requirement_ids` was never set; a document link does
not count, and neither does a link to a plan item). It is independent of `done_guard`: one looks at tasks without a
link, the other at tasks with one.

| value | behavior |
|---|---|
| `warn` (default) | the transition applies and a `Warning [ORPHAN_TASK]: ...` line is appended to the response, saying how to link the task or exclude it |
| `block` | the call is rejected and nothing is changed, unless `force: true` |
| `off` | no check; the response is the same as without the guard |

Never affected, under any value:

- a task labelled `no-trace` (the label may be added in the same call);
- a task that gets its link in the same call (`requirement_ids` that
  resolve), and a task that keeps at least one link;
- a parent task whose leaf tasks are all linked, `no-trace` or `skipped`;
- every task of a project that has **no layer document** other than plans: such a project
  does not use requirement traceability.

The judgement is the one the `task_orphan` lint rule makes
(`lint-rules.md`), so lint and guard always agree. Only a status *change*
into `review`/`done` is checked: editing a task that stays there is not.
`handoff_bulk_update_tasks` applies the guard per update: in `block` mode an
orphan's update goes to `errors[]` (the others still apply) unless the call
carries `force: true`; in `warn` mode it is applied with a `warnings[]`
entry. `handoff_import_context` is an import of existing state and is not
guarded; run `trace_lint` afterwards. A value other than the three above is
rejected by `handoff_update_config`; in a hand-edited file it reads as
`warn`.

A document whose frontmatter cannot be parsed does not count as a layer
document. When no readable document declares a layer but some document is
unreadable, the guard cannot tell whether the project uses requirement
traceability, and it does not guess: `block` rejects the call with
`orphan_guard check failed: ...` (`force: true` overrides), `warn` applies it
and appends `Warning: orphan_guard check failed: ...`. Repair the document
with `handoff_doc_repair_frontmatter`; `trace_lint` lists it as
`frontmatter_invalid`.

```toml
[trace]
orphan_guard = "block"       # warn | block | off
```

## 6. `auto_layer` and `plan_default_layer`

With `auto_layer = true`, `doc_save` infers a layer from `doc_type` only
when **no `layer` argument is passed** and the document has no layer yet.
An explicit `layer`, including `""` to clear it, always wins — but only for
that call: a cleared document is inferred again by the next save that omits
`layer`, so keep passing `layer: ""` (or change its `doc_type`). The response
tells you about the inference: `Layer auto-inferred as '<layer>' from
doc_type '<type>' ...`.

| `doc_type` | inferred layer |
|---|---|
| `spec` | `requirement` |
| `design` | `detailed_spec` |
| `plan` | `plan_default_layer` (default `detailed_spec`; an empty value also means the default) |
| `adr`, `guide`, `note`, anything else | none |

The value of `plan_default_layer` is not validated. Make sure it names a
registered layer.

A plan document whose items are `PL-` headings (the roadmap) should not rely
on inference: pass `layer: "requirement"` when you save it. `PL-` is a prefix
of the requirement layer, so an inferred `detailed_spec` draws a warning and
leaves the items outside the `minimal` and `standard` profiles; and with no
layer at all (`auto_layer` off, no `layer=`) there are no items, so the plan
is not on the roadmap.

## 7. Lint configuration

Rule ids, categories, and defaults are listed in `lint-rules.md`.

### `[trace.lint.rules]`: severity overrides

```toml
[trace.lint.rules]
unverified = "error"          # escalate
unbaselined = "off"           # silence entirely
p0-verified = "warning"       # also works for a [[trace.lint.require]] id
```

Values: `"error"`, `"warning"`, `"info"`, `"off"`. If an override names a
rule id that is neither built-in nor a `require` id, or uses any other
value, `trace_lint` fails as a config error (CLI exit 2).

### `[[trace.lint.require]]`: policy rules

```toml
[[trace.lint.require]]
id = "approved-p0-needs-verifier"
when = { layer = "requirement", priority = ["P0", "P1"], approval = ["review", "approved"] }
need = "verified_by"
severity = "error"
```

Every item matching **all** the `when.*` keys you set (`when.layer`,
`when.priority`, `when.method`, `when.doc`, `when.approval`) must satisfy
`need`. Each item that does not satisfy it becomes a finding with
`rule = <id>`. Leaving out a `when.*` key means no filter on it, so a rule
with no `when` applies to every item. `when.approval` accepts a single string
(`approval = "approved"`) or an array.

`need` vocabulary:

| `need` | satisfied when the item |
|---|---|
| `verified_by` | has at least one valid verifier |
| `refined_by` | has at least one valid refining child |
| `implemented_by_task` | has a task linked to it with the `implements` role |
| `passing` | has aggregate state `passing` |
| `no_suspect` | has no suspect (link, task, or result) |
| `auto_test` | has `method: auto` itself, or at least one verifier with `method: auto` |

An entry with no `id`, a missing or unknown `need`, or an invalid `severity`
makes `trace_lint` fail as a config error (CLI exit 2). It is never
silently skipped.

## 8. Full annotated example

```toml
[trace]
# Used layers come from the profile. Uncomment to pin them explicitly
# (that wins over the profile, with a warning).
# layers = ["requirement", "basic_spec", "acceptance", "system_test"]
profile = "web"
done_guard = "block"                 # review/done needs passing verification (force: true overrides)
orphan_guard = "block"               # review/done needs a requirement link or the no-trace label
auto_layer = true                    # spec -> requirement, design/plan -> layer below
plan_default_layer = "basic_spec"

[trace.id_prefixes]
requirement = ["UC", "SYS"]          # added to REQ/FR/NFR/PL
system_test = ["E2E"]                # added to ST

# A custom left/right pair. Both halves must point at each other.
[[trace.layer]]
id = "ux_spec"
display_name = "UX spec"
side = "left"
level = 2
pair = "usability_test"
id_prefixes = ["UX"]

[[trace.layer]]
id = "usability_test"
display_name = "Usability test"
side = "right"
level = 2
pair = "ux_spec"
id_prefixes = ["UXT"]

[trace.profiles.web]
extends = "standard"                 # inherits implicit_acceptance = false
layers = ["requirement", "basic_spec", "ux_spec", "acceptance", "system_test", "usability_test"]
max_generated_per_call = 25          # warn when scaffold/tasks generate more than this

[trace.profiles.web.default_needs]   # omit to derive from layers
requirement = ["acceptance", "basic_spec"]
basic_spec = ["system_test"]
ux_spec = ["usability_test"]

[trace.profiles.hotfix]
extends = "bugfix"                   # requirement + acceptance, implicit acceptance items

[trace.lint.rules]
unverified = "error"
unbaselined = "off"
passive_voice_hint = "off"

[[trace.lint.require]]
id = "p0-needs-verification"
when = { layer = "requirement", priority = ["P0"] }
need = "verified_by"
severity = "error"

[[trace.lint.require]]
id = "approved-auto-tested"
when = { layer = "basic_spec", approval = "approved" }
need = "auto_test"
severity = "warning"
```

## 9. When changes take effect

- Config is read on every tool call. There is no cache and no restart needed.
- Some settings change what a layer document parses into:
  - layer declarations (`[[trace.layer]]`)
  - `[trace.id_prefixes]`
  - `[trace] profile`
  - any profile's `implicit_acceptance`

  Changing one of these marks every layer document as out of sync. Each
  document is re-parsed the next time it is written (`doc_save`,
  `doc_update_section`, `doc_verify(sync)`) or when `trace_report`,
  `trace_slice`, or a writing `trace_suspect` action resyncs directly
  edited documents. Until then, read-only tools such as `trace_lint` resync
  in memory only and report each such document as `unsynced_body`. Run
  `trace_report` once after a change like this to persist the resync.
- `layers`, `done_guard`, `[trace.lint]`, `auto_layer`, and
  `plan_default_layer` do not change parsing. They take effect on the next
  call that reads them. `auto_layer` only affects later `doc_save` calls,
  never existing documents.

## 9. `[trace.requirement_gate]`

Settings for the requirement workflow's quality gate. The server only stores
and validates them; the workflow reads them with `handoff_get_config`
(`trace.requirement_gate`) and applies the gate itself. When the section is
absent, use the defaults in the table above (`fail_on = "error"`, no required
or skipped checks).

The workflow passes `fail_on` through as read: `"error"` gates on checker
findings of severity BLOCKER and above, `"warning"` on MAJOR and above. The
check names are the checker types `iso29148`, `nfr` and `completeness` (not
the `handoff_trace_lint` actions `nfr_check` / `quality_prompt`).

```toml
[trace.requirement_gate]
fail_on = "warning"
required_checks = ["iso29148", "nfr"]
skip_checks = ["completeness"]
```

Set it with `handoff_update_config`, for example
`{"trace.requirement_gate.fail_on": "warning"}`. An invalid `fail_on`, an
unknown check name, a check listed in both arrays, or a value of the wrong
type is rejected and `config.toml` is left unchanged. A hand-edited invalid
section makes `handoff_trace_lint` fail with the same message.
