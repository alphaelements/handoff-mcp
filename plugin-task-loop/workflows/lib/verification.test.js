// Unit tests of the pure verification logic (SPEC-VFY-012 to 016).

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  buildChangeCheckPrompt,
  buildDeveloperVerificationSection,
  buildFinalCheckPrompt,
  buildRedCheckSection,
  buildReviewFixSection,
  buildTesterVerificationSection,
  buildVerifyFixSection,
  changedDefinitions,
  fixCountWarnings,
  fixLimit,
  judgeChanges,
  judgeFinalCheck,
  judgeRedCheck,
  judgeVerifyFix,
  redParts,
  resolveVerification,
  reviewTriggers,
  snapshotName,
  taskOutcomes,
  verificationReport,
} from './verification.js';

const COMMANDS = { format: true, typecheck: true, lint: true, test_scoped: true, test: true };

const plan = (over = {}) => ({
  cli: true,
  mode: { value: 'batched', source: 'config' },
  red: { value: 'always', source: 'default' },
  commands: COMMANDS,
  tasks: {},
  ...over,
});

const context = (over = {}) => ({ profile: 'standard', developers: 2, worktrees: false, ...over });

// ------------------------------------------------------------
// SPEC-VFY-012: the effective mode
// ------------------------------------------------------------

/** The table of SPEC-VFY-012, top to bottom: the first condition that holds wins. */
function expectedOf({ profile, developers, worktrees, cli, requested }) {
  if (requested === 'per_developer') return { mode: 'per_developer', reason: false, finalCheck: false };
  if (profile === 'express' || profile === 'elite') return { mode: 'per_developer', reason: /express|elite/, finalCheck: false };
  if (!cli) return { mode: 'per_developer', reason: /CLI/, finalCheck: false };
  if (worktrees) return { mode: 'per_developer', reason: /worktree/, finalCheck: true };
  if (developers === 1) return { mode: 'per_developer', reason: /one developer/, finalCheck: false };
  return { mode: 'batched', reason: false, finalCheck: true };
}

test('SPEC-VFY-012: profile x developers x isolation x CLI x requested mode follows the table', () => {
  let rows = 0;
  for (const profile of ['express', 'standard', 'full', 'elite']) {
    for (const developers of [1, 2, 4]) {
      for (const worktrees of [false, true]) {
        for (const cli of [false, true]) {
          for (const requested of ['per_developer', 'batched']) {
            const row = { profile, developers, worktrees, cli, requested };
            const resolved = resolveVerification(
              plan({ cli: cli ? true : undefined, mode: { value: requested, source: 'argument' } }),
              { profile, developers, worktrees },
            );
            const expected = expectedOf(row);
            const name = JSON.stringify(row);
            assert.equal(resolved.mode, expected.mode, name);
            assert.equal(resolved.requested, requested, name);
            assert.equal(resolved.finalCheck, expected.finalCheck, name);
            if (expected.reason) assert.match(resolved.reason, expected.reason, name);
            else assert.equal(resolved.reason, null, name);
            rows += 1;
          }
        }
      }
    }
  }
  assert.equal(rows, 96);
});

test('SPEC-VFY-012: no argument means no verification', () => {
  assert.equal(resolveVerification(undefined, context()), null);
  assert.equal(resolveVerification(null, context()), null);
});

test('SPEC-VFY-012: an unknown mode name or a wrong shape is an error that shows the valid values', () => {
  const bad = [
    'batched',
    [],
    {},
    plan({ mode: 'batched' }),
    plan({ mode: { value: 'bulk', source: 'argument' } }),
    plan({ mode: { value: 'batched' } }),
    plan({ mode: { value: 'batched', source: 'guess' } }),
    plan({ red: { value: 'never', source: 'config' } }),
    plan({ red: 'always' }),
    plan({ commands: ['test'] }),
    plan({ commands: { test: 'yes' } }),
    plan({ tasks: [] }),
    plan({ tasks: { t1: { affected_tests: 'a' } } }),
    plan({ tasks: { t1: { affected_tests: [1] } } }),
  ];
  for (const value of bad) {
    assert.throws(() => resolveVerification(value, context()), /session-execute: verification/, JSON.stringify(value));
  }
  assert.throws(() => resolveVerification(plan({ mode: { value: 'x', source: 'config' } }), context()), /per_developer, batched/);
});

