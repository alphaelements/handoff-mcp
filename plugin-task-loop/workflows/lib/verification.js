// ============================================================
// verification — who runs the checks, and what counts as evidence
// ============================================================
// SINGLE SOURCE OF TRUTH. See lib/verdict-logic.js for why this file is
// mirrored rather than imported: the Workflow runtime rejects import()/require,
// and session-execute.js has a top-level `return` so Node cannot import it.
//
// Edit THIS file, then run `scripts/sync-workflow-inline.sh` to sync.
//
// Everything between the INLINE markers must be self-contained: no imports, no
// runtime globals (agent/phase/parallel/log/args), no module-level mutable state.
// Names are shared with the other blocks of the workflow, so they are specific.

// --- BEGIN INLINE: verification ---

const VERIFICATION_MODES = Object.freeze(['per_developer', 'batched']);
const RED_POLICIES = Object.freeze(['always', 'bugfix_only']);
const SETTING_SOURCES = Object.freeze(['argument', 'config', 'default']);
/** Mutation checks of a whole batched session. */
const MAX_MUTATIONS = 5;
/** Attempts at the same failure before a fixing agent gives it up. */
const MAX_ATTEMPTS = 3;
/** The commands a verifier runs, in the order of its stages. */
const VERIFY_COMMANDS = Object.freeze(['format', 'typecheck', 'lint', 'test_scoped', 'test']);
/** Where a problem was found. */
const CHECK_STAGES = Object.freeze(['format', 'light', 'scoped', 'criteria', 'wiring', 'mutation', 'full', 'e2e', 'review']);
const RUN_STATUSES = Object.freeze(['passed', 'failed', 'timed_out', 'error']);
const RED_OUTCOMES = Object.freeze(['assertion_failed', 'compile_error', 'load_error', 'no_tests', 'passed', 'other']);

const VERIFY_CHECK_ITEM = {
  type: 'object',
  properties: {
    command: { type: 'string', description: 'The `command` of the JSON `verify run` printed' },
    record_id: { type: ['string', 'null'], description: 'The `id` of that JSON; null when there is none' },
    targets: { type: 'array', items: { type: 'string' } },
    status: { type: 'string', enum: [...RUN_STATUSES] },
    test_count: { type: ['integer', 'null'], description: 'Tests the output shows as run; null when it does not say' },
  },
  required: ['command', 'record_id', 'status'],
};

/** What an agent that fixes says it did. The workflow compares it with the files. */
const FIX_PROPERTIES = {
  fixes: {
    type: 'array',
    description: 'Every change you made to a file, also by a formatter or generator you ran outside `verify run`',
    items: {
      type: 'object',
      properties: {
        files: { type: 'array', items: { type: 'string' }, description: 'Paths from the top of the git working tree' },
        reason: { type: 'string' },
        task_ids: { type: 'array', items: { type: 'string' } },
      },
      required: ['files', 'reason'],
    },
  },
  fix_count: { type: 'integer', description: 'How often you fixed something and checked again' },
  test_changes: {
    type: 'array',
    description: 'Every test whose expected value you changed, or that you removed or disabled, whoever wrote it',
    items: {
      type: 'object',
      properties: { file: { type: 'string' }, change: { type: 'string' }, reason: { type: 'string' } },
      required: ['file', 'change', 'reason'],
    },
  },
};

const VERIFY_FIX_SCHEMA = {
  type: 'object',
  properties: {
    report: { type: 'string' },
    checks: { type: 'array', items: VERIFY_CHECK_ITEM, description: 'One entry per recorded run, in the order they ran' },
    ...FIX_PROPERTIES,
    behaviour_changes: {
      type: 'array',
      description: 'Fixes that changed public behaviour or a stored format',
      items: {
        type: 'object',
        properties: { what: { type: 'string' }, reason: { type: 'string' } },
        required: ['what', 'reason'],
      },
    },
    remaining: {
      type: 'array',
      description: 'What is still wrong; empty when everything passes',
      items: {
        type: 'object',
        properties: {
          task_id: { type: 'string', description: 'The task it belongs to, or "*" when you cannot tell' },
          stage: { type: 'string', enum: [...CHECK_STAGES] },
          problem: { type: 'string' },
          location: { type: 'string' },
          tried: { type: 'string' },
        },
        required: ['task_id', 'stage', 'problem'],
      },
    },
    preexisting_failures: {
      type: 'array',
      items: {
        type: 'object',
        properties: { test: { type: 'string' }, evidence: { type: 'string' } },
        required: ['test', 'evidence'],
      },
    },
    mutations_run: { type: 'integer' },
    skipped_mutations: { type: 'array', items: { type: 'string' } },
  },
  required: ['report', 'checks', 'fixes', 'fix_count', 'test_changes', 'behaviour_changes', 'remaining'],
};

const REVIEW_FIX_SCHEMA = {
  type: 'object',
  properties: {
    ...VERIFY_FIX_SCHEMA.properties,
    responses: {
      type: 'array',
      description: 'One entry per finding of the review',
      items: {
        type: 'object',
        properties: {
          finding: { type: 'string' },
          action: { type: 'string', enum: ['fixed', 'rejected'] },
          evidence: { type: 'string', description: 'What shows it: the change and its test, or why the finding is wrong' },
        },
        required: ['finding', 'action', 'evidence'],
      },
    },
  },
  required: [...VERIFY_FIX_SCHEMA.required, 'responses'],
};

