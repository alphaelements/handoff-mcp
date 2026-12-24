//! MCP handlers for the memory feature (save / query / delete).
//!
//! All three return a **parseable JSON string** as their content text, so both
//! the wrapper path and the Claude Code `mcp_tool` hook path can consume them
//! with the same JSON parse. `memory_query` supports per-session diff injection
//! via the `injected/` sidecar (P2); `memory_cleanup` lands in P3.

use anyhow::Result;
use serde_json::{json, Value};

use std::path::Path;

use super::HandlerContext;
use crate::context::injection::{filter_already_injected, rank_with_semantic, RankConfig};
use crate::semantic::semantic_model;
use crate::storage::config::{read_config, SettingsConfig};
use crate::storage::events::{append_event, EventRecord, EVENT_MEMORY_MERGED};
use crate::storage::memory::{
    create_memory, delete_memory, gc_injected_sets, is_valid_memory_kind, now_rfc3339,
    read_all_memories, read_injected_set, read_memory_by_id, strip_usage_stats, write_injected_set,
    write_memory, MemoryEntry, VALID_MEMORY_KINDS,
};

/// Bonus added to a memory's BM25 score when one of its `scope_paths` is a
/// prefix of one of the query's `file_paths`. Ensures file-specific rules are
/// reliably surfaced even when the prompt text barely mentions them. Kept a
/// constant (not exposed in config) — it is an internal ranking weight, not a
/// user-facing threshold.
const SCOPE_PATH_BONUS: f64 = 2.0;

/// Weight applied to the semantic-similarity bonus in [`rank_with_semantic`]:
/// `semantic_weight * (cos + 1.0) / 2.0`, so the max possible bonus (at
/// cos=1.0) equals this constant. Kept a constant (not exposed in config,
/// same rationale as [`SCOPE_PATH_BONUS`]) — config-surfacing this weight is
/// future work (see wiki/170-lexsim-hybrid-integration.md §2).
const SEMANTIC_WEIGHT: f64 = 1.0;

/// Independent, lower floor applied to a candidate's semantic bonus **alone**
/// (before BM25/scope are added), letting a BM25=0 cross-lingual match
/// survive even though its combined score can never clear the much higher
/// `memory_query_min_score` production default (2.0) — see
/// [`rank_with_semantic`]'s doc comment for the two-floor rationale.
///
/// Tuned at 0.87 (well above `SEMANTIC_WEIGHT`'s midpoint of 0.5, i.e.
/// cos > 0.74) because the bundled hash-feature embedding model gives
/// short, function-word-heavy text pairs a non-trivial positive cosine
/// similarity (observed ~0.6-0.73) purely from shared particle/trigram
/// structure, not topical meaning. A lower floor would let that noise leak
/// through as a false-positive cross-lingual match. 0.87 was chosen as the
/// smallest floor that (a) still clears for a genuine cross-lingual
/// paraphrase sharing an anchor term (see `tests/integration/tool_memory.rs`'s
/// `cross_lingual_recall_reachable_at_production_min_score_default`) and
/// (b) stays above the observed noise ceiling.
const SEMANTIC_MIN_SCORE: f64 = 0.87;

/// Lexical/semantic blend weight for near-duplicate detection
/// (`memory_save`'s conflict check and `similar_clusters`), i.e. `alpha` in
/// `alpha * jaccard + (1 - alpha) * semantic_cosine_bonus`.
///
/// The design doc (wiki/170-lexsim-hybrid-integration.md §3) originally
/// specified `alpha = 0.7`, but at the production default
/// `memory_dup_threshold = 0.72` that value can never clear the threshold
/// for the semantic-assisted paraphrase cases the feature exists to catch
/// (verified: an English paraphrase pair with partial lexical overlap scores
/// only 0.6677 at alpha=0.7). `0.5` was chosen empirically as the highest
/// alpha that (a) clears 0.72 for that paraphrase pair (0.7444) and (b)
/// keeps a healthy margin under 0.72 for genuinely unrelated memory pairs
/// (~0.40-0.44 in samples), so the additional recall does not come at the
/// cost of merging unrelated memories. Lower alpha increases recall further
/// but shrinks that separation margin — see
/// `near_duplicate_conflict_fires_at_production_default_threshold` in
/// tests/integration/tool_memory.rs for the regression guard.
const HYBRID_DUP_ALPHA: f32 = 0.5;

/// Load the memory tuning settings from the project's `config.toml`.
///
/// Missing `memory_*` keys (a pre-0.13.0 config) are filled by serde defaults at
/// parse time, so a legacy config still parses cleanly and yields the spec
/// defaults. Only a *genuinely corrupt* config.toml fails the parse — that is a
/// real error and is propagated, not silently swallowed. If the file is absent
/// altogether we fall back to defaults (the same as every other key's default).
fn memory_settings(handoff: &Path) -> Result<SettingsConfig> {
    let path = handoff.join("config.toml");
    if !path.exists() {
        return Ok(SettingsConfig::default());
    }
    Ok(read_config(&path)?.settings)
}