test('SPEC-VFY-012 AC5: batched without commands.test is an error: nothing can verify', () => {
  for (const commands of [{ ...COMMANDS, test: false }, undefined]) {
    assert.throws(() => resolveVerification(plan({ commands }), context()), /no way to verify/);
  }
  // Also where the merged tree has to pass the same final check.
  assert.throws(
    () => resolveVerification(plan({ commands: { ...COMMANDS, test: false } }), context({ worktrees: true })),
    /no way to verify/,
  );
  // Not where the developers verify as they did before.
  assert.equal(
    resolveVerification(plan({ commands: { ...COMMANDS, test: false } }), context({ profile: 'express' })).mode,
    'per_developer',
  );
});

test('SPEC-VFY-012: red with source default follows the effective mode; a given one is kept', () => {
  assert.equal(resolveVerification(plan(), context()).red, 'bugfix_only');
  assert.equal(resolveVerification(plan(), context({ profile: 'express' })).red, 'always');
  assert.equal(resolveVerification(plan({ red: undefined }), context()).red, 'bugfix_only');
  assert.equal(resolveVerification(plan({ red: { value: 'always', source: 'config' } }), context()).red, 'always');
  assert.equal(
    resolveVerification(plan({ red: { value: 'bugfix_only', source: 'argument' } }), context({ developers: 1 })).red,
    'bugfix_only',
  );
});

test('where no snapshot can be taken the developers check their own work', () => {
  const resolved = resolveVerification(plan({ snapshots: false }), context());
  assert.equal(resolved.mode, 'per_developer');
  assert.match(resolved.reason, /git does not list the files/);
  assert.equal(resolveVerification(plan({ snapshots: true }), context()).mode, 'batched');
});

test('SPEC-VFY-012: the older CLI passes only the mode', () => {
  const resolved = resolveVerification({ mode: { value: 'batched', source: 'config' } }, context());
  assert.deepEqual(verificationReport(resolved), {
    mode: 'per_developer',
    source: 'config',
    requested: 'batched',
    reason: resolved.reason,
    red: 'always',
    red_source: 'default',
  });
});

test('SPEC-VFY-013 AC7: a batch_size of an older plan is ignored', () => {
  for (const batch_size of [{ value: 3, source: 'default' }, 0, 'x']) {
    assert.deepEqual(resolveVerification(plan({ batch_size }), context()), resolveVerification(plan(), context()));
  }
});

// ------------------------------------------------------------
// SPEC-VFY-013: limits, the snapshot, and judging the agent that verifies
// ------------------------------------------------------------

test('the limit of fixes grows with the tasks, a bundle counting as its tasks', () => {
  assert.equal(fixLimit(3, ['t1', 't2']), 6);
  assert.equal(fixLimit(3, ['t1+t2']), 6);
  assert.equal(fixLimit(2, ['t1+t2', 't3']), 6);
});

test('the snapshot has the number of the run, else the name of the session, as the CLI accepts it', () => {
  const named = (runId, session) => snapshotName({ runId }, session);
  assert.equal(named('s-1-2', 'x'), 's-1-2');
  assert.equal(named(null, 'S 1/検証'), 'session-S-1-');
  for (const name of [named(null, 'a/../b'), named('../..', 'x'), named('.x', 'y'), named(null, 'x'.repeat(200))]) {
    assert.match(name, /^(?!\.)[A-Za-z0-9._-]{1,100}$/);
  }
});

test('SPEC-VFY-013: task outcomes name started tasks review and the others todo', () => {
  assert.deepEqual(taskOutcomes(['t1', 't2'], new Set(['t1']), 'stopped'), [
    { task_id: 't1', status: 'review', reason: 'stopped' },
    { task_id: 't2', status: 'todo', reason: 'stopped' },
  ]);
});

const check = (command, over = {}) => ({ command, record_id: `r-${command}`, targets: [], status: 'passed', test_count: 4, ...over });
const green = (over = {}) => {
  const all = ['format', 'typecheck', 'lint', 'test_scoped', 'test'].map((name) => check(name, over[name]));
  return all.filter((c) => over[c.command] !== null);
};
const judge = (checks, over = {}) => judgeVerifyFix({ report: 'r', checks, remaining: [], ...over }, { commands: COMMANDS });