const RED_CHECK_SCHEMA = {
  type: 'object',
  properties: {
    report: { type: 'string' },
    checks: { type: 'array', items: VERIFY_CHECK_ITEM },
    red: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          task_id: { type: 'string' },
          outcome: { type: 'string', enum: [...RED_OUTCOMES] },
          record_id: { type: ['string', 'null'] },
          detail: { type: 'string' },
        },
        required: ['task_id', 'outcome', 'record_id'],
      },
    },
    ...FIX_PROPERTIES,
  },
  required: ['report', 'checks', 'red', 'fixes', 'fix_count', 'test_changes'],
};

const CHANGES_PROPERTIES = {
  changes: { type: 'object', description: 'The JSON of `verify changes`, as printed and complete' },
  test_files: { type: 'array', items: { type: 'string' }, description: 'Paths of `changes` that hold tests or expected values only, without mere lists of tests that lost no entry' },
};

const CHANGE_CHECK_SCHEMA = { type: 'object', properties: CHANGES_PROPERTIES, required: ['changes', 'test_files'] };

const FINAL_CHECK_SCHEMA = {
  type: 'object',
  properties: {
    status: { type: 'object', description: 'The JSON of the first `verify status test`, as printed' },
    run: { type: 'object', description: 'The JSON of `verify run test`, only when you ran it' },
    status_after: { type: 'object', description: 'The JSON of the `verify status test` after that run' },
    test_count: { type: ['integer', 'null'], description: 'Tests the output of the record shows; null when it does not say' },
    ...CHANGES_PROPERTIES,
  },
  required: ['status'],
};

const isPlainObject = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);
const isFilled = (value) => typeof value === 'string' && value.trim() !== '';
const taskParts = (id) => String(id).split('+');
function verificationError(message) {
  throw new Error(`session-execute: verification${message}`);
}

/** One `{ value, source }` of `handoff-mcp verify plan`; null when not given. */
function readSetting(value, name, valid, expected) {
  if (value === undefined || value === null) return null;
  if (!isPlainObject(value) || !valid(value.value) || !SETTING_SOURCES.includes(value.source)) {
    verificationError(
      `.${name} must be { value, source } with ${expected} and the source ${SETTING_SOURCES.join(', ')}; got ${JSON.stringify(value)}.`,
    );
  }
  return value;
}

function readCommands(value) {
  if (value === undefined || value === null) return {};
  if (!isPlainObject(value) || Object.values(value).some((v) => typeof v !== 'boolean')) {
    verificationError(`.commands must map command names to true or false; got ${JSON.stringify(value)}.`);
  }
  return value;
}

function readTaskPlans(value) {
  if (value === undefined || value === null) return {};
  if (!isPlainObject(value)) verificationError(`.tasks must map task ids to objects; got ${JSON.stringify(value)}.`);
  for (const [id, entry] of Object.entries(value)) {
    const names = isPlainObject(entry) ? entry.affected_tests : null;
    if (!isPlainObject(entry) || (names !== undefined && !(Array.isArray(names) && names.every((n) => typeof n === 'string')))) {
      verificationError(`.tasks.${id} must be { bug, affected_tests: [names] }; got ${JSON.stringify(entry)}.`);
    }
  }
  return value;
}

/**
 * The effective mode (SPEC-VFY-012) from `args.verification`, the answer of
 * `handoff-mcp verify plan`; null without it. Throws before anything is
 * launched on an unknown value, and when nothing could verify the session.
 * `developers` is the number of assignments, `worktrees` whether each of them
 * works in a git worktree of its own.
 */
function resolveVerification(value, { profile, developers, worktrees }) {
  if (value === undefined || value === null) return null;
  if (!isPlainObject(value)) verificationError(` must be the answer of \`handoff-mcp verify plan\`; got ${JSON.stringify(value)}.`);
  const modes = `the value ${VERIFICATION_MODES.join(', ')}`;
  const mode = readSetting(value.mode, 'mode', (v) => VERIFICATION_MODES.includes(v), modes);
  if (!mode) verificationError(`.mode is missing: it needs ${modes}.`);
  const red = readSetting(value.red, 'red', (v) => RED_POLICIES.includes(v), `the value ${RED_POLICIES.join(', ')}`);
  const commands = readCommands(value.commands);
  const tasks = readTaskPlans(value.tasks);
  const cli = !!value.cli;

  let reason = null;
  let viaWorktrees = false;
  if (mode.value === 'batched') {
    if (profile === 'express' || profile === 'elite') reason = `the ${profile} profile has one agent that implements`;
    else if (!cli) reason = 'the handoff-mcp CLI cannot be used (verification.cli is missing)';
    else if (value.snapshots === false) reason = 'git does not list the files of the project, so nobody could tell what was changed';
    else if (worktrees) {
      reason = 'every developer works in a git worktree of their own';
      viaWorktrees = true;
    } else if (developers <= 1) reason = 'there is only one developer';
  }
  const effective = reason ? 'per_developer' : mode.value;
  const finalCheck = effective === 'batched' || viaWorktrees;
  if (finalCheck && commands.test !== true) {
    verificationError(
      ': mode batched has no way to verify this session, because `[commands] test` is not defined or cannot be used. ' +
        'Define it, or run with the mode per_developer.',
    );
  }
  const redDefault = effective === 'batched' ? 'bugfix_only' : 'always';
  return {
    mode: effective,
    source: mode.source,
    requested: mode.value,
    reason,
    red: red && red.source !== 'default' ? red.value : redDefault,
    redSource: red ? red.source : 'default',
    finalCheck,
    cli,
    commands,
    definitions: isPlainObject(value.definitions) ? value.definitions : {},
    runId: isFilled(value.run_id) ? value.run_id : null,
    tasks,
  };
}

/** `verification` of the workflow result. */
function verificationReport(v) {
  return {
    mode: v.mode,
    source: v.source,
    requested: v.requested,
    reason: v.reason,
    red: v.red,
    red_source: v.redSource,
  };
}

