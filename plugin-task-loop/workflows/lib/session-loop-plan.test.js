// Contract check for a plan run of the session loop: how session-loop enters it,
// what the `session-loop-plan` skill does in one pass, when it stops, that the
// approval of pushing and publishing is unchanged, and that the Codex version and
// the handoff skill say the same.
//
// The procedure is prose an agent follows, so this pins the wording the behaviour
// depends on and ties the names it uses to the Rust sources. It does not execute
// the manager.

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

const SESSION_LOOP = read(PLUGIN, 'commands', 'session-loop.md');
const SKILL = read(PLUGIN, 'skills', 'session-loop-plan', 'SKILL.md');
const CODEX_SKILL = read(CODEX, 'SKILL.md');
const CODEX_PLAN = read(CODEX, 'references', 'plan-run.md');
const TOOLS = read(REPO, 'src', 'mcp', 'tools.rs');
const NEXT = read(REPO, 'src', 'roadmap', 'next.rs');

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

/** The states `next` can answer with, as the server spells them. */
const STATES = [
  'ready',
  'merge_needed',
  'approval_needed',
  'waiting',
  'blocked',
  'discovered',
  'complete',
  'closed',
  'no_plan',
];

/** A lease long enough for a session of work, in seconds. */
const LEASE_TTL_SECONDS = 7200;