test('SPEC-VFY-013 AC9: the state follows the table, the first row that holds winning', () => {
  const left = [{ task_id: 't1', stage: 'full', problem: 'still broken', tried: 'twice' }];
  const old = [{ test: 'old_one', evidence: 'fails at the start commit too' }];
  const rows = [
    ['verified', judge(green()), null],
    ['failed', judge(green({ test: { status: 'failed' } }), { preexisting_failures: old }), /before this session/],
    ['failed', judge(green({ test: { status: 'failed' } }), { preexisting_failures: old, remaining: left }), /still broken/],
    ['failed', judge(green(), { remaining: left }), /1 problem\(s\) are left: \[full\] still broken/],
    ['failed', judge(green({ test: { status: 'failed' } })), /the whole test failed/],
    ['failed', judge(green({ test: { status: 'timed_out' } })), /timed_out/],
    ['failed', judge(green({ test: null })), /was not run/],
    ['failed', judge([...green(), check('test', { status: 'failed' })]), /the whole test failed/],
    ['unverified', judge(green({ test: { record_id: null } })), /test was reported as passed without the id/],
    ['unverified', judge(green({ typecheck: { record_id: null } })), /typecheck/],
    ['unverified', judge(green({ format: null })), /no record of a passed format/],
    ['unverified', judge(green({ lint: null })), /no record of a passed lint/],
    ['unverified', judge(green({ lint: { status: 'failed' } })), /no record of a passed lint/],
  ];
  for (const [state, judged, reason] of rows) {
    assert.equal(judged.state, state, judged.reason);
    if (reason) assert.match(judged.reason, reason);
    else assert.equal(judged.reason, null);
  }
});

test('SPEC-VFY-013 AC8: without a target the whole test is enough', () => {
  assert.equal(judge(green({ test_scoped: null })).state, 'verified');
});

test('a later run of the same command and targets replaces the earlier one', () => {
  assert.equal(judge([check('test', { status: 'failed' }), check('lint', { status: 'failed' }), ...green()]).state, 'verified');
});

test('SPEC-VFY-015: a scoped test that ran nothing has to be corrected and run again', () => {
  const none = check('test_scoped', { targets: ['typo'], test_count: 0 });
  assert.match(judge([none, ...green({ test_scoped: null })]).reason, /ran no test for typo/);
  const corrected = judge([none, ...green()]);
  assert.equal(corrected.state, 'verified');
  assert.match(corrected.warnings.join(), /ran no test for: typo/);
  // The run that came last counts, also when its target had run before.
  const scoped = (target, test_count) => check('test_scoped', { targets: [target], test_count });
  const others = green({ test_scoped: null });
  assert.equal(judge([scoped('b', 3), scoped('a', 5), scoped('b', 0), ...others]).state, 'unverified');
});

test('SPEC-VFY-015 AC6: a whole test that ran no test is not a success', () => {
  const judged = judge(green({ test: { test_count: 0 } }));
  assert.equal(judged.state, 'failed');
  assert.match(judged.reason, /no test/);
});

test('SPEC-VFY-015 AC7: unknown numbers of tests are named, and the whole test stands for the scoped ones', () => {
  const judged = judge(green({ test_scoped: { test_count: null }, test: { test_count: null } }));
  assert.equal(judged.state, 'verified');
  assert.equal(judged.warnings.length, 2);
  assert.match(judged.warnings.join(), /test_scoped is unknown/);
  assert.match(judged.warnings.join(), /whole test is unknown/);
});

test('pre-existing failures need evidence', () => {
  const judged = judge(green({ test: { status: 'failed' } }), { preexisting_failures: [{ test: 'old_one' }] });
  assert.deepEqual(judged.preexisting, []);
  assert.match(judged.reason, /the whole test failed/);
});

test('a report that cannot be read is no judgement', () => {
  for (const result of [null, undefined, 'ok', {}, { report: 'all good' }, { checks: [] }]) {
    assert.equal(judgeVerifyFix(result, { commands: COMMANDS }), null, JSON.stringify(result));
  }
});

// ------------------------------------------------------------
// SPEC-VFY-015: what changed against what was reported
// ------------------------------------------------------------