/** The name of the session's snapshot: as `verify snapshot` accepts it. */
function snapshotName(v, sessionId) {
  const name = v.runId || `session-${sessionId}`;
  return name.replace(/[^A-Za-z0-9._-]+/g, '-').replace(/^\.+/, '').slice(0, 100) || 'session';
}

/** How many fixes one launch may make; a bundle such as `t1+t2` is two tasks. */
const fixLimit = (maxRounds, taskIds) => maxRounds * taskIds.reduce((n, id) => n + taskParts(id).length, 0);

/** A bug needs the failing test under either policy. */
function needsRed(v, taskId) {
  return v.red === 'always' || [taskId, ...taskParts(taskId)].some((id) => v.tasks[id] && v.tasks[id].bug === true);
}

/** The tasks of `taskId`, a bundle perhaps, whose failing test has to be seen. */
function redParts(v, taskId) {
  const parts = taskParts(taskId);
  const bugs = parts.filter((id) => v.tasks[id] && v.tasks[id].bug === true);
  return v.red === 'always' || bugs.length === 0 ? parts : bugs;
}

/** `t1+t2 (only t1)` where only a part of a bundle needs its failing test seen. */
function redLabel(v, taskId) {
  const parts = redParts(v, taskId);
  return parts.length < taskParts(taskId).length ? `${taskId} (only ${parts.join(', ')})` : taskId;
}

function affectedLine(v, taskId) {
  const entries = (v.tasks[taskId] ? [taskId] : taskParts(taskId)).map((id) => v.tasks[id] || {});
  const listed = (entry) => entry.affected_tests || [];
  const names = [...new Set(entries.flatMap(listed))].map((n) => n.replace(/\s+/g, ' '));
  if (names.length === 0) return `- ${taskId}: unknown (the whole test suite is never left out)`;
  const more = entries.reduce((n, e) => n + Math.max((e.affected_tests_total || 0) - listed(e).length, 0), 0);
  const unknown = entries.some((e) => listed(e).length === 0) ? '; and unknown ones' : '';
  return `- ${taskId}: ${names.join(', ')}${more > 0 ? ` (and ${more} more)` : ''}${unknown}`;
}

function affectedBlock(v, taskIds) {
  return ['Affected tests (they depend on the code of the task):', ...taskIds.map((id) => affectedLine(v, id))];
}

const definedCommands = (v) => VERIFY_COMMANDS.filter((name) => v.commands[name] === true);

/** The one hint to the recorded runs; '' when the CLI cannot be used or has nothing to run. */
function recordHint(v) {
  const names = v.cli ? definedCommands(v) : [];
  if (names.length === 0) return '';
  return (
    '- Run checks through `handoff-mcp verify run <name>` (`test_scoped` with `--target <target>`), which records them. ' +
    `Defined: ${names.join(', ')}.`
  );
}

/** The developer's section when the developers check their own work. */
function perDeveloperSection(v, taskIds) {
  const red = taskIds.filter((id) => needsRed(v, id));
  const rest = taskIds.filter((id) => !needsRed(v, id));
  return [
    '## Verification',
    'Mode: per_developer. You check your own scope, as your instructions say.',
    recordHint(v),
    ...(v.red === 'bugfix_only'
      ? [
          `- Confirm that the new test fails before you implement only for: ${red.join(', ') || 'none'}. ` +
            `Not for: ${rest.join(', ') || 'none'} (write its tests all the same, and compare them with its done_criteria).`,
        ]
      : []),
    ...affectedBlock(v, taskIds),
  ]
    .filter(Boolean)
    .join('\n');
}

/**
 * `## Verification` of a developer. In batched mode `step` is 'tests' (write the
 * failing tests of `redTaskIds` only) or 'implement'.
 */
function buildDeveloperVerificationSection(v, { taskIds, step, redTaskIds = [], relaunched = false }) {
  if (v.mode !== 'batched') return perDeveloperSection(v, taskIds);
  const red = taskIds.filter((id) => redTaskIds.includes(id)).map((id) => redLabel(v, id));
  const lines = [
    '## Verification',
    'Mode: batched. You run no command that builds, tests, lints, type-checks or formats the code: once every developer ' +
      'has finished, one agent does all of that and fixes what it finds; you are not started again for it. This ' +
      'replaces every instruction to run such a command, in your agent definition, the task instructions and the ' +
      'rules of the project, the gates before completion included.',
    '- Write `left to the tester` where your report asks for the result of a run.',
    '- Under `### Affected tests`, name the tests your change affects, one per line, as a target of the test command.',
    ...(relaunched ? ['- An earlier launch in your role ended without a report. Its edits may be in the tree: read them and go on from there.'] : []),
  ];
  if (step === 'tests') {
    lines.push(
      `- This launch writes tests only. For ${red.join(', ')}: write the tests that show what is wrong or missing, ` +
        'change no production code beyond the stubs the tests need to build, and stop. Leave your other tasks for the next ' +
        'launch. Another agent confirms that each new test fails on an expected value, not on a compile or load error; ' +
        'implementation starts after that.',
    );
  } else {
    if (red.length > 0) {
      lines.push(`- The tests of ${red.join(', ')} are in the tree and were confirmed to fail. Make them pass without weakening them.`);
    }
    lines.push(
      '- Write the tests and the code for every done_criteria line, and report one `met: true` when your code and ' +
        'a test of yours cover it, its evidence ending in `not run: left to the tester`: that agent runs the test.',
    );
  }
  return [...lines, ...affectedBlock(v, taskIds)].join('\n');
}

