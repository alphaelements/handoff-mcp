export const meta = {
  name: 'session-execute',
  description:
    'Execute one session as serial stages: implement all tasks, test entire scope, review entire scope, then close the tasks. Under the elite profile one agent runs the implement, test, and review stages',
  whenToUse:
    'Called by the session manager to execute one batch of tasks. Pass session design via args, including the pipeline `profile`.',
  phases: [
    { title: 'Spec-Prep', detail: 'Generate missing basic_spec/system_test (standard/full only)' },
    { title: 'Implement', detail: 'Parallel developers implement tasks via TDD (every profile)' },
    { title: 'Merge', detail: 'A merger merges the developers\' branches (dev_isolation: worktree only)' },
    { title: 'Test', detail: 'Single tester verifies entire scope: adversarial per-task + integration + E2E (standard, full)' },
    { title: 'Review', detail: 'Reviewer audits design and test quality (full only)' },
    { title: 'Elite', detail: 'One elite-developer implements, tests, reviews, and fixes every task in a single context (elite only; replaces Implement, Test, and Review)' },
    { title: 'Spec-Reconcile', detail: 'Sync specs with implementation (standard/full only)' },
    { title: 'Final-Check', detail: 'A new agent reads the record of the whole test (verification mode batched, also when worktrees replace it)' },
    { title: 'Close', detail: 'Closer agent checks off done_criteria, updates task status, runs trace_update, and applies plan updates (standard, full, elite)' },
  ],
};

// ============================================================
// args schema (all customizable by session manager)
// ============================================================
// {
//   session_id: string,
//
//   // --- Task definitions ---
//   tasks: [{
//     id: string,              // handoff task ID (e.g. "t1" or "t1+t2" for bundled)
//     title: string,
//     notes?: string,          // original task notes (used by language fallback)
//     done_criteria: string[],
//     spec_path?: string,      // path to spec/plan document
//     instructions?: string,   // detailed implementation instructions for developer
//   }],
//
//   // --- Developer assignments (required, except under `elite`) ---
//   // elite: optional, and not used to split the work. The one elite-developer
//   // receives every task in `tasks`; only `extra_context` is carried into its prompt.
//   dev_assignments: [{
//     dev_label: string,       // display label (e.g. "A", "B")
//     tasks: string[],         // task IDs assigned to this dev
//     model_override?: string, // explicit override only (no auto-upgrade)
//     extra_context?: string,  // additional context for this developer only
//   }],
//
//   // --- Model defaults ---
//   dev_model?: string,        // default model for developers (default: 'sonnet';
//                              // not read under elite — see elite_model)
//   integration_tester_model?: string, // model for the tester (default: 'sonnet')
//   reviewer_model?: string,   // model for reviewer (default: 'opus')
//   review_fixer_model?: string, // batched mode: model of the agent that fixes what the review found (default: 'opus')
//   elite_model?: string,      // model of the elite-developer (default: 'fable'); read
//                              // under elite only. Pass it only when the user names a
//                              // model: omitted is what makes an elite session elite
//
//   // --- Pipeline depth ---
//   profile?: 'express' | 'standard' | 'full' | 'elite',
//     // express  = developer only                              (1 serial turn)
//     // standard = developer -> tester                         (2 serial turns)  <-- DEFAULT
//     // full     = developer -> tester -> reviewer             (3 serial turns)
//     // elite    = ONE elite-developer does all three          (1 serial turn per round)
//     //            opt-in only; Spec-Prep, Spec-Reconcile, and Close run as under full
//     // An unrecognized value throws; it is never silently downgraded.
//
//   // --- Project trace tier (set by session-loop Step 2f) ---
//   trace_profile?: 'minimal' | 'bugfix' | 'standard' | 'full',
//     // minimal/bugfix = project needs no extra spec layers -> Stage 0 (Spec-Prep) is skipped
//     // standard/full  = Stage 0 runs (if the pipeline `profile` has it) and the spec-writer
//     //                  scopes its output to this tier (full also derives detailed_spec/unit_test)
//     // omitted        = the pipeline `profile` alone decides (backward compatible)
//     // An unrecognized value throws; it is never silently downgraded.
//
//   // --- Wiring expectation (session-level, not per-task) ---
//   integration_expected?: boolean,  // default true
//
//   // --- Agent response language ---
//   response_language?: string, // explicit language name/tag; inferred from task content when omitted
//
//   // --- Loop control (positive integers; 0 / negative / non-number throw) ---
//   max_rounds?: number,         // max main-loop rounds (default: 3). Under elite it bounds
//                                // both the elite-developer launches and, passed in its
//                                // prompt, the fix loop inside each launch
//
//   // --- Per-role budgets (advisory; omit to use defaults; not applied under elite) ---
//   budgets?: {
//     developer?: { max_turns?: number, max_tool_calls?: number, soft_wall_time_s?: number },
//     'integration-tester'?: { max_turns?: number, max_tool_calls?: number, soft_wall_time_s?: number },
//     reviewer?: { max_turns?: number, max_tool_calls?: number, soft_wall_time_s?: number },
//   },
//
//   // --- What the user was told (commands/session-loop.md, Step 5) ---
//   session_plan?: string,             // the session plan as the manager wrote it to the
//                                      // user; required with decision_mode or
//                                      // dev_isolation, and printed at the start
//
//   // --- Design decisions (skills/design-decisions/SKILL.md) ---
//   decision_mode?: 'board' | 'ask',   // default 'board'; an unknown value is an error
//
//   // --- Developers in git worktrees of their own (session-loop-plan, "Tracks") ---
//   dev_isolation?: 'worktree',        // each developer works in a git worktree of
//                                      // its own (Agent isolation); a merge stage
//                                      // merges their branches, then test and review
//                                      // run on the merged tree. Ignored under elite;
//                                      // any other value is an error
//   base_sha?: string,                 // required with dev_isolation: `git rev-parse
//                                      // HEAD` of the integration branch at the start
//   integration_branch?: string,       // merge target; default context.branch
//   allow_default_branch?: boolean,    // the user approved merging into a default
//                                      // branch for this session
//   isolation_check?: {                // what `handoff-mcp verify isolation`
//     verdict: 'shared'|'separate'|'unverified', //   answered; only read with
//     reasons?: object[],              // dev_isolation. shared: no worktrees, the
//   },                                 // developers run one at a time in this tree;
//                                      // any other verdict is an error
//
//   // --- Who runs the checks, and when (SPEC-VFY-012) ---
//   verification?: object,             // the answer of `handoff-mcp verify plan`
//                                      // ({ cli, mode: { value, source }, red,
//                                      // run_id, snapshots, commands, definitions,
//                                      // tasks }), asked anew for every launch and
//                                      // passed on as it is. batched: developers run
//                                      // nothing, one agent runs the checks and fixes
//                                      // what fails, and the records of `verify run`
//                                      // decide. Omitted: as before. A bad value is an
//                                      // error
//
//   // --- Session context (fetched ONCE by the manager, injected into every agent) ---
//   context: {
//     branch: string,
//     prev_session_summary?: string,
//     design_decisions?: string,
//     handoff_context?: string | object,
//   },
//
//   // --- Deprecated (ignored for backward compat) ---
//   test_assignments?: any,        // scoped testers removed in v2
//   tester_model?: string,         // use integration_tester_model
//   max_review_rounds?: number,    // single loop now; use max_rounds
// }

const _args = typeof args === 'string' ? JSON.parse(args) : (args || {});
const {
  session_id,
  tasks,
  dev_assignments: devAssignmentsArg,
  dev_model,
  integration_tester_model,
  reviewer_model,
  review_fixer_model,
  elite_model,
  elite_confirmed,
  max_rounds,
  profile,
  trace_profile,
  integration_expected,
  response_language,
  budgets,
  context: sessionContext,
} = _args;

// ============================================================
// Pipeline profile (must resolve BEFORE arg validation — it decides which
// args are required). Declared here rather than lower down because the
// generated block below contains `const` bindings, which are in the temporal
// dead zone until evaluated; calling resolveProfile() above them throws.
// ============================================================
// --- BEGIN GENERATED: profile (source: lib/profile.js) ---
// AUTO-GENERATED — DO NOT EDIT BY HAND.
// Source: plugin-task-loop/workflows/lib/profile.js
// Regenerate: ./scripts/sync-workflow-inline.sh

/**
 * Pipeline profiles, cheapest first. The profile chooses how many SERIAL agent
 * turns a session costs — the dominant term in wall-clock latency.
 *
 *   express  — developer                                   (1 serial turn)
 *   standard — spec-prep -> developer -> tester -> spec-reconcile       (4 serial turns)
 *   full     — spec-prep -> developer -> tester -> reviewer -> spec-reconcile (5 serial turns)
 *   elite    — spec-prep -> elite-developer -> spec-reconcile            (3 serial turns)
 *              ONE agent runs the developer, tester, and reviewer stages in one
 *              context (see SINGLE_AGENT_PROFILES). Opt-in only: never the default.
 *
 * Four verification layers, split by *what only that layer can see* rather than
 * by who runs the test command:
 *
 *   developer  — its own scope, red -> green
 *   tester     — its own scope, adversarially: does the suite mean anything?
 *   integrate  — the whole tree, ONCE: full suite, E2E, and wiring
 *   reviewer   — design, and whether the test code itself is correct
 *
 * `integrate` exists because wiring and whole-tree tests are UNDECIDABLE until
 * every developer has finished. Asking a per-group tester to judge them means
 * judging a half-built tree: group B is still implementing when group A's tester
 * runs (see lib/task-graph.js).
 *
 * The developer always runs, and always runs format / lint plus the tests in its
 * own scope. `express` drops the adversarial layers, never the gates — see
 * agents/session-developer.md.
 */
const PROFILES = ['express', 'standard', 'full', 'elite'];

const DEFAULT_PROFILE = 'standard';

// Frozen so a caller cannot mutate the shared table; profileStages() hands out copies.
//
// `express` gets no integration stage: its definition is "every task is
// mechanical and self-verifying", which is to say there is no wiring to check.
// Adding the stage would double its serial cost and erase the reason it exists.
//
// `standard` does get one, and pays a serial turn for it (2 -> 3). That is the
// deliberate trade: an unwired implementation is exactly what `standard` misses
// today, because it has no reviewer to notice.
//
// `reconcile` (Stage 3.5, Spec-Reconcile) syncs the right-hand specs
// (basic_spec / system_test) with what was implemented, between Review and
// Close. `express` skips it for the same reason it skips integrate: it is the
// "mechanical and self-verifying" lane, and the developer handles any doc
// touch-up inline. standard/full pay one more serial turn so a spec never
// silently drifts from the code that closed it.
//
// `specPrep` (Stage 0, Spec-Prep) is the mirror image: before Implement it derives
// the missing basic_spec (and, under full, detailed_spec) from each task's
// requirement and scaffolds the verification layer, so developers implement
// against a written contract. `express` skips it for the same reason.
//
// `elite` opens every gate, like `full`. The gates say WHICH verification layers
// the session gets, not how many agents deliver them: under `elite` one agent
// carries all of them (see SINGLE_AGENT_PROFILES), so no layer is dropped in
// exchange for the shared context.
const PROFILE_STAGES = Object.freeze({
  express: Object.freeze({ implement: true, test: false, integrate: false, review: false, reconcile: false, specPrep: false }),
  standard: Object.freeze({ implement: true, test: true, integrate: true, review: false, reconcile: true, specPrep: true }),
  full: Object.freeze({ implement: true, test: true, integrate: true, review: true, reconcile: true, specPrep: true }),
  elite: Object.freeze({ implement: true, test: true, integrate: true, review: true, reconcile: true, specPrep: true }),
});

/**
 * Profiles whose enabled stages are all run by ONE agent, in one context,
 * instead of being handed from agent to agent.
 *
 * This cannot be read off PROFILE_STAGES: `elite` and `full` have identical
 * gates. What differs is who does the work, and that decides whether the
 * per-stage inputs the manager partitions (`test_assignments`) exist at all.
 */
const SINGLE_AGENT_PROFILES = Object.freeze(['elite']);

/**
 * Normalize `args.profile`. Unspecified means DEFAULT_PROFILE ('standard').
 *
 * An unrecognized value throws rather than silently falling back: quietly
 * downgrading 'fast' to 'standard' — or worse, to 'express' — would drop the
 * verification layers the caller thought they asked for.
 *
 * `elite` is opt-in only: `opts.eliteConfirmed` must be `true` or the call
 * is rejected. This prevents any coordinator or workflow from selecting elite
 * without the user's explicit instruction and approval.
 */
function resolveProfile(profile) {
  if (profile === undefined || profile === null || profile === '') return DEFAULT_PROFILE;
  if (typeof profile === 'string') {
    const key = profile.trim().toLowerCase();
    if (PROFILES.includes(key)) return key;
  }
  throw new Error(
    `session-execute: unknown profile ${JSON.stringify(profile)}. ` +
      `Expected one of: ${PROFILES.join(', ')}.`,
  );
}

/**
 * Guard: elite requires explicit user confirmation. Call AFTER resolveProfile
 * at the top of each workflow script, not inside resolveProfile itself, so
 * internal helpers (isSingleAgentProfile, profileStages) are not affected.
 */
function requireEliteConfirmation(profile, eliteConfirmed, workflowName) {
  if (profile === 'elite' && eliteConfirmed !== true) {
    throw new Error(
      `${workflowName || 'workflow'}: elite profile requires explicit user confirmation. ` +
        `Pass elite_confirmed: true in args to acknowledge that elite (Fable model, 3-5x cost) ` +
        `was requested by the user. Without it, elite cannot be selected.`,
    );
  }
}

/** Which stages this profile runs. Returns a fresh object; safe to mutate. */
function profileStages(profile) {
  const stages = PROFILE_STAGES[resolveProfile(profile)];
  return {
    implement: stages.implement,
    test: stages.test,
    integrate: stages.integrate,
    review: stages.review,
    reconcile: stages.reconcile,
    specPrep: stages.specPrep,
  };
}

/** Does one agent run every enabled stage of this profile? Throws on an unknown profile. */
function isSingleAgentProfile(profile) {
  return SINGLE_AGENT_PROFILES.includes(resolveProfile(profile));
}

/**
 * How many SERIAL agent turns this profile costs — the wall-clock term.
 *
 * The integration tester covers the `integrate` scope (whole-project suite,
 * E2E, wiring) in a single agent invocation alongside per-task adversarial
 * checks, so `test` and `integrate` together cost one serial turn — NOT two.
 * Under `full`, the reviewer runs after the tester, adding one more turn.
 * The spec-writer (Stage 0) and the spec-reconciler (Stage 3.5) are each always
 * their own serial turn.
 *
 * Counting `Object.values(stages).filter(Boolean).length` would report 4 for
 * `full` and silently misprice the profile.
 *
 * A single-agent profile runs implement, test, integrate, and review as ONE
 * launch, so those gates cost one turn together however many of them are open.
 * This is per round: a rework round repeats the middle turn(s) under every
 * profile.
 */
function serialTurnsForProfile(profile) {
  const s = profileStages(profile);
  let turns = 0;
  if (s.specPrep) turns += 1;
  if (isSingleAgentProfile(profile)) {
    if (s.implement || s.test || s.integrate || s.review) turns += 1;
  } else {
    if (s.implement) turns += 1;
    // test and integrate are handled by a single integration tester agent.
    if (s.test || s.integrate) turns += 1;
    if (s.review) turns += 1;
  }
  if (s.reconcile) turns += 1;
  return turns;
}

/**
 * Normalize `args.integration_expected` — does this session expect its work to
 * be wired into the system by the time it ends?
 *
 * Default `true`: an unwired implementation is a defect unless someone says
 * otherwise. Making the check opt-in would mean it never fires on the sessions
 * that need it.
 *
 * `false` is legitimate — "build the foundation now, wire it next session" is a
 * real plan, and only the manager knows. It is a SESSION-level property, not a
 * per-task one: with a mix of wired and unwired tasks the integration tester
 * cannot tell an intentional gap from a bug.
 *
 * A non-boolean throws rather than being coerced. `'false'` is truthy, so
 * coercion would silently ENABLE the check the manager meant to disable; `0` and
 * `''` would silently disable it.
 */
function resolveIntegrationExpected(value) {
  if (value === undefined || value === null) return true;
  if (typeof value !== 'boolean') {
    throw new Error(
      `session-execute: integration_expected must be a boolean (got ${JSON.stringify(value)}). ` +
        `Omit it to expect wiring (the default).`,
    );
  }
  return value;
}

/**
 * Args that must be present for this profile. `test_assignments` is only
 * meaningful when a test stage actually runs, so express must not demand it.
 *
 * The integration stage adds nothing: exactly one integration tester runs per
 * session, over the whole tree, so there are no assignments to partition.
 *
 * A single-agent profile implements and tests too, but inside one agent that
 * takes every task: no developer and no tester is launched, so there is no work
 * to assign to either. It requires `session_id` and `tasks` only.
 */
function requiredArgsForProfile(profile) {
  const required = ['session_id', 'tasks'];
  if (isSingleAgentProfile(profile)) return required;
  required.push('dev_assignments');
  if (profileStages(profile).test) required.push('test_assignments');
  return required;
}

/**
 * Validate a round-budget arg (`max_rounds`, `max_review_rounds`).
 *
 * `value || fallback` alone is not enough: `0` silently becomes the fallback,
 * and `-1` / `NaN` / `'abc'` sail through to `while (round < NaN)`, which never
 * executes. The session then returns `passed: false` with **zero agents
 * launched** and no explanation. Reject those loudly instead.
 *
 * `undefined` / `null` mean "unspecified" and take the fallback.
 */
function resolveRoundBudget(name, value, fallback) {
  if (value === undefined || value === null) return fallback;
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 1) {
    throw new Error(
      `session-execute: ${name} must be a positive integer (got ${JSON.stringify(value)}). ` +
        `Omit it to use the default of ${fallback}.`,
    );
  }
  return value;
}

/**
 * Did every developer come back with a report?
 *
 * `parallel()` resolves a crashed agent to `null`. A session whose developer
 * died produced no work, so it cannot be a pass — under `express` nothing else
 * runs to notice, and even under `full` the tester only reads reports and has
 * no reliable way to conclude "the developer never ran".
 */
function allDevelopersReported(devResults) {
  if (!Array.isArray(devResults) || devResults.length === 0) return false;
  return devResults.every((r) => {
    if (r === null || r === undefined) return false;
    if (typeof r === 'string') return r.trim() !== '';
    return true;
  });
}

/**
 * Has the implement/test inner loop reached a state we can move on from?
 *
 * Two independent gates:
 *
 * 1. Every developer must have reported. A crashed developer is a failure under
 *    every profile — express has no later stage to catch it.
 * 2. If the profile has a test stage, the testers must pass.
 *
 * Critically, "we did not run tests" is NOT "tests failed". `allTestsPassed([])`
 * is false by design (a fail-closed guard against a vanished tester), so express
 * must never consult it — otherwise every express session would spin for
 * MAX_ROUNDS and then report failure.
 *
 * The `integrate` stage is deliberately absent from this decision. It runs AFTER
 * the loop converges, precisely because whole-tree wiring cannot be judged while
 * a group is still implementing. Consulting it here would re-run every
 * developer's implement/test round over a wiring defect.
 *
 * @param {string} profile
 * @param {Array} devResults
 * @param {Array} testResults
 * @param {(results: Array) => boolean} allTestsPassedFn
 */
function innerLoopSatisfied(profile, devResults, testResults, allTestsPassedFn) {
  if (!allDevelopersReported(devResults)) return false;
  if (!profileStages(profile).test) return true;
  return allTestsPassedFn(testResults);
}

// --- END GENERATED: profile ---

const PROFILE = resolveProfile(profile);
requireEliteConfirmation(PROFILE, elite_confirmed, 'session-execute');

// Does ONE agent run the implement / test / review stages (`elite`)? Its gates
// equal `full`, so nothing in STAGES tells the two apart: every place that
// launches a developer, a tester, or a reviewer must ask this instead, or an
// elite session would run the multi-agent pipeline under the elite name.
const SINGLE_AGENT_MODE = isSingleAgentProfile(PROFILE);

const STAGES = profileStages(PROFILE);

// Project trace tier from session-loop Step 2f. null = unspecified: the pipeline
// profile alone decides whether Stage 0 runs and how wide its scope is.
const TRACE_PROFILES = ['minimal', 'bugfix', 'standard', 'full'];
function resolveTraceProfile(value) {
  if (value === undefined || value === null || value === '') return null;
  const key = typeof value === 'string' ? value.trim().toLowerCase() : value;
  if (TRACE_PROFILES.includes(key)) return key;
  throw new Error(
    `session-execute: unknown trace_profile ${JSON.stringify(value)}. ` +
      `Expected one of: ${TRACE_PROFILES.join(', ')} (or omit it).`,
  );
}
const TRACE_PROFILE = resolveTraceProfile(trace_profile);
const TRACE_NEEDS_SPECS = TRACE_PROFILE === 'standard' || TRACE_PROFILE === 'full';

// The profile decides what is required (requiredArgsForProfile), with one
// override. v2: test_assignments is no longer required — the single integration
// tester covers the entire scope.
//
// A single-agent profile requires no dev_assignments either: one agent takes
// every task, so there is nothing to assign.
const REQUIRED_FIELD_HELP = {
  session_id: 'session_id (handoff session)',
  tasks: 'tasks ([{ id, title, done_criteria[] }] — from handoff_list_tasks)',
  dev_assignments: 'dev_assignments ([{ dev_label, tasks: [task_ids] }] — who implements what)',
};
const REQUIRED_FIELDS = requiredArgsForProfile(PROFILE).filter((k) => k !== 'test_assignments');
const missing = REQUIRED_FIELDS.filter((k) => _args[k] === undefined || _args[k] === null);
if (missing.length > 0) {
  throw new Error(
    `session-execute: missing required args: ${missing.join(', ')}. ` +
    `Follow the session-loop command (Skill handoff-task-loop:session-loop) to build args. ` +
    `Required: { ${REQUIRED_FIELDS.map((k) => REQUIRED_FIELD_HELP[k]).join(', ')} }. ` +
    `If this is a Workflow resume (resumeFromRunId), args are NOT auto-inherited ` +
    `from the previous run — you must pass the same 'args' object again explicitly.`
  );
}

// Which developer report covers which task: `devResults[i]` is the report of
// `dev_assignments[i]`. Under a single-agent profile the one report is cut into a
// block per task (see lib/elite-report.js), so the list has one slot per task and
// the closer and the spec-reconciler find a task's report the way they always do.
// The manager's own `dev_assignments` do not split the work there.
const ELITE_AGENT_LABEL = 'elite-developer';
const dev_assignments = SINGLE_AGENT_MODE
  ? tasks.map((t) => ({ dev_label: ELITE_AGENT_LABEL, tasks: [t.id] }))
  : devAssignmentsArg;

const DEV_MODEL = dev_model || 'sonnet';
const INTEGRATION_TESTER_MODEL = integration_tester_model || 'sonnet';
const REVIEWER_MODEL = reviewer_model || 'opus';
const REVIEW_FIXER_MODEL = review_fixer_model || 'opus';
// The elite-developer runs on the elite tier's model unless the manager names
// another through `elite_model`. `dev_model` is deliberately NOT that override:
// the session-loop skill passes `dev_model: 'sonnet'` on every run, so reading it
// here would put the elite-developer on Sonnet after the user was told the
// session runs on Fable. Under elite `dev_model` is as unused as the tester and
// reviewer models — no agent of those roles is launched.
const ELITE_AGENT_TYPE = 'handoff-task-loop:elite-developer';
const ELITE_DEFAULT_MODEL = 'fable';
const ELITE_MODEL = elite_model || ELITE_DEFAULT_MODEL;
// The closer only transcribes reports into handoff state — no deep reasoning.
const CLOSER_MODEL = 'sonnet';
// The merger only calls handoff_worktree_merge and passes its answers on.
const MERGER_MODEL = 'sonnet';
const MERGER_EFFORT = 'low';
const CLOSER_EFFORT = 'medium';
// The closer-verifier only reads tasks back (`handoff_get_task`) and transcribes
// status + checked criteria; the comparison itself is deterministic JS.
const CLOSER_VERIFIER_MODEL = 'sonnet';
const CLOSER_VERIFIER_EFFORT = 'low';
// The spec-reconciler judges whether a code/spec divergence is intended, which
// needs more than transcription, but not Opus-grade design reasoning.
const SPEC_RECONCILER_MODEL = 'sonnet';
const SPEC_RECONCILER_EFFORT = 'high';
// The spec-writer derives an external spec from a requirement and judges its own
// confidence: same tier as the reconciler (judgement, not design-grade reasoning).
const SPEC_WRITER_MODEL = 'sonnet';
const SPEC_WRITER_EFFORT = 'high';
const MAX_ROUNDS = resolveRoundBudget('max_rounds', max_rounds, 3);
const INTEGRATION_EXPECTED = resolveIntegrationExpected(integration_expected);

/**
 * Resolve the language used by every agent in this workflow.
 *
 * The manager normally supplies an explicit language name or tag. Validate it
 * before interpolating it into prompts so a malformed value cannot add prompt
 * lines. Older/direct callers may omit it; for those calls, infer Japanese when
 * Japanese script predominates in task titles/notes, otherwise use English as
 * the deterministic fallback.
 */
function resolveResponseLanguage(value, taskList) {
  if (value !== undefined && value !== null) {
    if (typeof value !== 'string') {
      throw new Error(
        `session-execute: response_language must be a non-empty language name or tag ` +
          `(got ${JSON.stringify(value)}).`,
      );
    }
    const normalized = value.trim();
    // A free-form phrase is not a language label and becomes prompt content
    // when interpolated below. Accept either a single Unicode word (English,
    // Français, Deutsch) or the safe, commonly used BCP-47 subset
    // language[-Script][-REGION] (ja, en-US, zh-Hant-TW). This deliberately
    // excludes sentence punctuation, whitespace, and arbitrary variant text.
    const isLanguageName = /^[\p{L}\p{M}]+$/u.test(normalized);
    const languageTagShape =
      /^[A-Za-z]{2,3}(?:-[A-Za-z]{4})?(?:-(?:[A-Za-z]{2}|[0-9]{3}))?$/;
    let isLanguageTag = false;
    if (normalized.includes('-') && languageTagShape.test(normalized)) {
      try {
        const canonical = Intl.getCanonicalLocales(normalized)[0];
        const locale = new Intl.Locale(canonical);
        const languageNames = new Intl.DisplayNames(['en'], {
          type: 'language',
          fallback: 'none',
        });
        const scriptNames = new Intl.DisplayNames(['en'], { type: 'script', fallback: 'none' });
        const regionNames = new Intl.DisplayNames(['en'], { type: 'region', fallback: 'none' });
        isLanguageTag =
          languageNames.of(locale.language) !== undefined &&
          (!locale.script || scriptNames.of(locale.script) !== undefined) &&
          (!locale.region || regionNames.of(locale.region) !== undefined);
      } catch {
        isLanguageTag = false;
      }
    }
    if (normalized.length === 0 || normalized.length > 64 || (!isLanguageName && !isLanguageTag)) {
      throw new Error(
        `session-execute: response_language must be a single-word language name or ` +
          `language[-Script][-REGION] tag (got ${JSON.stringify(value)}).`,
      );
    }

    const alias = normalized.toLowerCase();
    if (['ja', 'ja-jp', 'japanese', '日本語'].includes(alias)) return 'Japanese';
    if (['en', 'en-us', 'en-gb', 'english', '英語'].includes(alias)) return 'English';
    return normalized;
  }

  const corpus = (Array.isArray(taskList) ? taskList : [])
    .flatMap((task) => [task?.title, task?.notes])
    .filter((part) => typeof part === 'string')
    .join('\n');
  const japaneseCharacters = (
    corpus.match(/[\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Han}]/gu) || []
  ).length;
  const latinCharacters = (corpus.match(/\p{Script=Latin}/gu) || []).length;
  return japaneseCharacters > latinCharacters ? 'Japanese' : 'English';
}

const RESPONSE_LANGUAGE = resolveResponseLanguage(response_language, tasks);
const RESPONSE_LANGUAGE_INSTRUCTION = [
  `## Response language`,
  `Respond in ${RESPONSE_LANGUAGE}. Use this language for explanations, progress updates,` +
    ` findings, and final reports.`,
  `Keep code, identifiers, commands, paths, and required machine-readable schema values unchanged.`,
].join('\n');

// Whether the test stage runs (merges old test + integrate flags)
const HAS_TEST_STAGE = STAGES.test || STAGES.integrate;
const HAS_REVIEW_STAGE = STAGES.review;
const HAS_RECONCILE_STAGE = STAGES.reconcile;
// minimal/bugfix trace tiers have no layers for Stage 0 to derive, so they switch it off.
const HAS_SPEC_PREP_STAGE = STAGES.specPrep && TRACE_PROFILE !== 'minimal' && TRACE_PROFILE !== 'bugfix';

// ============================================================
// Structured output schemas
// ============================================================

const DOC_IMPACT_SCHEMA = {
  type: 'object',
  required: ['required'],
  additionalProperties: false,
  properties: {
    required: { type: 'boolean', description: 'Whether any doc updates are needed.' },
    trigger_reasons: {
      type: 'array',
      items: { type: 'string' },
      description: 'Why doc reconciliation was triggered.',
    },
    targets: {
      type: 'array',
      items: {
        type: 'object',
        required: ['kind', 'path_or_doc_id', 'reason'],
        additionalProperties: false,
        properties: {
          kind: { type: 'string', enum: ['wiki', 'handoff_doc', 'repo_markdown', 'generated'] },
          path_or_doc_id: { type: 'string' },
          section: { type: 'string' },
          source_of_truth: { type: 'string' },
          reason: { type: 'string' },
        },
      },
    },
    unresolved: {
      type: 'array',
      items: {
        type: 'object',
        required: ['type', 'detail'],
        additionalProperties: false,
        properties: {
          type: { type: 'string', enum: ['doc_target_unknown', 'contract_ambiguity', 'write_failure'] },
          detail: { type: 'string' },
        },
      },
    },
  },
};

const DOC_UPDATE_SCHEMA = {
  type: 'object',
  required: ['updates'],
  additionalProperties: false,
  properties: {
    updates: {
      type: 'array',
      items: {
        type: 'object',
        required: ['target', 'changed_sections'],
        additionalProperties: false,
        properties: {
          target: { type: 'string' },
          changed_sections: { type: 'array', items: { type: 'string' } },
          decision_basis: { type: 'string' },
        },
      },
    },
    validation_commands: { type: 'array', items: { type: 'string' } },
    verification_updates: {
      type: 'array',
      items: {
        type: 'object',
        required: ['doc_id', 'action'],
        additionalProperties: false,
        properties: {
          doc_id: { type: 'string' },
          action: { type: 'string' },
          result: { type: 'string' },
        },
      },
    },
    unresolved: {
      type: 'array',
      items: {
        type: 'object',
        required: ['type', 'detail'],
        additionalProperties: false,
        properties: {
          type: { type: 'string', enum: ['doc_target_unknown', 'contract_ambiguity', 'write_failure'] },
          detail: { type: 'string' },
        },
      },
    },
  },
};

const FINDING_PROPERTIES = {
  task_id: {
    type: 'string',
    description:
      'The exact task ID this finding targets. Use "*" for a defect belonging to no single task.',
  },
  severity: { type: 'string', enum: ['BLOCKER', 'MAJOR', 'MINOR', 'NIT'] },
  location: { type: 'string', description: 'file:line' },
  problem: { type: 'string', description: 'current -> proposed -> benefit' },
  affected_paths: {
    type: 'array',
    items: { type: 'string' },
    description: 'File paths touched by or relevant to this finding.',
  },
  repair_class: {
    type: 'string',
    enum: ['micro_safe', 'scoped_repair', 'architectural'],
    description: 'How large a repair this finding needs. micro_safe = small in-place fix, scoped_repair = targeted developer rework, architectural = design-level.',
  },
  verification_commands: {
    type: 'array',
    items: { type: 'string' },
    description: 'Shell commands that verify this specific finding is resolved.',
  },
  doc_impacts: {
    type: 'array',
    description: 'Documentation targets affected by this finding or its repair.',
    items: {
      type: 'object',
      required: ['kind', 'path_or_doc_id', 'reason'],
      additionalProperties: false,
      properties: {
        kind: { type: 'string', enum: ['wiki', 'handoff_doc', 'repo_markdown', 'generated'] },
        path_or_doc_id: { type: 'string' },
        section: { type: 'string' },
        reason: { type: 'string' },
      },
    },
  },
};

const REPAIR_ITEM_SCHEMA = {
  type: 'object',
  required: ['finding_ref', 'changed_paths', 'verification_result'],
  additionalProperties: false,
  properties: {
    finding_ref: {
      type: 'string',
      description: 'Which finding this repair addresses (task_id + problem summary).',
    },
    changed_paths: {
      type: 'array',
      items: { type: 'string' },
      description: 'Files modified by this micro-fix.',
    },
    verification_result: {
      type: 'string',
      description: 'Output of the targeted test/command that verified the fix.',
    },
  },
};

const REVIEW_VERDICT_SCHEMA = {
  type: 'object',
  required: ['verdict', 'findings', 'report'],
  additionalProperties: false,
  properties: {
    verdict: {
      type: 'string',
      enum: ['APPROVE', 'REQUEST_CHANGES'],
      description: 'APPROVE only if no BLOCKER or MAJOR finding remains.',
    },
    findings: {
      type: 'array',
      description: 'Unresolved request-changes items. Empty array when APPROVE; at least one when REQUEST_CHANGES.',
      items: {
        type: 'object',
        required: ['task_id', 'severity', 'problem'],
        additionalProperties: false,
        properties: {
          ...FINDING_PROPERTIES,
          severity: { type: 'string', enum: ['BLOCKER', 'MAJOR'] },
        },
      },
    },
    repairs: {
      type: 'array',
      description: 'Micro-fixes applied by the reviewer in this invocation. Each must have test evidence. Omit or empty if no self-fixes were made.',
      items: REPAIR_ITEM_SCHEMA,
    },
    report: {
      type: 'string',
      description: 'Your full human-readable markdown review report.',
    },
  },
};

/** Batched mode: a review starts from a passing record of the whole test. */
const BATCHED_REVIEW_SCHEMA = {
  ...REVIEW_VERDICT_SCHEMA,
  properties: {
    ...REVIEW_VERDICT_SCHEMA.properties,
    no_passing_record: {
      type: 'boolean',
      description: 'true only when `verify status test` was not ok, so that nothing was reviewed',
    },
  },
};

const INTEGRATION_VERDICT_SCHEMA = {
  type: 'object',
  required: ['verdict', 'findings', 'report'],
  additionalProperties: false,
  properties: {
    verdict: {
      type: 'string',
      enum: ['PASS', 'PASS_WITH_NITS', 'FAIL'],
      description:
        'PASS only if every per-task adversarial check passes, the whole-project suite and E2E pass, the session\'s work is reachable from a real entry point, and no failure is swallowed into a default at a layer boundary.',
    },
    findings: {
      type: 'array',
      description: 'Defects requiring rework. Empty array when PASS; at least one when FAIL.',
      items: {
        type: 'object',
        required: ['task_id', 'severity', 'problem'],
        additionalProperties: false,
        properties: FINDING_PROPERTIES,
      },
    },
    report: {
      type: 'string',
      description:
        'Your full human-readable markdown report (per-task adversarial verification, quality gates, E2E, wiring status, fallback/error-suppression audit, findings).',
    },
  },
};

// The closer's structured result. `status_set` is limited to the three states a
// closer may legitimately leave a task in (it never blocks or cancels a task),
// plus 'unchanged': the closer could not process the task (no handoff access, or
// the status call was never made or failed) and left its status as it found it.
// 'unchanged' always counts as closer_failed. Never an empty string.
const CLOSER_SCHEMA = {
  type: 'object',
  properties: {
    tasks_processed: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          task_id: { type: 'string' },
          criteria_checked: { type: 'array', items: { type: 'integer' } },
          status_set: { type: 'string', enum: ['done', 'review', 'in_progress', 'unchanged'] },
          // Hours logged with handoff_log_time from the developer report's
          // `### Actual time` line. Omitted/0 when the report has no time (not a
          // failure); a failed log_time call goes to ops_failed as op 'log_time'.
          hours_logged: { type: 'number' },
          trace_updated: { type: 'boolean' },
          requirement_ids_linked: { type: 'array', items: { type: 'string' } },
          // True when the closer left the task in `review` because it has no
          // requirement link (handoff_get_task include_orphan answered
          // `orphan: true`). A finished close-out, not a failure: the
          // verifier confirms it on disk and the task goes to `warnings`,
          // not to closer_failed_tasks.
          requirement_link_missing: { type: 'boolean' },
          // dev_isolation only: the closer set `review` and the label
          // awaiting-merge in one call instead of `done`.
          awaiting_merge: { type: 'boolean' },
          // Plan SubItem dev_stage updates applied from update_task's
          // `plan_update_needed` (absent/empty when the task has no plan links).
          plan_updates: {
            type: 'array',
            items: {
              type: 'object',
              properties: {
                doc_id: { type: 'string' },
                stable_id: { type: 'string' },
                dev_stage: { type: 'string' },
                applied: { type: 'boolean' },
              },
              required: ['doc_id', 'stable_id', 'dev_stage', 'applied'],
            },
          },
          // True when update_task's response carried `schedule_stale: true`.
          schedule_stale: { type: 'boolean' },
          // Calls the closer attempted for this task that failed (handoff tool
          // error, CLI non-zero exit, a `failed` op in a trace update).
          ops_failed: {
            type: 'array',
            items: {
              type: 'object',
              properties: { op: { type: 'string' }, error: { type: 'string' } },
              required: ['op', 'error'],
            },
          },
          // Calls the closer could not attempt at all (no handoff tool and no
          // working CLI, or skipped because a prerequisite call failed).
          unexecuted_ops: {
            type: 'array',
            items: {
              type: 'object',
              properties: { op: { type: 'string' }, reason: { type: 'string' } },
              required: ['op', 'reason'],
            },
          },
          notes: { type: 'string' },
        },
        required: ['task_id', 'status_set'],
      },
    },
    warnings: { type: 'array', items: { type: 'string' } },
    error: { type: 'string' },
  },
  required: ['tasks_processed'],
};

// The closer-verifier's structured result: what is on disk for each task, read
// back with handoff_get_task. `checked_indices` are the 0-based done_criteria
// indices whose `checked` is true. `orphan` is the task's `orphan` field
// (include_orphan: true), left out when the server did not return one. A task
// that could not be read is reported with `error` (and status '' /
// checked_indices []), never guessed.
const CLOSER_VERIFIER_SCHEMA = {
  type: 'object',
  properties: {
    tasks: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          task_id: { type: 'string' },
          status: { type: 'string' },
          checked_indices: { type: 'array', items: { type: 'integer' } },
          orphan: { type: 'boolean' },
          // dev_isolation only: whether the labels hold awaiting-merge.
          awaiting_merge: { type: 'boolean' },
          error: { type: 'string' },
        },
        required: ['task_id', 'status', 'checked_indices'],
      },
    },
    error: { type: 'string' },
  },
  required: ['tasks'],
};

// The spec-writer's structured result (Stage 0). Mirrors the output schema in
// agents/session-spec-writer.md.
const SPEC_WRITER_SCHEMA = {
  type: 'object',
  properties: {
    specs_generated: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          stable_id: { type: 'string' },
          layer: { type: 'string', enum: ['basic_spec', 'detailed_spec'] },
          refines: { type: 'string' },
          confidence: { type: 'string', enum: ['high', 'medium', 'low'] },
          summary: { type: 'string' },
        },
        required: ['stable_id', 'layer'],
      },
    },
    scaffolds_created: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          layer: { type: 'string', enum: ['system_test', 'unit_test'] },
          stable_id: { type: 'string' },
          verifies: { type: 'string' },
        },
        required: ['layer', 'stable_id'],
      },
    },
    low_confidence_items: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          stable_id: { type: 'string' },
          reason: { type: 'string' },
        },
        required: ['stable_id'],
      },
    },
    checker_result: {
      type: 'object',
      properties: {
        verdict: { type: 'string', enum: ['PASS', 'FAIL'] },
        issues: { type: 'array', items: { type: 'string' } },
      },
      required: ['verdict'],
    },
    warnings: { type: 'array', items: { type: 'string' } },
    report: { type: 'string' },
  },
  required: ['specs_generated', 'scaffolds_created', 'low_confidence_items', 'checker_result'],
};

// The spec-reconciler's structured result (Stage 3.5). Mirrors the output schema in
// agents/session-spec-reconciler.md.
const SPEC_RECONCILER_SCHEMA = {
  type: 'object',
  properties: {
    mode: { type: 'string', enum: ['audit', 'apply'] },
    reconciled: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          stable_id: { type: 'string' },
          target: { type: 'string' },
          change: { type: 'string' },
          decision_basis: { type: 'string' },
          applied: { type: 'boolean' },
        },
        required: ['stable_id', 'change', 'decision_basis'],
      },
    },
    contract_ambiguities: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          task_id: { type: 'string' },
          stable_id: { type: 'string' },
          location: { type: 'string' },
          detail: { type: 'string' },
        },
        required: ['detail'],
      },
    },
    trace_updates: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          stable_id: { type: 'string' },
          op: { type: 'string' },
          result: { type: 'string' },
        },
        required: ['stable_id', 'op'],
      },
    },
    verification_impacts: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          stable_id: { type: 'string' },
          layer: { type: 'string' },
          reason: { type: 'string' },
        },
        required: ['stable_id', 'reason'],
      },
    },
    warnings: { type: 'array', items: { type: 'string' } },
    report: { type: 'string' },
  },
  required: ['reconciled', 'contract_ambiguities', 'trace_updates', 'verification_impacts'],
};

// ============================================================
// Context injection (fetch-once / inject-many) and per-role effort
// ============================================================
// Depends on resolveProfile/profileStages from the `profile` block above, so it
// must be mirrored after it — see MODULES in scripts/sync-workflow-inline.sh.
// --- BEGIN GENERATED: context-injection (source: lib/context-injection.js) ---
// AUTO-GENERATED — DO NOT EDIT BY HAND.
// Source: plugin-task-loop/workflows/lib/context-injection.js
// Regenerate: ./scripts/sync-workflow-inline.sh

/**
 * The four agent roles session-execute launches. Kept as a frozen tuple so a
 * typo ('auditor') throws at the call site rather than silently inheriting a
 * default.
 */
const ROLES = Object.freeze(['developer', 'tester', 'integration-tester', 'reviewer']);

/**
 * Reasoning effort per (profile, role).
 *
 * Effort used to live in each agent's frontmatter as a flat `effort: high`, so
 * a one-line doc fix under `express` reasoned as hard as an architecture change
 * under `full`. Effort is a property of *how deep this session is*, which only
 * the workflow knows — so the workflow passes it, and the frontmatter no longer
 * pins it.
 *
 * Only the express developer is downgraded. The tester, the integration tester,
 * and the reviewer ARE the adversarial layers: a session that pays for them and
 * then makes them think less has bought nothing. And a profile only reaches them
 * by having decided the work warrants scrutiny.
 *
 * `express` still names an effort for the three layers it never launches. The
 * table is total over ROLES so effortForRole() cannot return undefined; the
 * entries are unreachable, not meaningful.
 *
 * `elite` is high in every role: it is the profile that spends more to get
 * the highest quality, so nothing under it reasons at reduced depth. Its one
 * agent is launched at the `developer` effort; the other three entries keep the
 * table total over ROLES, as under `express`.
 *
 * Every entry names exactly the roles in ROLES. A key outside ROLES could never
 * be read (effortForRole() rejects the role first), so it would only look like
 * configuration. The closer's effort is a constant of the workflow, not a
 * per-profile choice.
 */
const EFFORT_BY_PROFILE_ROLE = Object.freeze({
  express: Object.freeze({
    developer: 'medium',
    tester: 'high',
    'integration-tester': 'high',
    reviewer: 'high',
  }),
  standard: Object.freeze({
    developer: 'high',
    tester: 'high',
    'integration-tester': 'high',
    reviewer: 'high',
  }),
  full: Object.freeze({
    developer: 'high',
    tester: 'high',
    'integration-tester': 'high',
    reviewer: 'high',
  }),
  elite: Object.freeze({
    developer: 'high',
    tester: 'high',
    'integration-tester': 'high',
    reviewer: 'high',
  }),
});

/** Throw on an unrecognized role rather than defaulting silently. */
function assertRole(role) {
  if (!ROLES.includes(role)) {
    throw new Error(
      `session-execute: unknown role ${JSON.stringify(role)}. Expected one of: ${ROLES.join(', ')}.`,
    );
  }
  return role;
}

/**
 * Reasoning effort to pass to `agent({ effort })` for this role under this
 * profile. Throws on an unknown profile (via resolveProfile) or an unknown role.
 */
function effortForRole(profile, role) {
  assertRole(role);
  return EFFORT_BY_PROFILE_ROLE[resolveProfile(profile)][role];
}

/**
 * Read-only handoff tools this role should still fetch for ITSELF.
 *
 * The rule: inject what the caller already knows; let the callee fetch what
 * depends on its own context.
 *
 *   - `handoff_load_context` is the SAME for every agent in the session, so the
 *     manager fetches it once and injects it. No agent calls it.
 *   - `handoff_get_task` returns notes / labels / links / dependencies, and the
 *     manager only passes title / done_criteria / instructions. The developer
 *     would lose the design notes written on the task, so it keeps the call.
 *   - `handoff_memory_query` depends on which files the agent ends up touching,
 *     which is not known until the agent is running. Developer, tester, and the
 *     integration tester keep it; the reviewer keeps it for conventions.
 *   - `handoff_list_tasks` is the reviewer's alone: spotting duplicate or related
 *     work across the whole project is reviewer-specific value, not something a
 *     developer scoped to two tasks needs.
 */
const HANDOFF_TOOLS_BY_ROLE = Object.freeze({
  developer: Object.freeze(['handoff_get_task', 'handoff_memory_query']),
  tester: Object.freeze(['handoff_get_task', 'handoff_memory_query']),
  'integration-tester': Object.freeze(['handoff_get_task', 'handoff_memory_query']),
  reviewer: Object.freeze(['handoff_get_task', 'handoff_memory_query', 'handoff_list_tasks']),
});

/** Why each tool is still worth a round-trip, rendered next to the tool name. */
const HANDOFF_TOOL_PURPOSE = Object.freeze({
  handoff_get_task: 'full task record — notes, labels, links, dependencies (NOT injected below)',
  handoff_memory_query: 'project memory relevant to the files you actually touch',
  handoff_list_tasks: 'cross-task view — spot duplicate or related work',
});

/** Tools this role should call itself. Returns a fresh array; safe to mutate. */
function handoffToolsForRole(role, profile) {
  assertRole(role);
  resolveProfile(profile); // validate, even though the list does not vary by profile yet
  return HANDOFF_TOOLS_BY_ROLE[role].slice();
}

/**
 * The role-specific "Handoff context access" block.
 *
 * Previously all three roles received one identical block naming
 * `handoff_load_context`, `handoff_memory_query`, and `handoff_get_task`. Every
 * agent then paid a ToolSearch + MCP round-trip for `load_context` to read the
 * same bytes the manager had already read. This block names only the calls that
 * role still needs, and says plainly that the rest is already in the prompt.
 *
 * `opts.allowDeferredWiringWrite` is the one write grant this function supports:
 * available to the reviewer on EVERY round, independent of pass/fail, for
 * fixing a documentation gap where a dependent task legitimately owns an
 * apparently-unwired piece but never wrote that down (`session-reviewer.md`'s
 * "Deferred-wiring spec gaps" / Trigger A). It permits exactly
 * `handoff_update_task` and `handoff_doc_save`, and nothing else — it must not
 * be read as opening `handoff_update_session` or general task mutation, which
 * remain the manager's job even when this is set.
 *
 * There is no "final round" write grant. The reviewer never calls
 * `handoff_save_context` / `handoff_memory_save` itself (its execution context
 * is not guaranteed to expose those tools at all) — on the last round, if it is
 * still not passing, the MANAGER reads its `findings[]` and files follow-up
 * tasks instead of failing the session. See `session-reviewer.md`'s
 * "No escalation" section.
 */
function buildHandoffContextSection(role, profile, opts) {
  assertRole(role);
  const resolved = resolveProfile(profile);
  const tools = handoffToolsForRole(role, resolved);
  const allowDeferredWiringWrite = !!(opts && opts.allowDeferredWiringWrite);

  if (allowDeferredWiringWrite && role !== 'reviewer') {
    throw new Error(
      `session-execute: only the reviewer may write handoff state (got role ${JSON.stringify(role)}).`,
    );
  }

  const lines = [
    `## Handoff context access (read-only)`,
    ``,
    `The session context has already been fetched by the manager and injected into this`,
    `prompt (see "Session context" above). Do not call \`handoff_load_context\` — it would`,
    `return what you have already been given.`,
    ``,
    `These calls remain yours to make, because their answer depends on your own work:`,
    ...tools.map((t) => `- \`${t}\` — ${HANDOFF_TOOL_PURPOSE[t]}`),
    ``,
    `Use ToolSearch to load their schemas first.`,
  ];

  if (resolved === 'express' && role === 'developer') {
    lines.push(
      ``,
      `**Profile \`express\`**: this session runs you alone, with no tester and no`,
      `reviewer. Spend your budget on the code and its quality gates — skip any`,
      `lookup that will not change what you write.`,
    );
  }

  if (allowDeferredWiringWrite) {
    lines.push(
      ``,
      `**Writes are permitted this round, but only for:**`,
      `- \`handoff_update_task\` / \`handoff_doc_save\` — ONLY to record a deferred-wiring`,
      `  connection a dependent task already owns but never documented (see`,
      `  "Deferred-wiring spec gaps" in your instructions). Not a general task-editing grant.`,
      ``,
      `Do not touch task or session state beyond what is named above —`,
      `\`handoff_update_task\` outside the deferred-wiring case above, and \`handoff_update_session\` in every case, remain the manager's job.`,
    );
  } else {
    lines.push(
      ``,
      `**Do NOT call any state-modifying handoff tools** (\`handoff_save_context\`,`,
      `\`handoff_update_task\`, \`handoff_update_session\`, \`handoff_memory_save\`, ...).`,
      `State management is the manager's job.`,
    );
  }

  return lines.join('\n');
}

/** Render one bullet, dropping empty trailing fragments so no "undefined" leaks. */
function bullet(parts) {
  const body = parts.filter((p) => typeof p === 'string' && p.trim() !== '').join(' — ');
  return body === '' ? null : `- ${body}`;
}

/**
 * Read an array field from the payload, accepting either the flat shape or the
 * nested one `handoff_load_context` actually returns.
 *
 * The tool puts `decisions` and `handoff_notes` under `previous_session`, while
 * `next_actions` sits at the top level. A manager that forwards the tool's
 * response verbatim — the obvious thing to do — would otherwise have its
 * decisions and notes silently dropped: no error, nothing in the prompt, and no
 * way for the agent to know it is missing them. Read both, top level first.
 */
function pickArray(handoffContext, key) {
  const top = handoffContext[key];
  if (Array.isArray(top)) return top;
  const prev = handoffContext.previous_session;
  if (prev && typeof prev === 'object' && Array.isArray(prev[key])) return prev[key];
  return [];
}

/**
 * Render `context.handoff_context` — the payload the manager fetched once from
 * `handoff_load_context` (plus any memories it chose to pre-fetch).
 *
 * Accepts the raw object shape returned by the MCP tool (nested or flattened) or
 * a pre-formatted string. Keys the agents have no use for (`session_guidance`,
 * `task_summary`, `project`, ...) are ignored rather than dumped into the prompt.
 * Unknown / malformed entries are skipped rather than stringified, so a `null` in
 * an array never reaches an agent as the literal text "null".
 */
function renderHandoffContext(handoffContext) {
  if (handoffContext === undefined || handoffContext === null) return [];
  if (typeof handoffContext === 'string') {
    return handoffContext.trim() === '' ? [] : [handoffContext.trim()];
  }
  if (typeof handoffContext !== 'object') return [];

  const sections = [];

  const decisionLines = pickArray(handoffContext, 'decisions')
    .map((d) => (d && typeof d === 'object' ? bullet([d.decision, d.reason, d.confidence]) : null))
    .filter(Boolean);
  if (decisionLines.length > 0) {
    sections.push(`### Inherited decisions\n${decisionLines.join('\n')}`);
  }

  const noteLines = pickArray(handoffContext, 'handoff_notes')
    .map((n) => (n && typeof n === 'object' ? bullet([n.category, n.note]) : null))
    .filter(Boolean);
  if (noteLines.length > 0) {
    sections.push(`### Handoff notes\n${noteLines.join('\n')}`);
  }

  const actionLines = pickArray(handoffContext, 'next_actions')
    .map((a) => (typeof a === 'string' ? bullet([a]) : null))
    .filter(Boolean);
  if (actionLines.length > 0) {
    sections.push(`### Next actions (from the previous session)\n${actionLines.join('\n')}`);
  }

  const memoryLines = pickArray(handoffContext, 'memories')
    .map((m) => (m && typeof m === 'object' ? bullet([m.title, m.content]) : null))
    .filter(Boolean);
  if (memoryLines.length > 0) {
    sections.push(`### Project memory\n${memoryLines.join('\n')}`);
  }

  return sections;
}

/**
 * The previous session's one-line summary, from wherever the manager put it:
 * an explicit `context.prev_session_summary`, or `previous_session.summary` in a
 * forwarded `handoff_load_context` response.
 */
function pickPrevSessionSummary(ctx) {
  if (typeof ctx.prev_session_summary === 'string' && ctx.prev_session_summary.trim() !== '') {
    return ctx.prev_session_summary.trim();
  }
  const hc = ctx.handoff_context;
  if (hc && typeof hc === 'object') {
    const prev = hc.previous_session;
    if (prev && typeof prev === 'object' && typeof prev.summary === 'string' && prev.summary.trim() !== '') {
      return prev.summary.trim();
    }
  }
  return null;
}

/**
 * The "Session context" block injected into every agent prompt.
 *
 * `prev_session_summary` was declared in the args schema but read by no prompt
 * builder — a dead arg the manager filled in and nobody ever saw. It is rendered
 * here, alongside `design_decisions` and the fetched handoff payload.
 *
 * `branch` is deliberately NOT rendered: the prompt header already states it, and
 * repeating it invites the two to drift.
 */
function buildInjectedContextSection(sessionContext) {
  const ctx = sessionContext && typeof sessionContext === 'object' ? sessionContext : {};
  const sections = [];

  const prevSummary = pickPrevSessionSummary(ctx);
  if (prevSummary) {
    sections.push(`### Previous session summary\n${prevSummary}`);
  }
  if (typeof ctx.design_decisions === 'string' && ctx.design_decisions.trim() !== '') {
    sections.push(`### Design decisions\n${ctx.design_decisions.trim()}`);
  }
  sections.push(...renderHandoffContext(ctx.handoff_context));

  return [`## Session context (already fetched — do not re-fetch)`, ``, sections.join('\n\n') || 'None'].join(
    '\n',
  );
}

// --- END GENERATED: context-injection ---

// ============================================================
// Per-role turn/tool budgets (advisory)
// ============================================================
// --- BEGIN GENERATED: budget (source: lib/budget.js) ---
// AUTO-GENERATED — DO NOT EDIT BY HAND.
// Source: plugin-task-loop/workflows/lib/budget.js
// Regenerate: ./scripts/sync-workflow-inline.sh

/**
 * Per-role default budgets.
 *
 * These are advisory — the prompt tells the agent its limits, but enforcement
 * is via Claude Code's `maxTurns` in agent frontmatter (which plugin subagent
 * frontmatter hooks/mcpServers/permissionMode are ignored by Claude Code).
 *
 * The soft warning fires at 90% of the budget, giving the agent room to wrap
 * up with a structured progress summary. The hard limit at 100% tells it to
 * stop and report what is incomplete.
 */
const DEFAULT_BUDGETS = Object.freeze({
  developer: Object.freeze({
    max_turns: 80,
    max_tool_calls: 200,
    soft_wall_time_s: 900,
  }),
  'integration-tester': Object.freeze({
    max_turns: 60,
    max_tool_calls: 150,
    soft_wall_time_s: 600,
  }),
  reviewer: Object.freeze({
    max_turns: 40,
    max_tool_calls: 100,
    soft_wall_time_s: 600,
  }),
});

/** The three budget-aware roles. */
const BUDGET_ROLES = Object.freeze(['developer', 'integration-tester', 'reviewer']);

/**
 * Validate a single budget field value.
 *
 * `max_turns` and `max_tool_calls` must be positive integers.
 * `soft_wall_time_s` must be a positive number (fractional seconds are fine).
 */
function validateBudgetField(role, field, value) {
  if (field === 'max_turns' || field === 'max_tool_calls') {
    if (typeof value !== 'number' || !Number.isInteger(value) || value < 1) {
      throw new Error(
        `session-execute: budgets.${role}.${field} must be a positive integer (got ${JSON.stringify(value)}).`,
      );
    }
  } else if (field === 'soft_wall_time_s') {
    if (typeof value !== 'number' || value <= 0 || !Number.isFinite(value)) {
      throw new Error(
        `session-execute: budgets.${role}.${field} must be a positive number (got ${JSON.stringify(value)}).`,
      );
    }
  }
}

/**
 * Merge user-supplied budget overrides with defaults.
 *
 * Accepts `undefined`, `null`, or an object keyed by role name. Each role's
 * value is a partial budget — unspecified fields fall back to the default.
 * Unknown role keys are silently ignored (forward compatibility).
 *
 * Returns a deeply frozen budget map: `{ developer, 'integration-tester', reviewer }`.
 */
function resolveBudgets(argsBudgets) {
  const input = argsBudgets && typeof argsBudgets === 'object' ? argsBudgets : {};
  const result = {};

  for (const role of BUDGET_ROLES) {
    const defaults = DEFAULT_BUDGETS[role];
    const overrides = input[role] && typeof input[role] === 'object' ? input[role] : {};
    const merged = {};

    for (const field of ['max_turns', 'max_tool_calls', 'soft_wall_time_s']) {
      if (field in overrides) {
        validateBudgetField(role, field, overrides[field]);
        merged[field] = overrides[field];
      } else {
        merged[field] = defaults[field];
      }
    }

    result[role] = Object.freeze(merged);
  }

  return Object.freeze(result);
}

/**
 * Render the "## Budget" prompt section an agent sees.
 *
 * Soft warnings at 90% of the budget value. The section tells the agent to
 * report progress when approaching the limit rather than rushing to finish.
 *
 * @param {string} role — one of BUDGET_ROLES
 * @param {{ max_turns: number, max_tool_calls: number, soft_wall_time_s: number }} budget
 * @returns {string}
 */
function buildBudgetSection(role, budget) {
  const softTurns = Math.floor(budget.max_turns * 0.9);
  const softToolCalls = Math.floor(budget.max_tool_calls * 0.9);
  const wallMinutes = Math.round(budget.soft_wall_time_s / 60);

  return [
    `## Budget`,
    `- Max turns: ${budget.max_turns} (soft warning at ${softTurns})`,
    `- Max tool calls: ${budget.max_tool_calls} (soft warning at ${softToolCalls})`,
    `- Soft wall time: ${wallMinutes} min`,
    ``,
    `When approaching your budget limit (soft warning), include in your response:`,
    `1. Current progress summary (what's done, what's remaining)`,
    `2. Time/resource breakdown (turns used, tool calls made)`,
    `3. If you cannot finish within budget: state what's incomplete and why`,
    ``,
    `Do NOT rush to finish — quality over speed. The coordinator will decide`,
    `whether to continue, split, or stop.`,
  ].join('\n');
}

/**
 * Check whether consumed resources have reached a warning threshold.
 *
 * Returns `null` if below 90% on all dimensions, otherwise a warning object
 * with the highest-utilization dimension.
 *
 * @param {{ turns: number, tool_calls: number }} consumed
 * @param {{ max_turns: number, max_tool_calls: number, soft_wall_time_s: number }} budget
 * @returns {null | { level: 'soft'|'hard', dimension: string, utilization: number, consumed: object, budget: object }}
 */
function checkBudgetWarning(consumed, budget) {
  const turnsUtil = consumed.turns / budget.max_turns;
  const toolCallsUtil = consumed.tool_calls / budget.max_tool_calls;

  // Pick the dimension with the highest utilization
  let maxUtil = turnsUtil;
  let maxDim = 'turns';
  if (toolCallsUtil > maxUtil) {
    maxUtil = toolCallsUtil;
    maxDim = 'tool_calls';
  }

  if (maxUtil < 0.9) return null;

  return {
    level: maxUtil >= 1 ? 'hard' : 'soft',
    dimension: maxDim,
    utilization: maxUtil,
    consumed,
    budget,
  };
}

// --- END GENERATED: budget ---

const RESOLVED_BUDGETS = budgets !== undefined ? resolveBudgets(budgets) : null;

// ============================================================
// Gate ledger — per-round stage verdict history
// ============================================================
// --- BEGIN GENERATED: gate-ledger (source: lib/gate-ledger.js) ---
// AUTO-GENERATED — DO NOT EDIT BY HAND.
// Source: plugin-task-loop/workflows/lib/gate-ledger.js
// Regenerate: ./scripts/sync-workflow-inline.sh

/**
 * Create a gate ledger that records per-round stage verdicts.
 *
 * The ledger is *informational* — it does NOT skip agent launches (agents are
 * full roles with broad mandates, not individual commands). Green results from
 * unchanged rounds can be flagged as reusable in rework prompts; failed/timeout/
 * cancelled/unknown results are never reused.
 *
 * Key: `{ round, stage, devsToLaunch }` — NOT content hash (LLM-computed hashes
 * have hallucination risk).
 *
 * @returns {{ record, lookup, previousRoundVerdict, entries, stats }}
 */
function createGateLedger() {
  const _entries = [];

  /**
   * Verdicts that count as "green" (reusable).
   * FAIL / ERROR / unknown are never reusable.
   */
  const GREEN_VERDICTS = new Set(['PASS', 'PASS_WITH_NITS', 'APPROVE']);

  return {
    /**
     * Record a stage verdict.
     *
     * @param {object} entry
     * @param {number} entry.round - positive integer, the main-loop round
     * @param {string} entry.stage - 'test' or 'review'
     * @param {string} entry.role - agent role (e.g. 'integration-tester', 'reviewer')
     * @param {string} entry.verdict - normalized verdict (PASS, FAIL, APPROVE, etc.)
     * @param {string[]} entry.devsToLaunch - developer labels that ran this round
     * @param {number} entry.agentSeq - telemetry sequence number
     * @param {number} entry.elapsed_ms - wall-clock milliseconds
     */
    record({ round, stage, role, verdict, devsToLaunch, agentSeq, elapsed_ms }) {
      if (round === undefined || round === null) {
        throw new Error('gate-ledger: round is required');
      }
      if (typeof round !== 'number' || !Number.isInteger(round) || round < 1) {
        throw new Error('gate-ledger: round must be a positive integer');
      }
      if (!stage) {
        throw new Error('gate-ledger: stage is required');
      }
      if (verdict === undefined || verdict === null) {
        throw new Error('gate-ledger: verdict is required');
      }

      _entries.push(Object.freeze({
        round,
        stage,
        role: role || null,
        verdict,
        devsToLaunch: Array.isArray(devsToLaunch) ? [...devsToLaunch] : [],
        agentSeq: typeof agentSeq === 'number' ? agentSeq : null,
        elapsed_ms: typeof elapsed_ms === 'number' ? elapsed_ms : null,
      }));
    },

    /**
     * Look up the recorded verdict for a given round+stage.
     *
     * @param {{ round: number, stage: string }} key
     * @returns {object|null} The entry, or null if not found.
     */
    lookup({ round, stage }) {
      for (let i = _entries.length - 1; i >= 0; i--) {
        const e = _entries[i];
        if (e.round === round && e.stage === stage) return e;
      }
      return null;
    },

    /**
     * Get the previous round's verdict for a given stage.
     *
     * Finds the latest recorded round for the stage, then returns the verdict
     * of the round before it. Returns null if there is only one round (or none).
     *
     * @param {string} stage
     * @returns {string|null} The verdict, or null.
     */
    previousRoundVerdict(stage) {
      // Collect all rounds for this stage, in order
      const roundsForStage = [];
      for (const e of _entries) {
        if (e.stage === stage) roundsForStage.push(e);
      }
      if (roundsForStage.length < 2) return null;

      // Sort by round descending, take the second
      roundsForStage.sort((a, b) => b.round - a.round);
      return roundsForStage[1].verdict;
    },

    /**
     * All entries (defensive copy).
     * @returns {object[]}
     */
    entries() {
      return [..._entries];
    },

    /**
     * Summary statistics.
     *
     * @returns {{ total_entries: number, rounds_run: number, stages_per_round: object, reusable_greens: number }}
     */
    stats() {
      const roundSet = new Set();
      /** @type {Record<number, number>} */
      const stagesPerRound = {};

      for (const e of _entries) {
        roundSet.add(e.round);
        stagesPerRound[e.round] = (stagesPerRound[e.round] || 0) + 1;
      }

      // A green entry is reusable if:
      //   1. Its verdict is in GREEN_VERDICTS
      //   2. No subsequent round for the same stage had a different devsToLaunch
      //      (meaning rework changed the scope, invalidating the earlier result)
      let reusableGreens = 0;
      for (const e of _entries) {
        if (!GREEN_VERDICTS.has(e.verdict)) continue;

        // Check if any later round for the same stage exists with different devs
        const laterRounds = _entries.filter(
          (other) => other.stage === e.stage && other.round > e.round,
        );
        if (laterRounds.length === 0) {
          // No subsequent round — this green is still valid
          reusableGreens++;
        }
        // If there is a later round, the earlier green is stale (invalidated by rework)
      }

      return {
        total_entries: _entries.length,
        rounds_run: roundSet.size,
        stages_per_round: stagesPerRound,
        reusable_greens: reusableGreens,
      };
    },
  };
}

// --- END GENERATED: gate-ledger ---

const gateLedger = createGateLedger();

// ============================================================
// Independent work groups (pipeline unit)
// ============================================================
// Self-contained: pure union-find over the assignment arrays.
// --- BEGIN GENERATED: task-graph (source: lib/task-graph.js) ---
// AUTO-GENERATED — DO NOT EDIT BY HAND.
// Source: plugin-task-loop/workflows/lib/task-graph.js
// Regenerate: ./scripts/sync-workflow-inline.sh

/**
 * Partition a session's assignments into groups that can run INDEPENDENTLY.
 *
 * The implement and test stages used to be two `parallel()` barriers: every
 * developer had to finish before any tester started, so the round cost
 * `max(dev) + max(tester)` even though tester X only ever reads the reports of
 * the developers who own X's tasks (see buildTestPrompt / devReportByTask).
 *
 * A group is a connected component of the bipartite graph
 *
 *     developer --owns--> task <--verifies-- tester
 *
 * Within a group the dependency is real: a tester covering t1 and t3 cannot
 * start until BOTH owners of t1 and t3 have reported. Across groups there is no
 * edge at all, so group 2's tester may run while group 1's developer is still
 * working. Pipelining the groups turns the round's makespan from
 * `max(dev) + max(tester)` into `max(dev_g + tester_g)`, which is strictly
 * smaller whenever the slowest developer and the slowest tester sit in
 * different groups.
 *
 * THE "never slower" GUARANTEE HAS A PRECONDITION: enough concurrency slots to
 * run every group's developer at once, i.e. `group count <= the runtime's
 * concurrent-agent cap` (currently `min(16, cores - 2)`). A session is 1-5 tasks
 * (see commands/session-loop.md), so this holds on any machine with >= 4 cores
 * and the guarantee is unconditional in practice.
 *
 * Past the cap it does NOT hold, under any admission order. A tester that
 * becomes ready takes the next free slot; the barrier schedule would have spent
 * that slot on a developer, because it admits every developer before any tester.
 * The critical path grows. Measured by driving the real workflow file through a
 * semaphore at `cap=2, groups=3`, FIFO admission regressed on 3 of 4 sampled
 * duration sets (e.g. 496ms barrier -> 524ms pipeline); over 4k random draws the
 * model regresses in ~5% of cases under FIFO and ~31% if a ready tester is
 * admitted ahead of a queued developer.
 *
 * So: keep `groups <= cap`. A session that fans out wider silently leaves the
 * regime where pipelining is free. Both regimes are pinned in task-graph.test.js
 * so this comment cannot rot.
 *
 * Components are found with union-find over three node kinds — `dev:<i>`,
 * `test:<i>`, `task:<id>` — so a task shared by two developers correctly fuses
 * their groups rather than duplicating work.
 *
 * Ordering contract: groups come back sorted by their lowest developer index
 * (then by their lowest tester index, for dev-less groups). Callers rebuild the
 * flat `devResults` / `testResults` arrays by assignment index, so the *group*
 * order never leaks into a result array — but a stable order keeps logs and the
 * progress display deterministic.
 *
 * @param {Array<{tasks: string[]}>} devAssignments
 * @param {Array<{task_ids: string[]}>} testAssignments  (empty/absent under express)
 * @returns {Array<{devs: number[], testers: number[]}>} indices into the inputs
 */
function buildWorkGroups(devAssignments, testAssignments) {
  const devs = Array.isArray(devAssignments) ? devAssignments : [];
  const testers = Array.isArray(testAssignments) ? testAssignments : [];

  const parent = new Map();
  const add = (x) => {
    if (!parent.has(x)) parent.set(x, x);
  };
  const find = (x) => {
    let root = x;
    while (parent.get(root) !== root) root = parent.get(root);
    // Path compression: keeps repeated finds flat on wide sessions.
    while (parent.get(x) !== root) {
      const next = parent.get(x);
      parent.set(x, root);
      x = next;
    }
    return root;
  };
  const union = (a, b) => {
    add(a);
    add(b);
    const ra = find(a);
    const rb = find(b);
    if (ra !== rb) parent.set(ra, rb);
  };

  // A developer or tester with no tasks still forms its own singleton group; it
  // must not silently vanish from the pipeline (it would never be launched, and
  // its slot in devResults/testResults would stay `undefined` — which
  // allDevelopersReported() reads as a crash).
  devs.forEach((d, i) => {
    add(`dev:${i}`);
    for (const t of d.tasks || []) union(`dev:${i}`, `task:${t}`);
  });
  testers.forEach((s, i) => {
    add(`test:${i}`);
    for (const t of s.task_ids || []) union(`test:${i}`, `task:${t}`);
  });

  const byRoot = new Map();
  const slot = (root) => {
    if (!byRoot.has(root)) byRoot.set(root, { devs: [], testers: [] });
    return byRoot.get(root);
  };
  devs.forEach((_, i) => slot(find(`dev:${i}`)).devs.push(i));
  testers.forEach((_, i) => slot(find(`test:${i}`)).testers.push(i));

  // A tester whose task IDs no developer owns lands in a dev-less group. That is
  // preserved, not repaired: it is exactly what the pre-pipeline code did (the
  // tester ran and was handed "No developer reports available"), and silently
  // dropping or re-homing it would hide the manager's assignment mistake.
  const groups = [...byRoot.values()];
  const rank = (g) => (g.devs.length > 0 ? g.devs[0] : devs.length + g.testers[0]);
  groups.sort((a, b) => rank(a) - rank(b));
  return groups;
}

// --- END GENERATED: task-graph ---

// Pure comparison of the closer's claims with the state read back from disk.
// --- BEGIN GENERATED: closer-verify (source: lib/closer-verify.js) ---
// AUTO-GENERATED — DO NOT EDIT BY HAND.
// Source: plugin-task-loop/workflows/lib/closer-verify.js
// Regenerate: ./scripts/sync-workflow-inline.sh

/**
 * What is wrong with the merge state of one claim when the developers worked in
 * worktrees of their own (SPEC-RMAP-017), or `null`. A task whose branch is not
 * merged must not be `done` and, in `review`, carries the label
 * `awaiting-merge`; a merged task carries no such label.
 */
function mergeWaitMismatch(claim, claimedStatus, observed, unmerged) {
  const wrong = (message) => ({ kind: 'awaiting_merge', message });
  const claimed = claim.awaiting_merge === true;
  if (!unmerged) {
    if (claimed) return wrong('label awaiting-merge claimed for a task whose branch is merged');
    return observed.awaiting_merge === true ? wrong('the branch is merged but the task still carries the label awaiting-merge') : null;
  }
  if (claimedStatus === 'done') {
    return wrong('status done: a task of an unmerged branch must not be done before the merge');
  }
  if (claimed && claimedStatus !== 'review') {
    return wrong(`label awaiting-merge claimed but status_set is ${claimedStatus === null ? 'not set' : claimedStatus} (expected review)`);
  }
  if (claimedStatus !== 'review') return null;
  if (!claimed) return wrong('the branch is not merged, so a task left in review needs the label awaiting-merge');
  if (typeof observed.awaiting_merge !== 'boolean') {
    return { kind: 'unverified', message: 'the label awaiting-merge could not be read back from disk (no awaiting_merge value)' };
  }
  return observed.awaiting_merge ? null : wrong('label awaiting-merge claimed but not on disk');
}

/**
 * Compare the closer's self-report with the state read back from disk.
 *
 * The workflow cannot read a task itself (no MCP access, only agent()), so a
 * read-only verifier agent returns one observation per task and this pure
 * function does the comparison deterministically.
 *
 * Compared, per claim:
 *  - `status_set` against the on-disk status (skipped when absent or
 *    'unchanged': that claim already counts as closer_failed);
 *  - every index in `criteria_checked` must be checked on disk. Criteria that
 *    are checked on disk but not claimed are NOT a mismatch.
 *
 *  - the requirement-link rule: the closer leaves a task with no requirement
 *    link in `review` and says so with `requirement_link_missing: true`; the
 *    verifier reads the task's `orphan` value back (`handoff_get_task` with
 *    `include_orphan`). A missing-link claim needs `status_set: 'review'` and
 *    `orphan: true` on disk — a task that is not an orphan was left in review
 *    for nothing — and a claim that cannot be confirmed (no boolean `orphan`)
 *    is 'unverified'. The other way round, a task claimed `done` that is an
 *    orphan on disk broke the rule. An `orphan` the verifier did not report
 *    (a server without that field) is held against nothing but a missing-link
 *    claim. A task left in `review` for any other reason is not judged here.
 *
 * A claim with something checkable but no usable observation (missing, an
 * `error`, or no `status`) is 'unverified' — the check fails closed instead of
 * passing silently.
 *
 * With `options.unmerged` (the task ids whose branch is not merged, when the
 * developers worked in their own worktrees) the claims are also judged by
 * `mergeWaitMismatch`; without it nothing about the label is compared.
 *
 * @param {Array<{task_id: string, status_set?: string, criteria_checked?: number[],
 *   requirement_link_missing?: boolean, awaiting_merge?: boolean}>} claims
 *   the closer's `tasks_processed` entries
 * @param {Array<{task_id: string, status?: string, checked_indices?: number[], orphan?: boolean,
 *   awaiting_merge?: boolean, error?: string}>|null} observed
 *   what the verifier read back from disk
 * @param {{unmerged?: string[]|null}} [options]
 * @returns {Array<{task_id: string, kind: 'status'|'criterion'|'requirement_link'|'awaiting_merge'|'unverified',
 *   message: string, expected?: string, actual?: string, index?: number}>}
 */
function compareCloserClaimsWithDisk(claims, observed, options) {
  const unmergedIds = options && Array.isArray(options.unmerged) ? options.unmerged : null;
  const byTask = new Map();
  if (Array.isArray(observed)) {
    for (const o of observed) {
      if (o && typeof o === 'object' && typeof o.task_id === 'string') byTask.set(o.task_id, o);
    }
  }
  const mismatches = [];
  for (const claim of Array.isArray(claims) ? claims : []) {
    const id = claim.task_id;
    const claimedStatus =
      typeof claim.status_set === 'string' && claim.status_set !== '' && claim.status_set !== 'unchanged'
        ? claim.status_set
        : null;
    const claimedIndices = Array.isArray(claim.criteria_checked) ? claim.criteria_checked : [];
    if (claimedStatus === null && claimedIndices.length === 0) continue;

    const o = byTask.get(id);
    const readable = o && !o.error && typeof o.status === 'string' && o.status !== '';
    if (!readable) {
      const why = o && o.error ? `: ${o.error}` : '';
      mismatches.push({
        task_id: id,
        kind: 'unverified',
        message: `could not be read back from disk${why}`,
      });
      continue;
    }
    if (claimedStatus !== null && claimedStatus !== o.status) {
      mismatches.push({
        task_id: id,
        kind: 'status',
        expected: claimedStatus,
        actual: o.status,
        message: `status expected ${claimedStatus} got ${o.status}`,
      });
    }
    const checkedOnDisk = new Set(Array.isArray(o.checked_indices) ? o.checked_indices : []);
    for (const index of claimedIndices) {
      if (checkedOnDisk.has(index)) continue;
      mismatches.push({
        task_id: id,
        kind: 'criterion',
        index,
        message: `criterion index ${index} claimed checked but unchecked on disk`,
      });
    }
    if (unmergedIds) {
      const problem = mergeWaitMismatch(claim, claimedStatus, o, unmergedIds.includes(id));
      if (problem) mismatches.push({ task_id: id, ...problem });
    }
    // The requirement-link rule: at most one finding per task.
    if (claim.requirement_link_missing === true) {
      if (claimedStatus !== 'review') {
        mismatches.push({
          task_id: id,
          kind: 'requirement_link',
          message: `requirement link missing but status_set is ${claimedStatus === null ? 'not set' : claimedStatus} (expected review)`,
        });
      } else if (typeof o.orphan !== 'boolean') {
        mismatches.push({
          task_id: id,
          kind: 'unverified',
          message: 'requirement-link claim could not be read back from disk (no orphan value)',
        });
      } else if (o.orphan === false) {
        mismatches.push({
          task_id: id,
          kind: 'requirement_link',
          message: 'left in review for a missing requirement link, but the task is not an orphan on disk',
        });
      }
    } else if (claimedStatus === 'done' && o.orphan === true) {
      mismatches.push({
        task_id: id,
        kind: 'requirement_link',
        message: 'status done but the task has no requirement link on disk (expected review)',
      });
    }
  }
  return mismatches;
}

// --- END GENERATED: closer-verify ---

// --- BEGIN GENERATED: merge-stage (source: lib/merge-stage.js) ---
// AUTO-GENERATED — DO NOT EDIT BY HAND.
// Source: plugin-task-loop/workflows/lib/merge-stage.js
// Regenerate: ./scripts/sync-workflow-inline.sh

/** The only value of `args.dev_isolation`. */
const DEV_ISOLATION_WORKTREE = 'worktree';

/** The verdicts of `handoff-mcp verify isolation`, the values of `args.isolation_check`. */
const ISOLATION_VERDICTS = ['shared', 'separate', 'unverified'];

/** Refusals of `handoff_worktree_merge` that the developer of the branch can fix. */
const DEVELOPER_REFUSALS = ['conflict', 'branch_uncommitted', 'commit_missing'];

const MERGE_SCHEMA = {
  type: 'object',
  properties: {
    results: {
      type: 'array',
      description: 'One entry per branch, in the order they were merged',
      items: {
        type: 'object',
        properties: {
          branch: { type: 'string' },
          status: { type: 'string', enum: ['merged', 'already_merged', 'refused', 'error'] },
          reason: { type: 'string' },
          files: { type: 'array', items: { type: 'string' } },
          message: { type: 'string' },
          before: { type: 'string' },
          after: { type: 'string' },
          worktree_removed: { type: 'boolean' },
          kept_files: { type: 'array', items: { type: 'string' } },
        },
        required: ['branch', 'status'],
      },
    },
    error: { type: 'string', description: 'Set when the branches could not be tried at all' },
  },
  required: ['results'],
};

const isCommit = (value) => typeof value === 'string' && /^[0-9a-f]{7,64}$/i.test(value);

/** A branch name that cannot be read as an option or split into two words. */
const isBranchName = (value) => typeof value === 'string' && /^[^\s-][^\s]*$/.test(value);

/**
 * Read the isolation arguments (SPEC-RMAP-017): `null` without `dev_isolation`
 * (nothing changes then), else `{ baseSha, into, allowDefaultBranch }`. Any
 * unknown or incomplete value throws before an agent is launched.
 */
function resolveIsolation(args, sessionBranch) {
  const value = args.dev_isolation;
  if (value === undefined || value === null || value === '') return null;
  const fail = (message) => {
    throw new Error(`session-execute: ${message}`);
  };
  if (value !== DEV_ISOLATION_WORKTREE) {
    fail(`unknown dev_isolation ${JSON.stringify(value)}. Expected ${DEV_ISOLATION_WORKTREE}, or omit it.`);
  }
  if (!isCommit(args.base_sha)) {
    fail(`dev_isolation needs base_sha, the commit of the integration branch at the start (\`git rev-parse HEAD\`); got ${JSON.stringify(args.base_sha)}.`);
  }
  const into = args.integration_branch || sessionBranch;
  if (!isBranchName(into)) {
    fail(`dev_isolation needs the branch to merge into: integration_branch or context.branch; got ${JSON.stringify(into)}.`);
  }
  const allow = args.allow_default_branch;
  if (allow !== undefined && allow !== null && typeof allow !== 'boolean') {
    fail(`allow_default_branch must be true or false, got ${JSON.stringify(allow)}.`);
  }
  return { baseSha: args.base_sha, into, allowDefaultBranch: allow === true };
}

/** One reason of `verify isolation` (`{ source, detail, path }`) as one line. */
function reasonLine(reason) {
  if (typeof reason === 'string') return reason;
  const { source, detail, path } = reason || {};
  const text = [source, detail].filter(Boolean).join(': ');
  if (!text && !path) return JSON.stringify(reason);
  return [text, path ? `(${path})` : ''].filter(Boolean).join(' ');
}

/**
 * Read `args.isolation_check`, what `handoff-mcp verify isolation` answered:
 * `null` when not given, else `{ verdict, reasons }` with one line per reason.
 * Anything else throws before an agent is launched.
 */
function resolveIsolationCheck(args) {
  const check = args.isolation_check;
  if (check === undefined || check === null) return null;
  const fail = (message) => {
    throw new Error(`session-execute: ${message}`);
  };
  const valid = `${ISOLATION_VERDICTS.slice(0, -1).join(', ')} or ${ISOLATION_VERDICTS[ISOLATION_VERDICTS.length - 1]}`;
  if (typeof check !== 'object' || Array.isArray(check)) {
    fail(`isolation_check must be an object { verdict, reasons } with the verdict ${valid}, got ${JSON.stringify(check)}. Pass what \`handoff-mcp verify isolation\` answered, or omit it.`);
  }
  if (!ISOLATION_VERDICTS.includes(check.verdict)) {
    fail(`unknown isolation_check.verdict ${JSON.stringify(check.verdict)}. Expected ${valid} (the answer of \`handoff-mcp verify isolation\`), or omit isolation_check.`);
  }
  const reasons = check.reasons === undefined || check.reasons === null ? [] : check.reasons;
  if (!Array.isArray(reasons)) fail(`isolation_check.reasons must be an array, got ${JSON.stringify(reasons)}.`);
  return { verdict: check.verdict, reasons: reasons.map(reasonLine) };
}

/**
 * Decide from the check whether the worktrees of `isolation` (as
 * `resolveIsolation` gives it) are used: `{ worktrees, verdict, warnings }`.
 * `worktrees` is null for a shared output place; `verdict` is what the result
 * reports, null without `dev_isolation`. No check counts as unverified.
 */
function applyIsolationCheck(isolation, check) {
  if (!isolation) return { worktrees: null, verdict: null, warnings: [] };
  const verdict = check ? check.verdict : 'unverified';
  const reasons = check ? check.reasons.join('; ') : '';
  if (verdict === 'shared') {
    return {
      worktrees: null,
      verdict,
      warnings: [
        `isolation: shared — the worktrees were not used: the developers ran one at a time, in order, in the current working tree. Reasons: ${reasons || 'no reason was given'}`,
      ],
    };
  }
  const warnings =
    verdict === 'unverified'
      ? [
          `isolation: unverified — the developers worked side by side in worktrees, and it is not confirmed that their build outputs are apart.${reasons ? ` Reasons: ${reasons}` : ''}`,
        ]
      : [];
  return { worktrees: isolation, verdict, warnings };
}

/**
 * The `### Worktree` section of a developer report: `{ branch, commit }`, with
 * `branch: null` for `none`, or `undefined` when there is no usable section.
 */
function parseWorktreeSection(report) {
  if (typeof report !== 'string') return undefined;
  const lines = report.split('\n');
  const start = lines.findIndex((line) => /^#{2,4}\s+Worktree\s*$/.test(line));
  if (start < 0) return undefined;
  const values = {};
  for (const line of lines.slice(start + 1)) {
    if (/^#{1,6}\s/.test(line)) break;
    const match = line.match(/^\s*-\s*(branch|commit)\s*:\s*(.*?)\s*$/);
    if (match) values[match[1]] = match[2].replace(/^`(.*)`$/, '$1');
  }
  if (values.branch === 'none') return { branch: null, commit: null };
  if (!isBranchName(values.branch)) return undefined;
  return { branch: values.branch, commit: isCommit(values.commit) ? values.commit : null };
}

/**
 * What the merge stage knows over the rounds: the commit the next developers
 * start from, and per developer the branches not merged yet (oldest first).
 */
function createMergeState(developers, baseSha) {
  return {
    head: baseSha,
    devs: Array.from({ length: developers }, () => ({ pending: [], unreported: false })),
  };
}

/**
 * Take over the branches the developers `devIndexes` reported; `reports[i]` is
 * the report of developer `i`. Returns a failure per developer that reported
 * none.
 */
function recordBranches(state, devIndexes, reports) {
  const failures = [];
  for (const dev of devIndexes) {
    const section = parseWorktreeSection(reports[dev]);
    const entry = state.devs[dev];
    entry.unreported = section === undefined;
    if (section === undefined) {
      failures.push({ dev, branch: null, reason: 'no_branch_reported', files: [], message: '', developer: true });
    } else if (section.branch !== null) {
      const known = entry.pending.find((p) => p.branch === section.branch);
      if (known) known.commit = section.commit;
      else entry.pending.push({ branch: section.branch, commit: section.commit, reason: null, files: [] });
    }
  }
  return failures;
}

/** The branches to merge, the newest of each developer first: it holds the older ones it took over. */
function pendingBranches(state) {
  return state.devs.flatMap((d, dev) => d.pending.map((p) => ({ dev, branch: p.branch, commit: p.commit })).reverse());
}

/**
 * Apply the merger's answers. Returns the failures, one per branch that is
 * still unmerged; `developer` says whether its developer can fix it.
 */
function foldMergeResult(state, result) {
  const answers = result && Array.isArray(result.results) ? result.results.filter(Boolean) : [];
  const failures = [];
  for (const { dev, branch } of pendingBranches(state)) {
    const answer = answers.find((a) => a.branch === branch);
    const entry = state.devs[dev];
    if (answer && (answer.status === 'merged' || answer.status === 'already_merged')) {
      entry.pending = entry.pending.filter((p) => p.branch !== branch);
      continue;
    }
    let reason = 'not_reported';
    if (answer) reason = answer.status === 'refused' ? answer.reason || 'refused' : 'merge_error';
    const files = answer && Array.isArray(answer.files) ? answer.files : [];
    Object.assign(entry.pending.find((p) => p.branch === branch), { reason, files });
    failures.push({
      dev,
      branch,
      reason,
      files,
      message: (answer && answer.message) || '',
      developer: reason === 'merge_error' || DEVELOPER_REFUSALS.includes(reason),
    });
  }
  const head = [...answers].reverse().find((a) => isCommit(a.after));
  if (head) state.head = head.after;
  return failures;
}

/** The tasks whose work is not (all) in the integration branch. */
function unmergedTasks(state, assignments) {
  return state.devs.flatMap((d, dev) => {
    if (!d.unreported && d.pending.length === 0) return [];
    const last = d.pending[d.pending.length - 1];
    const reason = d.unreported ? 'no_branch_reported' : last.reason || 'not_merged';
    const files = d.unreported ? [] : last.files;
    const branches = d.pending.map((p) => p.branch);
    return assignments[dev].tasks.map((task_id) => ({ task_id, branches, reason, files }));
  });
}

/** Rework notes per task id for the failures a developer can fix. */
function unmergedReworkNotes(failures, assignments, round) {
  const notes = new Map();
  for (const failure of failures) {
    if (!failure.developer) continue;
    let text;
    if (failure.reason === 'no_branch_reported') {
      text =
        'Your report had no readable `### Worktree` section, so your work could not be merged. ' +
        'Commit it and report your branch and commit under `### Worktree`.';
    } else {
      const files = failure.files.length > 0 ? `\nFiles: ${failure.files.join(', ')}` : '';
      text = `Your branch ${failure.branch} was not merged (${failure.reason}). ${failure.message}${files}`;
    }
    const note = `[Merge feedback, round ${round}]\n${text}`;
    for (const taskId of assignments[failure.dev].tasks) {
      notes.set(taskId, notes.has(taskId) ? `${notes.get(taskId)}\n${note}` : note);
    }
  }
  return notes;
}

/** The part of the developer prompt for a worktree of its own. */
function buildIsolationSection({ baseSha, into, previous }) {
  const steps = [
    `Before any change, check your starting point: \`test "$(git rev-parse HEAD)" = "$(git rev-parse ${baseSha})"\`. When it fails (your worktree started from another commit, older or newer: what it holds beyond this one must not be merged), go over to the right one with \`git switch --no-overwrite-ignore -c "$(git branch --show-current)-at-base" ${baseSha}\` and work there. Then remove the empty branch you left with \`git branch -d <its name>\`; when Git refuses, leave it and say so in your report.`,
    ...(previous.length > 0
      ? [
          `Take your earlier work that is not merged yet into your branch: ${previous.map((b) => `\`git merge --no-ff ${b}\``).join(', ')}. Resolve the conflicts, keeping what both sides intend, and commit. When the feedback says uncommitted files are left in the worktree of an earlier branch, first commit there what belongs to it (\`git -C <that worktree> add <files>\`, then \`git -C <that worktree> commit\`).`,
        ]
      : []),
    `Commit your work on your own branch once your tests pass (this replaces "Do not commit"). Add your files by name, never \`.handoff\`; hooks run, never bypass them.`,
    `Never push, never merge into ${into}, and never run \`git worktree remove\`, \`git reset --hard\` or \`git stash\`: after all developers finished, the workflow merges your branch.`,
    `End your report with this section (\`- branch: none\` when you changed no file):\n### Worktree\n- branch: <output of \`git branch --show-current\`>\n- commit: <output of \`git rev-parse HEAD\`>`,
  ];
  return [
    `## Your own git worktree (dev_isolation: worktree)`,
    `Other developers work in worktrees of their own at the same time. Only committed files are here (and what \`.worktreeinclude\` names): install or build what you need inside your worktree.`,
    ...steps.map((step, i) => `${i + 1}. ${step}`),
  ].join('\n');
}

/** The part of the developer prompt when a shared output place keeps the developers in one tree. */
function buildSharedTreeSection() {
  return [
    `## Shared working tree`,
    `The developers of this session run one at a time in this working tree: it holds the uncommitted changes of the developers who ran before you (in a rework round, of all of them). Build on them; never revert, stash, overwrite or delete them.`,
  ].join('\n');
}

/** The prompt of the session-merger; `branches` as `pendingBranches` gives them. */
function buildMergePrompt({ into, allowDefaultBranch, branches }) {
  const allow = allowDefaultBranch ? ', allow_default_branch=true' : '';
  return [
    `You are a session-merger. Merge the branches of the developers into \`${into}\`, one at a time, in this order, and call the tool for every one of them also when an earlier one was refused:`,
    ...branches.map(
      ({ branch, commit }, i) =>
        `${i + 1}. handoff_worktree_merge(branch="${branch}", into="${into}"${commit ? `, commit="${commit}"` : ''}${allow})`,
    ),
    ``,
    `Without the MCP tool use the CLI: \`handoff-mcp worktree merge --branch <branch> --into ${into} --commit <commit>${allowDefaultBranch ? ' --allow-default-branch' : ''} --project-dir .\`.`,
    allowDefaultBranch
      ? `The user approved merging into this default branch for this session.`
      : `Do not pass allow_default_branch: the user has not approved a merge into a default branch.`,
    `This tool is your only write operation: never run git merge, git worktree remove, git branch -d, git reset, git stash, git checkout or git push, and never edit, move or delete a file. A refusal is an answer to report, not something to work around.`,
    `When a call timed out or gave no answer, or was refused with in_progress because another merge is running, make the same call again until it answers: with \`commit\` a branch that was merged meanwhile answers already_merged.`,
    `Report one result per branch from the tool's answer: branch, status, reason, files, message, before, after, worktree_removed (cleanup.removed) and kept_files (cleanup.kept_files). When a call fails, report status "error" with the error text as message.`,
  ].join('\n');
}

/** What the tester and the reviewer are told about the merged tree. */
function buildMergedWorkSection({ into, head, mergedIds, unmerged }) {
  return [
    `## Merged developer work (dev_isolation: worktree)`,
    `The developers' branches were merged into ${into} (HEAD ${head}); the primary working tree holds the merged result. Verify that tree.`,
    `Merged tasks: ${mergedIds.join(', ') || 'none'}.`,
    ...(unmerged.length > 0
      ? [
          `Not merged, so not in this tree: do not verify these or report findings for them.`,
          ...unmerged.map((u) => `- ${u.task_id} (${u.reason}${u.files.length > 0 ? `: ${u.files.join(', ')}` : ''})`),
        ]
      : []),
    `Do not edit, create or delete any file in this tree: a change left here would block the next merge and be missing where the next developers start. Report findings instead.`,
  ].join('\n');
}

/** How step 4 of the closer changes for a session with isolated developers. */
function buildUnmergedCloserSection({ into, unmerged }) {
  const merged = `Every task not listed as unmerged was merged into ${into}: close it as step 4 says, and if it still carries the label "awaiting-merge" remove that label in the same call.`;
  if (unmerged.length === 0) {
    return [`## Merged branches (dev_isolation: worktree; changes step 4)`, merged].join('\n');
  }
  return [
    `## Unmerged tasks (dev_isolation: worktree; changes step 4)`,
    `The work of these tasks is not merged into ${into}:`,
    ...unmerged.map(
      (u) => `- ${u.task_id}: ${u.branches.join(', ') || 'no branch reported'} — ${u.reason}${u.files.length > 0 ? `: ${u.files.join(', ')}` : ''}`,
    ),
    `Never set these to \`done\`, whatever their criteria say: in one \`handoff_update_task\` call set \`status: "review"\` with the label "awaiting-merge" (keeping the labels the task has) and \`notes_append\` naming the branch and what blocked the merge. Report \`status_set: "review"\` and \`awaiting_merge: true\`. A task that waits for a design decision stays in progress instead.`,
    merged,
  ].join('\n');
}

// --- END GENERATED: merge-stage ---

// --- BEGIN GENERATED: design-decisions (source: lib/design-decisions.js) ---
// AUTO-GENERATED — DO NOT EDIT BY HAND.
// Source: plugin-task-loop/workflows/lib/design-decisions.js
// Regenerate: ./scripts/sync-workflow-inline.sh

const DECISION_MODES = Object.freeze(['board', 'ask']);
const DEFAULT_DECISION_MODE = 'board';

/** What never goes on with a recommendation, in either mode. */
const STOP_DECISIONS = Object.freeze([
  'push',
  'publishing (a release, a package, a deploy)',
  'irreversible deletion',
  'an irreversible data migration',
  'costs or contracts',
  'rewriting a baseline the user approved (a golden image, an approved spec or value)',
  'merging into the default branch',
  'anything a `stop` section of the plan document names',
]);

const DECISION_MODE_RULES = Object.freeze({
  board:
    'Under `board`: implement the option you recommend, finish the task, and report the decision with\n' +
    '`"implemented": true`. The user confirms or changes it later.',
  ask:
    'Under `ask`: do not implement the part that depends on it. Finish what does not, and report the\n' +
    'decision with `"implemented": false`. The manager asks the user.',
});

/**
 * The mode of this run. Leaving it out means `board`, the built-in default; the
 * manager resolves the argument, the plan and config.toml before it passes one.
 */
function resolveDecisionMode(value) {
  if (value === undefined || value === null || value === '') return DEFAULT_DECISION_MODE;
  if (DECISION_MODES.includes(value)) return value;
  throw new Error(
    `session-execute: unknown decision_mode ${JSON.stringify(value)}. Expected one of: ${DECISION_MODES.join(', ')}.`,
  );
}

/** A decision whose part is left undone until the user answers. */
function isWaitingDecision(decision, mode) {
  return decision.implemented === false && (mode === 'ask' || decision.stop === true);
}

/** One line per decision, for the prompts that only need to know its state. */
function decisionLine(decision, mode) {
  let state = `implemented as recommended (${decision.recommended || 'no option named'})`;
  if (isWaitingDecision(decision, mode)) state = 'waits for the user, deliberately not implemented';
  else if (decision.implemented !== true) state = 'not implemented';
  return `- ${decision.task_id || '(task not named)'}: ${decision.title} — ${state}`;
}

/** The section of a developer prompt. `reported` repeats earlier rounds on a rework. */
function buildDecisionSection(mode, reported) {
  const example = JSON.stringify({
    task_id: '<task id>',
    title: '<what is decided>',
    context: '<why the spec does not settle it>',
    options: [{ label: '<option>', pros: '<good>', cons: '<bad>' }],
    recommended: '<the label of one option>',
    switch_cost: '<what to change to take another option, and about how long>',
    files: ['<path: the functions or tests that are this decision\'s own>'],
    implemented: true,
    stop: false,
  });
  const lines = [
    `## Design decisions (decision_mode: ${mode})`,
    `A design decision is a choice that the spec, the requirements and your instructions do not settle and`,
    `whose answer changes what users see or how costly a later change is. What they do settle, internal names`,
    `and small implementation details are not design decisions.`,
    DECISION_MODE_RULES[mode],
    `Never go on with a recommendation, in either mode, for:`,
    ...STOP_DECISIONS.map((s) => `- ${s}`),
    `Leave such an operation undone and report it with \`"implemented": false\` and \`"stop": true\`.`,
    `A task with a part left undone has status \`blocked\`, and the done_criteria that depend on it are`,
    `\`met: false\`. The wait itself is not a finding and not a pending follow-up.`,
    `The manager files every decision on the Review Board from your report: never call \`handoff_review_add\`.`,
    ``,
    `In each \`## dev result:\` block, report the decisions of that task as a JSON array under this heading,`,
    `with the texts in the response language. Keep the heading exactly as written here. With nothing to`,
    `report, write \`- None\` and nothing else under it:`,
    `### Design decisions`,
    '```json',
    `[${example}]`,
    '```',
    `The manager files your words as they are. Name two options or more and give every option its`,
    `\`pros\` and \`cons\`, with \`recommended\` as the label of one of them. Always fill \`switch_cost\``,
    `and \`files\` (name your own functions or tests, so that decisions sharing a file can be told apart).`,
    `For a \`stop\` entry, one option is not to carry it out.`,
  ];
  if (Array.isArray(reported) && reported.length > 0) {
    lines.push(
      ``,
      `Already reported. Keep the same title for the same decision, report it again when its state changed,`,
      `and leave a waiting one unimplemented:`,
      ...reported.map((d) => decisionLine(d, mode)),
    );
  }
  return lines.join('\n');
}

/** A body that says there is nothing, and nothing else. */
const NOTHING_REPORTED = /^[("'`*_]*(?:none|n\/a|(?:該当)?なし)[)"'`*_.。]*$/i;
const THEMATIC_BREAK = /^[ \t]*(?:-{3,}|\*{3,}|_{3,})[ \t]*$/gm;
const CODE_FENCE = /```(?:json)?[ \t]*\n([\s\S]*?)\n[ \t]*```/g;
const BULLET = /^[-*][ \t]+/;

/** How much of the text left beside the JSON is quoted to the manager. */
const OUTSIDE_EXCERPT_MAX = 80;

/**
 * The entries of one `### Design decisions` body: an empty list for "None", null
 * when the body cannot be read, which the caller reports as a problem. Every code
 * block is read. An empty result counts only when the body says nothing else:
 * text after "None" may be a decision.
 */
function parseDecisionBody(body) {
  const text = body.replace(THEMATIC_BREAK, '').trim();
  const unbulleted = text.replace(BULLET, '');
  if (NOTHING_REPORTED.test(unbulleted)) return [];
  const fenced = [...text.matchAll(CODE_FENCE)].map((m) => m[1]);
  const titled = (e) => e !== null && typeof e === 'object' && typeof e.title === 'string' && e.title.trim() !== '';
  const entries = [];
  for (const raw of fenced.length > 0 ? fenced : [unbulleted]) {
    let parsed;
    try {
      parsed = JSON.parse(raw);
    } catch {
      return null;
    }
    const list = Array.isArray(parsed) ? parsed : [parsed];
    if (!list.every(titled)) return null;
    entries.push(...list);
  }
  if (entries.length === 0 && fenced.length > 0 && text.replace(CODE_FENCE, '').trim() !== '') return null;
  return entries;
}

/**
 * What a body that has code blocks says beside them, as one line cut to an
 * excerpt: nothing there is parsed, so it may be a decision nobody filed.
 * Blank lines, separators and bare punctuation say nothing.
 */
function textOutsideJson(body) {
  const rest = body.replace(THEMATIC_BREAK, '');
  if (rest.search(CODE_FENCE) === -1) return '';
  const text = rest.replace(CODE_FENCE, ' ').replace(/\s+/g, ' ').trim();
  if (!/[\p{L}\p{N}]/u.test(text)) return '';
  return text.length > OUTSIDE_EXCERPT_MAX ? `${text.slice(0, OUTSIDE_EXCERPT_MAX)}…` : text;
}

/** The text of a line that is written as a heading (`#`, bold, or the bare words), else null. */
function headingText(line) {
  const marked = line.match(/^[ \t]*(?:#{1,6}[ \t]+(.*)|\*\*([^*]+)\*\*)/);
  if (marked) return marked[1] ?? marked[2];
  return /^[ \t]*(?:design[ \t_-]*decisions?|設計判断)[ \t]*[:：]?[ \t]*$/i.test(line) ? line : null;
}

/**
 * The `### Design decisions` sections of a report, each with the task of its
 * `## dev result:` block, and the headings that name design decisions without
 * being that exact one: what stands under them is not read, so the caller reports
 * them. Code fences are not tracked: no line of a JSON block can look like a
 * heading, and an unclosed fence elsewhere in the report must not hide a section.
 */
function decisionSections(report) {
  const sections = [];
  const nearMisses = [];
  let blockTask = null;
  let open = null;
  for (const line of report.split('\n')) {
    const block = line.match(/^##[ \t]+dev[ \t]+result[ \t]*:[ \t]*[`*]*([\w.+-]+)/i);
    const exact = /^###[ \t]+design[ \t]+decisions[ \t]*$/i.test(line.trimEnd());
    if (!block && !exact && /design[ \t_-]*decisions?|設計判断/i.test(headingText(line) ?? '')) {
      nearMisses.push({ blockTask, heading: line.trim() });
    }
    if (/^#{1,3}[ \t]/.test(line)) {
      if (block) blockTask = block[1];
      open = null;
      if (exact) {
        open = { blockTask, body: [] };
        sections.push(open);
      }
    } else if (open) {
      open.body.push(line);
    }
  }
  return { sections: sections.map((s) => ({ blockTask: s.blockTask, body: s.body.join('\n') })), nearMisses };
}

/** The underlying task a decision belongs to; a bundled `t1+t2` names both. */
function decisionTaskId(stated, blockTask, owned) {
  const known = owned.flatMap((id) => String(id).split('+'));
  if (known.includes(stated)) return stated;
  if (known.includes(blockTask)) return blockTask;
  return known.length === 1 ? known[0] : null;
}

/**
 * The decisions of the developer reports. `reports[i]` is the report text for the
 * tasks `owners[i]`. A report without the section carries none. A section that
 * cannot be read, or an entry that does not say what happened, is returned in
 * `problems` so that the manager reads the report itself.
 */
function extractDesignDecisions(reports, owners) {
  const decisions = [];
  const problems = [];
  reports.forEach((report, i) => {
    if (typeof report !== 'string') return;
    const owned = owners[i] || [];
    const { sections, nearMisses } = decisionSections(report);
    for (const miss of nearMisses) {
      problems.push(
        `the report for ${miss.blockTask || owned.join(', ')} has the heading "${miss.heading}" instead of ` +
          `"### Design decisions", so what stands under it was not read; read the report and file its decisions by hand`,
      );
    }
    for (const section of sections) {
      const entries = parseDecisionBody(section.body);
      if (entries === null) {
        problems.push(
          `the "Design decisions" section of the report for ${section.blockTask || owned.join(', ')} cannot be ` +
            `read; read the report and file its decisions by hand`,
        );
        continue;
      }
      const outside = textOutsideJson(section.body);
      if (outside !== '') {
        problems.push(
          `the "Design decisions" section of the report for ${section.blockTask || owned.join(', ')} has text ` +
            `outside its JSON, which was not read: "${outside}"; file by hand any decision it names`,
        );
      }
      for (const e of entries) {
        const decision = {
          task_id: decisionTaskId(e.task_id, section.blockTask, owned),
          title: e.title.trim(),
          ...(typeof e.context === 'string' ? { context: e.context } : {}),
          options: Array.isArray(e.options) ? e.options : [],
          recommended: typeof e.recommended === 'string' ? e.recommended : null,
          switch_cost: typeof e.switch_cost === 'string' ? e.switch_cost : null,
          files: Array.isArray(e.files) ? e.files : [],
          implemented: typeof e.implemented === 'boolean' ? e.implemented : null,
          stop: e.stop === true,
        };
        if (decision.task_id === null) {
          problems.push(`"${decision.title}" (reported for ${owned.join(', ')}) names no task of the session`);
        }
        if (decision.implemented === null || (e.stop !== undefined && typeof e.stop !== 'boolean')) {
          problems.push(`"${decision.title}" does not say with true or false whether it was implemented and stops`);
        }
        decisions.push(decision);
      }
    }
  });
  return { decisions, problems };
}

/** Earlier decisions with the later report of the same task and title in their place. */
function mergeDesignDecisions(earlier, later) {
  const key = (d) => `${d.task_id}\n${d.title.toLowerCase()}`;
  const merged = new Map();
  for (const d of [...earlier, ...later]) merged.set(key(d), d);
  return [...merged.values()];
}

/** Reports that contradict the rules, for the manager to settle before committing. */
function designDecisionWarnings(decisions, mode) {
  const warnings = [];
  for (const d of decisions) {
    const name = `${d.task_id || '(task not named)'} "${d.title}"`;
    if (d.stop && d.implemented === true) {
      warnings.push(
        `design_decisions: ${name} is on the stop list but the report says it was carried out: check it and ` +
          `do not commit it before the user answers`,
      );
    } else if (mode === 'ask' && d.implemented === true) {
      warnings.push(`design_decisions: ${name} was implemented although decision_mode is ask: ask before committing it`);
    } else if (mode === 'board' && d.implemented === false && !d.stop) {
      warnings.push(`design_decisions: ${name} was left unimplemented although it is not on the stop list`);
    }
  }
  return warnings;
}

/** The Review Board category of a design decision on a default board. */
const DECISION_ITEM_CATEGORY = '設計判断';

/** The fixed words of an item, by the language of the reports; any other language gets English. */
const ITEM_WORDS = Object.freeze({
  English: Object.freeze({
    decide: 'To decide',
    inUse: 'recommended; the work goes on with this',
    advised: 'recommended',
    good: 'good',
    bad: 'bad',
    switching: 'To switch',
    changed: 'Changes of this decision',
    touched: 'Files',
  }),
  Japanese: Object.freeze({
    decide: '決めること',
    inUse: '推奨。この案で進めています',
    advised: '推奨',
    good: '良い点',
    bad: '困る点',
    switching: '別の案にする場合',
    changed: 'この判断の変更箇所',
    touched: '対象ファイル',
  }),
});

/** Report text as one line that cannot open a heading, a code block or a comment on the board. */
function oneLine(value) {
  if (typeof value !== 'string') return '';
  return value.replace(/<!--/g, '<! --').replace(/-->/g, '-- >').replace(/\s+/g, ' ').trim();
}

/**
 * How the manager files a decision: `provisional` (the work goes on with the
 * recommendation), `waiting` (a stop-list operation that was not carried out),
 * or null when there is nothing to file.
 */
function filingKind(decision, mode) {
  if (decision.stop) return decision.implemented === false ? 'waiting' : null;
  return mode === 'board' && decision.implemented === true ? 'provisional' : null;
}

/** A recommendation mark at the end of a label; the item sets its own. */
const WRITTEN_MARK = /\s*[(（]\s*(?:recommended(?:; the work goes on with this)?|推奨(?:。[^()（）]*)?)\s*[)）]$/i;

/** The name of an option, as a label or a recommendation gives it. */
const optionName = (value) => oneLine(value).replace(WRITTEN_MARK, '');

function itemOptions(decision) {
  return decision.options.map((o) => ({ label: optionName(o?.label), pros: oneLine(o?.pros), cons: oneLine(o?.cons) }));
}

const itemFiles = (decision) => decision.files.map(oneLine).filter(Boolean);

/** The option `recommended` names: the equal one, else the only one starting with it; else -1. */
function recommendedIndex(options, recommended) {
  const wanted = optionName(recommended);
  if (wanted === '') return -1;
  const equal = options.findIndex((o) => o.label === wanted);
  if (equal !== -1) return equal;
  const starting = options.flatMap((o, i) => (o.label.startsWith(wanted) ? [i] : []));
  return starting.length === 1 ? starting[0] : -1;
}

/** What an entry that has to be filed still lacks. */
function missingItemParts(decision, mode) {
  const kind = filingKind(decision, mode);
  if (kind === null) return [];
  const missing = [];
  if (!decision.task_id) missing.push('task_id');
  const options = itemOptions(decision);
  if (options.length < 2) missing.push('two or more options');
  options.forEach((o, i) => {
    if (o.label === '') {
      missing.push(`label of option ${i + 1}`);
      return;
    }
    if (o.pros === '') missing.push(`pros of "${o.label}"`);
    if (o.cons === '') missing.push(`cons of "${o.label}"`);
  });
  const labels = options.map((o) => o.label).filter(Boolean);
  if (new Set(labels).size < labels.length) missing.push('a different label for each option');
  if (recommendedIndex(options, decision.recommended) === -1) missing.push('recommended (the label of one option)');
  if (oneLine(decision.switch_cost) === '') missing.push('switch_cost');
  // Only work that was done has changes to tell apart from those of other decisions.
  if (kind === 'provisional' && itemFiles(decision).length === 0) missing.push('files');
  return missing;
}

/**
 * The arguments of `handoff_review_add` for a decision, or null when there is
 * nothing to file or a part is missing. The recommended option comes first and
 * is marked in the choice itself, so the body stays complete on a server that
 * knows neither `recommended` nor `provisional`.
 */
function reviewItemOf(decision, mode, language) {
  const kind = filingKind(decision, mode);
  if (kind === null || missingItemParts(decision, mode).length > 0) return null;
  const words = ITEM_WORDS[language] || ITEM_WORDS.English;
  const provisional = kind === 'provisional';
  const options = itemOptions(decision);
  const first = recommendedIndex(options, decision.recommended);
  const ordered = [options[first], ...options.filter((_, i) => i !== first)];
  const marked = `${ordered[0].label} (${provisional ? words.inUse : words.advised})`;
  const files = itemFiles(decision);
  const paragraphs = [
    `${words.decide}: ${oneLine(decision.context) || oneLine(decision.title)}`,
    [marked, ...ordered.slice(1).map((o) => o.label)].map((choice) => `- [ ] ${choice}`).join('\n'),
    ...ordered.map((o) => `**${o.label}**: ${words.good}: ${o.pros} / ${words.bad}: ${o.cons}`),
    `${words.switching}: ${oneLine(decision.switch_cost)}`,
  ];
  if (files.length > 0) paragraphs.push(`${provisional ? words.changed : words.touched}: ${files.join(', ')}`);
  return {
    title: oneLine(decision.title),
    category: DECISION_ITEM_CATEGORY,
    item_type: 'decision',
    task_id: decision.task_id,
    recommended: marked,
    ...(provisional ? { provisional: true } : {}),
    body: paragraphs.join('\n\n'),
  };
}

/** Each decision with the item to file (`review_item`), and what it lacks when that is why there is none. */
function withReviewItems(decisions, mode, language) {
  return decisions.map((d) => {
    const missing = missingItemParts(d, mode);
    return {
      ...d,
      review_item: reviewItemOf(d, mode, language),
      ...(missing.length > 0 ? { review_item_missing: missing } : {}),
    };
  });
}

/** One warning per decision that has to be filed and cannot be as it was reported. */
function reviewItemWarnings(decisions, mode) {
  return decisions.flatMap((d) => {
    const missing = missingItemParts(d, mode);
    if (missing.length === 0) return [];
    return [
      `design_decisions: ${d.task_id || '(task not named)'} "${d.title}" has no item ready to file, the ` +
        `report lacks: ${missing.join(', ')}; complete them from the report and the code, then file it in ` +
        `the shape of section 4 of the design-decisions skill`,
    ];
  });
}

/** The task ids of the session (bundled ids included) that wait for an answer. */
function waitingTaskIds(decisions, mode, taskIds) {
  const waiting = new Set(decisions.filter((d) => isWaitingDecision(d, mode)).map((d) => d.task_id));
  return taskIds.filter((id) => String(id).split('+').some((part) => waiting.has(part)));
}

/** The section of the tester and reviewer prompts; '' when nothing was reported. */
function renderDecisionsForVerifiers(decisions, mode) {
  if (decisions.length === 0) return '';
  return [
    `## Design decisions reported by the developers (decision_mode: ${mode})`,
    ...decisions.map((d) => decisionLine(d, mode)),
    `The manager files these for the user. A part that waits for the user, and the done_criteria that depend`,
    `on it, are not a finding: do not reject the session for them. Report a finding when the spec does settle`,
    `a listed choice, when something is left undone that neither is on the stop list nor is under \`ask\`, or`,
    `when an operation of the stop list was carried out.`,
  ].join('\n');
}

/** The section of the closer prompt; '' when no task waits. */
function renderWaitingForCloser(decisions, mode) {
  const waiting = decisions.filter((d) => isWaitingDecision(d, mode));
  if (waiting.length === 0) return '';
  return [
    `## Tasks waiting for a design decision`,
    ...waiting.map((d) => `- ${d.task_id || '(task not named)'}: ${d.title}`),
    `These tasks wait for the user's answer. Do steps 1 to 3 and 4b for them, but set no status in step 4:`,
    `leave each in progress and report \`status_set: "in_progress"\`. The manager files the decision and`,
    `blocks the task.`,
  ].join('\n');
}

// --- END GENERATED: design-decisions ---

// --- BEGIN GENERATED: verification (source: lib/verification.js) ---
// AUTO-GENERATED — DO NOT EDIT BY HAND.
// Source: plugin-task-loop/workflows/lib/verification.js
// Regenerate: ./scripts/sync-workflow-inline.sh

const VERIFICATION_MODES = Object.freeze(['per_developer', 'batched']);
const RED_POLICIES = Object.freeze(['always', 'bugfix_only']);
const SETTING_SOURCES = Object.freeze(['argument', 'config', 'default']);
/** Mutation checks of a whole batched session. */
const MAX_MUTATIONS = 5;
/** Attempts at the same failure before a fixing agent gives it up. */
const MAX_ATTEMPTS = 3;
/** The commands a verifier runs, in the order of its stages. */
const VERIFY_COMMANDS = Object.freeze(['format', 'typecheck', 'lint', 'test_scoped', 'test']);
/** Where a problem was found. */
const CHECK_STAGES = Object.freeze(['format', 'light', 'scoped', 'criteria', 'wiring', 'mutation', 'full', 'e2e', 'review']);
const RUN_STATUSES = Object.freeze(['passed', 'failed', 'timed_out', 'error']);
const RED_OUTCOMES = Object.freeze(['assertion_failed', 'compile_error', 'load_error', 'no_tests', 'passed', 'other']);

const VERIFY_CHECK_ITEM = {
  type: 'object',
  properties: {
    command: { type: 'string', description: 'The `command` of the JSON `verify run` printed' },
    record_id: { type: ['string', 'null'], description: 'The `id` of that JSON; null when there is none' },
    targets: { type: 'array', items: { type: 'string' } },
    status: { type: 'string', enum: [...RUN_STATUSES] },
    test_count: { type: ['integer', 'null'], description: 'Tests the output shows as run; null when it does not say' },
  },
  required: ['command', 'record_id', 'status'],
};

/** What an agent that fixes says it did. The workflow compares it with the files. */
const FIX_PROPERTIES = {
  fixes: {
    type: 'array',
    description: 'Every change you made to a file, also by a formatter or generator you ran outside `verify run`',
    items: {
      type: 'object',
      properties: {
        files: { type: 'array', items: { type: 'string' }, description: 'Paths from the top of the git working tree' },
        reason: { type: 'string' },
        task_ids: { type: 'array', items: { type: 'string' } },
      },
      required: ['files', 'reason'],
    },
  },
  fix_count: { type: 'integer', description: 'How often you fixed something and checked again' },
  test_changes: {
    type: 'array',
    description: 'Every test whose expected value you changed, or that you removed or disabled, whoever wrote it',
    items: {
      type: 'object',
      properties: { file: { type: 'string' }, change: { type: 'string' }, reason: { type: 'string' } },
      required: ['file', 'change', 'reason'],
    },
  },
};

const VERIFY_FIX_SCHEMA = {
  type: 'object',
  properties: {
    report: { type: 'string' },
    checks: { type: 'array', items: VERIFY_CHECK_ITEM, description: 'One entry per recorded run, in the order they ran' },
    ...FIX_PROPERTIES,
    behaviour_changes: {
      type: 'array',
      description: 'Fixes that changed public behaviour or a stored format',
      items: {
        type: 'object',
        properties: { what: { type: 'string' }, reason: { type: 'string' } },
        required: ['what', 'reason'],
      },
    },
    remaining: {
      type: 'array',
      description: 'What is still wrong; empty when everything passes',
      items: {
        type: 'object',
        properties: {
          task_id: { type: 'string', description: 'The task it belongs to, or "*" when you cannot tell' },
          stage: { type: 'string', enum: [...CHECK_STAGES] },
          problem: { type: 'string' },
          location: { type: 'string' },
          tried: { type: 'string' },
        },
        required: ['task_id', 'stage', 'problem'],
      },
    },
    preexisting_failures: {
      type: 'array',
      items: {
        type: 'object',
        properties: { test: { type: 'string' }, evidence: { type: 'string' } },
        required: ['test', 'evidence'],
      },
    },
    mutations_run: { type: 'integer' },
    skipped_mutations: { type: 'array', items: { type: 'string' } },
  },
  required: ['report', 'checks', 'fixes', 'fix_count', 'test_changes', 'behaviour_changes', 'remaining'],
};

const REVIEW_FIX_SCHEMA = {
  type: 'object',
  properties: {
    ...VERIFY_FIX_SCHEMA.properties,
    responses: {
      type: 'array',
      description: 'One entry per finding of the review',
      items: {
        type: 'object',
        properties: {
          finding: { type: 'string' },
          action: { type: 'string', enum: ['fixed', 'rejected'] },
          evidence: { type: 'string', description: 'What shows it: the change and its test, or why the finding is wrong' },
        },
        required: ['finding', 'action', 'evidence'],
      },
    },
  },
  required: [...VERIFY_FIX_SCHEMA.required, 'responses'],
};

const RED_CHECK_SCHEMA = {
  type: 'object',
  properties: {
    report: { type: 'string' },
    checks: { type: 'array', items: VERIFY_CHECK_ITEM },
    red: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          task_id: { type: 'string' },
          outcome: { type: 'string', enum: [...RED_OUTCOMES] },
          record_id: { type: ['string', 'null'] },
          detail: { type: 'string' },
        },
        required: ['task_id', 'outcome', 'record_id'],
      },
    },
    ...FIX_PROPERTIES,
  },
  required: ['report', 'checks', 'red', 'fixes', 'fix_count', 'test_changes'],
};

const CHANGES_PROPERTIES = {
  changes: { type: 'object', description: 'The JSON of `verify changes`, as printed and complete' },
  test_files: { type: 'array', items: { type: 'string' }, description: 'Paths of `changes` that hold tests or expected values only, without mere lists of tests that lost no entry' },
};

const CHANGE_CHECK_SCHEMA = { type: 'object', properties: CHANGES_PROPERTIES, required: ['changes', 'test_files'] };

const FINAL_CHECK_SCHEMA = {
  type: 'object',
  properties: {
    status: { type: 'object', description: 'The JSON of the first `verify status test`, as printed' },
    run: { type: 'object', description: 'The JSON of `verify run test`, only when you ran it' },
    status_after: { type: 'object', description: 'The JSON of the `verify status test` after that run' },
    test_count: { type: ['integer', 'null'], description: 'Tests the output of the record shows; null when it does not say' },
    ...CHANGES_PROPERTIES,
  },
  required: ['status'],
};

const isPlainObject = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);
const isFilled = (value) => typeof value === 'string' && value.trim() !== '';
const taskParts = (id) => String(id).split('+');
function verificationError(message) {
  throw new Error(`session-execute: verification${message}`);
}

/** One `{ value, source }` of `handoff-mcp verify plan`; null when not given. */
function readSetting(value, name, valid, expected) {
  if (value === undefined || value === null) return null;
  if (!isPlainObject(value) || !valid(value.value) || !SETTING_SOURCES.includes(value.source)) {
    verificationError(
      `.${name} must be { value, source } with ${expected} and the source ${SETTING_SOURCES.join(', ')}; got ${JSON.stringify(value)}.`,
    );
  }
  return value;
}

function readCommands(value) {
  if (value === undefined || value === null) return {};
  if (!isPlainObject(value) || Object.values(value).some((v) => typeof v !== 'boolean')) {
    verificationError(`.commands must map command names to true or false; got ${JSON.stringify(value)}.`);
  }
  return value;
}

function readTaskPlans(value) {
  if (value === undefined || value === null) return {};
  if (!isPlainObject(value)) verificationError(`.tasks must map task ids to objects; got ${JSON.stringify(value)}.`);
  for (const [id, entry] of Object.entries(value)) {
    const names = isPlainObject(entry) ? entry.affected_tests : null;
    if (!isPlainObject(entry) || (names !== undefined && !(Array.isArray(names) && names.every((n) => typeof n === 'string')))) {
      verificationError(`.tasks.${id} must be { bug, affected_tests: [names] }; got ${JSON.stringify(entry)}.`);
    }
  }
  return value;
}

/**
 * The effective mode (SPEC-VFY-012) from `args.verification`, the answer of
 * `handoff-mcp verify plan`; null without it. Throws before anything is
 * launched on an unknown value, and when nothing could verify the session.
 * `developers` is the number of assignments, `worktrees` whether each of them
 * works in a git worktree of its own.
 */
function resolveVerification(value, { profile, developers, worktrees }) {
  if (value === undefined || value === null) return null;
  if (!isPlainObject(value)) verificationError(` must be the answer of \`handoff-mcp verify plan\`; got ${JSON.stringify(value)}.`);
  const modes = `the value ${VERIFICATION_MODES.join(', ')}`;
  const mode = readSetting(value.mode, 'mode', (v) => VERIFICATION_MODES.includes(v), modes);
  if (!mode) verificationError(`.mode is missing: it needs ${modes}.`);
  const red = readSetting(value.red, 'red', (v) => RED_POLICIES.includes(v), `the value ${RED_POLICIES.join(', ')}`);
  const commands = readCommands(value.commands);
  const tasks = readTaskPlans(value.tasks);
  const cli = !!value.cli;

  let reason = null;
  let viaWorktrees = false;
  if (mode.value === 'batched') {
    if (profile === 'express' || profile === 'elite') reason = `the ${profile} profile has one agent that implements`;
    else if (!cli) reason = 'the handoff-mcp CLI cannot be used (verification.cli is missing)';
    else if (value.snapshots === false) reason = 'git does not list the files of the project, so nobody could tell what was changed';
    else if (worktrees) {
      reason = 'every developer works in a git worktree of their own';
      viaWorktrees = true;
    } else if (developers <= 1) reason = 'there is only one developer';
  }
  const effective = reason ? 'per_developer' : mode.value;
  const finalCheck = effective === 'batched' || viaWorktrees;
  if (finalCheck && commands.test !== true) {
    verificationError(
      ': mode batched has no way to verify this session, because `[commands] test` is not defined or cannot be used. ' +
        'Define it, or run with the mode per_developer.',
    );
  }
  const redDefault = effective === 'batched' ? 'bugfix_only' : 'always';
  return {
    mode: effective,
    source: mode.source,
    requested: mode.value,
    reason,
    red: red && red.source !== 'default' ? red.value : redDefault,
    redSource: red ? red.source : 'default',
    finalCheck,
    cli,
    commands,
    definitions: isPlainObject(value.definitions) ? value.definitions : {},
    runId: isFilled(value.run_id) ? value.run_id : null,
    tasks,
  };
}

/** `verification` of the workflow result. */
function verificationReport(v) {
  return {
    mode: v.mode,
    source: v.source,
    requested: v.requested,
    reason: v.reason,
    red: v.red,
    red_source: v.redSource,
  };
}

/** The name of the session's snapshot: as `verify snapshot` accepts it. */
function snapshotName(v, sessionId) {
  const name = v.runId || `session-${sessionId}`;
  return name.replace(/[^A-Za-z0-9._-]+/g, '-').replace(/^\.+/, '').slice(0, 100) || 'session';
}

/** How many fixes one launch may make; a bundle such as `t1+t2` is two tasks. */
const fixLimit = (maxRounds, taskIds) => maxRounds * taskIds.reduce((n, id) => n + taskParts(id).length, 0);

/** A bug needs the failing test under either policy. */
function needsRed(v, taskId) {
  return v.red === 'always' || [taskId, ...taskParts(taskId)].some((id) => v.tasks[id] && v.tasks[id].bug === true);
}

/** The tasks of `taskId`, a bundle perhaps, whose failing test has to be seen. */
function redParts(v, taskId) {
  const parts = taskParts(taskId);
  const bugs = parts.filter((id) => v.tasks[id] && v.tasks[id].bug === true);
  return v.red === 'always' || bugs.length === 0 ? parts : bugs;
}

/** `t1+t2 (only t1)` where only a part of a bundle needs its failing test seen. */
function redLabel(v, taskId) {
  const parts = redParts(v, taskId);
  return parts.length < taskParts(taskId).length ? `${taskId} (only ${parts.join(', ')})` : taskId;
}

function affectedLine(v, taskId) {
  const entries = (v.tasks[taskId] ? [taskId] : taskParts(taskId)).map((id) => v.tasks[id] || {});
  const listed = (entry) => entry.affected_tests || [];
  const names = [...new Set(entries.flatMap(listed))].map((n) => n.replace(/\s+/g, ' '));
  if (names.length === 0) return `- ${taskId}: unknown (the whole test suite is never left out)`;
  const more = entries.reduce((n, e) => n + Math.max((e.affected_tests_total || 0) - listed(e).length, 0), 0);
  const unknown = entries.some((e) => listed(e).length === 0) ? '; and unknown ones' : '';
  return `- ${taskId}: ${names.join(', ')}${more > 0 ? ` (and ${more} more)` : ''}${unknown}`;
}

function affectedBlock(v, taskIds) {
  return ['Affected tests (they depend on the code of the task):', ...taskIds.map((id) => affectedLine(v, id))];
}

const definedCommands = (v) => VERIFY_COMMANDS.filter((name) => v.commands[name] === true);

/** The one hint to the recorded runs; '' when the CLI cannot be used or has nothing to run. */
function recordHint(v) {
  const names = v.cli ? definedCommands(v) : [];
  if (names.length === 0) return '';
  return (
    '- Run checks through `handoff-mcp verify run <name>` (`test_scoped` with `--target <target>`), which records them. ' +
    `Defined: ${names.join(', ')}.`
  );
}

/** The developer's section when the developers check their own work. */
function perDeveloperSection(v, taskIds) {
  const red = taskIds.filter((id) => needsRed(v, id));
  const rest = taskIds.filter((id) => !needsRed(v, id));
  return [
    '## Verification',
    'Mode: per_developer. You check your own scope, as your instructions say.',
    recordHint(v),
    ...(v.red === 'bugfix_only'
      ? [
          `- Confirm that the new test fails before you implement only for: ${red.join(', ') || 'none'}. ` +
            `Not for: ${rest.join(', ') || 'none'} (write its tests all the same, and compare them with its done_criteria).`,
        ]
      : []),
    ...affectedBlock(v, taskIds),
  ]
    .filter(Boolean)
    .join('\n');
}

/**
 * `## Verification` of a developer. In batched mode `step` is 'tests' (write the
 * failing tests of `redTaskIds` only) or 'implement'.
 */
function buildDeveloperVerificationSection(v, { taskIds, step, redTaskIds = [], relaunched = false }) {
  if (v.mode !== 'batched') return perDeveloperSection(v, taskIds);
  const red = taskIds.filter((id) => redTaskIds.includes(id)).map((id) => redLabel(v, id));
  const lines = [
    '## Verification',
    'Mode: batched. You run no command that builds, tests, lints, type-checks or formats the code: once every developer ' +
      'has finished, one agent does all of that and fixes what it finds; you are not started again for it. This ' +
      'replaces every instruction to run such a command, in your agent definition, the task instructions and the ' +
      'rules of the project, the gates before completion included.',
    '- Write `left to the tester` where your report asks for the result of a run.',
    '- Under `### Affected tests`, name the tests your change affects, one per line, as a target of the test command.',
    ...(relaunched ? ['- An earlier launch in your role ended without a report. Its edits may be in the tree: read them and go on from there.'] : []),
  ];
  if (step === 'tests') {
    lines.push(
      `- This launch writes tests only. For ${red.join(', ')}: write the tests that show what is wrong or missing, ` +
        'change no production code beyond the stubs the tests need to build, and stop. Leave your other tasks for the next ' +
        'launch. Another agent confirms that each new test fails on an expected value, not on a compile or load error; ' +
        'implementation starts after that.',
    );
  } else {
    if (red.length > 0) {
      lines.push(`- The tests of ${red.join(', ')} are in the tree and were confirmed to fail. Make them pass without weakening them.`);
    }
    lines.push(
      '- Write the tests and the code for every done_criteria line, and report one `met: true` when your code and ' +
        'a test of yours cover it, its evidence ending in `not run: left to the tester`: that agent runs the test.',
    );
  }
  return [...lines, ...affectedBlock(v, taskIds)].join('\n');
}

/** `## Verification` of the tester when the developers check their own work. */
function buildTesterVerificationSection(v, { taskIds }) {
  const rest = taskIds.filter((id) => !needsRed(v, id));
  return [
    '## Verification',
    'Mode: per_developer.',
    recordHint(v),
    ...(v.red === 'bugfix_only' && rest.length > 0
      ? [`- No failing run before the implementation was asked of ${rest.join(', ')}: compare the tests of ${rest.join(', ')} with their done_criteria.`]
      : []),
    ...affectedBlock(v, taskIds),
  ]
    .filter(Boolean)
    .join('\n');
}

const RUN_RULES = 'Run it in the foreground with the longest tool timeout there is';

/** Which commands a verifier has, and how it reports their runs. */
function verifierRules(v) {
  const missing = VERIFY_COMMANDS.filter((name) => v.commands[name] !== true);
  return [
    `Run every check with \`handoff-mcp verify run <name>\`, one at a time. ${RUN_RULES}, and copy \`id\`, \`command\`, \`targets\` ` +
      'and `status` of each JSON into `checks` (`record_id` is the `id`; `test_count` is null when the output does not show it).',
    `Defined: ${definedCommands(v).join(', ')}.`,
    ...(missing.length > 0 ? [`Not defined, so leave them out and name them in your report: ${missing.join(', ')}.`] : []),
  ];
}

const scopedCommand = (v) =>
  v.commands.test_scoped ? '`handoff-mcp verify run test_scoped --target <t>`' : '`handoff-mcp verify run test`';

/** How an agent that verifies may fix, and when it stops. */
function fixRules(limit) {
  return [
    '### Fixing',
    'You fix every failure yourself, whoever wrote the code, and check again until all of it passes. Nobody else is started for it.',
    '- Do not change a done_criteria line, a specification or the definition of a check (`.handoff/config.toml`). What ' +
      'cannot be met without that goes to `remaining`.',
    '- Change the expected value of a test, or remove or disable one, only when the test itself is wrong, and list it in ' +
      '`test_changes`, also when a developer of this session wrote it. Taking a test out of a file that lists, loads or ' +
      'registers tests removes it.',
    '- List every file you change in `fixes`, by its path from the top of the git working tree, also one you put back to ' +
      'what it was. After formatting or generating files outside `verify run`, list every file that changed. Another agent ' +
      'compares the list with the files.',
    '- List in `behaviour_changes` each fix that changed public behaviour or a stored format.',
    `- Stop fixing after ${MAX_ATTEMPTS} attempts at the same failure, or ${limit} fixes in all. Then report what is left in ` +
      '`remaining`, with what you tried. Never hide a failure to finish.',
    '- `fix_count` is how often you fixed something and checked again.',
  ];
}

/** The stages of the agent that verifies, with what a fix makes it repeat. */
function verifyStages(v, { taskIds, mutations }) {
  const light = v.commands.typecheck ? 'typecheck' : v.commands.lint ? 'lint' : null;
  const lint = v.commands.lint && light === 'typecheck' ? '`handoff-mcp verify run lint` and ' : '';
  const stages = [
    [
      [v.commands.format && 'format: `handoff-mcp verify run format`', light && `light check: \`handoff-mcp verify run ${light}\``]
        .filter(Boolean)
        .join('; ') || 'format and light check: not defined',
      'once, because they look at the whole tree',
    ],
    v.commands.test_scoped
      ? [
          `affected tests: ${scopedCommand(v)}, the targets being those below and under \`### Affected tests\` of the reports ` +
            '(when there is no target, leave this stage to the whole test). When 0 tests ran, correct the target and run it again',
          'the targets that failed, those the fix affects, and those not run yet; no other target that passed',
        ]
      : [`affected tests: ${scopedCommand(v)}, which takes no target`, 'once, because it takes no target'],
    [
      `done_criteria: check every line of ${taskIds.join(', ')} against the code, not against what a developer reports`,
      'the lines that were unmet, those the fix concerns, and those not checked yet',
    ],
    [`${lint}wiring, as your instructions say`, 'what failed and what the fix affects'],
    [
      mutations > 0
        ? `mutation checks: break the implementation where the risk is highest and see a test fail, at most ${mutations} of them. ` +
          'Restore each file by editing it back, never with `git stash` or `git checkout`. A mutation no test notices is a ' +
          'failure of the test. List the places you left out in `skipped_mutations` and the number you ran in `mutations_run`; ' +
          'the runs are not `checks` and the edits are not `fixes`'
        : 'mutation checks: none are left for this session; list the places you would have checked in `skipped_mutations`',
      'a place no test noticed, and risky places the fix made',
    ],
    [
      'whole test: `handoff-mcp verify status test`. When its `ok` is true that record stands (put it in `checks`); else ' +
        '`handoff-mcp verify run test`. Then E2E, as your instructions say',
      'always, after the last fix',
    ],
  ];
  return stages.map(([what, again], i) => `${i + 1}. ${what}. After a fix, repeat: ${again}.`);
}

const PREEXISTING_RULE =
  'A test failure you suspect to be older than this session: the start commit is HEAD (nothing of this session is ' +
  'committed). Check it out into a temporary git worktree outside the project, run the same targets there with ' +
  '`verify run`, and remove that worktree again; never stash. What fails there too is not yours to fix: put it in ' +
  '`preexisting_failures` with that evidence. Runs in that worktree are not `checks`.';

const RELAUNCH_RULE =
  'An earlier launch in your role ended without a report. Its edits are still in the tree and nobody listed them. Read ' +
  '`handoff-mcp verify status` and the working tree to see how far it came, and go on from there. List in `fixes` ' +
  'only what you change yourself.';

/** `## Verification` of the agent that verifies the work of all developers and fixes it. */
function buildVerifyFixSection(v, { taskIds, snapshot, limit, relaunched = false }) {
  const compare = taskIds.filter((id) => !needsRed(v, id));
  return [
    '## Verification',
    'Mode: batched. The developers ran nothing: you are the first to run this code, and you make it pass.',
    `Before anything else, and before any edit: \`handoff-mcp verify snapshot --name ${snapshot}\`. It remembers the work of ` +
      'the developers, so that your changes can be told from theirs.' +
      (relaunched ? ' It answers `existing: true` when it was taken before; go on then.' : '') +
      ' When it prints an error, fix nothing and report the error in `remaining`.',
    ...(relaunched ? [RELAUNCH_RULE] : []),
    ...verifierRules(v),
    'Stages, in this order; go on to the next one only when a stage passes:',
    ...verifyStages(v, { taskIds, mutations: MAX_MUTATIONS }),
    'What has passed and is not touched by a fix is not repeated: the whole test confirms it once, at the end.',
    ...fixRules(limit),
    PREEXISTING_RULE,
    ...(compare.length > 0
      ? [
          `No failing run before the implementation was asked of ${compare.join(', ')}: compare the tests of ` +
            `${compare.join(', ')} with their done_criteria; a criterion no test covers needs one.`,
        ]
      : []),
    ...affectedBlock(v, taskIds),
  ].join('\n');
}

/** `## Verification` of the agent that fixes what a review found. */
function buildReviewFixSection(v, { taskIds, limit, mutationsLeft, repaired = [], relaunched = false }) {
  return [
    '## Verification',
    'Mode: batched. The work was verified before the review. You fix the findings, in whichever task they lie, and make ' +
      'everything pass again.',
    ...(relaunched ? [RELAUNCH_RULE] : []),
    ...verifierRules(v),
    ...(repaired.length > 0
      ? [`The reviewer edited these files, and no check has run since. Treat the edits as yours: ${repaired.join(', ')}.`]
      : []),
    'Fix all findings first. Then go through these stages, but only through what the changes make necessary, as "repeat" says.',
    'Whatever you did, also when you fixed nothing, end with `handoff-mcp verify status test`, and with ' +
      '`handoff-mcp verify run test` when its `ok` is not true: the next review starts only from a passing record.',
    ...verifyStages(v, { taskIds, mutations: mutationsLeft }),
    ...fixRules(limit),
    PREEXISTING_RULE,
    'Answer every finding in `responses`. `rejected` is for a finding that is wrong: change nothing for it and give the ' +
      'evidence; the reviewer decides.',
    ...affectedBlock(v, taskIds),
  ].join('\n');
}

/** `## Verification` of the agent that confirms the failing tests. */
function buildRedCheckSection(v, { redTaskIds, limit, relaunched = false }) {
  return [
    '## Verification',
    `Mode: batched, failing tests first. The developers wrote tests only, for: ${redTaskIds.map((id) => redLabel(v, id)).join(', ')}. No implementation yet.`,
    ...(relaunched ? [RELAUNCH_RULE] : []),
    ...verifierRules(v),
    `Run these new tests and no other stage, with ${scopedCommand(v)}. Take no snapshot.`,
    'A new test that does not build, does not load, does not run or passes shows nothing. Correct that test yourself and run ' +
      'it again. Edit tests and the empty definitions they need to build, and no other production code: do not implement ' +
      `anything. Stop after ${MAX_ATTEMPTS} attempts at the same test, or ${limit} corrections in all.`,
    'Report one `red` entry per task, for a bundle such as `t1+t2` one per part that needs it: task_id, outcome, record_id, detail. outcome: assertion_failed (the new tests ran and ' +
      'failed on an expected value), compile_error, load_error, no_tests (0 tests ran), passed, or other. Only ' +
      'assertion_failed confirms. List what you edited in `fixes` and `test_changes`.',
    ...affectedBlock(v, redTaskIds),
  ].join('\n');
}

const changesStep = (snapshot) =>
  `\`handoff-mcp verify changes --since ${snapshot}\`. Return its JSON as \`changes\`, complete: leave out no entry of \`changed\`. When it prints an error, return that JSON.`;

/** Which of the changed files are tests. A list of tests that only grew is none. */
const TEST_FILES_STEP = [
  '2. In `test_files`, name the paths of `changed` whose `at_start` is true and that hold tests or expected values only.',
  '   Leave out a file that also holds production code. Leave out a file that only lists, loads or registers tests kept in',
  "   other files, but only when `git diff HEAD -- ':/<path>'` shows that every entry it had is still there and still active,",
  '   and it names every new test file that needs an entry (`git status --short`). When an entry is gone, switched off or',
  '   missing, name the file: a test does not run. Name it too when that diff is empty.',
];

/** The whole prompt of the agent that reads what changed since the snapshot. */
function buildChangeCheckPrompt(sessionId, snapshot) {
  return [
    `You read which files changed in session ${sessionId}. You only run the commands below in the project directory and hand`,
    'on what they show. Edit no file, and do not say whether anything is right or wrong.',
    '',
    '## Verification',
    `1. ${changesStep(snapshot)}`,
    ...TEST_FILES_STEP,
  ].join('\n');
}

/** The whole prompt of the final check. It reports; the workflow judges. */
function buildFinalCheckPrompt(sessionId, snapshot = null) {
  return [
    `You are the final check of session ${sessionId}. Another agent's words decide nothing here: you only run these commands`,
    `in the project directory and hand on what they print. ${RUN_RULES}. Edit no file.`,
    ``,
    `## Verification`,
    `1. \`handoff-mcp verify status test\``,
    `2. Only when its \`ok\` is not true (its exit code is then 1): \`handoff-mcp verify run test\`, once, then`,
    `   \`handoff-mcp verify status test\` again.`,
    ...(snapshot ? [`3. After that: ${changesStep(snapshot)}`] : []),
    ``,
    `Return the JSON of the first status as \`status\`; when you ran the test, its JSON as \`run\` and the second status as`,
    `\`status_after\`. Do not say whether it passed. \`test_count\`: the number of tests the output of the record shows as`,
    `run, null when it does not say.`,
  ].join('\n');
}

function readChecks(list) {
  return list.filter(isPlainObject).map((c) => ({
    command: String(c.command),
    record_id: isFilled(c.record_id) ? c.record_id : null,
    targets: Array.isArray(c.targets) ? c.targets.map(String) : [],
    status: String(c.status),
    test_count: Number.isInteger(c.test_count) ? c.test_count : null,
  }));
}

/** Why the successes of a report are not backed by records; null when they are. */
function unverifiedReason(latest, commands) {
  const passed = latest.filter((c) => c.status === 'passed');
  const absent = ['format', 'typecheck', 'lint'].find((name) => commands[name] && !passed.some((c) => c.command === name));
  if (absent) return `no record of a passed ${absent}`;
  const unrecorded = passed.find((c) => c.record_id === null);
  if (unrecorded) return `${unrecorded.command} was reported as passed without the id of its record`;
  const scoped = passed.filter((c) => c.command === 'test_scoped').pop();
  return scoped && scoped.test_count === 0 ? `test_scoped ran no test for ${scoped.targets.join(', ') || 'its targets'}` : null;
}

const objects = (list) => (Array.isArray(list) ? list.filter(isPlainObject) : []);

/** What a fixing agent says it changed; empty lists for what it left out. */
function readFixes(result) {
  const fixes = objects(result.fixes).map((f) => ({
    files: (Array.isArray(f.files) ? f.files : []).map(String),
    reason: isFilled(f.reason) ? f.reason : '(no reason)',
    task_ids: (Array.isArray(f.task_ids) ? f.task_ids : []).map(String),
  }));
  return {
    fixes,
    fixCount: Number.isInteger(result.fix_count) ? result.fix_count : fixes.length,
    testChanges: objects(result.test_changes),
    behaviourChanges: objects(result.behaviour_changes),
  };
}

/** The last run of each command and targets, in the order they ran. */
function latestRuns(checks) {
  const latest = new Map();
  for (const check of checks) {
    const key = JSON.stringify([check.command, check.targets]);
    latest.delete(key);
    latest.set(key, check);
  }
  return [...latest.values()];
}

/**
 * Judge the report of an agent that verifies and fixes; null when it is no
 * report. `state` is 'verified', 'unverified' (its successes are not backed by
 * records) or 'failed', and `reason` says why it is not the first.
 */
function judgeVerifyFix(result, { commands }) {
  if (!isPlainObject(result) || !Array.isArray(result.checks) || !Array.isArray(result.remaining)) return null;
  const checks = readChecks(result.checks);
  const latest = latestRuns(checks);
  const preexisting = objects(result.preexisting_failures)
    .filter((p) => isFilled(p.test) && isFilled(p.evidence))
    .map((p) => ({ test: p.test, evidence: p.evidence }));
  const remaining = objects(result.remaining).map((f) => ({
    task_id: isFilled(f.task_id) ? f.task_id : '*',
    stage: CHECK_STAGES.includes(f.stage) ? f.stage : 'full',
    problem: isFilled(f.problem) ? f.problem : '(no description)',
    location: isFilled(f.location) ? f.location : null,
    tried: isFilled(f.tried) ? f.tried : null,
  }));
  const warnings = [];
  const whole = checks.filter((c) => c.command === 'test').pop();
  const wholePassed = !!whole && whole.status === 'passed' && whole.test_count !== 0;

  let state = 'verified';
  let reason = null;
  if (remaining.length === 0 && preexisting.length > 0 && !wholePassed) {
    state = 'failed';
    reason = 'the whole test fails only with failures that were there before this session';
  } else if (remaining.length > 0) {
    state = 'failed';
    reason = `${remaining.length} problem(s) are left: ${remaining.map((f) => `[${f.stage}] ${f.problem}`).join('; ')}`;
  } else if (!whole) {
    state = 'failed';
    reason = 'the whole test was not run';
  } else if (!wholePassed) {
    state = 'failed';
    reason = whole.test_count === 0 && whole.status === 'passed' ? 'the whole test ran no test, so it verifies nothing' : `the whole test ${whole.status}`;
  } else {
    reason = unverifiedReason(latest, commands);
    if (reason) state = 'unverified';
    if (whole.test_count === null) warnings.push('the number of tests of the whole test is unknown; its exit code decided');
    if (latest.some((c) => c.command === 'test_scoped' && c.status === 'passed' && c.test_count === null)) {
      warnings.push('the number of tests of test_scoped is unknown; the whole test stands for them');
    }
    // Usually corrected and run again under its right name, which nobody can tell from here.
    const empty = latest.filter((c) => c.command === 'test_scoped' && c.test_count === 0).flatMap((c) => c.targets);
    if (empty.length > 0) warnings.push(`test_scoped ran no test for: ${empty.join(', ')}`);
  }
  return { state, reason, checks, preexisting, remaining, warnings, ...readFixes(result) };
}

/**
 * Which of `redTaskIds` have their failing test confirmed: the new tests ran and
 * failed on an expected value, with the record of a failed run, for each of
 * `partsOf(id)` in a bundle. null when the result is no report.
 */
function judgeRedCheck(result, redTaskIds, partsOf = taskParts) {
  if (!isPlainObject(result) || !Array.isArray(result.checks) || !Array.isArray(result.red)) return null;
  const checks = readChecks(result.checks);
  const failedRun = (id) =>
    checks.some(
      (c) =>
        ['test_scoped', 'test'].includes(c.command) &&
        c.record_id !== null &&
        c.record_id === id &&
        c.status === 'failed' &&
        c.test_count !== 0,
    );
  const unconfirmed = [];
  const reasons = [];
  for (const taskId of redTaskIds) {
    const needed = partsOf(taskId);
    // What is said of a part that needs no failing test decides nothing.
    const entries = result.red.filter((r) => isPlainObject(r) && taskParts(r.task_id).some((id) => needed.includes(id)));
    const bad = entries.find((r) => r.outcome !== 'assertion_failed' || !failedRun(r.record_id));
    const named = new Set(entries.flatMap((r) => taskParts(r.task_id)));
    const silent = needed.filter((id) => !named.has(id));
    if (silent.length === 0 && !bad) continue;
    let why = `not reported${silent.length > 0 && named.size > 0 ? ` for ${silent.join(', ')}` : ''}`;
    if (bad) why = bad.outcome === 'assertion_failed' ? 'assertion_failed without the record of a failed run' : String(bad.outcome);
    unconfirmed.push(taskId);
    reasons.push(`${taskId}: ${why}${bad && bad.detail ? ` (${bad.detail})` : ''}`);
  }
  return { checks, unconfirmed, reasons, ...readFixes(result) };
}

/** A JSON object, given as such or as its text; null when it is neither. */
function readJsonObject(value) {
  if (typeof value !== 'string') return isPlainObject(value) ? value : null;
  try {
    const parsed = JSON.parse(value);
    return isPlainObject(parsed) ? parsed : null;
  } catch {
    // Unreadable text is no evidence: the caller judges null as a failure.
    return null;
  }
}

/** Why the answer of `verify status test` is not a pass; null when it is one. */
function statusProblem(report) {
  if (!report || !Array.isArray(report.commands)) return 'the answer of `verify status` cannot be read';
  const entry = report.commands.find((c) => isPlainObject(c) && c.command === 'test');
  if (!entry) return '`verify status` says nothing about `test`';
  if (entry.state !== 'fresh') return `the record of the whole test is ${entry.state || 'in no readable state'}`;
  if (entry.status !== 'passed') return `the whole test ${entry.status || 'has no result'}`;
  const record = entry.record;
  if (!isPlainObject(record) || !isFilled(record.id)) return 'there is no record id';
  if ((record.command || 'test') !== 'test' || (record.status || 'passed') !== 'passed') {
    return 'the record is not a passed run of `test`';
  }
  return report.ok === true ? null : '`verify status` did not answer ok';
}

/**
 * Judge the JSON the final check handed on: `{ ok, record_id, rerun, reason,
 * warnings }`. `definition` identifies `[commands] test` as it was at the start:
 * a check that was changed since proves nothing.
 */
function judgeFinalCheck(result, definition = null) {
  const given = (value) => value !== undefined && value !== null && !(isPlainObject(value) && Object.keys(value).length === 0);
  const failed = (reason, rerun = false) => ({ ok: false, record_id: null, rerun, reason, warnings: [] });
  if (!isPlainObject(result)) return failed('the final check returned nothing');
  const rerun = given(result.run) || given(result.status_after);
  if (rerun && !given(result.status_after)) return failed('the test ran again, but its status was not asked for', true);
  const report = readJsonObject(rerun ? result.status_after : result.status);
  const problem = statusProblem(report);
  if (problem) return failed(problem, rerun);
  if (result.test_count === 0) return failed('the whole test ran no test', rerun);
  const { record } = report.commands.find((c) => isPlainObject(c) && c.command === 'test');
  const warnings = Number.isInteger(result.test_count)
    ? []
    : ['the number of tests of the whole test is unknown; its exit code decided'];
  if (!isFilled(definition)) {
    warnings.push('whether `[commands] test` is still what it was at the start is unknown: `verification.definitions.test` was not given');
  } else if (record.definition !== definition) {
    return failed('`[commands] test` or its variables are not what they were when the session started', rerun);
  }
  return { ok: true, record_id: record.id, rerun, reason: null, warnings };
}

/** `path` as `verify changes` writes it: from the top of the git working tree. */
function pathFromTop(path, { top, project_prefix: prefix }, known) {
  // As the list writes it, also with a `\\` in it.
  if (known.has(String(path).trim())) return String(path).trim();
  let name = String(path).trim().replace(/\\/g, '/');
  if (isFilled(top) && name.startsWith(`${top}/`)) name = name.slice(top.length + 1);
  name = name.replace(/^(?:\.\/)+/, '');
  // Written from the project, which may lie below the top.
  const below = isFilled(prefix) ? `${prefix}/${name}` : name;
  return !known.has(name) && known.has(below) ? below : name;
}

/**
 * Compare what `verify changes` says with what was declared. `previous` is the
 * `hashes` of the comparison before, for what changed since then only. Returns
 * `{ problem, undeclared, hashes, testFiles, runs, runsComplete, definitions,
 * redefined }`;
 * `problem` is null, 'no_snapshot' or 'unreadable'.
 */
function judgeChanges(answer, { declared, previous = null }) {
  const nothing = { undeclared: [], hashes: previous || new Map(), testFiles: [], runs: {}, runsComplete: false, definitions: null, redefined: [] };
  const changes = readJsonObject(isPlainObject(answer) ? answer.changes : null);
  if (changes && isFilled(changes.error)) {
    return { ...nothing, problem: /no snapshot/.test(changes.error) ? 'no_snapshot' : 'unreadable' };
  }
  const list = changes && Array.isArray(changes.changed) ? changes.changed : null;
  if (!list || !list.every((c) => isPlainObject(c) && isFilled(c.path)) || list.length !== changes.changed_count) {
    return { ...nothing, problem: 'unreadable' };
  }
  const hashes = new Map(list.map((c) => [c.path, c.hash === undefined ? null : c.hash]));
  // One left out and another listed twice would add up too.
  if (hashes.size !== list.length) return { ...nothing, problem: 'unreadable' };
  const before = previous || new Map();
  const known = new Map([...before, ...hashes]);
  const said = new Set(declared.map((path) => pathFromTop(path, changes, known)));
  // Changed by hand since the comparison before, or since the snapshot.
  const byHand = (c) => {
    if (!before.has(c.path)) return c.during_runs_only !== true;
    const held = before.get(c.path);
    return held !== hashes.get(c.path) && !(Array.isArray(c.run_origins) && c.run_origins.includes(held));
  };
  // What is as it was at the snapshot again is not in the list any more; `restored` names
  // the files among it that commands changed, and from what.
  const origins = new Map(
    (Array.isArray(changes.restored) ? changes.restored : [])
      .filter((r) => isPlainObject(r) && Array.isArray(r.run_origins))
      .map((r) => [r.path, r.run_origins]),
  );
  const putBack = [...before].filter(([path, held]) => !hashes.has(path) && !(origins.get(path) || []).includes(held)).map(([path]) => path);
  const onlyFormatted = (c) =>
    c.during_runs_only === true && Array.isArray(c.run_commands) && c.run_commands.every((name) => name === 'format');
  const named = new Set((Array.isArray(answer.test_files) ? answer.test_files : []).map((path) => pathFromTop(path, changes, hashes)));
  return {
    problem: null,
    undeclared: [...list.filter(byHand).map((c) => c.path), ...putBack].filter((path) => !said.has(path)),
    hashes,
    testFiles: list.filter((c) => c.at_start === true && named.has(c.path) && !onlyFormatted(c)).map((c) => c.path),
    runs: isPlainObject(changes.runs) ? changes.runs : {},
    runsComplete: changes.runs_complete === true,
    definitions: isPlainObject(changes.definitions) ? changes.definitions : null,
    redefined: Array.isArray(changes.redefined) ? changes.redefined.map(String) : [],
  };
}

/** The commands whose definition is not that of the start, or was not when they ran. */
function changedDefinitions(v, changes) {
  if (!changes.definitions) return [];
  return Object.keys(v.definitions).filter(
    (name) => changes.definitions[name] !== v.definitions[name] || changes.redefined.includes(name),
  );
}

/** What the number of recorded runs says about the reported number of fixes; [] when they agree. */
function fixCountWarnings(judged, changes, { commands, mutationsRun, relaunched }) {
  if (changes.problem) return [];
  if (!changes.runsComplete || relaunched) return ['the reported number of fixes was not compared with the recorded runs'];
  // Without test_scoped the whole test also stands for the affected tests and the mutations,
  // after which its record is stale although every file is back.
  const extra = commands.test_scoped || mutationsRun === 0 ? 0 : mutationsRun + 1;
  const expected = judged.fixCount + 1 + extra;
  const ran = changes.runs.test || 0;
  return ran > expected ? [`the whole test ran ${ran} times for ${judged.fixCount} reported fixes`] : [];
}

/** Why a session without a review stage needs one after all; [] when it does not. */
function reviewTriggers(judged, changes, redFixes = []) {
  return [
    ...(redFixes.length > 0 ? ['the agent that confirmed the failing tests changed files itself'] : []),
    ...(changes.testFiles.length > 0 ? [`tests that were there before changed: ${changes.testFiles.join(', ')}`] : []),
    ...(changes.problem ? ['what was changed could not be read'] : []),
    ...(changes.undeclared.length > 0 ? [`changes nobody reported: ${changes.undeclared.join(', ')}`] : []),
    ...(judged.testChanges.length > 0 ? [`tests changed by the verifier: ${judged.testChanges.map((c) => c.file).join(', ')}`] : []),
    ...(judged.behaviourChanges.length > 0
      ? [`public behaviour or a stored format changed: ${judged.behaviourChanges.map((c) => c.what).join('; ')}`]
      : []),
  ];
}

/** The closer's line about work whose checks no recorded run backs; '' when they are backed. */
function unverifiedCloserLine(state, taskIds) {
  if (state !== 'unverified') return '';
  return `- Not verified (no recorded run backs their checks): ${taskIds.join(', ')}. Set each to \`review\`, never \`done\`.`;
}

/** What the manager sets when the session did not pass: started tasks `review`, the others `todo`. */
function taskOutcomes(taskIds, started, reason) {
  return taskIds.map((id) => ({ task_id: id, status: started.has(id) ? 'review' : 'todo', reason }));
}

// --- END GENERATED: verification ---

// How design decisions are handled (skills/design-decisions/SKILL.md), and the
// ones the developer reports carry, over all rounds.
const DECISION_MODE = resolveDecisionMode(_args.decision_mode);
// A manager that need not ask tends to start without telling, too. So the plan
// is an argument: without it nothing starts, and the user sees it in the
// progress display whatever the manager wrote.
const SESSION_PLAN = typeof _args.session_plan === 'string' ? _args.session_plan.trim() : '';
const isGiven = (value) => value !== undefined && value !== null && value !== '';
if (!SESSION_PLAN && (isGiven(_args.decision_mode) || isGiven(_args.dev_isolation))) {
  throw new Error(
    'session-execute: session_plan is missing. Nothing was started. Write the session plan of Step 5 of session-loop to the user as text now (tasks, what runs side by side, where it is merged, checks, how design decisions are handled, what is not in this session), then launch again with that text in session_plan. An approval, or "do not ask me", does not replace it.',
  );
}
// The user can only object to how design decisions are handled when told how.
if (SESSION_PLAN && isGiven(_args.decision_mode)) {
  const other = DECISION_MODE === 'ask' ? 'board' : 'ask';
  if (!new RegExp(`decision_mode["'\`]?\\s*[:=]\\s*["'\`]?${other}\\b`).test(SESSION_PLAN)) {
    throw new Error(
      `session-execute: session_plan does not say how to change the handling of design decisions. Nothing was started. Add the decision block of design-decisions section 1 (all four lines; the third one names \`decision_mode: ${other}\`), show the plan to the user, then launch again.`,
    );
  }
}
if (SESSION_PLAN) log(SESSION_PLAN);
// Developers in worktrees of their own (SPEC-RMAP-017); null without
// dev_isolation, under a single-agent profile, which has one tree, and when
// their output places are shared (SPEC-VFY-009).
const REQUESTED_ISOLATION = resolveIsolation(_args, sessionContext && sessionContext.branch);
const ISOLATION_CHOICE = applyIsolationCheck(
  SINGLE_AGENT_MODE ? null : REQUESTED_ISOLATION,
  resolveIsolationCheck(_args),
);
const ISOLATION = ISOLATION_CHOICE.worktrees;
/** A shared output place: the developers run one at a time in this tree. */
const SHARED_TREE = ISOLATION_CHOICE.verdict === 'shared';
const isolationWarnings = [
  ...(REQUESTED_ISOLATION && SINGLE_AGENT_MODE
    ? [`dev_isolation was not applied: the ${PROFILE} profile runs one agent in the current working tree.`]
    : []),
  ...ISOLATION_CHOICE.warnings,
];
for (const warning of ISOLATION_CHOICE.warnings) log(warning);
// null without args.verification: every prompt and the result are then as before.
const VERIFICATION = resolveVerification(_args.verification, {
  profile: PROFILE,
  developers: dev_assignments.length,
  worktrees: !!ISOLATION,
});
const BATCHED = !!VERIFICATION && VERIFICATION.mode === 'batched';
if (VERIFICATION && VERIFICATION.reason) {
  log(`verification: ${VERIFICATION.requested} was asked for, ${VERIFICATION.mode} runs because ${VERIFICATION.reason}.`);
}
const mergeState = ISOLATION ? createMergeState(dev_assignments.length, ISOLATION.baseSha) : null;
const mergeReport = [];

/** The tasks whose work is not in the integration branch; [] without isolation. */
function currentUnmerged() {
  return ISOLATION ? unmergedTasks(mergeState, dev_assignments) : [];
}

/** What the tester and the reviewer are told about the merged tree; '' without isolation. */
function renderMergedWork() {
  if (!ISOLATION) return '';
  const unmerged = currentUnmerged();
  const left = new Set(unmerged.map((u) => u.task_id));
  return buildMergedWorkSection({
    into: ISOLATION.into,
    head: mergeState.head,
    mergedIds: tasks.map((t) => t.id).filter((id) => !left.has(id)),
    unmerged,
  });
}
let designDecisions = [];
const designDecisionProblems = new Set();

/** Take over the decisions of `reports`; `reports[i]` covers the tasks `owners[i]`. */
function collectDesignDecisions(reports, owners) {
  const { decisions, problems } = extractDesignDecisions(reports.map(reportText), owners);
  designDecisions = mergeDesignDecisions(designDecisions, decisions);
  for (const problem of problems) designDecisionProblems.add(problem);
}

// The manager fetched the session context once; every agent reads the same
// rendered block instead of paying its own handoff_load_context round-trip.
const INJECTED_CONTEXT = buildInjectedContextSection(sessionContext);

const taskMap = {};
for (const t of tasks) {
  taskMap[t.id] = t;
}

const sessionLog = [];
const stageTelemetry = [];
let agentSeq = 0;
let devResults = [];
let integrationResult = null;
let reviewResult = null;

/** Is `taskId` one of `ids`, which may hold bundled ids such as `t1+t2`? */
function coversTask(ids, taskId) {
  return ids.some((id) => String(id).split('+').includes(taskId));
}

// ============================================================
// Helper: build developer prompt
// ============================================================
// `verificationStep` is set in batched mode only: { step, redTaskIds, relaunched }.
function buildDevPrompt(assignment, currentRound, maxRound, reworkSource, verificationStep) {
  // Nothing in a batched prompt may ask the developer to run a command.
  const defaultInstructions = BATCHED ? 'Write tests and code for every done_criteria line' : 'Follow standard TDD flow';
  const assignedTasks = assignment.tasks.map((tid) => taskMap[tid]);
  const taskBriefs = assignedTasks
    .map(
      (t) =>
        `### Task: ${t.id} — ${t.title}\n` +
        `**done_criteria**: ${JSON.stringify(t.done_criteria)}\n` +
        `**spec**: ${t.spec_path || 'none'}\n` +
        `**instructions**: ${t.instructions || defaultInstructions}\n` +
        (t.rework_notes
          ? `**REWORK (${reworkSource} round ${currentRound})**: Previous feedback:\n${t.rework_notes}\n`
          : ''),
    )
    .join('\n---\n');

  const reworkContext =
    `\n## Previous round context\nYour report from round ${currentRound - 1} is available to the tester. ` +
      `Focus rework on the specific findings below. Gates (format, lint, type check) that ` +
      `passed in the previous round on unchanged files do not need re-running — focus on the fix ` +
      `and its directly affected tests.`;

  return [
    BATCHED
      ? `You are a session-developer. Implement the following tasks: write their tests and code. Another agent runs them.`
      : `You are a session-developer. Implement the following tasks using TDD.`,
    ``,
    RESPONSE_LANGUAGE_INSTRUCTION,
    ``,
    `## Session info`,
    `- Session: ${session_id}`,
    `- Branch: ${sessionContext.branch}`,
    `- Round: ${currentRound}/${maxRound} (${reworkSource})`,
    currentRound > 1
      ? `- WARNING: This is a rework round. Fix ${reworkSource} feedback first.`
      : '',
    currentRound > 1 ? reworkContext : '',
    ISOLATION
      ? `\n${buildIsolationSection({
          baseSha: mergeState.head,
          into: ISOLATION.into,
          previous: mergeState.devs[dev_assignments.indexOf(assignment)].pending.map((p) => p.branch),
        })}`
      : '',
    ...(SHARED_TREE ? [`\n${buildSharedTreeSection()}`] : []),
    ``,
    `## Assigned tasks`,
    taskBriefs,
    assignment.extra_context
      ? `\n## Developer-specific context\n${assignment.extra_context}`
      : '',
    VERIFICATION
      ? `\n${buildDeveloperVerificationSection(VERIFICATION, { taskIds: assignment.tasks, ...verificationStep })}`
      : '',
    renderSpecPrepForDeveloper(),
    ``,
    buildDecisionSection(DECISION_MODE, designDecisions.filter((d) => coversTask(assignment.tasks, d.task_id))),
    ``,
    INJECTED_CONTEXT,
    ``,
    buildHandoffContextSection('developer', PROFILE),
    RESOLVED_BUDGETS ? `\n${buildBudgetSection('developer', RESOLVED_BUDGETS.developer)}` : '',
  ]
    .filter(Boolean)
    .join('\n');
}

// ============================================================
// Helper: build elite-developer prompt (single-agent profiles)
// ============================================================
/** Do this task's instructions ask for requirement tracking? */
function tracksRequirements(t) {
  return typeof t.instructions === 'string' && /requirements_tracking\s*:\s*true/i.test(t.instructions);
}

/**
 * `extra_context` the manager attached to developer assignments. The elite
 * agent has no assignment of its own, but what the manager wrote there is still
 * about these tasks, so it is carried over rather than dropped with the split.
 */
function renderEliteExtraContext() {
  const list = Array.isArray(devAssignmentsArg) ? devAssignmentsArg : [];
  const notes = list
    .filter((a) => a && typeof a.extra_context === 'string' && a.extra_context.trim() !== '')
    .map((a) => {
      const scope = Array.isArray(a.tasks) && a.tasks.length > 0 ? a.tasks.join(', ') : 'the whole session';
      return `### For ${scope}\n${a.extra_context.trim()}`;
    });
  return notes.length > 0 ? `\n## Additional context from the manager\n${notes.join('\n\n')}` : '';
}

/**
 * The one prompt of an elite-developer launch: every task of the session, in
 * order, plus the conditions the agent works under.
 *
 * `maxRounds` is passed through as the limit of the agent's own fix loop. The
 * workflow applies the same number to its launches (see the elite loop below),
 * so `currentRound` of `maxRounds` is also the launch count.
 *
 * The "Report format" section is the contract lib/elite-report.js parses: one
 * `## dev result:` block per task, each complete by itself, because each is
 * handed to the closer alone.
 */
function buildElitePrompt(taskList, context, maxRounds, currentRound = 1) {
  const isRework = currentRound > 1;
  const taskBriefs = taskList
    .map((t) => {
      let rework = '';
      if (t.rework_notes) {
        rework = `**REWORK (elite round ${currentRound})**: Still open after the previous round:\n${t.rework_notes}\n`;
      } else if (isRework) {
        rework =
          `**No rework requested**: the previous round left nothing open for this task. Do not redo it. ` +
          `Its previous report stands unless your changes affect it; if they do, re-verify it and report a full block for it.\n`;
      }
      return (
        `### Task: ${t.id} — ${t.title}\n` +
        `**done_criteria**: ${JSON.stringify(t.done_criteria)}\n` +
        `**spec**: ${t.spec_path || 'none'}\n` +
        `**instructions**: ${t.instructions || 'Follow standard TDD flow'}\n` +
        rework
      );
    })
    .join('\n---\n');

  const tracked = taskList.filter(tracksRequirements);
  const trackingSection =
    tracked.length > 0
      ? [
          ``,
          `## Requirements tracking`,
          `These tasks track requirements. In each one's block, list every stable_id you addressed under`,
          `\`### Requirements addressed\`, one line per fact. The session-closer turns those lines into trace`,
          `links and state; do not write them yourself.`,
          ...tracked.map((t) => {
            const linked =
              Array.isArray(t.requirement_ids) && t.requirement_ids.length > 0 ? JSON.stringify(t.requirement_ids) : 'none';
            return `- ${t.id} — pre-linked: ${linked}`;
          }),
        ].join('\n')
      : '';

  return [
    `You are the elite-developer: the only agent that implements, tests, and reviews this session's work.`,
    `No tester and no reviewer runs after you. The session-closer transcribes your report into handoff`,
    `state without re-checking the work behind it.`,
    `\n${RESPONSE_LANGUAGE_INSTRUCTION}`,
    `\n## Session info`,
    `- Session: ${session_id}`,
    `- Branch: ${context.branch}`,
    `- Profile: ${PROFILE}`,
    `- Round: ${currentRound}/${maxRounds} (${isRework ? 'rework' : 'initial'})`,
    `- max_rounds: ${maxRounds} — the limit of your fix loop (stage 6) for each task. What is still open when you`,
    `  reach it goes under \`### pendingFollowups\`; it is never dropped and never downgraded.`,
    isRework ? `- WARNING: This is a rework round. Resolve the open findings first.` : '',
    isRework
      ? `\n## Previous round context\nAn earlier elite-developer launch left its work in the tree and reported the findings under each ` +
        `task's REWORK note as unresolved. Start from the tree as it is: do not redo finished work, resolve what is ` +
        `listed, and verify again. Your context is new, so read the code before relying on any earlier claim.`
      : '',
    `\n## Execution order`,
    `Process the tasks below sequentially, in the order listed, never in parallel: complete all seven stages`,
    `(spec_check, implementation, adversarial_test, full_suite, review, fix_loop, spec_reconcile) for one task`,
    `before starting the next.`,
    `\n## Assigned tasks`,
    taskBriefs,
    renderEliteExtraContext(),
    VERIFICATION
      ? `\n${buildDeveloperVerificationSection(VERIFICATION, { taskIds: taskList.map((t) => t.id) })}`
      : '',
    `\n## Wiring expectation`,
    `**integration_expected = ${INTEGRATION_EXPECTED}**`,
    INTEGRATION_EXPECTED
      ? `This session's work is expected to be reachable from a real entry point. Code that is implemented but` +
        `\nunwired is a BLOCKER finding, even if every test passes.`
      : `This session deliberately builds a foundation and wires it in a later session. Unwired code is not a` +
        `\nfinding here: record what is left unconnected under \`### Wiring\`. The whole-project suite and E2E must` +
        `\nstill pass.`,
    trackingSection,
    `\n${buildDecisionSection(DECISION_MODE, designDecisions)}`,
    `\n## Report format`,
    `Return one \`## dev result: <task_id> <task_title>\` block per task, in the order you processed them.`,
    `Each block is your full Return format for that one task: the status and summary lines, the \`### Task:\``,
    `block with its seven stage sections, and every closing section (\`### Design decisions\`, \`### pendingFollowups\`,`,
    `\`### Actual time\`, \`### done_criteria progress\`, \`### Requirements addressed\`,`,
    `\`### Discovered issues\`).`,
    `\nThe workflow cuts your report at these headings and hands each block, alone, to the session-closer:`,
    `- Start each heading with the exact task id from "Assigned tasks", and never put two tasks under one`,
    `  heading. A task with no block of its own counts as not reported, and the session fails.`,
    `- Do not share a closing section between tasks. \`### Actual time\` in a block is the time spent on that one`,
    `  task, not a total: the closer logs each block's figure against its task, so the blocks add up to your total.`,
    `- Keep headings, field names, and status values exactly as the Return format spells them, in English,`,
    `  whatever the response language. Write \`- None\` under \`### pendingFollowups\` when nothing is open.`,
    `- \`### Requirements addressed\` is required in every block, whether or not the task tracks requirements:`,
    `  the requirement ids the task addressed, one line per fact, or the single line \`- None — <reason>\` when no`,
    `  requirement applies (\`new requirement needed\`, or \`no-trace\` for work outside requirement traceability).`,
    `  Never leave the section out or empty: the closer leaves a task with no requirement link in review.`,
    `- The verdicts are read from each block: the \`#### full_suite\` status, the \`#### review\` status,`,
    `  \`fix_loop\` unresolved, and \`### pendingFollowups\`. Anything left open relaunches an elite-developer with`,
    `  those findings while rounds remain, and is filed as a follow-up task after the last round.`,
    `- Stage times are read from \`- elapsed_ms: <milliseconds>\` under a stage section and reported to the manager`,
    `  as \`stage_timings\`. Write the line only for a stage you timed, with the measured number alone; leave it out`,
    `  otherwise. An estimate is worse than no figure.`,
    isRework
      ? `- This round's blocks replace the previous round's. For a task with a REWORK note, write the complete` +
        `\n  block again: every stage and every done_criteria line, not only what changed.`
      : '',
    renderSpecPrepForDeveloper(),
    `\n${buildInjectedContextSection(context)}`,
    `\n## Handoff context access`,
    `The session context above was fetched once by the manager. Do not call \`handoff_load_context\`: it`,
    `returns what you already have. Your own reads, and the one write you may make (spec text during`,
    `spec_reconcile), are as your instructions define. Every other handoff write belongs to the`,
    `session-closer, which runs after you.`,
  ]
    // Drops the conditional entries that rendered as ''. Blank lines between
    // sections are part of the heading strings, so they survive it.
    .filter(Boolean)
    .join('\n');
}

// ============================================================
// Helper: whole-session report digests
// ============================================================
function renderAllDevReports() {
  return devResults
    .map(
      (r, i) =>
        `## Developer ${dev_assignments[i].dev_label} Report\n${reportText(r) || 'ERROR: No report returned'}`,
    )
    .join('\n\n---\n\n');
}

function renderAnnotatedDevReports(reworkedDevIndices) {
  const reworkedSet = new Set(reworkedDevIndices);
  return devResults
    .map((r, i) => {
      const label = dev_assignments[i].dev_label;
      const tag = reworkedSet.has(i) ? '[Reworked this round]' : '[Unchanged from previous round]';
      return `## Developer ${label} Report ${tag}\n${reportText(r) || 'ERROR: No report returned'}`;
    })
    .join('\n\n---\n\n');
}

// ============================================================
// Helper: build test-stage prompt (combined scoped + integration)
// ============================================================
// `currentRound` is always the shared `mainRound` counter (passed in as
// `mainRound` at the call site) — see the identical note on buildReviewPrompt
// above; the same coupling applies here for the "No basis creep" round-1 check.
function buildTestStagePrompt(currentRound, maxRound, reworkSource, reworkedDevIndices) {
  const reworkNotes = tasks
    .filter((t) => t.rework_notes)
    .map((t) => `### ${t.id} — ${t.title}\n${t.rework_notes}`)
    .join('\n\n');

  const parts = [
    `You are the session's **sole tester**. Every task below has been implemented by a developer.`,
    `There is no other tester — you are responsible for BOTH per-task adversarial verification`,
    `AND whole-project integration testing.`,
    ``,
    RESPONSE_LANGUAGE_INSTRUCTION,
    ``,
    `## Session info`,
    `- Session: ${session_id}`,
    `- Branch: ${sessionContext.branch}`,
    currentRound > 1
      ? `- Rework round: ${currentRound}/${maxRound} (${reworkSource}). Verify the previous findings were addressed.`
      : `- First test pass`,
    ``,
    currentRound === 1
      ? `## No basis creep\nThis is round 1: work through every check in "Your mandate" below and report everything you find now — see "No basis creep across rounds" in your instructions. Do not hold anything back for a hypothetical later round.`
      : `## No basis creep\nThis is round ${currentRound}: verify the previous round's findings were fixed and check whether the rework introduced anything new — see "No basis creep across rounds" in your instructions. A pre-existing defect equally visible in round 1 does not belong here as a fresh FAIL finding; report it (never suppress a real FAIL) but flag it as pre-existing, and prefer a MINOR/NIT over cycling another round when it is small.`,
    ``,
    `## Tasks in this session`,
    tasks
      .map(
        (t) =>
          `### Task: ${t.id} — ${t.title}\n` +
          `**done_criteria**: ${JSON.stringify(t.done_criteria)}\n` +
          `**spec**: ${t.spec_path || 'none'}`,
      )
      .join('\n---\n'),
    ``,
    VERIFICATION ? `${buildTesterVerificationSection(VERIFICATION, { taskIds: tasks.map((t) => t.id) })}\n` : '',
    `## Your mandate — two phases, both required`,
    ``,
    `### Phase 1: Per-task adversarial verification`,
    `For EACH task:`,
    `1. **Mutation check** — break the implementation and confirm the tests go red.`,
    `   If the tests stay green with broken code, the tests prove nothing.`,
    `2. **Old-code check** — would these tests have passed against the old code?`,
    `   If yes, the tests are not testing the new behavior.`,
    `3. **Fallback / error-suppression audit** — audit every error path in the task's`,
    `   scope. A verification, authorization, registration, or integrity failure that`,
    `   turns into "proceed" is a BLOCKER. Judge fallbacks in pairs — a guard that`,
    `   looks fail-open alone may be closed by its counterpart elsewhere.`,
    `4. **done_criteria** — check each criterion is actually met by the implementation.`,
    ``,
    `### Phase 2: Whole-project integration`,
    `1. **Quality gates** — run them ONCE, for the whole tree, exactly as`,
    `   \`CLAUDE.md\` documents (format, lint, type check, test). Report the real counts.`,
    `2. **E2E** — run the project's E2E harness against the real artifact. If it cannot be`,
    `   run, say so and say why. Never silently skip it.`,
    `3. **Wiring** — trace each implemented capability from a real entry point (CLI command,`,
    `   tool dispatch, route, handler registration) down to the new code. A function whose`,
    `   type is right and whose call site does not exist is dead code. Check registration`,
    `   surfaces (dispatch tables, match arms, re-exports, schema enums) and name/type`,
    `   agreement across each seam. If the only callers of a new symbol are its own tests,`,
    `   it is not wired.`,
    `4. **Cross-scope fallback audit** — audit the seams BETWEEN task scopes, and where`,
    `   this session's code meets pre-existing code. A wiring defect hides inside a silent`,
    `   fallback: the lookup misses, a default is returned, every test stays green.`,
    ``,
    `Do not edit production code.`,
    ``,
    `## Wiring expectation`,
    `**integration_expected = ${INTEGRATION_EXPECTED}**`,
    INTEGRATION_EXPECTED
      ? `This session's work is expected to be reachable from a real entry point. Code that is` +
        `\nimplemented but unwired is a **FAIL**, even if every unit test passes.`
      : `This session deliberately builds a foundation and wires it in a later session.` +
        `\nUnwired code is **NOT a failure** here. Record precisely what is left unconnected under` +
        `\n\`### Wiring status\` so the next session knows what it inherits.` +
        `\n**You must still run the whole-project suite and E2E, and they must still pass.**` +
        `\nOnly the wiring verdict is suspended — a broken build is a FAIL either way.`,
    ``,
    `## Developer reports`,
    currentRound > 1 && reworkedDevIndices
      ? renderAnnotatedDevReports(reworkedDevIndices)
      : (renderAllDevReports() || 'No developer reports available'),
    ``,
    reworkNotes ? `## Findings from the previous round (verify these were fixed)\n${reworkNotes}\n` : '',
    renderDecisionsForVerifiers(designDecisions, DECISION_MODE),
    renderMergedWork(),
    ``,
    `## Spec/plan documents`,
    tasks
      .filter((t) => t.spec_path)
      .map((t) => `- ${t.id}: ${t.spec_path}`)
      .join('\n') || 'None',
    ``,
    INJECTED_CONTEXT,
    ``,
    buildHandoffContextSection('integration-tester', PROFILE),
    RESOLVED_BUDGETS ? `\n${buildBudgetSection('integration-tester', RESOLVED_BUDGETS['integration-tester'])}` : '',
    ``,
    `## Attributing findings`,
    `Attribute findings to the specific task ID when possible. Use \`task_id: "*"\` for`,
    `cross-cutting defects that belong to no single task (wiring seams, shared infrastructure).`,
    REJECTION_RULE,
  ];

  return parts.filter(Boolean).join('\n');
}

// ============================================================
// Helper: build reviewer prompt
// ============================================================
// `reviewRound` is always the shared `mainRound` counter (passed in as
// `reviewRound: mainRound` at the call site) — Stage 3 runs at most once per
// main-loop iteration, so "round 1 for the reviewer" and "round 1 of the main
// loop" currently coincide. If a future change ever lets Stage 3 run more or
// fewer times than the main loop iterates, this function's round-1 framing
// (used for the "No basis creep" instruction below) would need its own
// counter instead of reusing mainRound. Batched mode, where the two differ,
// passes the number of reviewer launches.
function buildReviewPrompt(opts) {
  const { isLastRound, reviewRound, maxRounds = MAX_ROUNDS } = opts;

  const allDevReports = renderAllDevReports();
  const testReport = reportText(integrationResult) || 'No test report available';

  const parts = [
    `You are a session-reviewer. Review the overall implementation quality of this session.`,
    ``,
    RESPONSE_LANGUAGE_INSTRUCTION,
    ``,
    `## Session info`,
    `- Session: ${session_id}`,
    reviewRound
      ? `- Round: ${reviewRound}/${maxRounds}`
      : `- Review (first pass)`,
    `- Tasks: ${tasks.map((t) => `${t.id} (${t.title})`).join(', ')}`,
    ``,
    `## Your scope`,
    ...(BATCHED
      ? [
          `The developers ran nothing. One agent then ran the recorded checks, checked every done_criteria line against the code,`,
          `ran the whole-project suite, E2E, and wiring check, and fixed what failed itself. No adversarial pass was made over`,
          `each task beyond the mutation checks below. You have its report below.`,
        ]
      : [
          `A tester has already verified every task adversarially AND run the whole-project suite,`,
          `E2E, and wiring check. You have its report below.`,
        ]),
    ``,
    `Judge:`,
    `- whether the tester's verification was sufficient (did it perform mutation checks? is`,
    `  its fallback / error-suppression audit substantive, or an omitted section?),`,
    `- whether **the test code itself is correct** — an assertion encoding the wrong expectation`,
    `  defends the bug; a test that would have passed against the old code proves nothing,`,
    `- the spec, the architecture, and whether the session coheres as a whole.`,
    ``,
    `Do not re-run quality gates or E2E — the tester already did. Focus on design and`,
    `correctness that automated checks cannot catch.`,
    ``,
    ...(BATCHED
      ? [
          renderBatchedReview(reviewRound),
          ``,
        ]
      : []),
    REJECTION_RULE,
    ``,
    reviewRound === 1
      ? `## No basis creep\nThis is round 1: work through every perspective and report everything you find now — see "No basis creep across rounds" in your instructions. Do not hold anything back for a hypothetical later round.`
      : `## No basis creep\nThis is round ${reviewRound}: verify your previous findings were fixed and check whether the rework introduced anything new — see "No basis creep across rounds" in your instructions. A pre-existing defect you could have caught in round 1 does not belong here as a fresh finding; prefer fixing small things yourself over another rework round.`,
    ``,
    `## Developer reports`,
    allDevReports,
    ``,
    `## Tester report`,
    testReport,
    ``,
    renderDecisionsForVerifiers(designDecisions, DECISION_MODE),
    renderMergedWork(),
    ``,
    `## Spec/plan documents`,
    tasks
      .filter((t) => t.spec_path)
      .map((t) => `- ${t.id}: ${t.spec_path}`)
      .join('\n') || 'None',
    ``,
    INJECTED_CONTEXT,
    ``,
    buildHandoffContextSection('reviewer', PROFILE, {
      allowDeferredWiringWrite: true,
    }),
    RESOLVED_BUDGETS ? `\n${buildBudgetSection('reviewer', RESOLVED_BUDGETS.reviewer)}` : '',
  ];

  if (isLastRound) {
    parts.push(
      ``,
      `## Final round`,
      `This is the **final round** (round ${reviewRound}/${maxRounds}). There is no special`,
      `escalation behavior for you to apply: report your real verdict and \`findings[]\` exactly`,
      `as you would any other round. If you are still not APPROVE, the manager — not you — will`,
      `read your findings and file follow-up tasks for whatever remains unresolved, so the`,
      `session can complete instead of failing outright. Do not call any handoff write for this`,
      `beyond Trigger A (deferred-wiring).`,
    );
  }

  return parts.join('\n');
}

// ============================================================
// Helper: build closer prompt (Stage 4 — automated Step 6)
// ============================================================
// The note the closer appends (notes_append) to a task it leaves in `review`
// because it has no requirement link. Fixed wording, the same as in
// agents/session-closer.md (pinned by lib/session-closer.agent.test.js).
const REQUIREMENT_LINK_MISSING_NOTE =
  'Requirement link missing: this task has no requirement link, so it was left in review instead of done. '
  + 'Link it to the requirement it implements (handoff_update_task requirement_ids; handoff_trace_propose suggests candidates), '
  + 'or add the label no-trace if it is deliberately outside requirement traceability, then mark it done.';

function renderPendingFollowupsForCloser() {
  if (pendingFollowups.length === 0) return 'None';
  return pendingFollowups
    .map((f) => `- ${f.task_id || '(session)'} [${f.severity || 'unknown'}] (${f.source}): ${f.problem}`)
    .join('\n');
}

/** How step 4 changes when the developers worked in worktrees; '' without isolation. */
function renderMergeStateForCloser() {
  return ISOLATION ? buildUnmergedCloserSection({ into: ISOLATION.into, unmerged: currentUnmerged() }) : '';
}

// Read-only prompt: the verifier reports what is on disk and never judges or fixes.
function buildCloserVerifierPrompt(taskIds) {
  return [
    `You are a session-closer-verifier. Read each task below back from disk and report its status, its checked done_criteria and its orphan value. Do not change anything.`,
    ``,
    `Tasks to read back: ${taskIds.join(', ')}`,
    ``,
    `For every task call handoff_get_task(task_id, include_orphan: true) (or the CLI \`handoff-mcp task get --task-id <id> --include-orphan true --project-dir .\`) and return, per task: task_id, status, checked_indices (the 0-based indices of the done_criteria whose "checked" is true), and orphan (the response's "orphan" field, true or false, verbatim; leave it out when the response has none). A task in review with orphan true is an expected state (the closer leaves a task with no requirement link in review): report it as it is. If a task cannot be read, return it with status "", checked_indices [] and an error message.`,
    ...(ISOLATION
      ? [`Return awaiting_merge for every task as well: true when the task's "labels" include "awaiting-merge", else false. A task in review with that label is an expected state (its branch is not merged yet).`]
      : []),
    `Return only the structured result; error text may be in any language.`,
  ].join('\n');
}

function buildCloserPrompt() {
  const taskBlocks = tasks
    .map((t) => {
      const index = devResults.findIndex((_, i) => dev_assignments[i].tasks.includes(t.id));
      const report = index >= 0 ? reportText(devResults[index]) : null;
      const linked = Array.isArray(t.requirement_ids) && t.requirement_ids.length > 0
        ? JSON.stringify(t.requirement_ids)
        : 'none pre-linked';
      return [
        `### Task: ${t.id} — ${t.title}`,
        `**done_criteria** (0-based index order): ${JSON.stringify(t.done_criteria)}`,
        `**requirement_ids already linked**: ${linked}`,
        `**Developer report**:`,
        report || 'ERROR: No report returned',
      ].join('\n');
    })
    .join('\n\n---\n\n');

  const reviewVerdictLine = reviewResult !== null && reviewResult !== undefined
    ? `- Review verdict: ${normalizeReviewVerdict(reviewResult)}`
    : '';

  return [
    `You are a session-closer. Perform the manager's Step 6 (task close-out) for this session.`,
    ``,
    RESPONSE_LANGUAGE_INSTRUCTION,
    ``,
    `## Session info`,
    `- Session: ${session_id}`,
    `- Branch: ${sessionContext.branch}`,
    `- Tasks: ${tasks.map((t) => t.id).join(', ')}`,
    ``,
    `## Verification verdicts`,
    `- Integration verdict: ${normalizeIntegrationVerdict(integrationResult)}`,
    reviewVerdictLine,
    unverifiedCloserLine(batched.state, TASK_IDS),
    `- Pending follow-ups (unresolved findings):`,
    renderPendingFollowupsForCloser(),
    ``,
    renderWaitingForCloser(designDecisions, DECISION_MODE),
    renderMergeStateForCloser(),
    `## Your procedure (per task, independently)`,
    `1. For every \`met: true\` line under \`### done_criteria progress\` in the task's developer`,
    `   report, call \`handoff_check_criterion(task_id, criterion_index, checked=true)\`.`,
    `   Use the index printed in the report; it matches the done_criteria order above.`,
    `2. Read the report's \`### Requirements addressed\` section. A line starting with \`- None\` says`,
    `   that no requirement applies and names no stable_id: extract nothing from it. From every other`,
    `   line extract the stable_id and call \`handoff_trace_update(task_id, ops: [{op: 'link', item:`,
    `   <stable_id>, role: 'implements'}, {op: 'set', item: <stable_id>, dev_stage: 'implemented'}])\`.`,
    `3. Link the same stable_ids (plus any pre-linked above, except plan items: ids starting with`,
    `   \`PL-\` stay linked by themselves) with \`handoff_update_task(task={id, requirement_ids: [...]})\`.`,
    `4. Set status. First, after steps 2 and 3, read the task with`,
    `   \`handoff_get_task(task_id, include_orphan: true)\` and take its \`orphan\` field as it is`,
    `   (never decide it yourself from task_links or labels):`,
    `   - \`orphan: true\` (no requirement link): set status to \`review\`, never \`done\`, and in the same`,
    `     \`handoff_update_task\` call pass \`notes_append\` with exactly this text:`,
    `     "${REQUIREMENT_LINK_MISSING_NOTE}"`,
    `     Report \`requirement_link_missing: true\` for the task and add a line to \`warnings\`. This is a`,
    `     finished close-out, not a failure. If the call is rejected with \`orphan_guard: ...\` (the project`,
    `     blocks orphans), do not pass force: leave the status, append the note with a notes_append-only`,
    `     call, and report \`status_set: unchanged\` with the rejected call in \`ops_failed\`.`,
    `   - \`orphan: false\` (a linked task, a \`no-trace\` task, any task of a project with no layer`,
    `     document), or no \`orphan\` key at all (an older server): go on as below.`,
    `   - the read fails: set status to \`review\` and add {op: 'orphan_check', error} to \`ops_failed\`.`,
    `   Otherwise \`done\` only if the integration verdict is PASS or PASS_WITH_NITS, the review`,
    `   verdict (when shown) is APPROVE, no pending follow-up names this task, and every`,
    `   done_criteria index is checked. Otherwise set status to \`review\` — a task that is not`,
    `   fully verified must not be marked done. Use \`handoff_update_task(task={id, status})\`.`,
    `4b. Read the \`### Actual time\` line of the developer report and call`,
    `   \`handoff_log_time(task_id, hours)\` with exactly that number of hours (never round up or`,
    `   estimate); report it as \`hours_logged\`. If the report has no time, log nothing, omit`,
    `   \`hours_logged\` and say so in notes (not a failure). When one report covers several tasks,`,
    `   log its total against the first task only. A failed call goes in \`ops_failed\` as`,
    `   {op: 'log_time', error}.`,
    `5. If a call fails for one task, record it in that task's \`ops_failed\` ({op, error}) and`,
    `   continue with the remaining tasks. Never abort the whole close-out for one task's error.`,
    `   A call you could not attempt (no handoff tool and no working CLI) goes in that task's`,
    `   \`unexecuted_ops\` ({op, reason}). Never skip a call silently and never report a task as`,
    `   closed when one of its calls failed.`,
    `6. If you could not process a task at all (no handoff tool and no working CLI) or its status`,
    `   call was never made or failed, set \`status_set\` to \`unchanged\` (never an empty string and`,
    `   never a guessed status), list the calls in \`unexecuted_ops\` / \`ops_failed\`, and, if you`,
    `   could not do anything at all, also set the top-level \`error\`.`,
    ``,
    `Do not edit code or re-run tests. Report exactly what you did in the structured result.`,
    ``,
    `## Developer reports`,
    taskBlocks,
  ]
    .filter((line) => line !== '')
    .join('\n');
}

// The trace tier (when given) sets the spec scope; otherwise the pipeline profile does.
// Shared by Stage 0 (spec-writer) and Stage 3.5 (spec-reconciler) so the layers a
// session generates are exactly the layers it reconciles. `full` adds detailed_spec +
// unit_test; standard stays at basic_spec + system_test.
function specScopeIsFull() {
  return (TRACE_PROFILE || PROFILE) === 'full';
}

// ============================================================
// Helper: spec-writer prompt + result handling (Stage 0)
// ============================================================
function buildSpecWriterPrompt() {
  const full = specScopeIsFull();
  const taskBlocks = tasks
    .map((t) => {
      const linked = Array.isArray(t.requirement_ids) && t.requirement_ids.length > 0
        ? JSON.stringify(t.requirement_ids)
        : 'none pre-linked (use handoff_get_task links)';
      return [
        `### Task: ${t.id} — ${t.title}`,
        `**done_criteria**: ${JSON.stringify(t.done_criteria)}`,
        `**spec**: ${t.spec_path || 'none'}`,
        `**requirement_ids**: ${linked}`,
        `**Instructions**:`,
        t.instructions || 'None',
      ].join('\n');
    })
    .join('\n\n---\n\n');

  return [
    `You are a session-spec-writer. Prepare the specs for this session before implementation starts (Stage 0, Spec-Prep).`,
    ``,
    RESPONSE_LANGUAGE_INSTRUCTION,
    ``,
    `## Session info`,
    `- Session: ${session_id}`,
    `- Branch: ${sessionContext.branch}`,
    `- Tasks: ${tasks.map((t) => t.id).join(', ')}`,
    `- profile: ${PROFILE}`,
    ...(TRACE_PROFILE ? [`- trace_profile: ${TRACE_PROFILE}`] : []),
    ``,
    `## Scope`,
    full
      ? `- Generate missing \`basic_spec\` and \`detailed_spec\` items, then scaffold \`system_test\` and \`unit_test\` (full profile).`
      : `- Generate missing \`basic_spec\` items, then scaffold \`system_test\` (standard profile). Do not generate detailed_spec or unit_test.`,
    ``,
    `## Rules`,
    `- Follow agents/session-spec-writer.md. Derive each basic_spec from the task's requirement and the`,
    `  instructions below; every item carries \`refines: <REQ-xxx>\`.`,
    `- Judge \`confidence\` (high/medium/low) per item. Keep a \`(要確認)\` marker on low items and list them in`,
    `  \`low_confidence_items\`. Never invent requirements.`,
    `- Idempotent: a requirement that already has a basic_spec is skipped, never overwritten.`,
    `- Finish with the checker pass and report it as \`checker_result\` (PASS only if truly clean).`,
    `- Do not edit source code. Do not call \`handoff_load_context\`.`,
    `- Return the structured result: specs_generated[], scaffolds_created[], low_confidence_items[], checker_result.`,
    ``,
    `## Tasks`,
    taskBlocks,
    ``,
    INJECTED_CONTEXT,
  ].join('\n');
}

/**
 * Fold a spec-writer result into the workflow's outputs. Never throws: a spec-writer
 * problem must not block implementation, but it must never read as "specs are ready".
 *
 *  - crash / malformed result -> warning + report carrying `error`
 *  - checker_result missing or not PASS -> warning (the specs are unverified)
 *  - low_confidence_items -> one warning each (the human must confirm them)
 */
function foldSpecWriterResult(result) {
  const warnings = [];
  const arr = (v) => (Array.isArray(v) ? v.filter((x) => x && typeof x === 'object') : []);

  if (result === null || result === undefined || typeof result !== 'object' || Array.isArray(result)) {
    const report = {
      error: 'spec-writer returned no structured result (crashed or skipped)',
      specs_generated: [],
      scaffolds_created: [],
      low_confidence_items: [],
      checker_result: null,
    };
    warnings.push(
      `Spec-prep failed (${report.error}). Specs were NOT prepared — implementation proceeded without generated basic_spec/system_test.`,
    );
    return { report, warnings };
  }

  const checker = result.checker_result && typeof result.checker_result === 'object' ? result.checker_result : null;
  const report = {
    ...result,
    specs_generated: arr(result.specs_generated),
    scaffolds_created: arr(result.scaffolds_created),
    low_confidence_items: arr(result.low_confidence_items),
    checker_result: checker,
  };

  if (!checker || (checker.verdict !== 'PASS' && checker.verdict !== 'FAIL')) {
    warnings.push('Spec-prep: the spec-writer returned no valid checker_result — generated specs are unverified.');
  } else if (checker.verdict === 'FAIL') {
    const issues = Array.isArray(checker.issues) && checker.issues.length > 0 ? checker.issues.join('; ') : '(no issues listed)';
    warnings.push(`Spec-prep: checker FAILED the generated specs — review them before trusting: ${issues}`);
  }
  for (const item of report.low_confidence_items) {
    warnings.push(
      `Spec-prep: low-confidence spec ${item.stable_id || '(unnamed)'} (要確認): ${item.reason || '(no reason given)'}`,
    );
  }
  if (Array.isArray(result.warnings)) {
    warnings.push(...result.warnings.map((w) => `Spec-prep: ${w}`));
  }
  return { report, warnings };
}

/**
 * The developer-facing digest of Stage 0: which specs and scaffolds now exist, and
 * how far to trust them. Empty when the stage did not run or produced nothing.
 */
function renderSpecPrepForDeveloper() {
  if (!specPrepReport || specPrepReport.error) return '';
  const specs = specPrepReport.specs_generated.map(
    (s) => `- ${s.stable_id} (${s.layer}${s.refines ? `, refines ${s.refines}` : ''}${s.confidence ? `, ${s.confidence}` : ''})`,
  );
  const scaffolds = specPrepReport.scaffolds_created.map(
    (s) => `- ${s.stable_id} (${s.layer}${s.verifies ? `, verifies ${s.verifies}` : ''})`,
  );
  if (specs.length === 0 && scaffolds.length === 0) return '';
  const checker = specPrepReport.checker_result;
  const trust = checker && checker.verdict === 'PASS'
    ? 'The spec checker passed these. Low-confidence items (要確認) still need confirming.'
    : 'These specs are unverified (the spec checker did not pass them): treat them as a draft, and flag any contradiction with the requirement.';
  return [
    ``,
    `## Spec-Prep (Stage 0) — specs generated for this session`,
    trust,
    ...(specs.length > 0 ? [`Specs:`, ...specs] : []),
    ...(scaffolds.length > 0 ? [`Verification scaffolds:`, ...scaffolds] : []),
  ].join('\n');
}

// ============================================================
// Helper: spec-reconciler prompt + result handling (Stage 3.5)
// ============================================================
function buildSpecReconcilerPrompt(mode) {
  const taskBlocks = tasks
    .map((t) => {
      const index = devResults.findIndex((_, i) => dev_assignments[i].tasks.includes(t.id));
      const report = index >= 0 ? reportText(devResults[index]) : null;
      const linked = Array.isArray(t.requirement_ids) && t.requirement_ids.length > 0
        ? JSON.stringify(t.requirement_ids)
        : 'none pre-linked';
      return [
        `### Task: ${t.id} — ${t.title}`,
        `**done_criteria**: ${JSON.stringify(t.done_criteria)}`,
        `**requirement_ids**: ${linked}`,
        `**Instructions** (evidence of intended contract changes):`,
        t.instructions || 'None',
        `**Developer report**:`,
        report || 'ERROR: No report returned',
      ].join('\n');
    })
    .join('\n\n---\n\n');

  const modeLine = mode === 'audit'
    ? `mode: audit — READ-ONLY. The session ended with unresolved findings, so do not write specs for code that failed verification. Detect and report only.`
    : `mode: apply — update specs for intended changes, then clear the suspects you resolved.`;

  const scopeLines = specScopeIsFull()
    ? [
        `- Reconcile \`basic_spec\` and \`detailed_spec\` items against the code (full profile).`,
        `- Detect right-hand impact on \`system_test\` and \`unit_test\` items as \`verification_impacts\`.`,
        `- Every \`detailed_spec\` item \`refines\` a \`basic_spec\` item: when a basic_spec changes, propagate`,
        `  the check to the detailed_spec items that refine it (and on to their unit_test verifiers).`,
      ]
    : [
        `- Reconcile \`basic_spec\` items against the code; detect right-hand impact on \`system_test\` items.`,
      ];

  return [
    `You are a session-spec-reconciler. Sync the specs with what this session implemented (Stage 3.5, before Close).`,
    ``,
    RESPONSE_LANGUAGE_INSTRUCTION,
    ``,
    `## Session info`,
    `- Session: ${session_id}`,
    `- Branch: ${sessionContext.branch}`,
    `- Tasks: ${tasks.map((t) => t.id).join(', ')}`,
    `- Integration verdict: ${normalizeIntegrationVerdict(integrationResult)}`,
    `- Pending follow-ups (unresolved findings):`,
    renderPendingFollowupsForCloser(),
    ``,
    `## ${modeLine}`,
    ``,
    `## Scope`,
    ...scopeLines,
    ``,
    `## Rules`,
    `- Follow agents/session-spec-reconciler.md: find drift with \`handoff_trace_lint(rules: ["code_drift"])\``,
    `  and \`handoff_trace_suspect(include_informational: true)\`, compare basic_spec items with the code, and detect right-hand`,
    `  impact (system_test / acceptance) as \`verification_impacts\`.`,
    `- Update a spec only with evidence of an intended change in the task's requirement,`,
    `  done_criteria, or instructions below. Code that contradicts a spec with no such evidence is`,
    `  a \`contract_ambiguity\` (set \`task_id\`) — never justify it by describing what the code does.`,
    `- Do not edit source code. Do not call \`handoff_load_context\`.`,
    ...(BATCHED
      ? [
          `- Change nothing outside \`.handoff/\`, also in apply mode: this session was compared with what was reported, and`,
          `  any other change now fails it. Report a repository document that needs an update as a \`contract_ambiguity\`.`,
        ]
      : []),
    `- Return the structured result: reconciled[], contract_ambiguities[], trace_updates[], verification_impacts[].`,
    ``,
    `## Tasks and developer reports`,
    taskBlocks,
  ].join('\n');
}

/**
 * Fold a spec-reconciler result into the workflow's outputs. Never throws:
 * a reconciler problem must not fail a session whose work already passed
 * verification, but it must also never read as "specs are in sync".
 *
 *  - contract_ambiguities -> follow-ups (the closer then keeps the named task in `review`)
 *  - verification_impacts -> manager warnings (right-hand docs may need re-verification)
 *  - audit mode with non-empty trace_updates -> warning (audit is read-only)
 *  - crash / malformed result -> warning + report carrying `error`
 */
function foldSpecReconcilerResult(result, mode) {
  const warnings = [];
  const followups = [];
  const arr = (v) => (Array.isArray(v) ? v.filter((x) => x && typeof x === 'object') : []);

  if (result === null || result === undefined || typeof result !== 'object') {
    const report = {
      mode,
      error: 'spec-reconciler returned no structured result (crashed or skipped)',
      reconciled: [],
      contract_ambiguities: [],
      trace_updates: [],
      verification_impacts: [],
    };
    warnings.push(
      `Spec-reconcile failed (${report.error}). Specs were NOT verified against the implementation — check drift manually (handoff_trace_lint rules=["code_drift"]).`,
    );
    return { report, warnings, followups };
  }

  const report = {
    ...result,
    mode: result.mode || mode,
    reconciled: arr(result.reconciled),
    contract_ambiguities: arr(result.contract_ambiguities),
    trace_updates: arr(result.trace_updates),
    verification_impacts: arr(result.verification_impacts),
  };

  for (const a of report.contract_ambiguities) {
    const where = [a.stable_id, a.location].filter(Boolean).join(' @ ');
    followups.push({
      source: 'spec-reconciler',
      crashed: false,
      task_id: typeof a.task_id === 'string' && TASK_IDS.includes(a.task_id) ? a.task_id : '*',
      severity: 'MAJOR',
      location: a.location || null,
      problem: `contract_ambiguity${where ? ` (${where})` : ''}: ${a.detail || '(no description)'}`,
    });
  }
  for (const v of report.verification_impacts) {
    warnings.push(
      `Spec-reconcile: ${v.stable_id}${v.layer ? ` (${v.layer})` : ''} may need re-verification: ${v.reason || '(no reason given)'}`,
    );
  }
  if (report.mode === 'audit' && report.trace_updates.length > 0) {
    warnings.push(
      `Spec-reconcile: audit mode is read-only but the reconciler reported ${report.trace_updates.length} trace_updates — it may have written to specs/trace despite the audit restriction. Verify manually.`,
    );
  }
  if (Array.isArray(result.warnings)) {
    warnings.push(...result.warnings.map((w) => `Spec-reconcile: ${w}`));
  }
  return { report, warnings, followups };
}

// ============================================================
// Monotonic clock — graceful degradation in restricted runtimes
// ============================================================
// Workflow scripts block Date.now(), new Date(), and Math.random() for
// resume correctness. performance.now() is also unavailable. This helper
// tries every known monotonic source and falls back to null so timing
// is absent rather than crashing the workflow.
function _now() {
  try { if (typeof performance !== 'undefined' && performance.now) return performance.now(); } catch {}
  try { return Date.now(); } catch {}
  return null;
}

// ============================================================
// Telemetry wrapper — records per-invocation metadata
// ============================================================
async function trackedAgent(prompt, opts, extra) {
  const seq = agentSeq++;
  const roleBudget = RESOLVED_BUDGETS && extra.role ? RESOLVED_BUDGETS[extra.role] || null : null;
  const t0 = _now();
  const entry = {
    seq,
    round: extra.round,
    stage: extra.stage,
    role: extra.role,
    label: opts.label,
    model: opts.model || null,
    effort: opts.effort || null,
    agentType: opts.agentType || null,
    task_ids: extra.task_ids || null,
    budget: roleBudget,
    elapsed_ms: null,
    crashed: false,
    verdict: null,
  };
  const result = await agent(prompt, opts);
  entry.elapsed_ms = t0 !== null ? Math.round(_now() - t0) : null;
  entry.crashed = result === null || result === undefined;
  if (!entry.crashed && typeof result === 'object' && result !== null) {
    entry.verdict = result.verdict || null;
  }
  stageTelemetry.push(entry);
  return result;
}

// ============================================================
// Helper: launch the tester or the reviewer
// ============================================================
// Verdicts that had to be asked for twice, for the manager (`warnings`).
const verdictWarnings = [];

const REJECTION_RULE =
  'A rejection needs at least one finding that says what is wrong and where. Never return a '
  + 'placeholder report: a rejection without content cannot be reworked and is discarded.';

/** The verdict of a result that may be structured or a plain report. */
function verdictOf(result) {
  if (isRejection(result)) return normalizeTestVerdict(result) === 'FAIL' ? 'FAIL' : 'REQUEST_CHANGES';
  return (result && result.verdict) || 'no readable verdict';
}

/**
 * Launch a verdict agent. A rejection that says nothing (isEmptyRejection) is
 * not passed on: the same role is asked once more, outside the round count.
 * When that says nothing either, the agent counts as crashed and the caller
 * gets `null`, which is never a pass. What was discarded is quoted in the
 * warning, and files the first launch edited (`repairs`) stay on record.
 */
async function launchVerdictAgent(prompt, opts, extra) {
  const first = await trackedAgent(prompt, opts, extra);
  // Batched mode only: the reviewer did not review, because the whole test has no passing record.
  if (first && first.no_passing_record === true) return first;
  if (!isEmptyRejection(first)) return dropEmptyFindings(first);

  const verdict = verdictOf(first);
  const repairs = Array.isArray(first.repairs) ? first.repairs : [];
  const pathsOf = (list) => [...new Set(list.flatMap((r) => (r && r.changed_paths) || []))].join(', ');
  log(`${opts.label} returned ${verdict} without findings or a report — asking once more.`);
  const again = await trackedAgent(
    [
      prompt,
      ``,
      `## Your previous report was empty`,
      `An earlier launch in your role returned ${verdict} for this round with no findings and no usable`,
      `report, so its results are lost. Do the verification again and report what you find.`,
      ...(repairs.length > 0
        ? [`It also edited these files, which are still changed. Check those edits too: ${pathsOf(repairs)}`]
        : []),
      REJECTION_RULE,
    ].join('\n'),
    { ...opts, label: `${opts.label}:retry` },
    extra,
  );
  const discarded = JSON.stringify(reportText(first)).slice(0, 500);
  const crashed = again === null || again === undefined;
  if (!crashed && !isEmptyRejection(again)) {
    verdictWarnings.push(
      `empty_rejection: the ${opts.label} returned ${verdict} without content in round ${extra.round}; `
        + `asked again, it returned ${verdictOf(again)}. Discarded report: ${discarded}`,
    );
    const kept = dropEmptyFindings(again);
    if (repairs.length === 0 || typeof kept !== 'object') return kept;
    return { ...kept, repairs: [...repairs, ...(Array.isArray(kept.repairs) ? kept.repairs : [])] };
  }

  const entry = stageTelemetry[stageTelemetry.length - 1];
  entry.crashed = true;
  entry.verdict = null;
  const edited = pathsOf([...repairs, ...(!crashed && Array.isArray(again.repairs) ? again.repairs : [])]);
  verdictWarnings.push(
    `empty_rejection: the ${opts.label} returned ${verdict} without content in round ${extra.round} and `
      + `${crashed ? 'crashed' : 'did so again'} when asked again. It counts as crashed: treat the work as not verified. `
      + `Discarded report: ${discarded}`
      + (crashed ? '' : `, then ${JSON.stringify(reportText(again)).slice(0, 500)}`)
      + (edited ? `. It edited these files, which nobody has checked: ${edited}` : ''),
  );
  return null;
}

/** Time a stage took in a round, a second request included. */
function stageElapsed(round, stage) {
  const times = stageTelemetry.filter((e) => e.round === round && e.stage === stage).map((e) => e.elapsed_ms);
  return times.length === 0 || times.includes(null) ? null : times.reduce((a, b) => a + b, 0);
}

// ============================================================
// Helper: launch one developer
// ============================================================
function launchDeveloper(devIndex, currentRound, maxRound, reworkSource, phaseLabel, verificationStep) {
  const assignment = dev_assignments[devIndex];
  return trackedAgent(buildDevPrompt(assignment, currentRound, maxRound, reworkSource, verificationStep), {
    label: `dev:${assignment.dev_label}${verificationStep && verificationStep.relaunched ? ':retry' : ''}`,
    phase: phaseLabel,
    agentType: 'handoff-task-loop:session-developer',
    model: assignment.model_override || DEV_MODEL,
    effort: effortForRole(PROFILE, 'developer'),
    ...(ISOLATION ? { isolation: 'worktree' } : {}),
  }, { round: currentRound, stage: 'implement', role: 'developer', task_ids: assignment.tasks });
}

/** Like `parallel`, but each thunk starts when the one before it has ended. */
async function oneAtATime(thunks) {
  const results = [];
  for (const thunk of thunks) results.push(...(await parallel([thunk])));
  return results;
}

/**
 * Merge the branches the developers `devIndexes` reported, and those still
 * unmerged from earlier rounds. `crashed` when the merger returned nothing:
 * what is merged is then unknown.
 */
async function runMergeStage(round, devIndexes) {
  const unreported = recordBranches(mergeState, devIndexes, devResults.map(reportText));
  const branches = pendingBranches(mergeState);
  if (branches.length === 0) return { crashed: false, failures: unreported };

  phase('Merge');
  log(`--- Round ${round}/${EFFECTIVE_MAX_ROUNDS} | Merge | ${branches.length} branch(es) into ${ISOLATION.into} ---`);
  const result = await trackedAgent(
    buildMergePrompt({ into: ISOLATION.into, allowDefaultBranch: ISOLATION.allowDefaultBranch, branches }),
    {
      label: 'merger',
      phase: 'Merge',
      agentType: 'handoff-task-loop:session-merger',
      model: MERGER_MODEL,
      effort: MERGER_EFFORT,
      schema: MERGE_SCHEMA,
    },
    { round, stage: 'merge', role: 'merger', task_ids: TASK_IDS },
  );
  const crashed = !result || !Array.isArray(result.results);
  const failures = crashed ? [] : foldMergeResult(mergeState, result);
  mergeReport.push({
    round,
    results: crashed ? [] : result.results,
    ...(result && result.error ? { error: result.error } : {}),
  });
  sessionLog.push({
    round,
    phase: 'merge',
    merged: branches.length - failures.length,
    unmerged: failures.map((f) => ({ branch: f.branch, reason: f.reason })),
  });
  return { crashed, failures: [...unreported, ...failures] };
}

// ============================================================
// Helper: the review stage
// ============================================================
/** Launch the reviewer and record its verdict in `reviewResult`, the log and the ledger. */
async function runReviewStage({ reviewRound, maxRounds, isLastRound, devsToLaunch }) {
  phase('Review');
  log(`--- Round ${mainRound}/${maxRounds} | Review ---`);
  reviewStageRan = true;

  reviewResult = await launchVerdictAgent(
    buildReviewPrompt({ isLastRound, reviewRound, maxRounds }),
    {
      label: 'reviewer',
      phase: 'Review',
      agentType: 'handoff-task-loop:session-reviewer',
      model: REVIEWER_MODEL,
      effort: effortForRole(PROFILE, 'reviewer'),
      schema: BATCHED ? BATCHED_REVIEW_SCHEMA : REVIEW_VERDICT_SCHEMA,
    },
    { round: mainRound, stage: 'review', role: 'reviewer', task_ids: TASK_IDS },
  );

  sessionLog.push({
    round: mainRound,
    phase: 'review',
    verdict: normalizeReviewVerdict(reviewResult),
    summary: reportText(reviewResult)
      ? reportText(reviewResult).substring(0, 500)
      : 'AGENT_ERROR',
  });

  gateLedger.record({
    round: mainRound,
    stage: 'review',
    role: 'reviewer',
    verdict: normalizeReviewVerdict(reviewResult),
    devsToLaunch,
    agentSeq: stageTelemetry.length - 1,
    elapsed_ms: stageElapsed(mainRound, 'review'),
  });
}

// ============================================================
// Verdict / rework-note logic
// ============================================================
// --- BEGIN GENERATED: verdict-logic (source: lib/verdict-logic.js) ---
// AUTO-GENERATED — DO NOT EDIT BY HAND.
// Source: plugin-task-loop/workflows/lib/verdict-logic.js
// Regenerate: ./scripts/sync-workflow-inline.sh

/**
 * Escape a string for literal use inside a RegExp.
 * Bundled task IDs like "t1+t2" would otherwise turn '+' into a quantifier.
 */
function escapeRegExp(str) {
  return String(str).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/**
 * Build a regex matching a task's verdict section heading, anchored so that
 * "t1" does not match the heading for "t12".
 *
 * The tester contract emits: `## Test verdict: <task_id> <task_title>`
 * A task ID is followed by whitespace or end-of-line — never by another
 * ID character. `[\w.+-]` covers the ID charset (t1, t1.2, t1+t2).
 */
function taskHeadingPattern(taskId) {
  // NOTE: `$` under the `m` flag means end-of-LINE, which would truncate the
  // captured section at its own heading. Use `\z`-equivalent `(?![\s\S])`
  // to mean end-of-INPUT while still allowing `^` to match line starts.
  return new RegExp(
    `^##[ \\t]+Test verdict:[ \\t]+${escapeRegExp(taskId)}(?![\\w.+-])[\\s\\S]*?(?=^##[ \\t]+Test verdict:|(?![\\s\\S]))`,
    'm',
  );
}

/**
 * Does this report contain a verdict section for exactly this task?
 * Word-boundary anchored: "t1" must not match "t12".
 */
function reportMentionsTask(report, taskId) {
  if (!report) return false;
  return taskHeadingPattern(taskId).test(report);
}

/**
 * Normalize one tester's result into a verdict.
 *
 * `null` means the agent crashed — parallel() resolves a failed thunk to null.
 * Treating that as "no FAIL found" would be fail-open, so it is an explicit
 * ERROR (which is not a pass).
 *
 * Structured output (schema-forced) is authoritative when present. The text
 * fallback only reads the *contract line* (`**verdict**: FAIL` at line start),
 * never free prose, so a Findings entry saying "verdict: FAIL" cannot flip it.
 */
function normalizeTestVerdict(result) {
  if (result === null || result === undefined) return 'ERROR';

  if (typeof result === 'object') {
    const v = result.verdict;
    if (v === 'PASS' || v === 'PASS_WITH_NITS' || v === 'FAIL') return v;
    return 'ERROR';
  }

  if (typeof result !== 'string') return 'ERROR';
  if (result.trim() === '') return 'ERROR';

  // Only an anchored contract line counts. Require line-start so prose like
  // "the tester said verdict: FAIL" in a summary cannot trigger it, and require
  // the verdict to be the ONLY token on the line so a template that lists the
  // alternatives ("PASS | FAIL") is rejected rather than silently matched.
  //
  // The tail must be `(?=[ \t]*(?:\r?\n|$-of-input))`, never a bare negative
  // lookahead after `[ \t]*` — that quantifier backtracks to zero-width and the
  // lookahead then inspects a space instead of the offending `|`.
  const line = result.match(
    /^[ \t]*(?:\*\*)?verdict(?:\*\*)?[ \t]*:[ \t]*(PASS_WITH_NITS|PASS|FAIL)(?=[ \t]*(?:\r?\n|(?![\s\S])))/im,
  );
  if (!line) return 'ERROR';
  return line[1];
}

/**
 * Get the human-readable markdown out of an agent result, whether it came back
 * as structured output ({ report, ... }) or as a raw string. Used for prompts
 * and logs; never for verdict decisions.
 */
function reportText(result) {
  if (result === null || result === undefined) return null;
  if (typeof result === 'string') return result;
  if (typeof result === 'object') {
    if (typeof result.report === 'string' && result.report !== '') return result.report;
    return JSON.stringify(result);
  }
  return String(result);
}

/**
 * Headings and field names of the report templates in
 * agents/session-integration-tester.md and agents/session-reviewer.md. On their
 * own they say nothing. verdict-logic.test.js compares the list with the files.
 */
const REPORT_TEMPLATE_LABELS = new Set([
  'verdict', 'summary', 'findings', 'discovered issues',
  'integration verdict', 'whole-project quality gates', 'build', 'type check', 'lint', 'test suite',
  'e2e', 'wiring status', 'dead or unreachable code introduced by this session',
  'wiring expectation for this session', 'fallback / error-suppression audit', 'boundary suppression found',
  'for each intentional fallback', 'requirements coverage', 'total', 'p0 untested in session scope',
  'findings (most severe first)',
  'session review result', 'test report sufficiency', 'test code correctness', 'spec and design review',
  'architecture review', 'cross-cutting (full session)', 'requirements consistency',
  'findings (request-changes items, most severe first)', 'improvement suggestions (even on approval)',
]);

/** How much `text` says beyond placeholder words, in letters and digits. */
function contentLength(text) {
  const words = String(text ?? '')
    .replace(/\b(?:placeholder|todo|tbd|none|no issues|null|undefined|n\/a|report|failed)\b/gi, ' ')
    .replace(/\b(?:PASS_WITH_NITS|PASS|FAIL|APPROVE|REQUEST_CHANGES)\b/g, ' ')
    .replace(/[^\p{L}\p{N}]/gu, '');
  // A CJK character says about as much as two letters.
  return [...words].reduce((n, c) => n + (c.codePointAt(0) >= 0x2e80 ? 2 : 1), 0);
}

/** A report without the template's own table heads, headings and field names. */
function withoutTemplate(report) {
  const lines = String(report ?? '').split('\n');
  return lines
    .filter((_, i) => !/^\s*\|[\s|:-]*-[\s|:-]*$/.test(lines[i + 1] ?? ''))
    .map((line) => {
      const text = line.replace(/\*\*/g, '').replace(/^\s*(?:#+|[-*]|\d+\.)?\s*/, '').trimEnd();
      const label = text.split(':', 1)[0].trim().toLowerCase();
      if (!REPORT_TEMPLATE_LABELS.has(label)) return text;
      return text.includes(':') ? text.slice(text.indexOf(':') + 1) : '';
    })
    .join('\n');
}

/** A finding has to name a problem or at least a place. */
function saysSomething(finding) {
  return !!finding && (contentLength(finding.problem) > 0 || contentLength(finding.location) > 0);
}

/** Is this a FAIL or a REQUEST_CHANGES? */
function isRejection(result) {
  return normalizeTestVerdict(result) === 'FAIL' || normalizeReviewVerdict(result) === 'REQUEST_CHANGES';
}

/**
 * Does this rejection say nothing about what is wrong: no finding with content,
 * and a report that is blank, a placeholder, or an unfilled template? Reworking
 * on it would launch developers with nothing to fix.
 */
function isEmptyRejection(result) {
  if (!isRejection(result)) return false;
  if (Array.isArray(result.findings) && result.findings.some(saysSomething)) return false;
  // Shorter than five letters ("x", "test") names no defect.
  return contentLength(withoutTemplate(typeof result === 'string' ? result : result.report)) < 5;
}

/**
 * A rejection without its placeholder findings. They would otherwise be sent to
 * the developers in place of the report, which is where the content is.
 */
function dropEmptyFindings(result) {
  if (!isRejection(result) || !Array.isArray(result.findings)) return result;
  const findings = result.findings.filter(saysSomething);
  return findings.length === result.findings.length ? result : { ...result, findings };
}

/**
 * All tests passed only if every tester returned an affirmative verdict.
 * A crashed tester (null) or an unparseable report is NOT a pass (fail-closed).
 */
function allTestsPassed(testResults) {
  if (!Array.isArray(testResults) || testResults.length === 0) return false;
  return testResults.every((r) => {
    const v = normalizeTestVerdict(r);
    return v === 'PASS' || v === 'PASS_WITH_NITS';
  });
}

/**
 * Normalize the reviewer result into APPROVE / REQUEST_CHANGES / ERROR.
 *
 * The reviewer's own report template echoes the line
 * `**verdict**: APPROVE | REQUEST_CHANGES`, so a naive
 * `includes('verdict: APPROVE')` self-approves. Require the captured value to
 * be a single token not followed by `|`.
 */
function normalizeReviewVerdict(result) {
  if (result === null || result === undefined) return 'ERROR';

  if (typeof result === 'object') {
    const v = result.verdict;
    if (v === 'APPROVE' || v === 'REQUEST_CHANGES') return v;
    return 'ERROR';
  }

  if (typeof result !== 'string') return 'ERROR';

  // The verdict must be the only token on its line. A bare `[ \t]*(?![|\w])`
  // does NOT work: the quantifier backtracks to zero-width so the lookahead
  // sees the space in "APPROVE | REQUEST_CHANGES" and the reviewer's own
  // template line self-approves. Assert to end-of-line instead.
  const line = result.match(
    /^[ \t]*(?:\*\*)?verdict(?:\*\*)?[ \t]*:[ \t]*(APPROVE|REQUEST_CHANGES)(?=[ \t]*(?:\r?\n|(?![\s\S])))/im,
  );
  if (!line) return 'ERROR';
  return line[1];
}

// Named `isReviewApproved` (not `reviewApproved`) because session-execute.js
// has a local loop variable called `reviewApproved`; a same-named function in
// the inlined block would be shadowed by it.
function isReviewApproved(result) {
  return normalizeReviewVerdict(result) === 'APPROVE';
}

/**
 * Slice each tester report into the per-task verdict sections that FAILED.
 *
 * Returns a Map of taskId -> rework note string (only for tasks needing rework).
 * Tasks that passed are absent from the map, so the caller can clear stale notes.
 */
function extractTestReworkNotes(testResults, taskIds) {
  const notes = new Map();
  if (!Array.isArray(testResults) || !Array.isArray(taskIds)) return notes;

  for (const taskId of taskIds) {
    const parts = [];

    for (const tr of testResults) {
      if (tr === null || tr === undefined) continue;

      if (typeof tr === 'object') {
        // Structured: { verdict, tasks: [{ id, verdict, findings }] }
        const entries = Array.isArray(tr.tasks) ? tr.tasks : [];
        for (const e of entries) {
          if (e && e.id === taskId && e.verdict === 'FAIL') {
            parts.push(
              `## Test verdict: ${taskId}\n**verdict**: FAIL\n${e.findings || e.summary || ''}`.trim(),
            );
          }
        }
        continue;
      }

      if (typeof tr !== 'string') continue;

      const m = tr.match(taskHeadingPattern(taskId));
      if (!m) continue;

      // Only carry the section forward if that section itself is a FAIL.
      if (normalizeTestVerdict(m[0]) === 'FAIL') parts.push(m[0].trim());
    }

    if (parts.length > 0) notes.set(taskId, parts.join('\n---\n'));
  }

  // Safety net: a tester can report an overall FAIL (or crash) while naming no
  // failing task *among the ids we asked about* — e.g. structured output with
  // `verdict: 'FAIL', tasks: []`, or a tester that died. Without this, the loop
  // re-runs the developers with ZERO feedback about what to fix.
  //
  // Scope this strictly per-report: a report that DID attribute a failure to one
  // of `taskIds` is fully accounted for, and must not also spray a digest onto
  // the sibling tasks it deliberately passed. (Otherwise the prefix-collision
  // fix is undone: a t12 failure would drag t1 into rework.)
  const unattributed = [];
  let crashed = false;
  for (const tr of testResults) {
    const v = normalizeTestVerdict(tr);
    if (v !== 'FAIL' && v !== 'ERROR') continue;

    if (tr === null || tr === undefined) {
      crashed = true;
      continue;
    }

    // Did THIS report already pin its failure on one of the ids we care about?
    const attributed = taskIds.some((taskId) => {
      if (typeof tr === 'object') {
        const entries = Array.isArray(tr.tasks) ? tr.tasks : [];
        return entries.some((e) => e && e.id === taskId && e.verdict === 'FAIL');
      }
      if (typeof tr !== 'string') return false;
      const m = tr.match(taskHeadingPattern(taskId));
      return !!m && normalizeTestVerdict(m[0]) === 'FAIL';
    });
    if (attributed) {
      // An entry of a task this session does not have is nobody's otherwise.
      const strays = typeof tr === 'object' && Array.isArray(tr.tasks) ? tr.tasks : [];
      for (const e of strays) {
        if (e && e.verdict === 'FAIL' && !taskIds.includes(e.id)) {
          unattributed.push(`- ${e.id || '(no task)'}: ${e.findings || e.summary || ''}`);
        }
      }
      continue;
    }

    unattributed.push(`- ${reportText(tr) || '(no report)'}`);
  }

  const digestOf = (entries) =>
    `[Test failure not attributed to a specific task]\n${entries.join('\n---\n')}`;
  for (const taskId of taskIds) {
    const own = notes.get(taskId);
    if (own) {
      // A failure somebody reported is passed on here too: when every task has
      // findings of its own, nobody would hear of it otherwise. A crash holds
      // nothing to fix and only matters to a task that has no other feedback.
      if (unattributed.length > 0) notes.set(taskId, `${own}\n---\n${digestOf(unattributed)}`);
    } else if (crashed || unattributed.length > 0) {
      const crash = '- A tester agent crashed and returned no report. Treating as FAIL.';
      notes.set(taskId, digestOf(crashed ? [crash, ...unattributed] : unattributed));
    }
  }

  return notes;
}

/**
 * The findings of a string report's `### Findings` section, each with all its
 * lines (evidence, proposal, nested lists). A finding starts at a number that
 * is indented no deeper than the first one. Text before the first number is an
 * entry of its own.
 */
function splitStringFindings(report) {
  // `$` under `m` is end-of-line; use `(?![\s\S])` for end-of-input so the
  // section is not truncated at its own header line.
  const section = report.match(/^###[ \t]+Findings[^\n]*\n([\s\S]*?)(?=^#{1,3}[ \t]|(?![\s\S]))/m);
  if (!section) return [];
  const entries = [[]];
  let depth = null;
  for (const line of section[1].split('\n')) {
    const number = line.match(/^(\s*)\d+\.\s/);
    if (number && (depth === null || number[1].length <= depth)) {
      if (depth === null) depth = number[1].length;
      entries.push([]);
    }
    entries[entries.length - 1].push(line);
  }
  return entries.map((lines) => lines.join('\n').trim()).filter((text) => text !== '');
}

/**
 * Slice the reviewer report into per-task rework notes.
 *
 * The old code gave every task the same `reviewResult.substring(0, 2000)` blob,
 * because the reviewer's summary table names every task id. Instead, pull the
 * findings that actually target each task, and only fall back to a shared
 * digest for tasks with no task-specific finding. A finding that names no task
 * of this session goes to every task, and nothing is cut: a finding the
 * developer never sees comes back in the next round, or is not fixed at all.
 *
 * Returns Map taskId -> note (only tasks with something to fix).
 */
function extractReviewReworkNotes(reviewResult, taskIds, reviewRound) {
  const notes = new Map();
  if (!reviewResult || !Array.isArray(taskIds)) return notes;

  if (typeof reviewResult === 'object') {
    // An APPROVE carries no rework, even if stray findings are present.
    if (normalizeReviewVerdict(reviewResult) === 'APPROVE') return notes;

    const findings = Array.isArray(reviewResult.findings) ? reviewResult.findings : [];
    const render = (list) =>
      list
        .map((f) => `- [${f.severity || 'MAJOR'}] ${f.location || ''} — ${f.problem || ''}`.trim())
        .join('\n');

    // "*" means the finding applies to the whole session. One naming a task the
    // session does not own, or none, cannot be routed and is treated the same.
    const known = new Set(taskIds);
    const sessionWide = findings.filter((f) => f && !known.has(f.task_id));

    for (const taskId of taskIds) {
      const mine = findings.filter((f) => f && f.task_id === taskId);
      const applicable = mine.concat(sessionWide);
      if (applicable.length === 0) continue;
      notes.set(
        taskId,
        `[Reviewer feedback, review-rework round ${reviewRound}]\n${render(applicable)}`,
      );
    }

    // REQUEST_CHANGES with no attributable finding must still trigger rework.
    if (notes.size === 0) {
      const digest = findings.length > 0 ? render(findings) : reportText(reviewResult);
      for (const taskId of taskIds) {
        notes.set(
          taskId,
          `[Reviewer feedback (session-wide), review-rework round ${reviewRound}]\n${digest}`,
        );
      }
    }
    return notes;
  }

  if (typeof reviewResult !== 'string') return notes;
  if (normalizeReviewVerdict(reviewResult) === 'APPROVE') return notes;

  // Findings look like:
  //   1. [BLOCKER] t3 src/a.rs:12 — problem / proposal
  // The first line says whose finding it is; the lines below may mention other
  // tasks in passing and decide only when the first names none.
  const findings = splitStringFindings(reviewResult);
  // Word-boundary match so t1 does not steal t12's finding.
  const named = (text) =>
    taskIds.filter((id) => new RegExp(`(?<![\\w.+-])${escapeRegExp(id)}(?![\\w.+-])`).test(text));
  const owners = findings.map((text) => {
    const first = named(text.split('\n')[0]);
    return first.length > 0 ? first : named(text);
  });
  const anyOwned = owners.some((ids) => ids.length > 0);

  for (const taskId of anyOwned ? taskIds : []) {
    const mine = findings.filter((_, i) => owners[i].length === 0 || owners[i].includes(taskId));
    if (mine.length === 0) continue;
    notes.set(taskId, `[Reviewer feedback, review-rework round ${reviewRound}]\n${mine.join('\n')}`);
  }

  // If the reviewer requested changes but named no task explicitly, every task
  // shares the digest — otherwise the rework round would be a no-op.
  if (notes.size === 0 && normalizeReviewVerdict(reviewResult) === 'REQUEST_CHANGES') {
    for (const taskId of taskIds) {
      notes.set(taskId, `[Reviewer feedback (session-wide), review-rework round ${reviewRound}]\n${reviewResult}`);
    }
  }

  return notes;
}

/**
 * Normalize the integration tester's result into PASS / PASS_WITH_NITS / FAIL /
 * ERROR.
 *
 * Same shape as normalizeTestVerdict — the integration tester IS a tester, just
 * one scoped to the whole tree instead of a task subset. A crashed agent (`null`,
 * from parallel()) and an unparseable report are both ERROR, which is not a pass:
 * an integrator that died found no wiring defect, and reading that as "no defect
 * exists" is exactly the fail-open this stage was added to catch.
 */
function normalizeIntegrationVerdict(result) {
  return normalizeTestVerdict(result);
}

/** Did the integration stage pass? ERROR is never a pass (fail-closed). */
function isIntegrationPassed(result) {
  const v = normalizeIntegrationVerdict(result);
  return v === 'PASS' || v === 'PASS_WITH_NITS';
}

/**
 * Slice the integration tester's report into per-task rework notes.
 *
 * Structurally the reviewer's function, with one difference that matters: for the
 * reviewer, `task_id: "*"` is the rare cross-cutting case. Here it is the COMMON
 * case. A wiring defect — "A and B were both built and nobody connected them" —
 * belongs to the seam, not to A and not to B.
 *
 * Consequently the fallbacks are load-bearing rather than defensive:
 *
 *   - a FAIL whose findings name no task in this session still reworks every task,
 *   - a finding naming a task OUTSIDE this session is not dropped but folded
 *     into the session-wide digest,
 *   - a crashed integrator (`null`) produces rework rather than silence.
 *
 * Returns Map taskId -> note (only tasks with something to fix).
 */
function extractIntegrationReworkNotes(integrationResult, taskIds, round) {
  const notes = new Map();
  if (!Array.isArray(taskIds) || taskIds.length === 0) return notes;

  const verdict = normalizeIntegrationVerdict(integrationResult);
  if (verdict === 'PASS' || verdict === 'PASS_WITH_NITS') return notes;

  const label = `[Integration feedback, round ${round}]`;
  const sessionWideLabel = `[Integration feedback (session-wide), round ${round}]`;

  // ERROR covers both a crashed agent and a report with no readable verdict.
  if (integrationResult === null || integrationResult === undefined) {
    const digest = `${sessionWideLabel}\nThe integration tester crashed and returned no report. Treating as FAIL.`;
    for (const taskId of taskIds) notes.set(taskId, digest);
    return notes;
  }

  const render = (list) =>
    list
      .map((f) => `- [${f.severity || 'MAJOR'}] ${f.location || ''} — ${f.problem || ''}`.trim())
      .join('\n');

  const findings =
    integrationResult && typeof integrationResult === 'object' && Array.isArray(integrationResult.findings)
      ? integrationResult.findings.filter((f) => f && typeof f === 'object')
      : [];

  const sessionWide = findings.filter((f) => f.task_id === '*');
  // A finding naming a task this session does not own cannot be routed. It is
  // still a real defect, so it joins the session-wide set rather than vanishing.
  const known = new Set(taskIds);
  const unroutable = findings.filter((f) => f.task_id !== '*' && !known.has(f.task_id));
  const shared = sessionWide.concat(unroutable);

  for (const taskId of taskIds) {
    const mine = findings.filter((f) => f.task_id === taskId);
    const applicable = mine.concat(shared);
    if (applicable.length === 0) continue;
    notes.set(taskId, `${label}\n${render(applicable)}`);
  }

  // A FAIL that attributed nothing to anyone must still trigger rework — the
  // whole point of the stage is defects no single task owns.
  if (notes.size === 0) {
    const digest =
      findings.length > 0
        ? render(findings)
        : reportText(integrationResult) || '(no report)';
    for (const taskId of taskIds) notes.set(taskId, `${sessionWideLabel}\n${digest}`);
  }

  return notes;
}

/**
 * Combine rework notes from two independent sources for the same round.
 *
 * Under `full` the integration tester and the reviewer run concurrently, and both
 * may fail. If only one map reached the developer, the next round would fix half
 * the problem and then fail on the other half — costing a whole extra round to
 * learn something already known.
 *
 * Returns a fresh Map; the inputs are not mutated.
 */
function mergeReworkNotes(a, b) {
  const merged = new Map(a);
  for (const [taskId, note] of b) {
    const existing = merged.get(taskId);
    merged.set(taskId, existing ? `${existing}\n---\n${note}` : note);
  }
  return merged;
}

/**
 * Apply freshly-extracted notes to the task objects, clearing any stale note
 * from a previous round first. Without the clear, a task that FAILed in round 1
 * and PASSed in round 2 keeps re-injecting round 1's complaints into the
 * developer prompt forever.
 */
function applyReworkNotes(taskList, notesByTaskId) {
  for (const t of taskList) {
    const note = notesByTaskId.get(t.id);
    if (note) t.rework_notes = note;
    else delete t.rework_notes;
  }
}

/**
 * Pull the still-open findings out of a final-round verdict result, for the
 * manager to file as follow-up tasks instead of failing the whole session or
 * handing it to a future one to re-litigate (no escalation — see
 * session-reviewer.md's "No escalation" section). Used on the last main-loop
 * round when the reviewer or integration tester is still not passing.
 *
 * Unlike extractReviewReworkNotes / extractIntegrationReworkNotes, this does
 * NOT bucket by task: it returns one entry per finding, because each unresolved
 * finding becomes its own follow-up task (see session-loop.md). `source` tags
 * which stage produced it, since the manager may be merging findings from both
 * the reviewer and the integration tester (they run concurrently under `full`).
 *
 * A crashed agent (`result` is null/undefined) is marked `crashed: true` and
 * forced to BLOCKER severity, distinct from an ordinary unattributed
 * REQUEST_CHANGES/FAIL with no findings: a crash means NO verification ran at
 * all on the final round, not "verification ran and found something merely
 * unattributed." The manager must not read the two the same way when deciding
 * how much confidence to give the resulting follow-up task.
 *
 * Returns [] for a passing verdict (APPROVE / PASS / PASS_WITH_NITS) or when
 * nothing says the report failed (prose without a verdict line). A plain-string
 * report that did fail becomes one entry holding the whole report.
 */
function extractUnresolvedFindings(result, source) {
  if (result === null || result === undefined) {
    return [
      {
        source,
        crashed: true,
        task_id: '*',
        severity: 'BLOCKER',
        location: null,
        problem: `The ${source} agent crashed and returned no report on the final round. No verification ran — this is not a reviewed defect, it is an absence of review.`,
      },
    ];
  }

  if (typeof result === 'string') {
    const failed =
      normalizeReviewVerdict(result) === 'REQUEST_CHANGES' || normalizeTestVerdict(result) === 'FAIL';
    return failed
      ? [{ source, crashed: false, task_id: '*', severity: 'MAJOR', location: null, problem: result }]
      : [];
  }
  if (typeof result !== 'object') return [];

  const verdict = result.verdict;
  const isPassing = verdict === 'APPROVE' || verdict === 'PASS' || verdict === 'PASS_WITH_NITS';
  if (isPassing) return [];

  const findings = Array.isArray(result.findings) ? result.findings.filter((f) => f && typeof f === 'object') : [];

  if (findings.length === 0) {
    // A non-passing verdict with no structured findings still needs a follow-up
    // task, or the unresolved verdict silently vanishes.
    return [
      {
        source,
        crashed: false,
        task_id: '*',
        severity: 'MAJOR',
        location: null,
        problem: reportText(result) || `${source} did not pass, with no attributable findings.`,
      },
    ];
  }

  return findings.map((f) => ({
    source,
    crashed: false,
    task_id: typeof f.task_id === 'string' && f.task_id !== '' ? f.task_id : '*',
    severity: f.severity || 'MAJOR',
    location: f.location || null,
    problem: f.problem || '(no description)',
  }));
}

/**
 * Micro-safe boundary: paths that a reviewer micro-fix must never touch.
 * A repair that changes any of these is not micro_safe and must go through
 * a full developer rework round instead.
 */
const MICRO_SAFE_FORBIDDEN_PATTERNS = [
  /\bmigration/i,
  /\bschema\b/i,
  /\bauth\b/i,
  /\bsecurity\b/i,
  /\bunsafe\b/i,
  /Cargo\.lock$/,
  /package-lock\.json$/,
  /yarn\.lock$/,
  /pnpm-lock\.yaml$/,
  /\.github\//,
  /\.gitlab-ci/,
  /Dockerfile/i,
  /release\b/i,
];

const MICRO_SAFE_MAX_FILES = 3;
const MICRO_SAFE_MAX_DIFF_LINES = 50;

/**
 * Validate that a reviewer's self-repair stays within micro_safe boundaries.
 * Returns { valid: true } or { valid: false, reason: string }.
 */
function validateMicroSafe(repair) {
  if (!repair || !Array.isArray(repair.changed_paths)) {
    return { valid: false, reason: 'repair has no changed_paths' };
  }
  if (repair.changed_paths.length > MICRO_SAFE_MAX_FILES) {
    return { valid: false, reason: `touched ${repair.changed_paths.length} files (limit: ${MICRO_SAFE_MAX_FILES})` };
  }
  for (const p of repair.changed_paths) {
    for (const pat of MICRO_SAFE_FORBIDDEN_PATTERNS) {
      if (pat.test(p)) {
        return { valid: false, reason: `touched forbidden path: ${p} (matches ${pat})` };
      }
    }
  }
  if (!repair.verification_result || repair.verification_result.trim() === '') {
    return { valid: false, reason: 'no test evidence for the repair' };
  }
  return { valid: true };
}

/**
 * Finding closure states. A finding ends in exactly one of these.
 */
const FINDING_CLOSURE_STATES = Object.freeze([
  'fixed',
  'accepted_in_session',
  'observed_out_of_scope',
  'deferred_blocked',
]);

/**
 * Classify a finding for closure. Returns the closure state.
 *
 * @param {object} finding - The finding to classify
 * @param {object} opts
 * @param {boolean} opts.blocksAcceptance - Does this finding block the current task's done criteria?
 * @param {boolean} opts.fixedInSession - Was it repaired and verified in this session?
 * @param {boolean} opts.acceptedAsDesign - Was it accepted as intentional design with recorded rationale?
 * @param {boolean} opts.outOfScope - Is it an independent pre-existing defect?
 * @param {boolean} opts.requiresExternalInput - Needs user/external judgment to resolve?
 */
function classifyFindingClosure(finding, opts) {
  if (opts.fixedInSession) return 'fixed';
  if (opts.acceptedAsDesign) return 'accepted_in_session';
  if (opts.outOfScope && !opts.blocksAcceptance) return 'observed_out_of_scope';
  if (opts.requiresExternalInput && !opts.blocksAcceptance) return 'deferred_blocked';
  return 'fixed';
}

/**
 * Follow-up creation gate: returns true only if the conditions for creating
 * a follow-up task are met. A finding that blocks the current task's acceptance
 * must NOT be deferred via follow-up.
 */
function canCreateFollowup(finding, { blocksAcceptance, existingTaskIds = [], followupCountThisSession = 0 }) {
  if (blocksAcceptance) return { allowed: false, reason: 'blocks current task acceptance — must fix in session' };
  if (followupCountThisSession >= 2) return { allowed: false, reason: 'follow-up limit (2) reached — manager must decide' };
  const isDuplicate = existingTaskIds.some((id) => finding.task_id === id);
  if (isDuplicate) return { allowed: false, reason: `duplicate of existing task ${finding.task_id}` };
  return { allowed: true };
}

// --- END GENERATED: verdict-logic ---

// ============================================================
// Elite report mapping (single-agent profiles)
// ============================================================
// --- BEGIN GENERATED: elite-report (source: lib/elite-report.js) ---
// AUTO-GENERATED — DO NOT EDIT BY HAND.
// Source: plugin-task-loop/workflows/lib/elite-report.js
// Regenerate: ./scripts/sync-workflow-inline.sh

/**
 * Under the `elite` profile one agent implements, tests, and reviews, and hands
 * back ONE markdown report (agents/elite-developer.md, "Return format"). The
 * stages after it were written for a pipeline with three reports: a developer
 * report per task for the closer, a tester verdict, and a reviewer verdict.
 *
 * This module maps the one onto the three, so the closer, the spec-reconciler,
 * and the follow-up filing keep reading the shapes they already read:
 *
 *   `## dev result: <task_id>` block        -> that task's entry in `dev_reports`
 *   `#### full_suite`                       -> `integration_report`
 *   `#### review` / `#### adversarial_test`
 *     / `#### fix_loop` / `### pendingFollowups` -> `review_report`
 *
 * Everything here fails closed. Nobody runs after the elite agent to notice a
 * section it left out, so a section that is missing or cannot be read is never
 * taken as a pass: it becomes a finding, and the finding says what is missing.
 */

/** `source` of a follow-up that came out of an elite report, and the marker on a derived report. */
const ELITE_REPORT_SOURCE = 'elite-developer';

const ELITE_FINDING_SEVERITIES = Object.freeze(['BLOCKER', 'MAJOR', 'MINOR', 'NIT']);

/**
 * Severity of an open finding that names none. MAJOR, as everywhere else in this
 * workflow (`f.severity || 'MAJOR'`): an open item of unknown weight must not be
 * read as a nit.
 */
const ELITE_DEFAULT_SEVERITY = 'MAJOR';

/**
 * The seven stages the elite-developer runs for each task, in order: the
 * `#### <stage>` sections of its report (agents/elite-developer.md).
 */
const ELITE_STAGES = Object.freeze([
  'spec_check',
  'implementation',
  'adversarial_test',
  'full_suite',
  'review',
  'fix_loop',
  'spec_reconcile',
]);

/**
 * The `- status:` values each stage may report. `fix_loop` has no status line:
 * it reports counts, which eliteStageStatus() reads instead.
 */
const ELITE_STAGE_STATUSES = Object.freeze({
  spec_check: Object.freeze(['pass', 'warn']),
  implementation: Object.freeze(['pass', 'fail']),
  adversarial_test: Object.freeze(['pass', 'findings']),
  full_suite: Object.freeze(['pass', 'fail']),
  review: Object.freeze(['approve', 'request_changes']),
  spec_reconcile: Object.freeze(['pass', 'updated']),
});

/** How a stage with no readable result is shown in the progress log. */
const ELITE_STAGE_NOT_REPORTED = 'not reported';

/** Index of the task a `## dev result:` heading names, or -1. Whole-id match: t1 is not t12. */
function eliteBlockOwner(headingRest, taskIds) {
  let best = -1;
  for (let i = 0; i < taskIds.length; i++) {
    const named = new RegExp(`^[\`*]*${escapeRegExp(taskIds[i])}(?![\\w.+-])`).test(headingRest);
    if (named && (best < 0 || String(taskIds[i]).length > String(taskIds[best]).length)) best = i;
  }
  return best;
}

/**
 * Cut the report into one block per task, at its `## dev result: <task_id>`
 * headings. Returns an array aligned with `taskIds`; a task with no block of its
 * own is `null`, which the caller must treat as "not reported", never as done.
 *
 * A second block for the same task replaces the first: the report is written in
 * the order the work happened, so the later block is the agent's final word.
 */
function splitEliteReport(report, taskIds) {
  const ids = Array.isArray(taskIds) ? taskIds : [];
  const slots = ids.map(() => null);
  if (typeof report !== 'string' || report.trim() === '') return slots;

  const heading = /^##[ \t]+[Dd]ev[ \t]+[Rr]esult[ \t]*:[ \t]*(.*)$/gm;
  const starts = [];
  let m;
  while ((m = heading.exec(report)) !== null) starts.push({ index: m.index, rest: m[1] });

  for (let i = 0; i < starts.length; i++) {
    const owner = eliteBlockOwner(starts[i].rest, ids);
    if (owner < 0) continue;
    const end = i + 1 < starts.length ? starts[i + 1].index : report.length;
    slots[owner] = report.slice(starts[i].index, end).trim();
  }
  return slots;
}

/** Body of a `#### <stage>` subsection, or null when the block has none. */
function eliteStageSection(block, stage) {
  const m = block.match(
    new RegExp(`^####[ \\t]+${escapeRegExp(stage)}(?![\\w])[^\\n]*\\n?([\\s\\S]*?)(?=^#{1,4}[ \\t]|(?![\\s\\S]))`, 'm'),
  );
  return m ? m[1] : null;
}

/** Body of the `### pendingFollowups` section, or null when the block has none. */
function elitePendingSection(block) {
  const m = block.match(
    /^###[ \t]+pending[ \t_-]*follow[ \t_-]*ups?(?![\w])[^\n]*\n?([\s\S]*?)(?=^#{1,3}[ \t]|(?![\s\S]))/im,
  );
  return m ? m[1] : null;
}

/** Raw value of a `- <name>: <value>` line, or null. */
function eliteFieldValue(section, name) {
  if (typeof section !== 'string') return null;
  const m = section.match(new RegExp(`^[ \\t]*[-*][ \\t]+(?:\\*\\*)?${name}(?:\\*\\*)?[ \\t]*:[ \\t]*(.*)$`, 'm'));
  return m ? m[1].trim() : null;
}

/**
 * Read one enum token out of a raw field value. A trailing remark is fine
 * (`pass (132 tests)`), but the token must be whole and must not be followed by
 * `|` or `/`: the report template itself says `pass|fail`, and a template line
 * echoed back is not a result.
 */
function eliteEnumValue(raw, allowed) {
  if (typeof raw !== 'string') return null;
  const m = raw.replace(/^[^A-Za-z]+/, '').match(/^([A-Za-z_]+)(?![A-Za-z_])(?![ \t`*]*[|/])/);
  if (!m) return null;
  const value = m[1].toLowerCase();
  return allowed.includes(value) ? value : null;
}

function eliteIntValue(raw) {
  if (typeof raw !== 'string') return null;
  const n = Number.parseInt(raw, 10);
  return Number.isInteger(n) ? n : null;
}

/** Is this the agent saying "nothing here" (`None`, `N/A`, `(or "None")`, `なし`)? */
function isEliteNone(text) {
  const t = String(text).trim().replace(/^[\s("'`*_[]+/, '');
  return /^(?:or[ \t]+["'`*_]*)?(?:none|n\/a)(?![\w])/i.test(t) || /^(?:該当)?(?:なし|無し)/.test(t);
}

/** Does the text say anything at all (a lone `]` or `-` does not)? */
function eliteHasContent(text) {
  return /[\p{L}\p{N}]/u.test(text);
}

/**
 * Entries of a `- <name>: [...]` list field, written inline or as nested bullets.
 * An inline list stays ONE entry: its items are free prose with commas of their
 * own, so splitting on commas would cut findings in half.
 */
function eliteListField(section, name) {
  if (typeof section !== 'string') return [];
  const lines = section.split('\n');
  const key = new RegExp(`^([ \\t]*)[-*][ \\t]+(?:\\*\\*)?${name}(?:\\*\\*)?[ \\t]*:[ \\t]*(.*)$`);
  for (let i = 0; i < lines.length; i++) {
    const m = lines[i].match(key);
    if (!m) continue;
    const entries = [];
    const inline = m[2].trim().replace(/^\[/, '').replace(/\]$/, '').trim();
    if (inline !== '') entries.push(inline);
    for (let j = i + 1; j < lines.length; j++) {
      if (lines[j].trim() === '') continue;
      if (lines[j].match(/^[ \t]*/)[0].length <= m[1].length) break;
      entries.push(lines[j].trim().replace(/^[-*][ \t]+/, ''));
    }
    return entries.filter((e) => eliteHasContent(e) && !isEliteNone(e));
  }
  return [];
}

/**
 * Entries of the `### pendingFollowups` section: one per top-level line, with
 * more-indented lines folded into the entry above them. Every line that is not
 * a way of saying "none" counts, bullet or not, in the documented slash format
 * or not: an open item the agent phrased loosely is still open.
 */
function elitePendingEntries(sectionBody) {
  const entries = [];
  let base = null;
  for (const raw of sectionBody.split('\n')) {
    if (raw.trim() === '') continue;
    const indent = raw.match(/^[ \t]*/)[0].length;
    const text = raw.trim().replace(/^[-*][ \t]+/, '');
    if (base !== null && indent > base && entries.length > 0) {
      entries[entries.length - 1] += ` ${text}`;
      continue;
    }
    if (base === null) base = indent;
    entries.push(text);
  }
  return entries.filter((e) => eliteHasContent(e) && !isEliteNone(e));
}

/**
 * One `### pendingFollowups` entry as a finding. The documented line is
 * `<task_id> / <severity> / <file:line> / <problem>`. The owner defaults to the
 * block the entry was found in; an entry may hand itself to another task of the
 * session or to `*`, and an owner this session does not know stays in the text.
 */
function eliteFollowupFinding(entry, blockTaskId, taskIds) {
  const parts = entry.split(/[ \t]+\/[ \t]+/);
  const stated = parts.length >= 4 ? parts[1].replace(/[^A-Za-z]/g, '').toUpperCase() : '';
  if (!ELITE_FINDING_SEVERITIES.includes(stated)) {
    const sev = entry.match(/\b(BLOCKER|MAJOR|MINOR|NIT)\b/);
    return { task_id: blockTaskId, severity: sev ? sev[1] : ELITE_DEFAULT_SEVERITY, location: null, problem: entry };
  }

  const owner = parts[0].replace(/[`<>]/g, '').trim();
  const where = parts[2].replace(/`/g, '').trim();
  const problem = parts.slice(3).join(' / ').trim();
  const known = owner === '*' || taskIds.includes(owner);
  return {
    task_id: known ? owner : blockTaskId,
    severity: stated,
    location: /^(?:-|—|n\/a|none)?$/i.test(where) ? null : where,
    problem: known ? problem : `${parts[0].trim()}: ${problem}`,
  };
}

/** Everything the derivation reads from one task's block. Absent parts are null, never guessed. */
function parseEliteTaskBlock(block, taskId, taskIds) {
  const head = block.split(/^###/m)[0];
  const statusLine = head.match(/^[ \t]*(?:\*\*)?status(?:\*\*)?[ \t]*:[ \t]*(.*)$/m);
  const fullSuite = eliteStageSection(block, 'full_suite');
  const review = eliteStageSection(block, 'review');
  const adversarial = eliteStageSection(block, 'adversarial_test');
  const fixLoop = eliteStageSection(block, 'fix_loop');
  const pending = elitePendingSection(block);

  return {
    status: statusLine ? eliteEnumValue(statusLine[1], ['done', 'needs_more_work', 'blocked']) : null,
    full_suite: {
      text: fullSuite,
      status: eliteEnumValue(eliteFieldValue(fullSuite, 'status'), ELITE_STAGE_STATUSES.full_suite),
      passed: eliteIntValue(eliteFieldValue(fullSuite, 'passed')),
      failed: eliteIntValue(eliteFieldValue(fullSuite, 'failed')),
      skipped: eliteIntValue(eliteFieldValue(fullSuite, 'skipped')),
    },
    review: {
      text: review,
      status: eliteEnumValue(eliteFieldValue(review, 'status'), ELITE_STAGE_STATUSES.review),
    },
    adversarial_test: {
      text: adversarial,
      status: eliteEnumValue(eliteFieldValue(adversarial, 'status'), ELITE_STAGE_STATUSES.adversarial_test),
    },
    fix_loop: {
      text: fixLoop,
      iterations: eliteIntValue(eliteFieldValue(fixLoop, 'iterations')),
      unresolved: eliteListField(fixLoop, 'unresolved'),
    },
    pending_text: pending,
    // null = the section is absent, which is not the same as "nothing pending".
    followups:
      pending === null ? null : elitePendingEntries(pending).map((e) => eliteFollowupFinding(e, taskId, taskIds)),
  };
}

/**
 * Derive the tester-shaped and reviewer-shaped results from the per-task blocks
 * (`blocks[i]` belongs to `taskIds[i]`; see splitEliteReport).
 *
 * Both results have the fields the multi-agent pipeline's results have
 * (`verdict`, `findings[]`, `report`), so `normalizeIntegrationVerdict`,
 * `normalizeReviewVerdict`, and `extractUnresolvedFindings` read them as they
 * are. Two more fields say where they came from: `derived_from`, and
 * `missing_sections` (`"<task_id>: <section>"` for every part that was absent or
 * unreadable).
 *
 * integration_report — the whole-tree gates.
 *   PASS only if every task's `full_suite` reads `status: pass` and counts no
 *   failure. `full_suite` reports the last full run, so it is already the final
 *   state.
 *
 * review_report — is anything still open?
 *   Deliberately NOT a copy of `review.status`. A stage reports what it found,
 *   and a review whose findings the fix loop then resolved still reads
 *   `request_changes`; copying it would hold every such task in `review` forever.
 *   As with the reviewer's own verdict, APPROVE means "nothing is left open":
 *   the review ran, and neither `### pendingFollowups` nor `fix_loop.unresolved`
 *   lists anything. `waitingTaskIds` are the tasks that wait for the user's
 *   answer on a design decision. Three more things are not an approval: a block whose
 *   `**status**` is not `done` while it lists nothing open, stage findings that
 *   no fix-loop iteration accounts for, and a missing section.
 */
function deriveEliteVerdicts(blocks, taskIds, waitingTaskIds = []) {
  const ids = Array.isArray(taskIds) ? taskIds : [];
  const integration = { findings: [], missing: [], text: [] };
  const review = { findings: [], missing: [], text: [] };
  const finding = (task_id, severity, problem) => ({ task_id, severity, location: null, problem });
  const count = (n) => (n === null ? '?' : n);

  ids.forEach((id, i) => {
    const block = Array.isArray(blocks) ? blocks[i] : null;
    if (typeof block !== 'string' || block.trim() === '') {
      const problem =
        `The elite-developer returned no \`## dev result: ${id}\` block. ` +
        `Nothing was reported for this task, so nothing about it is verified.`;
      for (const side of [integration, review]) {
        side.missing.push(`${id}: dev result`);
        side.findings.push(finding(id, 'BLOCKER', problem));
        side.text.push(`### ${id}\n(no \`## dev result\` block)`);
      }
      return;
    }

    const p = parseEliteTaskBlock(block, id, ids);

    // --- full_suite -> integration_report ---
    const suite = p.full_suite;
    integration.text.push(`### ${id}\n#### full_suite\n${suite.text === null ? '(section missing)' : suite.text.trim()}`);
    let suiteFailed = false;
    if (suite.status === null) {
      suiteFailed = true;
      integration.missing.push(`${id}: full_suite`);
      integration.findings.push(
        finding(
          id,
          'BLOCKER',
          `The report for ${id} has no readable \`#### full_suite\` status (expected pass or fail). ` +
            `The whole-project suite, E2E, and gates are unverified for this task.`,
        ),
      );
    } else if (suite.status !== 'pass' || (suite.failed !== null && suite.failed > 0)) {
      suiteFailed = true;
      integration.findings.push(
        finding(
          id,
          'BLOCKER',
          `full_suite did not pass for ${id} (status: ${suite.status}, passed: ${count(suite.passed)}, ` +
            `failed: ${count(suite.failed)}, skipped: ${count(suite.skipped)}).`,
        ),
      );
    }

    // --- review / adversarial_test / fix_loop / pendingFollowups -> review_report ---
    review.text.push(
      [
        `### ${id}`,
        ...['adversarial_test', 'review', 'fix_loop'].map(
          (s) => `#### ${s}\n${p[s].text === null ? '(section missing)' : p[s].text.trim()}`,
        ),
        `#### pendingFollowups\n${p.pending_text === null ? '(section missing)' : p.pending_text.trim()}`,
      ].join('\n'),
    );

    if (p.review.status === null) {
      review.missing.push(`${id}: review`);
      review.findings.push(
        finding(
          id,
          'BLOCKER',
          `The report for ${id} has no readable \`#### review\` status (expected approve or request_changes). ` +
            `No review of this task is on record.`,
        ),
      );
    }
    if (p.followups === null) {
      review.missing.push(`${id}: pendingFollowups`);
      review.findings.push(
        finding(
          id,
          ELITE_DEFAULT_SEVERITY,
          `The report for ${id} has no \`### pendingFollowups\` section, so open findings cannot be ruled out.`,
        ),
      );
    }

    // `### pendingFollowups` is where open work is handed on, one line per item.
    // `fix_loop.unresolved` is read only when that section lists nothing, so a
    // report that forgot to repeat its unresolved items still shows them.
    const listed = p.followups || [];
    const open =
      listed.length > 0
        ? listed
        : p.fix_loop.unresolved.map((entry) => {
            const sev = entry.match(/\b(BLOCKER|MAJOR|MINOR|NIT)\b/);
            return finding(id, sev ? sev[1] : ELITE_DEFAULT_SEVERITY, `fix_loop.unresolved: ${entry}`);
          });
    review.findings.push(...open);

    if (open.length === 0) {
      const stagesFoundSomething = p.review.status === 'request_changes' || p.adversarial_test.status === 'findings';
      const fixLoopRan = p.fix_loop.iterations !== null && p.fix_loop.iterations >= 1;
      if (stagesFoundSomething && !fixLoopRan) {
        review.findings.push(
          finding(
            id,
            ELITE_DEFAULT_SEVERITY,
            `adversarial_test / review reported findings for ${id}, but fix_loop shows no iteration and nothing ` +
              `is listed as unresolved: those findings are unaccounted for.`,
          ),
        );
      }
      // A failed suite already explains a block that does not claim `done`, and so
      // does a task that waits for the user's answer on a design decision.
      if (!suiteFailed && !waitingTaskIds.includes(id) && (p.status === 'needs_more_work' || p.status === 'blocked')) {
        review.findings.push(
          finding(
            id,
            ELITE_DEFAULT_SEVERITY,
            `The report for ${id} says **status**: ${p.status} but lists no unresolved finding.`,
          ),
        );
      }
    }
  });

  return {
    integration_report: {
      verdict: integration.findings.length === 0 ? 'PASS' : 'FAIL',
      findings: integration.findings,
      report: integration.text.join('\n\n'),
      derived_from: ELITE_REPORT_SOURCE,
      missing_sections: integration.missing,
    },
    review_report: {
      verdict: review.findings.length === 0 ? 'APPROVE' : 'REQUEST_CHANGES',
      findings: review.findings,
      report: review.text.join('\n\n'),
      derived_from: ELITE_REPORT_SOURCE,
      missing_sections: review.missing,
    },
  };
}

/**
 * Rework notes for the next elite launch: per task, what the previous launch
 * left open. A finding owned by `*` (or by nothing this session knows) belongs
 * to the seam between tasks, so every task carries it.
 *
 * Returns Map taskId -> note (only tasks with something open).
 */
function extractEliteReworkNotes(integrationReport, reviewReport, taskIds, round) {
  const notes = new Map();
  if (!Array.isArray(taskIds)) return notes;

  const findings = [];
  for (const r of [integrationReport, reviewReport]) {
    if (r && typeof r === 'object' && Array.isArray(r.findings)) {
      findings.push(...r.findings.filter((f) => f && typeof f === 'object'));
    }
  }
  if (findings.length === 0) return notes;

  const known = new Set(taskIds);
  const shared = findings.filter((f) => !known.has(f.task_id));
  const render = (list) =>
    list
      .map((f) => `- [${f.severity || ELITE_DEFAULT_SEVERITY}] ${f.location ? `${f.location} — ` : ''}${f.problem || ''}`.trim())
      .join('\n');

  for (const taskId of taskIds) {
    const mine = findings.filter((f) => f.task_id === taskId).concat(shared);
    if (mine.length === 0) continue;
    notes.set(taskId, `[Unresolved after elite round ${round}]\n${render(mine)}`);
  }
  return notes;
}

// ------------------------------------------------------------
// Observability: what the one agent says about its own stages
// ------------------------------------------------------------
// The workflow launches the elite-developer once per round and cannot see a
// stage begin or end. What it can show is read from the report afterwards. As
// with the verdicts above, nothing is guessed: a stage the report does not
// answer for is null, and the caller shows it as not reported.

/**
 * The result one stage of one task block reports, or null when the block has no
 * readable answer for it. `fix_loop` reports how far it went, since it has no
 * status of its own.
 */
function eliteStageStatus(block, stage) {
  if (typeof block !== 'string') return null;
  const section = eliteStageSection(block, stage);
  if (section === null) return null;
  if (stage === 'fix_loop') {
    const iterations = eliteIntValue(eliteFieldValue(section, 'iterations'));
    if (iterations === null || iterations < 0) return null;
    return `${iterations} iteration(s), ${eliteListField(section, 'unresolved').length} unresolved`;
  }
  return eliteEnumValue(eliteFieldValue(section, 'status'), ELITE_STAGE_STATUSES[stage] || []);
}

/**
 * `{ task_id, stage, status }` for every task and every stage, in task order,
 * then stage order (`blocks[i]` belongs to `taskIds[i]`; see splitEliteReport).
 * `status` is null for a stage that was not reported, and a task without a block
 * still has its seven entries.
 */
function eliteStageProgress(blocks, taskIds) {
  const ids = Array.isArray(taskIds) ? taskIds : [];
  const progress = [];
  ids.forEach((id, i) => {
    const block = Array.isArray(blocks) ? blocks[i] : null;
    for (const stage of ELITE_STAGES) progress.push({ task_id: id, stage, status: eliteStageStatus(block, stage) });
  });
  return progress;
}

/**
 * The `- elapsed_ms:` a stage section reports, as a whole number of
 * milliseconds, or null. Only a plain non-negative number counts, with `ms` as
 * the one unit allowed after it and no other word following: `90s` or `1.5 min`
 * read as milliseconds would be wrong by orders of magnitude, so they are not
 * read at all. A remark in brackets after the number is fine.
 */
function eliteStageElapsedMs(block, stage) {
  if (typeof block !== 'string') return null;
  const raw = eliteFieldValue(eliteStageSection(block, stage), 'elapsed_ms');
  if (raw === null) return null;
  const m = raw.match(/^(\d+(?:\.\d+)?)(?:[ \t]*ms)?(?![ \t]*[\w.])/i);
  return m ? Math.round(Number(m[1])) : null;
}

/**
 * Wall-clock milliseconds per stage, summed over the given task blocks. Every
 * stage of ELITE_STAGES is a key. A stage no block gives a time for is null,
 * which means "not measured" and is not the same as 0.
 *
 * Pass the blocks as each launch returned them, not the per-task list the
 * session keeps: a block carried over from an earlier round would be counted
 * again.
 */
function eliteStageTimings(blocks) {
  const timings = {};
  for (const stage of ELITE_STAGES) {
    let total = null;
    for (const block of Array.isArray(blocks) ? blocks : []) {
      const ms = eliteStageElapsedMs(block, stage);
      if (ms !== null) total = (total === null ? 0 : total) + ms;
    }
    timings[stage] = total;
  }
  return timings;
}

/**
 * The usage metadata an agent returned with its result, or null when it
 * returned none. It is passed on for the manager to display and is never
 * computed with: a non-negative number, or an object, as the agent gave it.
 *
 * Copied by hand into the four workflow scripts this file is not mirrored into
 * (COPY: elite-usage); lib/elite-observability.test.js compares each copy with
 * this function.
 */
function eliteTokenUsage(result) {
  if (result === null || typeof result !== 'object' || Array.isArray(result)) return null;
  const usage = result.token_usage;
  if (typeof usage === 'number') return Number.isFinite(usage) && usage >= 0 ? usage : null;
  return usage !== null && typeof usage === 'object' && !Array.isArray(usage) ? usage : null;
}

/**
 * The usage of a session that launched the agent more than once. A single
 * reported usage is returned as it is. Several are totalled: numbers are added,
 * objects are added field by field, and a field that is not a number is left
 * out, since it has no total. Usages that cannot be added to each other (a
 * number and an object) give null: an unknown total is reported as unknown, not
 * as the last launch's share of it.
 */
function sumEliteTokenUsage(usages) {
  const reported = (Array.isArray(usages) ? usages : []).filter((u) => u !== null && u !== undefined);
  if (reported.length === 0) return null;
  if (reported.length === 1) return reported[0];
  if (reported.every((u) => typeof u === 'number')) return reported.reduce((sum, u) => sum + u, 0);
  if (!reported.every((u) => typeof u === 'object')) return null;

  const total = {};
  for (const usage of reported) {
    for (const [field, value] of Object.entries(usage)) {
      if (typeof value === 'number' && Number.isFinite(value)) total[field] = (total[field] || 0) + value;
    }
  }
  return total;
}

// --- END GENERATED: elite-report ---

const TASK_IDS = tasks.map((t) => t.id);
/** The tasks the tester and the reviewer can see: those merged, or all. */
function verifiedTaskIds() {
  const unmerged = new Set(currentUnmerged().map((u) => u.task_id));
  return TASK_IDS.filter((id) => !unmerged.has(id));
}
const workflowT0 = _now();

// ============================================================
// MAIN LOOP: 3 serial stages with rework
// ============================================================
//
// Architecture (v2):
//   Stage 0 — Spec-Prep: once, before the loop (standard/full)
//   Stage 1 — Implement: all developers in parallel
//   Stage 2 — Test: single tester (adversarial per-task + integration + E2E)
//   Stage 3 — Review: single reviewer (full profile only)
//   Stage 3.5 — Spec-Reconcile: after the loop passes, before Close (standard/full)
//
// On any stage failure, rework notes are extracted and the loop restarts at
// stage 1. No nested loops — one flat loop with sequential stages.
//
// Under `elite`, stages 1-3 are one agent: the ELITE loop below replaces the
// multi-agent loop, and Stage 0, Stage 3.5, and Close run around it unchanged.

// ============================================================
// STAGE 0 — SPEC-PREP (standard, full): derive missing specs before implementing
// ============================================================
// Runs once, ahead of the loop (rework rounds re-implement against the same
// specs). A spec-writer failure never blocks the session; it is surfaced as a
// warning and, via renderSpecPrepForDeveloper(), as an "unverified" caveat.
let specPrepReport = null;
let specPrepStageRan = false;
const specPrepWarnings = [];
if (TRACE_NEEDS_SPECS && !STAGES.specPrep) {
  specPrepWarnings.push(
    `Spec-prep skipped: trace_profile ${TRACE_PROFILE} needs basic_spec/system_test, but the ${PROFILE} pipeline has no Spec-Prep stage. ` +
      `Re-run under standard/full or generate the specs by hand.`,
  );
}
if (HAS_SPEC_PREP_STAGE) {
  phase('Spec-Prep');
  log(`--- Spec-Prep | Session ${session_id} | profile ${PROFILE} ---`);
  specPrepStageRan = true;

  let specWriterResult = null;
  try {
    specWriterResult = await trackedAgent(
      buildSpecWriterPrompt(),
      {
        label: 'spec-writer',
        phase: 'Spec-Prep',
        agentType: 'handoff-task-loop:session-spec-writer',
        model: SPEC_WRITER_MODEL,
        effort: SPEC_WRITER_EFFORT,
        schema: SPEC_WRITER_SCHEMA,
      },
      { round: 0, stage: 'spec-prep', role: 'spec-writer', task_ids: TASK_IDS },
    );
  } catch (e) {
    log(`Spec-writer error (non-fatal): ${e}`);
  }

  const folded = foldSpecWriterResult(specWriterResult);
  specPrepReport = folded.report;
  specPrepWarnings.push(...folded.warnings);
  sessionLog.push({
    round: 0,
    phase: 'spec-prep',
    specs: folded.report.specs_generated.length,
    scaffolds: folded.report.scaffolds_created.length,
    low_confidence: folded.report.low_confidence_items.length,
    checker: folded.report.checker_result ? folded.report.checker_result.verdict || null : null,
    error: folded.report.error || null,
  });
}

let mainRound = 0;
let sessionPassed = false;
// dev_isolation: nothing could be merged, so there is nothing to verify; or the
// merger returned nothing, so nobody knows what is merged.
let nothingMerged = false;
let mergerCrashed = false;
// Developers whose work the tester has not seen yet.
const awaitingTest = new Set();
let pendingFollowups = [];
// Did the review stage actually execute on the round the loop stopped at? A
// last-round test-stage FAIL breaks out before Stage 3 ever runs, even under
// `full` where HAS_REVIEW_STAGE is statically true — stages_run must report
// what ran, not what the profile permits, or the manager is told review
// happened when it did not.
let reviewStageRan = false;

const EFFECTIVE_MAX_ROUNDS = HAS_TEST_STAGE || HAS_REVIEW_STAGE ? MAX_ROUNDS : 1;

// ============================================================
// ELITE — one elite-developer per round replaces stages 1-3
// ============================================================
// The agent implements, tests, reviews, and fixes every task in one context and
// returns one report. That report is cut into a developer report per task and
// read for the two verdicts the later stages expect (lib/elite-report.js), so
// Spec-Reconcile and Close below run exactly as they do after the multi-agent
// loop.
//
// A round whose report leaves something open relaunches the agent with those
// findings as rework notes. MAX_ROUNDS bounds the launches, and after the last
// one what is still open is filed as follow-ups: the same no-escalation policy
// as the test and review stages. The agent's own fix loop is bounded by the same
// number, passed in its prompt.
let eliteResult = null;
const eliteWarnings = [];
// Observability of the launches (elite only; see the return value): the task
// blocks each launch wrote, for `stage_timings`, and the usage metadata each
// launch returned, for `token_usage`.
const eliteTimedBlocks = [];
const eliteTokenUsages = [];
if (SINGLE_AGENT_MODE && RESOLVED_BUDGETS) {
  eliteWarnings.push(
    `budgets were not applied: they are per-role limits for the developer, the integration tester, and the reviewer, ` +
      `and the ${PROFILE} profile launches none of them. The ${ELITE_AGENT_LABEL} ran without an advisory limit.`,
  );
}

while (SINGLE_AGENT_MODE && mainRound < MAX_ROUNDS && !sessionPassed) {
  mainRound++;
  const reworkedTaskIds = tasks.filter((t) => t.rework_notes).map((t) => t.id);

  phase('Elite');
  log(`--- Round ${mainRound}/${MAX_ROUNDS} | Elite | Session ${session_id} | profile ${PROFILE} | ${tasks.length} tasks ---`);
  // The stages run inside one launch, where the workflow cannot watch them
  // begin. Naming them here is what the progress display has to go on until the
  // agent returns; how each one ended is logged from its report below.
  log(`--- Round ${mainRound}/${MAX_ROUNDS} | Elite stages | profile ${PROFILE} | ${tasks.length} tasks | ${ELITE_STAGES.join(' -> ')} ---`);

  eliteResult = await trackedAgent(
    buildElitePrompt(tasks, sessionContext, MAX_ROUNDS, mainRound),
    {
      label: ELITE_AGENT_LABEL,
      phase: 'Elite',
      agentType: ELITE_AGENT_TYPE,
      model: ELITE_MODEL,
      effort: effortForRole(PROFILE, 'developer'),
    },
    { round: mainRound, stage: 'elite', role: ELITE_AGENT_LABEL, task_ids: TASK_IDS },
  );
  const eliteAgentSeq = stageTelemetry.length - 1;
  const eliteText = reportText(eliteResult);
  eliteTokenUsages.push(eliteTokenUsage(eliteResult));

  // One slot per task. A task the previous round left with nothing open keeps
  // its earlier block when this report does not mention it; a reworked task
  // does not, or its stale block would stand in for the rework. A crashed
  // launch reported nothing, so it keeps nothing.
  const previousBlocks = devResults;
  const reportedBlocks = splitEliteReport(eliteText, TASK_IDS);
  // Stage times are per launch: only what this launch wrote is counted, so a
  // block carried over below is not counted a second time.
  eliteTimedBlocks.push(...reportedBlocks.filter((block) => block !== null));
  devResults = reportedBlocks.map((block, i) => {
    if (block !== null) return block;
    const carriedOver = eliteText && mainRound > 1 && !reworkedTaskIds.includes(TASK_IDS[i]);
    return carriedOver && typeof previousBlocks[i] === 'string' ? previousBlocks[i] : null;
  });

  if (!eliteText) {
    integrationResult = null;
    reviewResult = null;
    sessionLog.push({ round: mainRound, phase: 'elite', summary: 'AGENT_ERROR' });
    log(`The ${ELITE_AGENT_LABEL} returned no report — round FAILED (fail-closed). Cannot proceed.`);
    break;
  }

  // How each stage ended, per task: what stands for the task after this round.
  for (const { task_id, stage, status } of eliteStageProgress(devResults, TASK_IDS)) {
    log(`Elite round ${mainRound} | ${task_id} | ${stage}: ${status === null ? ELITE_STAGE_NOT_REPORTED : status}`);
  }

  collectDesignDecisions(devResults, TASK_IDS.map((id) => [id]));
  const derived = deriveEliteVerdicts(devResults, TASK_IDS, waitingTaskIds(designDecisions, DECISION_MODE, TASK_IDS));
  integrationResult = derived.integration_report;
  reviewResult = derived.review_report;
  // The review ran inside the agent; it is reported as run once the agent reported.
  reviewStageRan = true;

  sessionLog.push({
    round: mainRound,
    phase: 'elite',
    integration_verdict: normalizeIntegrationVerdict(integrationResult),
    review_verdict: normalizeReviewVerdict(reviewResult),
    tasks_reported: TASK_IDS.filter((_, i) => devResults[i] !== null),
    summary: eliteText.substring(0, 500),
  });
  for (const [stage, verdict] of [
    ['test', normalizeIntegrationVerdict(integrationResult)],
    ['review', normalizeReviewVerdict(reviewResult)],
  ]) {
    gateLedger.record({
      round: mainRound,
      stage,
      role: ELITE_AGENT_LABEL,
      verdict,
      devsToLaunch: [ELITE_AGENT_LABEL],
      agentSeq: eliteAgentSeq,
      elapsed_ms: stageTelemetry[eliteAgentSeq]?.elapsed_ms,
    });
  }

  // A task with no block of its own was not reported. Like a developer that
  // never came back, that is a failure of the round, not something to file and
  // move past: the closer would have nothing to transcribe for it.
  if (!allDevelopersReported(devResults)) {
    const unreported = TASK_IDS.filter((_, i) => devResults[i] === null);
    log(`The ${ELITE_AGENT_LABEL} report has no \`## dev result\` block for: ${unreported.join(', ')} — round FAILED (fail-closed). Cannot proceed.`);
    break;
  }

  if (isIntegrationPassed(integrationResult) && isReviewApproved(reviewResult)) {
    sessionPassed = true;
    log(`Session ${session_id} PASSED in round ${mainRound}!`);
    break;
  }

  log(`Elite round ${mainRound} left findings open (suite ${normalizeIntegrationVerdict(integrationResult)}, review ${normalizeReviewVerdict(reviewResult)}). Extracting rework notes...`);
  applyReworkNotes(tasks, extractEliteReworkNotes(integrationResult, reviewResult, TASK_IDS, mainRound));

  if (mainRound >= MAX_ROUNDS) {
    log(`Findings are still open after ${MAX_ROUNDS} rounds. Filing them as follow-ups instead of failing the session.`);
    pendingFollowups = pendingFollowups.concat(
      extractUnresolvedFindings(integrationResult, ELITE_REPORT_SOURCE),
      extractUnresolvedFindings(reviewResult, ELITE_REPORT_SOURCE),
    );
    sessionPassed = true;
  }
}

// ============================================================
// MULTI-AGENT LOOP — stages 1-3 (express, standard, full)
// ============================================================
while (!SINGLE_AGENT_MODE && !BATCHED && mainRound < EFFECTIVE_MAX_ROUNDS && !sessionPassed) {
  mainRound++;
  const reworkSource = mainRound === 1 ? 'initial' : 'rework';

  // ============================================================
  // STAGE 1: IMPLEMENT — selective developer launch
  // ============================================================
  // Round 1: launch all developers.
  // Rework rounds: only re-launch developers whose tasks have rework_notes.
  // Previous reports are preserved for unaffected developers.
  phase('Implement');

  const devsToLaunch = [];
  for (let i = 0; i < dev_assignments.length; i++) {
    if (mainRound === 1) {
      devsToLaunch.push(i);
    } else {
      const hasRework = dev_assignments[i].tasks.some((tid) => taskMap[tid] && taskMap[tid].rework_notes);
      if (hasRework) devsToLaunch.push(i);
    }
  }

  log(`--- Round ${mainRound}/${EFFECTIVE_MAX_ROUNDS} | Implement | Session ${session_id} | profile ${PROFILE} | ${devsToLaunch.length}/${dev_assignments.length} devs | ${tasks.length} tasks ---`);

  if (devsToLaunch.length > 0) {
    const reworkResults = await (SHARED_TREE ? oneAtATime : parallel)(
      devsToLaunch.map((i) => () =>
        launchDeveloper(i, mainRound, EFFECTIVE_MAX_ROUNDS, reworkSource, 'Implement'),
      ),
    );
    for (let j = 0; j < devsToLaunch.length; j++) {
      devResults[devsToLaunch[j]] = reworkResults[j];
    }
  }

  sessionLog.push({
    round: mainRound,
    phase: 'implement',
    devs_launched: devsToLaunch.map((i) => dev_assignments[i].dev_label),
    results: devResults.map((r, i) => ({
      dev: dev_assignments[i].dev_label,
      summary: reportText(r) ? reportText(r).substring(0, 500) : 'AGENT_ERROR',
    })),
  });

  collectDesignDecisions(devResults, dev_assignments.map((a) => a.tasks));

  if (!allDevelopersReported(devResults)) {
    const dead = devResults.filter((r) => !reportText(r)).length;
    log(`${dead} developer(s) returned no report — round FAILED (fail-closed). Cannot proceed.`);
    // The others may have committed work, which is then listed as not merged.
    if (ISOLATION) recordBranches(mergeState, devsToLaunch, devResults.map(reportText));
    break;
  }

  devsToLaunch.forEach((i) => awaitingTest.add(i));

  if (ISOLATION) {
    const merge = await runMergeStage(mainRound, devsToLaunch);
    if (merge.crashed) {
      mergerCrashed = true;
      log(`The merger returned no result — round FAILED (fail-closed). Check ${ISOLATION.into} by hand.`);
      break;
    }
    const retry = unmergedReworkNotes(merge.failures, dev_assignments, mainRound);
    if (retry.size > 0 && mainRound < EFFECTIVE_MAX_ROUNDS) {
      log(`Some branches were not merged. Sending them back to their developers before testing.`);
      applyReworkNotes(tasks, retry);
      continue;
    }
    applyReworkNotes(tasks, new Map());
    const unmergedIds = new Set(currentUnmerged().map((u) => u.task_id));
    if (TASK_IDS.every((id) => unmergedIds.has(id))) {
      nothingMerged = true;
      log(`No task's work is merged into ${ISOLATION.into} — nothing to verify.`);
      break;
    }
  }

  // Under express, the developer's own gates are the only verification.
  if (!HAS_TEST_STAGE && !HAS_REVIEW_STAGE) {
    sessionPassed = true;
    log(`Session ${session_id} passed under profile '${PROFILE}' (implement-only).`);
    break;
  }

  // ============================================================
  // STAGE 2: TEST — single tester covers per-task + integration
  // ============================================================
  if (HAS_TEST_STAGE) {
    phase('Test');
    log(`--- Round ${mainRound}/${EFFECTIVE_MAX_ROUNDS} | Test ---`);

    integrationResult = await launchVerdictAgent(
      buildTestStagePrompt(mainRound, EFFECTIVE_MAX_ROUNDS, reworkSource, [...awaitingTest].sort((a, b) => a - b)),
      {
        label: 'tester',
        phase: 'Test',
        agentType: 'handoff-task-loop:session-integration-tester',
        model: INTEGRATION_TESTER_MODEL,
        effort: effortForRole(PROFILE, 'integration-tester'),
        schema: INTEGRATION_VERDICT_SCHEMA,
      },
      { round: mainRound, stage: 'test', role: 'integration-tester', task_ids: TASK_IDS },
    );

    sessionLog.push({
      round: mainRound,
      phase: 'test',
      verdict: normalizeIntegrationVerdict(integrationResult),
      summary: reportText(integrationResult)
        ? reportText(integrationResult).substring(0, 500)
        : 'AGENT_ERROR',
    });

    gateLedger.record({
      round: mainRound,
      stage: 'test',
      role: 'integration-tester',
      verdict: normalizeIntegrationVerdict(integrationResult),
      devsToLaunch,
      agentSeq: stageTelemetry.length - 1,
      elapsed_ms: stageElapsed(mainRound, 'test'),
    });

    if (!isIntegrationPassed(integrationResult)) {
      const testVerdict = normalizeIntegrationVerdict(integrationResult);

      // An ERROR verdict means the agent crashed or returned an empty/unparseable
      // result. Reworking with no feedback wastes a round — break immediately,
      // just as we do when a developer crashes (line ~4294).
      if (testVerdict === 'ERROR') {
        log(`Test stage returned ERROR (agent crash or empty result) — aborting loop (fail-closed).`);
        break;
      }

      const isLastRound = mainRound >= EFFECTIVE_MAX_ROUNDS;
      log(`Test stage FAILED (${testVerdict}). Extracting rework notes...`);
      applyReworkNotes(tasks, extractIntegrationReworkNotes(integrationResult, verifiedTaskIds(), mainRound));

      if (isLastRound) {
        // No escalation: the session does not fail outright. Unresolved
        // findings become follow-up tasks (see the manager's session-loop.md
        // procedure) and the workflow still reports PASS, so a session that
        // never converges cannot loop forever or block on a future session.
        log(`Test stage did NOT pass after ${EFFECTIVE_MAX_ROUNDS} rounds. Filing unresolved findings as follow-ups instead of failing the session.`);
        pendingFollowups = pendingFollowups.concat(extractUnresolvedFindings(integrationResult, 'integration-tester'));
        sessionPassed = true;
        break;
      }
      continue;
    }
    log(`Test stage PASSED.`);
  }

  // ============================================================
  // STAGE 3: REVIEW — single reviewer (full profile only)
  // ============================================================
  if (HAS_REVIEW_STAGE) {
    const isLastRound = mainRound >= EFFECTIVE_MAX_ROUNDS;
    await runReviewStage({ reviewRound: mainRound, maxRounds: EFFECTIVE_MAX_ROUNDS, isLastRound, devsToLaunch });

    if (!isReviewApproved(reviewResult)) {
      const reviewVerdict = normalizeReviewVerdict(reviewResult);

      // Same as the test stage: a crashed/empty reviewer has no feedback to
      // rework against. Break immediately instead of burning rounds.
      if (reviewVerdict === 'ERROR') {
        log(`Reviewer returned ERROR (agent crash or empty result) — aborting loop (fail-closed).`);
        break;
      }

      log(`Review FAILED (${reviewVerdict}). Extracting rework notes...`);
      applyReworkNotes(tasks, extractReviewReworkNotes(reviewResult, verifiedTaskIds(), mainRound));

      if (isLastRound) {
        // Same no-escalation policy as the test stage above: file follow-ups,
        // let the session pass, do not hand an unfinished loop to the future.
        log(`Review did NOT pass after ${EFFECTIVE_MAX_ROUNDS} rounds. Filing unresolved findings as follow-ups instead of failing the session.`);
        pendingFollowups = pendingFollowups.concat(extractUnresolvedFindings(reviewResult, 'reviewer'));
        sessionPassed = true;
        break;
      }
      continue;
    }
    log(`Review APPROVED.`);
  }

  // All active stages passed
  sessionPassed = true;
  log(`Session ${session_id} PASSED in round ${mainRound}!`);
}

// ============================================================
// BATCHED FLOW — developers edit side by side, then one agent verifies and fixes
// ============================================================
// SPEC-VFY-013 to 015 and 019. Failing tests first where asked, then every
// developer at once, then one agent that runs the checks and fixes until they
// pass. What changed is compared with what was reported. A review follows under
// `full`, and under `standard` when the changes ask for one; its findings go to
// one fixing agent, which alternates with the reviewer. Neither the developers
// nor the verifier are started again for a failure.

/** Why the session did not pass, for `final_check` and `task_outcomes`. */
let stopReason = null;
/** Tasks whose developer was launched. */
const startedTasks = new Set();
/** What the agents that ran the checks reported, over all their launches. */
const evidence = { checks: [], skipped: [], preexisting: [], warnings: [], mutationsRun: 0 };
const batched = {
  state: 'failed',
  reason: null,
  redFixCount: 0,
  /** Made while the failing tests were confirmed: no comparison lists them. */
  redFixes: [],
  fixCount: 0,
  fixes: [],
  testChanges: [],
  behaviourChanges: [],
  remaining: [],
  undeclared: [],
  reviewTrigger: [],
  wholeTestRuns: null,
  /** The files the last comparison listed, with their content; null before the first. */
  hashes: null,
  /** Files reported as changed since then. */
  declared: [],
  /** What the review-fixer answered to the last review, with the findings it was given. */
  answer: null,
};
const SNAPSHOT = BATCHED ? snapshotName(VERIFICATION, session_id) : null;

const addNew = (list, items) => {
  const known = new Set(list.map((item) => JSON.stringify(item)));
  for (const item of items) {
    if (!known.has(JSON.stringify(item))) list.push(item);
  }
};

/** `verification` of the result, for the part only batched mode has. */
function batchedReport() {
  return {
    state: batched.state,
    reason: batched.reason,
    red_fix_count: batched.redFixCount,
    fix_count: batched.fixCount,
    fixes: batched.fixes,
    test_changes: batched.testChanges,
    behaviour_changes: batched.behaviourChanges,
    remaining: batched.remaining,
    undeclared_changes: batched.undeclared,
    review_trigger: batched.reviewTrigger,
    whole_test_runs: batched.wholeTestRuns,
  };
}

/** A session that passed may still hold work that must not count as verified. */
function unverifiedWarnings() {
  if (!BATCHED || !sessionPassed || batched.state !== 'unverified') return [];
  return [`${TASK_IDS.join(', ')} are unverified: ${batched.reason}. Leave them in \`review\`, not \`done\`, until they are checked.`];
}

/** Take over what a judged report says was changed. */
function recordFixes(judged) {
  batched.fixes.push(...judged.fixes);
  batched.declared.push(...judged.fixes.flatMap((f) => f.files), ...judged.testChanges.map((c) => String(c.file)));
  batched.testChanges.push(...judged.testChanges);
  batched.behaviourChanges.push(...judged.behaviourChanges);
}

/** Take over the evidence of a judged report of an agent that verifies and fixes. */
function recordVerification(judged, result, mutationsLeft) {
  recordFixes(judged);
  batched.fixCount += judged.fixCount;
  batched.remaining = judged.remaining;
  evidence.checks.push(...judged.checks);
  addNew(evidence.preexisting, judged.preexisting);
  addNew(evidence.warnings, judged.warnings);
  addNew(evidence.skipped, Array.isArray(result.skipped_mutations) ? result.skipped_mutations.map(String) : []);
  // Without a number the whole budget counts as used: the limit is for the session.
  const ran = Number.isInteger(result.mutations_run) ? result.mutations_run : mutationsLeft;
  if (ran > mutationsLeft) {
    addNew(evidence.warnings, [`${ran} mutation checks were run where ${mutationsLeft} were left`]);
  }
  evidence.mutationsRun += ran;
}

/** Compare the files with what was reported since the last comparison. */
function compareChanges(answer) {
  const changes = judgeChanges(answer, { declared: batched.declared, previous: batched.hashes });
  if (!changes.problem) {
    batched.hashes = changes.hashes;
    batched.declared = [];
  }
  addNew(batched.undeclared, changes.undeclared);
  return changes;
}

/**
 * Launch an agent whose report `judge` can read, and once more when it cannot.
 * `launch(relaunched)` starts it; `judged` is null when both reports are unreadable.
 */
async function launchReadable(launch, judge) {
  let result = await launch(false);
  let judged = judge(result);
  if (judged) return { result, judged, relaunched: false };
  log('An agent returned no readable report — launching it once more.');
  result = await launch(true);
  judged = judge(result);
  return { result, judged, relaunched: true };
}

async function runBatched() {
  const all = dev_assignments.map((_, i) => i);
  const stop = (reason) => {
    stopReason = reason;
    return false;
  };
  devResults = dev_assignments.map(() => null);

  /** Launch developers side by side; false when one of them returned no report twice. */
  const launchWave = async (devIndexes, step) => {
    mainRound += 1;
    phase('Implement');
    log(`--- Implement | ${step.step} | ${devIndexes.length} devs ---`);
    const launch = async (indexes, relaunched) => {
      const results = await (SHARED_TREE ? oneAtATime : parallel)(
        indexes.map((i) => () => launchDeveloper(i, 1, 1, 'initial', 'Implement', { ...step, relaunched })),
      );
      indexes.forEach((i, j) => {
        devResults[i] = results[j];
      });
    };
    const silent = () => devIndexes.filter((i) => !reportText(devResults[i]));
    await launch(devIndexes, false);
    if (silent().length > 0) await launch(silent(), true);
    for (const i of devIndexes) {
      // The failing-test step leaves the other tasks of a developer for the next launch.
      const worked = dev_assignments[i].tasks.filter((id) => step.step !== 'tests' || step.redTaskIds.includes(id));
      worked.forEach((id) => startedTasks.add(id));
    }
    sessionLog.push({
      round: mainRound,
      phase: 'implement',
      devs_launched: devIndexes.map((i) => dev_assignments[i].dev_label),
      results: devIndexes.map((i) => ({
        dev: dev_assignments[i].dev_label,
        summary: reportText(devResults[i]) ? reportText(devResults[i]).substring(0, 500) : 'AGENT_ERROR',
      })),
    });
    collectDesignDecisions(devIndexes.map((i) => devResults[i]), devIndexes.map((i) => dev_assignments[i].tasks));
    return silent().length === 0;
  };
  const noReport = 'a developer returned no report, also when launched again';

  /** Have the failing tests written and confirmed before any implementation. */
  const confirmRed = async (redTaskIds) => {
    const devs = all.filter((i) => dev_assignments[i].tasks.some((id) => redTaskIds.includes(id)));
    if (!(await launchWave(devs, { step: 'tests', redTaskIds }))) return stop(noReport);
    const { judged } = await launchReadable(
      (relaunched) =>
        launchVerifier(
          `red-check${relaunched ? ':retry' : ''}`,
          buildVerifierPrompt({
            intro: `You are the session's verifier for the failing tests.`,
            section: buildRedCheckSection(VERIFICATION, { redTaskIds, limit: fixLimit(MAX_ROUNDS, redTaskIds), relaunched }),
            taskIds: redTaskIds,
            devIndexes: devs,
          }),
          RED_CHECK_SCHEMA,
        ),
      (result) => judgeRedCheck(result, redTaskIds, (id) => redParts(VERIFICATION, id)),
    );
    sessionLog.push({ round: mainRound, phase: 'red-check', unconfirmed: judged ? judged.unconfirmed : 'AGENT_ERROR' });
    if (!judged) return stop('the agent that confirms the failing tests returned no report');
    evidence.checks.push(...judged.checks);
    batched.redFixCount = judged.fixCount;
    // Made before the snapshot, so no comparison shows them: name them for the review.
    batched.redFixes = judged.fixes;
    batched.fixes.push(...judged.fixes);
    batched.testChanges.push(...judged.testChanges);
    if (judged.unconfirmed.length === 0) return true;
    return stop(`the failing test of ${judged.unconfirmed.join(', ')} was not confirmed (${judged.reasons.join('; ')})`);
  };

  /** Have everything verified and fixed by one agent; false ends the session. */
  const verify = async () => {
    const { result, judged, relaunched } = await launchReadable(
      (again) =>
        launchVerifier(
          `tester${again ? ':retry' : ''}`,
          buildVerifierPrompt({
            intro: `You are the session's **sole tester**, and you fix what you find.`,
            section: buildVerifyFixSection(VERIFICATION, {
              taskIds: TASK_IDS,
              snapshot: SNAPSHOT,
              limit: fixLimit(MAX_ROUNDS, TASK_IDS),
              relaunched: again,
            }),
            taskIds: TASK_IDS,
            devIndexes: all,
            wiring: true,
          }),
          VERIFY_FIX_SCHEMA,
        ),
      (answer) => judgeVerifyFix(answer, { commands: VERIFICATION.commands }),
    );
    const verdict = !judged ? 'ERROR' : judged.state === 'failed' ? 'FAIL' : 'PASS';
    sessionLog.push({
      round: mainRound,
      phase: 'test',
      verdict,
      summary: judged ? String(result.report || '').substring(0, 500) : 'AGENT_ERROR',
    });
    gateLedger.record({
      round: mainRound,
      stage: 'test',
      role: 'integration-tester',
      verdict,
      devsToLaunch: all,
      agentSeq: stageTelemetry.length - 1,
      elapsed_ms: stageElapsed(mainRound, 'test'),
    });
    if (!judged) {
      batched.reason = 'the tester returned no report, also when launched again';
      return stop(batched.reason);
    }
    recordVerification(judged, result, MAX_MUTATIONS);
    batched.state = judged.state;
    batched.reason = judged.reason;
    integrationResult = {
      verdict,
      findings: judged.remaining.map((f) => ({
        task_id: f.task_id,
        severity: 'MAJOR',
        location: f.location,
        problem: `${f.problem}${f.tried ? ` (tried: ${f.tried})` : ''}`,
      })),
      report: result.report || '(no report)',
    };
    if (judged.state === 'failed') return stop(judged.reason);

    const changes = await checkChanges();
    batched.wholeTestRuns = changes.problem ? null : changes.runs.test || 0;
    if (changes.problem === 'no_snapshot') return stop('no snapshot was taken before the fixes, so nobody can tell what was changed');
    if (changes.problem) addNew(evidence.warnings, ['the list of changed files could not be read; the review looks at the whole working tree']);
    addNew(
      evidence.warnings,
      fixCountWarnings(judged, changes, { commands: VERIFICATION.commands, mutationsRun: evidence.mutationsRun, relaunched }),
    );
    // With what the confirmation of the failing tests changed.
    batched.reviewTrigger = reviewTriggers({ ...judged, testChanges: batched.testChanges }, changes, batched.redFixes);
    return true;
  };

  const checkChanges = async () => {
    const ask = async (label) =>
      compareChanges(await launchVerifier(label, buildChangeCheckPrompt(session_id, SNAPSHOT), CHANGE_CHECK_SCHEMA));
    const changes = await ask('change-check');
    return changes.problem === 'unreadable' ? ask('change-check:retry') : changes;
  };

  /** Review, and fix what the review finds, until it approves; false ends the session. */
  const review = async () => {
    for (let fixes = 0; ; fixes++) {
      await runReviewStage({
        reviewRound: fixes + 1,
        // One review more than there are fixes: the last fix is reviewed too.
        maxRounds: MAX_ROUNDS + 1,
        isLastRound: fixes >= MAX_ROUNDS,
        devsToLaunch: [],
      });
      if (reviewResult && reviewResult.no_passing_record === true) {
        return stop('the reviewer found no passing record of the whole test');
      }
      const repairs = reviewResult && Array.isArray(reviewResult.repairs) ? reviewResult.repairs : [];
      const repaired = repairs.flatMap((r) => (r && r.changed_paths) || []).map(String);
      batched.declared.push(...repaired);
      if (isReviewApproved(reviewResult)) return true;
      if (normalizeReviewVerdict(reviewResult) === 'ERROR') return stop('the reviewer returned no verdict');
      const findings = extractUnresolvedFindings(reviewResult, 'reviewer');
      if (fixes >= MAX_ROUNDS) {
        if (findings.some((f) => f.severity === 'BLOCKER')) {
          return stop(`the review still has a BLOCKER after ${MAX_ROUNDS} fixes`);
        }
        pendingFollowups = pendingFollowups.concat(findings);
        return true;
      }
      if (!(await fixReview(findings, repaired))) return stop('the review-fixer returned no report, also when launched again');
    }
  };

  const fixReview = async (findings, repaired) => {
    mainRound += 1;
    phase('Review');
    log(`--- Review fixes | ${findings.length} finding(s) ---`);
    const mutationsLeft = Math.max(MAX_MUTATIONS - evidence.mutationsRun, 0);
    const { result, judged, relaunched } = await launchReadable(
      (again) =>
        trackedAgent(
          buildVerifierPrompt({
            intro: `You are the session's review-fixer: you fix every finding of the review and make all checks pass again.`,
            section: buildReviewFixSection(VERIFICATION, {
              taskIds: TASK_IDS,
              limit: fixLimit(MAX_ROUNDS, TASK_IDS),
              mutationsLeft,
              repaired,
              relaunched: again,
            }),
            taskIds: TASK_IDS,
            devIndexes: all,
            wiring: true,
            findings,
          }),
          {
            label: `review-fixer${again ? ':retry' : ''}`,
            phase: 'Review',
            agentType: 'handoff-task-loop:session-review-fixer',
            model: REVIEW_FIXER_MODEL,
            effort: effortForRole(PROFILE, 'reviewer'),
            schema: REVIEW_FIX_SCHEMA,
          },
          { round: mainRound, stage: 'review-fix', role: 'review-fixer', task_ids: TASK_IDS },
        ),
      (answer) => judgeVerifyFix(answer, { commands: VERIFICATION.commands }),
    );
    sessionLog.push({
      round: mainRound,
      phase: 'review-fix',
      summary: judged ? String(result.report || '').substring(0, 500) : 'AGENT_ERROR',
    });
    if (!judged) return false;
    recordVerification(judged, result, mutationsLeft);
    if (judged.fixes.length > 0 && judged.state === 'unverified') {
      batched.state = 'unverified';
      batched.reason = judged.reason;
    }
    batched.answer = {
      findings,
      responses: Array.isArray(result.responses) ? result.responses : [],
      fixes: judged.fixes,
      testChanges: judged.testChanges,
      remaining: judged.remaining,
      report: result.report,
      undeclared: [],
      unreadable: false,
    };
    // Nobody reported what the first of two launches changed: have the review look at it.
    if (relaunched) {
      const changes = await checkChanges();
      batched.answer.undeclared = changes.undeclared;
      batched.answer.unreadable = !!changes.problem;
      if (changes.problem) {
        addNew(evidence.warnings, ['the list of files changed by the review-fixer that ended without a report could not be read']);
      }
    }
    return true;
  };

  const run = async () => {
    const redTaskIds = TASK_IDS.filter((id) => needsRed(VERIFICATION, id));
    if (redTaskIds.length > 0 && !(await confirmRed(redTaskIds))) return false;
    if (!(await launchWave(all, { step: 'implement', redTaskIds }))) return stop(noReport);
    if (!(await verify())) return false;
    return HAS_REVIEW_STAGE || batched.reviewTrigger.length > 0 ? review() : true;
  };

  sessionPassed = await run();
  if (!sessionPassed) batched.reason ||= stopReason;
  log(sessionPassed ? `Session ${session_id}: verified and reviewed.` : `Session ${session_id} stopped: ${stopReason}.`);
}

/** `## Verification` of the reviewer in batched mode; `round` counts its launches. */
function renderBatchedReview(round) {
  const early = [...batched.redFixes.flatMap((f) => f.files), ...batched.testChanges.map((c) => String(c.file))];
  const files = batched.hashes ? [...new Set([...batched.hashes.keys(), ...early])] : null;
  const lines = [
    `## Verification`,
    `Mode: batched. First run \`handoff-mcp verify status test\`. Unless its \`ok\` is true, review nothing: return the verdict`,
    `REQUEST_CHANGES with \`no_passing_record: true\`, no finding, and the answer of that command as your report.`,
    `Mutation checks are limited to ${MAX_MUTATIONS} for the session; the places left out are reported as skipped_mutations`,
    `(${evidence.skipped.join('; ') || 'none'}) and are not a finding.`,
    `Report in \`repairs\` every file you edit yourself: an edit nobody reported fails the session.`,
  ];
  const list = (title, items) => {
    if (items.length > 0) lines.push('', title, ...items.map((item) => `- ${item}`));
  };
  const fixLines = (fixes) => fixes.map((f) => `${f.files.join(', ') || '(no file named)'}: ${f.reason}`);
  const testLines = (changes) => changes.map((c) => `${c.file}: ${c.change} (${c.reason})`);
  if (batched.answer) {
    const { findings, responses, fixes, testChanges, remaining, undeclared, unreadable, report } = batched.answer;
    lines.push(
      '',
      `An agent fixed the findings of your previous review and ran the checks again. Look only at whether each finding is fixed,`,
      `whether you accept what it rejected, and whether its changes brought a new problem.`,
    );
    list('Findings of the previous review:', findings.map((f) => `${f.task_id} [${f.severity}] ${f.location || ''} — ${f.problem}`));
    list('Its answers:', responses.map((r) => `[${r.action}] ${r.finding} — ${r.evidence}`));
    list('Files it changed:', fixLines(fixes));
    list('Tests it changed:', testLines(testChanges));
    list('What it could not fix:', remaining.map((f) => `${f.task_id} [${f.stage}] ${f.problem}`));
    list('Changes nobody reported. Judge them too:', undeclared);
    if (unreadable) lines.push('', 'Another launch changed files too, and which ones could not be read: look at the whole working tree.');
    if (isFilled(report)) lines.push('', 'Its report:', report);
    return lines.join('\n');
  }
  if (!HAS_REVIEW_STAGE) {
    list('This profile has no review; this one runs because of:', batched.reviewTrigger);
    lines.push(
      files
        ? `Review only these files, which other agents than the developers changed: ${files.join(', ')}.`
        : `Which files other agents than the developers changed could not be read: review the whole working tree.`,
    );
  }
  list('Changes by the agent that ran the checks:', fixLines(batched.fixes));
  list('Tests whose expected values it changed:', testLines(batched.testChanges));
  list('Public behaviour or stored formats it changed:', batched.behaviourChanges.map((c) => `${c.what} (${c.reason})`));
  list('Changes nobody reported. Judge whether each is right and belongs here:', batched.undeclared);
  return lines.join('\n');
}

/**
 * The prompt of an agent that verifies in batched mode. `wiring` adds the
 * session's wiring expectation, `findings` what a review found.
 */
function buildVerifierPrompt({ intro, section, taskIds, devIndexes, wiring = false, findings = null }) {
  return [
    intro,
    ``,
    RESPONSE_LANGUAGE_INSTRUCTION,
    ``,
    `## Session info`,
    `- Session: ${session_id}`,
    `- Branch: ${sessionContext.branch}`,
    ``,
    `## Tasks`,
    tasks
      .filter((t) => taskIds.includes(t.id))
      .map(
        (t) =>
          `### Task: ${t.id} — ${t.title}\n` +
          `**done_criteria**: ${JSON.stringify(t.done_criteria)}\n` +
          `**spec**: ${t.spec_path || 'none'}`,
      )
      .join('\n---\n'),
    ``,
    section,
    ...(findings
      ? [
          ``,
          `## Findings of the review`,
          ...findings.map((f) => `- ${f.task_id} [${f.severity}] ${f.location || ''} — ${f.problem}`),
          ``,
          `## Report of the review`,
          reportText(reviewResult) || '(no report)',
          ``,
          `## Report of the agent that verified before it`,
          reportText(integrationResult) || '(no report)',
        ]
      : []),
    ...(wiring
      ? [
          ``,
          `## Wiring expectation`,
          `**integration_expected = ${INTEGRATION_EXPECTED}**`,
          INTEGRATION_EXPECTED
            ? `Code that is implemented but unreachable from a real entry point is a failure of stage wiring.`
            : `Unwired code is not a failure in this session: record what is left unconnected in your report.`,
        ]
      : []),
    ``,
    `## Developer reports`,
    devIndexes
      .map((i) => `## Developer ${dev_assignments[i].dev_label} Report\n${reportText(devResults[i]) || 'No report'}`)
      .join('\n\n---\n\n'),
    renderDecisionsForVerifiers(designDecisions, DECISION_MODE),
    ``,
    INJECTED_CONTEXT,
    ``,
    buildHandoffContextSection('integration-tester', PROFILE),
    RESOLVED_BUDGETS ? `\n${buildBudgetSection('integration-tester', RESOLVED_BUDGETS['integration-tester'])}` : '',
  ]
    .filter(Boolean)
    .join('\n');
}

function launchVerifier(label, prompt, schema) {
  phase('Test');
  return trackedAgent(
    prompt,
    {
      label,
      phase: 'Test',
      agentType: 'handoff-task-loop:session-integration-tester',
      model: INTEGRATION_TESTER_MODEL,
      effort: effortForRole(PROFILE, 'integration-tester'),
      schema,
    },
    { round: mainRound, stage: 'test', role: 'integration-tester', task_ids: TASK_IDS },
  );
}

if (BATCHED) await runBatched();

// ============================================================
// STAGE 3.5 — SPEC-RECONCILE (standard, full): sync specs with the implementation
// ============================================================
// Runs once, after the implement/test/review loop passed and before Close, so the
// closer sees any contract_ambiguity as a pending follow-up. Unresolved findings
// (the loop ran out of rounds) downgrade it to read-only audit: code that failed
// verification must not be written into a normative spec. A reconciler failure
// never fails the session; it is surfaced as a warning.
let specReconcileReport = null;
let reconcileStageRan = false;
const reconcileWarnings = [];
if (sessionPassed && HAS_RECONCILE_STAGE) {
  phase('Spec-Reconcile');
  // Code that is not in the tree must not be written into a normative spec.
  const reconcileMode = pendingFollowups.length > 0 || currentUnmerged().length > 0 ? 'audit' : 'apply';
  log(`--- Spec-Reconcile | Session ${session_id} | mode ${reconcileMode} ---`);
  reconcileStageRan = true;

  let reconcilerResult = null;
  try {
    reconcilerResult = await trackedAgent(
      buildSpecReconcilerPrompt(reconcileMode),
      {
        label: 'spec-reconciler',
        phase: 'Spec-Reconcile',
        agentType: 'handoff-task-loop:session-spec-reconciler',
        model: SPEC_RECONCILER_MODEL,
        effort: SPEC_RECONCILER_EFFORT,
        schema: SPEC_RECONCILER_SCHEMA,
      },
      { round: mainRound, stage: 'spec-reconcile', role: 'spec-reconciler', task_ids: TASK_IDS },
    );
  } catch (e) {
    log(`Spec-reconciler error (non-fatal): ${e}`);
  }

  const folded = foldSpecReconcilerResult(reconcilerResult, reconcileMode);
  specReconcileReport = folded.report;
  reconcileWarnings.push(...folded.warnings);
  pendingFollowups = pendingFollowups.concat(folded.followups);
  sessionLog.push({
    round: mainRound,
    phase: 'spec-reconcile',
    mode: reconcileMode,
    ambiguities: folded.followups.length,
    error: folded.report.error || null,
  });
}

// ============================================================
// FINAL CHECK — the record of the whole test decides (SPEC-VFY-015)
// ============================================================
// After review and spec reconcile, which may still change files, and before the
// tasks are closed. Only the JSON the agent hands on is judged.
let finalCheck = null;
const finalCheckWarnings = [];
if (VERIFICATION && VERIFICATION.finalCheck) {
  if (!sessionPassed) {
    finalCheck = { ok: false, record_id: null, rerun: false, reason: `not run: ${stopReason || 'the session did not pass before it'}` };
  } else {
    phase('Final-Check');
    log(`--- Final-Check | Session ${session_id} ---`);
    let answer = null;
    try {
      answer = await trackedAgent(
        buildFinalCheckPrompt(session_id, BATCHED ? SNAPSHOT : null),
        {
          label: 'final-check',
          phase: 'Final-Check',
          agentType: 'handoff-task-loop:session-integration-tester',
          model: INTEGRATION_TESTER_MODEL,
          effort: effortForRole(PROFILE, 'integration-tester'),
          schema: FINAL_CHECK_SCHEMA,
        },
        { round: mainRound, stage: 'final-check', role: 'integration-tester', task_ids: TASK_IDS },
      );
    } catch (e) {
      // Left null, which is judged as a failure.
      log(`Final check error: ${e}`);
    }
    const { warnings, ...judged } = judgeFinalCheck(answer, VERIFICATION.definitions.test);
    finalCheck = judged;
    if (BATCHED) {
      const changes = compareChanges(answer);
      if (!changes.problem) batched.wholeTestRuns = changes.runs.test || 0;
      if (!changes.problem && !changes.definitions) {
        finalCheckWarnings.push('whether the checks other than the whole test are still defined as at the start is unknown');
      }
      const problem = changes.problem
        ? 'what was changed after the last comparison could not be read'
        : changes.undeclared.length > 0
          ? `files changed after the last comparison and nobody reported it: ${changes.undeclared.join(', ')}`
          : changedDefinitions(VERIFICATION, changes).length > 0
            ? `the definition of ${changedDefinitions(VERIFICATION, changes).join(', ')} is not what it was when the session started`
            : null;
      if (finalCheck.ok && problem) finalCheck = { ...finalCheck, ok: false, reason: problem };
    }
    finalCheckWarnings.push(...warnings);
    if (!finalCheck.ok) {
      sessionPassed = false;
      stopReason = `the final check did not pass: ${finalCheck.reason}`;
      log(`Session ${session_id}: ${stopReason}.`);
    }
    sessionLog.push({ round: mainRound, phase: 'final-check', ok: finalCheck.ok, reason: finalCheck.reason });
  }
}

// ============================================================
// STAGE 4 — CLOSE (standard, full): automated Step 6 processing
// ============================================================
// A closer failure never fails the session: the work itself already passed its
// verification stages. It is surfaced as `warnings` so the manager can finish
// the close-out by hand instead of silently skipping it.
let closerResult = null;
const closerWarnings = [
  ...isolationWarnings,
  ...specPrepWarnings,
  ...verdictWarnings,
  ...eliteWarnings,
  ...reconcileWarnings,
  // A set: the agents that verify and the final check may all say the number of tests is unknown.
  ...new Set(
    [...evidence.warnings, ...finalCheckWarnings, ...unverifiedWarnings()].map(
      (w) => `verification: ${w}`,
    ),
  ),
];
if (mergerCrashed) {
  closerWarnings.push(
    `dev_isolation: the merger returned no result; check which branches ${ISOLATION.into} holds before closing any task.`,
  );
}
for (const u of currentUnmerged()) {
  closerWarnings.push(
    `dev_isolation: ${u.task_id} is not merged into ${ISOLATION.into} (${u.reason}${u.files.length > 0 ? `: ${u.files.join(', ')}` : ''}; `
      + `branch ${u.branches.join(', ') || 'not reported'}). Clear it, then merge with handoff_worktree_merge only.`,
  );
}
// Tasks whose close-out the closer reported as failed or incomplete
// (ops_failed / unexecuted_ops), tasks missing from its tasks_processed, or
// every task when the closer itself failed (`error`). Empty when the closer
// did not run. Also holds tasks whose claimed status/criteria/requirement-link
// state did not match what the closer-verifier read back from disk. A task
// left in `review` for a missing requirement link that the disk confirms is
// NOT in here: it is reported under `warnings` (requirement_link_missing).
const closerFailedTasks = [];
if ((sessionPassed || nothingMerged) && HAS_TEST_STAGE) {
  phase('Close');
  log(`--- Close | Session ${session_id} ---`);
  try {
    closerResult = await trackedAgent(
      buildCloserPrompt(),
      {
        label: 'closer',
        phase: 'Close',
        agentType: 'handoff-task-loop:session-closer',
        model: CLOSER_MODEL,
        effort: CLOSER_EFFORT,
        schema: CLOSER_SCHEMA,
      },
      { round: mainRound, stage: 'close', role: 'closer', task_ids: TASK_IDS },
    );
  } catch (e) {
    closerResult = { error: String(e), tasks_processed: [] };
    log(`Closer agent error (non-fatal): ${e}`);
  }

  if (closerResult === null || closerResult === undefined || typeof closerResult !== 'object') {
    closerResult = { error: 'closer agent returned no structured result (crashed or skipped)', tasks_processed: [] };
  }
  if (!Array.isArray(closerResult.tasks_processed)) closerResult.tasks_processed = [];

  if (closerResult.error) {
    closerWarnings.push(
      `Closer agent failed (${closerResult.error}). Step 6 was NOT automated — close tasks manually: ${TASK_IDS.join(', ')}.`,
    );
  } else {
    const processed = new Set(closerResult.tasks_processed.map((p) => p.task_id));
    for (const t of tasks) {
      if (!processed.has(t.id)) {
        closerWarnings.push(`Closer did not report on task ${t.id}: not processed — close it manually.`);
        if (!closerFailedTasks.includes(t.id)) closerFailedTasks.push(t.id);
      }
    }
  }
  // A failed or unattempted call means the task is NOT closed, whatever
  // status_set claims: surface it instead of treating the result as clean.
  // This runs with a top-level `error` too: a closer with no handoff access is
  // told to list every call under `unexecuted_ops` AND set `error`.
  for (const p of closerResult.tasks_processed) {
    const failed = Array.isArray(p.ops_failed) ? p.ops_failed : [];
    const unexecuted = Array.isArray(p.unexecuted_ops) ? p.unexecuted_ops : [];
    // 'unchanged' means the closer did not close this task, even if it forgot to
    // list the ops it could not run.
    const unchanged = p.status_set === 'unchanged';
    if (failed.length === 0 && unexecuted.length === 0 && !unchanged) continue;
    if (!closerFailedTasks.includes(p.task_id)) closerFailedTasks.push(p.task_id);
    const parts = [
      ...(unchanged ? ['status_set is unchanged: the task was not closed'] : []),
      ...failed.map((o) => `${o.op} failed: ${o.error}`),
      ...unexecuted.map((o) => `${o.op} not executed: ${o.reason}`),
    ];
    closerWarnings.push(
      `closer_failed: task ${p.task_id} close-out is incomplete (${parts.join('; ')}) — finish it manually.`,
    );
  }
  // A closer-level error leaves every task of the session to close by hand.
  if (closerResult.error) {
    for (const id of TASK_IDS) {
      if (!closerFailedTasks.includes(id)) closerFailedTasks.push(id);
    }
  }

  // The closer's report is a claim, not evidence: read every claimed task back
  // from disk and compare. Tasks that are already closer_failed (and a
  // closer-level error, which fails them all) have nothing left to verify.
  const claims = closerResult.tasks_processed.filter(
    (p) => TASK_IDS.includes(p.task_id) && !closerFailedTasks.includes(p.task_id),
  );
  if (claims.length > 0) {
    const verifyIds = [...new Set(claims.map((p) => p.task_id))];
    let verification = null;
    try {
      verification = await trackedAgent(
        buildCloserVerifierPrompt(verifyIds),
        {
          label: 'closer-verifier',
          phase: 'Close',
          agentType: 'handoff-task-loop:session-closer-verifier',
          model: CLOSER_VERIFIER_MODEL,
          effort: CLOSER_VERIFIER_EFFORT,
          schema: CLOSER_VERIFIER_SCHEMA,
        },
        { round: mainRound, stage: 'close', role: 'closer-verifier', task_ids: verifyIds },
      );
    } catch (e) {
      log(`Closer verifier error (non-fatal): ${e}`);
    }
    // No usable result is "could not verify", never a silent pass: with
    // observed = null every claimed task comes back 'unverified'.
    let observed = null;
    if (verification === null || verification === undefined || typeof verification !== 'object') {
      closerWarnings.push('Closer verification failed (the verifier returned no structured result) — claimed close-outs were NOT verified on disk.');
    } else if (verification.error) {
      closerWarnings.push(`Closer verification failed (${verification.error}) — claimed close-outs were NOT verified on disk.`);
    } else {
      observed = verification.tasks;
    }
    const byTask = new Map();
    const unmerged = ISOLATION ? currentUnmerged().map((u) => u.task_id) : null;
    for (const m of compareCloserClaimsWithDisk(claims, observed, { unmerged })) {
      if (!byTask.has(m.task_id)) byTask.set(m.task_id, []);
      byTask.get(m.task_id).push(m.message);
    }
    for (const [id, messages] of byTask) {
      if (!closerFailedTasks.includes(id)) closerFailedTasks.push(id);
      closerWarnings.push(
        `closer_failed: task ${id} close-out does not match the disk (${messages.join('; ')}) — verify and finish it manually.`,
      );
    }
  }
  // A task the closer left in `review` because it has no requirement link is a
  // finished close-out, not a failure: it stays out of closer_failed_tasks and
  // is named here so the manager can see why it is not `done`. A task whose
  // close-out failed for any reason (including a missing-link claim the disk
  // does not bear out) already has its closer_failed warning instead.
  // Only session tasks: those are the ones the verifier read back.
  for (const p of closerResult.tasks_processed) {
    if (p.requirement_link_missing !== true || !TASK_IDS.includes(p.task_id)) continue;
    if (closerFailedTasks.includes(p.task_id)) continue;
    closerWarnings.push(
      `requirement_link_missing: task ${p.task_id} has no requirement link, so the closer left it in review instead of done `
        + `(not a closer failure). Link it with requirement_ids, or label it no-trace, then mark it done.`,
    );
  }
  if (Array.isArray(closerResult.warnings)) {
    closerWarnings.push(...closerResult.warnings);
  }
  const byHand = currentUnmerged().map((u) => u.task_id).filter((id) => closerFailedTasks.includes(id));
  if (byHand.length > 0) {
    closerWarnings.push(
      `dev_isolation: close ${byHand.join(', ')} by hand as \`review\` with the label awaiting-merge (in one call), never \`done\`.`,
    );
  }
}

// ============================================================
// Return structured result
// ============================================================
return {
  session_id,
  profile: PROFILE,
  trace_profile: TRACE_PROFILE,
  stages_run: {
    // Stage 0, reported only when it actually executed.
    specPrep: specPrepStageRan,
    implement: true,
    test: HAS_TEST_STAGE,
    integrate: HAS_TEST_STAGE,
    // Actually executed, not merely permitted by the profile: a last-round
    // test-stage FAIL breaks out before Stage 3 runs even under `full`.
    review: reviewStageRan,
    // Stage 3.5, likewise reported only when it actually executed.
    reconcile: reconcileStageRan,
  },
  integration_expected: INTEGRATION_EXPECTED,
  response_language: RESPONSE_LANGUAGE,
  passed: sessionPassed,
  rounds: mainRound,
  review_rework_rounds: 0,
  task_ids: tasks.map((t) => t.id),
  dev_reports: devResults,
  // Only with `args.verification`: the mode that ran and why. In batched mode
  // also how the verification ended, what was fixed and changed on the way, every
  // recorded run, and what was left out or found already failing.
  ...(VERIFICATION
    ? { verification: { ...verificationReport(VERIFICATION), ...(BATCHED ? batchedReport() : {}) } }
    : {}),
  ...(BATCHED
    ? {
        checks: evidence.checks,
        skipped_mutations: evidence.skipped,
        preexisting_failures: evidence.preexisting,
      }
    : {}),
  // Where a final check is owed ({ ok, record_id, rerun, reason }). When the
  // session did not pass, `task_outcomes` says what the manager sets per task.
  ...(finalCheck ? { final_check: finalCheck } : {}),
  ...(finalCheck && !sessionPassed
    ? {
        task_outcomes: taskOutcomes(
          TASK_IDS,
          BATCHED ? startedTasks : new Set(dev_assignments.flatMap((a) => a.tasks)),
          stopReason || 'the session did not pass',
        ),
      }
    : {}),
  // How design decisions were handled, and every decision the developer reports
  // carry ({ task_id, title, context?, options, recommended, switch_cost, files,
  // implemented, stop, review_item, review_item_missing? }); the manager files
  // them on the Review Board. `review_item` holds the arguments of
  // handoff_review_add; it is null when there is nothing to file or the report
  // lacks a part, which `review_item_missing` then names.
  decision_mode: DECISION_MODE,
  design_decisions: withReviewItems(designDecisions, DECISION_MODE, RESPONSE_LANGUAGE),
  // Present only with `dev_isolation` (not under elite): 'separate' or
  // 'unverified' (worktrees were used) or 'shared' (they were not).
  ...(ISOLATION_CHOICE.verdict ? { isolation: ISOLATION_CHOICE.verdict } : {}),
  // Present only with `dev_isolation`: the tasks whose branch is not merged
  // ({ task_id, branches, reason, files }; not `done` before the merge, also
  // when the manager closes them by hand), the merger's answers per round, and
  // the commit of the integration branch after the last merge.
  ...(ISOLATION
    ? {
        dev_isolation: DEV_ISOLATION_WORKTREE,
        unmerged_tasks: currentUnmerged(),
        merge_report: mergeReport,
        merged_head: mergeState.head,
      }
    : {}),
  test_reports: [],
  integration_report: integrationResult,
  review_report: reviewResult,
  // Stage 0 result ({ specs_generated[], scaffolds_created[], low_confidence_items[],
  // checker_result, error? }); null under express.
  spec_prep_report: specPrepReport,
  // Stage 3.5 result ({ mode, reconciled[], contract_ambiguities[], trace_updates[],
  // verification_impacts[], error? }); null under express or when the session did not pass.
  spec_reconcile_report: specReconcileReport,
  // Step 6 automation result (null under express or when the session did not
  // pass), and the manager-facing warnings it produced (closer failure, tasks
  // it skipped, per-task errors it reported).
  closer_report: closerResult,
  // Task ids the closer reported as failed/incomplete (ops_failed or
  // unexecuted_ops non-empty), whose claimed status/criteria/requirement-link
  // state did not match the disk (or could not be read back), or every task
  // when the closer failed (`closer_report.error`); the manager closes these by
  // hand. A task deliberately left in `review` because it has no requirement
  // link is not listed here; it has a `requirement_link_missing:` warning.
  closer_failed_tasks: closerFailedTasks,
  // `design_decisions:` lines name a section that could not be read, a report
  // that contradicts the decision rules, and an entry that cannot be filed as it
  // was reported.
  warnings: closerWarnings.concat(
    [...designDecisionProblems].map((p) => `design_decisions: ${p}`),
    designDecisionWarnings(designDecisions, DECISION_MODE),
    reviewItemWarnings(designDecisions, DECISION_MODE),
  ),
  // Findings still unresolved when the last main-loop round ran out, one entry
  // per finding (not bucketed by task — see extractUnresolvedFindings). Empty
  // when the session converged normally. The manager files one follow-up task
  // per entry instead of failing the session — see session-loop.md.
  pending_followups: pendingFollowups,
  // elite only (these keys are absent under the other profiles).
  //   elite_report  — the last elite-developer report as it was returned, before
  //                   it was cut into `dev_reports`. null when that launch crashed.
  //   model         — the model the elite-developer ran on.
  //   token_usage   — the usage metadata its launches returned, totalled over the
  //                   rounds; null when they returned none. Passed on for the
  //                   manager to display, never converted into a cost here.
  //   stage_timings — wall-clock ms per stage, as the reports state them
  //                   (`- elapsed_ms:`), summed over tasks and rounds. Always the
  //                   seven stages; null = the agent did not time that stage.
  ...(SINGLE_AGENT_MODE
    ? {
        elite_report: reportText(eliteResult),
        model: ELITE_MODEL,
        token_usage: sumEliteTokenUsage(eliteTokenUsages),
        stage_timings: eliteStageTimings(eliteTimedBlocks),
      }
    : {}),
  // Every entry names the profile it was logged under, so a log read on its own
  // (a report, an excerpt) still says which pipeline produced it.
  session_log: sessionLog.map((entry) => ({ ...entry, profile: PROFILE })),
  stage_telemetry: stageTelemetry,
  gate_ledger: gateLedger.entries(),
  gate_stats: gateLedger.stats(),
  observer_log_path: typeof process !== 'undefined' && process.env
    ? process.env.HANDOFF_OBSERVER_LOG || null
    : null,
  timing: {
    elapsed_ms: workflowT0 !== null ? Math.round(_now() - workflowT0) : null,
  },
};
