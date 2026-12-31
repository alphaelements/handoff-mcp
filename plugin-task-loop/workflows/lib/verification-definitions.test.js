// Contract check for what the agent definitions and the manager's procedures say
// about the two verification modes (SPEC-VFY-012 to SPEC-VFY-016): the developer
// definition must not ask for a run in `batched`, the tester definition covers
// what only it runs, and the loops say how the mode is chosen and its result
// handled. This pins the wording; it does not execute any agent.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

import { MAX_MUTATIONS, REVIEW_FIX_SCHEMA, VERIFY_FIX_SCHEMA } from './verification.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const PLUGIN = join(HERE, '..', '..');
const read = (...parts) => readFileSync(join(PLUGIN, ...parts), 'utf8');
const flat = (text) => text.replace(/\s+/g, ' ');

const DEVELOPER = read('agents', 'session-developer.md');
const TESTER = read('agents', 'session-integration-tester.md');
const REVIEWER = read('agents', 'session-reviewer.md');
const REVIEW_FIXER = read('agents', 'session-review-fixer.md');

const SESSION_LOOP = read('commands', 'session-loop.md');
const BUGFIX_LOOP = read('commands', 'bugfix-loop.md');
const PLAN_SKILL = read('skills', 'session-loop-plan', 'SKILL.md');
const README = read('README.md');

