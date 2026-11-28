// Contract check for the answer-reflection step (FR-RB-105): session-loop Step 0a and the
// handoff skill's Session Start both process review_board.answered_items at session start,
// route by item_type, reflect into the source of truth, resolve, record the decision in the
// session, and leave a failed item unresolved with an error note.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const loop = readFileSync(join(HERE, '..', '..', 'commands', 'session-loop.md'), 'utf8');
const skill = readFileSync(join(HERE, '..', '..', '..', 'skills', 'handoff', 'SKILL.md'), 'utf8');
const pluginSkill = readFileSync(
  join(HERE, '..', '..', '..', 'plugin', 'skills', 'handoff', 'SKILL.md'),
  'utf8',
);

const step0a = loop.match(/### 0a\. [\s\S]*?(?=\n### 0b\. )/);
const skillStep = skill.match(/\*\*Reflect answered Review Board items\*\*[\s\S]*?(?=\n\d+\. )/);

test('session-loop Step 0a sits between Step 0 and Step 0b', () => {
  assert.ok(step0a, 'Step 0a must exist and be followed by Step 0b');
  assert.ok(loop.indexOf('### 0. Establish session') < loop.indexOf('### 0a.'));
});

test('Step 0a reads answered_items and falls back to list/read when the compact list is cut', () => {
  assert.match(step0a[0], /review_board\.answered_items/);
  assert.match(step0a[0], /handoff_review_list\(status_filter="answered"\)/);
  assert.match(step0a[0], /handoff_review_read/);
});

test('Step 0a routes by item_type: decision, confirmation, action, autosync', () => {
  for (const t of ['decision', 'confirmation', 'action']) {
    assert.match(step0a[0], new RegExp('`' + t + '`'), t);
  }
  assert.match(step0a[0], /rework/);
  assert.match(step0a[0], /handoff_update_task/);
  assert.match(step0a[0], /handoff_doc_update_section/);
  assert.match(step0a[0], /handoff_update_config/);
  assert.match(step0a[0], /auto-synced/i);
});

test('Step 0a resolves after reflecting and transfers the decision without manual steps', () => {
  assert.match(step0a[0], /handoff_review_resolve/);
  assert.match(step0a[0], /add_decision/);
  assert.match(step0a[0], /Only after the reflection succeeded, call `handoff_review_resolve/);
});

test('Step 0a leaves a failed item unresolved and records the error in the session notes', () => {
  assert.match(step0a[0], /do NOT call `handoff_review_resolve`/);
  assert.match(step0a[0], /add_handoff_note/);
  assert.match(step0a[0], /caution/);
});

test('handoff skill Session Start carries the same step, and the plugin copy is in sync', () => {
  assert.ok(skillStep, 'Session Start must have the reflect step');
  assert.match(skillStep[0], /answered_items/);
  assert.match(skillStep[0], /handoff_review_resolve/);
  assert.match(skillStep[0], /add_decision/);
  assert.match(skillStep[0], /do NOT call `handoff_review_resolve`/);
  assert.equal(pluginSkill, skill);
});
