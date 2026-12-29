// scripts/design-decision-items.mjs: /bugfix-loop launches its developers with
// the Agent tool, so no workflow reads their reports. The script gives the
// manager what the workflow result would hold, from the same library.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

import { buildDecisionSection, ITEM_WORDS } from './design-decisions.js';
import { runWorkflow, argsFor } from './elite-compat-fixture.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const PLUGIN = join(HERE, '..', '..');
const SCRIPT_NAME = join('scripts', 'design-decision-items.mjs');
const SCRIPT = join(PLUGIN, SCRIPT_NAME);
const read = (...parts) => readFileSync(join(PLUGIN, ...parts), 'utf8');
const flat = (text) => text.replace(/\s+/g, ' ');

const entry = (over = {}) => ({
  task_id: 't1',
  title: 'Sort order of the list',
  context: 'No requirement names an order',
  options: [
    { label: 'By name', pros: 'stable', cons: 'new ones are hard to find' },
    { label: 'By date', pros: 'new first', cons: 'moves around' },
  ],
  recommended: 'By date',
  switch_cost: 'one comparator, 0.5h',
  files: ['src/list.js: compareEntries'],
  implemented: true,
  stop: false,
  ...over,
});

const report = (entries) =>
  `## dev result: t1 Title\n\n**status**: done\n\n### Design decisions\n\`\`\`json\n` +
  `${JSON.stringify(entries, null, 2)}\n\`\`\`\n\n### Discovered issues\n- None`;

const ARGS = ['--mode', 'board', '--task', 't1', '--language', 'English'];

const run = (input, args = ARGS, script = SCRIPT, nodeFlags = []) =>
  spawnSync(process.execPath, [...nodeFlags, script, ...args], { input, encoding: 'utf8' });

function output(input, args) {
  const done = run(input, args);
  assert.equal(done.status, 0, done.stderr);
  return JSON.parse(done.stdout);
}

