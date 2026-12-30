// Contract check for the tracks of a plan (FR-RMAP-021, SPEC-RMAP-017): what
// `alternate`, `agents` and `worktree` do in one session, that worktrees are the
// ones the agent runtime makes (`dev_isolation: worktree`), that only
// handoff_worktree_merge merges, and that the Codex version runs the tracks one
// after the other with the same merge procedure.
//
// The merge itself is tested against real repositories by
// tests/integration/worktree_merge_e2e.rs. This pins the wording the behaviour
// depends on; it does not execute the manager.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join, relative } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const PLUGIN = join(HERE, '..', '..');
const REPO = join(PLUGIN, '..');
const CODEX = join(REPO, 'plugins', 'handoff-task-loop-codex', 'skills', 'handoff-session-loop');
const read = (...parts) => readFileSync(join(...parts), 'utf8');
const flat = (text) => text.replace(/\s+/g, ' ');

const SESSION_LOOP = read(PLUGIN, 'commands', 'session-loop.md');
const SKILL = read(PLUGIN, 'skills', 'session-loop-plan', 'SKILL.md');
const CODEX_PLAN = read(CODEX, 'references', 'plan-run.md');
const CODEX_TRACKS = read(CODEX, 'references', 'tracks.md');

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

/** Every Markdown and script file under `dir`, but not the tests. */
function files(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === 'node_modules' ? [] : files(path);
    return /\.(md|js|json|toml)$/.test(name) && !name.endsWith('.test.js') ? [path] : [];
  });
}

/** The longest a SKILL.md may be. */
const SKILL_LINE_LIMIT = 500;
const ONLY_THE_TOOL = /never (write|run)[^.]*`git merge`[^.]*`git worktree remove`[^.]*`git reset`/i;

test('the skill stays within the line limit', () => {
  assert.ok(SKILL.split('\n').length <= SKILL_LINE_LIMIT);
});

