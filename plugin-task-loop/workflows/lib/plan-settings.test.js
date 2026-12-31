// Contract check for the questions about how a plan is to be worked: one
// reference holds them, every place that creates or first runs a plan uses it,
// and the text shown to the user needs no knowledge of the setting names.
//
// The procedure is prose an agent follows, so this pins the wording the behaviour
// depends on and ties the setting names and values to the Rust source. It does
// not execute the manager.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const PLUGIN = join(HERE, '..', '..');
const REPO = join(PLUGIN, '..');
const HANDOFF = join(REPO, 'skills', 'handoff');
const CODEX = join(REPO, 'plugins', 'handoff-task-loop-codex', 'skills', 'handoff-session-loop');
const read = (...parts) => (existsSync(join(...parts)) ? readFileSync(join(...parts), 'utf8') : '');
const flat = (text) => text.replace(/\s+/g, ' ');

const REFERENCE = read(HANDOFF, 'references', 'plan-settings.md');
const RUST = read(REPO, 'src', 'storage', 'roadmap_settings.rs');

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

/** The text the user is shown: the `text` fenced blocks of a section. */
function messages(heading) {
  const blocks = [...section(REFERENCE, heading).matchAll(/```text\n([\s\S]*?)```/g)];
  assert.ok(blocks.length > 0, `${heading}: the message to the user`);
  return blocks.map((m) => m[1]).join('\n');
}

const MAIN = '## 3. The questionnaire';
const FOLLOW_UP = '## 4. Only when work runs at the same time';
const EXISTING = '## 5. Bugs and improvements already on the plan';
const RECORD = '## 6. Record the answer';
const LATER = '## 7. A later wish';

/** `name` -> values, as the server declares them; a branch name has none. */
function serverSettings() {
  const names = Object.fromEntries(
    [...RUST.matchAll(/Self::(\w+) => "([a-z_]+)",/g)].map((m) => [m[1], m[2]]),
  );
  const consts = Object.fromEntries(
    [...RUST.matchAll(/const (\w+): &str = "([a-z_]+)";/g)].map((m) => [m[1], m[2]]),
  );
  const config = read(REPO, 'src', 'storage', 'config.rs');
  const profiles = config.match(/SESSION_LOOP_PROFILES: &\[&str\] = &\[([^\]]*)\]/)[1];
  const values = (list) =>
    list
      .split(',')
      .map((v) => v.trim())
      .filter(Boolean)
      .map((v) => (v.startsWith('"') ? v.slice(1, -1) : consts[v]));
  const out = {};
  for (const [variant, name] of Object.entries(names)) {
    const domain = RUST.match(new RegExp(`Self::${variant} => (OneOf\\(([^)]*)\\)|BranchName),`));
    if (!domain) continue;
    if (domain[1] === 'BranchName') out[name] = [];
    else if (domain[2] === 'SESSION_LOOP_PROFILES') out[name] = values(profiles);
    else out[name] = values(domain[2].replace(/^&\[|\]$/g, ''));
  }
  return out;
}

test('the reference records every setting of the server, confirmed, in one call', () => {
  const settings = serverSettings();
  assert.equal(Object.keys(settings).length, 7);
  const s = section(REFERENCE, RECORD);
  const call = s.match(/handoff_roadmap\(action="configure",[\s\S]*?\)\n```/);
  assert.ok(call, 'the configure call');
  for (const name of Object.keys(settings)) assert.match(call[0], new RegExp(`\\b${name}:`), name);
  assert.match(call[0], /confirmed=true/);
  assert.match(call[0], /questionnaire=true/);
});

test('every value of the server can be chosen, except elite', () => {
  const table = section(REFERENCE, MAIN) + section(REFERENCE, FOLLOW_UP);
  for (const [name, values] of Object.entries(serverSettings())) {
    for (const value of values.filter((v) => v !== 'elite')) {
      assert.ok(table.includes(`\`${name}: ${value}\``), `${name}: ${value}`);
    }
  }
});

