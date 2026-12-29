// Design decisions in session-execute: the mode handed to the developers, the
// decisions their reports carry, and what the tester, the reviewer, the closer
// and the manager are told about them.
//
// The first part tests lib/design-decisions.js on its own; the second drives the
// shipped workflow script with stubbed agents.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

import {
  DECISION_MODES,
  DEFAULT_DECISION_MODE,
  resolveDecisionMode,
  extractDesignDecisions,
  mergeDesignDecisions,
  isWaitingDecision,
  designDecisionWarnings,
  buildDecisionSection,
  reviewItemOf,
  missingItemParts,
  withReviewItems,
  reviewItemWarnings,
  DECISION_ITEM_CATEGORY,
  ITEM_WORDS,
} from './design-decisions.js';
import { runWorkflow, attemptWorkflow, argsFor } from './elite-compat-fixture.js';
import { eliteReportFor } from './elite-report-fixture.js';

const entry = (over = {}) => ({
  task_id: 't1',
  title: 'Sort order of the list',
  options: [
    { label: 'Option A: by name', pros: 'stable', cons: 'slow to find new ones' },
    { label: 'Option B: by date', pros: 'new first', cons: 'moves around' },
  ],
  recommended: 'Option A: by name',
  switch_cost: 'one comparator, 0.5h',
  files: ['src/list.js'],
  implemented: true,
  stop: false,
  ...over,
});

const section = (entries) => `### Design decisions\n\`\`\`json\n${JSON.stringify(entries, null, 2)}\n\`\`\``;
const report = (entries, id = 't1') =>
  `## dev result: ${id} Title\n\n**status**: done\n\n${section(entries)}\n\n### Discovered issues\n- None`;

// ---------------- the mode ----------------

test('the two modes are board and ask, and board is what nothing means', () => {
  assert.deepEqual([...DECISION_MODES], ['board', 'ask']);
  assert.equal(DEFAULT_DECISION_MODE, 'board');
  for (const unset of [undefined, null, '']) assert.equal(resolveDecisionMode(unset), 'board');
  assert.equal(resolveDecisionMode('ask'), 'ask');
  assert.equal(resolveDecisionMode('board'), 'board');
});

test('an unknown mode is an error that names the valid ones', () => {
  for (const bad of ['bord', 'Ask', 'auto', 1, {}]) {
    assert.throws(() => resolveDecisionMode(bad), /decision_mode.*board, ask/s, String(bad));
  }
});

// ---------------- the developer section ----------------

const STOP_WORDS = [
  /push/i,
  /publishing/i,
  /irreversible delet/i,
  /data migration/i,
  /costs? or contracts?/i,
  /baseline the user approved/i,
  /default branch/i,
  /`stop` section/,
];