const change = (path, over = {}) => ({
  path, kind: 'modified', hash: `h-${path}`, at_start: true, during_runs_only: false, run_commands: [], ...over,
});
const changesOf = (list, over = {}) => ({
  changes: { changed: list, changed_count: list.length, top: '/repo', project_prefix: '', runs: { test: 1 }, runs_complete: true, ...over },
  test_files: [],
});

test('files nobody reported are found, those a command changed are not', () => {
  const judged = judgeChanges(
    changesOf([change('a'), change('b'), change('c', { during_runs_only: true, run_commands: ['format'] })]),
    { declared: ['a'] },
  );
  assert.equal(judged.problem, null);
  assert.deepEqual(judged.undeclared, ['b']);
  assert.deepEqual([...judged.hashes.keys()], ['a', 'b', 'c']);
});

test('SPEC-VFY-015 AC15: the ways to write a path are one path', () => {
  const nested = (path) =>
    judgeChanges(changesOf([change('packages/app/src/a.x')], { project_prefix: 'packages/app' }), { declared: [path] }).undeclared;
  for (const path of ['packages/app/src/a.x', './packages/app/src/a.x', '/repo/packages/app/src/a.x', 'src/a.x', './src/a.x']) {
    assert.deepEqual(nested(path), [], path);
  }
  assert.equal(nested('app/src/a.x').length, 1);
});

test('SPEC-VFY-015 AC9: only what changed after the comparison before counts, the same file included', () => {
  const previous = new Map([['a', 'h-a'], ['b', 'old']]);
  const answer = changesOf([change('a'), change('b'), change('c')]);
  assert.deepEqual(judgeChanges(answer, { declared: [], previous }).undeclared, ['b', 'c']);
  assert.deepEqual(judgeChanges(answer, { declared: ['b', 'c'], previous }).undeclared, []);
});

test('a command that changes a file edited before is no change by hand, an edit under it is', () => {
  const previous = new Map([['a', 'declared']]);
  const undeclared = (run_origins) =>
    judgeChanges(changesOf([change('a', { hash: 'formatted', run_origins })]), { declared: [], previous }).undeclared;
  assert.deepEqual(undeclared(['declared']), []);
  assert.deepEqual(undeclared(['x', 'declared']), []);
  assert.deepEqual(undeclared(['hidden']), ['a']);
  assert.deepEqual(undeclared(undefined), ['a']);
});

test('a change put back after the comparison before has to be reported too', () => {
  const previous = new Map([['app/a', 'h-app/a']]);
  const undeclared = (declared) => judgeChanges(changesOf([], { project_prefix: 'app' }), { declared, previous }).undeclared;
  assert.deepEqual(undeclared([]), ['app/a']);
  assert.deepEqual(undeclared(['a']), []);
  // Unless a command did it.
  const restored = (run_origins) =>
    judgeChanges(changesOf([], { restored: [{ path: 'app/a', run_origins }] }), { declared: [], previous }).undeclared;
  assert.deepEqual(restored(['h-app/a']), []);
  assert.deepEqual(restored(['hidden']), ['app/a']);
});

test('a path is taken as the list writes it, also with a backslash in it', () => {
  const answer = changesOf([change('src/x\\xff')]);
  assert.deepEqual(judgeChanges(answer, { declared: ['src/x\\xff'] }).undeclared, []);
});

test('a path is read from the top first where both places have it', () => {
  const answer = changesOf([change('src/a'), change('app/src/a')], { project_prefix: 'app' });
  assert.deepEqual(judgeChanges(answer, { declared: ['src/a'] }).undeclared, ['app/src/a']);
});

test('the definitions that changed since the start are named', () => {
  const v = { definitions: { lint: 'l', test: 't' } };
  assert.deepEqual(changedDefinitions(v, { definitions: { lint: 'l', test: 't', format: 'f' }, redefined: [] }), []);
  assert.deepEqual(changedDefinitions(v, { definitions: { test: 'other' }, redefined: [] }), ['lint', 'test']);
  // Weakened, run and put back.
  assert.deepEqual(changedDefinitions(v, { definitions: v.definitions, redefined: ['lint'] }), ['lint']);
  assert.deepEqual(changedDefinitions(v, { definitions: null }), []);
});

