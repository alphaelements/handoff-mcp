// Contract check for the tracks of a plan (FR-RMAP-021, SPEC-RMAP-017): what
// `alternate`, `agents` and `worktree` do in one session, when a track branch is
// merged, how the manual close differs in a worktree, and that the Codex version
// says the same.
//
// The git steps of the procedure are executed by
// tests/integration/track_merge_e2e.rs. This pins the wording the behaviour
// depends on; it does not execute the manager.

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
const MULTI_WT = read(PLUGIN, 'commands', 'session-loop-multi-wt.md');
const SKILL = read(PLUGIN, 'skills', 'session-loop-plan', 'SKILL.md');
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

/** The longest a SKILL.md may be. */
const SKILL_LINE_LIMIT = 500;

test('the skill stays within the line limit', () => {
  assert.ok(SKILL.split('\n').length <= SKILL_LINE_LIMIT);
});

for (const [name, text] of [
  ['Claude Code', SKILL],
  ['Codex', CODEX_PLAN],
]) {
  test(`${name}: each track mode says what one session does`, () => {
    const s = section(text, '## Tracks');
    assert.match(s, /`alternate`[^|]*\|[^|]*`suggested_track`/);
    assert.match(s, /`agents`/);
    assert.match(s, /`worktree`/);
    assert.doesNotMatch(s, /one track per session/);
  });

  test(`${name}: agents runs both tracks only when their scopes are known and apart`, () => {
    const s = section(text, '## Tracks');
    assert.match(s, /`scope_paths`/);
    assert.match(s, /empty[^.]*only the suggested track/i);
    assert.match(s, /in doubt[^.]*overlap/i);
    assert.match(s, /keep one place for the other track/i);
    assert.match(s, /`track="both"`/);
  });

  test(`${name}: worktrees are used only when both tracks can start something`, () => {
    const s = section(text, '## Tracks');
    assert.match(s, /only when both tracks have something to start/i);
    assert.match(s, /current working tree[^.]*`done` as usual/);
  });

  test(`${name}: a merge comes first when something waits for it`, () => {
    const s = section(text, '## Tracks');
    assert.match(s, /`merge_recommended`[^.]*before the next batch/);
    assert.match(s, /`merge_needed`/);
  });

  test(`${name}: merge_needed merges and asks again instead of ending the loop`, () => {
    const row = section(text, '## 10. Go on or stop').match(/\| `merge_needed` \|([^|]*)\|/);
    assert.ok(row, 'a merge_needed row');
    assert.match(row[1], /merge/i);
    assert.match(row[1], /`next` again/);
    assert.doesNotMatch(row[1], /merges no branch/);
  });

  test(`${name}: the approval says whether the merge is covered`, () => {
    assert.match(section(text, '## 6. Approval'), /not a default branch/);
  });
}

test('the skill sends the worktree run and the merge to the multi-WT file', () => {
  const s = section(SKILL, '## Tracks');
  assert.match(s, /Skill\(handoff-task-loop:session-loop-multi-wt\)/);
});

test('session-loop names the tracks among the reasons to read the multi-WT file', () => {
  const overview = flat(SESSION_LOOP.slice(0, SESSION_LOOP.indexOf('\n## The three verification layers')));
  assert.match(overview, /`track_mode: worktree`/);
  assert.match(overview, /the flow above runs unchanged/);
});

test('the manual close of a track worktree never sets done', () => {
  const s = section(SESSION_LOOP, '#### Tasks of a track worktree (`close_as`)');
  assert.match(s, /`express`/);
  assert.match(s, /`passed: false`/);
  assert.match(s, /`closer_failed_tasks`/);
  assert.match(s, /`status: "review"`[^.]*`awaiting-merge`[^.]*one `handoff_update_task` call/);
  assert.match(section(SESSION_LOOP, '#### On success (passed: true, pending_followups empty)'), /`close_as`/);
});

test('the workflow call shows close_as as an argument of a track worktree only', () => {
  const s = SESSION_LOOP.match(/^\s*\/\/ close_as: 'awaiting_merge',.*$/m);
  assert.ok(s, 'a commented close_as line in the args example');
  assert.match(s[0], /worktree/);
});

test('the board section files design decisions as the skill says, not by hand', () => {
  const s = section(SESSION_LOOP, '#### Review Board auto-sync');
  assert.doesNotMatch(s, /User Decision/);
  assert.match(s, /design-decisions/);
  assert.match(s, /item_type="action"/);
  assert.match(s, /`awaiting-merge`[^.]*no item/);
});

