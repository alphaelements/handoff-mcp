use std::collections::BTreeSet;
#[cfg(unix)]
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard};
use std::time::Instant;

use serde_json::{json, Value};

use super::handlers::{
    handle_tool_call, handoff_dir_for_tool, resolve_project_dir, HandlerContext,
};
use super::tools::{all_resource_definitions, all_tool_definitions};
use super::types::{
    InitializeResult, JsonRpcResponse, ResourcesCapability, ServerCapabilities, ServerInfo,
    ToolsCapability, ToolsListResult, INTERNAL_ERROR, METHOD_NOT_FOUND, PROTOCOL_VERSION,
};
use crate::setup::doctor::locate_handoff_dir;

/// Process-wide agent identity. The server sets it once in `main.rs` before
/// the first request (SPEC-V0473-006), so every tool call — even a
/// `save_context` that precedes any `handoff_load_context` — sees it. It is
/// `None` only for callers that skip the server startup (the CLI, and
/// in-process tests until they call `handoff_load_context`).
///
/// A single global is deliberate: one running MCP server process serves
/// exactly one agent identity for its whole lifetime, and every subsequent
/// tool call needs that identity threaded into its [`HandlerContext`]
/// without the caller having to resend it on every request.
static AGENT_ID: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

/// Record `id` as this process's agent identity for all future
/// [`HandlerContext`]s built by [`build_handler_context`].
pub fn set_agent_id(id: String) {
    *AGENT_ID.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
}

/// Make `candidate` this process's agent identity unless one is already set,
/// and return the identity in force. Used by callers that had no identity
/// when their request started (in-process use without the server's startup):
/// when several such callers race, they all end up with the same identity
/// instead of each overwriting the last.
pub fn claim_agent_id(candidate: String) -> String {
    AGENT_ID
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert(candidate)
        .clone()
}

