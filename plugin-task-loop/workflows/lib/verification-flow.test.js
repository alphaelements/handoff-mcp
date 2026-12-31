// Drives the real session-execute.js with fake agents through the verification
// flows of SPEC-VFY-012 to 016. The test names carry the acceptance criteria.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

import { eliteReportFor } from './elite-report-fixture.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const SOURCE = readFileSync(join(HERE, '..', 'session-execute.js'), 'utf8').replace(/^export const meta/m, 'const meta');
const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
const Workflow = new AsyncFunction('args', 'agent', 'phase', 'parallel', 'log', 'pipeline', 'budget', 'workflow', SOURCE);

const COMMANDS = { format: true, typecheck: true, lint: true, test_scoped: true, test: true };

const verification = (over = {}) => ({
  cli: true,
  mode: { value: 'batched', source: 'config' },
  red: { value: 'bugfix_only', source: 'default' },
  commands: COMMANDS,
  definitions: { test: 'def-test' },
  tasks: {},
  warnings: [],
  ...over,
});

/** One developer per task id (or list of ids). */
function args(developers = ['t1', 't2'], over = {}) {
  const groups = developers.map((d) => [d].flat());
  return {
    session_id: 's1',
    context: { branch: 'feat/x' },
    tasks: groups.flat().map((id) => ({ id, title: `task ${id}`, done_criteria: [`criterion of ${id}`] })),
    dev_assignments: groups.map((tasks, i) => ({ dev_label: 'ABCDEF'[i], tasks })),
    verification: verification(),
    ...over,
  };
}

const run = (command, over = {}) => ({ command, record_id: `rec-${command}`, targets: [], status: 'passed', test_count: 3, ...over });

/** What a verifier returns when everything passes. */
const green = (over = {}) => ({
  report: 'all passed',
  checks: [run('format'), run('typecheck'), run('test_scoped', { targets: ['x'] }), run('lint'), run('test')],
  fixes: [],
  fix_count: 0,
  test_changes: [],
  behaviour_changes: [],
  remaining: [],
  mutations_run: 0,
  ...over,
});

/** A file as `verify changes` lists it, and the answer of who ran it. */
const file = (path, over = {}) => ({
  path, kind: 'modified', hash: `h-${path}`, at_start: false, during_runs_only: false, run_commands: [], ...over,
});
const changed = (list) => ({
  changes: { changed: list, changed_count: list.length, top: '/repo', project_prefix: '', runs: { test: 1 }, runs_complete: true, definitions: { test: 'def-test' } },
  test_files: [],
});

const testStatus = (over = {}, entry = {}) => ({
  ok: true,
  commands: [{ command: 'test', state: 'fresh', status: 'passed', record: { id: 'final-1', command: 'test', status: 'passed', definition: 'def-test' }, ...entry }],
  ...over,
});
const STALE = () => testStatus({ ok: false }, { state: 'stale' });

const FINAL_OK = () => ({ status: testStatus(), test_count: 5, ...changed([]) });

const DEV_REPORT = '## dev result: t1 x\n\n### Affected tests\n- suite::new_one\n\n### Design decisions\n- None';

/** The tasks a RED check prompt asks about. */
const redTasksOf = (prompt) => /tests only, for: ([^.]+)\./.exec(prompt)[1].split(', ');

const confirmed = (tasks) => ({
  report: 'red',
  checks: [run('test_scoped', { record_id: 'red-1', status: 'failed' })],
  red: tasks.map((task_id) => ({ task_id, outcome: 'assertion_failed', record_id: 'red-1' })),
});

/**
 * Run the workflow. `reply(label, launch, prompt)` overrides what an agent
 * returns; `undefined` keeps the default, `null` simulates a crash.
 */
