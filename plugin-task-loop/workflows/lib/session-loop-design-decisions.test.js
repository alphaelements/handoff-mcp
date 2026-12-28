// Contract check for design decisions in the loops: how the mode is chosen
// (decision_mode), what never goes on with a recommendation, how decisions are
// filed and how the answers are reflected, in session-loop, bugfix-loop, the
// agents, the CLAUDE.md template, the handoff skill and the Codex version.
//
// The procedures are prose an agent follows, so this pins the wording the
// behaviour depends on. It does not execute the manager.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

import { DECISION_MODES, STOP_DECISIONS, ITEM_WORDS, reviewItemOf } from './design-decisions.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const PLUGIN = join(HERE, '..', '..');
const REPO = join(PLUGIN, '..');
const CODEX = join(REPO, 'plugins', 'handoff-task-loop-codex', 'skills', 'handoff-session-loop');
const read = (...parts) => readFileSync(join(...parts), 'utf8');
const flat = (text) => text.replace(/\s+/g, ' ');

const SKILL = read(PLUGIN, 'skills', 'design-decisions', 'SKILL.md');
const SESSION_LOOP = read(PLUGIN, 'commands', 'session-loop.md');
const BUGFIX_LOOP = read(PLUGIN, 'commands', 'bugfix-loop.md');
const PLAN_SKILL = read(PLUGIN, 'skills', 'session-loop-plan', 'SKILL.md');
const MULTI_WT = read(PLUGIN, 'commands', 'session-loop-multi-wt.md');
const DEVELOPER = read(PLUGIN, 'agents', 'session-developer.md');
const ELITE = read(PLUGIN, 'agents', 'elite-developer.md');
const CLOSER = read(PLUGIN, 'agents', 'session-closer.md');
const TEMPLATE = read(REPO, 'templates', 'claude-md-section.md');
const CODEX_SKILL = read(CODEX, 'SKILL.md');
const CODEX_DECISIONS = read(CODEX, 'references', 'decisions.md');
const CODEX_DEVELOPER = read(CODEX, 'references', 'developer.md');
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
  return flat(kept.join('\n'));
}

/** One phrase per entry of the stop list, as every text that carries the list spells it. */
const STOP_PHRASES = [
  /push/i,
  /publishing/i,
  /irreversible delet/i,
  /data migration/i,
  /costs? or contracts?/i,
  /baseline (that )?the user approved/i,
  /default branch/i,
  /`stop` section/i,
];

test('the stop phrases cover every entry of the list the workflow injects', () => {
  assert.equal(STOP_PHRASES.length, STOP_DECISIONS.length);
  STOP_DECISIONS.forEach((entry, i) => assert.match(entry, STOP_PHRASES[i]));
});

// --- the skill ---

test('the skill has the frontmatter the harness needs', () => {
  assert.match(SKILL, /^---\nname: design-decisions\ndescription: \S/);
});

