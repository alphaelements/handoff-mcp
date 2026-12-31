//! `handoff_trace_lint` (wiki/260-vmodel-m2-design.md §4.3, t360.20.8/M2-08):
//! read-only (E6) lint over the whole trace graph — structural gaps (M1),
//! change (suspect/unbaselined), tailoring (waivers/acceptance/profile),
//! drift (FR-801: unsynced bodies, task_ids drift, dangling task links,
//! orphaned/legacy data, unreadable frontmatter), and project-defined
//! `[[trace.lint.require]]` policy rules. `action="nfr_check"` is the one
//! exception to "read-only": it records its result in `_trace_report.json`.
//! See `src/trace/lint.rs` for the
//! pure rule-evaluation core this handler wires up to the E6 read-only load
//! (`src/mcp/handlers/trace_readonly.rs`).
//!
//! CLI exit codes (§4.3/§5.3, `src/cli.rs`): `0` = no finding at or above
//! `fail_on`, `1` = at least one, `2` = no verdict: a `dev_stage_drift` run
//! that could not read a task, or a run narrowed to rules other than
//! `frontmatter_invalid` that could not read a document (both still list what
//! they found), or a
//! usage/config error — an unknown rule
//! id in `rules`/`--rules`, an invalid `fail_on`/`format`, a `config.toml`
//! that exists but fails to parse, a `[[trace.lint.require]]` entry with an
//! empty/unknown `id`/`need`/`severity`, a `[trace.lint.rules]` override
//! naming an unknown rule id or an unrecognized severity value
//! (`validate_lint_config`, `src/trace/lint.rs`), or this handler returning
//! `Err` for any other reason — see `cli.rs`'s own doc comment on its `trace
//! lint` special case for why every handler error is treated as a
//! usage/config error for this one tool.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::Result;
use serde_json::{json, Value};

use super::docs_query::{
    find_affected_requirements, git_diff_changed_files_strict, normalize_req_impact_path,
};
use super::trace::{with_persisted_trace_report, NFR_COVERAGE_KEY};
use super::trace_readonly::{
    dedup_preserve_order, load_trace_input_fully_read_only, load_trace_input_tolerating,
    HiddenTasks,
};
use super::tree_guard::collect_item_tree_text;
use super::HandlerContext;
use crate::roadmap::health::off_roadmap_tasks;
use crate::storage::config::{read_config, TraceLintConfig};
use crate::storage::docs::layer::LayerRegistry;
use crate::storage::docs::layer_parse::{default_prefix_table, parse_layer_body};
use crate::storage::docs::{read_doc_body, DocMetadata};
use crate::trace::adapter::approval_str;
use crate::trace::lint::{
    builtin_rule_is_active, evaluate, is_known_rule_id, validate_lint_config, ItemLintMeta,
    LintContext, LintFinding, Severity, TASK_OFF_ROADMAP_RULE, TASK_ORPHAN_RULE,
};
use crate::trace::orphan_tasks::load_orphan_tasks_with_docs;
use crate::trace::quality::{
    classify_nfr_item, NfrCategory, QualityAspect, ALL_ASPECTS, ALL_NFR_CATEGORIES,
};
use crate::trace::TraceGraph;

/// Rules that ask for work on a requirement whose plan item was not started
/// yet (SPEC-PLN-003).
const AWAITED_RULES: [&str; 3] = ["unverified", "unrefined", "missing_profile_layer"];

/// How many findings are listed unless `limit` says otherwise. The CLI lists
/// all: it is read by scripts, not by an agent whose context it would fill.
const DEFAULT_FINDINGS: usize = 50;

/// `stable_id -> {doc_slug, priority, approval}` from `docs` — everything
/// `src/trace/lint.rs`'s `require` rules (`when.doc`/`when.priority`/
/// `when.approval`) and every other rule's `doc` output field need beyond
/// `TraceGraph`/`TraceInput` themselves.
fn collect_item_lint_meta(
    docs: &[crate::storage::docs::DocMetadata],
) -> HashMap<String, ItemLintMeta> {
    let mut out = HashMap::new();
    for doc in docs {
        let Some(v) = &doc.verification else {
            continue;
        };
        for item in &v.items {
            for sub in &item.sub_items {
                let Some(id) = sub.stable_id.clone() else {
                    continue;
                };
                out.entry(id).or_insert_with(|| ItemLintMeta {
                    doc_slug: doc.slug.clone(),
                    priority: sub.priority.clone(),
                    approval: approval_str(sub.approval.as_deref(), &sub.status).to_string(),
                    title: sub.description.clone(),
                });
            }
        }
    }
    out
}

fn severity_str(s: Severity) -> &'static str {
    s.as_str()
}

