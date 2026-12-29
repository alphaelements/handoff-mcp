#!/usr/bin/env node
// What session-execute returns as `design_decisions` and its warnings, for a
// developer report that no workflow read (/bugfix-loop launches its developers
// with the Agent tool). The rendering itself is workflows/lib/design-decisions.js.

import { parseArgs } from 'node:util';

import {
  designDecisionWarnings,
  extractDesignDecisions,
  mergeDesignDecisions,
  resolveDecisionMode,
  reviewItemWarnings,
  withReviewItems,
} from '../workflows/lib/design-decisions.js';

const USAGE =
  'usage: design-decision-items.mjs --mode <board|ask> --task <task id> --language <response language> < <report>';

/** The names session-execute takes for Japanese; any other language gets the English words. */
const JAPANESE = ['ja', 'ja-jp', 'japanese', '日本語'];

function readArguments(argv) {
  const { values } = parseArgs({
    args: argv,
    options: { mode: { type: 'string' }, task: { type: 'string' }, language: { type: 'string' } },
  });
  for (const name of ['mode', 'task', 'language']) {
    if (!values[name]) throw new Error(`--${name} is required\n${USAGE}`);
  }
  return {
    mode: resolveDecisionMode(values.mode),
    task: values.task,
    language: JAPANESE.includes(values.language.toLowerCase()) ? 'Japanese' : 'English',
  };
}

async function readReport() {
  process.stdin.setEncoding('utf8');
  let text = '';
  for await (const chunk of process.stdin) text += chunk;
  if (text.trim() === '') throw new Error(`the report is empty\n${USAGE}`);
  return text;
}

function answer(report, { mode, task, language }) {
  const { decisions, problems } = extractDesignDecisions([report], [[task]]);
  const merged = mergeDesignDecisions([], decisions);
  return {
    decision_mode: mode,
    design_decisions: withReviewItems(merged, mode, language),
    warnings: [
      ...new Set(problems.map((p) => `design_decisions: ${p}`)),
      ...designDecisionWarnings(merged, mode),
      ...reviewItemWarnings(merged, mode),
    ],
  };
}

try {
  const options = readArguments(process.argv.slice(2));
  process.stdout.write(`${JSON.stringify(answer(await readReport(), options), null, 2)}\n`);
} catch (error) {
  process.stderr.write(`design-decision-items: ${error.message}\n`);
  process.exitCode = 1;
}