test('a complete entry comes back with the item to file, the recommended option first', () => {
  const { decision_mode: mode, design_decisions: [decision], warnings } = output(report([entry()]));
  assert.equal(mode, 'board');
  assert.deepEqual(warnings, []);
  const item = decision.review_item;
  assert.equal(item.task_id, 't1');
  assert.equal(item.provisional, true);
  assert.equal(item.recommended, `By date (${ITEM_WORDS.English.inUse})`);
  assert.match(item.body, /- \[ \] By date \([^\n]*\n- \[ \] By name\n/);
  assert.match(item.body, /\*\*By name\*\*: good: stable \/ bad: new ones are hard to find/);
});

test('the fixed words of the item follow the language of the run', () => {
  for (const language of ['Japanese', 'japanese', 'ja', 'ja-JP', '日本語']) {
    const [decision] = output(report([entry()]), ['--mode', 'board', '--task', 't1', '--language', language])
      .design_decisions;
    assert.match(decision.review_item.body, /良い点: stable/, language);
  }
});

test('a missing pros, cons or option is pointed out and there is no item', () => {
  const lacking = entry({ options: [{ label: 'By name', pros: '', cons: 'x' }], recommended: 'By name' });
  const { design_decisions: [decision], warnings } = output(report([lacking]));
  assert.equal(decision.review_item, null);
  assert.deepEqual(decision.review_item_missing, ['two or more options', 'pros of "By name"']);
  assert.equal(warnings.length, 1);
  assert.match(warnings[0], /^design_decisions: t1 "Sort order of the list" has no item ready to file/);
});

test('the script answers what the workflow answers for the same report', async () => {
  const text = report([
    entry(),
    entry({ title: 'Publish the package', implemented: false, stop: true }),
    entry({ title: 'Page size', options: [] }),
    entry({ title: 'Left open', implemented: false }),
  ]) + '\n\n**Design decisions**\n- one more, under the wrong heading';
  const workflow = await runWorkflow('session-execute', argsFor('session-execute', 'standard', { response_language: 'ja' }), {
    respond: ({ stem, label }) => (stem === 'session-developer' && label.includes('A') ? text : undefined),
  });
  const script = output(text, ['--mode', 'board', '--task', 't1', '--language', 'ja']);
  assert.deepEqual(script.design_decisions, JSON.parse(JSON.stringify(workflow.result.design_decisions)));
  assert.deepEqual(
    [...script.warnings].sort(),
    workflow.result.warnings.filter((w) => w.startsWith('design_decisions:')).sort(),
  );
  assert.equal(script.warnings.length, 3);
});

test('a report that says None has no decision and no warning', () => {
  const text = '## dev result: t1 Title\n\n### Design decisions\n- None\n';
  assert.deepEqual(output(text), { decision_mode: 'board', design_decisions: [], warnings: [] });
});

for (const [what, input, args, named] of [
  ['an unknown mode', report([entry()]), ['--mode', 'bord', '--task', 't1', '--language', 'ja'], /board, ask/],
  ['no mode', report([entry()]), ['--task', 't1', '--language', 'ja'], /--mode/],
  ['no task', report([entry()]), ['--mode', 'board', '--language', 'ja'], /--task/],
  ['no language', report([entry()]), ['--mode', 'board', '--task', 't1'], /--language/],
  ['an unknown argument', report([entry()]), [...ARGS, '--dry-run', 'x'], /--dry-run/],
  ['an empty report', '  \n', ARGS, /report is empty/],
]) {
  test(`${what} is an error that says what is wrong`, () => {
    const done = run(input, args);
    assert.notEqual(done.status, 0);
    assert.equal(done.stdout, '');
    assert.match(done.stderr, named);
  });
}

// An installed plugin has no package.json of the repository above it, and an
// older Node does not guess that a `.js` file is an ES module.
test('the script runs from an installed copy of the plugin', (t) => {
  const installed = mkdtempSync(join(tmpdir(), 'decision-items-'));
  t.after(() => rmSync(installed, { recursive: true, force: true }));
  cpSync(PLUGIN, installed, { recursive: true });
  const guess = '--no-experimental-detect-module';
  const flags = execFileSync(process.execPath, ['-p', `process.allowedNodeEnvironmentFlags.has('${guess}')`], {
    encoding: 'utf8',
  }).trim() === 'true' ? [guess] : [];
  const done = run(report([entry()]), ARGS, join(installed, SCRIPT_NAME), flags);
  assert.equal(done.status, 0, done.stderr);
});

// ---------------- the texts that lead there ----------------

const COMMAND_LINE =
  'node "${CLAUDE_PLUGIN_ROOT}/scripts/design-decision-items.mjs" --mode <board|ask> --task <task id> ' +
  '--language <response language> < <file with the report>';

test('bugfix-loop and the skill run the script, which is where they say', () => {
  assert.ok(existsSync(SCRIPT));
  for (const text of [read('commands', 'bugfix-loop.md'), read('skills', 'design-decisions', 'SKILL.md')]) {
    assert.ok(text.includes(COMMAND_LINE), 'the command line');
    assert.match(flat(text), /`review_item_missing`/);
  }
  assert.match(flat(read('commands', 'bugfix-loop.md')), /`review_item` as it is/);
  // Without Node the decisions are still filed, in the shape of the skill.
  assert.match(flat(read('skills', 'design-decisions', 'SKILL.md')), /cannot be run[^.]*shape below/);
});

// The workflow puts these into the prompt; an agent launched without it has
// only its definition.
for (const agent of ['session-developer', 'elite-developer']) {
  test(`${agent}: asks for everything the item needs, as the workflow prompt does`, () => {
    const prompt = buildDecisionSection('board', []);
    const asked = prompt.slice(prompt.indexOf('The manager files your words'));
    const definition = read('agents', `${agent}.md`);
    assert.ok(flat(definition).includes(flat(asked)), flat(asked));
    const [example] = JSON.parse(prompt.match(/```json\n(.*)\n```/)[1]);
    for (const key of Object.keys(example)) assert.ok(definition.includes(`"${key}"`), key);
  });
}