async function execute(argsObj, reply = () => undefined) {
  const calls = [];
  const launched = [];
  const agent = async (prompt, opts) => {
    const { label } = opts;
    calls.push(label);
    const launch = calls.filter((c) => c === label).length;
    launched.push({ label, launch, prompt, opts });
    const given = reply(label, launch, prompt);
    if (given !== undefined) return given;
    if (label.startsWith('dev:')) return DEV_REPORT;
    if (label.startsWith('red-check')) return confirmed(redTasksOf(prompt));
    if (label === 'change-check') return changed([]);
    if (label.startsWith('tester')) {
      return opts.schema.properties.checks ? green() : { verdict: 'PASS', findings: [], report: 'tester report' };
    }
    if (label === 'reviewer') return { verdict: 'APPROVE', findings: [], report: 'review report' };
    if (label === 'final-check') return FINAL_OK();
    if (label === 'elite-developer') return eliteReportFor(argsObj.tasks.map((t) => t.id));
    if (label === 'spec-writer') {
      return { specs_generated: [], scaffolds_created: [], low_confidence_items: [], checker_result: { verdict: 'PASS', issues: [] } };
    }
    if (label === 'spec-reconciler') return { reconciled: [], contract_ambiguities: [], trace_updates: [], verification_impacts: [] };
    if (label === 'closer') {
      return { tasks_processed: argsObj.tasks.map((t) => ({ task_id: t.id, status_set: 'done', criteria_checked: [0], trace_updated: false })) };
    }
    if (label === 'closer-verifier') {
      return { tasks: argsObj.tasks.map((t) => ({ task_id: t.id, status: 'done', checked_indices: [0] })) };
    }
    if (label === 'merger') {
      const branches = [...prompt.matchAll(/handoff_worktree_merge\(branch="([^"]+)"/g)].map((m) => m[1]);
      return { results: branches.map((branch) => ({ branch, status: 'merged', after: 'b'.repeat(40) })) };
    }
    return null;
  };
  const parallel = async (thunks) => Promise.all(thunks.map((t) => t().catch(() => null)));
  const effective = argsObj.profile === 'elite' ? { ...argsObj, elite_confirmed: true } : argsObj;
  const result = await Workflow(effective, agent, () => {}, parallel, () => {}, null, null, null);
  const prompts = (label) => launched.filter((l) => l.label === label).map((l) => l.prompt);
  return { result, calls, launched, prompts };
}

/** The developer, check, test and close launches, without the spec stages. */
const flow = (calls) => calls.filter((c) => !/^(spec-|closer)/.test(c));

// ------------------------------------------------------------
// SPEC-VFY-012
// ------------------------------------------------------------

test('SPEC-VFY-012 AC1: each condition of the table runs per_developer and says why', async () => {
  const rows = [
    [args(['t1', 't2'], { profile: 'express' }), /express/, false],
    [args(['t1', 't2'], { profile: 'elite' }), /elite/, false],
    [args(['t1', 't2'], { verification: verification({ cli: undefined }) }), /CLI/, false],
    [args(['t1', 't2'], { dev_isolation: 'worktree', base_sha: 'a'.repeat(40), session_plan: 'p' }), /worktree/, true],
    [args(['t1']), /one developer/, false],
  ];
  for (const [given, reason, finalCheck] of rows) {
    const { result, calls } = await execute(given, (label) =>
      label.startsWith('dev:') ? `${DEV_REPORT}\n\n### Worktree\n- branch: wt-${label.slice(4)}\n- commit: ${'c'.repeat(40)}` : undefined,
    );
    assert.equal(result.verification.mode, 'per_developer', String(reason));
    assert.equal(result.verification.requested, 'batched');
    assert.match(result.verification.reason, reason);
    assert.equal(calls.includes('final-check'), finalCheck, String(reason));
    assert.equal('final_check' in result, finalCheck, String(reason));
    assert.ok(!('state' in result.verification));
    assert.equal(result.passed, true, String(reason));
  }
});

test('SPEC-VFY-012 AC2: standard and full with two developers and no worktrees run batched', async () => {
  for (const profile of ['standard', 'full']) {
    const { result, calls } = await execute(args(['t1', 't2'], { profile }));
    assert.equal(result.verification.mode, 'batched');
    assert.deepEqual(
      flow(calls),
      ['dev:A', 'dev:B', 'tester', 'change-check', ...(profile === 'full' ? ['reviewer'] : []), 'final-check'],
    );
    assert.equal(result.passed, true);
    assert.equal(result.verification.state, 'verified');
    assert.ok(calls.indexOf('closer') > calls.indexOf('final-check'));
    assert.deepEqual(result.final_check, { ok: true, record_id: 'final-1', rerun: false, reason: null });
    assert.ok(!('task_outcomes' in result));
    assert.ok(result.checks.some((c) => c.command === 'test' && c.record_id === 'rec-test'));
  }
});

const WHOLE_TEST = /handoff-mcp verify status test|whole tree \(format, lint|for the whole tree|full_suite/;

test('SPEC-VFY-012 AC3: with every profile and mode one role is responsible for the whole test', async () => {
  for (const profile of ['express', 'standard', 'full', 'elite']) {
    for (const mode of ['per_developer', 'batched']) {
      const given = args(['t1', 't2'], { profile, verification: verification({ mode: { value: mode, source: 'argument' } }) });
      const { launched, result } = await execute(given);
      const name = `${profile}/${mode}`;
      // express: the developer definition gives the whole suite to the lone developer.
      if (profile === 'express') {
        assert.ok(launched.every((l) => l.label.startsWith('dev:')), name);
        continue;
      }
      const owners = new Set(
        launched.filter((l) => !['final-check', 'reviewer'].includes(l.label) && WHOLE_TEST.test(l.prompt)).map((l) => l.label),
      );
      const expected = profile === 'elite' ? 'elite-developer' : 'tester';
      if (profile !== 'elite') assert.deepEqual([...owners], [expected], name);
      else assert.ok(launched.some((l) => l.label === expected), name);
      assert.equal(result.passed, true, name);
    }
  }
});

test('SPEC-VFY-012 AC4: without the argument nothing of the verification shows', async () => {
  const { result, launched } = await execute(args(['t1', 't2'], { verification: undefined }));
  for (const key of ['verification', 'final_check', 'task_outcomes', 'checks']) assert.ok(!(key in result), key);
  for (const { label, prompt } of launched) assert.doesNotMatch(prompt, /## Verification\n|verify run/, label);
});

test('SPEC-VFY-012: with per_developer the argument adds the section and the result key only', async () => {
  const perDeveloper = verification({ mode: { value: 'per_developer', source: 'default' }, red: { value: 'always', source: 'default' } });
  const without = await execute(args(['t1', 't2'], { verification: undefined }));
  const given = await execute(args(['t1', 't2'], { verification: perDeveloper }));
  assert.deepEqual(given.calls, without.calls);
  const stripped = (prompt) => prompt.replace(/\n## Verification\nMode: per_developer[^]*?(?=\n## |\n\n|$)/, '');
  for (const [i, { label, prompt, opts }] of given.launched.entries()) {
    if (label.startsWith('dev:') || label === 'tester') assert.match(prompt, /## Verification\nMode: per_developer/, label);
    assert.equal(stripped(prompt).replace(/\n+/g, '\n'), without.launched[i].prompt.replace(/\n+/g, '\n'), label);
    assert.deepEqual(opts, without.launched[i].opts, label);
  }
  const { verification: report, ...rest } = given.result;
  assert.equal(report.mode, 'per_developer');
  assert.equal(report.reason, null);
  assert.deepEqual(Object.keys(rest).sort(), Object.keys(without.result).sort());
});

test('SPEC-VFY-012 AC5: batched without commands.test fails before any launch, as do bad values', async () => {
  for (const bad of [
    verification({ commands: { ...COMMANDS, test: false } }),
    verification({ mode: { value: 'sometimes', source: 'argument' } }),
    'batched',
  ]) {
    let launches = 0;
    await assert.rejects(execute(args(['t1', 't2'], { verification: bad }), () => void (launches += 1)), /verification/);
    assert.equal(launches, 0);
  }
});

// ------------------------------------------------------------
// SPEC-VFY-013
// ------------------------------------------------------------

const only = (label, given) => (name) => (name === label ? given : undefined);
const failedReport = (over = {}) => green({ remaining: [{ task_id: 't2', stage: 'full', problem: 'still broken', tried: 'twice' }], ...over });

test('SPEC-VFY-013 AC1: four developers start together and one tester follows all of them', async () => {
  let active = 0;
  let most = 0;
  const { result, calls } = await execute(args(['t1', 't2', 't3', 't4']), (label) => {
    if (!label.startsWith('dev:')) return undefined;
    most = Math.max(most, (active += 1));
    return new Promise((resolve) => setImmediate(() => resolve(((active -= 1), DEV_REPORT))));
  });
  assert.equal(most, 4);
  assert.deepEqual(flow(calls), ['dev:A', 'dev:B', 'dev:C', 'dev:D', 'tester', 'change-check', 'final-check']);
  assert.equal(result.passed, true);
});

test('SPEC-VFY-013 AC2: fixes of the tester start nobody again and are in the result', async () => {
  const fixes = [{ files: ['src/a.x'], reason: 'type error', task_ids: ['t1'] }, { files: ['src/b.x'], reason: 'wrong sum', task_ids: ['t2'] }];
  const { result, calls } = await execute(args(), (label) => {
    if (label === 'tester') return green({ fixes, fix_count: 2, skipped_mutations: ['parser'] });
    if (label === 'change-check') return changed([file('src/a.x'), file('src/b.x')]);
    return label === 'final-check' ? { ...FINAL_OK(), ...changed([file('src/a.x'), file('src/b.x')]) } : undefined;
  });
  assert.deepEqual(flow(calls), ['dev:A', 'dev:B', 'tester', 'change-check', 'final-check']);
  assert.equal(result.passed, true);
  assert.equal(result.verification.state, 'verified');
  assert.equal(result.verification.fix_count, 2);
  assert.deepEqual(result.verification.fixes, fixes);
  assert.deepEqual(result.verification.undeclared_changes, []);
  assert.deepEqual(result.skipped_mutations, ['parser']);
});

test('SPEC-VFY-013 AC3, AC9: a report that ends the session launches nobody after it', async () => {
  const failingTest = [run('format'), run('typecheck'), run('lint'), run('test', { status: 'failed' })];
  for (const [report, reason] of [
    [failedReport(), /still broken/],
    [green({ checks: failingTest }), /whole test failed/],
    [green({ checks: failingTest, preexisting_failures: [{ test: 'old', evidence: 'fails at HEAD' }] }), /before this session/],
  ]) {
    const { result, calls } = await execute(args(['t1', 't2'], { profile: 'full' }), only('tester', report));
    assert.deepEqual(flow(calls), ['dev:A', 'dev:B', 'tester']);
    assert.ok(!calls.includes('closer'));
    assert.equal(result.passed, false);
    assert.equal(result.verification.state, 'failed');
    assert.match(result.verification.reason, reason);
    assert.match(result.final_check.reason, reason);
    assert.deepEqual(result.task_outcomes.map((o) => o.status), ['review', 'review']);
  }
});

test('SPEC-VFY-015 AC5: failures older than the session are listed', async () => {
  const old = [{ test: 'old', evidence: 'fails at HEAD' }];
  const checks = [run('format'), run('typecheck'), run('lint'), run('test', { status: 'failed' })];
  const { result } = await execute(args(), only('tester', green({ checks, preexisting_failures: old })));
  assert.deepEqual(result.preexisting_failures, old);
});

test('SPEC-VFY-013 AC5: a tester without a report is launched once more, then the session ends', async () => {
  const once = await execute(args(), (label, launch) => (label === 'tester' && launch === 1 ? null : undefined));
  assert.deepEqual(flow(once.calls), ['dev:A', 'dev:B', 'tester', 'tester:retry', 'change-check', 'final-check']);
  assert.equal(once.result.passed, true);
  assert.match(once.prompts('tester:retry')[0], /ended without a report[^]*handoff-mcp verify status/);
  assert.match(once.prompts('tester:retry')[0], /`existing: true`/);
  assert.ok(once.result.warnings.some((w) => /was not compared/.test(w)));
  const never = await execute(args(), (label) => (label.startsWith('tester') ? null : undefined));
  assert.deepEqual(flow(never.calls), ['dev:A', 'dev:B', 'tester', 'tester:retry']);
  assert.equal(never.result.passed, false);
  assert.equal(never.result.verification.state, 'failed');
});

test('SPEC-VFY-013 AC6: only the silent developer is launched once more; without a report nothing is verified', async () => {
  const once = await execute(args(['t1', 't2', 't3']), (label) => (label === 'dev:B' ? null : undefined));
  assert.deepEqual(flow(once.calls), ['dev:A', 'dev:B', 'dev:C', 'dev:B:retry', 'tester', 'change-check', 'final-check']);
  assert.match(once.prompts('dev:B:retry')[0], /earlier launch in your role ended without a report/);
  const never = await execute(args(), (label) => (label.startsWith('dev:B') ? null : undefined));
  assert.deepEqual(flow(never.calls), ['dev:A', 'dev:B', 'dev:B:retry']);
  assert.equal(never.result.passed, false);
  assert.match(never.result.final_check.reason, /developer returned no report/);
});

test('SPEC-VFY-013 AC7: batch_size of an older plan changes nothing', async () => {
  const given = args(['t1', 't2', 't3'], { verification: verification({ batch_size: { value: 1, source: 'config' } }) });
  const { result, calls } = await execute(given);
  assert.deepEqual(flow(calls), ['dev:A', 'dev:B', 'dev:C', 'tester', 'change-check', 'final-check']);
  assert.ok(!('batch_size' in result.verification) && !('batches' in result));
});

test('the snapshot has the number of the run in every prompt that names it', async () => {
  for (const [run_id, name] of [['s-20270101-1', 's-20270101-1'], [undefined, 'session-s1']]) {
    const { prompts } = await execute(args(['t1', 't2'], { verification: verification({ run_id }) }));
    assert.ok(prompts('tester')[0].includes(`verify snapshot --name ${name}\``));
    for (const label of ['change-check', 'final-check']) assert.ok(prompts(label)[0].includes(`verify changes --since ${name}\``), label);
  }
});

test('SPEC-VFY-013: a shared output place keeps batched and runs the developers one at a time', async () => {
  let active = 0;
  let most = 0;
  const given = args(['t1', 't2'], {
    dev_isolation: 'worktree',
    base_sha: 'a'.repeat(40),
    session_plan: 'p',
    isolation_check: { verdict: 'shared', reasons: [] },
  });
  const { result, calls } = await execute(given, (label) => {
    if (!label.startsWith('dev:')) return undefined;
    most = Math.max(most, (active += 1));
    return new Promise((resolve) => setImmediate(() => resolve(((active -= 1), DEV_REPORT))));
  });
  assert.equal(result.verification.mode, 'batched');
  assert.equal(most, 1);
  assert.deepEqual(flow(calls), ['dev:A', 'dev:B', 'tester', 'change-check', 'final-check']);
});

test('the tester gets the wiring expectation', async () => {
  for (const expected of [true, false]) {
    const { prompts } = await execute(args(['t1', 't2'], { integration_expected: expected }));
    assert.match(prompts('tester')[0], new RegExp(`integration_expected = ${expected}`));
  }
});

// ------------------------------------------------------------
// SPEC-VFY-014
// ------------------------------------------------------------

const BUG = { t1: { bug: true, affected_tests: ['suite::old'] }, t2: { bug: false, affected_tests: [] } };
const bugfix = (over = {}) => args(['t1', 't2'], { verification: verification({ tasks: BUG }), ...over });

test('SPEC-VFY-014 AC1: the failing test of the bug is written and confirmed before anything is implemented', async () => {
  const { result, calls, prompts } = await execute(bugfix(), (label) =>
    label === 'red-check' ? { ...confirmed(['t1']), fix_count: 2 } : undefined,
  );
  assert.deepEqual(flow(calls), ['dev:A', 'red-check', 'dev:A', 'dev:B', 'tester', 'change-check', 'final-check']);
  assert.match(prompts('dev:A')[0], /writes tests only/);
  assert.match(prompts('dev:A')[1], /were confirmed to fail/);
  assert.equal(result.passed, true);
  assert.equal(result.verification.red_fix_count, 2);
  assert.equal(result.verification.fix_count, 0);
});

test('SPEC-VFY-014 AC2, AC5: what is not confirmed is not implemented and launches no developer', async () => {
  const red = (outcome) => ({ report: 'r', checks: [], red: [{ task_id: 't1', outcome, record_id: null }], fixes: [] });
  const given = () => args([['t1', 't2'], 't3'], { verification: verification({ tasks: BUG }) });
  for (const outcome of ['compile_error', 'no_tests', 'passed']) {
    const { result, calls } = await execute(given(), only('red-check', red(outcome)));
    assert.deepEqual(flow(calls), ['dev:A', 'red-check']);
    assert.equal(result.passed, false);
    assert.match(result.final_check.reason, new RegExp(outcome));
    // The task the first launch left for the next one was not started.
    assert.deepEqual(result.task_outcomes.map((o) => [o.task_id, o.status]), [['t1', 'review'], ['t2', 'todo'], ['t3', 'todo']]);
  }
});

test('what the RED check changed is in the result, and an expected value has standard review it', async () => {
  const fixes = [{ files: ['src/prod.x'], reason: 'stub', task_ids: ['t1'] }];
  const test_changes = [{ file: 't.x', change: '4 to 5', reason: 'wrong' }];
  const { result, prompts } = await execute(bugfix(), only('red-check', { ...confirmed(['t1']), fixes, fix_count: 1, test_changes }));
  assert.deepEqual(result.verification.fixes, fixes);
  assert.match(result.verification.review_trigger.join(), /confirmed the failing tests changed files[^]*t\.x/);
  assert.match(prompts('reviewer')[0], /Review only these files[^\n]*: src\/prod\.x, t\.x\./);
  assert.match(prompts('reviewer')[0], /src\/prod\.x: stub[^]*t\.x: 4 to 5/);
});

test('SPEC-VFY-014: the RED check is launched once more without a report, then nothing is implemented', async () => {
  const { result, calls } = await execute(bugfix(), (label) => (label.startsWith('red-check') ? null : undefined));
  assert.deepEqual(flow(calls), ['dev:A', 'red-check', 'red-check:retry']);
  assert.equal(result.passed, false);
});

test('SPEC-VFY-014 AC3: bugfix_only asks no RED run for a new feature and has the tester compare its tests', async () => {
  const { prompts } = await execute(bugfix());
  assert.equal(prompts('dev:B').length, 1);
  assert.doesNotMatch(prompts('dev:B')[0], /writes tests only|confirmed to fail/);
  assert.match(prompts('tester')[0], /asked of t2: compare the tests of t2/);
});

// ------------------------------------------------------------
// SPEC-VFY-015: the comparison of changes
// ------------------------------------------------------------

test('SPEC-VFY-015 AC8: a change nobody reported is listed and has standard review it', async () => {
  const { result, calls, prompts } = await execute(args(), (label) =>
    label === 'change-check' ? changed([file('src/hidden.x')]) : label === 'final-check' ? { ...FINAL_OK(), ...changed([file('src/hidden.x')]) } : undefined,
  );
  assert.deepEqual(flow(calls), ['dev:A', 'dev:B', 'tester', 'change-check', 'reviewer', 'final-check']);
  assert.deepEqual(result.verification.undeclared_changes, ['src/hidden.x']);
  assert.match(result.verification.review_trigger[0], /nobody reported: src\/hidden\.x/);
  assert.match(prompts('reviewer')[0], /Changes nobody reported[^]*- src\/hidden\.x/);
  assert.match(prompts('reviewer')[0], /Review only these files[^\n]*src\/hidden\.x/);
  assert.equal(result.passed, true);
  assert.equal(result.stages_run.review, true);
});

test('SPEC-VFY-015 AC9: a change after the last comparison that nobody reported fails the session', async () => {
  const before = changed([file('src/a.x', { hash: 'one' })]);
  const fixes = [{ files: ['src/a.x'], reason: 'r' }];
  for (const [after, ok] of [
    [[file('src/a.x', { hash: 'one' })], true],
    [[file('src/a.x', { hash: 'two' })], false],
    [[file('src/a.x', { hash: 'one' }), file('src/new.x')], false],
  ]) {
    const { result, calls } = await execute(args(), (label) => {
      if (label === 'tester') return green({ fixes, fix_count: 1 });
      if (label === 'change-check') return before;
      return label === 'final-check' ? { ...FINAL_OK(), ...changed(after) } : undefined;
    });
    assert.equal(result.passed, ok);
    assert.equal(calls.includes('closer'), ok);
    if (!ok) assert.match(result.final_check.reason, /nobody reported it: src/);
  }
});

test('what the reviewer repairs itself and reports is no unreported change', async () => {
  const repaired = (repairs) => execute(args(['t1', 't2'], { profile: 'full' }), (label) => {
    if (label === 'reviewer') return { verdict: 'APPROVE', findings: [], report: 'review report', repairs };
    return label === 'final-check' ? { ...FINAL_OK(), ...changed([file('src/r.x')]) } : undefined;
  });
  assert.equal((await repaired([{ changed_paths: ['./src/r.x'] }])).result.passed, true);
  assert.equal((await repaired([])).result.passed, false);
});

test('SPEC-VFY-015 AC14: an unreadable list has standard review everything; at the end it fails', async () => {
  const short = changed([file('a')]);
  short.changes.changed_count = 9;
  const first = await execute(args(), (label) => (label.startsWith('change-check') ? short : undefined));
  assert.deepEqual(first.calls.filter((c) => c.startsWith('change-check')), ['change-check', 'change-check:retry']);
  assert.ok(first.calls.includes('reviewer'));
  assert.match(first.prompts('reviewer')[0], /could not be read: review the whole working tree/);
  assert.equal(first.result.passed, true);
  for (const answer of [{ ...FINAL_OK(), ...short }, { status: FINAL_OK().status, test_count: 5 }]) {
    const { result } = await execute(args(), only('final-check', answer));
    assert.equal(result.passed, false);
    assert.match(result.final_check.reason, /could not be read/);
  }
});

test('the spec reconciler is told to change nothing that was compared, in batched only', async () => {
  const rule = /Change nothing outside `\.handoff\/`/;
  assert.match((await execute(args())).prompts('spec-reconciler')[0], rule);
  assert.doesNotMatch((await execute(args(['t1', 't2'], { verification: undefined }))).prompts('spec-reconciler')[0], rule);
});

test('a check that was defined anew fails the session, and is named', async () => {
  const given = args(['t1', 't2'], { verification: verification({ definitions: { test: 'def-test', lint: 'a' } }) });
  const answer = changed([]);
  answer.changes.definitions = { test: 'def-test', lint: 'nothing' };
  const { result } = await execute(given, only('final-check', { ...FINAL_OK(), ...answer }));
  assert.equal(result.passed, false);
  assert.match(result.final_check.reason, /definition of lint is not what it was/);
});

test('without a snapshot the session ends', async () => {
  const answer = { changes: { error: "no snapshot 's1': take one" }, test_files: [] };
  const { result, calls } = await execute(args(), only('change-check', answer));
  assert.deepEqual(flow(calls), ['dev:A', 'dev:B', 'tester', 'change-check']);
  assert.equal(result.passed, false);
  assert.match(result.final_check.reason, /no snapshot/);
});

test('SPEC-VFY-015 AC12: more whole tests than fixes explain are in the warnings', async () => {
  const answer = changed([]);
  answer.changes.runs = { test: 4 };
  const { result } = await execute(args(), only('change-check', answer));
  assert.ok(result.warnings.some((w) => /verification: the whole test ran 4 times for 0 reported fixes/.test(w)), JSON.stringify(result.warnings));
});

// ------------------------------------------------------------
// SPEC-VFY-015: records and the final check
// ------------------------------------------------------------

test('SPEC-VFY-015 AC1: work without records stays unverified, is named and is not closed as done', async () => {
  const checks = green().checks.map((c) => (c.command === 'lint' ? { ...c, record_id: null } : c));
  const { result, prompts } = await execute(args(), only('tester', green({ checks })));
  assert.equal(result.passed, true);
  assert.equal(result.verification.state, 'unverified');
  assert.ok(result.warnings.some((w) => /^verification: t1, t2 are unverified: lint/.test(w)), JSON.stringify(result.warnings));
  assert.match(prompts('closer')[0], /Not verified[^\n]*: t1, t2\. Set each to `review`, never `done`/);
});

test('a verified session has no unverified warning and no exception for the closer', async () => {
  const { result, prompts } = await execute(args());
  assert.deepEqual(result.warnings.filter((w) => /^verification/.test(w)), []);
  assert.doesNotMatch(prompts('closer')[0], /Not verified/);
});

test('SPEC-VFY-015 AC2: a stale record with a successful rerun passes with rerun true', async () => {
  const { result } = await execute(args(), only('final-check', { ...FINAL_OK(), status: STALE(), run: { id: 'final-1' }, status_after: testStatus() }));
  assert.equal(result.passed, true);
  assert.equal(result.final_check.rerun, true);
});

test('SPEC-VFY-015 AC3: a failed, stale, missing, unreadable or absent answer fails and closes nothing', async () => {
  for (const answer of [
    null,
    { status: STALE() },
    { status: testStatus({ ok: false }, { status: 'failed' }) },
    { status: testStatus({ ok: false }, { state: 'missing', record: null }) },
    { status: 'passed, trust me' },
  ]) {
    const { result, calls } = await execute(args(), only('final-check', answer && { ...changed([]), ...answer }));
    assert.equal(result.passed, false, JSON.stringify(answer));
    assert.equal(result.final_check.ok, false);
    assert.ok(result.final_check.reason);
    assert.ok(!calls.includes('closer'));
    assert.deepEqual(result.task_outcomes.map((o) => o.status), ['review', 'review']);
  }
});

test('SPEC-VFY-015 AC3: a final check that throws is a failure', async () => {
  const { result, calls } = await execute(args(), (label) => {
    if (label === 'final-check') throw new Error('agent died');
    return undefined;
  });
  assert.equal(result.final_check.ok, false);
  assert.ok(!calls.includes('closer'));
});

test('SPEC-VFY-015 AC10, AC11: a test defined anew fails; without the definition of the start it is named', async () => {
  const other = verification({ definitions: { test: 'another' } });
  const changedDefinition = await execute(args(['t1', 't2'], { verification: other }));
  assert.equal(changedDefinition.result.passed, false);
  assert.match(changedDefinition.result.final_check.reason, /not what they were when the session started/);
  const unknown = await execute(args(['t1', 't2'], { verification: verification({ definitions: undefined }) }));
  assert.equal(unknown.result.passed, true);
  assert.ok(unknown.result.warnings.some((w) => /still what it was at the start is unknown/.test(w)));
});

test('an unknown number of tests passes and is named once in the warnings', async () => {
  const checks = green().checks.map((c) => (c.command === 'test' ? { ...c, test_count: null } : c));
  const { result } = await execute(args(), (label) => {
    if (label === 'tester') return green({ checks });
    return label === 'final-check' ? { ...FINAL_OK(), test_count: null } : undefined;
  });
  assert.equal(result.passed, true);
  assert.equal(result.warnings.filter((w) => /number of tests of the whole test is unknown/.test(w)).length, 1);
});

test('the final check is a fresh launch of the tester role with a short prompt and a JSON schema', async () => {
  const { launched } = await execute(args(['t1', 't2'], { integration_tester_model: 'some-model' }));
  for (const label of ['change-check', 'final-check']) {
    const { opts, prompt } = launched.find((l) => l.label === label);
    assert.equal(opts.agentType, 'handoff-task-loop:session-integration-tester');
    assert.equal(opts.model, 'some-model');
    assert.ok(opts.schema.properties.changes);
    assert.ok(prompt.length < 1800, `${label}: ${prompt.length}`);
  }
});

test('SPEC-VFY-015 AC13: worktrees run per_developer, compare no changes and end with the final check', async () => {
  for (const ok of [true, false]) {
    const given = args(['t1', 't2'], { dev_isolation: 'worktree', base_sha: 'a'.repeat(40), session_plan: 'p' });
    const { result, calls, prompts } = await execute(given, (label) => {
      if (label.startsWith('dev:')) return `${DEV_REPORT}\n\n### Worktree\n- branch: wt-${label.slice(4)}\n- commit: ${'c'.repeat(40)}`;
      return label === 'final-check' ? { status: ok ? testStatus() : STALE(), test_count: 5 } : undefined;
    });
    assert.deepEqual(flow(calls), ['dev:A', 'dev:B', 'merger', 'tester', 'final-check']);
    assert.doesNotMatch(prompts('final-check')[0], /verify changes/);
    assert.equal(result.passed, ok);
    assert.equal(calls.includes('closer'), ok);
  }
});

// ------------------------------------------------------------
// SPEC-VFY-019
// ------------------------------------------------------------

const finding = (task_id, over = {}) => ({ task_id, severity: 'MAJOR', problem: `bad design of ${task_id}`, location: 'a:1', ...over });
const reject = (...findings) => ({ verdict: 'REQUEST_CHANGES', findings, report: 'the review says no' });
const fixed = (over = {}) => green({
  fixes: [{ files: ['src/fixed.x'], reason: 'as reviewed' }],
  fix_count: 1,
  responses: [{ finding: 'bad design of t1', action: 'fixed', evidence: 'test y' }, { finding: 'bad design of t2', action: 'rejected', evidence: 'the spec says so' }],
  ...over,
});
/** Reviews of the given verdicts in turn, then approval; the changes hold what the fixer reports. */
const reviewed = (verdicts, fixer = fixed()) => (label, launch) => {
  if (label === 'reviewer') return verdicts[launch - 1];
  if (label === 'review-fixer') return fixer;
  return label === 'final-check' ? { ...FINAL_OK(), ...changed([file('src/fixed.x')]) } : undefined;
};
const full = (over = {}) => args(['t1', 't2'], { profile: 'full', ...over });

test('SPEC-VFY-019 AC1, AC3: one fixer gets all findings, and the next review its answers', async () => {
  const { result, calls, prompts } = await execute(full(), reviewed([reject(finding('t1'), finding('t2'))]));
  assert.deepEqual(flow(calls), ['dev:A', 'dev:B', 'tester', 'change-check', 'reviewer', 'review-fixer', 'reviewer', 'final-check']);
  assert.match(prompts('review-fixer')[0], /bad design of t1[^]*bad design of t2/);
  assert.match(prompts('review-fixer')[0], /the review says no/);
  const second = prompts('reviewer')[1];
  assert.match(second, /Look only at whether each finding is fixed/);
  assert.match(second, /Findings of the previous review:\n- t1 \[MAJOR\] a:1 — bad design of t1/);
  assert.match(second, /\[rejected\] bad design of t2 — the spec says so/);
  assert.match(second, /- src\/fixed\.x: as reviewed/);
  assert.equal(result.passed, true);
  assert.deepEqual(result.verification.fixes, [{ files: ['src/fixed.x'], reason: 'as reviewed', task_ids: [] }]);
});

test('SPEC-VFY-019 AC2: the fixer runs on Opus unless review_fixer_model names another', async () => {
  for (const [given, expected] of [[undefined, 'opus'], ['some-model', 'some-model']]) {
    const { launched } = await execute(full({ review_fixer_model: given }), reviewed([reject(finding('t1'))]));
    const { opts } = launched.find((l) => l.label === 'review-fixer');
    assert.equal(opts.model, expected);
    assert.equal(opts.agentType, 'handoff-task-loop:session-review-fixer');
  }
});

test('SPEC-VFY-019 AC4: a review without a passing record ends the session at once', async () => {
  const none = { verdict: 'REQUEST_CHANGES', findings: [], report: '', no_passing_record: true };
  const { result, calls, launched } = await execute(full(), reviewed([none]));
  assert.deepEqual(flow(calls), ['dev:A', 'dev:B', 'tester', 'change-check', 'reviewer']);
  assert.equal(result.passed, false);
  assert.match(result.final_check.reason, /no passing record/);
  assert.ok(launched.find((l) => l.label === 'reviewer').opts.schema.properties.no_passing_record);
});

test('SPEC-VFY-019 AC5, AC6: at the limit a BLOCKER fails and a MAJOR becomes a follow-up', async () => {
  for (const [severity, passed] of [['BLOCKER', false], ['MAJOR', true]]) {
    const always = Array.from({ length: 5 }, () => reject(finding('t1', { severity })));
    const { result, calls, prompts } = await execute(full({ max_rounds: 2 }), reviewed(always));
    assert.equal(calls.filter((c) => c === 'review-fixer').length, 2);
    assert.equal(calls.filter((c) => c === 'reviewer').length, 3);
    assert.match(prompts('reviewer')[2], /This is the \*\*final round\*\*/);
    assert.equal(result.passed, passed, severity);
    assert.equal(result.pending_followups.length, passed ? 1 : 0);
    if (!passed) assert.match(result.final_check.reason, /BLOCKER/);
  }
});

test('SPEC-VFY-019 AC7: each condition alone has standard review, and says why', async () => {
  const rows = [
    [{}, { ...changed([file('t.x', { at_start: true })]), test_files: ['t.x'] }, /there before changed: t\.x/, ['t.x']],
    [{}, changed([file('src/h.x')]), /nobody reported/, []],
    [{ test_changes: [{ file: 't.x', change: '1 to 2', reason: 'wrong' }] }, changed([]), /tests changed by the verifier: t\.x/, []],
    [{ behaviour_changes: [{ what: 'exit code', reason: 'r' }] }, changed([]), /public behaviour[^:]*: exit code/, []],
  ];
  for (const [report, changes, why, files] of rows) {
    const { result, calls } = await execute(args(), (label) => {
      if (label === 'tester') return green({ ...report, fixes: files.map((f) => ({ files: [f], reason: 'r' })) });
      if (label === 'change-check') return changes;
      return label === 'final-check' ? { ...FINAL_OK(), ...changes } : undefined;
    });
    assert.ok(calls.includes('reviewer'), String(why));
    assert.equal(result.verification.review_trigger.length, 1, String(why));
    assert.match(result.verification.review_trigger[0], why);
    assert.equal(result.passed, true);
  }
});

test('SPEC-VFY-019 AC8: standard does not review what only the formatter changed', async () => {
  const formatted = changed([file('t.x', { at_start: true, during_runs_only: true, run_commands: ['format'] })]);
  const { calls } = await execute(args(), (label) =>
    label === 'change-check' ? { ...formatted, test_files: ['t.x'] } : label === 'final-check' ? { ...FINAL_OK(), ...formatted } : undefined,
  );
  assert.ok(!calls.includes('reviewer'));
});

test('SPEC-VFY-019 AC9, AC11: a silent fixer is launched once more and what it left is reviewed', async () => {
  const left = changed([file('src/fixed.x'), file('src/left.x')]);
  const base = reviewed([reject(finding('t1'))]);
  const once = await execute(full(), (label, launch) => {
    if (label === 'review-fixer') return null;
    if (label === 'review-fixer:retry') return fixed();
    if (label === 'change-check' && launch === 2) return left;
    return label === 'final-check' ? { ...FINAL_OK(), ...left } : base(label, launch);
  });
  assert.deepEqual(flow(once.calls).slice(4), ['reviewer', 'review-fixer', 'review-fixer:retry', 'change-check', 'reviewer', 'final-check']);
  assert.match(once.prompts('reviewer')[1], /Changes nobody reported[^]*- src\/left\.x/);
  assert.equal(once.result.passed, true);
  const never = await execute(full(), (label, launch) => (label.startsWith('review-fixer') ? null : base(label, launch)));
  assert.deepEqual(flow(never.calls).slice(4), ['reviewer', 'review-fixer', 'review-fixer:retry']);
  assert.equal(never.result.passed, false);
  assert.match(never.result.final_check.reason, /review-fixer returned no report/);
});

test('the review after a silent fixer looks at everything when its changes cannot be read', async () => {
  const base = reviewed([reject(finding('t1'))]);
  const { result, prompts } = await execute(full(), (label, launch) => {
    if (label === 'review-fixer') return null;
    if (label === 'review-fixer:retry') return fixed();
    if (label === 'change-check' && launch === 2) return null;
    return label === 'change-check:retry' ? null : base(label, launch);
  });
  assert.match(prompts('reviewer')[1], /look at the whole working tree/);
  assert.ok(result.warnings.some((w) => /could not be read/.test(w)));
});

test('the fixer hears of the files the reviewer edited and always ends with a passing record', async () => {
  const { prompts } = await execute(full(), reviewed([{ ...reject(finding('t1')), repairs: [{ changed_paths: ['src/r.x'] }] }]));
  assert.match(prompts('review-fixer')[0], /reviewer edited these files, and no check has run since[^\n]*src\/r\.x/);
  assert.match(prompts('review-fixer')[0], /also when you fixed nothing, end with `handoff-mcp verify status test`/);
});

test('SPEC-VFY-019 AC10: per_developer sends the findings to the developers as before', async () => {
  const perDeveloper = verification({ mode: { value: 'per_developer', source: 'default' } });
  const { calls, launched } = await execute(full({ verification: perDeveloper }), reviewed([reject(finding('t2'))]));
  assert.deepEqual(flow(calls), ['dev:A', 'dev:B', 'tester', 'reviewer', 'dev:B', 'tester', 'reviewer']);
  assert.ok(!('no_passing_record' in launched.find((l) => l.label === 'reviewer').opts.schema.properties));
});

test('mutation checks are limited for the session, and more than were left are named', async () => {
  const { result, prompts } = await execute(full(), (label, launch) => {
    if (label === 'tester') return green({ mutations_run: 4 });
    return reviewed([reject(finding('t1'))], fixed({ mutations_run: 3 }))(label, launch);
  });
  assert.match(prompts('tester')[0], /at most 5 of them/);
  assert.match(prompts('review-fixer')[0], /at most 1 of them/);
  assert.ok(result.warnings.some((w) => /3 mutation checks were run where 1 were left/.test(w)));
});

test('the batched reviewer checks the record first and is told what was verified', async () => {
  const { prompts } = await execute(full());
  const prompt = prompts('reviewer')[0];
  assert.match(prompt, /First run `handoff-mcp verify status test`/);
  assert.match(prompt, /`no_passing_record: true`/);
  assert.match(prompt, /The developers ran nothing/);
  assert.doesNotMatch(prompt, /verified every task adversarially/);
  assert.doesNotMatch(prompt, /This profile has no review/);
});

test('a reviewer that returns nothing does not pass the batched session', async () => {
  const { result, calls } = await execute(full(), (label) => (label.startsWith('reviewer') ? null : undefined));
  assert.equal(result.passed, false);
  assert.ok(!calls.includes('closer'));
  assert.match(result.final_check.reason, /reviewer returned no verdict/);
});

// ------------------------------------------------------------
// SPEC-VFY-016 (the prompt side)
// ------------------------------------------------------------

/** Words of a developer prompt that would ask for a command to be run. */
const ASKS_TO_RUN = /\bTDD\b|verify run|do not need re-running|run (the|your) (tests?|build|lint|checks)|confirm that the new test fails/i;

test('SPEC-VFY-016 AC1: no batched developer prompt asks to run anything', async () => {
  const { launched } = await execute(bugfix({ profile: 'full' }), (label) => (label === 'dev:B' ? null : undefined));
  const developers = launched.filter((l) => l.label.startsWith('dev:'));
  assert.equal(developers.length, 4);
  for (const { label, prompt } of developers) {
    assert.match(prompt, /## Verification\nMode: batched\. You run no command/, label);
    assert.doesNotMatch(prompt, ASKS_TO_RUN, label);
  }
});

test('SPEC-VFY-016 AC2: developer and tester get the affected tests or are told they are unknown', async () => {
  const { prompts } = await execute(bugfix());
  assert.match(prompts('dev:A')[1], /t1: suite::old/);
  assert.match(prompts('dev:B')[0], /t2: unknown \(the whole test suite is never left out\)/);
  assert.match(prompts('tester')[0], /t1: suite::old/);
  assert.match(prompts('tester')[0], /t2: unknown/);
});

const BUILD_TOOLS = /\b(cargo|npm|npx|yarn|pnpm|pytest|tox|gradle|maven|mvn|cmake|dotnet|tsc|eslint|clippy|rustfmt|ruff|jest|vitest)\b/i;

test('SPEC-VFY-016: no prompt of a batched session names a build tool of one language', async () => {
  const { launched } = await execute(bugfix({ profile: 'full' }), reviewed([reject(finding('t1'))]));
  for (const { label, prompt } of launched) assert.doesNotMatch(prompt, BUILD_TOOLS, label);
});

test('the sections say what the agent definitions say: stubs, the start commit, evidence left to the tester', async () => {
  const { prompts } = await execute(bugfix());
  assert.match(prompts('dev:A')[0], /no production code beyond the stubs the tests need to build/);
  assert.match(prompts('dev:A')[1], /not run: left to the tester/);
  assert.match(prompts('tester')[0], /start commit is HEAD/);
  assert.match(prompts('tester')[0], /temporary git worktree/);
});