/// The JSON payload every memory tool returns when `settings.memory_enabled` is
/// false: a benign no-op the hook paths can parse, never an error (a disabled
/// feature must not make automatic UserPromptSubmit/SessionStart hooks noisy).
/// Carries `disabled: true` plus empty equivalents of each tool's normal shape
/// so a caller that reads `memories` / `auto_merged_exact` still sees a valid
/// structure.
fn disabled_payload() -> String {
    to_json(&json!({
        "disabled": true,
        "memories": [],
        "injected_count": 0,
        "auto_merged_exact": 0,
        "cleanup_recommendations": { "similar_clusters": [], "stale": [] },
        "injected_sidecars_removed": 0,
    }))
}

/// `memory_save` — persist a memory, with AI-driven dedup.
///
/// Resolution order (see spec C):
/// 1. `merge_into` → commit an AI merge (overwrite target, absorb others).
/// 2. exact content-hash match → `duplicate_exact` (no write).
/// 3. near-duplicate (Jaccard ≥ threshold) and not `force` → `conflict` (no
///    write; returns both bodies for the AI to merge).
/// 4. otherwise → new `saved`.
pub fn handle_save(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;
    let settings = memory_settings(handoff)?;
    if !settings.memory_enabled {
        return Ok(disabled_payload());
    }

    let text = arguments
        .get("text")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("'text' is required and must be non-empty"))?
        .to_string();

    let kind = arguments
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("lesson")
        .to_string();
    if !is_valid_memory_kind(&kind) {
        anyhow::bail!(
            "Invalid kind '{kind}'. Must be one of: {}",
            VALID_MEMORY_KINDS.join(", ")
        );
    }

    let tags = string_array(arguments, "tags");
    let keywords = string_array(arguments, "keywords");
    let scope_paths = string_array(arguments, "scope_paths");
    let force = arguments
        .get("force")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // (1) Explicit merge commit.
    if let Some(merge_into) = arguments.get("merge_into").and_then(|v| v.as_str()) {
        let absorb_ids = string_array(arguments, "absorb_ids");
        return commit_merge(
            handoff,
            merge_into,
            &absorb_ids,
            text,
            kind,
            tags,
            keywords,
            scope_paths,
        );
    }

    let existing = read_all_memories(handoff)?;
    let new_hash = lexsim::content_hash(&text);

    // (2) Exact duplicate (same canonical content).
    if let Some(dup) = existing.iter().find(|m| m.content_hash == new_hash) {
        return Ok(to_json(&json!({
            "status": "duplicate_exact",
            "existing_id": dup.id,
        })));
    }

    // (3) Near-duplicate: hand both bodies back for AI-driven merge.
    if !force {
        let dup_threshold = settings.memory_dup_threshold;
        // Build the new memory's index text (body + tags + keywords),
        // matching MemoryEntry::index_text() for symmetric hybrid_jaccard
        // (lexical Jaccard + semantic cosine bonus) comparison.
        let mut new_index = text.clone();
        if !tags.is_empty() {
            new_index.push(' ');
            new_index.push_str(&tags.join(" "));
        }
        if !keywords.is_empty() {
            new_index.push(' ');
            new_index.push_str(&keywords.join(" "));
        }
        let model = semantic_model();
        let mut similar: Vec<Value> = Vec::new();
        for m in &existing {
            let score =
                lexsim::hybrid_jaccard(&new_index, &m.index_text(), model, HYBRID_DUP_ALPHA);
            if score >= dup_threshold {
                similar.push(json!({
                    "id": m.id,
                    "text": m.text,
                    "kind": m.kind,
                    "score": round2(score),
                }));
            }
        }
        if !similar.is_empty() {
            similar.sort_by(|a, b| {
                b["score"]
                    .as_f64()
                    .partial_cmp(&a["score"].as_f64())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            return Ok(to_json(&json!({
                "status": "conflict",
                "new": { "text": text, "kind": kind },
                "similar": similar,
                "instruction": "These are near-duplicates. Merge them and call memory_save again \
                    with merge_into=<id> and absorb_ids=[other ids], or pass force=true to save \
                    separately.",
            })));
        }
    }

    // (4) New memory.
    let entry = MemoryEntry::new(
        String::new(), // chosen by `create_memory`
        text,
        kind,
        tags,
        keywords,
        scope_paths,
        now_rfc3339(),
    );
    let id = create_memory(handoff, entry)?;
    Ok(to_json(&json!({ "status": "saved", "id": id })))
}

/// Commit an AI-driven merge: overwrite `merge_into` with the merged text and
/// delete the absorbed memories, recording them in `superseded_ids`.
#[allow(clippy::too_many_arguments)]
fn commit_merge(
    handoff: &std::path::Path,
    merge_into: &str,
    absorb_ids: &[String],
    text: String,
    kind: String,
    tags: Vec<String>,
    keywords: Vec<String>,
    scope_paths: Vec<String>,
) -> Result<String> {
    let mut target = read_memory_by_id(handoff, merge_into)?
        .ok_or_else(|| anyhow::anyhow!("merge_into target not found: {merge_into}"))?;

    let now = now_rfc3339();
    target.text = text;
    target.kind = kind;
    if !tags.is_empty() {
        target.tags = tags;
    }
    if !keywords.is_empty() {
        target.keywords = keywords;
    }
    if !scope_paths.is_empty() {
        target.scope_paths = scope_paths;
    }
    target.content_hash = lexsim::content_hash(&target.text);
    target.updated_at = now;

    let target_id = target.id.clone();
    let mut absorbed: Vec<String> = Vec::new();
    for raw in absorb_ids {
        if raw == &target_id {
            continue; // never absorb the target into itself
        }
        if let Some(m) = read_memory_by_id(handoff, raw)? {
            // Fold the absorbed memory's metadata into the target before
            // deleting, so keywords/tags/scope_paths are not lost.
            for kw in &m.keywords {
                if !target.keywords.contains(kw) {
                    target.keywords.push(kw.clone());
                }
            }
            for t in &m.tags {
                if !target.tags.contains(t) {
                    target.tags.push(t.clone());
                }
            }
            for s in &m.scope_paths {
                if !target.scope_paths.contains(s) {
                    target.scope_paths.push(s.clone());
                }
            }
            if delete_memory(handoff, &m.id)? {
                absorbed.push(m.id);
            }
        }
    }
    for a in &absorbed {
        if !target.superseded_ids.contains(a) {
            target.superseded_ids.push(a.clone());
        }
    }

    write_memory(handoff, &target)?;
    Ok(to_json(&json!({
        "status": "merged",
        "id": target_id,
        "absorbed_ids": absorbed,
    })))
}

/// `memory_query` — return memories relevant to the current prompt/file.
///
/// BM25 relevance + scope-path boosting, then **per-session diff injection**
/// (spec D): when `session_id` is given, memories already injected this session
/// with the same `content_hash` are filtered out, while an edited memory (new
/// hash) is re-injected. With `mark_injected` (default true) the survivors are
/// recorded in the session sidecar (local state, git-ignored). The memory files
/// themselves are never written by a query. Without `session_id` this degrades
/// to plain relevance ranking.
pub fn handle_query(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let text = arguments
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let settings = memory_settings(handoff)?;
    if !settings.memory_enabled {
        return Ok(disabled_payload());
    }
    let tool_name = arguments.get("tool_name").and_then(|v| v.as_str());
    let file_paths = string_array(arguments, "file_paths");
    let limit = arguments
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .filter(|n| *n > 0)
        .unwrap_or(settings.memory_query_limit as usize);
    let session_id = arguments
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mark_injected = arguments
        .get("mark_injected")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let memories = read_all_memories(handoff)?;
    if memories.is_empty() {
        return Ok(to_json(&json!({ "memories": [], "injected_count": 0 })));
    }

    // Build the weighted BM25 corpus from per-memory weighted tokens.
    // Keywords get doc-side TF boost (weight 2.0) via build_weighted_tokens;
    // stopwords and CL-CnG trigrams from stopword-only context are excluded.
    let doc_tokens: Vec<Vec<lexsim::WeightedToken>> =
        memories.iter().map(|m| m.index_weighted_tokens()).collect();
    let corpus = lexsim::Corpus::build_weighted_tokens(&doc_tokens);

    // Query = prompt text + tool name + file basenames (so a PreToolUse hook
    // that only passes a file path still matches name-related memories).
    let mut query_tokens = lexsim::tokenize_weighted(&text);
    if let Some(tn) = tool_name {
        query_tokens.extend(lexsim::tokenize_weighted(tn));
    }
    for p in &file_paths {
        query_tokens.extend(lexsim::tokenize_weighted(&basename(p)));
    }

    // Score + scope-path bonus, then threshold and rank (shared with doc_query).
    let scope_paths: Vec<Vec<String>> = memories.iter().map(|m| m.scope_paths.clone()).collect();
    let rank_config = RankConfig {
        min_score: settings.memory_query_min_score,
        relative_threshold: settings.memory_query_relative_threshold,
        scope_path_bonus: SCOPE_PATH_BONUS,
        // Rank without truncating yet — the session diff below needs the full
        // ranked order so it can backfill past already-injected memories.
        limit: memories.len(),
    };
    let doc_texts: Vec<String> = memories.iter().map(|m| m.index_text()).collect();
    let ranked = rank_with_semantic(
        &corpus,
        &query_tokens,
        &scope_paths,
        &file_paths,
        &doc_texts,
        &text,
        semantic_model(),
        &rank_config,
        SEMANTIC_WEIGHT,
        SEMANTIC_MIN_SCORE,
    );

    // Per-session diff: drop memories already injected this session at the same
    // hash. The `limit` is applied to the *fresh* set so the caller still gets up
    // to `limit` new memories even when earlier prompts already consumed some.
    let now = now_rfc3339();
    let injected_set = session_id.map(|sid| read_injected_set(handoff, sid, &now));
    let already_injected = |i: usize| match &injected_set {
        Some(set) => {
            let m = &memories[i];
            set.already_injected(&m.id, &m.content_hash)
        }
        None => false,
    };
    let fresh = filter_already_injected(ranked, already_injected, limit);

    let out: Vec<Value> = fresh
        .iter()
        .map(|item| {
            let m = &memories[item.index];
            let mut entry = json!({
                "id": m.id,
                "text": m.text,
                "kind": m.kind,
                "score": round2(item.score),
            });
            if !m.keywords.is_empty() {
                entry["keywords"] = json!(m.keywords);
            }
            entry
        })
        .collect();

    // Warn about returned memories that have no keywords — these get weaker
    // BM25 signal and would benefit from `memory_save` with explicit keywords.
    let missing_kw: Vec<&str> = fresh
        .iter()
        .filter(|item| memories[item.index].keywords.is_empty())
        .map(|item| memories[item.index].id.as_str())
        .collect();

    // Bookkeeping: record survivors in the sidecar. Only when we have a session
    // id and marking is enabled (the hook's normal path).
    if mark_injected && !fresh.is_empty() {
        if let Some(sid) = session_id {
            mark_injected_memories(handoff, sid, &memories, &fresh, &now)?;
        }
    }

    let mut result = json!({
        "memories": out,
        "injected_count": out.len(),
    });
    if !missing_kw.is_empty() {
        result["warnings"] = json!([
            format!(
                "{} injected memories have no keywords — add keywords via memory_save(merge_into=<id>) to improve match precision: {}",
                missing_kw.len(),
                missing_kw.join(", ")
            )
        ]);
    }

    Ok(to_json(&result))
}

/// Append the freshly-injected memories to the session sidecar.
///
/// This is the only thing a query writes: the sidecar suppresses re-injection
/// within one hook session and is local state under `memory/injected/` (ignored
/// by Git). The memory files themselves are never touched, so reading memories
/// cannot produce a Git diff. A failure to write the sidecar is surfaced — the
/// session's injection state is then unknown.
fn mark_injected_memories(
    handoff: &std::path::Path,
    session_id: &str,
    memories: &[MemoryEntry],
    fresh: &[crate::context::injection::RankItem],
    now: &str,
) -> Result<()> {
    let mut set = read_injected_set(handoff, session_id, now);
    set.updated_at = now.to_string();
    for item in fresh {
        let m = &memories[item.index];
        set.mark(&m.id, &m.content_hash);
    }
    write_injected_set(handoff, &set)?;
    Ok(())
}

/// `memory_delete` — remove a memory by id (AI-driven stale cleanup / tests).
pub fn handle_delete(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;
    if !memory_settings(handoff)?.memory_enabled {
        return Ok(disabled_payload());
    }

    let id = arguments
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("'id' is required"))?;

    // Resolve prefixes to a concrete id for a friendly delete-by-prefix.
    let resolved =
        read_memory_by_id(handoff, id)?.ok_or_else(|| anyhow::anyhow!("Memory not found: {id}"))?;
    let deleted = delete_memory(handoff, &resolved.id)?;
    if !deleted {
        anyhow::bail!("Memory not found: {id}");
    }
    Ok(to_json(&json!({ "status": "deleted", "id": resolved.id })))
}

