import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

import {
  MERGE_SCHEMA,
  applyIsolationCheck,
  buildIsolationSection,
  buildMergePrompt,
  buildMergedWorkSection,
  buildSharedTreeSection,
  buildUnmergedCloserSection,
  createMergeState,
  foldMergeResult,
  unmergedReworkNotes,
  parseWorktreeSection,
  pendingBranches,
  recordBranches,
  resolveIsolation,
  resolveIsolationCheck,
  unmergedTasks,
} from './merge-stage.js';

const SHA = '1'.repeat(40);
const NEXT = '2'.repeat(40);
const report = (branch, commit = SHA) => `## dev result: t1\n\n### Worktree\n- branch: ${branch}\n- commit: ${commit}\n\n### Actual time\n- 0.1`;
const ASSIGNMENTS = [
  { dev_label: 'a', tasks: ['t1'] },
  { dev_label: 'b', tasks: ['t2', 't3'] },
];
const merged = (branch, after = NEXT) => ({ branch, status: 'merged', before: SHA, after });
const refused = (branch, reason, files = []) => ({ branch, status: 'refused', reason, files, message: `${reason} message`, before: SHA, after: SHA });

// ---------------------------------------------------------------- arguments

test('without dev_isolation nothing is isolated, whatever else is given', () => {
  for (const value of [undefined, null, '']) {
    assert.equal(resolveIsolation({ dev_isolation: value, base_sha: 'junk' }, 'feat/x'), null);
  }
});

test('dev_isolation: worktree takes the base commit and the branch of the session as target', () => {
  assert.deepEqual(resolveIsolation({ dev_isolation: 'worktree', base_sha: SHA }, 'feat/x'), {
    baseSha: SHA,
    into: 'feat/x',
    allowDefaultBranch: false,
  });
  const other = resolveIsolation(
    { dev_isolation: 'worktree', base_sha: 'abc1234', integration_branch: 'develop', allow_default_branch: true },
    'feat/x',
  );
  assert.deepEqual(other, { baseSha: 'abc1234', into: 'develop', allowDefaultBranch: true });
});

test('unknown or incomplete isolation arguments are errors', () => {
  const bad = [
    [{ dev_isolation: 'container', base_sha: SHA }, /unknown dev_isolation "container".*worktree/],
    [{ dev_isolation: true, base_sha: SHA }, /unknown dev_isolation true/],
    [{ dev_isolation: 'worktree' }, /base_sha/],
    [{ dev_isolation: 'worktree', base_sha: 'HEAD' }, /base_sha/],
    [{ dev_isolation: 'worktree', base_sha: 'abc; rm -rf /' }, /base_sha/],
    [{ dev_isolation: 'worktree', base_sha: SHA, integration_branch: '-x' }, /integration_branch/],
    [{ dev_isolation: 'worktree', base_sha: SHA, integration_branch: 'a b' }, /integration_branch/],
    [{ dev_isolation: 'worktree', base_sha: SHA, allow_default_branch: 'yes' }, /allow_default_branch/],
  ];
  for (const [args, message] of bad) {
    assert.throws(() => resolveIsolation(args, 'feat/x'), message, JSON.stringify(args));
  }
  assert.throws(() => resolveIsolation({ dev_isolation: 'worktree', base_sha: SHA }, undefined), /integration_branch/);
});

// ---------------------------------------------------------------- isolation_check

test('without isolation_check there is no check', () => {
  assert.equal(resolveIsolationCheck({}), null);
  assert.equal(resolveIsolationCheck({ isolation_check: undefined }), null);
  assert.equal(resolveIsolationCheck({ isolation_check: null }), null);
});

test('a check carries its verdict and one line per reason', () => {
  const reasons = [
    { source: 'environment', detail: 'CARGO_TARGET_DIR is the same for every slot', path: '/tmp/out' },
    { source: 'declared', detail: 'worktree_parallel = false', path: null },
    'a plain line',
    { other: 1 },
  ];
  assert.deepEqual(resolveIsolationCheck({ isolation_check: { verdict: 'shared', reasons } }), {
    verdict: 'shared',
    reasons: [
      'environment: CARGO_TARGET_DIR is the same for every slot (/tmp/out)',
      'declared: worktree_parallel = false',
      'a plain line',
      '{"other":1}',
    ],
  });
  for (const verdict of ['separate', 'unverified']) {
    assert.deepEqual(resolveIsolationCheck({ isolation_check: { verdict } }), { verdict, reasons: [] });
  }
});

