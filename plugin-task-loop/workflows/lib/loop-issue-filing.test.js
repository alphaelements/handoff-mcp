// Contract check for filing the issues a loop finds: the shared protocol, the
// session-loop, bugfix-loop, the session-closer and the Codex version all file a
// found issue with its origin task, a kind label, triage by the plan's settings,
// its files and a requirement link (or no-trace), and place it on the plan
// without asking the user to do it.
//
// The procedure is prose an agent follows, so this pins the wording the behaviour
// depends on and ties the argument names to the Rust tool definitions.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const PLUGIN = join(HERE, '..', '..');
const REPO = join(PLUGIN, '..');
const CODEX = join(REPO, 'plugins', 'handoff-task-loop-codex', 'skills', 'handoff-session-loop');
const read = (...parts) => readFileSync(join(...parts), 'utf8');
const flat = (text) => text.replace(/\s+/g, ' ');

const PROTOCOL = read(PLUGIN, 'agents', '_bug-report-protocol.md');
const SESSION_LOOP = read(PLUGIN, 'commands', 'session-loop.md');
const BUGFIX_LOOP = read(PLUGIN, 'commands', 'bugfix-loop.md');
const CLOSER = read(PLUGIN, 'agents', 'session-closer.md');
const CODEX_SKILL = read(CODEX, 'SKILL.md');
const CODEX_ISSUES = read(CODEX, 'references', 'issues.md');
const TOOLS = read(REPO, 'src', 'mcp', 'tools.rs');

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
    // A `#` comment inside a fenced block is not a heading.
    else if (!fenced && new RegExp(`^#{1,${level}} `).test(line)) break;
    kept.push(line);
  }
  return flat(kept.join('\n'));
}

const RULES = [
  ['the origin task', /`origin_task_id`/],
  ['the kind label of a defect', /`bug`/],
  ['the kind labels of the rest', /`improvement`/],
  ['the kind label of a spec problem', /`spec`/],
  ['the loop label', /`found-during-loop`/],
  ['triage by the settings', /`triage`[^.]*only when[^.]*`ask`/i],
  ['the files', /`scope_paths`/],
  ['the requirement link', /`requirement_ids`/],
  ['the no-requirement label', /`no-trace`/],
  ['the placement answer', /`roadmap_placement`/],
  ['placing it by hand', /`plan_items`/],
  ['the outside-the-plan label', /`no-roadmap`/],
  ['the blocking bug', /`dependencies`/],
  ['why the origin task waits', /`notes_append`/],
  ['the location links', /`links`[^.]*`file:line`/],
  ['traceability in the notes', /originating task ID and session ID/i],
  ['the origin in a bundle', /`t1\+t2`/],
  ['the record in the session', /`handoff_update_session`/],
  ['whether it waits for triage', /whether it waits for triage/i],
];