fn finding_json(f: &LintFinding) -> Value {
    let mut out = json!({
        "rule": f.rule,
        "severity": severity_str(f.severity),
        "item": f.item,
        "task": f.task,
        "doc": f.doc,
        "message": f.message,
    });
    // Task-scoped findings (`task_orphan`) describe the task itself. The
    // keys are added only for them, so every other finding keeps its shape.
    if let Some(detail) = &f.task_detail {
        out["task_id"] = json!(f.task);
        out["title"] = json!(detail.title);
        out["suggested_action"] = json!(detail.suggested_action);
        if let Some(reason) = detail.reason {
            out["reason"] = json!(reason);
        }
    }
    out
}

/// Renders `findings` as the `text` format (`format: "text"`, CLI-oriented,
/// §4.3) — one line per finding, `severity[RULE] item/task/doc: message`,
/// already in the deterministic order `evaluate` returned them in.
fn render_text(findings: &[LintFinding]) -> String {
    let mut out = String::new();
    for f in findings {
        let subject = f
            .item
            .clone()
            .or_else(|| f.task.clone())
            .or_else(|| f.doc.clone())
            .unwrap_or_default();
        out.push_str(&format!(
            "{}[{}] {}: {}\n",
            severity_str(f.severity),
            f.rule,
            subject,
            f.message
        ));
    }
    out
}

/// Loads `[trace.lint]` from `config.toml` (M2-08 rework, reviewer round 1
/// MAJOR finding): a missing `config.toml` is the project default (every
/// other `read_config(...).unwrap_or_default()` call site's reasoning
/// applies equally here — no config file is simply "nothing configured
/// yet"), but a `config.toml` that exists and fails to parse is a real
/// usage/config error and must bail rather than silently falling back to
/// defaults — wiki/260 §4.3 reserves CLI exit 2 for exactly this, and a CI
/// job relying on `[[trace.lint.require]]` policy rules must not see them
/// vanish because the file became unparseable.
fn load_trace_lint_config(handoff: &std::path::Path) -> Result<TraceLintConfig> {
    let config_path = handoff.join("config.toml");
    if !config_path.exists() {
        return Ok(TraceLintConfig::default());
    }
    let config = read_config(&config_path)?;
    validate_lint_config(&config.trace.lint).map_err(|e| anyhow::anyhow!(e))?;
    // `[trace.requirement_gate]` is not a lint setting, but this is the one
    // place every `trace_lint` call already rejects an invalid hand-edited
    // `[trace]` value (SPEC-RQ-010), so a bad gate surfaces here too.
    if let Some(gate) = &config.trace.requirement_gate {
        gate.validate().map_err(|e| anyhow::anyhow!(e))?;
    }
    Ok(config.trace.lint)
}

/// The layer-id -> ID-prefix table layer documents are parsed with (built-in
/// layers, `[[trace.layer]]` declarations and `[trace.id_prefixes]`) — the
/// same table the document sync builds. A missing `config.toml` is the
/// project default; an unparsable one is an error (as in
/// [`load_trace_lint_config`], which has already rejected it by then).
pub(super) fn layer_prefix_table(
    handoff: &std::path::Path,
) -> Result<HashMap<String, Vec<String>>> {
    let config_path = handoff.join("config.toml");
    let trace = if config_path.exists() {
        read_config(&config_path)?.trace
    } else {
        Default::default()
    };
    let registry = LayerRegistry::build(&trace.layer);
    Ok(default_prefix_table(&registry, &trace.id_prefixes))
}

pub fn handle_trace_lint(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    // M3 (wiki/270-vmodel-m3-design.md §4.6, M3-10, FR-504/E22): `action`
    // defaults to the original (and only, pre-M3) behavior — every existing
    // caller that never set `action` keeps linting, unaffected by this new
    // branch.
    let action = arguments
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("lint");
    match action {
        "lint" => handle_lint(ctx, arguments),
        "quality_prompt" => handle_quality_prompt(ctx, arguments),
        "nfr_check" => handle_nfr_check(ctx, arguments),
        other => anyhow::bail!(
            "Unknown action {other:?} (expected 'lint' | 'quality_prompt' | 'nfr_check')"
        ),
    }
}

/// The one rule that can be answered while a task cannot be read.
const DEV_STAGE_DRIFT_RULE: &str = "dev_stage_drift";

/// The rule that reports a document whose frontmatter cannot be read.
const FRONTMATTER_INVALID_RULE: &str = "frontmatter_invalid";

/// `exit_code` of a run that could not check everything it was asked to,
/// whatever it found: the CLI's code for "no verdict", so that a gate never
/// passes over what nobody looked at.
const INCOMPLETE_EXIT_CODE: i32 = 2;

/// The rules `changed_only` runs when the caller names none (wiki/430 §3.6):
/// the two checks a pre-commit / CI gate cares about.
const CHANGED_ONLY_DEFAULT_RULES: [&str; 2] = ["code_drift", "missing_profile_layer"];