test('an unknown verdict or a check that is not an object is an error naming the valid values', () => {
  const valid = /shared, separate or unverified/;
  for (const isolation_check of ['shared', '', 1, true, [], [{ verdict: 'shared' }]]) {
    assert.throws(() => resolveIsolationCheck({ isolation_check }), valid, JSON.stringify(isolation_check));
    assert.throws(() => resolveIsolationCheck({ isolation_check }), /isolation_check must be an object/);
  }
  for (const verdict of [undefined, null, '', 'Shared', 'ok', 1]) {
    assert.throws(() => resolveIsolationCheck({ isolation_check: { verdict } }), valid, String(verdict));
    assert.throws(() => resolveIsolationCheck({ isolation_check: { verdict } }), /unknown isolation_check\.verdict/);
  }
  assert.throws(
    () => resolveIsolationCheck({ isolation_check: { verdict: 'shared', reasons: 'because' } }),
    /isolation_check\.reasons must be an array/,
  );
});

test('a shared verdict takes the worktrees away and says why', () => {
  const isolation = { baseSha: SHA, into: 'feat/x', allowDefaultBranch: false };
  const shared = applyIsolationCheck(isolation, { verdict: 'shared', reasons: ['environment: one place (/o)'] });
  assert.equal(shared.worktrees, null);
  assert.equal(shared.verdict, 'shared');
  assert.equal(shared.warnings.length, 1);
  assert.match(shared.warnings[0], /^isolation: shared .*worktrees were not used.*one at a time.*environment: one place \(\/o\)/);
  assert.match(applyIsolationCheck(isolation, { verdict: 'shared', reasons: [] }).warnings[0], /no reason was given/);
});

test('without a check, or with an unverified one, the worktrees are used and the result says it is unchecked', () => {
  const isolation = { baseSha: SHA, into: 'feat/x', allowDefaultBranch: false };
  for (const check of [null, { verdict: 'unverified', reasons: [] }]) {
    const got = applyIsolationCheck(isolation, check);
    assert.equal(got.worktrees, isolation);
    assert.equal(got.verdict, 'unverified');
    assert.match(got.warnings.join('\n'), /^isolation: unverified .*not confirmed/);
  }
  assert.match(
    applyIsolationCheck(isolation, { verdict: 'unverified', reasons: ['cargo_config: unreadable'] }).warnings[0],
    /cargo_config: unreadable/,
  );
  assert.deepEqual(applyIsolationCheck(isolation, { verdict: 'separate', reasons: [] }), {
    worktrees: isolation,
    verdict: 'separate',
    warnings: [],
  });
});

test('without dev_isolation a check changes nothing', () => {
  for (const check of [null, { verdict: 'shared', reasons: ['x'] }, { verdict: 'separate', reasons: [] }]) {
    assert.deepEqual(applyIsolationCheck(null, check), { worktrees: null, verdict: null, warnings: [] });
  }
});