/** `## Verification` of the tester when the developers check their own work. */
function buildTesterVerificationSection(v, { taskIds }) {
  const rest = taskIds.filter((id) => !needsRed(v, id));
  return [
    '## Verification',
    'Mode: per_developer.',
    recordHint(v),
    ...(v.red === 'bugfix_only' && rest.length > 0
      ? [`- No failing run before the implementation was asked of ${rest.join(', ')}: compare the tests of ${rest.join(', ')} with their done_criteria.`]
      : []),
    ...affectedBlock(v, taskIds),
  ]
    .filter(Boolean)
    .join('\n');
}

const RUN_RULES = 'Run it in the foreground with the longest tool timeout there is';

/** Which commands a verifier has, and how it reports their runs. */
function verifierRules(v) {
  const missing = VERIFY_COMMANDS.filter((name) => v.commands[name] !== true);
  return [
    `Run every check with \`handoff-mcp verify run <name>\`, one at a time. ${RUN_RULES}, and copy \`id\`, \`command\`, \`targets\` ` +
      'and `status` of each JSON into `checks` (`record_id` is the `id`; `test_count` is null when the output does not show it).',
    `Defined: ${definedCommands(v).join(', ')}.`,
    ...(missing.length > 0 ? [`Not defined, so leave them out and name them in your report: ${missing.join(', ')}.`] : []),
  ];
}

const scopedCommand = (v) =>
  v.commands.test_scoped ? '`handoff-mcp verify run test_scoped --target <t>`' : '`handoff-mcp verify run test`';

/** How an agent that verifies may fix, and when it stops. */
function fixRules(limit) {
  return [
    '### Fixing',
    'You fix every failure yourself, whoever wrote the code, and check again until all of it passes. Nobody else is started for it.',
    '- Do not change a done_criteria line, a specification or the definition of a check (`.handoff/config.toml`). What ' +
      'cannot be met without that goes to `remaining`.',
    '- Change the expected value of a test, or remove or disable one, only when the test itself is wrong, and list it in ' +
      '`test_changes`, also when a developer of this session wrote it. Taking a test out of a file that lists, loads or ' +
      'registers tests removes it.',
    '- List every file you change in `fixes`, by its path from the top of the git working tree, also one you put back to ' +
      'what it was. After formatting or generating files outside `verify run`, list every file that changed. Another agent ' +
      'compares the list with the files.',
    '- List in `behaviour_changes` each fix that changed public behaviour or a stored format.',
    `- Stop fixing after ${MAX_ATTEMPTS} attempts at the same failure, or ${limit} fixes in all. Then report what is left in ` +
      '`remaining`, with what you tried. Never hide a failure to finish.',
    '- `fix_count` is how often you fixed something and checked again.',
  ];
}

/** The stages of the agent that verifies, with what a fix makes it repeat. */
function verifyStages(v, { taskIds, mutations }) {
  const light = v.commands.typecheck ? 'typecheck' : v.commands.lint ? 'lint' : null;
  const lint = v.commands.lint && light === 'typecheck' ? '`handoff-mcp verify run lint` and ' : '';
  const stages = [
    [
      [v.commands.format && 'format: `handoff-mcp verify run format`', light && `light check: \`handoff-mcp verify run ${light}\``]
        .filter(Boolean)
        .join('; ') || 'format and light check: not defined',
      'once, because they look at the whole tree',
    ],
    v.commands.test_scoped
      ? [
          `affected tests: ${scopedCommand(v)}, the targets being those below and under \`### Affected tests\` of the reports ` +
            '(when there is no target, leave this stage to the whole test). When 0 tests ran, correct the target and run it again',
          'the targets that failed, those the fix affects, and those not run yet; no other target that passed',
        ]
      : [`affected tests: ${scopedCommand(v)}, which takes no target`, 'once, because it takes no target'],
    [
      `done_criteria: check every line of ${taskIds.join(', ')} against the code, not against what a developer reports`,
      'the lines that were unmet, those the fix concerns, and those not checked yet',
    ],
    [`${lint}wiring, as your instructions say`, 'what failed and what the fix affects'],
    [
      mutations > 0
        ? `mutation checks: break the implementation where the risk is highest and see a test fail, at most ${mutations} of them. ` +
          'Restore each file by editing it back, never with `git stash` or `git checkout`. A mutation no test notices is a ' +
          'failure of the test. List the places you left out in `skipped_mutations` and the number you ran in `mutations_run`; ' +
          'the runs are not `checks` and the edits are not `fixes`'
        : 'mutation checks: none are left for this session; list the places you would have checked in `skipped_mutations`',
      'a place no test noticed, and risky places the fix made',
    ],
    [
      'whole test: `handoff-mcp verify status test`. When its `ok` is true that record stands (put it in `checks`); else ' +
        '`handoff-mcp verify run test`. Then E2E, as your instructions say',
      'always, after the last fix',
    ],
  ];
  return stages.map(([what, again], i) => `${i + 1}. ${what}. After a fix, repeat: ${again}.`);
}

const PREEXISTING_RULE =
  'A test failure you suspect to be older than this session: the start commit is HEAD (nothing of this session is ' +
  'committed). Check it out into a temporary git worktree outside the project, run the same targets there with ' +
  '`verify run`, and remove that worktree again; never stash. What fails there too is not yours to fix: put it in ' +
  '`preexisting_failures` with that evidence. Runs in that worktree are not `checks`.';

const RELAUNCH_RULE =
  'An earlier launch in your role ended without a report. Its edits are still in the tree and nobody listed them. Read ' +
  '`handoff-mcp verify status` and the working tree to see how far it came, and go on from there. List in `fixes` ' +
  'only what you change yourself.';