/// `changed_only` (wiki/430 §3.6, REQ-LAG-005): `true` narrows the lint to
/// the items whose `impl_refs` / `test_refs` name a file in `git diff HEAD
/// --name-only`. Present but not a boolean is a usage error (a typo'd value
/// must not silently lint the whole graph).
fn parse_changed_only(arguments: &Value) -> Result<bool> {
    match arguments.get("changed_only") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(other) => anyhow::bail!("changed_only: must be a boolean, got {other}"),
    }
}

fn handle_lint(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let trace_config = load_trace_lint_config(handoff)?;
    let changed_only = parse_changed_only(arguments)?;

    // t360.20.32 (M2-S8 reviewer): a `rules` array that is *present* but
    // yields zero ids is a usage error, not "no filter requested" — the CLI's
    // `--rules ""` (a comma-split that drops empty parts) turns an empty string into `rules: []` before
    // this handler ever sees it, so a bare `.filter(|s| !s.is_empty())` here
    // would silently fold that back into "omitted" and run with every rule
    // enabled — the exact "nothing to report" footgun the unknown-rule-id
    // check below already guards against. Distinguishing "key absent"
    // (`None`, no filter) from "key present but empty" (bail) requires
    // matching on the array itself rather than filtering after collecting.
    // t360.20.34 (M2-S10 reviewer proposal 4): a `rules` key that is
    // *present but not an array* (a string, object, bool, ...) must be
    // rejected outright, not silently treated as "key absent" (no filter) —
    // `.and_then(|v| v.as_array())` collapses both cases to `None`, which
    // used to mean "wrong-shaped `rules` quietly runs with every rule
    // enabled" instead of the usage error it actually is. Matching on
    // `arguments.get("rules")` first, before ever calling `as_array()`,
    // keeps "key absent" (`None`, no filter) and "key present but wrong
    // type" (bail) distinguishable.
    let rules_filter: Option<HashSet<String>> = match arguments.get("rules") {
        None if changed_only => Some(
            CHANGED_ONLY_DEFAULT_RULES
                .iter()
                .map(|r| r.to_string())
                .collect(),
        ),
        None => None,
        Some(v) => {
            let arr = v
                .as_array()
                .ok_or_else(|| anyhow::anyhow!("rules: must be an array of rule ids, got {v}"))?;
            let ids: HashSet<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
            if ids.is_empty() {
                anyhow::bail!("rules: must not be empty (omit --rules entirely to run every rule)");
            }
            Some(ids)
        }
    };
    // An unknown rule id is rejected rather than silently dropped
    // (`trace_suspect`'s `kinds` filter applies the same policy): a typo'd
    // `--rules unverfied` would otherwise filter out every finding and read
    // as "nothing to report" — the one answer this tool must never give by
    // accident.
    if let Some(ids) = &rules_filter {
        for id in ids {
            if !is_known_rule_id(id, &trace_config) {
                anyhow::bail!(
                    "rules: unknown rule id {id:?} (not a built-in rule or a \
                     [[trace.lint.require]] id)"
                );
            }
        }
    }

    // The gate rules default to warning severity, yet a gate that detects
    // drift must fail: `changed_only` therefore defaults `fail_on` to
    // "warning" (an explicit `fail_on` still wins).
    let default_fail_on = if changed_only { "warning" } else { "error" };
    let fail_on = arguments
        .get("fail_on")
        .and_then(|v| v.as_str())
        .unwrap_or(default_fail_on);
    let fail_on_severity = match fail_on {
        "error" => Severity::Error,
        "warning" => Severity::Warning,
        other => anyhow::bail!("fail_on={other:?} must be \"error\" or \"warning\""),
    };

    let format = arguments
        .get("format")
        .and_then(|v| v.as_str())
        .unwrap_or("json");
    if format != "json" && format != "text" {
        anyhow::bail!("format={format:?} must be \"json\" or \"text\"");
    }

    let limit = arguments
        .get("limit")
        .and_then(|v| v.as_u64())
        .map_or(DEFAULT_FINDINGS, |n| {
            usize::try_from(n).unwrap_or(usize::MAX)
        });

    // E6: fully read-only load (in-memory-only resync, runs::load_latest_readonly,
    // task_ids resolved from the task side without self-repair).
    // Asked for the drift alone, the lint can answer around an unreadable task;
    // every other rule needs the whole task set.
    let only_dev_stage_drift = rules_filter
        .as_ref()
        .is_some_and(|ids| ids.iter().all(|id| id == DEV_STAGE_DRIFT_RULE));
    let hidden = if only_dev_stage_drift {
        HiddenTasks::Tolerate
    } else {
        HiddenTasks::Refuse
    };
    let read_only = load_trace_input_tolerating(handoff, Vec::new(), hidden)?;
    let graph = TraceGraph::build(&read_only.loaded.trace_input);
    let item_meta = collect_item_lint_meta(&read_only.loaded.docs);

    let tree_text = collect_item_tree_text(
        handoff,
        &read_only.loaded.docs,
        &layer_prefix_table(handoff)?,
    )?;

    // The shared orphan predicate, over the whole task tree. Skipped when the
    // rule cannot report anything, so a filtered run pays nothing for it.
    let orphan_tasks =
        if builtin_rule_is_active(TASK_ORPHAN_RULE, &trace_config, rules_filter.as_ref()) {
            load_orphan_tasks_with_docs(handoff, &read_only.loaded.docs)?
        } else {
            Vec::new()
        };

    // The roadmap of the documents as this run sees them. Also skipped when the
    // rule cannot report anything.
    let roadmap =
        if builtin_rule_is_active(TASK_OFF_ROADMAP_RULE, &trace_config, rules_filter.as_ref()) {
            Some(super::roadmap_health::read_roadmap(
                handoff,
                &read_only.loaded.docs,
            )?)
        } else {
            None
        };
    let off_roadmap = roadmap.as_ref().map(off_roadmap_tasks).unwrap_or_default();

    let lint_ctx = LintContext {
        docs: &read_only.loaded.docs,
        item_meta: &item_meta,
        unreadable: &read_only.unreadable,
        task_ids_drift: &read_only.task_ids_drift,
        dev_stage_drift: &read_only.dev_stage_drift,
        per_doc_sync_warnings: &read_only.per_doc_sync_warnings,
        resynced_doc_slugs: &read_only.resynced_doc_slugs,
        tree_text: &tree_text,
        orphan_tasks: &orphan_tasks,
        off_roadmap: &off_roadmap,
    };

    let mut findings = evaluate(
        &graph,
        &read_only.loaded.trace_input,
        &lint_ctx,
        &trace_config,
        rules_filter.as_ref(),
    );

    // Nobody has worked on these yet, on purpose: that is one fact about the
    // plan, not a finding per requirement.
    let awaiting = super::roadmap_health::awaiting_start(handoff, &read_only.loaded.docs);
    let before = findings.len();
    if !awaiting.is_empty() {
        findings.retain(|f| {
            !(AWAITED_RULES.contains(&f.rule.as_str())
                && f.item.as_ref().is_some_and(|id| awaiting.contains(id)))
        });
    }
    let awaited = findings.len() < before;

    let mut changed_files: Vec<String> = Vec::new();
    if changed_only {
        changed_files = git_diff_changed_files_strict(&ctx.project_dir)?;
        let normalized: Vec<String> = changed_files
            .iter()
            .map(|f| normalize_req_impact_path(f))
            .collect();
        // Direct ref matches only: a `scope_path` match is indirect and would
        // pull every item of a broad document into the gate. The helper labels
        // an item with the match type of the FIRST changed file that hits any
        // branch, so an earlier in-scope file would mask a later direct ref;
        // query one file at a time and union the direct hits instead.
        let in_scope: HashSet<String> = normalized
            .iter()
            .flat_map(|file| {
                find_affected_requirements(&read_only.loaded.docs, std::slice::from_ref(file))
            })
            .filter(|a| a.match_type != "scope_path")
            .map(|a| a.stable_id)
            .collect();
        // Asked for by name only: which items such a document holds, and so
        // whether a changed file touches them, cannot be told.
        findings.retain(|f| {
            (f.rule == FRONTMATTER_INVALID_RULE && !changed_files.is_empty())
                || f.item.as_ref().is_some_and(|id| in_scope.contains(id))
        });
    }

    let mut counts = json!({"error": 0, "warning": 0, "info": 0});
    for f in &findings {
        let key = severity_str(f.severity);
        counts[key] = json!(counts[key].as_i64().unwrap_or(0) + 1);
    }

    // `exit_code` reflects every matching finding, not just the ones that
    // survive `limit` below: `limit` only bounds the response size, and
    // `counts` is likewise computed before truncation (a `--limit 0` run
    // must not report exit 0 while `counts.error > 0`).
    let has_failing = findings.iter().any(|f| f.severity >= fail_on_severity);
    // A requirement the drift rule was asked about and could not judge must not
    // pass for a clean one.
    let drift_unjudged = read_only.requirements_unjudged
        && builtin_rule_is_active(DEV_STAGE_DRIFT_RULE, &trace_config, rules_filter.as_ref());
    // An unreadable document is a finding of its own rule. A run narrowed to
    // other rules would not mention it, and has not checked what is in it.
    let nothing_to_lint = changed_only && changed_files.is_empty();
    let unreported_docs = if rules_filter.is_some()
        && !nothing_to_lint
        && !builtin_rule_is_active(
            FRONTMATTER_INVALID_RULE,
            &trace_config,
            rules_filter.as_ref(),
        ) {
        read_only
            .unreadable
            .iter()
            .map(|u| u.slug.as_str())
            .collect()
    } else {
        Vec::new()
    };
    let exit_code = if read_only.tasks_incomplete || drift_unjudged || !unreported_docs.is_empty() {
        INCOMPLETE_EXIT_CODE
    } else {
        i32::from(has_failing)
    };

    let matching_total = findings.len();
    // M2-08 rework (reviewer round 1 MAJOR finding): `read_only.warnings`
    // alone omits `read_only.loaded.config_warnings` — the layer-registry and
    // profile-resolution warnings wiki/260 §2.1 requires `trace_lint` to
    // surface the same as `trace_report` does. Deduped (preserving order)
    // because a registry warning also gets re-emitted into
    // `read_only.warnings` once per in-memory-resynced layer document
    // (`sync_layer_items_local` rebuilds its own `LayerRegistry` and extends
    // its warnings with it) — without dedup, N resynced documents would turn
    // one misconfigured `[[trace.layer]]` into N+1 copies of the same
    // warning.
    let mut warnings = read_only.warnings.clone();
    warnings.extend(read_only.loaded.config_warnings.clone());
    if changed_only && changed_files.is_empty() {
        warnings.push(
            "changed_only: `git diff HEAD --name-only` reported no changed files — \
             nothing was linted"
                .to_string(),
        );
    }
    dedup_preserve_order(&mut warnings);
    if read_only.tasks_incomplete {
        warnings.push(format!(
            "the check is incomplete because a task could not be read: \
             exit_code {INCOMPLETE_EXIT_CODE}"
        ));
    }
    if !unreported_docs.is_empty() {
        warnings.push(format!(
            "the check is incomplete because a document could not be read ({}): \
             exit_code {INCOMPLETE_EXIT_CODE}",
            unreported_docs.join(", ")
        ));
    }
    if drift_unjudged {
        warnings.push(format!(
            "the check is incomplete because a requirement could not be judged while a document \
             is missing or unreadable: exit_code {INCOMPLETE_EXIT_CODE}"
        ));
    }
    let mut counts_by_rule: BTreeMap<&str, usize> = BTreeMap::new();
    for finding in &findings {
        *counts_by_rule.entry(finding.rule.as_str()).or_default() += 1;
    }
    let counts_by_rule = json!(counts_by_rule);
    let truncated = matching_total > limit;
    if truncated {
        findings.truncate(limit);
        warnings.push(format!(
            "findings truncated to limit={limit} of {matching_total} matching entries; \
             counts_by_rule counts them all. Pass rules=[\"<rule>\"] to see one rule, or a \
             larger limit."
        ));
    }

    let mut out = json!({
        "findings": findings.iter().map(finding_json).collect::<Vec<_>>(),
        "counts": counts,
        "counts_by_rule": counts_by_rule,
        "exit_code": exit_code,
        "warnings": warnings,
    });
    if awaited {
        out["awaiting_start"] = json!(awaiting.len());
    }
    if truncated {
        out["truncated"] = json!(true);
    }
    if changed_only {
        out["changed_only"] = json!(true);
        out["changed_files"] = json!(changed_files);
    }
    if format == "text" {
        out["text"] = json!(render_text(&findings));
    }

    Ok(serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()))
}