/// `memory_cleanup` — SessionStart housekeeping (spec C).
///
/// Three independent passes over the memory store:
///
/// 1. **Exact duplicates** (identical `content_hash`) are merged losslessly when
///    — and only when — `apply_exact_merges` is true (default **false**, so the
///    SessionStart hook never rewrites or deletes a tracked memory): the oldest
///    memory in each hash group is kept, the others are deleted and recorded in
///    its `superseded_ids`, and a `memory.merged` event is appended. This is the
///    only pass that touches memory files.
/// 2. **Near-duplicate clusters** (Jaccard ≥ threshold, grouped by union-find)
///    and **stale** memories (`updated_at` older than `stale_days`) are
///    returned as *review candidates* for the AI or a human to look at; a
///    merge is committed with `memory_save(merge_into=…)`. Staleness is only an
///    age signal — it never proposes deletion. This pass never writes.
/// 3. The `injected/` sidecars older than the gc window are removed
///    (`memory_injected_gc_days = 0` disables this).
///
/// Returns a JSON string
/// `{"auto_merged_exact":n,"cleanup_recommendations":{"similar_clusters":[…],
/// "stale":[…]},"injected_sidecars_removed":k}`.
pub fn handle_cleanup(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;

    let settings = memory_settings(handoff)?;
    if !settings.memory_enabled {
        return Ok(disabled_payload());
    }
    let apply_exact_merges = arguments
        .get("apply_exact_merges")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let stale_days = arguments
        .get("stale_days")
        .and_then(|v| v.as_i64())
        .filter(|n| *n >= 0)
        .unwrap_or(settings.memory_stale_days);

    let now = chrono::Utc::now();
    let now_str = now.to_rfc3339();

    // (1) Exact-duplicate merge (lossless, opt-in). Re-reads memories afterward
    // so later passes see the merged store.
    let auto_merged_exact = if apply_exact_merges {
        merge_exact_duplicates(handoff, &now_str, ctx.agent_id.as_deref())?
    } else {
        0
    };

    let memories = read_all_memories(handoff)?;

    // (2a) Near-duplicate clusters (recommendation only).
    let similar_clusters = similar_clusters(&memories, settings.memory_dup_threshold);

    // (2b) Stale memories (recommendation only).
    let stale = stale_memories(&memories, stale_days, now);

    // (3) Garbage-collect old per-session sidecars.
    let injected_sidecars_removed =
        gc_injected_sets(handoff, settings.memory_injected_gc_days, now)?;

    Ok(to_json(&json!({
        "auto_merged_exact": auto_merged_exact,
        "cleanup_recommendations": {
            "similar_clusters": similar_clusters,
            "stale": stale,
        },
        "injected_sidecars_removed": injected_sidecars_removed,
    })))
}

