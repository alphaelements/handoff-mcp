// ============================================================
// verdict-logic — pure functions for session-execute
// ============================================================
// SINGLE SOURCE OF TRUTH.
//
// The Workflow runtime cannot `import` (probed: "import() is not available in
// workflow scripts", and `require` is undefined), and session-execute.js has a
// top-level `return` so Node cannot import *it* either. Neither side can reach
// the other. So the body of this module is mirrored verbatim into
// session-execute.js between the GENERATED markers, and
// `scripts/check-workflow-inline.sh --check` fails the build if the two drift.
//
// Edit THIS file, then run `scripts/check-workflow-inline.sh` to sync.
//
// Everything below the BEGIN marker must be self-contained: no imports, no
// runtime globals (agent/phase/parallel/log/args), no closure over module state.

// --- BEGIN INLINE: verdict-logic ---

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

// --- END INLINE: verdict-logic ---

export {
  escapeRegExp,
  taskHeadingPattern,
  reportMentionsTask,
  reportText,
  normalizeTestVerdict,
  allTestsPassed,
  normalizeReviewVerdict,
  isReviewApproved,
  normalizeIntegrationVerdict,
  isIntegrationPassed,
  extractTestReworkNotes,
  extractReviewReworkNotes,
  extractIntegrationReworkNotes,
  mergeReworkNotes,
  applyReworkNotes,
  extractUnresolvedFindings,
  validateMicroSafe,
  MICRO_SAFE_MAX_FILES,
  FINDING_CLOSURE_STATES,
  classifyFindingClosure,
  canCreateFollowup,
  isEmptyRejection,
  dropEmptyFindings,
  REPORT_TEMPLATE_LABELS,
};