/// One layer item's definition text as written in its document body.
pub(super) struct ItemBody {
    /// The statement without its acceptance-criteria block.
    pub(super) statement: String,
    /// `(label, text)` per acceptance criterion, in source order.
    pub(super) acceptance: Vec<(String, String)>,
}

/// Parses every layer document's body afresh (read-only, so the text is the
/// document as it is on disk, not as it was last synced) and keeps each
/// item's statement and acceptance criteria. The first occurrence of a
/// duplicated id wins, as in the trace graph.
pub(super) fn collect_item_bodies(
    handoff: &std::path::Path,
    docs: &[DocMetadata],
    prefix_table: &HashMap<String, Vec<String>>,
) -> Result<HashMap<String, ItemBody>> {
    let mut out: HashMap<String, ItemBody> = HashMap::new();
    for doc in docs.iter().filter(|d| d.layer.is_some()) {
        let Some(body) = read_doc_body(handoff, &doc.slug)? else {
            continue;
        };
        for item in parse_layer_body(&body, doc.layer.as_deref(), prefix_table).items {
            out.entry(item.id).or_insert_with(|| ItemBody {
                statement: item.def_statement,
                acceptance: item
                    .acceptance
                    .into_iter()
                    .map(|a| (a.label, a.text))
                    .collect(),
            });
        }
    }
    Ok(out)
}