test('SPEC-VFY-015 AC14: a list that is not complete or no list cannot be read', () => {
  const list = [change('a')];
  for (const answer of [
    null, 'text', {}, { changes: 'x' }, { changes: {} }, changesOf(list, { changed_count: 2 }),
    changesOf([{ kind: 'added' }]), changesOf([change('a'), change('a')]), { changes: { error: 'git failed' } },
  ]) {
    assert.equal(judgeChanges(answer, { declared: [] }).problem, 'unreadable', JSON.stringify(answer));
  }
  assert.equal(judgeChanges({ changes: { error: "there is no snapshot 'x'" } }, { declared: [] }).problem, 'no_snapshot');
  assert.equal(judgeChanges({ ...changesOf(list), changes: JSON.stringify(changesOf(list).changes) }, { declared: [] }).problem, null);
});

const NOTHING_SAID = { testChanges: [], behaviourChanges: [] };

test('SPEC-VFY-015 AC16 and SPEC-VFY-019 AC8: formatting an old test asks for no review, another change does', () => {
  const triggersOf = (file, test_files = ['t']) =>
    reviewTriggers(NOTHING_SAID, judgeChanges({ ...changesOf([file]), test_files }, { declared: ['t'] }));
  assert.deepEqual(triggersOf(change('t', { during_runs_only: true, run_commands: ['format'] })), []);
  assert.deepEqual(triggersOf(change('t'), []), []);
  assert.deepEqual(triggersOf(change('t', { at_start: false })), []);
  assert.match(triggersOf(change('t'))[0], /tests that were there before changed: t/);
  assert.match(triggersOf(change('t', { during_runs_only: true, run_commands: ['format', 'test'] }))[0], /: t/);
});

test('SPEC-VFY-015 AC12: more whole tests than fixes explain are named', () => {
  const warningsOf = ({ test = 1, complete = true, fixCount = 0, scoped = true, mutationsRun = 0, relaunched = false }) =>
    fixCountWarnings({ fixCount }, judgeChanges(changesOf([], { runs: { test }, runs_complete: complete }), { declared: [] }), {
      commands: { test_scoped: scoped }, mutationsRun, relaunched,
    });
  assert.deepEqual(warningsOf({}), []);
  assert.deepEqual(warningsOf({ test: 3, fixCount: 2 }), []);
  assert.match(warningsOf({ test: 3, fixCount: 1 })[0], /ran 3 times for 1 reported fixes/);
  // The affected tests, five mutations and the whole test after them.
  assert.deepEqual(warningsOf({ test: 7, scoped: false, mutationsRun: 5 }), []);
  assert.equal(warningsOf({ test: 8, scoped: false, mutationsRun: 5 }).length, 1);
  assert.equal(warningsOf({ test: 2, scoped: false }).length, 1);
  assert.match(warningsOf({ test: 9, complete: false })[0], /was not compared/);
  assert.match(warningsOf({ test: 9, relaunched: true })[0], /was not compared/);
});

// ------------------------------------------------------------
// SPEC-VFY-014: RED
// ------------------------------------------------------------

const redResult = (outcome, over = {}) => ({
  report: 'r',
  checks: [check('test_scoped', { record_id: 'red1', status: 'failed', ...over })],
  red: [{ task_id: 't1', outcome, record_id: 'red1', detail: 'd' }],
});

test('SPEC-VFY-014: only a failing assertion with a record confirms', () => {
  assert.deepEqual(judgeRedCheck(redResult('assertion_failed'), ['t1']).unconfirmed, []);
});

test('SPEC-VFY-014 AC2: a compile error, a load error, 0 tests or a pass do not confirm', () => {
  for (const outcome of ['compile_error', 'load_error', 'no_tests', 'passed', 'other']) {
    const judged = judgeRedCheck(redResult(outcome), ['t1']);
    assert.deepEqual(judged.unconfirmed, ['t1'], outcome);
    assert.match(judged.reasons[0], new RegExp(`t1: ${outcome} \\(d\\)`));
  }
  assert.deepEqual(judgeRedCheck(redResult('assertion_failed', { test_count: 0 }), ['t1']).unconfirmed, ['t1']);
  assert.deepEqual(judgeRedCheck(redResult('assertion_failed', { status: 'passed' }), ['t1']).unconfirmed, ['t1']);
  assert.deepEqual(judgeRedCheck({ ...redResult('assertion_failed'), checks: [] }, ['t1']).unconfirmed, ['t1']);
  assert.deepEqual(judgeRedCheck(redResult('assertion_failed'), ['t1', 't2']).unconfirmed, ['t2']);
  assert.equal(judgeRedCheck(null, ['t1']), null);
  // A failed lint is no failing test.
  const lint = { ...redResult('assertion_failed'), checks: [check('lint', { record_id: 'red1', status: 'failed' })] };
  assert.deepEqual(judgeRedCheck(lint, ['t1']).unconfirmed, ['t1']);
});