test('developers sharing a tree are told what is in it and what not to do', () => {
  const text = buildSharedTreeSection();
  assert.match(text, /one at a time/);
  assert.match(text, /uncommitted changes of the developers who ran before you/);
  assert.match(text, /never revert, stash/i);
  assert.doesNotMatch(text, /worktree of its own|### Worktree|dev_isolation/);
});

// ---------------------------------------------------------------- reports

test('the branch and commit of a developer are read from the Worktree section only', () => {
  assert.deepEqual(parseWorktreeSection(report('worktree-agent-a1')), { branch: 'worktree-agent-a1', commit: SHA });
  assert.deepEqual(parseWorktreeSection(report('`worktree-agent-a1`', 'abc1234')), { branch: 'worktree-agent-a1', commit: 'abc1234' });
  assert.deepEqual(parseWorktreeSection('### Worktree\n- branch: none\n'), { branch: null, commit: null });
  for (const text of [
    'developer report',
    '- branch: feat/x\n- commit: abc1234',
    '### Worktree\n- commit: abc1234\n',
    '### Worktree\n- branch: --force\n',
    '### Worktree\n- branch: a b\n',
    '### Worktree\n\n### Next\n- branch: x\n',
    null,
  ]) {
    assert.equal(parseWorktreeSection(text), undefined, String(text));
  }
});

// ---------------------------------------------------------------- the state

test('branches are merged newest first per developer, and merged ones are done', () => {
  const state = createMergeState(ASSIGNMENTS.length, SHA);
  recordBranches(state, [0, 1], [report('a1'), report('b1')]);
  assert.deepEqual(pendingBranches(state).map((p) => p.branch), ['a1', 'b1']);

  const failures = foldMergeResult(state, { results: [merged('a1'), refused('b1', 'conflict', ['x'])] });
  assert.deepEqual(failures.map((f) => [f.dev, f.branch, f.reason, f.developer]), [[1, 'b1', 'conflict', true]]);
  assert.equal(state.head, SHA, 'the head of the last answer');
  assert.deepEqual(unmergedTasks(state, ASSIGNMENTS).map((u) => u.task_id), ['t2', 't3']);
  assert.deepEqual(unmergedTasks(state, ASSIGNMENTS)[0], { task_id: 't2', branches: ['b1'], reason: 'conflict', files: ['x'] });

  // The rework brings a new branch that holds the old one.
  recordBranches(state, [1], [undefined, report('b2')]);
  assert.deepEqual(pendingBranches(state).map((p) => p.branch), ['b2', 'b1']);
  assert.deepEqual(foldMergeResult(state, { results: [merged('b2'), { branch: 'b1', status: 'already_merged', after: NEXT }] }), []);
  assert.deepEqual(unmergedTasks(state, ASSIGNMENTS), []);
  assert.equal(state.head, NEXT);
});

test('a refusal because of the files of the user is not the work of a developer', () => {
  for (const reason of ['default_branch', 'not_checked_out', 'in_progress', 'uncommitted', 'untracked_in_the_way', 'cannot_compute']) {
    const state = createMergeState(1, SHA);
    recordBranches(state, [0], [report('a1')]);
    const [failure] = foldMergeResult(state, { results: [refused('a1', reason, ['secret.env'])] });
    assert.equal(failure.developer, false, reason);
    assert.equal(unmergedReworkNotes([failure], ASSIGNMENTS, 1).size, 0, reason);
  }
});

test('a failed merge call and a missing branch report go back to the developer', () => {
  const state = createMergeState(2, SHA);
  const missing = recordBranches(state, [0, 1], ['developer report', report('b1')]);
  assert.deepEqual(missing.map((f) => [f.dev, f.reason, f.developer]), [[0, 'no_branch_reported', true]]);
  const [failure] = foldMergeResult(state, { results: [{ branch: 'b1', status: 'error', message: 'hook refused' }] });
  assert.equal(failure.reason, 'merge_error');
  assert.equal(failure.developer, true);
  const notes = unmergedReworkNotes([...missing, failure], ASSIGNMENTS, 2);
  assert.deepEqual([...notes.keys()], ['t1', 't2', 't3']);
  assert.match(notes.get('t1'), /### Worktree/);
  assert.match(notes.get('t2'), /b1/);
  assert.match(notes.get('t2'), /hook refused/);
  assert.deepEqual(unmergedTasks(state, ASSIGNMENTS).map((u) => u.task_id), ['t1', 't2', 't3']);

  // A later report clears the missing one.
  recordBranches(state, [0], [report('a2')]);
  foldMergeResult(state, { results: [merged('a2')] });
  assert.deepEqual(unmergedTasks(state, ASSIGNMENTS).map((u) => u.task_id), ['t2', 't3']);
});

test('a branch the merger did not answer for stays unmerged', () => {
  const state = createMergeState(1, SHA);
  recordBranches(state, [0], [report('a1')]);
  const [failure] = foldMergeResult(state, { results: [] });
  assert.equal(failure.reason, 'not_reported');
  assert.equal(failure.developer, false);
  assert.equal(unmergedTasks(state, ASSIGNMENTS).length, 1);
});

test('`branch: none` leaves nothing to merge', () => {
  const state = createMergeState(1, SHA);
  assert.deepEqual(recordBranches(state, [0], ['### Worktree\n- branch: none']), []);
  assert.deepEqual(pendingBranches(state), []);
  assert.deepEqual(unmergedTasks(state, ASSIGNMENTS), []);
});

test('an `after` that is not a commit does not become the next base', () => {
  const state = createMergeState(1, SHA);
  recordBranches(state, [0], [report('a1')]);
  foldMergeResult(state, { results: [merged('a1', 'the new head')] });
  assert.equal(state.head, SHA);
});

// ---------------------------------------------------------------- prompts

test('the developer is told to check the base, commit on its own branch and report it', () => {
  const text = buildIsolationSection({ baseSha: SHA, into: 'feat/x', previous: [] });
  // Equal, not only an ancestor: a newer start would bring foreign commits along.
  assert.ok(text.includes(`test "$(git rev-parse HEAD)" = "$(git rev-parse ${SHA})"`), text);
  assert.doesNotMatch(text, /is-ancestor/);
  assert.match(text, new RegExp(`git switch --no-overwrite-ignore -c [^\\n]*-at-base"? ${SHA}`));
  assert.match(text, /remove the empty branch you left with `git branch -d <its name>`/);
  assert.match(text, /never push/i);
  assert.match(text, /git worktree remove/);
  assert.match(text, /### Worktree\n- branch: /);
  assert.doesNotMatch(text, /git merge --no-ff/);

  const rework = buildIsolationSection({ baseSha: NEXT, into: 'feat/x', previous: ['worktree-agent-a1'] });
  assert.match(rework, /git merge --no-ff worktree-agent-a1/);
});

test('the merger gets the branches in order and only the merge tool', () => {
  const text = buildMergePrompt({ into: 'develop', allowDefaultBranch: false, branches: [{ branch: 'a2', commit: SHA }, { branch: 'a1', commit: null }] });
  assert.match(text, new RegExp(`branch="a2", into="develop", commit="${SHA}"\\)`));
  assert.match(text, /branch="a1", into="develop"\)/);
  assert.match(text, /timed out or gave no answer, .* make the same call again until it answers/);
  assert.ok(text.indexOf('a2') < text.indexOf('a1'));
  assert.match(text, /handoff_worktree_merge/);
  assert.match(text, /handoff-mcp worktree merge/);
  assert.match(text, /never run git merge, git worktree remove/i);
  assert.match(text, /Do not pass allow_default_branch/);
  const approved = buildMergePrompt({ into: 'main', allowDefaultBranch: true, branches: [{ branch: 'a1', commit: null }] });
  assert.match(approved, /allow_default_branch=true/);
  assert.deepEqual(MERGE_SCHEMA.required, ['results']);
});

test('the verifiers see what is merged and what is not, and the closer what to leave in review', () => {
  const unmerged = [{ task_id: 't2', branches: ['b1'], reason: 'conflict', files: ['x'] }];
  const verify = buildMergedWorkSection({ into: 'feat/x', head: NEXT, mergedIds: ['t1'], unmerged });
  assert.match(verify, /Merged tasks: t1/);
  assert.match(verify, /t2 [^\n]*conflict[^\n]*x/);
  assert.match(verify, /Do not edit, create or delete any file/);

  const close = buildUnmergedCloserSection({ into: 'feat/x', unmerged });
  assert.match(close, /t2: b1/);
  assert.match(close, /"awaiting-merge"/);
  assert.match(close, /notes_append/);
  assert.match(buildUnmergedCloserSection({ into: 'feat/x', unmerged: [] }), /remove that label/);
});

// ---------------------------------------------------------------- agents

const AGENTS = join(dirname(fileURLToPath(import.meta.url)), '..', '..', 'agents');
const agent = (name) => readFileSync(join(AGENTS, `${name}.md`), 'utf8').replace(/\s+/g, ' ');

test('the merger agent has the merge tool as its only write operation', () => {
  const text = agent('session-merger');
  assert.match(text, /name: session-merger/);
  assert.match(text, /tools: [^-]*mcp__handoff__handoff_worktree_merge/);
  assert.doesNotMatch(text.match(/tools: (.*?) ---/)[1], /\b(Edit|Write)\b/);
  assert.match(text, /only write operation/i);
  assert.match(text, /never run `git merge`, `git worktree remove`, `git reset`/i);
});

test('the developer commits only in a worktree of its own', () => {
  const text = agent('session-developer');
  assert.match(text, /## Do not commit/);
  assert.match(text, /dev_isolation: worktree[^#]*commit your work on your own branch/i);
  assert.match(text, /never push/i);
});

test('a developer in a worktree of its own runs the project\'s checks through verify', () => {
  const text = agent('session-developer');
  const start = text.indexOf('## Do not commit');
  const paragraph = text.slice(start, text.indexOf('## Return format', start));
  assert.match(paragraph, /`\[commands\] test` or `test_scoped`/);
  assert.match(paragraph, /`handoff-mcp verify run <name>`/);
  assert.match(paragraph, /from inside (your|the) worktree/i);
  assert.match(paragraph, /`--target/);
  assert.doesNotMatch(paragraph, /\b(cargo|npm|pnpm|yarn|pytest|gradle|maven|dotnet|go test)\b/i);
});

test('a branch reported again carries the newer commit', () => {
  const state = createMergeState(1, SHA);
  const report = (commit) => `### Worktree\n- branch: a1\n- commit: ${commit}\n`;
  recordBranches(state, [0], [report('a'.repeat(40))]);
  recordBranches(state, [0], [report('b'.repeat(40))]);
  assert.deepEqual(pendingBranches(state), [{ dev: 0, branch: 'a1', commit: 'b'.repeat(40) }]);
});

test('a branch without the reported commit goes back to its developer', () => {
  const state = createMergeState(1, SHA);
  recordBranches(state, [0], [`### Worktree\n- branch: a1\n- commit: ${SHA}\n`]);
  const [failure] = foldMergeResult(state, {
    results: [{ branch: 'a1', status: 'refused', reason: 'commit_missing', files: [], message: 'm' }],
  });
  assert.equal(failure.developer, true);
});
