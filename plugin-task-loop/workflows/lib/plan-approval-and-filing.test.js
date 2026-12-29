// Contract check for three things the loops got wrong in real runs: the
// questions about a plan asked from memory, an approval explained as covering
// more than it does, and issues filed or labelled on a guess.
//
// The procedures are prose an agent follows, so this pins the wording the
// behaviour depends on; the script that copies the questionnaire is run for
// real. It does not execute the manager.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { appendFileSync, cpSync, existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const PLUGIN = join(HERE, '..', '..');
const REPO = join(PLUGIN, '..');
const HANDOFF = join(REPO, 'skills', 'handoff');
const CODEX_PLUGIN = 'plugins/handoff-task-loop-codex/skills/handoff-session-loop';
const CODEX = join(REPO, CODEX_PLUGIN);
const read = (...parts) => (existsSync(join(...parts)) ? readFileSync(join(...parts), 'utf8') : '');
const flat = (text) => text.replace(/\s+/g, ' ');

const REFERENCE = read(HANDOFF, 'references', 'plan-settings.md');
const QUESTIONS = 'plugin-task-loop/skills/plan-settings/SKILL.md';
const REQUIREMENT_LOOP = read(PLUGIN, 'commands', 'requirement-loop.md');
const SESSION_LOOP = read(PLUGIN, 'commands', 'session-loop.md');
const PLAN_SKILL = read(PLUGIN, 'skills', 'session-loop-plan', 'SKILL.md');
const PROTOCOL = read(PLUGIN, 'agents', '_bug-report-protocol.md');
const CODEX_ISSUES = read(CODEX, 'references', 'issues.md');
const CODEX_PLAN = read(CODEX, 'references', 'plan-run.md');