test('a bundle is confirmed by each of its tasks that needs it', () => {
  const v = resolveVerification(plan({ red: { value: 'bugfix_only', source: 'config' }, tasks: { t1: { bug: true }, t2: { bug: true }, t3: {} } }), context());
  const unconfirmed = (id) => judgeRedCheck(redResult('assertion_failed'), [id], (bundle) => redParts(v, bundle));
  assert.deepEqual(unconfirmed('t1+t2').unconfirmed, ['t1+t2']);
  assert.match(unconfirmed('t1+t2').reasons[0], /not reported for t2/);
  assert.deepEqual(unconfirmed('t1+t3').unconfirmed, []);
  // An honest word on the part that needs none does not count against it.
  const both = redResult('assertion_failed');
  both.red.push({ task_id: 't3', outcome: 'no_tests', record_id: null });
  assert.deepEqual(judgeRedCheck(both, ['t1+t3'], (bundle) => redParts(v, bundle)).unconfirmed, []);
  assert.match(buildRedCheckSection(v, { redTaskIds: ['t1+t3'], limit: 3 }), /tests only, for: t1\+t3 \(only t1\)\./);
  assert.match(buildDeveloperVerificationSection(v, { taskIds: ['t1+t3'], step: 'tests', redTaskIds: ['t1+t3'] }), /t1\+t3 \(only t1\)/);
});

// ------------------------------------------------------------
// SPEC-VFY-015: the final check
// ------------------------------------------------------------

const status = (over = {}, entry = {}) => ({
  ok: true,
  commands: [{ command: 'test', state: 'fresh', status: 'passed', record: { id: 'f1', command: 'test', status: 'passed', definition: 'd1' }, ...entry }],
  ...over,
});
const stale = () => status({ ok: false }, { state: 'stale' });

test('SPEC-VFY-015: a fresh passed record of test passes', () => {
  const { warnings, ...judged } = judgeFinalCheck({ status: status() }, 'd1');
  assert.deepEqual(judged, { ok: true, record_id: 'f1', rerun: false, reason: null });
  assert.match(warnings.join(), /number of tests .* unknown/);
  assert.deepEqual(judgeFinalCheck({ status: status(), test_count: 9 }, 'd1').warnings, []);
  assert.equal(judgeFinalCheck({ status: JSON.stringify(status()) }).ok, true);
});

test('SPEC-VFY-015 AC10, AC11: a definition changed since the start fails, an unknown one is named', () => {
  const changed = judgeFinalCheck({ status: status(), test_count: 9 }, 'd0');
  assert.equal(changed.ok, false);
  assert.match(changed.reason, /not what they were when the session started/);
  const unknown = judgeFinalCheck({ status: status(), test_count: 9 });
  assert.equal(unknown.ok, true);
  assert.match(unknown.warnings.join(), /still what it was at the start is unknown/);
});

test('SPEC-VFY-015 AC2: a stale record with a successful rerun passes and says it ran again', () => {
  const judged = judgeFinalCheck({ status: stale(), run: { id: 'f2', status: 'passed' }, status_after: status() });
  assert.equal(judged.ok, true);
  assert.equal(judged.rerun, true);
  // Fields left empty are fields left out.
  assert.equal(judgeFinalCheck({ status: status(), run: {}, status_after: {} }, 'd1').ok, true);
});