test('the mode comes from the argument, the plan, config.toml, else board', () => {
  const s = section(SKILL, '## 1. Which mode');
  const order = ['`decision_mode: ask|board`', '`settings`', '`session_loop.decision_mode`', '`board`, the default'];
  let at = 0;
  for (const needle of order) {
    const found = s.indexOf(needle, at);
    assert.ok(found >= at, `${needle} must follow in this order`);
    at = found + needle.length;
  }
  assert.match(s, /handoff_roadmap\(action="configure", doc_id=/);
  assert.match(s, /overrides=\{decision_mode:/);
  for (const mode of DECISION_MODES) assert.ok(s.includes(`\`${mode}\``), mode);
});

test('an unknown argument is an error and an unreadable setting means ask', () => {
  const s = section(SKILL, '## 1. Which mode');
  assert.match(s, /unknown[^.]*stop[^.]*`board`[^.]*`ask`/i);
  assert.match(s, /cannot be read[^.]*`ask`/);
  assert.match(s, /empty string[^.]*not set/);
});

test('the session plan states the mode, where it comes from and how to change it', () => {
  const s = section(SKILL, '## 1. Which mode');
  assert.match(s, /session plan[^.]*mode[^.]*source[^.]*other/i);
  assert.match(s, /session_loop\.decision_mode/);
});

test('the stop list is complete and filed without provisional, blocked, and resumed', () => {
  const s = section(SKILL, '## 3. Never with the recommendation');
  for (const phrase of STOP_PHRASES) assert.match(s, phrase);
  assert.match(s, /without `provisional`/);
  assert.match(s, /`blocked`/);
  assert.match(s, /`waiting for R-nnn`/);
  assert.match(s, /back to `todo`/);
  assert.match(s, /tasks that do not depend on it/);
});

test('board files planning-time decisions before the implementation', () => {
  const s = section(SKILL, '## 4. board');
  assert.match(s, /before (the )?implementation/i);
  assert.match(s, /`design_decisions`/);
  assert.match(s, /only the manager files/i);
});

test('no second item is filed for the same decision', () => {
  const s = section(SKILL, '## 4. board');
  assert.match(s, /handoff_review_list\(status_filter="pending"\)/);
  assert.match(s, /handoff_review_read/);
  assert.match(s, /same `task_id`/);
  assert.match(s, /same decision[^.]*do not file/i);
  assert.match(s, /`R-nnn`[^.]*notes/);
});

test('an item carries what the user needs to decide later', () => {
  const s = section(SKILL, '## 4. board');
  for (const needle of [
    'item_type="decision"',
    'task_id=',
    'recommended=',
    'provisional=true',
    'good:',
    'bad:',
    'To switch:',
    'image_paths',
  ]) {
    assert.ok(s.includes(needle), needle);
  }
  assert.match(s, /recommended (option|one) first/i);
  assert.match(s, /spec (already )?settles/i);
});

test('the item id goes to the task notes and the commit message', () => {
  const s = section(SKILL, '## 4. board');
  assert.match(s, /notes_append/);
  assert.match(s, /commit message/i);
  assert.match(s, /one commit per decision/i);
  assert.match(s, /all the ids/i);
});

test('ask asks before the part that depends on the answer is implemented', () => {
  const s = section(SKILL, '## 5. ask');
  assert.match(s, /before implementation/i);
  assert.match(s, /do not (implement|start)[^.]*until[^.]*answer/i);
});

test('answers are reflected by the table, the memo first', () => {
  const s = section(SKILL, '## 6. Reflect the answers');
  assert.match(s, /`answered_count`/);
  assert.match(s, /handoff_review_list\(status_filter="answered"\)/);
  assert.match(s, /`checkbox_checked`/);
  const rows = [/memo/i, /two or more/i, /only the recommended/i, /one other choice/i, /only the confirmation box/i];
  let at = 0;
  for (const row of rows) {
    const found = s.slice(at).search(row);
    assert.notEqual(found, -1, `${row} must follow in this order`);
    at += found + 1;
  }
  assert.match(s, /`rework`/);
  assert.match(s, /origin_task_id/);
  assert.match(s, /dependencies/);
  assert.match(s, /`recommended_selected` (is )?null/);
  assert.match(s, /unanswered[^.]*go(es)? on/i);
});

test('open provisional decisions are shown before push or publishing and at the end', () => {
  const s = section(SKILL, '## 7. Show the open decisions');
  for (const needle of [/session plan/i, /push/i, /publishing/i, /complete/i, /count and titles/i]) {
    assert.match(s, needle);
  }
  assert.match(s, /`pending_decisions`/);
});

// --- session-loop ---

test('session-loop takes decision_mode as an argument', () => {
  assert.match(SESSION_LOOP, /^argument-hint: .*decision_mode: ask\|board/m);
  const s = section(SESSION_LOOP, '## Task selector (argument parsing)');
  assert.match(s, /`decision_mode: ask\\\|board`/);
  assert.match(s, /unknown value[^.]*error/i);
});

test('session-loop reflects answers by answered_count and the skill', () => {
  const s = section(SESSION_LOOP, '### 0a. Reflect answered Review Board items');
  assert.match(s, /`answered_count` is 0/);
  assert.match(s, /design-decisions/);
  assert.match(s, /Reflect the answers/);
});

test('the confirmation box alone on a provisional item is not the failure of step 0a', () => {
  const s = section(SESSION_LOOP, '### 0a. Reflect answered Review Board items');
  assert.match(s, /`provisional` item with only the confirmation box ticked is an approval/);
  assert.match(
    s,
    /Outside that provisional approval, when no choice is selected and the memo does not settle it, that is a failure/,
  );
  assert.doesNotMatch(s, /\. When no choice is selected/);
});

test('session-loop step 2 decides the mode and shows it in the plan', () => {
  const s = section(SESSION_LOOP, '### 2. Plan session implementation');
  assert.match(s, /Skill\(handoff-task-loop:design-decisions\)/);
  assert.match(s, /`board`[^.]*file[^.]*before/i);
  assert.match(s, /`ask`[^.]*confirm with the user/i);
  assert.match(s, /session plan[^.]*mode[^.]*source[^.]*change/i);
});

test('session-loop passes the mode to the workflow and reads the decisions back', () => {
  const launch = section(SESSION_LOOP, '### 5. Launch Workflow');
  assert.match(launch, /decision_mode: 'board'/);
  const results = section(SESSION_LOOP, '### 6. Process results and close tasks');
  assert.match(results, /\| `design_decisions` \|/);
  assert.match(results, /\| `decision_mode` \|/);
  assert.match(results, /`design_decisions:`/);
});

test('session-loop files the reported decisions and names them in the commit', () => {
  const s = section(SESSION_LOOP, '#### Design decisions of the reports');
  assert.match(s, /`design_decisions`/);
  assert.match(s, /under `ask` only the stop-list ones/);
  assert.match(s, /second item/i);
  assert.match(s, /task notes/i);
  assert.match(s, /commit message/i);
  assert.match(s, /`blocked`/);
});

test('session-loop shows open decisions before asking for push or publishing', () => {
  const s = section(SESSION_LOOP, '## Rules');
  assert.match(s, /push or publish[^.]*open provisional decisions/i);
  assert.match(s, /\*\*Do not push\.\*\* Stop at commit\./);
});

test('the plan run follows the same skill and a valid approval answers no decision', () => {
  const s = section(PLAN_SKILL, '## Design decisions');
  assert.match(s, /design-decisions/);
  assert.match(s, /valid approval[^.]*does not answer/i);
  assert.match(s, /overrides=\{decision_mode:/);
  assert.match(s, /`R-nnn`/);
});

// --- multi-worktree runs ---

test('each worktree session gets the resolved mode and hands its decisions back', () => {
  const s = section(MULTI_WT, '### 5-wt-1. Launch one subagent per WT group');
  assert.match(s, /`decision_mode`[^.]*primary manager resolved[^.]*source/i);
  assert.match(s, /Workflow `args`/);
  assert.match(s, /never calls `handoff_review_add`/);
  assert.match(s, /cannot ask the user/);
  assert.match(s, /`design_decisions`/);
  assert.match(s, /does not commit/);
  const prompt = s.slice(s.indexOf('Agent({'));
  assert.match(prompt, /decision_mode: /);
  assert.match(prompt, /handoff_review_add/);
  assert.match(prompt, /design_decisions/);
});

test('the primary manager collects, files and asks, then commits the worktree', () => {
  const collect = section(MULTI_WT, '### 5-wt-3. Collect results');
  for (const needle of ['`design_decisions`', '`decision_mode`', '`warnings`']) assert.ok(collect.includes(needle), needle);
  const s = section(MULTI_WT, '## Step 6 multi-WT. Results processing');
  assert.match(s, /handoff-task-loop:design-decisions/);
  assert.match(s, /file each[^.]*once/i);
  assert.match(s, /under `ask` only the stop-list ones/);
  assert.match(s, /`ask`[^.]*ask the user/i);
  assert.match(s, /`blocked`/);
  assert.match(s, /`R-nnn`[^.]*commit message/i);
  assert.match(s, /git -C <wt-path> commit/);
});

test('a worktree with uncommitted changes is not removed', () => {
  const s = section(MULTI_WT, '### 1d-4. Post-completion cleanup');
  assert.match(s, /uncommitted changes[^.]*not (be )?removed|never remove[^.]*uncommitted changes/i);
});

// --- the stop section reaches the developers ---

test('the text of a stop section is copied to the developers', () => {
  assert.match(section(PLAN_SKILL, '## 2. Get the work'), /`stop`[^-]*copy (its|the) text[^.]*`instructions`/i);
  assert.match(section(SKILL, '## 3. Never with the recommendation'), /copy the text[^.]*`stop`[^.]*`instructions`/i);
  assert.match(flat(CODEX_PLAN), /text of `stop` to the developers/);
});

// --- bugfix-loop ---

test('bugfix-loop takes the argument and follows the skill', () => {
  assert.match(BUGFIX_LOOP, /^argument-hint: .*decision_mode: ask\|board/m);
  assert.match(BUGFIX_LOOP, /Skill\(handoff-task-loop:design-decisions\)/);
  const fix = section(BUGFIX_LOOP, '### 5. Fix');
  assert.match(fix, /decision_mode/);
  assert.match(fix, /`### Design decisions`/);
  assert.match(fix, /never go on with a recommendation/i);
  assert.match(section(BUGFIX_LOOP, '## Rules'), /open provisional decisions/i);
});

// --- agents ---

for (const [name, text] of [
  ['session-developer', DEVELOPER],
  ['elite-developer', ELITE],
]) {
  test(`${name}: knows the stop list, the two modes and the report section`, () => {
    const s = section(text, '## Design decisions');
    for (const phrase of STOP_PHRASES) assert.match(s, phrase);
    for (const mode of DECISION_MODES) assert.ok(s.includes(`\`${mode}\``), mode);
    assert.match(s, /never call `handoff_review_add`/i);
    assert.match(s, /`"implemented": false`/);
    assert.match(s, /`"stop": true`/);
    assert.match(section(text, '## Return format'), /### Design decisions/);
  });
}

test('the closer leaves a task that waits for a decision in progress', () => {
  assert.match(flat(CLOSER), /waiting for a design decision[^.]*in progress/i);
});

// --- the CLAUDE.md template ---

test('the template section says the same as the loops', () => {
  const s = section(TEMPLATE, '### Design decisions');
  assert.match(s, /recommended=/);
  assert.match(s, /provisional=true/);
  assert.match(s, /`waiting for R-nnn`/);
  assert.match(s, /decision_mode = "ask"/);
  for (const phrase of STOP_PHRASES) assert.match(s, phrase);
  assert.doesNotMatch(s, /Until then the item stays pending/);
});

// --- the handoff skill ---

for (const root of ['skills', join('plugin', 'skills')]) {
  test(`${root}: reflecting answers covers provisional decisions`, () => {
    const s = section(read(REPO, root, 'handoff', 'references', 'review-board.md'), '## Reflecting answered items');
    assert.match(s, /`provisional`/);
    assert.match(s, /memo[^.]*first/i);
    assert.match(s, /two or more/i);
    assert.match(s, /only the confirmation box/i);
    assert.match(s, /`rework`/);
  });
}

// --- the Codex version ---

test('the Codex loop reads its decision reference', () => {
  assert.match(flat(CODEX_SKILL), /`references\/decisions\.md`/);
  assert.match(flat(CODEX_SKILL), /`decision_mode: ask\|board`/);
});

test('the Codex reference states the same rules', () => {
  const s = flat(CODEX_DECISIONS);
  for (const phrase of STOP_PHRASES) assert.match(s, phrase);
  for (const needle of [
    'session_loop.decision_mode',
    'provisional=true',
    'recommended=',
    'waiting for R-nnn',
    'answered_count',
    'rework',
    'origin_task_id',
    'pending_decisions',
  ]) {
    assert.ok(s.includes(needle), needle);
  }
  assert.doesNotMatch(CODEX_DECISIONS, /session-execute|Skill\(|AskUserQuestion/);
});

test('the Codex developer reports its decisions', () => {
  assert.match(CODEX_DEVELOPER, /Design decisions/);
  assert.match(CODEX_DEVELOPER, /decision_mode/);
});

// --- what an upgrading project reads ---

test('CHANGELOG and README say that the default changed and how to go back', () => {
  const changelog = read(REPO, 'CHANGELOG.md');
  const unreleased = flat(changelog.slice(changelog.indexOf('## [Unreleased]'), changelog.indexOf('## [0.51.4]')));
  assert.match(unreleased, /\/session-loop[^.]*no longer[^.]*ask/i);
  assert.match(unreleased, /decision_mode = "ask"/);
  const readme = flat(read(REPO, 'README.md'));
  assert.match(readme, /decision_mode = "ask"/);
});

test('no text offers the elite profile for design decisions', () => {
  for (const text of [SKILL, CODEX_DECISIONS, TEMPLATE]) assert.doesNotMatch(text, /elite/i);
});

// --- the decision block of a session plan ---

/** The four lines every plan shows, as written in a `text` code block. */
function decisionBlock(text) {
  const found = text.match(/```text\n(Design decisions:[\s\S]*?)\n```/);
  assert.ok(found, 'the decision block must be given as a text block');
  return found[1];
}

test('one block says the mode, its source, how to change it and what is open', () => {
  const lines = decisionBlock(SKILL).split('\n');
  assert.equal(lines.length, 4);
  assert.match(lines[0], /^Design decisions: <board\|ask>/);
  assert.match(lines[1], /^Set by: /);
  assert.match(lines[2], /^To change: this run.*`decision_mode: <the other mode>`; for good, /);
  assert.match(lines[3], /^Open provisional decisions: <count>/);
  const s = section(SKILL, '## 1. Which mode');
  assert.match(s, /all four lines, every time[^.]*also when[^.]*0/i);
  assert.match(s, /handoff_review_list\(status_filter="pending"\)/);
  assert.match(s, /handoff_update_config\(updates=\{"session_loop": \{"decision_mode"/);
  assert.match(s, /handoff_roadmap\(action="configure", doc_id="<plan>", settings=\{decision_mode:/);
});

test('the Codex reference gives the same block', () => {
  assert.equal(decisionBlock(CODEX_DECISIONS), decisionBlock(SKILL));
});

for (const [name, text, heading] of [
  ['a task run', SESSION_LOOP, '### 1. Fetch tasks and split into sessions'],
  ['the plan of a session', SESSION_LOOP, '### 2. Plan session implementation'],
  ['a plan run', PLAN_SKILL, '## 5. The tasks of this session'],
  ['a plan run under a recorded approval', PLAN_SKILL, '## 6. Approval'],
  ['the Gate of bugfix-loop', BUGFIX_LOOP, '### 4. Gate'],
  ['a Codex plan run', CODEX_PLAN, '## 5. The tasks of this session'],
  ['a Codex task run', CODEX_SKILL, '## Start and select work'],
  ['the Codex manager', read(CODEX, 'references', 'manager.md'), '## Required procedure'],
]) {
  test(`${name} shows the decision block`, () => {
    assert.match(section(text, heading), /decision block/i);
  });
}

test('the plan run no longer leaves the open count out when a field is absent', () => {
  assert.doesNotMatch(section(PLAN_SKILL, '## 5. The tasks of this session'), /provisional_pending_count/);
});

// --- the shape of an item ---

const PLACEHOLDER_ENTRY = {
  task_id: '<task>',
  title: '<what is decided>',
  context: '<what has to be decided, and why the spec does not settle it>',
  options: [
    { label: '<option A>', pros: '<...>', cons: '<...>' },
    { label: '<option B>', pros: '<...>', cons: '<...>' },
  ],
  recommended: '<option A>',
  switch_cost: '<what to change to take another option (files, behaviour) and about how long>',
  files: ['<file: the functions or tests that are this decision\'s own>'],
  implemented: true,
  stop: false,
};

// What the manager writes by hand (planning, bugfix-loop, Codex) has the shape
// the workflow renders from a report.
for (const [name, text] of [
  ['the skill', SKILL],
  ['the Codex reference', CODEX_DECISIONS],
]) {
  test(`${name}: the handoff_review_add shape is the rendered one`, () => {
    const item = reviewItemOf(PLACEHOLDER_ENTRY, 'board', 'English');
    const body = text.match(/body="""([\s\S]*?)"""\)/);
    assert.ok(body, 'the body must be given as a triple-quoted block');
    assert.equal(body[1], item.body);
    for (const argument of [
      `title="${item.title}"`,
      `category="${item.category}"`,
      `item_type="${item.item_type}"`,
      `task_id="${item.task_id}"`,
      `recommended="${item.recommended}"`,
      'provisional=true',
    ]) {
      assert.ok(text.includes(argument), argument);
    }
    for (const word of Object.values(ITEM_WORDS.Japanese)) assert.ok(text.includes(word), word);
  });
}

test('the manager files the item the workflow rendered', () => {
  const s = section(SKILL, '## 4. board');
  assert.match(s, /`review_item`[^.]*as it is/);
  assert.match(s, /`review_item_missing`/);
  assert.match(s, /without `recommended` and `provisional`/);
  assert.match(section(SESSION_LOOP, '#### Design decisions of the reports'), /`review_item`/);
  assert.match(section(SESSION_LOOP, '### 6. Process results and close tasks'), /\| `design_decisions` \|[^|]*\|[^|]*`review_item/);
});

test('a decision found while planning is filed in the same shape', () => {
  assert.match(section(SKILL, '## 4. board'), /found while planning[^.]*same shape/i);
});

// --- commits ---

test('a commit holds several decisions only for files they share, each item naming its own part', () => {
  for (const s of [section(SKILL, '## 4. board'), section(CODEX_DECISIONS, '## Filing (Manager only)')]) {
    assert.match(s, /only the files that hold more than one decision/i);
    assert.match(s, /every item[^.]*names its own[^.]*before the commit/i);
    assert.match(s, /handoff_review_update/);
  }
});