/** The part of `text` from `heading` to the next heading of the same or a higher level. */
function section(text, heading) {
  const start = text.indexOf(`\n${heading}`);
  assert.notEqual(start, -1, `"${heading}" must exist`);
  const level = heading.match(/^#+/)[0].length;
  const [first, ...rest] = text.slice(start + 1).split('\n');
  const kept = [first];
  let fenced = false;
  for (const line of rest) {
    if (/^\s*```/.test(line)) fenced = !fenced;
    else if (!fenced && new RegExp(`^#{1,${level}} `).test(line)) break;
    kept.push(line);
  }
  return kept.join('\n');
}

// --- the questionnaire is in front of the agent when it asks ---

const LOAD = 'Skill(handoff-task-loop:plan-settings)';

test('both places that ask load the questionnaire of their own plugin as a step', () => {
  for (const [name, text] of [
    ['requirement-loop Phase 5', section(REQUIREMENT_LOOP, '### Phase 5: Roadmap')],
    ['session-loop-plan', section(PLAN_SKILL, '## 3. Plan settings')],
  ]) {
    const s = flat(text);
    assert.ok(s.includes(LOAD), `${name}: ${LOAD}`);
    assert.match(s, /never ask from memory/i, name);
    assert.match(s, /plain text/i, name);
    assert.match(s, /not through `AskUserQuestion`/, name);
  }
  const phase = section(REQUIREMENT_LOOP, '### Phase 5: Roadmap');
  assert.ok(phase.indexOf(LOAD) < phase.indexOf('**Gate #5'), 'loaded before Gate #5');
});

test('the questionnaire skill of the task loop is the reference', () => {
  const skill = read(REPO, QUESTIONS);
  const head = skill.match(/^---\nname: plan-settings\ndescription: (.+)\n---\n/);
  assert.ok(head, 'frontmatter');
  // Every line of the reference is there; only links to files that the plugin
  // does not carry are turned into their names.
  const expected = REFERENCE.replace(/\[([a-z-]+\.md)\]\(\1\)/g, '`$1` of the `handoff` skill');
  assert.notEqual(expected, '');
  assert.ok(skill.endsWith(expected), 'the skill ends with the reference');
  assert.doesNotMatch(skill, /\]\([a-z-]+\.md\)/);
  assert.ok(skill.split('\n').length <= 500);
});

test('the sync script makes that copy and notices when it is stale', () => {
  const root = mkdtempSync(join(tmpdir(), 'sync-skills-'));
  try {
    for (const path of ['scripts/sync-plugin-skills.sh', 'skills', 'plugin/skills', CODEX_PLUGIN]) {
      cpSync(join(REPO, path), join(root, path), { recursive: true });
    }
    const script = join(root, 'scripts', 'sync-plugin-skills.sh');
    const run = (...args) => spawnSync('bash', [script, ...args], { encoding: 'utf8' });

    const missing = run('--check');
    assert.equal(missing.status, 1, missing.stdout);
    assert.match(missing.stderr, /plan-settings\/SKILL\.md/);

    const synced = run();
    assert.equal(synced.status, 0, synced.stderr);
    assert.equal(run('--check').status, 0);
    assert.equal(read(root, QUESTIONS), read(REPO, QUESTIONS), 'the committed copy is current');

    appendFileSync(join(root, QUESTIONS), 'changed by hand\n');
    const stale = run('--check');
    assert.equal(stale.status, 1, stale.stdout);
    assert.match(stale.stderr, /plan-settings\/SKILL\.md/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('a recommendation other than the default names its source', () => {
  const s = flat(section(REFERENCE, '## 2. Work out the recommendation'));
  assert.match(s, /differs from the default[^.]*source/i);
  assert.match(s, /Without such a source[^.]*default/i);
  assert.match(s, /never recommend[^.]*`per_plan`/i);
});

// --- an approval is explained as far as it goes ---

for (const [name, text] of [
  ['session-loop-plan', section(PLAN_SKILL, '## 6. Approval')],
  ['Codex plan run', section(CODEX_PLAN, '## 6. Approval')],
]) {
  test(`${name}: batch_covered decides, and later confirmations are told as they are`, () => {
    const s = flat(text);
    assert.match(s, /`approval\.batch_covered/);
    assert.match(s, /`approval\.plans`/);
    assert.match(s, /without asking/);
    assert.match(s, /which plans[^.]*asked again/i);
    assert.match(s, /never say[^.]*nothing[^.]*asked again/i);
    assert.match(s, /`per_session`/);
  });
}

test('the procedure without the plugin asks by batch_covered too', () => {
  assert.match(read(HANDOFF, 'references', 'continue-plan.md'), /`approval\.batch_covered/);
});

// --- filing ---

for (const [name, text] of [
  ['the protocol', PROTOCOL],
  ['the Codex version', CODEX_ISSUES],
]) {
  const planning = () => flat(section(text, '## Found while planning'));

  test(`${name}: an issue found while planning has a settled origin`, () => {
    assert.match(planning(), /exactly one task[^.]*`origin_task_id`/i);
    assert.match(planning(), /otherwise[^.]*no `origin_task_id`[^.]*notes/i);
  });

  test(`${name}: nothing is filed or changed before the user has seen the plan`, () => {
    assert.match(planning(), /file nothing and change nothing[^.]*before the user has seen the plan/i);
    assert.match(planning(), /except what the user asked for/i);
  });

  test(`${name}: every issue named to the user is filed before the session closes`, () => {
    assert.match(flat(text), /every issue you named to the user[^.]*before the session closes/i);
  });

  test(`${name}: every issue with a known place gets scope_paths`, () => {
    assert.match(flat(text), /every issue whose place is known[^.]*`scope_paths`/i);
  });

  test(`${name}: no-trace is not a stand-in for a missing requirement`, () => {
    const s = flat(text);
    assert.match(s, /`no-trace`[^.]*only when[^.]*no requirement is needed/i);
    assert.match(s, /needs a requirement/);
  });
}

// --- the session plan says what will run ---

test('the session plan says truly whether specs are generated', () => {
  const gate = flat(section(SESSION_LOOP, '### 2f.'));
  // An unset trace profile does not switch Stage 0 off (session-execute runs it).
  assert.doesNotMatch(gate, /unset -> skip this step entirely/);
  assert.match(gate, /unset[^.]*does not switch Stage 0 off/i);
  assert.match(
    flat(section(PLAN_SKILL, '## 5. The tasks of this session')),
    /whether specs will be generated/i,
  );
});