/** `## Verification` of the agent that verifies the work of all developers and fixes it. */
function buildVerifyFixSection(v, { taskIds, snapshot, limit, relaunched = false }) {
  const compare = taskIds.filter((id) => !needsRed(v, id));
  return [
    '## Verification',
    'Mode: batched. The developers ran nothing: you are the first to run this code, and you make it pass.',
    `Before anything else, and before any edit: \`handoff-mcp verify snapshot --name ${snapshot}\`. It remembers the work of ` +
      'the developers, so that your changes can be told from theirs.' +
      (relaunched ? ' It answers `existing: true` when it was taken before; go on then.' : '') +
      ' When it prints an error, fix nothing and report the error in `remaining`.',
    ...(relaunched ? [RELAUNCH_RULE] : []),
    ...verifierRules(v),
    'Stages, in this order; go on to the next one only when a stage passes:',
    ...verifyStages(v, { taskIds, mutations: MAX_MUTATIONS }),
    'What has passed and is not touched by a fix is not repeated: the whole test confirms it once, at the end.',
    ...fixRules(limit),
    PREEXISTING_RULE,
    ...(compare.length > 0
      ? [
          `No failing run before the implementation was asked of ${compare.join(', ')}: compare the tests of ` +
            `${compare.join(', ')} with their done_criteria; a criterion no test covers needs one.`,
        ]
      : []),
    ...affectedBlock(v, taskIds),
  ].join('\n');
}

/** `## Verification` of the agent that fixes what a review found. */
function buildReviewFixSection(v, { taskIds, limit, mutationsLeft, repaired = [], relaunched = false }) {
  return [
    '## Verification',
    'Mode: batched. The work was verified before the review. You fix the findings, in whichever task they lie, and make ' +
      'everything pass again.',
    ...(relaunched ? [RELAUNCH_RULE] : []),
    ...verifierRules(v),
    ...(repaired.length > 0
      ? [`The reviewer edited these files, and no check has run since. Treat the edits as yours: ${repaired.join(', ')}.`]
      : []),
    'Fix all findings first. Then go through these stages, but only through what the changes make necessary, as "repeat" says.',
    'Whatever you did, also when you fixed nothing, end with `handoff-mcp verify status test`, and with ' +
      '`handoff-mcp verify run test` when its `ok` is not true: the next review starts only from a passing record.',
    ...verifyStages(v, { taskIds, mutations: mutationsLeft }),
    ...fixRules(limit),
    PREEXISTING_RULE,
    'Answer every finding in `responses`. `rejected` is for a finding that is wrong: change nothing for it and give the ' +
      'evidence; the reviewer decides.',
    ...affectedBlock(v, taskIds),
  ].join('\n');
}

/** `## Verification` of the agent that confirms the failing tests. */
function buildRedCheckSection(v, { redTaskIds, limit, relaunched = false }) {
  return [
    '## Verification',
    `Mode: batched, failing tests first. The developers wrote tests only, for: ${redTaskIds.map((id) => redLabel(v, id)).join(', ')}. No implementation yet.`,
    ...(relaunched ? [RELAUNCH_RULE] : []),
    ...verifierRules(v),
    `Run these new tests and no other stage, with ${scopedCommand(v)}. Take no snapshot.`,
    'A new test that does not build, does not load, does not run or passes shows nothing. Correct that test yourself and run ' +
      'it again. Edit tests and the empty definitions they need to build, and no other production code: do not implement ' +
      `anything. Stop after ${MAX_ATTEMPTS} attempts at the same test, or ${limit} corrections in all.`,
    'Report one `red` entry per task, for a bundle such as `t1+t2` one per part that needs it: task_id, outcome, record_id, detail. outcome: assertion_failed (the new tests ran and ' +
      'failed on an expected value), compile_error, load_error, no_tests (0 tests ran), passed, or other. Only ' +
      'assertion_failed confirms. List what you edited in `fixes` and `test_changes`.',
    ...affectedBlock(v, redTaskIds),
  ].join('\n');
}

const changesStep = (snapshot) =>
  `\`handoff-mcp verify changes --since ${snapshot}\`. Return its JSON as \`changes\`, complete: leave out no entry of \`changed\`. When it prints an error, return that JSON.`;

/** Which of the changed files are tests. A list of tests that only grew is none. */
const TEST_FILES_STEP = [
  '2. In `test_files`, name the paths of `changed` whose `at_start` is true and that hold tests or expected values only.',
  '   Leave out a file that also holds production code. Leave out a file that only lists, loads or registers tests kept in',
  "   other files, but only when `git diff HEAD -- ':/<path>'` shows that every entry it had is still there and still active,",
  '   and it names every new test file that needs an entry (`git status --short`). When an entry is gone, switched off or',
  '   missing, name the file: a test does not run. Name it too when that diff is empty.',
];

/** The whole prompt of the agent that reads what changed since the snapshot. */
function buildChangeCheckPrompt(sessionId, snapshot) {
  return [
    `You read which files changed in session ${sessionId}. You only run the commands below in the project directory and hand`,
    'on what they show. Edit no file, and do not say whether anything is right or wrong.',
    '',
    '## Verification',
    `1. ${changesStep(snapshot)}`,
    ...TEST_FILES_STEP,
  ].join('\n');
}

/** The whole prompt of the final check. It reports; the workflow judges. */
function buildFinalCheckPrompt(sessionId, snapshot = null) {
  return [
    `You are the final check of session ${sessionId}. Another agent's words decide nothing here: you only run these commands`,
    `in the project directory and hand on what they print. ${RUN_RULES}. Edit no file.`,
    ``,
    `## Verification`,
    `1. \`handoff-mcp verify status test\``,
    `2. Only when its \`ok\` is not true (its exit code is then 1): \`handoff-mcp verify run test\`, once, then`,
    `   \`handoff-mcp verify status test\` again.`,
    ...(snapshot ? [`3. After that: ${changesStep(snapshot)}`] : []),
    ``,
    `Return the JSON of the first status as \`status\`; when you ran the test, its JSON as \`run\` and the second status as`,
    `\`status_after\`. Do not say whether it passed. \`test_count\`: the number of tests the output of the record shows as`,
    `run, null when it does not say.`,
  ].join('\n');
}