/** The headings of `text` at `level`, with the text under each; fences are kept whole. */
function sections(text, level) {
  const out = new Map();
  let heading = '';
  let fenced = false;
  for (const line of text.split('\n')) {
    if (/^\s*```/.test(line)) fenced = !fenced;
    const match = !fenced && /^(#{1,6}) /.exec(line);
    if (match && match[1].length <= level) heading = line;
    out.set(heading, `${out.get(heading) ?? ''}${line}\n`);
  }
  return out;
}

/** The part of `text` under `heading`, its subsections included. */
function section(text, heading) {
  const level = heading.match(/^#+/)[0].length;
  const found = sections(text, level).get(heading);
  assert.ok(found, `"${heading}" must exist`);
  return flat(found);
}

/** The rows of the first table whose header names `column`, as arrays of cells. */
function table(text, column) {
  const lines = text.split('\n');
  const header = lines.findIndex((line) => line.startsWith('|') && line.includes(column));
  assert.notEqual(header, -1, `a table with a "${column}" column`);
  const rows = [];
  for (const line of lines.slice(header)) {
    if (!line.startsWith('|')) break;
    rows.push(line.split('|').slice(1, -1).map((cell) => cell.trim()));
  }
  return [rows[0], ...rows.slice(2)];
}

const MODE_HEADING = '## Verification mode: who runs the checks';
/** A sentence of this shape has the developer run a check. */
const MANDATES_A_RUN = [
  /\brun(s|ning)?\b[^.]*\b(tests?|suite|lint|type check|build|gates?|checks?|command)\b/i,
  /\bconfirm the failure\b/i,
  /\b(tests?|type checking|linting|build)\b[^.|]*\b(pass(es)?|succeeds)\b/i,
  /\bshowing test output\b/i,
  /\bRED -> GREEN\b/,
];

// ============================================================
// Developer (SPEC-VFY-016 AC1, the definition side)
// ============================================================

test('the developer definition says the prompt section names the mode, per_developer without one', () => {
  const s = section(DEVELOPER, MODE_HEADING);
  assert.match(s, /`## Verification` section of your prompt/);
  assert.match(s, /[Ww]ithout (that|the) section[^.]*`per_developer`/);
});

test('every part of the developer definition that asks for a run follows the Verification section', () => {
  const missing = [];
  for (const [heading, body] of sections(DEVELOPER, 2)) {
    if (heading === MODE_HEADING) continue;
    const text = flat(body);
    if (MANDATES_A_RUN.some((pattern) => pattern.test(text)) && !text.includes('`## Verification`')) {
      missing.push(heading || '(introduction)');
    }
  }
  assert.deepEqual(missing, []);
});

test('the parts the spec names refer to the Verification section', () => {
  for (const heading of [
    '## TDD procedure (mandatory)',
    '## Prohibitions',
    '## Pre-completion self-verification',
    '## Do not commit',
    '## Return format',
  ]) {
    assert.ok(section(DEVELOPER, heading).includes('`## Verification`'), heading);
  }
});

test('the gate table has a column for each mode and the batched one asks for no run', () => {
  const [header, ...rows] = table(DEVELOPER, 'Gate');
  const perDeveloper = header.findIndex((cell) => cell.includes('`per_developer`'));
  const batched = header.findIndex((cell) => cell.includes('`batched`'));
  assert.ok(perDeveloper > 0 && batched > 0, header.join(' | '));
  const byGate = new Map(rows.map((row) => [row[0], row]));
  for (const gate of ['Format (your files)', 'Lint (your files)', 'Type check', 'Build', 'Scoped tests (your scope)']) {
    assert.match(byGate.get(gate)?.[perDeveloper] ?? '', /YES/, `${gate} in per_developer`);
  }
  for (const row of rows) assert.match(row[batched], /NO/, `${row[0]} in batched`);
});

test('in batched the developer runs nothing and reports the affected tests', () => {
  const s = section(DEVELOPER, '### In `batched` mode');
  assert.match(s, /Run no build, test, lint, format or type check/);
  assert.match(s, /`handoff-mcp verify run`/);
  assert.match(s, /### Affected tests/);
  assert.match(s, /left to the tester/);
  // The word the workflow's `## Verification` section uses for a result that no run gave.
  assert.match(s, /[Ww]rite `not run`/);
  assert.match(s, /re-read your diff/i);
  // No other sentence of the subsection starts by asking for a run.
  const runs = s.match(/(?<=(^|[.:] |- |\*\*))Run (?!no )[^.]*/g) ?? [];
  assert.deepEqual(runs, []);
});

test('asked for the failing test first, the developer writes the tests and stubs and stops', () => {
  const s = section(DEVELOPER, '### In `batched` mode');
  assert.match(s, /failing test first[^.]*only the tests[^.]*stubs[^.]*stop/i);
});

test('a batched developer says what reading shows about a criterion, not what a run would', () => {
  const s = section(DEVELOPER, '### In `batched` mode');
  assert.match(s, /`met: true`[^.]*not run: left to the tester/);
  assert.match(s, /`met: false`/);
});

test('a developer in a worktree is sent to verify run only when the CLI has it', () => {
  assert.match(section(DEVELOPER, '## Do not commit'), /and the CLI has `verify run`/);
});

test('per_developer keeps the red -> green rules, and bugfix_only names who needs no RED', () => {
  const s = section(DEVELOPER, '## TDD procedure (mandatory)');
  assert.match(s, /\*\*RED\*\*: Write a failing test\. Confirm the failure/);
  assert.match(s, /\*\*GREEN\*\*/);
  assert.match(s, /RED[^.]*need not (be )?confirm/i);
});

// ============================================================
// Integration tester (SPEC-VFY-013 to SPEC-VFY-015)
// ============================================================

const TESTER_HEADING = '## Verification modes';

test('the tester definition keeps the present rules when the prompt has no Verification section', () => {
  const s = section(TESTER, TESTER_HEADING);
  assert.match(s, /`## Verification` section/);
  assert.match(s, /[Ww]ithout (that|the) section[^.]*`per_developer`/);
});

test('the tester takes the snapshot first and fixes what fails itself', () => {
  const s = section(TESTER, '### Verify and fix');
  assert.match(s, /1\. \*\*The snapshot first\*\*, before any edit[^]*2\. \*\*The stages of your prompt, in its order/);
  assert.match(s, /`handoff-mcp verify snapshot`/);
  assert.match(s, /Fix what fails yourself\*\*, whoever wrote it/);
  assert.match(s, /only when the test is wrong/);
  assert.match(s, /whole test suite confirms the rest once, after the last fix, and is never left out/);
  assert.match(s, /never change those/);
});

test('what an agent that fixes has to declare is what its schema has', () => {
  for (const [text, schema] of [[section(TESTER, '### Verify and fix'), VERIFY_FIX_SCHEMA], [flat(REVIEW_FIXER), REVIEW_FIX_SCHEMA]]) {
    for (const field of ['fixes', 'test_changes', 'remaining']) {
      assert.ok(text.includes(`\`${field}\``), field);
      assert.ok(field in schema.properties, field);
    }
  }
  assert.ok(section(TESTER, '### Verify and fix').includes('`behaviour_changes`'));
  assert.match(flat(REVIEW_FIXER), /every finding in `responses`/);
});

test('the review-fixer settles all findings alone and may reject one with evidence', () => {
  const s = flat(REVIEW_FIXER);
  assert.match(REVIEW_FIXER, /^name: session-review-fixer$/m);
  assert.match(REVIEW_FIXER, /^model: opus$/m);
  assert.match(s, /No developer and no tester is started again/);
  assert.match(s, /`action: "rejected"`, with evidence/);
  assert.match(s, /whole test suite runs once, after the last fix/);
  assert.match(s, /Never use `git stash` or `git checkout`/);
});

test('a launch that reads the changes gives the JSON and no opinion', () => {
  const s = section(TESTER, '### Reading what changed');
  assert.match(s, /`handoff-mcp verify changes`/);
  assert.match(s, /every entry/);
  assert.match(s, /`test_files`/);
  assert.match(s, /edits nothing and gives no opinion/);
});

test('the tester records runs only when its section names verify run, as an older CLI has none', () => {
  const s = section(TESTER, TESTER_HEADING);
  assert.match(s, /When that section names `handoff-mcp verify run`, run each declared command through/);
  assert.match(s, /[Oo]therwise[^.]*older CLI[^.]*as the project documents/);
  assert.match(section(TESTER, '### Failures that were there before'), /`handoff-mcp verify run` when your section names it/);
});

test('every run is reported with its record id and test count, and none passes without one', () => {
  const s = section(TESTER, TESTER_HEADING);
  assert.match(s, /mutation[^.]*temporary worktree[^.]*not (entries of `checks`|`checks`)/);
  assert.match(s, /`\{command, record_id, targets, status, test_count\}`/);
  assert.match(s, /`test_count`[^.]*`null`/);
  assert.match(s, /[Nn]ever report[^.]*`passed` without[^.]*record/);
});

test('the RED check accepts only a test that runs and fails for the expected difference', () => {
  const s = section(TESTER, '### RED check');
  assert.match(s, /runs and fails[^.]*expected/);
  for (const notEnough of [/compile error/i, /(fails to load|load failure)/i, /(no test ran|zero tests)/i, /pass(es)?\b/i]) {
    assert.match(s, notEnough);
  }
  assert.match(s, /correct that test yourself/);
  assert.match(s, /Change no other production code, and take no snapshot/);
});

test('the whole test reuses a fresh record, and mutations are limited for the session', () => {
  const s = section(TESTER, '### Verify and fix');
  assert.match(s, /Before the whole test suite, run `handoff-mcp verify status test`/);
  assert.match(s, new RegExp(`At most ${MAX_MUTATIONS} mutation[^.]*whole session`));
  assert.match(s, /most risky|highest risk/i);
  assert.match(s, /`skipped_mutations`/);
  assert.match(s, /never with `git stash` or `git checkout`/);
});

test('failures that predate the session are confirmed in a temporary worktree of the start commit', () => {
  const s = section(TESTER, '### Failures that were there before');
  assert.match(s, /temporary (git )?worktree/);
  assert.match(s, /start commit/);
  assert.match(s, /`preexisting_failures`[^.]*`\{test, evidence\}`/);
  assert.match(s, /remove (that|only the) worktree/i);
});

test('the final check runs the full test at most once and returns the JSON without a verdict', () => {
  const s = section(TESTER, '### Final check');
  assert.match(s, /`handoff-mcp verify status test`/);
  assert.match(s, /`handoff-mcp verify run test`[^.]*once/);
  assert.match(s, /every JSON as printed[^.]*first `status`[^.]*`run`[^.]*second `status`/);
  assert.match(s, /no verdict|not judge/i);
});

test('why the integration stage exists does not rest on a tester per task', () => {
  const s = section(TESTER, '## Why this stage exists');
  assert.doesNotMatch(TESTER, /task testers?\b[^.]*(did|ran|said|told|verified)/i);
  assert.match(s, /`per_developer`/);
  assert.match(s, /`batched`/);
});

test('the tester changes production code only where it verifies and fixes', () => {
  assert.match(section(TESTER, '## What you do NOT do'), /do not edit production code\*\*, except in "Verify and fix" of `batched`/);
});

test('the reviewer is not to read a developer\'s "not run" as missing verification', () => {
  assert.match(flat(REVIEWER), /`batched`[^.]*`not run`/);
  assert.match(flat(REVIEWER), /list in `repairs` every file you edit/);
});


// ============================================================
// The manager (SPEC-VFY-012 to SPEC-VFY-015)
// ============================================================

const PLAN_HEADING = '### 2h. Verification mode';

test('the manager runs verify plan and passes its answer unchanged', () => {
  const s = section(SESSION_LOOP, PLAN_HEADING);
  assert.match(s, /handoff-mcp verify plan --task <id>/);
  assert.match(s, /`--mode[^`]*`[\s\S]*`--red[^`]*`[^.]*only when the user gave/);
  assert.doesNotMatch(SESSION_LOOP, /batch-size|batch_size/);
  assert.match(s, /unchanged[^.]*`verification`/);
});

test('an older CLI gets only the mode and its source, or nothing', () => {
  const s = section(SESSION_LOOP, PLAN_HEADING);
  assert.match(s, /`\{mode: \{value, source\}\}`/);
  assert.match(s, /`commands\.verification\.mode`/);
  assert.match(s, /with neither[^.]*(no `verification`|pass nothing)/i);
});

test('a refused value stops the planning instead of falling back', () => {
  const s = section(SESSION_LOOP, PLAN_HEADING);
  assert.match(s, /`\{error\}`[^.]*stop/i);
});

test('the session plan names the mode and where it comes from', () => {
  assert.match(SESSION_LOOP, /^- Verification: <mode>, set by <source>/m);
});

test('verify_mode is a run argument in the table, the hint and the example', () => {
  const selector = section(SESSION_LOOP, '## Task selector (argument parsing)');
  assert.match(selector, /\| `verify_mode: per_developer\\\|batched` \|/);
  assert.match(SESSION_LOOP, /^argument-hint: .*verify_mode: per_developer\|batched/m);
  assert.match(section(SESSION_LOOP, '### 5. Launch Workflow'), /\/\/ verification: /);
});

test('the result table names what a verification run returns', () => {
  const s = section(SESSION_LOOP, '### 6. Process results and close tasks');
  for (const field of [
    'verification',
    'task_outcomes',
    'checks',
    'skipped_mutations',
    'final_check',
    'preexisting_failures',
  ]) {
    assert.match(s, new RegExp(`\\| \`${field}\` \\|`), field);
  }
  for (const name of ['verified', 'unverified', 'failed', 'undeclared_changes', 'review_trigger', 'test_changes', 'remaining']) {
    assert.ok(resultRow('verification').includes(name), name);
  }
});

/** The row of the result table of Step 6 for `field`. */
function resultRow(field) {
  const row = SESSION_LOOP.split('\n').find((line) => line.startsWith(`| \`${field}\` |`));
  assert.ok(row, field);
  return row;
}

test('the result table gives the shapes and the null cases the workflow returns', () => {
  assert.match(resultRow('skipped_mutations'), /\| string\[\] \|/);
  // The final check comes after spec reconcile, so its failure leaves that report.
  assert.match(resultRow('spec_reconcile_report'), /final check[^|]*`passed: false`/);
  assert.doesNotMatch(resultRow('spec_reconcile_report'), /or when `passed: false`/);
});

test('the manager shows the warnings of verify plan', () => {
  assert.match(section(SESSION_LOOP, PLAN_HEADING), /[Ss]how[^.]*`warnings`/);
});

test('on passed: false the manager applies the outcomes, shows why and reverts nothing', () => {
  const s = section(SESSION_LOOP, '#### On failure (passed: false)');
  assert.match(s, /`task_outcomes`/);
  assert.match(s, /`todo`/);
  assert.match(s, /`review`/);
  assert.match(s, /`verification\.state`/);
  assert.match(s, /[Rr]evert nothing/);
});

test('the manager leaves unverified tasks in review wherever it closes tasks', () => {
  assert.match(section(SESSION_LOOP, '#### Verification results (when `verification` was passed)'), /`unverified`[^]*`review`, never `done`/);
  assert.match(section(SESSION_LOOP, '#### On success (passed: true, pending_followups empty)'), /no task when the `state` is `unverified`/);
  assert.match(section(SESSION_LOOP, '#### On success with pending_followups (passed: true, non-empty)'), /`done` \(not [^)]*none when the `state` is `unverified`\)/);
  assert.match(resultRow('warnings'), /A `verification:` line/);
});

test('criteria of a batched session are checked off only where the checks passed', () => {
  const s = flat(SESSION_LOOP);
  assert.match(s, /`batched`[^.]*`passed` is `false`[^.]*`verification\.state` is `verified`/);
});

test('a plan run with worktrees passes the verification plan too', () => {
  assert.match(flat(PLAN_SKILL), /`verification`[^.]*step 2h/i);
});

test('bugfix-loop confirms the failure before the fix whatever the settings say', () => {
  const rules = section(BUGFIX_LOOP, '## Rules');
  assert.match(rules, /failure before the fix[^.]*whatever[^.]*`red`[^.]*`mode`/i);
  assert.match(rules, /does not use `batched`/);
});

test('the README names the argument and the mode', () => {
  assert.match(README, /`verify_mode: per_developer\\?\|batched`/);
  assert.match(README, /`batched`/);
  assert.doesNotMatch(flat(README), /batched[^.]*\bfaster\b/i);
});