test('the hand-made worktree procedure is gone, and nothing points to it', () => {
  assert.ok(!existsSync(join(PLUGIN, 'commands', 'session-loop-multi-wt.md')));
  const roots = [PLUGIN, join(REPO, 'plugins'), join(REPO, 'skills'), join(REPO, 'plugin')];
  const stale = [...roots.flatMap(files), join(REPO, 'README.md')].filter((path) =>
    /session-loop-multi-wt|git worktree add|\bclose_as\b|auto_assign/.test(read(path)),
  );
  assert.deepEqual(stale.map((path) => relative(REPO, path)), []);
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

  test(`${name}: a merge comes first when something waits for it, and only the tool merges`, () => {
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

test('the plan run isolates the developers and names the units and the target first', () => {
  const s = section(SKILL, '## Tracks');
  assert.match(s, /only when both tracks have something to start/i);
  assert.match(s, /current working tree[^.]*`done` as usual/);
  assert.match(s, /before anything starts[^.]*parallel units[^.]*integration target/i);
  assert.match(s, /`integration_branch`[^.]*current branch/);
  assert.match(s, /`dev_isolation: "worktree"`/);
  assert.match(s, /`base_sha`/);
  assert.match(s, /`allow_default_branch: true` only after/);
  assert.match(s, /`worktree\.baseRef`/);
  assert.match(s, /`elite`[^.]*one after the other/);
});

test('the output places are checked before worktrees are chosen, and the verdict is passed on', () => {
  const s = section(SKILL, '## Tracks');
  const check = s.indexOf('`handoff-mcp verify isolation`');
  assert.ok(check >= 0 && check < s.indexOf('**Show the plan before anything starts**'), s);
  assert.match(s, /before you choose worktrees/i);
  assert.match(s, /`isolation_check: \{verdict, reasons\}`/);
  assert.match(s, /`shared`[^.]*one after the other in the current working tree/);
  assert.match(s, /reasons[^.]*in the plan/);
  assert.match(s, /older CLI[^.]*(pass no|without) `isolation_check`/i);
});

test('session-loop documents the isolation_check argument and the isolation result', () => {
  assert.match(SESSION_LOOP, /^\s*\/\/ isolation_check: \{ verdict, reasons \}.*$/m);
  const row = SESSION_LOOP.match(/^\| `isolation` \|.*$/m);
  assert.ok(row, 'an `isolation` result row');
  assert.match(row[0], /`separate`/);
  assert.match(row[0], /`unverified`/);
  assert.match(row[0], /`shared`/);
  assert.match(row[0], /`warnings`/);
  assert.match(SESSION_LOOP, /^\| `warnings` \|.*An `isolation:` line/m);
  assert.match(read(PLUGIN, 'README.md'), /^\| `isolation_check` +\|.*`shared`.*$/m);
});

test('waiting branches are merged with the tool only, and done comes after the tests', () => {
  const s = section(SKILL, '### Merging waiting branches');
  assert.match(s, /handoff_worktree_merge\(branch="<branch>", into="<target>"\)/);
  assert.match(s, ONLY_THE_TOOL);
  assert.match(s, /default branch[^.]*`per_plan` approval does not cover it/);
  assert.match(s, /reason and the files/);
  assert.match(s, /never move or delete/i);
  assert.ok(s.indexOf('whole test suite') >= 0 && s.indexOf('whole test suite') < s.indexOf('`done`', s.indexOf('whole test suite')), s);
  assert.match(s, /remove `awaiting-merge`/);
  assert.match(s, /`status: "todo"`/);
});

test('the Codex version runs the tracks one after the other and merges the same way', () => {
  assert.match(section(CODEX_PLAN, '## Tracks'), /`references\/tracks\.md`/);
  assert.match(section(CODEX_PLAN, '## Tracks'), /one after the other/);
  const tracks = flat(CODEX_TRACKS);
  assert.match(tracks, /one after the other in the current working tree/);
  assert.match(tracks, /handoff_worktree_merge\(branch="<branch>", into="<target>"\)/);
  assert.match(tracks, ONLY_THE_TOOL);
  assert.match(tracks, /`per_plan` approval does not cover it/);
  assert.match(tracks, /remove `awaiting-merge`/);
  assert.match(tracks, /never move or delete/i);
  assert.doesNotMatch(tracks, /dev_isolation|git-step|```bash/);
  assert.match(flat(read(CODEX, 'SKILL.md')), /`awaiting-merge` is not `done` before the merge/);
});

test('session-loop says who makes the worktrees and who merges', () => {
  const overview = flat(SESSION_LOOP.slice(0, SESSION_LOOP.indexOf('\n## The three verification layers')));
  assert.match(overview, /`track_mode: worktree`/);
  assert.match(overview, /`dev_isolation`/);
  assert.match(overview, ONLY_THE_TOOL);
  assert.match(SESSION_LOOP, /^\s*\/\/ dev_isolation: 'worktree',.*$/m);
  assert.match(SESSION_LOOP, /\| `unmerged_tasks` \|/);
});

test('the manual close of an unmerged task never sets done', () => {
  const s = section(SESSION_LOOP, '#### Unmerged tasks (`dev_isolation`)');
  assert.match(s, /`express`/);
  assert.match(s, /`passed: false`/);
  assert.match(s, /`closer_failed_tasks`/);
  assert.match(s, /`status: "review"`[^.]*`awaiting-merge`[^.]*one `handoff_update_task` call/);
  assert.match(section(SESSION_LOOP, '#### On success (passed: true, pending_followups empty)'), /`unmerged_tasks`/);
});

test('the board section files design decisions as the skill says, not by hand', () => {
  const s = section(SESSION_LOOP, '#### Review Board auto-sync');
  assert.doesNotMatch(s, /User Decision/);
  assert.match(s, /design-decisions/);
  assert.match(s, /item_type="action"/);
  assert.match(s, /`awaiting-merge`[^.]*no item/);
});