function readChecks(list) {
  return list.filter(isPlainObject).map((c) => ({
    command: String(c.command),
    record_id: isFilled(c.record_id) ? c.record_id : null,
    targets: Array.isArray(c.targets) ? c.targets.map(String) : [],
    status: String(c.status),
    test_count: Number.isInteger(c.test_count) ? c.test_count : null,
  }));
}

/** Why the successes of a report are not backed by records; null when they are. */
function unverifiedReason(latest, commands) {
  const passed = latest.filter((c) => c.status === 'passed');
  const absent = ['format', 'typecheck', 'lint'].find((name) => commands[name] && !passed.some((c) => c.command === name));
  if (absent) return `no record of a passed ${absent}`;
  const unrecorded = passed.find((c) => c.record_id === null);
  if (unrecorded) return `${unrecorded.command} was reported as passed without the id of its record`;
  const scoped = passed.filter((c) => c.command === 'test_scoped').pop();
  return scoped && scoped.test_count === 0 ? `test_scoped ran no test for ${scoped.targets.join(', ') || 'its targets'}` : null;
}

const objects = (list) => (Array.isArray(list) ? list.filter(isPlainObject) : []);

/** What a fixing agent says it changed; empty lists for what it left out. */
function readFixes(result) {
  const fixes = objects(result.fixes).map((f) => ({
    files: (Array.isArray(f.files) ? f.files : []).map(String),
    reason: isFilled(f.reason) ? f.reason : '(no reason)',
    task_ids: (Array.isArray(f.task_ids) ? f.task_ids : []).map(String),
  }));
  return {
    fixes,
    fixCount: Number.isInteger(result.fix_count) ? result.fix_count : fixes.length,
    testChanges: objects(result.test_changes),
    behaviourChanges: objects(result.behaviour_changes),
  };
}

/** The last run of each command and targets, in the order they ran. */
function latestRuns(checks) {
  const latest = new Map();
  for (const check of checks) {
    const key = JSON.stringify([check.command, check.targets]);
    latest.delete(key);
    latest.set(key, check);
  }
  return [...latest.values()];
}

/**
 * Judge the report of an agent that verifies and fixes; null when it is no
 * report. `state` is 'verified', 'unverified' (its successes are not backed by
 * records) or 'failed', and `reason` says why it is not the first.
 */
function judgeVerifyFix(result, { commands }) {
  if (!isPlainObject(result) || !Array.isArray(result.checks) || !Array.isArray(result.remaining)) return null;
  const checks = readChecks(result.checks);
  const latest = latestRuns(checks);
  const preexisting = objects(result.preexisting_failures)
    .filter((p) => isFilled(p.test) && isFilled(p.evidence))
    .map((p) => ({ test: p.test, evidence: p.evidence }));
  const remaining = objects(result.remaining).map((f) => ({
    task_id: isFilled(f.task_id) ? f.task_id : '*',
    stage: CHECK_STAGES.includes(f.stage) ? f.stage : 'full',
    problem: isFilled(f.problem) ? f.problem : '(no description)',
    location: isFilled(f.location) ? f.location : null,
    tried: isFilled(f.tried) ? f.tried : null,
  }));
  const warnings = [];
  const whole = checks.filter((c) => c.command === 'test').pop();
  const wholePassed = !!whole && whole.status === 'passed' && whole.test_count !== 0;

  let state = 'verified';
  let reason = null;
  if (remaining.length === 0 && preexisting.length > 0 && !wholePassed) {
    state = 'failed';
    reason = 'the whole test fails only with failures that were there before this session';
  } else if (remaining.length > 0) {
    state = 'failed';
    reason = `${remaining.length} problem(s) are left: ${remaining.map((f) => `[${f.stage}] ${f.problem}`).join('; ')}`;
  } else if (!whole) {
    state = 'failed';
    reason = 'the whole test was not run';
  } else if (!wholePassed) {
    state = 'failed';
    reason = whole.test_count === 0 && whole.status === 'passed' ? 'the whole test ran no test, so it verifies nothing' : `the whole test ${whole.status}`;
  } else {
    reason = unverifiedReason(latest, commands);
    if (reason) state = 'unverified';
    if (whole.test_count === null) warnings.push('the number of tests of the whole test is unknown; its exit code decided');
    if (latest.some((c) => c.command === 'test_scoped' && c.status === 'passed' && c.test_count === null)) {
      warnings.push('the number of tests of test_scoped is unknown; the whole test stands for them');
    }
    // Usually corrected and run again under its right name, which nobody can tell from here.
    const empty = latest.filter((c) => c.command === 'test_scoped' && c.test_count === 0).flatMap((c) => c.targets);
    if (empty.length > 0) warnings.push(`test_scoped ran no test for: ${empty.join(', ')}`);
  }
  return { state, reason, checks, preexisting, remaining, warnings, ...readFixes(result) };
}

/**
 * Which of `redTaskIds` have their failing test confirmed: the new tests ran and
 * failed on an expected value, with the record of a failed run, for each of
 * `partsOf(id)` in a bundle. null when the result is no report.
 */