test('SPEC-VFY-015 AC3: failed, stale, missing or unreadable answers do not pass', () => {
  const cases = {
    nothing: null,
    text: 'all tests passed',
    empty: {},
    words: { status: 'ok' },
    stale: { status: stale() },
    staleThatSaysOk: { status: status({ ok: true }, { state: 'stale' }) },
    failed: { status: status({ ok: false }, { status: 'failed' }) },
    missing: { status: status({ ok: false }, { state: 'missing', status: null, record: null }) },
    unknown: { status: status({ ok: false }, { state: 'unknown' }) },
    noId: { status: status({}, { record: { command: 'test', status: 'passed' } }) },
    otherCommand: { status: status({}, { command: 'test_scoped' }) },
    recordOfOtherCommand: { status: status({}, { record: { id: 'x', command: 'lint', status: 'passed' } }) },
    notOk: { status: status({ ok: false }) },
    rerunWithoutStatus: { status: stale(), run: { id: 'f2', status: 'passed' } },
    rerunStillStale: { status: stale(), run: { id: 'f2', status: 'passed' }, status_after: stale() },
    noCommands: { status: { ok: true, commands: [] } },
    noTests: { status: status(), test_count: 0 },
  };
  for (const [name, result] of Object.entries(cases)) {
    const judged = judgeFinalCheck(result, 'd1');
    assert.equal(judged.ok, false, name);
    assert.ok(judged.reason, name);
  }
});

// ------------------------------------------------------------
// The prompt sections
// ------------------------------------------------------------

const resolvedFor = (over = {}, ctx = {}) =>
  resolveVerification(
    plan({
      tasks: {
        t1: { bug: true, affected_tests: ['mod::a', 'mod::b'], affected_tests_total: 7 },
        t2: { bug: false, affected_tests: [] },
      },
      ...over,
    }),
    context(ctx),
  );