test('the questions are in plain words: no setting names, no stored values, no elite', () => {
  const shown = [MAIN, FOLLOW_UP, EXISTING].map(messages).join('\n');
  for (const name of Object.keys(serverSettings())) assert.ok(!shown.includes(name), name);
  for (const value of ['per_session', 'per_plan', 'alternate', 'triage', 'mainline', 'null']) {
    assert.ok(!shown.includes(value), value);
  }
  assert.doesNotMatch(shown, /elite|fable/i);
});

test('one message asks everything and accepts all recommended', () => {
  const shown = messages(MAIN);
  assert.match(shown, /all recommended/i);
  assert.match(shown, /\(recommended/);
  assert.match(flat(section(REFERENCE, MAIN)), /one message/i);
});

test('how to run at the same time and where to merge are asked only then', () => {
  assert.doesNotMatch(messages(MAIN), /merged?\b|separate worktree/i);
  const s = flat(section(REFERENCE, FOLLOW_UP));
  assert.match(s, /Only when the user chose "at the same time"/);
  assert.match(messages(FOLLOW_UP), /merged/i);
});

test('the recommendation is derived from the plan, the project and earlier plans', () => {
  const s = flat(section(REFERENCE, '## 2. Work out the recommendation'));
  for (const source of ['roadmap.defaults', 'session_loop', 'git worktree list', 'confirmed_at']) {
    assert.ok(s.includes(source), source);
  }
});

test('a confirmed plan is not asked again, and nothing is recorded without an answer', () => {
  const s = flat(REFERENCE);
  assert.match(s, /`confirmed_at` is not asked again/);
  assert.match(s, /No answer[^.]*record nothing/i);
});

test('work already on the plan can be taken in, follow the settings, or wait', () => {
  const s = flat(section(REFERENCE, EXISTING));
  assert.match(s, /`mainline`/);
  assert.match(s, /`triage`/);
  // `triage` alone holds a bug or an improvement back, whatever its setting
  // (SPEC-RMAP-002): no second label is needed to keep one waiting.
  assert.match(s, /- c: add `triage`\./);
  assert.match(s, /holds a bug or an improvement back whatever the setting of its kind/);
  assert.doesNotMatch(s, /add `user-action`/);
  // So following the settings takes a leftover label off the other kinds.
  assert.match(s, /- b:[^-]*remove it from the others/);
  // An earlier run may have left `user-action` on work now taken into the plan.
  assert.match(s, /- a:[^-]*remove `triage` and `user-action`/);
});

test('a later wish changes one setting only and reports the change', () => {
  const s = flat(section(REFERENCE, LATER));
  assert.match(s, /fix the bugs first/i);
  assert.match(s, /settings=\{found_bugs: "first"\}, confirmed=true\)/);
  assert.match(s, /without `questionnaire`/);
  assert.match(s, /`before`[^.]*`after`/);
});

test('a later wish to run a kind without asking offers to release what was left waiting', () => {
  const s = flat(section(REFERENCE, LATER));
  // The setting alone releases nothing (SPEC-RMAP-002).
  assert.match(s, /`triage` holds a bug or an improvement back whatever the setting/);
  assert.match(s, /`found_bugs` or `found_improvements`[^.]*anything but `ask`/);
  assert.match(s, /unfinished `triage` tasks of that kind/);
  assert.match(s, /list them[^.]*ask whether to remove the label/i);
  // Silence is not a yes.
  assert.match(s, /No answer[^.]*keep waiting/);
});

const CALLERS = [
  ['requirement-loop roadmap phase', read(PLUGIN, 'commands', 'requirement-loop.md')],
  ['session-loop-plan', read(PLUGIN, 'skills', 'session-loop-plan', 'SKILL.md')],
  ['plan document by hand', read(HANDOFF, 'references', 'milestones.md')],
  ['migration', read(HANDOFF, 'references', 'plan-migration.md')],
  ['continue without the plugin', read(HANDOFF, 'references', 'continue-plan.md')],
  ['handoff skill', read(HANDOFF, 'SKILL.md')],
  ['Codex plan run', read(CODEX, 'references', 'plan-run.md')],
];