for (const [name, text] of [
  ['the shared protocol', PROTOCOL],
  ['the Codex issue reference', CODEX_ISSUES],
]) {
  test(`${name} states every filing rule`, () => {
    const f = flat(text);
    for (const [rule, pattern] of RULES) assert.match(f, pattern, `${name}: ${rule}`);
  });

  test(`${name}: an issue is placed without asking the user to add it to the plan`, () => {
    const f = flat(text);
    assert.match(f, /do not ask the user to add it to the plan/i);
    assert.doesNotMatch(f, /Consider adding it to the plan document/);
  });

  test(`${name}: a blocking bug leaves the origin task todo, not blocked`, () => {
    const f = flat(text);
    assert.match(f, /status: "todo", dependencies: \[/);
    assert.match(f, /not `blocked`/);
    assert.match(f, /replaces the list/);
  });

  test(`${name}: a filed issue is not started in the session that found it`, () => {
    assert.match(flat(text), /not (be )?start(ed)? [^.]*in the session that found it/i);
  });

  test(`${name}: the settings are read without changing them`, () => {
    assert.match(flat(text), /`handoff_roadmap\(action="configure", doc_id="<plan>"\)` with no `settings`/);
  });
}

test('the arguments the rules name are arguments of the server', () => {
  for (const arg of ['origin_task_id', 'plan_items', 'scope_paths', 'requirement_ids', 'dependencies']) {
    assert.ok(TOOLS.includes(`"${arg}"`), `${arg} must be declared in tools.rs`);
  }
});

test('session-loop files discovered issues and follow-ups by the protocol', () => {
  const success = section(SESSION_LOOP, '#### On success (passed: true, pending_followups empty)');
  assert.match(success, /`_bug-report-protocol\.md`/);
  assert.match(success, /`origin_task_id`/);
  assert.match(success, /`triage`/);
  assert.match(success, /`no-trace`/);
  const followups = section(SESSION_LOOP, '#### On success with pending_followups');
  assert.match(followups, /`origin_task_id`/);
  assert.match(followups, /`bug` \/ `improvement` \/ `spec`/);
});

test('session-loop no longer only tells the user that a new task is not on the roadmap', () => {
  const f = flat(SESSION_LOOP);
  assert.doesNotMatch(f, /Roadmap suggestion/);
  assert.doesNotMatch(f, /Consider adding it to the plan document/);
  assert.doesNotMatch(f, /Do \*\*not\*\* edit the plan automatically/);
});

test('session-loop reports the filed tasks and their plan items at session end', () => {
  const close = section(SESSION_LOOP, '### 7. Close session and handoff');
  assert.match(close, /`ROADMAP_UNPLACED_IN_SESSION`/);
  assert.match(close, /filed[^.]*plan item/i);
});

test('the smoke bug is settled by the protocol too', () => {
  assert.match(section(SESSION_LOOP, '### 0c. Smoke check'), /`_bug-report-protocol\.md`/);
});

test('bugfix-loop files a second finding with the bug task as its origin', () => {
  const close = section(BUGFIX_LOOP, '### Close the session');
  assert.match(close, /`_bug-report-protocol\.md`/);
  assert.match(close, /`origin_task_id`/);
  assert.match(close, /plan item/);
  assert.match(flat(BUGFIX_LOOP), /`ROADMAP_UNPLACED`/);
});

test('the closer files nothing, says where a finding goes and only adds links', () => {
  const s = section(CLOSER, '## Issues and links are not yours to file or move');
  assert.match(s, /file no task/i);
  assert.match(s, /`origin_task_id`/);
  assert.match(s, /`warnings`/);
  assert.match(s, /`link` op[^.]*only adds/);
  assert.match(s, /`requirement_ids` replaces the requirement links/);
  assert.match(s, /plan_items/);
});

test('the Codex loop files every found issue and open finding', () => {
  const f = flat(CODEX_SKILL);
  assert.match(f, /`references\/issues\.md`/);
  assert.match(f, /every[^.]*(issue|finding)/i);
  for (const role of ['developer', 'tester', 'reviewer']) {
    const template = flat(read(CODEX, 'references', `${role}.md`));
    assert.match(template, /location/i, `${role}: each finding needs its location`);
    assert.match(template, /cannot be finished without/i, `${role}: a blocking problem must be said`);
  }
});

test('requirement-loop files its follow-ups by the protocol', () => {
  const s = section(read(PLUGIN, 'commands', 'requirement-loop.md'), '### Phase 4: Adversarial verification');
  assert.match(s, /`\[req-followup\]/);
  assert.match(s, /`agents\/_bug-report-protocol\.md`/);
  assert.match(s, /`origin_task_id`[^.]*`parent_task_id`/);
  assert.match(s, /`bug` for a defect, else `improvement` or `spec`/);
  assert.match(s, /`triage`/);
  assert.match(s, /`requirement_ids`[^.]*`no-trace`/);
  assert.match(s, /`roadmap_placement`[^.]*`plan_items`[^.]*`no-roadmap`/);
});