/// The text a quality prompt evaluates: title, then the statement, then the
/// acceptance criteria — the whole definition, so e.g. `verifiable` is judged
/// against the criteria the item actually states, not a heading alone.
fn compose_item_text(title: &str, statement: &str, acceptance: &[(String, String)]) -> String {
    let mut text = title.to_string();
    if !statement.is_empty() {
        text.push_str("\n\n");
        text.push_str(statement);
    }
    if !acceptance.is_empty() {
        text.push_str("\n\nAcceptance criteria:");
        for (label, ac) in acceptance {
            text.push_str(&format!("\n- {label}: {ac}"));
        }
    }
    text
}

/// Builds the single set-scoped prompt entry `aspects=["completeness_set"]`
/// returns: every selected item's `[stable_id] title + statement + acceptance`
/// block joined into one `text`, so the LLM can judge what the set as a whole
/// is missing.
fn compose_set_prompt(entries: &[(String, String)], aspects: &[QualityAspect]) -> Value {
    let text = entries
        .iter()
        .map(|(id, body)| format!("[{id}] {body}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let aspect_values: Vec<Value> = aspects
        .iter()
        .map(|a| {
            json!({
                "name": a.name(),
                "prompt_template": a.prompt_template(),
                "context": a.context(),
            })
        })
        .collect();
    json!({
        "scope": "set",
        "items_included": entries.len(),
        "item_ids": entries.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        "text": text,
        "aspects": aspect_values,
    })
}

/// `handoff_trace_lint(action="quality_prompt")` (wiki/270-vmodel-m3-design.md
/// §4.6, M3-10, FR-504/E22): returns LLM prompt templates for the
/// ISO/IEC/IEEE 29148 quality aspects this crate cannot check by string
/// matching alone (`singular`/`verifiable`/`unambiguous`/`complete`/
/// `feasible`/`traceable`/`necessary`/`implementation_free`/`consistent` —
/// `src/trace/quality.rs`). The set-level `completeness_set` aspect is only
/// produced when named explicitly in `aspects`, and then replaces the per-item
/// prompts with one prompt covering every selected item. Read-only, same E6 load
/// `handle_lint` uses — no LLM call happens here (E22: "MCP サーバー内で LLM
/// を呼ばない"); the caller fills `{text}` in each `prompt_template` with the
/// item's own text and sends it to an LLM itself.
/// `items` argument shared by `quality_prompt` and `nfr_check`
/// (present-but-empty is a usage error, same policy `handle_lint`'s `rules`
/// filter and `trace_next`'s `kinds` filter use — never silently "matches
/// nothing"). `None` = the argument was omitted.
fn parse_items_filter(arguments: &Value) -> Result<Option<HashSet<String>>> {
    let Some(v) = arguments.get("items") else {
        return Ok(None);
    };
    let arr = v
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("items: must be an array of stable_ids, got {v}"))?;
    let ids: HashSet<String> = arr
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    if ids.is_empty() {
        anyhow::bail!(
            "items: must not be empty (omit entirely to scan every requirement-layer item)"
        );
    }
    Ok(Some(ids))
}

fn handle_quality_prompt(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let items_filter = parse_items_filter(arguments)?;

    // `aspects` (same fail-safe policy: an unrecognized name is rejected, not
    // silently dropped — a typo must not quietly narrow the response).
    let aspects: Vec<QualityAspect> = match arguments.get("aspects") {
        None => ALL_ASPECTS.to_vec(),
        Some(v) => {
            let arr = v.as_array().ok_or_else(|| {
                anyhow::anyhow!("aspects: must be an array of aspect names, got {v}")
            })?;
            if arr.is_empty() {
                anyhow::bail!(
                    "aspects: must not be empty (omit entirely to use every quality aspect)"
                );
            }
            let mut out = Vec::new();
            for v in arr {
                let name = v.as_str().ok_or_else(|| {
                    anyhow::anyhow!("aspects: each entry must be a string, got {v}")
                })?;
                let aspect = QualityAspect::parse(name).ok_or_else(|| {
                    anyhow::anyhow!(
                        "aspects: unknown aspect {name:?} (expected one of {:?} or \"completeness_set\")",
                        ALL_ASPECTS.iter().map(|a| a.name()).collect::<Vec<_>>()
                    )
                })?;
                out.push(aspect);
            }
            out
        }
    };
    // `completeness_set` judges the set as a whole, so it cannot share a
    // response with per-item aspects — reject the mix instead of silently
    // dropping one half.
    let set_scope = aspects.contains(&QualityAspect::CompletenessSet);
    if set_scope && aspects.iter().any(|a| *a != QualityAspect::CompletenessSet) {
        anyhow::bail!(
            "aspects: \"completeness_set\" is exclusive — request it alone (it covers the whole requirement set in one prompt), not together with per-item aspects"
        );
    }

    let read_only = load_trace_input_fully_read_only(handoff, Vec::new())?;
    let item_meta = collect_item_lint_meta(&read_only.loaded.docs);
    let item_bodies = collect_item_bodies(
        handoff,
        &read_only.loaded.docs,
        &layer_prefix_table(handoff)?,
    )?;

    // Default scope (`items` omitted): every `requirement`-layer item
    // (§4.6: "省略時は全 requirement 層項目"). An explicit `items` list is
    // not restricted to the `requirement` layer — the caller named these ids
    // on purpose.
    let mut prompts = Vec::new();
    let mut set_entries: Vec<(String, String)> = Vec::new();
    for item in &read_only.loaded.trace_input.items {
        let selected = match &items_filter {
            Some(ids) => ids.contains(&item.stable_id),
            None => item.layer.as_deref() == Some("requirement"),
        };
        if !selected {
            continue;
        }
        let title = item_meta
            .get(&item.stable_id)
            .map(|m| m.title.clone())
            .unwrap_or_default();
        // An item with no parsed body (a non-layer item, or an implicit
        // acceptance-verification item) is judged on its title alone.
        let body = item_bodies.get(&item.stable_id);
        let statement = body.map_or("", |b| b.statement.as_str());
        let acceptance: &[(String, String)] = body.map_or(&[], |b| b.acceptance.as_slice());
        let text = compose_item_text(&title, statement, acceptance);
        if set_scope {
            set_entries.push((item.stable_id.clone(), text));
            continue;
        }
        let item_aspects: Vec<Value> = aspects
            .iter()
            .map(|a| {
                json!({
                    "name": a.name(),
                    "prompt_template": a.prompt_template(),
                    "context": a.context(),
                })
            })
            .collect();
        prompts.push(json!({
            "item_id": item.stable_id,
            "title": title,
            "statement": statement,
            "acceptance": acceptance
                .iter()
                .map(|(label, text)| json!({"label": label, "text": text}))
                .collect::<Vec<_>>(),
            "text": text,
            "aspects": item_aspects,
        }));
    }
    // Deterministic order (natural stable_id order), matching every other
    // read-only trace tool's own sort discipline.
    prompts.sort_by(|a, b| {
        let ai = a["item_id"].as_str().unwrap_or("");
        let bi = b["item_id"].as_str().unwrap_or("");
        ai.cmp(bi)
    });

    let mut warnings = read_only.warnings.clone();
    warnings.extend(read_only.loaded.config_warnings.clone());
    if set_scope {
        set_entries.sort_by(|a, b| a.0.cmp(&b.0));
        if set_entries.is_empty() {
            warnings.push(
                "quality_prompt completeness_set: no items selected, the set prompt is empty"
                    .to_string(),
            );
        }
        prompts.push(compose_set_prompt(&set_entries, &aspects));
    }
    dedup_preserve_order(&mut warnings);

    let out = json!({
        "prompts": prompts,
        "warnings": warnings,
    });
    Ok(serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()))
}

