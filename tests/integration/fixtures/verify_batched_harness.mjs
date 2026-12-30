// Runs the shipped session-execute workflow on a sample project, for
// tests/integration/verify_batched_e2e.rs. The agents are fakes, the commands
// are not: the developers write the code of the sample, and the verifier and
// the final check run `handoff-mcp verify` there and hand on what it prints.
//
// Usage: node verify_batched_harness.mjs <job.json>
//   { workflow, handoff, project, verification, max_rounds, profile,
//     developers: { A: { task, files: { path: text }, targets: [..] } },
//     repair: { path: text }, declare: bool, test_changes: [..], late: { path: text } }
// `repair` is what the tester writes when the whole test fails, `declare` whether
// it says so, `test_changes` what it says of tests, and `late` what the spec reconciler changes and does not report.
// Prints { result, calls, targets } as JSON.

import { spawnSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

const job = JSON.parse(readFileSync(process.argv[2], 'utf8'));
const developers = Object.entries(job.developers);
const tasks = developers.map(([, developer]) => developer.task);
const calls = [];
/** The targets the last verifier read in the developer reports. */
let targetsSeen = [];

function handoff(...args) {
  const run = spawnSync(job.handoff, args, { cwd: job.project, encoding: 'utf8', timeout: 120_000 });
  try {
    return JSON.parse(run.stdout);
  } catch {
    throw new Error(`handoff-mcp ${args.join(' ')} printed no JSON (${run.status}): ${run.stdout}${run.stderr}`);
  }
}

/** How many tests the output shows as run: node, unittest or a result line. */
function testCount(output) {
  const found = [...output.matchAll(/(?:^|\n)(?:ℹ tests |# tests |Ran |test result: \w+\. )(\d+)/g)];
  return found.length === 0 ? null : found.reduce((sum, match) => sum + Number(match[1]), 0);
}

function write(files) {
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(join(job.project, path)), { recursive: true });
    writeFileSync(join(job.project, path), text);
  }
}

function develop(label) {
  const developer = job.developers[label];
  write(developer.files);
  return [
    `## dev result: ${developer.task} sample`,
    '**status**: done',
    '',
    '### Affected tests',
    ...developer.targets.map((target) => `- ${target}`),
    '',
    '### done_criteria progress',
    `- ${developer.task} [0] met: true — covered by the listed test`,
    '',
    '### Design decisions',
    '- None',
  ].join('\n');
}

/** The names the developer reports in `prompt` list under `### Affected tests`. */
function affectedTargets(prompt) {
  const lists = [...prompt.matchAll(/^### Affected tests\n((?:- .*\n?)+)/gm)];
  return [...new Set(lists.flatMap((match) => match[1].split('\n').filter(Boolean).map((line) => line.slice(2).trim())))];
}

const SNAPSHOT = /verify snapshot --name ([^\s`]+)/;
const SINCE = /verify changes --since ([^\s`]+)/;

/** The agent that verifies: the stages of the prompt in order, with one fix. */
function verify(prompt) {
  handoff('verify', 'snapshot', '--name', SNAPSHOT.exec(prompt)[1]);
  const { commands } = job.verification;
  const checks = [];
  const passes = (name, ...targets) => {
    const run = handoff('verify', 'run', name, ...targets.flatMap((target) => ['--target', target]));
    checks.push({ command: run.command, record_id: run.id, targets: run.targets, status: run.status, test_count: testCount(run.output_tail) });
    return run.status === 'passed';
  };
  targetsSeen = affectedTargets(prompt);
  const all = () => {
    for (const name of ['format', 'typecheck', 'lint']) if (commands[name] && !passes(name)) return 'light';
    if (commands.test_scoped && !passes('test_scoped', ...targetsSeen)) return 'scoped';
    const status = handoff('verify', 'status', 'test');
    return status.ok || passes('test') ? null : 'full';
  };
  let failed = all();
  const repaired = failed !== null && job.repair;
  if (repaired) {
    write(job.repair);
    failed = all();
  }
  return {
    report: 'ran the commands',
    checks,
    fixes: repaired && job.declare ? [{ files: Object.keys(job.repair), reason: 'broke the suite' }] : [],
    fix_count: repaired ? 1 : 0,
    test_changes: job.test_changes || [],
    behaviour_changes: [],
    remaining: failed ? [{ task_id: '*', stage: failed, problem: 'still fails' }] : [],
    mutations_run: 0,
  };
}

const readChanges = (prompt) => ({ changes: handoff('verify', 'changes', '--since', SINCE.exec(prompt)[1]), test_files: [] });

function finalCheck(prompt) {
  const status = handoff('verify', 'status', 'test');
  const answer = { status };
  if (!status.ok) {
    answer.run = handoff('verify', 'run', 'test');
    answer.status_after = handoff('verify', 'status', 'test');
  }
  const { record } = (answer.status_after || status).commands[0];
  answer.test_count = record ? testCount(record.output_tail) : null;
  return { ...answer, ...readChanges(prompt) };
}

const agent = async (prompt, { label }) => {
  calls.push(label);
  if (label.startsWith('dev:')) return develop(label.slice('dev:'.length));
  if (label === 'tester') return verify(prompt);
  if (label === 'change-check') return readChanges(prompt);
  if (label === 'reviewer') return { verdict: 'APPROVE', findings: [], report: 'fine' };
  if (label === 'final-check') return finalCheck(prompt);
  if (label === 'spec-writer') {
    return { specs_generated: [], scaffolds_created: [], low_confidence_items: [], checker_result: { verdict: 'PASS', issues: [] } };
  }
  if (label === 'spec-reconciler') {
    write(job.late || {});
    return { reconciled: [], contract_ambiguities: [], trace_updates: [], verification_impacts: [] };
  }
  if (label === 'closer') {
    return { tasks_processed: tasks.map((id) => ({ task_id: id, status_set: 'done', criteria_checked: [0], trace_updated: false })) };
  }
  if (label === 'closer-verifier') {
    return { tasks: tasks.map((id) => ({ task_id: id, status: 'done', checked_indices: [0] })) };
  }
  throw new Error(`no fake for the agent '${label}'`);
};

const parallel = async (thunks) =>
  Promise.all(
    thunks.map((thunk) =>
      thunk().catch((error) => {
        process.stderr.write(`${error.stack}\n`);
        return null;
      }),
    ),
  );

const source = readFileSync(job.workflow, 'utf8').replace(/^export const meta/m, 'const meta');
const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
const workflow = new AsyncFunction('args', 'agent', 'phase', 'parallel', 'log', 'pipeline', 'budget', 'workflow', source);

const args = {
  session_id: 's1',
  session_plan: 'the plan; to change: decision_mode: ask or decision_mode: board',
  profile: 'standard',
  max_rounds: job.max_rounds,
  context: { branch: 'main' },
  tasks: tasks.map((id) => ({ id, title: `sample ${id}`, done_criteria: ['the function works'] })),
  dev_assignments: developers.map(([label, developer]) => ({ dev_label: label, tasks: [developer.task] })),
  verification: job.verification,
};

const result = await workflow(args, agent, () => {}, parallel, (line) => process.stderr.write(`${line}\n`), null, null, null);
process.stdout.write(JSON.stringify({ result, calls, targets: targetsSeen }));