function judgeRedCheck(result, redTaskIds, partsOf = taskParts) {
  if (!isPlainObject(result) || !Array.isArray(result.checks) || !Array.isArray(result.red)) return null;
  const checks = readChecks(result.checks);
  const failedRun = (id) =>
    checks.some(
      (c) =>
        ['test_scoped', 'test'].includes(c.command) &&
        c.record_id !== null &&
        c.record_id === id &&
        c.status === 'failed' &&
        c.test_count !== 0,
    );
  const unconfirmed = [];
  const reasons = [];
  for (const taskId of redTaskIds) {
    const needed = partsOf(taskId);
    // What is said of a part that needs no failing test decides nothing.
    const entries = result.red.filter((r) => isPlainObject(r) && taskParts(r.task_id).some((id) => needed.includes(id)));
    const bad = entries.find((r) => r.outcome !== 'assertion_failed' || !failedRun(r.record_id));
    const named = new Set(entries.flatMap((r) => taskParts(r.task_id)));
    const silent = needed.filter((id) => !named.has(id));
    if (silent.length === 0 && !bad) continue;
    let why = `not reported${silent.length > 0 && named.size > 0 ? ` for ${silent.join(', ')}` : ''}`;
    if (bad) why = bad.outcome === 'assertion_failed' ? 'assertion_failed without the record of a failed run' : String(bad.outcome);
    unconfirmed.push(taskId);
    reasons.push(`${taskId}: ${why}${bad && bad.detail ? ` (${bad.detail})` : ''}`);
  }
  return { checks, unconfirmed, reasons, ...readFixes(result) };
}

/** A JSON object, given as such or as its text; null when it is neither. */
function readJsonObject(value) {
  if (typeof value !== 'string') return isPlainObject(value) ? value : null;
  try {
    const parsed = JSON.parse(value);
    return isPlainObject(parsed) ? parsed : null;
  } catch {
    // Unreadable text is no evidence: the caller judges null as a failure.
    return null;
  }
}

/** Why the answer of `verify status test` is not a pass; null when it is one. */
function statusProblem(report) {
  if (!report || !Array.isArray(report.commands)) return 'the answer of `verify status` cannot be read';
  const entry = report.commands.find((c) => isPlainObject(c) && c.command === 'test');
  if (!entry) return '`verify status` says nothing about `test`';
  if (entry.state !== 'fresh') return `the record of the whole test is ${entry.state || 'in no readable state'}`;
  if (entry.status !== 'passed') return `the whole test ${entry.status || 'has no result'}`;
  const record = entry.record;
  if (!isPlainObject(record) || !isFilled(record.id)) return 'there is no record id';
  if ((record.command || 'test') !== 'test' || (record.status || 'passed') !== 'passed') {
    return 'the record is not a passed run of `test`';
  }
  return report.ok === true ? null : '`verify status` did not answer ok';
}

/**
 * Judge the JSON the final check handed on: `{ ok, record_id, rerun, reason,
 * warnings }`. `definition` identifies `[commands] test` as it was at the start:
 * a check that was changed since proves nothing.
 */
function judgeFinalCheck(result, definition = null) {
  const given = (value) => value !== undefined && value !== null && !(isPlainObject(value) && Object.keys(value).length === 0);
  const failed = (reason, rerun = false) => ({ ok: false, record_id: null, rerun, reason, warnings: [] });
  if (!isPlainObject(result)) return failed('the final check returned nothing');
  const rerun = given(result.run) || given(result.status_after);
  if (rerun && !given(result.status_after)) return failed('the test ran again, but its status was not asked for', true);
  const report = readJsonObject(rerun ? result.status_after : result.status);
  const problem = statusProblem(report);
  if (problem) return failed(problem, rerun);
  if (result.test_count === 0) return failed('the whole test ran no test', rerun);
  const { record } = report.commands.find((c) => isPlainObject(c) && c.command === 'test');
  const warnings = Number.isInteger(result.test_count)
    ? []
    : ['the number of tests of the whole test is unknown; its exit code decided'];
  if (!isFilled(definition)) {
    warnings.push('whether `[commands] test` is still what it was at the start is unknown: `verification.definitions.test` was not given');
  } else if (record.definition !== definition) {
    return failed('`[commands] test` or its variables are not what they were when the session started', rerun);
  }
  return { ok: true, record_id: record.id, rerun, reason: null, warnings };
}

/** `path` as `verify changes` writes it: from the top of the git working tree. */
function pathFromTop(path, { top, project_prefix: prefix }, known) {
  // As the list writes it, also with a `\\` in it.
  if (known.has(String(path).trim())) return String(path).trim();
  let name = String(path).trim().replace(/\\/g, '/');
  if (isFilled(top) && name.startsWith(`${top}/`)) name = name.slice(top.length + 1);
  name = name.replace(/^(?:\.\/)+/, '');
  // Written from the project, which may lie below the top.
  const below = isFilled(prefix) ? `${prefix}/${name}` : name;
  return !known.has(name) && known.has(below) ? below : name;
}

/**
 * Compare what `verify changes` says with what was declared. `previous` is the
 * `hashes` of the comparison before, for what changed since then only. Returns
 * `{ problem, undeclared, hashes, testFiles, runs, runsComplete, definitions,
 * redefined }`;
 * `problem` is null, 'no_snapshot' or 'unreadable'.
 */