/// `memory_strip_usage_stats` — opt-in migration that removes the obsolete
/// `hit_count` / `last_referenced_at` keys from existing memory files. Dry-run
/// unless `apply` is true; the report holds counts only.
pub fn handle_strip_usage_stats(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let handoff = &ctx.handoff_dir;
    if !memory_settings(handoff)?.memory_enabled {
        return Ok(disabled_payload());
    }
    let apply = arguments
        .get("apply")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let report = strip_usage_stats(handoff, apply)?;
    Ok(to_json(&json!({
        "mode": if apply { "apply" } else { "dry_run" },
        "scanned": report.scanned,
        "with_usage_stats": report.with_usage_stats,
        "stripped": report.stripped,
        "skipped_unparseable": report.skipped_unparseable,
    })))
}

/// Merge memories that share an identical `content_hash`. The oldest entry in
/// each group (by parsed `created_at`, ties broken by id) is kept; the rest are
/// absorbed into it and their files deleted. Returns the number of memories
/// absorbed (files removed). One `memory.merged` event is appended per group.
///
/// "Lossless" means **no signal is dropped**, not byte-identical text: the
/// canonical content is identical by construction (same hash over the tokenized
/// text), so the keeper's body already represents every absorbed memory's
/// meaning. To avoid losing the *other* fields, the keeper inherits the union of
/// every absorbed memory's `tags` / `keywords` / `scope_paths` / `superseded_ids`.
///
/// Failure safety: the keeper is rewritten with the full merged metadata and
/// `superseded_ids` **before** any duplicate file is deleted, so the audit
/// trail is durable even if a later delete fails. Per-duplicate deletes are
/// then best-effort — a failure on one leaves an orphaned-but-superseded file
/// (re-absorbed on the next run) rather than a lost record.
fn merge_exact_duplicates(
    handoff: &std::path::Path,
    now: &str,
    agent_id: Option<&str>,
) -> Result<usize> {
    use std::collections::BTreeMap;

    let memories = read_all_memories(handoff)?;
    // Group by content_hash, preserving discovery order within each group.
    let mut groups: BTreeMap<String, Vec<MemoryEntry>> = BTreeMap::new();
    for m in memories {
        groups.entry(m.content_hash.clone()).or_default().push(m);
    }

    let mut absorbed_total = 0usize;
    for (_hash, mut group) in groups {
        if group.len() < 2 {
            continue;
        }
        // Keep the oldest as the canonical survivor. Parse created_at to an
        // instant so differing RFC3339 offsets order by true time, not by string
        // (ties — including unparseable stamps — broken by id for determinism).
        group.sort_by(|a, b| {
            parse_instant(&a.created_at)
                .cmp(&parse_instant(&b.created_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut keeper = group.remove(0);

        // Fold every absorbed memory's signal into the keeper (union of tags /
        // keywords / scope_paths / superseded_ids).
        for dup in &group {
            if !keeper.superseded_ids.contains(&dup.id) {
                keeper.superseded_ids.push(dup.id.clone());
            }
            for sid in &dup.superseded_ids {
                if sid != &keeper.id && !keeper.superseded_ids.contains(sid) {
                    keeper.superseded_ids.push(sid.clone());
                }
            }
            for t in &dup.tags {
                if !keeper.tags.contains(t) {
                    keeper.tags.push(t.clone());
                }
            }
            for kw in &dup.keywords {
                if !keeper.keywords.contains(kw) {
                    keeper.keywords.push(kw.clone());
                }
            }
            for s in &dup.scope_paths {
                if !keeper.scope_paths.contains(s) {
                    keeper.scope_paths.push(s.clone());
                }
            }
        }
        keeper.updated_at = now.to_string();

        // (1) Persist the merged keeper FIRST — this is the durable audit record.
        write_memory(handoff, &keeper)?;

        // (2) Best-effort delete the absorbed files. A failure here is non-fatal:
        // the keeper already records the absorption, so a surviving dup is simply
        // re-absorbed next run.
        let mut deleted_ids: Vec<&str> = Vec::new();
        for dup in &group {
            if matches!(delete_memory(handoff, &dup.id), Ok(true)) {
                absorbed_total += 1;
                deleted_ids.push(&dup.id);
            }
        }

        // (3) Audit line. Best-effort like every other event: the merge has
        // already been committed to disk, so losing the log line must not fail
        // (or undo) it.
        let _ = append_event(
            handoff,
            EventRecord {
                ts: now.to_string(),
                event: EVENT_MEMORY_MERGED.to_string(),
                task_id: None,
                agent_id: agent_id.map(String::from),
                session_id: None,
                detail: Some(format!(
                    "keeper={}; absorbed={}",
                    keeper.id,
                    deleted_ids.join(",")
                )),
            },
        );
    }
    Ok(absorbed_total)
}

/// Parse an RFC3339 timestamp to a UTC instant for ordering. Unparseable stamps
/// sort as the epoch (treated as "oldest") so they don't crash ordering; the id
/// tie-break keeps the result deterministic.
fn parse_instant(s: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&chrono::Utc))
        .unwrap_or_else(|_| chrono::DateTime::<chrono::Utc>::MIN_UTC)
}

/// Group memories into near-duplicate clusters via a hybrid lexical+semantic
/// score (see [`HYBRID_DUP_ALPHA`]) ≥ threshold using union-find, and emit
/// each multi-member cluster as a recommendation. Exact duplicates have
/// already been merged by the time this runs, so a cluster here is
/// genuinely "similar but not identical" — the AI decides whether to merge.
fn similar_clusters(memories: &[MemoryEntry], dup_threshold: f64) -> Vec<Value> {
    let n = memories.len();
    if n < 2 {
        return Vec::new();
    }

    // Precompute each memory's token set once (O(n) tokenizations, not O(n²)).
    let token_sets: Vec<_> = memories
        .iter()
        .map(|m| lexsim::token_set(&m.index_text()))
        .collect();

    // Precompute each memory's embedding once (O(n) inferences, not O(n²)).
    // `semantic_model().embed()` returns L2-normalized vectors, so a plain
    // dot product below is already the cosine similarity. A failed embedding
    // (should not happen for well-formed text, but the model call is
    // fallible) falls back to the zero vector, not `unwrap_or_default()` —
    // `Vec::default()` would be empty and mismatch `dim`, breaking the
    // zip-based dot product against every other memory's embedding.
    let model = semantic_model();
    let dim = model.dimension();
    let embeddings: Vec<Vec<f32>> = memories
        .iter()
        .map(|m| {
            model
                .embed(&m.index_text())
                .unwrap_or_else(|_| vec![0.0; dim])
        })
        .collect();
    let alpha = HYBRID_DUP_ALPHA as f64;

    let mut uf = UnionFind::new(n);
    let mut pair_scores: std::collections::HashMap<(usize, usize), f64> =
        std::collections::HashMap::new();
    for i in 0..n {
        for j in (i + 1)..n {
            let lex = lexsim::jaccard_sets(&token_sets[i], &token_sets[j]);
            let cos: f32 = embeddings[i]
                .iter()
                .zip(embeddings[j].iter())
                .map(|(a, b)| a * b)
                .sum();
            let sem = ((cos as f64) + 1.0) / 2.0;
            let score = alpha * lex + (1.0 - alpha) * sem;
            if score >= dup_threshold {
                uf.union(i, j);
                pair_scores.insert((i, j), score);
            }
        }
    }

    // Bucket indices by their union-find root.
    let mut clusters: std::collections::BTreeMap<usize, Vec<usize>> =
        std::collections::BTreeMap::new();
    for i in 0..n {
        clusters.entry(uf.find(i)).or_default().push(i);
    }

    let mut out: Vec<Value> = Vec::new();
    for (_root, members) in clusters {
        if members.len() < 2 {
            continue;
        }
        // Representative pair score = the max similarity within the cluster, so
        // the AI sees how tight it is.
        let mut max_score = 0.0_f64;
        for a in 0..members.len() {
            for b in (a + 1)..members.len() {
                let (lo, hi) = (members[a].min(members[b]), members[a].max(members[b]));
                if let Some(s) = pair_scores.get(&(lo, hi)) {
                    if *s > max_score {
                        max_score = *s;
                    }
                }
            }
        }
        let entries: Vec<Value> = members
            .iter()
            .map(|&i| {
                let m = &memories[i];
                json!({ "id": m.id, "text": m.text, "kind": m.kind })
            })
            .collect();
        out.push(json!({
            "max_score": round2(max_score),
            "memories": entries,
        }));
    }
    // Tightest clusters first.
    out.sort_by(|a, b| {
        b["max_score"]
            .as_f64()
            .partial_cmp(&a["max_score"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// List memories whose `updated_at` is older than `stale_days` as **review
/// candidates**. Age is the only signal (usage is not tracked), so an old memory
/// is not evidence that it is obsolete: this is a display aid for a human or AI
/// that is already reviewing the store, and it never proposes deletion.
fn stale_memories(
    memories: &[MemoryEntry],
    stale_days: i64,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<Value> {
    let cutoff = now - chrono::Duration::days(stale_days);
    let mut out: Vec<(chrono::DateTime<chrono::Utc>, Value)> = Vec::new();
    for m in memories {
        let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(&m.updated_at) else {
            continue; // unparseable timestamp → can't judge age, skip
        };
        let parsed = parsed.with_timezone(&chrono::Utc);
        if parsed < cutoff {
            out.push((
                parsed,
                json!({
                    "id": m.id,
                    "text": m.text,
                    "kind": m.kind,
                    "created_at": m.created_at,
                    "updated_at": m.updated_at,
                }),
            ));
        }
    }
    // Oldest (most stale) first.
    out.sort_by_key(|(stamp, _)| *stamp);
    out.into_iter().map(|(_, v)| v).collect()
}

/// Minimal union-find (disjoint set) with path compression and union by size,
/// used to cluster near-duplicate memories.
struct UnionFind {
    parent: Vec<usize>,
    size: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        UnionFind {
            parent: (0..n).collect(),
            size: vec![1; n],
        }
    }

    fn find(&mut self, x: usize) -> usize {
        let mut root = x;
        while self.parent[root] != root {
            root = self.parent[root];
        }
        // Path compression.
        let mut cur = x;
        while self.parent[cur] != root {
            let next = self.parent[cur];
            self.parent[cur] = root;
            cur = next;
        }
        root
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        // Union by size: attach the smaller tree under the larger.
        let (big, small) = if self.size[ra] >= self.size[rb] {
            (ra, rb)
        } else {
            (rb, ra)
        };
        self.parent[small] = big;
        self.size[big] += self.size[small];
    }
}

/// Last path component of `p` (handles both `/` and `\` separators).
fn basename(p: &str) -> String {
    p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()
}

/// Read a `&[String]` from a JSON string-array argument (missing → empty).
fn string_array(arguments: &Value, key: &str) -> Vec<String> {
    arguments
        .get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn to_json(v: &Value) -> String {
    // Pretty so a human reading the raw tool result can follow it; both hook and
    // wrapper paths parse it the same way.
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The spec-default Jaccard threshold, used to drive the pure clustering
    /// helper in unit tests (the configurable value lives in `SettingsConfig`).
    const DEFAULT_DUP_THRESHOLD: f64 = 0.72;

    #[test]
    fn basename_handles_separators() {
        assert_eq!(basename("src/storage/mod.rs"), "mod.rs");
        assert_eq!(basename("a\\b\\c.rs"), "c.rs");
        assert_eq!(basename("plain.rs"), "plain.rs");
    }

    #[test]
    fn string_array_parsing() {
        let v = json!({ "tags": ["a", "b", 3, "c"] });
        assert_eq!(string_array(&v, "tags"), vec!["a", "b", "c"]);
        assert!(string_array(&v, "missing").is_empty());
    }

    #[test]
    fn round2_works() {
        assert_eq!(round2(1.23456), 1.23);
    }

    /// Build a memory created at `created`; `updated` (when given) overrides
    /// `updated_at`, which is what the stale review list is keyed on.
    fn mem(id: &str, text: &str, created: &str, updated: Option<&str>) -> MemoryEntry {
        let mut m = MemoryEntry::new(
            id.to_string(),
            text.to_string(),
            "lesson".to_string(),
            vec![],
            vec![],
            vec![],
            created.to_string(),
        );
        if let Some(updated) = updated {
            m.updated_at = updated.to_string();
        }
        m
    }

    #[test]
    fn union_find_groups_transitively() {
        let mut uf = UnionFind::new(5);
        uf.union(0, 1);
        uf.union(1, 2);
        // {0,1,2} share a root; 3 and 4 are singletons.
        assert_eq!(uf.find(0), uf.find(2));
        assert_ne!(uf.find(0), uf.find(3));
        assert_ne!(uf.find(3), uf.find(4));
    }

    #[test]
    fn similar_clusters_groups_near_duplicates() {
        let now = now_rfc3339();
        let a = mem(
            "m-a",
            "always use atomic_write for handoff files",
            &now,
            None,
        );
        let b = mem(
            "m-b",
            "always use atomic_write for handoff files when saving",
            &now,
            None,
        );
        let c = mem(
            "m-c",
            "the gantt chart export is totally unrelated",
            &now,
            None,
        );
        let clusters = similar_clusters(&[a, b, c], DEFAULT_DUP_THRESHOLD);
        assert_eq!(clusters.len(), 1, "only a+b cluster; c stands alone");
        let members = clusters[0]["memories"].as_array().unwrap();
        assert_eq!(members.len(), 2);
        assert!(clusters[0]["max_score"].as_f64().unwrap() >= DEFAULT_DUP_THRESHOLD);
    }

    #[test]
    fn similar_clusters_empty_when_all_distinct() {
        let now = now_rfc3339();
        let a = mem("m-a", "use atomic_write everywhere", &now, None);
        let b = mem("m-b", "render the gantt chart schedule", &now, None);
        assert!(similar_clusters(&[a, b], DEFAULT_DUP_THRESHOLD).is_empty());
    }

    /// `similar_clusters` must blend in a semantic bonus (not pure Jaccard):
    /// a semantically-related paraphrase with low lexical overlap should
    /// cluster once the blended score crosses the threshold, while a
    /// genuinely unrelated memory (low lexical AND low semantic) stays out.
    /// Pure `jaccard_sets` alone would score the paraphrase pair well below
    /// the 0.6 threshold used here — only the semantic bonus pushes it over.
    #[test]
    fn similar_clusters_uses_semantic_bonus_for_low_overlap_paraphrase() {
        let now = now_rfc3339();
        let a = mem("m-a", "never embed secrets in commit messages", &now, None);
        let b = mem(
            "m-b",
            "commit messages should never contain secrets",
            &now,
            None,
        );
        let c = mem(
            "m-c",
            "the gantt chart export is totally unrelated to storage",
            &now,
            None,
        );
        let clusters = similar_clusters(&[a, b, c], 0.6);
        assert_eq!(
            clusters.len(),
            1,
            "a+b should cluster via semantic bonus; c stays out"
        );
        let members = clusters[0]["memories"].as_array().unwrap();
        assert_eq!(members.len(), 2);
        let ids: Vec<&str> = members.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert!(ids.contains(&"m-a") && ids.contains(&"m-b"));
    }

    /// Cross-lingual synonym pair: `similar_clusters` must cluster an
    /// English memory with its Japanese paraphrase once the semantic bonus
    /// is blended in, even though the pair shares essentially no lexical
    /// tokens (English/Japanese share no surface form apart from the
    /// loanword "SSH"). A threshold placed strictly between the pair's
    /// hybrid score (~0.45 at `HYBRID_DUP_ALPHA`) and an unrelated memory's
    /// hybrid score against either one (~0.40-0.41) proves the clustering is
    /// driven by cross-lingual semantic similarity, not incidental lexical
    /// overlap.
    #[test]
    fn similar_clusters_detects_cross_lingual_synonym_pair() {
        let now = now_rfc3339();
        let a = mem("m-a", "always use SSH for git authentication", &now, None);
        let b = mem("m-b", "git認証にはSSHを使う", &now, None);
        let c = mem(
            "m-c",
            "the gantt chart export is totally unrelated to storage",
            &now,
            None,
        );
        let clusters = similar_clusters(&[a, b, c], 0.43);
        assert_eq!(
            clusters.len(),
            1,
            "the English/Japanese synonym pair should cluster; the unrelated memory stays out"
        );
        let members = clusters[0]["memories"].as_array().unwrap();
        assert_eq!(members.len(), 2);
        let ids: Vec<&str> = members.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert!(ids.contains(&"m-a") && ids.contains(&"m-b"));
        assert!(clusters[0]["max_score"].as_f64().unwrap() >= 0.43);
    }

    #[test]
    fn stale_is_keyed_on_updated_at() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-06-27T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        // Created and last updated 100 days ago → review candidate.
        let old = mem("m-old", "ancient rule", "2026-03-19T00:00:00Z", None);
        // Created long ago but edited yesterday → NOT a candidate.
        let edited = mem(
            "m-fresh",
            "recently edited rule",
            "2026-01-01T00:00:00Z",
            Some("2026-06-26T00:00:00Z"),
        );
        let stale = stale_memories(&[old, edited], 60, now);
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0]["id"], "m-old");
        assert_eq!(stale[0]["updated_at"], "2026-03-19T00:00:00Z");
        assert!(stale[0].get("hit_count").is_none());
        assert!(stale[0].get("last_referenced_at").is_none());
    }

    #[test]
    fn stale_skips_unparseable_timestamp() {
        let now = chrono::Utc::now();
        let bad = mem("m-bad", "x", "not-a-date", None);
        assert!(stale_memories(&[bad], 0, now).is_empty());
    }
}