test('the states the procedure names are the states of the server', () => {
  const variants = NEXT.match(/#\[serde\(rename_all = "snake_case"\)\]\npub enum State \{([^}]*)\}/);
  assert.ok(variants, 'next.rs must declare the snake_case State enum');
  const spelled = variants[1]
    .split(',')
    .map((v) => v.trim())
    .filter(Boolean)
    .map((v) => v.replace(/(?<=.)([A-Z])/g, '_$1').toLowerCase());
  assert.deepEqual(spelled, STATES);
});

// --- entry ---

test('session-loop takes a plan selector and names the skill that runs a plan', () => {
  assert.match(SESSION_LOOP, /^argument-hint: .*plan: <selector>/m);
  const step1 = section(SESSION_LOOP, '### 1. Fetch tasks and split into sessions');
  assert.match(step1, /`plan: <selector>`/);
  assert.match(step1, /Skill\(handoff-task-loop:session-loop-plan\)/);
  // No argument: the plan decides when there is one, else the loop is what it was.
  assert.match(step1, /`handoff_roadmap\(action="next"\)` without `selector`/);
  assert.match(step1, /`no_plan`[^|.]*task run/);
  assert.match(step1, /task ids[^|]*\|[^|]*task run/i);
  assert.match(step1, /`plan:`[^.]*`no_plan`[^.]*stop/i);
});

test('a task run keeps fetching and planning as before', () => {
  const step1 = section(SESSION_LOOP, '### 1. Fetch tasks and split into sessions');
  assert.match(step1, /handoff_list_tasks\(ids=\["t75","t78"\], include_descendants=true\)/);
  assert.match(step1, /handoff_list_tasks\(status_filter="todo"\)/);
  assert.match(step1, /\*\*Present the full session plan to the user for approval\*\*/);
});

test('session-loop sends a plan run to the skill at the steps it changes', () => {
  for (const heading of ['### 2e. Consult the roadmap', '### 4b. Mark tasks in_progress', '### 8. Next session']) {
    assert.match(section(SESSION_LOOP, heading), /plan run/i, heading);
  }
  assert.match(section(SESSION_LOOP, '## Goal (stop condition)'), /plan run/i);
  assert.match(section(SESSION_LOOP, '## Task selector (argument parsing)'), /`plan: <selector>`/);
});

test('the plan profile setting is the configured default of a plan run', () => {
  assert.match(section(SESSION_LOOP, '#### Where the profile comes from'), /plan run[^.]*`settings`[^.]*`profile`/);
});

test('the skill has the frontmatter the harness needs', () => {
  assert.match(SKILL, /^---\nname: session-loop-plan\ndescription: \S/);
});

// --- one pass ---

test('the selector is passed once and the scope is recorded', () => {
  const s = section(SKILL, '## 2. Get the work');
  assert.match(s, /handoff_roadmap\(action="next", selector="<selector>"\)/);
  // The prose sentence: the code block's comment alone must not satisfy this.
  assert.match(s, /The selector is passed on the first call only,/);
  assert.match(s, /`ambiguous: true`[^.]*ask the user/);
  assert.match(s, /plan_scope=\[\{doc_id, items\}\]/);
  assert.match(s, /never moves to another plan/);
});

for (const [name, text, heading] of [
  ['Claude Code', SKILL, '## 2. Get the work'],
  ['Codex', CODEX_PLAN, '## 2. Get the work'],
]) {
  test(`${name}: a first answer that is not ready runs nothing`, () => {
    assert.match(section(text, heading), /`state` is not `ready`[^.]*section 10/);
  });

  test(`${name}: a later answer wider than the loop's scope ends the loop`, () => {
    assert.match(section(text, heading), /plan or item outside it[^.]*stop/);
  });
}

test('truncated guidance is read in full before any work', () => {
  const s = section(SKILL, '## 2. Get the work');
  assert.match(s, /`truncated_sections: \[\{section, doc_id, seq\}\]`/);
  assert.match(s, /handoff_doc_get\(doc_id=[^)]*format="section"/);
  assert.match(s, /before (planning|any)/i);
  for (const kind of ['rules', 'decisions', 'stop', 'done']) assert.ok(s.includes(`\`${kind}\``), kind);
});

test('a session left open is offered, and the empty one is closed after taking it over', () => {
  const s = section(SKILL, '## 1. Take over a session that was left open');
  assert.match(s, /`adoptable_sessions`/);
  assert.match(s, /ask the user/i);
  assert.match(s, /adopt=true/);
  assert.match(s, /handoff_save_context\(session_id="<the session opened in Step 0>"/);
});

test('plan items without tasks are split before the batch', () => {
  const s = section(SKILL, '## 4. Make the tasks of the item that is up');
  assert.match(s, /`unlinked_items`/);
  assert.match(s, /`before_batch: true`/);
  assert.match(s, /handoff_trace_tasks\(mode="propose", plan_item="<item id>"\)/);
  assert.match(s, /handoff_trace_scaffold\(items=/);
  for (const field of ['notes', 'done_criteria', 'scope_paths', 'requirement_ids', 'plan_items']) {
    assert.ok(s.includes(`\`${field}\``), field);
  }
  assert.match(s, /`outside_tasks`/);
  assert.match(s, /`needs_detail: true`/);
  assert.match(s, /call `next` again/i);
});

test('one session works one track of the answer', () => {
  const s = section(SKILL, '## 5. The tasks of this session');
  assert.match(s, /`suggested_track`/);
  assert.match(s, /`tracks\.<track>\.resume`[^)]*\)[^`]*`\.batch`/);
  assert.match(s, /`MAX_TASKS_PER_SESSION`/);
});

test('issues waiting for triage are offered do, later or drop', () => {
  const s = section(SKILL, '## 5. The tasks of this session');
  assert.match(s, /`discovered`/);
  assert.match(s, /`blocks`[^.]*first/);
  assert.match(s, /remove the `triage` label/);
  assert.match(s, /plan_approval_add=\["<id>"\]/);
  assert.match(s, /`skipped`/);
});

test('the three places that later procedures fill are marked by their headings', () => {
  for (const heading of ['## 3. Plan settings', '## Tracks', '## Design decisions']) {
    assert.ok(SKILL.includes(`\n${heading}`), heading);
  }
  const settings = section(SKILL, '## 3. Plan settings');
  assert.match(settings, /`confirmed: true`[^.]*only/i);
});

// --- approval ---

test('approval follows approval.batch_covered and is recorded only on an answer', () => {
  const s = section(SKILL, '## 6. Approval');
  assert.match(s, /`batch_covered` is true/);
  assert.match(s, /without asking/);
  assert.match(s, /`unapproved_task_ids`/);
  assert.match(s, /do not wait/i);
  assert.match(s, /`batch_covered` is false/);
  assert.match(s, /`per_session`[^.]*every batch/);
  assert.match(s, /plan_approval="record"/);
  assert.match(s, /`per_plan`/);
  assert.match(s, /only (on|after) the user's (answer|reply)/i);
});

test('the approval rule of a plan run replaces the approval at the end of Step 2', () => {
  assert.match(section(SKILL, '## 6. Approval'), /takes the place of[^.]*Step 2 \(item 7\)/);
});

test('a plan approval never covers pushing, publishing or destructive work', () => {
  const s = section(SKILL, '## 6. Approval');
  for (const op of ['push', 'tags', 'publishing', 'deploy', 'migration', 'destructive']) {
    assert.ok(s.includes(op), `${op} must be named`);
  }
  assert.match(s, /their own approval[^.]*as before/);
  // The rule of the command itself is unchanged.
  assert.match(SESSION_LOOP, /^- \*\*Do not push\.\*\* Stop at commit\.$/m);
});

// --- claim, track, go on or stop ---

test('tasks are claimed with a long lease and the claim is renewed between stages', () => {
  const s = section(SKILL, '## 7. Claim the tasks');
  assert.ok(s.includes(`handoff_claim_task(task_id="<id>", lease_ttl=${LEASE_TTL_SECONDS})`));
  assert.ok(TOOLS.includes('"lease_ttl"'));
  assert.match(s, /handoff_update_task\(task=\{id: "<id>", status: "in_progress"\}\)/);
  assert.match(s, /implementation, verification and review/);
});

// A claim accepts a task without an estimate, the renewal (an update) does not.
test('a task without an estimate gets one when it is claimed, so that the renewal is accepted', () => {
  for (const text of [SKILL, CODEX_PLAN]) {
    assert.match(section(text, '## 7. Claim the tasks'), /`schedule\.estimate_hours`[^.]*(rejected|refused)/);
  }
});

test('the track is recorded and next is asked before the session is closed', () => {
  const s = section(SKILL, '## 9. Record the track and ask what is next');
  assert.ok(s.indexOf('track=') < s.indexOf('handoff_roadmap(action="next")'), s);
  assert.match(s, /before (closing|Step 7)/i);
});

test('every state says whether the loop goes on, and repeating work stops it', () => {
  const s = section(SKILL, '## 10. Go on or stop');
  for (const state of STATES) assert.ok(s.includes(`\`${state}\``), `${state} must be decided`);
  assert.match(s, /stop[^.]*same `resume` and `batch`[^.]*no task changed status/i);
  assert.match(s, /another plan/);
});

// --- the handoff skill ---

for (const root of ['skills', join('plugin', 'skills')]) {
  test(`${root}: the handoff skill triggers on a request to continue the plan`, () => {
    const skill = read(REPO, root, 'handoff', 'SKILL.md');
    const description = skill.match(/^description: (.*)$/m)[1];
    for (const trigger of ['continue the plan', 'continue the roadmap', '計画の続き', 'ロードマップの続き']) {
      assert.ok(description.includes(trigger), `trigger ${trigger}`);
    }
    assert.ok(skill.includes('references/continue-plan.md'));
  });

  test(`${root}: the reference passes only the words that name the plan`, () => {
    const text = flat(read(REPO, root, 'handoff', 'references', 'continue-plan.md'));
    assert.match(text, /「P0計画の続きを実施して」[^.]*`P0`/);
    assert.match(text, /`plan: P0`/);
    assert.match(text, /\$handoff-session-loop/);
    assert.match(text, /`handoff_roadmap\(action="next", selector="P0"\)`/);
  });
}

// --- the Codex version keeps the same rules ---

test('the Codex loop reads its plan reference for a plan run', () => {
  const f = flat(CODEX_SKILL);
  assert.match(f, /`references\/plan-run\.md`/);
  assert.match(f, /`plan: <selector>`/);
});

test('the Codex plan run states the same rules as the Claude Code one', () => {
  const codex = flat(CODEX_PLAN);
  const claude = flat(SKILL);
  const shared = [
    'handoff_roadmap(action="next"',
    'truncated_sections',
    'plan_scope',
    'adoptable_sessions',
    'unlinked_items',
    'before_batch',
    'suggested_track',
    'approval.valid',
    'unapproved_task_ids',
    'plan_approval="record"',
    'plan_approval_add',
    `lease_ttl=${LEASE_TTL_SECONDS}`,
    'track=',
    'push',
    'publishing',
    ...STATES.map((s) => `\`${s}\``),
  ];
  for (const needle of shared) {
    assert.ok(claude.includes(needle), `Claude Code: ${needle}`);
    assert.ok(codex.includes(needle), `Codex: ${needle}`);
  }
});

/** Rules both versions state, each in the section of the same heading. */
const SECTION_RULES = [
  ['## 2. Get the work', 'warnings are shown', /`warnings`: show them/i],
  [
    '## 2. Get the work',
    'an ambiguous session is named on every call',
    /`ROADMAP_SESSION_AMBIGUOUS`: pass `session_id` on every call/,
  ],
  [
    '## 2. Get the work',
    'a batch follows the plan that holds its items',
    /With several plans in the scope, a batch follows the settings and guidance of the plan that holds its items/,
  ],
  [
    '## 2. Get the work',
    'the selector is not repeated',
    /selector[^.]*first call( of the loop)? only|only[^.]*first call/i,
  ],
  [
    '## 2. Get the work',
    'a selector that finds nothing closes the session',
    /`(state: ")?no_plan"?` for a `plan:` selector[^.]*close the session[^.]*stop/i,
  ],
  [
    '## 2. Get the work',
    'stop conditions are checked before each session and task',
    /before each session and each task[^.]*stop and ask the user/i,
  ],
  [
    '## 4. Make the tasks of the item that is up',
    'other empty items wait',
    /Leave items without `before_batch` alone/,
  ],
  ['## 5. The tasks of this session', 'queued work is not pulled in', /not add tasks from `queued`/i],
  ['## 5. The tasks of this session', 'the order is the server\'s', /not reorder/i],
  [
    '## 6. Approval',
    'a note is not an approval',
    /earlier session's note or a document is not an approval/i,
  ],
  ['## 6. Approval', 'the approval covers the commit', /running the listed tasks and committing them/],
  ['## 10. Go on or stop', 'a triaged issue resumes the loop', /"do it", call `next` again/],
];

for (const [name, text] of [
  ['Claude Code', SKILL],
  ['Codex', CODEX_PLAN],
]) {
  test(`${name}: every shared rule of a plan run is stated in its section`, () => {
    const missing = SECTION_RULES.filter(([heading, , pattern]) => !pattern.test(section(text, heading)));
    assert.deepEqual(
      missing.map(([heading, rule]) => `${heading}: ${rule}`),
      [],
    );
  });

  // What each track mode does is pinned by session-loop-tracks.test.js.
  test(`${name}: every track mode is described and design questions still asked`, () => {
    const f = flat(text);
    for (const mode of ['alternate', 'agents', 'worktree']) assert.ok(f.includes(`| \`${mode}\``), mode);
    assert.match(f, /valid approval[^.]*does not answer/i);
  });
}

test('the Codex version stays independent of the Claude Code files', () => {
  for (const text of [CODEX_SKILL, CODEX_PLAN]) {
    assert.doesNotMatch(text, /session-execute|Skill\(|AskUserQuestion/);
  }
});

test('the session plan is written to the user right before the launch, also without a question', () => {
  const step = section(SESSION_LOOP, '### 5. Launch Workflow');
  const rule = step.indexOf('**Show the session plan first, as text in the same message as the `Workflow()` call.**');
  assert.ok(rule !== -1, 'Step 5 must require the plan');
  assert.ok(rule < step.indexOf('```javascript'), 'before the Workflow example');
  assert.match(flat(step), /also when the user said to go on without asking: that saves the question, not the plan/);
  assert.match(flat(step), /Pass the same text as `session_plan`: the workflow does not start without it/);
  assert.ok(step.includes("session_plan: 'Session plan"), 'the example passes it');
  for (const line of ['Tasks:', 'Side by side:', 'Merged into:', 'Not in this session:']) {
    assert.ok(step.includes(`- ${line}`), line);
  }
  assert.match(step, /<the decision block of design-decisions section 1: all four lines>/);
  assert.match(
    flat(section(SKILL, '## 6. Approval')),
    /write the session plan to the user, decision block included .* Neither an approval nor "do not ask me" is a reason to leave the plan out/,
  );
});

test('a request to move a progress file to a plan leads to its procedure', () => {
  assert.match(flat(SKILL), /Moving a hand-written progress file to a plan\*\* .*follow its `references\/plan-migration\.md` before you save the plan/);
  assert.match(flat(CODEX_PLAN), /Moving a hand-written progress file to a plan .*follow `plan-migration\.md` of the `handoff` skill before you save the plan/);
  assert.match(read(REPO, 'skills', 'handoff', 'SKILL.md').split('\n---')[0], /move this progress file to a plan/);
});