/// This process's agent identity (fixed at server startup, or registered by
/// a prior `handoff_load_context` call in-process), if any.
pub fn get_agent_id() -> Option<String> {
    AGENT_ID.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Set once by the CLI entry point: this process is a one-shot CLI call, not
/// a long-lived MCP server, so it has no agent identity to register.
static CLI_PROCESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Mark this process as a CLI invocation (see [`is_cli_process`]).
pub fn mark_cli_process() {
    CLI_PROCESS.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether this process was started as a CLI call (`handoff-mcp <command> ...`)
/// rather than as the MCP server.
pub fn is_cli_process() -> bool {
    CLI_PROCESS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Test-only: force this process's shared agent identity back to `None`.
///
/// Integration test binaries (`tests/*.rs`) run every `#[test]` fn as a
/// thread inside one shared process, so [`AGENT_ID`] — once *any* test in
/// that binary calls [`set_agent_id`] (directly, or indirectly through
/// `handoff_load_context`) — stays set for the rest of that process's
/// lifetime, including for tests that run afterward and never call
/// `handoff_load_context` themselves. Those later tests rely on the
/// pre-registration fallback (`agent_id: None` -> `UNKNOWN_IDENTITY`), which
/// the test runner's nondeterministic thread scheduling then only
/// *sometimes* provides — an intermittent failure that has nothing to do
/// with the behavior under test (t372).
///
/// A test relying on that fallback must call this while holding its file's
/// `AGENT_ID_GLOBAL` serialization lock (see the doc comment on that static
/// in `tests/integration/tool_dashboard.rs` / `tests/integration/tool_claim_release.rs`), so the
/// reset is both immune to whatever earlier tests left behind and race-free
/// against any test running concurrently that sets its own identity.
///
/// Has no effect on a real server process: `main.rs` never calls this, and a
/// live MCP server always serves exactly one agent identity for its whole
/// lifetime by design (see [`AGENT_ID`]'s doc comment).
pub fn reset_agent_id_for_test() {
    *AGENT_ID.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// P-M7 (wiki/240-performance-design.md §3 C9, §4): the keys (see
/// [`write_lock_key`]) of the handoff directories being written now. There is
/// one write lock per project, taken by [`acquire_write_lock`].
///
/// `main.rs` runs each JSON-RPC request on its own worker thread and only
/// *waits* up to the request timeout for a reply: the worker keeps running to
/// completion after the client-visible timeout has fired. Without the lock, the
/// next write to the same project could interleave its read-modify-write with
/// the one still running and silently lose one side. Holding it around the
/// whole [`handle_tool_call`] means the next write does not even start before
/// the previous one has finished. A writer in another process is not seen here;
/// that is [`crate::storage::docs::DocSetConflict`]'s and the file locks' job.
///
/// Read-only tools ([`is_write_tool`] returns `false`) never take the lock, and
/// writes to different projects never wait for each other.
static HELD_WRITE_LOCKS: Mutex<BTreeSet<WriteLockKey>> = Mutex::new(BTreeSet::new());
/// Signalled whenever a key leaves [`HELD_WRITE_LOCKS`].
static WRITE_LOCK_RELEASED: Condvar = Condvar::new();

/// Write tools that lock each project they write to by themselves instead of
/// the caller's one: `handoff_dashboard` reclaims expired leases in every
/// project it scans. Taking the caller's lock around that as well would let two
/// dashboards deadlock, each waiting for the other's project.
const SELF_LOCKING_TOOLS: &[&str] = &["handoff_dashboard"];

/// Tool names that never mutate `.handoff/` state (verified by reading each
/// handler body — the file it lives in, and the exact line range of the
/// `handle_*` function `mod.rs` dispatches to for that tool name, per
/// `src/mcp/handlers/mod.rs`'s `handle_tool_call`). Every tool name **not**
/// in this list is treated as a write by [`is_write_tool`] — a fail-safe
/// default (wiki/240 §4 P-M7), since a newly added tool that forgets to
/// register itself here ends up over-protected (serialized behind the write
/// lock) rather than under-protected (racing document/task RMW).
///
/// A few "read"-shaped tools have a narrow, non-authoritative *cache* side
/// effect (`_requirements_summary.json` for `handoff_doc_req_status`, the
/// injected-docs dedup set for `handoff_doc_query`) and are still listed
/// here deliberately: they are the read-only-tool-with-a-derived-file-write
/// case wiki/240 §3 C4 itself names, the written file is a recomputable
/// cache rather than a document/task source of truth, and both are
/// hook-driven/high-frequency enough that serializing them behind every
/// other write would defeat P-M7's "don't make reads wait" goal. Tools that
/// mutate real document/task content even conditionally (`handoff_doc_scan`
/// with `apply=true`-style options, `handoff_doc_analyze`'s split mode,
/// `handoff_load_context`'s agent-record registration) are deliberately
/// **not** listed, even though their most common call shape is read-like.
///
/// N3 (t360.43 M1 review) re-examined this list for *every* write a listed
/// tool can reach, not just the two called out above.
///
/// `handoff_doc_req_status` (re-examined, decision unchanged): the
/// `_requirements_summary.json` refresh above is the *only* write it can
/// ever reach — covered by the paragraph above, kept read-classified.
///
/// `handoff_doc_get` and, transitively, every other listed tool that reads a
/// document (`handoff_doc_list`, `handoff_doc_reassemble`, `handoff_doc_tree`,
/// `handoff_doc_graph`, `handoff_doc_trace`, `handoff_doc_verify_status`,
/// `handoff_doc_query`, `handoff_doc_req_list`, `handoff_doc_req_impact`):
/// `crate::storage::docs::read_doc`/`read_all_docs` transparently migrate an
/// old-format `_doc.<slug>.json` + `_doc.<slug>.md` sidecar pair to the
/// current single-file frontmatter format on first read
/// (`migrate_legacy_doc`, t123.3) — a genuine, unconditional filesystem write
/// triggered from a "read" call whenever it happens to be the first one to
/// touch a not-yet-migrated document.
///
/// Decision: kept read-classified, not moved behind the write lock.
/// Reasoning: first, every project created since t123.3 shipped never has a
/// `.json` sidecar at all, so this write path is already unreachable for the
/// overwhelmingly common case — reclassifying the entire doc-reading surface
/// (the busiest read paths in this server) behind the write lock to protect
/// a legacy-format compatibility shim would trade a real, constant
/// performance cost (every read now waits behind every write, defeating
/// P-M7 for its primary use case) against a one-time, self-healing migration
/// that only exists for pre-t123.3 projects. Second, the migration write
/// itself goes through `write_doc_with_body` (`crate::storage::atomic_write`,
/// rename-based), so it can never leave a torn/partial file behind, and it
/// is idempotent per-document — once migrated, the `.json` sidecar is gone
/// and no later read of that document can trigger it again.
///
/// The residual risk this does *not* close — two literally-concurrent reads
/// of the exact same not-yet-migrated document racing `migrate_legacy_doc`'s
/// own read of the `.json` sidecar against the first reader's deletion of it
/// — is real but narrow enough (legacy-format project *and* a same-instant
/// double-read of the same unmigrated slug) that this task treats it as an
/// accepted, documented gap rather than a blocker; see this task's dev
/// report's "Discovered issues" for the narrowly-scoped follow-up this
/// implies for `migrate_legacy_doc` itself (treat "the `.json` sidecar
/// disappeared between my check and my read" as "already migrated, re-read
/// the `.md`" rather than propagating the resulting I/O error).
const READ_ONLY_TOOLS: &[&str] = &[
    "handoff_get_task",
    "handoff_list_tasks",
    "handoff_get_config",
    // Reads files and judges the results it is given; writes nothing.
    "handoff_doctor",
    // SPEC-ONB-011: reads the project's state and recommends one operation;
    // writes nothing.
    "handoff_next_step",
    "handoff_get_metrics",
    // REQ-RPT-004: pure read over `.handoff/metrics_snapshots/`, `events.jsonl`
    // and the task tree; writes nothing.
    "handoff_get_metrics_snapshot",
    "handoff_list_sessions",
    "handoff_list_assignees",
    "handoff_get_session",
    "handoff_get_capacity",
    "handoff_list_milestones",
    "handoff_memory_query",
    "handoff_timer_get_time",
    "handoff_brainstorm_status",
    "handoff_doc_get",
    "handoff_doc_list",
    "handoff_doc_reassemble",
    "handoff_doc_tree",
    "handoff_doc_graph",
    "handoff_doc_trace",
    "handoff_doc_verify_status",
    "handoff_doc_query",
    "handoff_doc_req_list",
    "handoff_doc_req_status",
    "handoff_doc_req_impact",
    // REQ-PDF-006: reads documents and writes only the recomputable
    // `.handoff/exports/` PDF/`.typ` (plus a transient `.mermaid-cache/`).
    // Read-classified on purpose: a compile can run for minutes (Mermaid +
    // Typst), and holding the project's write lock that long would stall every
    // other write to it. The same derived-file exception as
    // `handoff_doc_req_status`; two exports of the same slug at once just
    // rewrite the same output.
    "handoff_doc_export",
    "handoff_list_agents",
    // RB-005: parses `.handoff/review_board.md` and writes nothing.
    "handoff_review_list",
    // RB-003: slices one section out of `.handoff/review_board.md`; writes
    // nothing. (`handoff_review_update` is write-classified by default.)
    "handoff_review_read",
    "handoff_overview",
    "handoff_events",
    "handoff_list_referrals",
    "handoff_get_referral",
    // t360.13: pure read over `.handoff/runs/`, no derived-file or other
    // write of any kind (unlike `handoff_trace_report`/`handoff_trace_slice`,
    // which are write-classified for their layer-doc-resync/self-repair side
    // effect and, for `handoff_trace_report`, its `_trace_report.json`
    // write).
    "handoff_trace_history",
    // M2-06 (wiki/260-vmodel-m2-design.md §4.2/E6): pure "what would happen
    // if..." analysis over an already-loaded `TraceInput`. Unlike
    // `handoff_trace_suspect` (not listed here because its `clear`/
    // `baseline(apply)` actions genuinely write), every `handoff_trace_impact`
    // path is read-only, so — rework round 2 fix — it uses
    // `trace::load_trace_input_read_only`, not plain `load_trace_input`: the
    // latter's `runs::sync` call can itself write `runs/_latest.json` (and
    // `.handoff/.gitignore`) on the cache's first materialization, which
    // would be a real write running outside the write lock if this tool used
    // it. `load_trace_input_read_only` does a plain, non-reconciling read of
    // `runs/_latest.json` instead (see its doc comment in
    // `src/mcp/handlers/trace.rs`), so this tool never calls
    // `resync_direct_edited_layer_docs`, `runs::sync`, or writes any derived
    // file at all.
    "handoff_trace_impact",
    // M2-17 (wiki/260-vmodel-m2-design.md §4.10/E6): existing-item similarity
    // + a new-item template proposal, over already-persisted document/task
    // metadata only — no `runs::sync`, no layer re-sync, and (unlike
    // `handoff_trace_scaffold`) no write path at all, so it needs no
    // `mode`/`dry_run` split the way that tool does. Creation is deliberately
    // out of scope (§4.10: "作成は利用者の確認後に…で行う").
    "handoff_trace_propose",
    // M2-08 (wiki/260-vmodel-m2-design.md §4.3/E6): read-only lint over the
    // whole trace graph. Uses the same fully-read-only load
    // (`trace_readonly::load_trace_input_fully_read_only`) `handoff_trace_suspect`'s
    // `list`/`baseline(dry_run)` and `handoff_trace_impact` already use —
    // in-memory-only layer-doc resync, `runs::load_latest_readonly` (never
    // `runs::sync`), `task_ids` resolved from the task side without
    // self-repair. No write path in `lint`/`quality_prompt` (unlike
    // `handoff_trace_suspect`, which has write-classified sibling actions).
    // The one exception is `action="nfr_check"`, which merges its result into
    // `_trace_report.json`; it takes `acquire_write_lock` itself for that
    // read-modify-write instead of serializing every lint call behind it.
    "handoff_trace_lint",
    // M2-09 (wiki/260-vmodel-m2-design.md §4.4/E6): flat tree/edges export of
    // the whole trace graph (CSV/Markdown) over the same fully-read-only
    // load (`trace_readonly::load_trace_input_fully_read_only`)
    // `handoff_trace_lint` uses — in-memory-only layer-doc resync,
    // `runs::load_latest_readonly`, no `task_ids` self-repair. Its one
    // allowed side effect, writing `output_file` when given, is a plain
    // `std::fs::write` to a path under `ctx.project_dir` (never
    // `.handoff/`), so it needs no write lock against the
    // writes this list exists to protect against (`.handoff/`'s own files).
    "handoff_trace_matrix",
    // M2-10 (wiki/260-vmodel-m2-design.md §4.5/E6): ranks next actions over
    // the same fully-read-only load (`trace_readonly::
    // load_trace_input_fully_read_only`) `handoff_trace_lint`/
    // `handoff_trace_matrix` use — in-memory-only layer-doc resync,
    // `runs::load_latest_readonly`, no `task_ids` self-repair. No write path
    // at all (unlike `handoff_trace_matrix`'s `output_file`).
    "handoff_trace_next",
    // Requirement tree (wiki/300-requirement-tree-design.md, SPEC-TREE-008):
    // nested view over the same fully-read-only load (`load_trace_input_read_only`
    // -> `trace_readonly::load_trace_input_fully_read_only`) `handoff_trace_next`
    // uses. No write path of any kind.
    "handoff_trace_tree",
];

/// Whether this call is a read although its tool also has writing actions, so
/// it must not wait behind them: `handoff_roadmap` with `next` or `status`
/// (SPEC-RMAP-008, SPEC-RMAP-009).
fn is_read_action(name: &str, arguments: &Value) -> bool {
    let action = arguments.get("action").and_then(Value::as_str);
    name == "handoff_roadmap" && matches!(action, Some("next" | "status"))
}

/// `true` for any tool name not in [`READ_ONLY_TOOLS`] — see that constant's
/// doc comment for the fail-safe-default rationale.
pub(crate) fn is_write_tool(name: &str) -> bool {
    !READ_ONLY_TOOLS.contains(&name)
}

/// The write lock a tool call holds while it runs: the one of the project it
/// writes, or `None` for a read and for [`SELF_LOCKING_TOOLS`].
fn write_lock_guard(name: &str, project_dir: &Path, handoff_dir: &Path) -> Option<WriteLock> {
    if !is_write_tool(name) || SELF_LOCKING_TOOLS.contains(&name) {
        return None;
    }
    // `handoff_release_check` finds `.handoff/` itself, so for a worktree with
    // no link yet the directory it was given is not the one it writes.
    let found = (!handoff_dir.is_dir())
        .then(|| locate_handoff_dir(project_dir))
        .flatten();
    Some(acquire_write_lock(found.as_deref().unwrap_or(handoff_dir)))
}

/// What the write lock of a project is known by.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum WriteLockKey {
    /// The directory that holds the handoff directory, as the filesystem
    /// identifies it, and the name of the handoff directory in it.
    #[cfg(unix)]
    Entry {
        device: u64,
        inode: u64,
        name: OsString,
    },
    Path(PathBuf),
}

/// One key for all the ways to reach one handoff directory: symlinks and linked
/// worktrees are resolved, and on Unix the directory above is told by its
/// device and inode, because a case-insensitive filesystem keeps the caller's
/// spelling in the real path. That directory exists before `handoff_init`, so
/// the key does not change when the handoff directory is created.
fn write_lock_key(handoff_dir: &Path) -> WriteLockKey {
    let real = real_path(handoff_dir);
    #[cfg(unix)]
    if let (Some(parent), Some(name)) = (real.parent(), real.file_name()) {
        if let Ok(metadata) = std::fs::metadata(parent) {
            use std::os::unix::fs::MetadataExt;
            return WriteLockKey::Entry {
                device: metadata.dev(),
                inode: metadata.ino(),
                name: name.to_os_string(),
            };
        }
    }
    // Still one key for each real path, only not for each spelling of it.
    WriteLockKey::Path(real)
}

/// The real path of `path`. What does not exist yet is appended to the real
/// path of its nearest existing ancestor.
fn real_path(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(real) = crate::storage::paths::canonicalize(ancestor) {
            return match path.strip_prefix(ancestor) {
                Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
                _ => real,
            };
        }
    }
    path.to_path_buf()
}

fn held_write_locks() -> MutexGuard<'static, BTreeSet<WriteLockKey>> {
    HELD_WRITE_LOCKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Releases the write lock of one project when dropped, also while unwinding
/// from a panicking handler.
pub(crate) struct WriteLock {
    key: WriteLockKey,
}

impl Drop for WriteLock {
    fn drop(&mut self) {
        held_write_locks().remove(&self.key);
        // All of them: the waiters may be waiting for different projects.
        WRITE_LOCK_RELEASED.notify_all();
    }
}

/// Waits until no one in this process holds the write lock of `handoff_dir` and
/// takes it. For code that writes a project outside [`write_lock_guard`]'s
/// reach: a read-classified tool with one writing action
/// (`handoff_trace_lint(action="nfr_check")`) and [`SELF_LOCKING_TOOLS`]. The
/// lock is not reentrant: never call this for a project whose lock the thread
/// already holds, and hold at most one at a time.
pub(crate) fn acquire_write_lock(handoff_dir: &Path) -> WriteLock {
    let key = write_lock_key(handoff_dir);
    let mut held = held_write_locks();
    while held.contains(&key) {
        #[cfg(test)]
        write_lock_probe::blocked();
        held = WRITE_LOCK_RELEASED
            .wait(held)
            .unwrap_or_else(|e| e.into_inner());
    }
    held.insert(key.clone());
    WriteLock { key }
}

/// [`acquire_write_lock`] that adds the wait for the writer to `deadline`, so
/// that it does not use up the time meant for waits that come after it.
pub(crate) fn acquire_write_lock_extending(
    handoff_dir: &Path,
    deadline: &mut Instant,
) -> WriteLock {
    let waiting = Instant::now();
    let lock = acquire_write_lock(handoff_dir);
    *deadline += waiting.elapsed();
    lock
}

/// Lets a test learn that its thread started to wait for a write lock. The
/// call is made before the set of held keys is let go, so a release that
/// follows it cannot be missed by the waiter.
#[cfg(test)]
pub(crate) mod write_lock_probe {
    use std::cell::RefCell;

    type Probe = Box<dyn Fn()>;

    thread_local! {
        static ON_BLOCKED: RefCell<Option<Probe>> = const { RefCell::new(None) };
    }

    pub(crate) fn on_blocked(probe: impl Fn() + 'static) {
        ON_BLOCKED.with(|cell| *cell.borrow_mut() = Some(Box::new(probe)));
    }

    pub(super) fn blocked() {
        ON_BLOCKED.with(|cell| {
            if let Some(probe) = cell.borrow().as_ref() {
                probe();
            }
        });
    }
}

pub fn handle_request(method: &str, params: Option<&Value>) -> JsonRpcResponse {
    match method {
        "initialize" => handle_initialize(),
        "notifications/initialized" => JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
        },
        "tools/list" => handle_tools_list(),
        "tools/call" => handle_tools_call(params),
        "resources/list" => handle_resources_list(),
        "resources/read" => handle_resources_read(params),
        _ => JsonRpcResponse::error(
            None,
            METHOD_NOT_FOUND,
            format!("Method not found: {method}"),
        ),
    }
}

/// What the server tells a client at `initialize` (SPEC-RMAP-019). It is all a
/// model knows about handoff before it loads a tool or a skill, so it says
/// which tool files what. A client may cut it at 2048 characters.
const INSTRUCTIONS: &str = r###"Handoff keeps a project's tasks, roadmap, review board, documents and session notes in .handoff/. Call handoff_load_context at session start and handoff_save_context at session end.

## Pick the tool
- The user must decide, check or do something: handoff_review_add with item_type decision, confirmation, information or action. A question is a board item, not a task.
- A plan or roadmap: store it, do not only answer with a table. handoff_doc_save(slug, title, doc_type="plan", layer="requirement", body with one "## PL-001 <step>" section and a "- order: 1" line per step); handoff_update_task(task={id, plan_items: ["PL-001"]}) for each task; then handoff_roadmap(action="next").
- What to work on next: handoff_roadmap(action="next").
- Work or a bug you found: handoff_update_task.

## Session
1. handoff_load_context. "not initialized": handoff_init. session_guidance present: handoff_save_context(session_status="active") before work.
2. Start with next_actions; do not redo work that was already verified.
3. Set a task in_progress when you start and tick done_criteria with handoff_check_criterion as you verify them. Set it to review when finished work waits for the user; its board item is added for you.
4. Record decisions and notes with handoff_update_session as you go.
5. At the end, handoff_save_context: summary, decisions with reasons, blockers, handoff_notes (one "suggestion"), context_pointers.

Working in another directory or worktree: pass project_dir. Do not edit files in .handoff/ yourself. Only the user does: they answer board items in .handoff/review_board.md."###;

fn handle_initialize() -> JsonRpcResponse {
    let result = InitializeResult {
        protocol_version: PROTOCOL_VERSION.to_string(),
        capabilities: ServerCapabilities {
            tools: Some(ToolsCapability {
                list_changed: false,
            }),
            resources: Some(ResourcesCapability {}),
        },
        server_info: ServerInfo {
            name: "handoff-mcp".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        },
        instructions: Some(INSTRUCTIONS.to_string()),
    };
    match serde_json::to_value(result) {
        Ok(value) => JsonRpcResponse::success(None, value),
        Err(e) => JsonRpcResponse::error(None, INTERNAL_ERROR, format!("Serialization error: {e}")),
    }
}

fn handle_tools_list() -> JsonRpcResponse {
    let result = ToolsListResult {
        tools: all_tool_definitions(),
    };
    match serde_json::to_value(result) {
        Ok(value) => JsonRpcResponse::success(None, value),
        Err(e) => JsonRpcResponse::error(None, INTERNAL_ERROR, format!("Serialization error: {e}")),
    }
}

fn handle_tools_call(params: Option<&Value>) -> JsonRpcResponse {
    let params = match params {
        Some(p) => p,
        None => {
            return JsonRpcResponse::error(
                None,
                super::types::INVALID_REQUEST,
                "tools/call requires params",
            );
        }
    };

    let name = match params.get("name").and_then(|v| v.as_str()) {
        Some(n) => n,
        None => {
            return JsonRpcResponse::error(
                None,
                super::types::INVALID_REQUEST,
                "tools/call requires 'name' parameter",
            );
        }
    };

    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let ctx = match build_handler_context(name, &arguments) {
        Ok(ctx) => ctx,
        Err(e) => {
            let tool_result = json!({
                "isError": true,
                "content": [{
                    "type": "text",
                    "text": format!("Error: {e}")
                }]
            });
            return JsonRpcResponse::success(None, tool_result);
        }
    };

    // P-M7 (wiki/240 §4): held for the whole handler call, not only for the
    // file writes inside it (see `HELD_WRITE_LOCKS`); `None` for a read.
    let _write_guard = (!is_read_action(name, &arguments))
        .then(|| write_lock_guard(name, &ctx.project_dir, &ctx.handoff_dir))
        .flatten();
    handle_tool_call(&ctx, name, &arguments)
}

/// Resolve `project_dir` and (for every tool except `handoff_init` /
/// `handoff_load_context`, which must tolerate a project with no
/// `.handoff/` yet) verify `.handoff/` exists, producing the shared
/// `HandlerContext` passed to every handler.
///
/// `agent_id` is populated from the process-wide identity set by a prior
/// `handoff_load_context` call (see [`set_agent_id`]); it stays `None` until
/// then.
fn build_handler_context(name: &str, arguments: &Value) -> anyhow::Result<HandlerContext> {
    let project_dir = resolve_project_dir(arguments)?;

    let handoff_dir = handoff_dir_for_tool(name, &project_dir)?;

    Ok(HandlerContext {
        agent_id: get_agent_id(),
        project_dir,
        handoff_dir,
    })
}

fn handle_resources_list() -> JsonRpcResponse {
    let resources = all_resource_definitions();
    let result = json!({ "resources": resources });
    JsonRpcResponse::success(None, result)
}

fn handle_resources_read(params: Option<&Value>) -> JsonRpcResponse {
    let params = match params {
        Some(p) => p,
        None => {
            return JsonRpcResponse::error(
                None,
                super::types::INVALID_REQUEST,
                "resources/read requires params",
            );
        }
    };

    let uri = match params.get("uri").and_then(|v| v.as_str()) {
        Some(u) => u,
        None => {
            return JsonRpcResponse::error(
                None,
                super::types::INVALID_REQUEST,
                "resources/read requires 'uri' parameter",
            );
        }
    };

    match super::resources::handle_resource_read(uri) {
        Ok(result) => JsonRpcResponse::success(None, result),
        Err(e) => JsonRpcResponse::error(
            None,
            super::types::INVALID_REQUEST,
            format!("Resource error: {e}"),
        ),
    }
}

#[cfg(test)]
mod write_lock_tests {
    use super::*;
    use std::sync::mpsc::{self, Receiver};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    /// Only a guard against a hang; no test relies on how long anything takes.
    const HANG: Duration = Duration::from_secs(20);
    const BLOCKED: &str = "blocked";
    const DONE: &str = "done";

    /// Runs `work` on its own thread, which reports [`BLOCKED`] whenever it
    /// starts to wait for a write lock and [`DONE`] when it has finished.
    fn watched<T: Send + 'static>(
        work: impl FnOnce() -> T + Send + 'static,
    ) -> (Receiver<&'static str>, JoinHandle<T>) {
        let (tx, rx) = mpsc::channel();
        let thread = thread::spawn(move || {
            let waiting = tx.clone();
            write_lock_probe::on_blocked(move || {
                let _ = waiting.send(BLOCKED);
            });
            let result = work();
            let _ = tx.send(DONE);
            result
        });
        (rx, thread)
    }

    fn first(events: &Receiver<&'static str>) -> &'static str {
        events.recv_timeout(HANG).expect("the thread hangs")
    }

    fn finish<T>(events: Receiver<&'static str>, thread: JoinHandle<T>) -> T {
        while first(&events) != DONE {}
        thread.join().unwrap()
    }

    /// Takes the lock of `second` while the lock of `held` is taken and tells
    /// whether that had to wait.
    fn waits_for(held: &Path, second: &Path) -> bool {
        let guard = acquire_write_lock(held);
        let second = second.to_path_buf();
        let (events, thread) = watched(move || drop(acquire_write_lock(&second)));
        let blocked = first(&events) == BLOCKED;
        drop(guard);
        if blocked {
            finish(events, thread);
        } else {
            thread.join().unwrap();
        }
        blocked
    }

    fn project() -> tempfile::TempDir {
        let project = tempfile::tempdir().unwrap();
        crate::storage::init_handoff(project.path(), "p", "").unwrap();
        project
    }

    fn call(tool: &str, project: &Path, mut arguments: Value) -> String {
        arguments["project_dir"] = json!(project);
        let params = json!({ "name": tool, "arguments": arguments });
        let response = handle_request("tools/call", Some(&params));
        response.result.expect("result")["content"][0]["text"]
            .as_str()
            .expect("text")
            .to_string()
    }

    #[test]
    fn is_write_tool_classifies_known_read_and_write_tools_correctly() {
        assert!(
            !is_write_tool("handoff_doc_list"),
            "handoff_doc_list must be read-only"
        );
        assert!(
            !is_write_tool("handoff_doc_req_status"),
            "handoff_doc_req_status must be read-only (C4: its cache write is conditional/derived)"
        );
        assert!(
            !is_write_tool("handoff_trace_tree"),
            "handoff_trace_tree must be read-only"
        );
        assert!(
            is_write_tool("handoff_update_task"),
            "handoff_update_task must be write-classified"
        );
        assert!(
            is_write_tool("handoff_doc_save"),
            "handoff_doc_save must be write-classified"
        );
        assert!(
            is_write_tool("a_brand_new_tool_nobody_registered_yet"),
            "an unrecognized tool name must default to write-classified (fail safe)"
        );
    }

    #[test]
    fn a_read_gets_no_lock_and_does_not_wait_behind_a_writer() {
        let project = project();
        let handoff = project.path().join(".handoff");
        let writer = acquire_write_lock(&handoff);

        let dir = project.path().to_path_buf();
        let (events, thread) = watched(move || {
            assert!(write_lock_guard("handoff_doc_list", &dir, &dir.join(".handoff")).is_none());
            call("handoff_list_tasks", &dir, json!({}))
        });
        assert_eq!(first(&events), DONE);
        thread.join().unwrap();
        drop(writer);
    }

    /// The order two writes finish in: the second cannot start before the
    /// first has ended.
    #[test]
    fn two_writes_to_one_project_run_one_after_the_other() {
        let project = project();
        let handoff = project.path().join(".handoff");
        let order = std::sync::Arc::new(Mutex::new(Vec::new()));

        let first_write = write_lock_guard("handoff_update_task", project.path(), &handoff)
            .expect("a write tool gets a lock");
        let second_order = std::sync::Arc::clone(&order);
        let (dir, second_handoff) = (project.path().to_path_buf(), handoff.clone());
        let (events, thread) = watched(move || {
            let _guard = write_lock_guard("handoff_doc_save", &dir, &second_handoff).unwrap();
            second_order.lock().unwrap().push("second starts");
        });
        assert_eq!(first(&events), BLOCKED);
        order.lock().unwrap().push("first ends");
        drop(first_write);
        finish(events, thread);

        assert_eq!(*order.lock().unwrap(), ["first ends", "second starts"]);
    }

    /// The lock is taken on the way through the server, on the directory the
    /// call writes, and not only by the helpers the other tests call.
    #[test]
    fn a_write_call_waits_for_the_writer_of_its_project() {
        let project = project();
        let writer = acquire_write_lock(&project.path().join(".handoff"));
        let dir = project.path().to_path_buf();
        let (events, thread) = watched(move || {
            call(
                "handoff_update_task",
                &dir,
                json!({ "task": { "title": "queued", "status": "todo" } }),
            )
        });
        assert_eq!(first(&events), BLOCKED);
        drop(writer);
        let text = finish(events, thread);
        assert!(text.contains("t1"), "{text}");
    }

    /// The lock is still taken while the handler works, here while it waits for
    /// the documents lock.
    #[test]
    fn a_write_call_holds_the_lock_until_it_has_finished() {
        let project = project();
        let handoff = project.path().join(".handoff");
        let documents = crate::storage::docs::lock::lock_documents(&handoff).unwrap();
        let dir = project.path().to_path_buf();
        let (events, thread) = watched(move || {
            call(
                "handoff_doc_save",
                &dir,
                json!({ "slug": "d", "title": "D", "doc_type": "note", "body": "# D\n" }),
            )
        });
        let key = write_lock_key(&handoff);
        let started = Instant::now();
        while !held_write_locks().contains(&key) {
            assert!(started.elapsed() < HANG, "the call took no lock");
            thread::yield_now();
        }
        let (second_events, second) = watched(move || drop(acquire_write_lock(&handoff)));
        assert_eq!(first(&second_events), BLOCKED);
        drop(documents);
        finish(events, thread);
        finish(second_events, second);
    }

    /// A case-insensitive filesystem has many spellings for one directory, and
    /// its real path keeps the one the caller used. On a case-sensitive one the
    /// second spelling names nothing, and there is nothing to check.
    #[test]
    fn another_spelling_of_a_directory_shares_the_lock() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("casedir/.handoff")).unwrap();
        let spelled = root.path().join("CASEDIR/.handoff");
        if !spelled.is_dir() {
            return;
        }
        assert!(waits_for(&root.path().join("casedir/.handoff"), &spelled));
    }

    #[test]
    fn the_wait_for_a_writer_is_added_to_the_deadline() {
        let project = project();
        let handoff = project.path().join(".handoff");
        let writer = acquire_write_lock(&handoff);
        let before = Instant::now();
        let (events, thread) = watched(move || {
            let mut deadline = before;
            drop(acquire_write_lock_extending(&handoff, &mut deadline));
            deadline
        });
        assert_eq!(first(&events), BLOCKED);
        drop(writer);
        assert!(finish(events, thread) > before);
    }

    #[test]
    fn writes_to_two_projects_do_not_wait_for_each_other() {
        let (a, b) = (project(), project());
        assert!(!waits_for(
            &a.path().join(".handoff"),
            &b.path().join(".handoff")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_handoff_directory_shares_the_lock_of_its_target() {
        let (primary, linked) = (project(), tempfile::tempdir().unwrap());
        let target = primary.path().join(".handoff");
        let link = linked.path().join(".handoff");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(waits_for(&target, &link));
        assert!(waits_for(&link, &target));
    }

    #[test]
    fn a_path_that_goes_through_another_worktree_shares_the_lock() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("primary/.handoff")).unwrap();
        std::fs::create_dir_all(root.path().join("linked")).unwrap();

        assert!(waits_for(
            &root.path().join("primary/.handoff"),
            &root.path().join("linked/../primary/.handoff")
        ));
    }

    /// `handoff_release_check` finds `.handoff/` itself, so for a worktree with
    /// no link it is given a path that does not exist.
    #[test]
    fn a_worktree_without_a_link_takes_the_lock_of_the_primary_checkout() {
        let root = tempfile::tempdir().unwrap();
        let primary = root.path().join("primary");
        let linked = root.path().join("linked");
        let admin = primary.join(".git/worktrees/linked");
        std::fs::create_dir_all(primary.join(".handoff")).unwrap();
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", admin.display()),
        )
        .unwrap();

        let writer = acquire_write_lock(&primary.join(".handoff"));
        let (events, thread) = watched(move || {
            drop(write_lock_guard(
                "handoff_release_check",
                &linked,
                &linked.join(".handoff"),
            ))
        });
        assert_eq!(first(&events), BLOCKED);
        drop(writer);
        finish(events, thread);
    }

    #[test]
    fn a_handler_that_panics_releases_the_lock_and_wakes_the_waiter() {
        let project = project();
        let handoff = project.path().join(".handoff");
        let (locked_tx, locked_rx) = mpsc::channel();
        let (panic_tx, panic_rx) = mpsc::channel::<()>();
        let held = handoff.clone();
        let panicking = thread::spawn(move || {
            let _guard = acquire_write_lock(&held);
            locked_tx.send(()).unwrap();
            panic_rx.recv().unwrap();
            panic!("a handler failed");
        });
        locked_rx.recv_timeout(HANG).unwrap();

        let (events, thread) = watched(move || drop(acquire_write_lock(&handoff)));
        assert_eq!(first(&events), BLOCKED);
        panic_tx.send(()).unwrap();
        assert!(panicking.join().is_err());
        finish(events, thread);
    }

    #[test]
    fn the_key_of_a_project_is_the_same_before_and_after_init() {
        let project = tempfile::tempdir().unwrap();
        let handoff = project.path().join(".handoff");
        let before = write_lock_key(&handoff);

        let reply = call("handoff_init", project.path(), json!({"project_name": "p"}));

        assert!(handoff.is_dir(), "{reply}");
        assert_eq!(write_lock_key(&handoff), before);
        let other = tempfile::tempdir().unwrap();
        assert_ne!(write_lock_key(&other.path().join(".handoff")), before);
    }

    /// The dashboard reclaims expired leases in the projects it scans, so it
    /// takes the lock of each of them and not the one of the caller.
    #[test]
    fn the_dashboard_waits_for_the_writers_of_the_projects_it_scans() {
        let caller = project();
        let root = tempfile::tempdir().unwrap();
        let scanned = root.path().join("scanned");
        std::fs::create_dir(&scanned).unwrap();
        crate::storage::init_handoff(&scanned, "scanned", "").unwrap();
        let dashboard = || {
            let (dir, arguments) = (
                caller.path().to_path_buf(),
                json!({ "scan_dirs": [root.path()] }),
            );
            watched(move || call("handoff_dashboard", &dir, arguments))
        };

        let own_writer = acquire_write_lock(&caller.path().join(".handoff"));
        let (events, thread) = dashboard();
        assert_eq!(
            first(&events),
            DONE,
            "waited for a project it does not scan"
        );
        thread.join().unwrap();
        drop(own_writer);

        let writer = acquire_write_lock(&scanned.join(".handoff"));
        let (events, thread) = dashboard();
        assert_eq!(first(&events), BLOCKED, "scanned a project being written");
        drop(writer);
        let text = finish(events, thread);
        assert!(text.contains("scanned"), "{text}");
    }

    #[test]
    fn the_dashboard_can_scan_the_caller() {
        let project = project();
        let dir = project.path().to_path_buf();
        let (events, thread) =
            watched(move || call("handoff_dashboard", &dir, json!({ "scan_dirs": [&dir] })));
        assert_eq!(first(&events), DONE);
        thread.join().unwrap();
    }

    /// `nfr_check` rewrites the trace report of one project, so only a writer
    /// of that project holds it back.
    #[test]
    fn the_trace_report_rewrite_takes_the_lock_of_its_own_project() {
        let (a, b) = (project(), project());
        let writer = acquire_write_lock(&a.path().join(".handoff"));
        let nfr_check = |dir: &Path| {
            let dir = dir.to_path_buf();
            watched(move || call("handoff_trace_lint", &dir, json!({"action": "nfr_check"})))
        };

        let (events, thread) = nfr_check(b.path());
        assert_eq!(first(&events), DONE);
        thread.join().unwrap();

        let (events, thread) = nfr_check(a.path());
        assert_eq!(first(&events), BLOCKED);
        drop(writer);
        finish(events, thread);
    }

    /// SPEC-RMAP-008: `roadmap next` only reads, so it answers while a
    /// writer holds the lock that serialises the other roadmap actions.
    #[test]
    fn roadmap_next_does_not_wait_behind_a_writer() {
        let project = project();
        let writer = acquire_write_lock(&project.path().join(".handoff"));
        let dir = project.path().to_path_buf();
        let (events, thread) =
            watched(move || call("handoff_roadmap", &dir, json!({ "action": "next" })));
        assert_eq!(first(&events), DONE, "next waited for the writer");
        drop(writer);
        let text = thread.join().unwrap();
        assert!(text.contains("no_plan"), "{text}");
        assert!(is_read_action(
            "handoff_roadmap",
            &json!({ "action": "status" })
        ));
        assert!(!is_read_action(
            "handoff_roadmap",
            &json!({ "action": "configure" })
        ));
    }
}