test('both modes tell the developer what never goes on with a recommendation', () => {
  for (const mode of DECISION_MODES) {
    const text = buildDecisionSection(mode, []);
    for (const word of STOP_WORDS) assert.match(text, word, `${mode}: ${word}`);
    assert.match(text, /"stop": true/);
    assert.match(text, /### Design decisions/);
    assert.match(text, /handoff_review_add/);
  }
});

test('board implements the recommendation, ask leaves it unimplemented', () => {
  assert.match(buildDecisionSection('board', []), /decision_mode: board/);
  assert.match(buildDecisionSection('board', []), /implement the option you recommend/i);
  assert.match(buildDecisionSection('ask', []), /decision_mode: ask/);
  assert.match(buildDecisionSection('ask', []), /do not implement the part that depends on it/i);
  assert.doesNotMatch(buildDecisionSection('ask', []), /implement the option you recommend/i);
});

test('a rework prompt repeats what was already reported', () => {
  const text = buildDecisionSection('board', [entry({ implemented: false, stop: true, title: 'Publish it' })]);
  assert.match(text, /Publish it/);
});

// ---------------- reading the reports ----------------

test('the entries of a report are read with every field', () => {
  const got = extractDesignDecisions([report([entry()])], [['t1']]);
  assert.deepEqual(got.problems, []);
  assert.deepEqual(got.decisions, [entry()]);
});

test('"None" and a report without the section carry no decision and no problem', () => {
  for (const text of ['### Design decisions\n- None', '### Design decisions\nNone\n', 'developer report', '']) {
    assert.deepEqual(extractDesignDecisions([text], [['t1']]), { decisions: [], problems: [] }, text);
  }
});

test('a section that cannot be read is a problem, never silently dropped', () => {
  for (const body of ['```json\n[{"title": \n```', 'we picked option A', '```json\n[{"options": []}]\n```', '']) {
    const got = extractDesignDecisions([`### Design decisions\n${body}\n\n### Wiring\n- x`], [['t1']]);
    assert.equal(got.decisions.length, 0, body);
    assert.equal(got.problems.length, 1, body);
    assert.match(got.problems[0], /t1/, body);
  }
});

test('the section ends at the next heading of its level', () => {
  const text = `${section([entry()])}\n\n### Discovered issues\n- [bug] not a decision`;
  assert.equal(extractDesignDecisions([text], [['t1']]).decisions.length, 1);
});

test('an unclosed code fence earlier in the report does not hide the section', () => {
  const text = `### Test evidence (TDD)\n\`\`\`\n1 passed\n\n${section([entry()])}`;
  const got = extractDesignDecisions([text], [['t1']]);
  assert.deepEqual(got.decisions, [entry()]);
});

test('"(none)" and "N/A" say there is nothing', () => {
  for (const body of ['(none)', '- N/A', '該当なし']) {
    const got = extractDesignDecisions([`### Design decisions\n${body}`], [['t1']]);
    assert.deepEqual(got, { decisions: [], problems: [] }, body);
  }
});

test('a heading that nearly is the section is a problem, never passed over', () => {
  for (const heading of [
    '### Design decisions:',
    '### Design decisions (t1)',
    '#### Design decisions',
    '## Design decisions',
    '### design_decisions',
    '### 設計判断',
    '**Design decisions**',
    '**Design decisions:** none',
    '**設計判断**（t1）',
    'Design decisions:',
  ]) {
    const got = extractDesignDecisions([`## dev result: t1 Title\n\n${heading}\nI chose option A`], [['t1']]);
    assert.equal(got.decisions.length, 0, heading);
    assert.equal(got.problems.length, 1, heading);
    assert.match(got.problems[0], /t1/, heading);
    assert.ok(got.problems[0].includes(heading), heading);
  }
});

test('a title or a sentence that only mentions design decisions is not a heading', () => {
  const text = [
    '## dev result: t1 [skill] 設計判断を起票する / file design decisions',
    '**summary**: the design decisions are filed by the manager',
    'Design decisions are reported below.',
    '- **[bug] design decisions dropped** / details',
    section([entry()]),
  ].join('\n\n');
  const got = extractDesignDecisions([text], [['t1']]);
  assert.deepEqual(got, { decisions: [entry()], problems: [] });
});

test('"None" followed by anything else is a problem', () => {
  for (const body of [
    'None of these were in the spec: I chose the sort order by name',
    '- None\nI went with option A for the sort order',
    'None — but I picked option A',
    '```json\n[]\n```\nI went with option A',
    'Nothing open:\n```json\n[]\n```',
    '```json\n[]\n```\n```json\nnot json\n```',
  ]) {
    const got = extractDesignDecisions([`### Design decisions\n${body}\n\n### Wiring\n- x`], [['t1']]);
    assert.equal(got.decisions.length, 0, body);
    assert.equal(got.problems.length, 1, body);
  }
});

test('punctuation and a separator line after "None" or an empty list are not text', () => {
  for (const body of ['- None.', 'なし。', '**None**', '- None\n\n---', '```json\n[]\n```\n\n---']) {
    const got = extractDesignDecisions([`### Design decisions\n${body}`], [['t1']]);
    assert.deepEqual(got, { decisions: [], problems: [] }, body);
  }
});

test('text left beside the JSON is reported, and the entries are still read', () => {
  const block = `\`\`\`json\n${JSON.stringify([entry()])}\n\`\`\``;
  for (const [body, excerpt] of [
    [`${block}\nAlso: I kept the old page size.`, 'Also: I kept the old page size.'],
    [`I also chose the date format.\n${block}`, 'I also chose the date format.'],
    [`${block}\n- None`, 'None'],
    [`${block}\n\`\`\`js\nconst pageSize = 20;\n\`\`\``, 'const pageSize = 20;'],
  ]) {
    const got = extractDesignDecisions([`### Design decisions\n${body}\n\n### Wiring\n- x`], [['t1']]);
    assert.deepEqual(got.decisions, [entry()], body);
    assert.equal(got.problems.length, 1, body);
    assert.match(got.problems[0], /t1/, body);
    assert.match(got.problems[0], /outside its JSON/, body);
    assert.ok(got.problems[0].includes(excerpt), `${excerpt}: ${got.problems[0]}`);
  }
});

test('blank lines, a separator and a bare list mark beside the JSON are not text', () => {
  const block = `\`\`\`json\n${JSON.stringify([entry()])}\n\`\`\``;
  for (const body of [block, `\n${block}\n\n---\n`, `-\n${block}\n.`]) {
    const got = extractDesignDecisions([`### Design decisions\n${body}`], [['t1']]);
    assert.deepEqual(got, { decisions: [entry()], problems: [] }, body);
  }
});

test('a long text beside the JSON is cut to an excerpt', () => {
  const block = `\`\`\`json\n${JSON.stringify([entry()])}\n\`\`\``;
  const got = extractDesignDecisions([`### Design decisions\n${block}\n${'word '.repeat(100)}`], [['t1']]);
  assert.ok(got.problems[0].length < 300, got.problems[0]);
  assert.match(got.problems[0], /…/);
});

test('every code block of the section is read', () => {
  const block = (list) => `\`\`\`json\n${JSON.stringify(list)}\n\`\`\``;
  const text = `### Design decisions\n${block([])}\n${block([entry()])}\n${block([entry({ title: 'Page size' })])}`;
  const got = extractDesignDecisions([text], [['t1']]);
  assert.deepEqual(got.problems, []);
  assert.deepEqual(
    got.decisions.map((d) => d.title),
    ['Sort order of the list', 'Page size'],
  );
});

test('a missing task id is taken from the only task, or from the dev result block', () => {
  const bare = entry();
  delete bare.task_id;
  assert.equal(extractDesignDecisions([report([bare])], [['t1']]).decisions[0].task_id, 't1');

  const two = `${report([bare], 't1')}\n\n${report([{ ...bare, title: 'Other' }], 't2')}`;
  assert.deepEqual(
    extractDesignDecisions([two], [['t1', 't2']]).decisions.map((d) => d.task_id),
    ['t1', 't2'],
  );

  const unplaced = extractDesignDecisions([section([bare])], [['t1', 't2']]);
  assert.equal(unplaced.decisions[0].task_id, null);
  assert.equal(unplaced.problems.length, 1);
});

test('a bundled assignment keeps the id of the underlying task', () => {
  const got = extractDesignDecisions([report([entry({ task_id: 't2' })], 't1+t2')], [['t1+t2']]);
  assert.equal(got.decisions[0].task_id, 't2');
  assert.deepEqual(got.problems, []);
});

test('a later report of the same decision replaces the earlier one, others are kept', () => {
  const first = [entry(), entry({ title: 'Colour' })];
  const later = [entry({ recommended: 'Option B: by date' })];
  const merged = mergeDesignDecisions(first, later);
  assert.equal(merged.length, 2);
  assert.equal(merged.find((d) => d.title === 'Colour').recommended, 'Option A: by name');
  assert.equal(merged.find((d) => d.title !== 'Colour').recommended, 'Option B: by date');
});

// ---------------- waiting and violations ----------------

test('a decision waits when it is on the stop list, or under ask', () => {
  assert.equal(isWaitingDecision(entry({ implemented: false, stop: true }), 'board'), true);
  assert.equal(isWaitingDecision(entry({ implemented: false }), 'ask'), true);
  // Under board an unimplemented decision that is not on the stop list is not a wait.
  assert.equal(isWaitingDecision(entry({ implemented: false }), 'board'), false);
  assert.equal(isWaitingDecision(entry(), 'board'), false);
});

test('going on where the rules forbid it is warned about', () => {
  const pushed = designDecisionWarnings([entry({ stop: true, title: 'Publish' })], 'board');
  assert.equal(pushed.length, 1);
  assert.match(pushed[0], /^design_decisions: .*t1.*Publish.*stop list/);

  const asked = designDecisionWarnings([entry()], 'ask');
  assert.equal(asked.length, 1);
  assert.match(asked[0], /^design_decisions: .*ask/);

  assert.deepEqual(designDecisionWarnings([entry()], 'board'), []);
  assert.deepEqual(designDecisionWarnings([entry({ implemented: false, stop: true })], 'board'), []);
});

// ---------------- the item to file ----------------

// The same cases are given to the real binary by tests/integration/review_recommended_e2e.rs.
const ITEM_CASES = JSON.parse(
  readFileSync(new URL('../../../tests/fixtures/design_decisions/review_items.json', import.meta.url), 'utf8'),
);

for (const { name, language, mode, entry: given, args } of ITEM_CASES) {
  test(`review item: ${name}`, () => {
    const [decision] = extractDesignDecisions([section([given])], [[given.task_id]]).decisions;
    assert.deepEqual(missingItemParts(decision, mode), []);
    assert.deepEqual(reviewItemOf(decision, mode, language), args);
  });
}

test('the category of the item is the design decision category of a default board', () => {
  assert.equal(DECISION_ITEM_CATEGORY, '設計判断');
});

test('a language without its own words gets the English ones', () => {
  assert.deepEqual(reviewItemOf(entry(), 'board', 'French'), reviewItemOf(entry(), 'board', 'English'));
});

test('a short recommendation names the one option that starts with it', () => {
  const item = reviewItemOf(entry({ recommended: 'Option B' }), 'board', 'English');
  assert.equal(item.recommended, 'Option B: by date (recommended; the work goes on with this)');
  assert.match(item.body, /\n- \[ \] Option B: by date \(recommended[^\n]*\n- \[ \] Option A: by name\n/);
});

const [OPTION_A, OPTION_B] = entry().options;

test('a mark already written into a label is not repeated', () => {
  for (const [label, language] of [
    ['By name (recommended)', 'English'],
    ['By name (recommended; the work goes on with this)', 'English'],
    ['By name (推奨。この方式で進めます)', 'Japanese'],
    ['By name （推奨）', 'Japanese'],
  ]) {
    const marked = entry({ options: [{ ...OPTION_A, label }, OPTION_B], recommended: label });
    const item = reviewItemOf(marked, 'board', language);
    assert.equal(item.recommended, `By name (${ITEM_WORDS[language].inUse})`, label);
    assert.match(item.body, /\*\*By name\*\*: /, label);
  }
  // A note that only begins with the word belongs to the label.
  const vendor = 'By name (recommended by the vendor)';
  const item = reviewItemOf(entry({ options: [{ ...OPTION_A, label: vendor }, OPTION_B], recommended: vendor }), 'board');
  assert.ok(item.recommended.startsWith(`${vendor} (`), item.recommended);
});

test('only what the manager has to file has an item', () => {
  // board: what was implemented, and a stop-list operation that waits.
  assert.notEqual(reviewItemOf(entry(), 'board', 'English'), null);
  assert.notEqual(reviewItemOf(entry({ implemented: false, stop: true }), 'board', 'English'), null);
  // Not filed: asked under ask, chosen again, or not to be committed at all.
  for (const [over, mode] of [
    [{ implemented: false }, 'ask'],
    [{ implemented: true }, 'ask'],
    [{ implemented: false }, 'board'],
    [{ implemented: true, stop: true }, 'board'],
    [{ implemented: null }, 'board'],
  ]) {
    assert.equal(reviewItemOf(entry(over), mode, 'English'), null, `${mode} ${JSON.stringify(over)}`);
    assert.deepEqual(missingItemParts(entry(over), mode), []);
  }
});

for (const [what, over, named] of [
  ['no options', { options: [] }, /two or more options/],
  ['a single option', { options: [OPTION_A] }, /two or more options/],
  ['no pros', { options: [OPTION_A, { ...OPTION_B, pros: '' }] }, /pros of "Option B: by date"/],
  ['no cons', { options: [{ label: OPTION_A.label, pros: 'x' }, OPTION_B] }, /cons of "Option A: by name"/],
  ['an option without a label', { options: [OPTION_A, OPTION_B, { pros: 'x', cons: 'y' }] }, /label of option 3/],
  ['two options with one label', { options: [OPTION_A, OPTION_A] }, /different label/],
  ['no recommendation', { recommended: null }, /recommended/],
  ['a recommendation that is no option', { recommended: 'Option C' }, /recommended/],
  ['a recommendation that names two', { recommended: 'Option' }, /recommended/],
  ['no switch cost', { switch_cost: ' ' }, /switch_cost/],
  ['no files for what was implemented', { files: [] }, /files/],
  ['no task', { task_id: null }, /task_id/],
]) {
  test(`an entry with ${what} has no item to file, and what is missing is named`, () => {
    const decision = entry(over);
    assert.equal(reviewItemOf(decision, 'board', 'English'), null);
    assert.match(missingItemParts(decision, 'board').join('; '), named);
    const [warning, ...rest] = reviewItemWarnings([decision], 'board');
    assert.deepEqual(rest, []);
    assert.match(warning, /^design_decisions: /);
    assert.match(warning, named);
    assert.match(warning, /Sort order of the list/);
  });
}

test('an operation that waits needs no files of its own', () => {
  const waitingOne = entry({ implemented: false, stop: true, files: [] });
  assert.deepEqual(missingItemParts(waitingOne, 'board'), []);
  assert.doesNotMatch(reviewItemOf(waitingOne, 'board', 'English').body, /Files:/);
});

test('each decision is returned with its item, or with what it lacks', () => {
  const incomplete = entry({ title: 'Page size', options: [] });
  const [ready, lacking] = withReviewItems([entry(), incomplete], 'board', 'English');
  assert.deepEqual(ready, { ...entry(), review_item: reviewItemOf(entry(), 'board', 'English') });
  assert.equal(lacking.review_item, null);
  assert.deepEqual(lacking.review_item_missing, missingItemParts(incomplete, 'board'));
  assert.deepEqual(reviewItemWarnings([entry()], 'board'), []);
});

test('the developer is asked for everything the item needs', () => {
  const text = buildDecisionSection('board', []);
  assert.match(text, /"context":/);
  assert.match(text, /every option[^.]*`pros`[^.]*`cons`/i);
  assert.match(text, /`switch_cost`[^.]*`files`/);
  assert.match(text, /stop[^.]*one option[^.]*not to carry it out/i);
});

// ---------------- the shipped workflow ----------------

const callsOf = (run, stem) => run.calls.filter((c) => c.stem === stem);
/** What the workflow returns for `decisions`: each with its item. */
const returned = (decisions) => withReviewItems(decisions, 'board', 'English');
const waiting = () => entry({ implemented: false, stop: true, title: 'Publish the package' });
const developerReplies = (first) => ({ stem, label }) =>
  stem === 'session-developer' && label.includes('A') ? first : undefined;

for (const profile of ['express', 'standard', 'full', 'elite']) {
  test(`${profile}: the developers get the mode and the stop list`, async () => {
    for (const mode of DECISION_MODES) {
      const run = await runWorkflow('session-execute', argsFor('session-execute', profile, { session_plan: 'the plan; to change: decision_mode: ask or decision_mode: board', decision_mode: mode }));
      const stem = profile === 'elite' ? 'elite-developer' : 'session-developer';
      const prompt = callsOf(run, stem)[0].prompt;
      assert.match(prompt, new RegExp(`decision_mode: ${mode}`));
      assert.match(prompt, /"stop": true/);
      assert.equal(run.result.decision_mode, mode);
      assert.deepEqual(run.result.design_decisions, []);
    }
  });
}

test('without the argument the workflow runs as board', async () => {
  const run = await runWorkflow('session-execute', argsFor('session-execute', 'standard'));
  assert.equal(run.result.decision_mode, 'board');
  assert.match(callsOf(run, 'session-developer')[0].prompt, /decision_mode: board/);
});

test('an unknown mode launches no agent and names the valid values', async () => {
  const run = await attemptWorkflow('session-execute', argsFor('session-execute', 'standard', { decision_mode: 'bord' }));
  assert.match(String(run.error), /board, ask/);
  assert.equal(run.calls.length, 0);
});

for (const profile of ['express', 'standard', 'full']) {
  test(`${profile}: the decisions of the reports are returned to the manager`, async () => {
    const run = await runWorkflow('session-execute', argsFor('session-execute', profile), {
      respond: developerReplies(report([entry()])),
    });
    assert.deepEqual(run.result.design_decisions, returned([entry()]));
    assert.deepEqual(run.result.warnings.filter((w) => w.startsWith('design_decisions')), []);
  });
}

for (const profile of ['express', 'standard']) {
  test(`${profile}: the items come back ready to file, in the language of the reports`, async () => {
    const run = await runWorkflow(
      'session-execute',
      argsFor('session-execute', profile, { response_language: 'ja' }),
      { respond: developerReplies(report([entry(), waiting()])) },
    );
    const [provisional, stopped] = run.result.design_decisions;
    assert.equal(provisional.review_item.provisional, true);
    assert.match(provisional.review_item.body, /良い点: stable/);
    assert.match(provisional.review_item.recommended, /推奨。この案で進めています/);
    assert.equal(stopped.review_item.provisional, undefined);
    assert.equal(stopped.review_item.task_id, 't1');
  });
}

test('an entry without pros reaches the manager as a warning', async () => {
  const lacking = entry({ options: [{ label: 'Option A: by name' }, { label: 'Option B: by date' }] });
  const run = await runWorkflow('session-execute', argsFor('session-execute', 'standard'), {
    respond: developerReplies(report([lacking])),
  });
  assert.equal(run.result.design_decisions[0].review_item, null);
  const warnings = run.result.warnings.filter((w) => w.startsWith('design_decisions: '));
  assert.equal(warnings.length, 1, warnings.join('\n'));
  assert.match(warnings[0], /pros of "Option A: by name"/);
});

test('the tester and the reviewer are told what was decided and what waits', async () => {
  const run = await runWorkflow('session-execute', argsFor('session-execute', 'full'), {
    respond: developerReplies(report([entry(), waiting()])),
  });
  for (const stem of ['session-integration-tester', 'session-reviewer']) {
    const prompt = callsOf(run, stem)[0].prompt;
    assert.match(prompt, /## Design decisions reported by the developers/, stem);
    assert.match(prompt, /Sort order of the list/, stem);
    assert.match(prompt, /Publish the package.*waits for the user/, stem);
    assert.match(prompt, /not a finding/, stem);
  }
});

test('the closer leaves a task with a waiting decision in progress', async () => {
  const run = await runWorkflow('session-execute', argsFor('session-execute', 'standard'), {
    respond: developerReplies(report([waiting()])),
  });
  const prompt = callsOf(run, 'session-closer')[0].prompt;
  assert.match(prompt, /## Tasks waiting for a design decision\n- t1: Publish the package/);
  assert.match(prompt, /status_set: "in_progress"/);

  const quiet = await runWorkflow('session-execute', argsFor('session-execute', 'standard'), {
    respond: developerReplies(report([entry()])),
  });
  assert.doesNotMatch(callsOf(quiet, 'session-closer')[0].prompt, /## Tasks waiting for a design decision/);
});

test('a decision of round 1 survives a rework round whose report leaves it out', async () => {
  const run = await runWorkflow('session-execute', argsFor('session-execute', 'standard'), {
    respond: ({ stem, label, launch }) => {
      if (stem === 'session-developer' && label.includes('A')) return launch <= 2 ? report([entry()]) : 'developer report';
      if (stem === 'session-integration-tester' && launch === 1) {
        return {
          verdict: 'FAIL',
          findings: [{ task_id: 't1', severity: 'MAJOR', problem: 'broken' }],
          report: 'tester report',
        };
      }
      return undefined;
    },
  });
  assert.equal(run.result.rounds, 2);
  assert.deepEqual(run.result.design_decisions, returned([entry()]));
  const rework = callsOf(run, 'session-developer').at(-1).prompt;
  assert.match(rework, /Sort order of the list/);
});

test('an unreadable section reaches the manager as a warning', async () => {
  const run = await runWorkflow('session-execute', argsFor('session-execute', 'standard'), {
    respond: developerReplies('### Design decisions\nwe picked option A'),
  });
  assert.equal(run.result.warnings.filter((w) => w.startsWith('design_decisions: ')).length, 1);
});

test('text beside the JSON reaches the manager as a warning, with the decision kept', async () => {
  const run = await runWorkflow('session-execute', argsFor('session-execute', 'standard'), {
    respond: developerReplies(report([entry()]).replace('\n\n### Discovered', '\nAlso chose B.\n\n### Discovered')),
  });
  const warnings = run.result.warnings.filter((w) => w.startsWith('design_decisions: '));
  assert.equal(warnings.length, 1, warnings.join('\n'));
  assert.match(warnings[0], /Also chose B\./);
  assert.deepEqual(run.result.design_decisions, returned([entry()]));
});

test('a stop-list operation reported as carried out reaches the manager as a warning', async () => {
  const run = await runWorkflow('session-execute', argsFor('session-execute', 'standard'), {
    respond: developerReplies(report([entry({ stop: true, title: 'Publish the package' })])),
  });
  const warnings = run.result.warnings.filter((w) => w.startsWith('design_decisions: '));
  assert.equal(warnings.length, 1);
  assert.match(warnings[0], /Publish the package.*stop list/);
});

const eliteReportWith = (t1Entries, t1 = {}) =>
  eliteReportFor(['t1', 't2'], { t1, t2: {} }).replace(
    '### Actual time',
    `${section(t1Entries)}\n\n### Actual time`,
  );

test('elite: a task that waits for an answer is not relaunched for being blocked', async () => {
  const run = await runWorkflow('session-execute', argsFor('session-execute', 'elite'), {
    respond: ({ stem }) =>
      stem === 'elite-developer' ? eliteReportWith([waiting()], { status: 'blocked' }) : undefined,
  });
  assert.equal(callsOf(run, 'elite-developer').length, 1);
  assert.equal(run.result.passed, true);
  assert.deepEqual(run.result.pending_followups, []);
  assert.deepEqual(run.result.design_decisions, returned([waiting()]));
});

test('elite: blocked under board without a stop decision is still an open finding', async () => {
  const run = await runWorkflow('session-execute', argsFor('session-execute', 'elite'), {
    respond: ({ stem }) =>
      stem === 'elite-developer'
        ? eliteReportWith([entry({ implemented: false })], { status: 'blocked' })
        : undefined,
  });
  assert.ok(callsOf(run, 'elite-developer').length > 1);
});