for (const [name, text] of CALLERS) {
  test(`${name} uses the one reference and does not copy the questions`, () => {
    assert.match(text, /plan-settings\.md/);
    const firstQuestion = messages(MAIN).split('\n').find((l) => /^1\. /.test(l));
    assert.ok(firstQuestion, 'the first question');
    assert.ok(!text.includes(firstQuestion), 'the questions are written once');
  });
}

test('requirement-loop asks before the approval of the plan', () => {
  const text = read(PLUGIN, 'commands', 'requirement-loop.md');
  const phase = section(text, '### Phase 5: Roadmap');
  const ask = phase.indexOf('plan-settings.md');
  assert.notEqual(ask, -1);
  assert.ok(ask < phase.indexOf('**Gate #5'), 'before Gate #5');
  assert.match(flat(phase.slice(phase.indexOf('**Gate #5'))), /settings/);
});

test('the first run of an unconfirmed plan asks, then asks next again', () => {
  for (const [name, text] of [
    ['Claude Code', read(PLUGIN, 'skills', 'session-loop-plan', 'SKILL.md')],
    ['Codex', read(CODEX, 'references', 'plan-run.md')],
  ]) {
    const s = flat(section(text, '## 3. Plan settings'));
    assert.match(s, /no `confirmed_at`/, name);
    assert.match(s, /bugs and improvements already on the plan/, name);
    assert.match(s, /call `next` again/, name);
    assert.match(s, /not asked again/, name);
    assert.match(s, /change/, name);
  }
});

test('a later wish said in passing reaches the handoff skill', () => {
  const description = read(HANDOFF, 'SKILL.md').match(/^description: (.*)$/m)[1];
  for (const trigger of ['fix the bugs first', 'バグは先に直して']) {
    assert.ok(description.includes(trigger), trigger);
  }
  assert.ok(description.length <= 1024, `description is ${description.length} characters`);
});

test('the steps do not contradict each other', () => {
  // A recommended "at the same time" names how, since "all recommended" takes it.
  assert.match(flat(section(REFERENCE, MAIN)), /Beside a recommended "at the same time", name the recommended way/);
  // A profile the user already chose as elite stays out of the call.
  assert.match(flat(section(REFERENCE, RECORD)), /all seven settings[^.]*except `profile` when section 2/i);
  // Only values another plan holds itself count, not what it resolved from elsewhere.
  assert.match(flat(section(REFERENCE, '## 2. Work out the recommendation')), /holds itself \(`source: plan`\)/);
});

test('the Codex loop does not ask about a setting it does not use', () => {
  assert.doesNotMatch(read(CODEX, 'SKILL.md'), /`profile`/);
  const s = flat(section(read(CODEX, 'references', 'plan-run.md'), '## 3. Plan settings'));
  assert.match(s, /`profile`[^.]*leave question 5 out/);
});

test('the shipped copies of the reference are the reference', () => {
  assert.notEqual(REFERENCE, '');
  assert.equal(read(REPO, 'plugin', 'skills', 'handoff', 'references', 'plan-settings.md'), REFERENCE);
  // The Codex plugin is installed on its own, so it carries a copy. A file that
  // is not copied with it is named instead of linked.
  const codex = read(CODEX, 'references', 'plan-settings.md');
  assert.equal(
    codex,
    REFERENCE.replace(/\[([a-z-]*\.md)\]\(\1\)/g, '`$1` of the `handoff` skill'),
  );
  assert.doesNotMatch(codex, /\]\([a-z-]*\.md\)/);
  assert.doesNotMatch(REFERENCE, /AskUserQuestion|Skill\(|session-execute/);
  assert.match(read(REPO, 'scripts', 'sync-plugin-skills.sh'), /plan-settings\.md/);
});