// --- the multi-WT file ---

const tracks = () => section(MULTI_WT, '## Tracks');

test('multi-WT: the tracks section applies to a two-track worktree plan only', () => {
  const s = tracks();
  assert.match(s, /two tracks[^.]*`track_mode: worktree`/);
  assert.match(s, /In every other case skip this section/);
  const intro = flat(MULTI_WT.slice(0, MULTI_WT.indexOf('\n## Step 1b.')));
  assert.match(intro, /Without such a plan, that section does not apply/);
});

test('multi-WT: the integration target is the setting, the approval, the current branch', () => {
  const s = section(MULTI_WT, '### T1. Integration target and assignment plan');
  const order = ['`integration_branch`', '`roadmap.approval.base_branch`', 'current branch'].map((n) => s.indexOf(n));
  assert.ok(order.every((at) => at >= 0), s);
  assert.deepEqual([...order].sort((a, b) => a - b), order);
});

test('multi-WT: each worktree opens its session before it claims, under its project_dir', () => {
  const s = section(MULTI_WT, '### T3. Sessions, claims and subagents');
  const save = s.indexOf('handoff_save_context(project_dir="<worktree>", session_status="active"');
  const claim = s.indexOf('handoff_claim_task(project_dir="<worktree>"');
  assert.ok(save >= 0 && claim > save, s);
  assert.match(s, /`close_as: "awaiting_merge"`/);
  assert.match(s, /merge branch: <branch>/);
  assert.match(s, /Never merge a branch/);
});

test('multi-WT: a default branch needs its own approval, and done comes after the tests', () => {
  const s = section(MULTI_WT, '### T5. Merging (Step 9 with tracks)');
  assert.match(s, /Only the manager merges/);
  assert.match(s, /Into a default branch[^.]*`per_plan` approval does not cover it/);
  assert.ok(s.indexOf('whole test suite') < s.indexOf('status: "done"'), s);
  assert.match(s, /labels: \[<its labels without "awaiting-merge">\]/);
  assert.match(s, /same failure happens twice in a row/);
  assert.match(s, /`status: "todo"`/);
  assert.match(s, /Never `git reset --hard`/);
});

test('multi-WT: a plain review task is never done before its branch is merged', () => {
  const s = section(MULTI_WT, '### T4. After the run');
  assert.match(s, /Never `done` before the merge, whoever closes it/);
});

// --- the Codex copy of the worktree procedure ---

/** The git steps of `text`: `<!-- git-step: name -->` and the block after it, by name. */
function gitSteps(text) {
  const steps = {};
  for (const [, name, block] of text.matchAll(/<!-- git-step: ([\w-]+) -->\n```bash\n([\s\S]*?)\n```/g)) {
    steps[name] = block;
  }
  return steps;
}

test('the Codex tracks reference runs the very same git steps', () => {
  const claude = gitSteps(MULTI_WT);
  const codex = gitSteps(read(CODEX, 'references', 'tracks.md'));
  // Making a worktree, rebasing and merging into `main` belong to the multi-WT run without
  // tracks, which Codex lacks.
  const {
    'add-worktree': add, 'rebase-merge': rebase,
    'update-main': updateMain, 'merge-into-main': mergeIntoMain,
    ...shared
  } = claude;
  assert.ok(add && rebase && updateMain && mergeIntoMain, Object.keys(claude).join(', '));
  assert.deepEqual(Object.keys(shared).sort(), [
    'default-branch', 'merge', 'remove-worktree', 'undo', 'update-track',
  ]);
  assert.deepEqual(codex, shared);
});

test('the Codex plan run reads the tracks reference, which keeps the rules of the merge', () => {
  assert.match(section(CODEX_PLAN, '## Tracks'), /`references\/tracks\.md`/);
  const codex = flat(read(CODEX, 'references', 'tracks.md'));
  assert.match(codex, /Only the Manager merges/);
  assert.match(codex, /Into a default branch[^.]*`per_plan` approval does not cover it/);
  assert.match(codex, /labels: \[<its labels without "awaiting-merge">\]/);
  assert.match(codex, /same failure happens twice in a row/);
  assert.match(codex, /Never `done` before the merge/);
  assert.match(codex, /Never `git reset --hard`/);
  assert.match(flat(read(CODEX, 'SKILL.md')), /worktree[^.]*not `done` before the merge/);
});