function judgeChanges(answer, { declared, previous = null }) {
  const nothing = { undeclared: [], hashes: previous || new Map(), testFiles: [], runs: {}, runsComplete: false, definitions: null, redefined: [] };
  const changes = readJsonObject(isPlainObject(answer) ? answer.changes : null);
  if (changes && isFilled(changes.error)) {
    return { ...nothing, problem: /no snapshot/.test(changes.error) ? 'no_snapshot' : 'unreadable' };
  }
  const list = changes && Array.isArray(changes.changed) ? changes.changed : null;
  if (!list || !list.every((c) => isPlainObject(c) && isFilled(c.path)) || list.length !== changes.changed_count) {
    return { ...nothing, problem: 'unreadable' };
  }
  const hashes = new Map(list.map((c) => [c.path, c.hash === undefined ? null : c.hash]));
  // One left out and another listed twice would add up too.
  if (hashes.size !== list.length) return { ...nothing, problem: 'unreadable' };
  const before = previous || new Map();
  const known = new Map([...before, ...hashes]);
  const said = new Set(declared.map((path) => pathFromTop(path, changes, known)));
  // Changed by hand since the comparison before, or since the snapshot.
  const byHand = (c) => {
    if (!before.has(c.path)) return c.during_runs_only !== true;
    const held = before.get(c.path);
    return held !== hashes.get(c.path) && !(Array.isArray(c.run_origins) && c.run_origins.includes(held));
  };
  // What is as it was at the snapshot again is not in the list any more; `restored` names
  // the files among it that commands changed, and from what.
  const origins = new Map(
    (Array.isArray(changes.restored) ? changes.restored : [])
      .filter((r) => isPlainObject(r) && Array.isArray(r.run_origins))
      .map((r) => [r.path, r.run_origins]),
  );
  const putBack = [...before].filter(([path, held]) => !hashes.has(path) && !(origins.get(path) || []).includes(held)).map(([path]) => path);
  const onlyFormatted = (c) =>
    c.during_runs_only === true && Array.isArray(c.run_commands) && c.run_commands.every((name) => name === 'format');
  const named = new Set((Array.isArray(answer.test_files) ? answer.test_files : []).map((path) => pathFromTop(path, changes, hashes)));
  return {
    problem: null,
    undeclared: [...list.filter(byHand).map((c) => c.path), ...putBack].filter((path) => !said.has(path)),
    hashes,
    testFiles: list.filter((c) => c.at_start === true && named.has(c.path) && !onlyFormatted(c)).map((c) => c.path),
    runs: isPlainObject(changes.runs) ? changes.runs : {},
    runsComplete: changes.runs_complete === true,
    definitions: isPlainObject(changes.definitions) ? changes.definitions : null,
    redefined: Array.isArray(changes.redefined) ? changes.redefined.map(String) : [],
  };
}

/** The commands whose definition is not that of the start, or was not when they ran. */
function changedDefinitions(v, changes) {
  if (!changes.definitions) return [];
  return Object.keys(v.definitions).filter(
    (name) => changes.definitions[name] !== v.definitions[name] || changes.redefined.includes(name),
  );
}

/** What the number of recorded runs says about the reported number of fixes; [] when they agree. */
function fixCountWarnings(judged, changes, { commands, mutationsRun, relaunched }) {
  if (changes.problem) return [];
  if (!changes.runsComplete || relaunched) return ['the reported number of fixes was not compared with the recorded runs'];
  // Without test_scoped the whole test also stands for the affected tests and the mutations,
  // after which its record is stale although every file is back.
  const extra = commands.test_scoped || mutationsRun === 0 ? 0 : mutationsRun + 1;
  const expected = judged.fixCount + 1 + extra;
  const ran = changes.runs.test || 0;
  return ran > expected ? [`the whole test ran ${ran} times for ${judged.fixCount} reported fixes`] : [];
}

/** Why a session without a review stage needs one after all; [] when it does not. */
function reviewTriggers(judged, changes, redFixes = []) {
  return [
    ...(redFixes.length > 0 ? ['the agent that confirmed the failing tests changed files itself'] : []),
    ...(changes.testFiles.length > 0 ? [`tests that were there before changed: ${changes.testFiles.join(', ')}`] : []),
    ...(changes.problem ? ['what was changed could not be read'] : []),
    ...(changes.undeclared.length > 0 ? [`changes nobody reported: ${changes.undeclared.join(', ')}`] : []),
    ...(judged.testChanges.length > 0 ? [`tests changed by the verifier: ${judged.testChanges.map((c) => c.file).join(', ')}`] : []),
    ...(judged.behaviourChanges.length > 0
      ? [`public behaviour or a stored format changed: ${judged.behaviourChanges.map((c) => c.what).join('; ')}`]
      : []),
  ];
}

/** The closer's line about work whose checks no recorded run backs; '' when they are backed. */
function unverifiedCloserLine(state, taskIds) {
  if (state !== 'unverified') return '';
  return `- Not verified (no recorded run backs their checks): ${taskIds.join(', ')}. Set each to \`review\`, never \`done\`.`;
}

/** What the manager sets when the session did not pass: started tasks `review`, the others `todo`. */
function taskOutcomes(taskIds, started, reason) {
  return taskIds.map((id) => ({ task_id: id, status: started.has(id) ? 'review' : 'todo', reason }));
}

// --- END INLINE: verification ---

export {
  VERIFICATION_MODES,
  RED_POLICIES,
  MAX_MUTATIONS,
  MAX_ATTEMPTS,
  VERIFY_FIX_SCHEMA,
  REVIEW_FIX_SCHEMA,
  RED_CHECK_SCHEMA,
  CHANGE_CHECK_SCHEMA,
  FINAL_CHECK_SCHEMA,
  resolveVerification,
  verificationReport,
  snapshotName,
  fixLimit,
  needsRed,
  redParts,
  buildDeveloperVerificationSection,
  buildTesterVerificationSection,
  buildVerifyFixSection,
  buildReviewFixSection,
  buildRedCheckSection,
  buildChangeCheckPrompt,
  buildFinalCheckPrompt,
  judgeVerifyFix,
  judgeRedCheck,
  judgeFinalCheck,
  judgeChanges,
  changedDefinitions,
  fixCountWarnings,
  reviewTriggers,
  unverifiedCloserLine,
  taskOutcomes,
};