test('SPEC-VFY-016 AC2: every section names the affected tests, or says they are unknown', () => {
  const v = resolvedFor();
  const sections = [
    buildDeveloperVerificationSection(v, { taskIds: ['t1', 't2'], step: 'implement' }),
    buildVerifyFixSection(v, { taskIds: ['t1', 't2'], snapshot: 's', limit: 6 }),
    buildReviewFixSection(v, { taskIds: ['t1', 't2'], limit: 6, mutationsLeft: 1 }),
    buildTesterVerificationSection(resolvedFor({}, { developers: 1 }), { taskIds: ['t1', 't2'] }),
  ];
  for (const section of sections) {
    assert.match(section, /^## Verification/);
    assert.match(section, /t1: mod::a, mod::b \(and 5 more\)/);
    assert.match(section, /t2: unknown .*whole test suite/);
  }
});

test('SPEC-VFY-016 AC1: no sentence of the batched developer section asks for a command', () => {
  const v = resolvedFor();
  for (const step of ['tests', 'implement']) {
    const section = buildDeveloperVerificationSection(v, { taskIds: ['t1'], step, redTaskIds: ['t1'], relaunched: true });
    assert.match(section, /run no command/i, step);
    assert.doesNotMatch(section, /handoff-mcp|verify run|TDD/, step);
    assert.match(section, /### Affected tests/, step);
    assert.match(section, /earlier launch in your role/, step);
  }
});

test('SPEC-VFY-013 AC4: the section has the six stages in order, what a fix repeats, the rules and the limits', () => {
  const section = buildVerifyFixSection(resolvedFor(), { taskIds: ['t1', 't2'], snapshot: 'snap-1', limit: 6 });
  const stages = section.split('\n').filter((line) => /^\d\. /.test(line));
  assert.equal(stages.length, 6);
  const order = [/verify run format`; light check: `handoff-mcp verify run typecheck/, /affected tests/, /done_criteria/, /verify run lint` and wiring/, /mutation checks/, /whole test: `handoff-mcp verify status test`.*E2E/];
  order.forEach((pattern, i) => assert.match(stages[i], pattern));
  for (const stage of stages) assert.match(stage, /After a fix, repeat: /);
  assert.match(stages[1], /repeat: the targets that failed, those the fix affects, and those not run yet/);
  assert.match(stages[5], /repeat: always/);
  assert.ok(section.indexOf('verify snapshot --name snap-1') < section.indexOf(stages[0]));
  assert.match(section, /Do not change a done_criteria line, a specification or the definition of a check/);
  assert.match(section, /only when the test itself is wrong, and list it in `test_changes`/);
  assert.match(section, /outside `verify run`, list every file that changed/);
  assert.match(section, /after 3 attempts at the same failure, or 6 fixes in all/);
  assert.match(section, /at most 5 of them/);
  assert.match(section, /never with `git stash` or `git checkout`/);
});

test('the sections name the defined commands and leave the undefined ones out by name', () => {
  const v = resolvedFor({ commands: { format: false, typecheck: false, lint: true, test_scoped: false, test: true } });
  const section = buildVerifyFixSection(v, { taskIds: ['t1'], snapshot: 's', limit: 3 });
  assert.match(section, /verify run lint/);
  assert.doesNotMatch(section, /verify run (format|typecheck|test_scoped)/);
  assert.match(section, /Not defined.*format, typecheck, test_scoped/);
  // `verify run test` refuses targets.
  assert.match(section, /verify run test`, which takes no target/);
  assert.doesNotMatch(section, /the targets being/);
});

test('SPEC-VFY-014 AC3: bugfix_only asks no RED of a new feature and the tester compares its tests', () => {
  const v = resolvedFor();
  assert.doesNotMatch(buildDeveloperVerificationSection(v, { taskIds: ['t2'], step: 'implement' }), /confirm/i);
  assert.match(buildVerifyFixSection(v, { taskIds: ['t2'], snapshot: 's', limit: 3 }), /compare the tests of t2 with .*done_criteria/i);
});

test('SPEC-VFY-014 AC6: the RED check edits tests and stubs only and takes no snapshot', () => {
  const section = buildRedCheckSection(resolvedFor(), { redTaskIds: ['t1'], limit: 3 });
  assert.match(section, /Edit tests and the empty definitions they need to build, and no other production code/);
  assert.match(section, /Take no snapshot/);
  assert.match(section, /after 3 attempts at the same test, or 3 corrections/);
  assert.doesNotMatch(section, /verify snapshot/);
});

test('the review-fixer answers every finding and gets the mutations that are left', () => {
  const section = (mutationsLeft) => buildReviewFixSection(resolvedFor(), { taskIds: ['t1'], limit: 3, mutationsLeft });
  assert.match(section(2), /at most 2 of them/);
  assert.match(section(0), /none are left for this session/);
  assert.match(section(0), /Answer every finding in `responses`/);
  assert.doesNotMatch(section(0), /verify snapshot/);
});

test('the prompts that read changes ask for the JSON and no judgement', () => {
  for (const prompt of [buildChangeCheckPrompt('s1', 'snap'), buildFinalCheckPrompt('s1', 'snap')]) {
    assert.match(prompt, /verify changes --since snap/);
    assert.match(prompt, /leave out no entry/);
  }
  assert.doesNotMatch(buildFinalCheckPrompt('s1'), /verify changes/);
  // The workflow uses the tests only of the first comparison.
  assert.doesNotMatch(buildFinalCheckPrompt('s1', 'snap'), /test_files/);
});

test('a list of tests is named as a test only when a test no longer runs', () => {
  const prompt = buildChangeCheckPrompt('s1', 'snap');
  assert.match(prompt, /`test_files`/);
  assert.match(prompt, /Leave out a file that only lists, loads or registers tests/);
  // From the top of the repository: the project may lie below it.
  assert.match(prompt, /git diff HEAD -- ':\/<path>'/);
  assert.match(prompt, /entry is gone, switched off or\s+missing, name the file/);
  assert.match(prompt, /Name it too when that diff is empty/);
});

test('per_developer: the developer is told which tasks need the failing test first', () => {
  const v = resolvedFor({ red: { value: 'bugfix_only', source: 'config' } }, { developers: 1 });
  const section = buildDeveloperVerificationSection(v, { taskIds: ['t1', 't2'], step: 'implement' });
  assert.match(section, /fails before you implement only for: t1\. Not for: t2/);
  assert.match(section, /handoff-mcp verify run/);
  const always = resolvedFor({}, { developers: 1 });
  assert.doesNotMatch(buildDeveloperVerificationSection(always, { taskIds: ['t1', 't2'], step: 'implement' }), /before you implement/);
});

test('without the CLI no section points to it', () => {
  const v = resolvedFor({ cli: undefined });
  const section = buildDeveloperVerificationSection(v, { taskIds: ['t1'], step: 'implement' });
  assert.doesNotMatch(section, /handoff-mcp/);
});