/// Review states a `nfr_check` category can be in. `applicable` /
/// `not_reviewed` are what the keyword classification derives on its own;
/// `reviewed` / `not_applicable` are decisions a caller records via `review`.
const NFR_STATUSES: &[&str] = &["reviewed", "applicable", "not_applicable", "not_reviewed"];
const NFR_STATUS_NOT_REVIEWED: &str = "not_reviewed";
const NFR_STATUS_APPLICABLE: &str = "applicable";
/// Key inside `nfr_coverage` holding only the caller-recorded decisions
/// (never the derived ones), so they survive later calls.
const NFR_REVIEWS_KEY: &str = "reviews";

/// `review` argument: `{<category>: <status>}`. Unknown category or status is
/// rejected (a typo must not silently record nothing).
fn parse_nfr_review(arguments: &Value) -> Result<Vec<(NfrCategory, &'static str)>> {
    let Some(v) = arguments.get("review") else {
        return Ok(Vec::new());
    };
    let obj = v.as_object().ok_or_else(|| {
        anyhow::anyhow!("review: must be an object of {{category: status}}, got {v}")
    })?;
    let mut out = Vec::new();
    for (name, status) in obj {
        let category = NfrCategory::parse(name).ok_or_else(|| {
            anyhow::anyhow!(
                "review: unknown category {name:?} (expected one of {:?})",
                ALL_NFR_CATEGORIES
                    .iter()
                    .map(|c| c.name())
                    .collect::<Vec<_>>()
            )
        })?;
        let status = status
            .as_str()
            .and_then(|s| NFR_STATUSES.iter().find(|k| **k == s).copied())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "review: {name:?} has invalid status {status} (expected one of {NFR_STATUSES:?})"
                )
            })?;
        out.push((category, status));
    }
    Ok(out)
}

/// `action="nfr_check"` (SPEC-RQ-001): the ISO/IEC 25010 NFR checklist.
/// Classifies the selected requirements into the eight characteristics
/// (`classify_nfr_item`), returns one entry per characteristic with its
/// prompt template, and records the result in `_trace_report.json`'s
/// `nfr_coverage`. Unlike the other actions this one writes — only that one
/// derived file, under the process write lock.
fn handle_nfr_check(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;
    let items_filter = parse_items_filter(arguments)?;
    let reviews = parse_nfr_review(arguments)?;

    let read_only = load_trace_input_fully_read_only(handoff, Vec::new())?;
    let item_meta = collect_item_lint_meta(&read_only.loaded.docs);
    let item_bodies = collect_item_bodies(
        handoff,
        &read_only.loaded.docs,
        &layer_prefix_table(handoff)?,
    )?;

    let mut warnings = read_only.warnings.clone();
    warnings.extend(read_only.loaded.config_warnings.clone());

    // Default scope: every `requirement`-layer item. An explicit `items`
    // list is not restricted to that layer (same as `quality_prompt`).
    let mut by_category: Vec<Vec<String>> = vec![Vec::new(); ALL_NFR_CATEGORIES.len()];
    let mut unclassified: Vec<String> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for item in &read_only.loaded.trace_input.items {
        let selected = match &items_filter {
            Some(ids) => ids.contains(&item.stable_id),
            None => item.layer.as_deref() == Some("requirement"),
        };
        if !selected || !seen.insert(item.stable_id.as_str()) {
            continue;
        }
        let title = item_meta
            .get(&item.stable_id)
            .map(|m| m.title.as_str())
            .unwrap_or_default();
        let body = item_bodies.get(&item.stable_id);
        let text = compose_item_text(
            title,
            body.map_or("", |b| b.statement.as_str()),
            body.map_or(&[], |b| b.acceptance.as_slice()),
        );
        let categories = classify_nfr_item(&item.stable_id, &text);
        if categories.is_empty() {
            unclassified.push(item.stable_id.clone());
        }
        for c in categories {
            let idx = ALL_NFR_CATEGORIES
                .iter()
                .position(|k| *k == c)
                .expect("ALL_NFR_CATEGORIES lists every category");
            by_category[idx].push(item.stable_id.clone());
        }
    }
    if let Some(ids) = &items_filter {
        let mut missing: Vec<&String> = ids
            .iter()
            .filter(|id| !seen.contains(id.as_str()))
            .collect();
        missing.sort();
        for id in missing {
            warnings.push(format!("nfr_check: item {id:?} not found, skipped"));
        }
    }
    for list in by_category
        .iter_mut()
        .chain(std::iter::once(&mut unclassified))
    {
        list.sort();
    }

    // Merge with the decisions recorded by earlier calls and persist.
    let statuses = with_persisted_trace_report(handoff, |report| {
        let mut recorded: serde_json::Map<String, Value> = report
            .get(NFR_COVERAGE_KEY)
            .and_then(|c| c.get(NFR_REVIEWS_KEY))
            .and_then(|r| r.as_object())
            .cloned()
            .unwrap_or_default();
        for (category, status) in &reviews {
            if *status == NFR_STATUS_NOT_REVIEWED {
                recorded.remove(category.name());
            } else {
                recorded.insert(category.name().to_string(), json!(status));
            }
        }
        let statuses: Vec<String> = ALL_NFR_CATEGORIES
            .iter()
            .zip(&by_category)
            .map(|(c, items)| {
                recorded
                    .get(c.name())
                    .and_then(|v| v.as_str())
                    .filter(|s| NFR_STATUSES.contains(s))
                    .map(String::from)
                    .unwrap_or_else(|| {
                        if items.is_empty() {
                            NFR_STATUS_NOT_REVIEWED
                        } else {
                            NFR_STATUS_APPLICABLE
                        }
                        .to_string()
                    })
            })
            .collect();
        report[NFR_COVERAGE_KEY] = json!({
            "categories": ALL_NFR_CATEGORIES
                .iter()
                .zip(&statuses)
                .zip(&by_category)
                .map(|((c, status), items)| json!({"name": c.name(), "status": status, "items": items}))
                .collect::<Vec<_>>(),
            "unclassified": unclassified,
            "scope": items_filter.as_ref().map(|ids| {
                let mut v: Vec<&String> = ids.iter().collect();
                v.sort();
                v
            }),
            NFR_REVIEWS_KEY: recorded,
        });
        Ok(statuses)
    })?;

    dedup_preserve_order(&mut warnings);
    let categories: Vec<Value> = ALL_NFR_CATEGORIES
        .iter()
        .zip(&statuses)
        .zip(&by_category)
        .map(|((c, status), items)| {
            json!({
                "name": c.name(),
                "status": status,
                "items": items,
                "prompt_template": c.prompt_template(),
                "context": c.context(),
            })
        })
        .collect();
    let out = json!({
        "categories": categories,
        "unclassified": unclassified,
        "warnings": warnings,
    });
    Ok(serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()))
}
