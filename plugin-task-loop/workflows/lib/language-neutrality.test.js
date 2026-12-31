// The definitions, procedures and workflow that decide how work is verified name
// no build tool of one language (NFR-V0540-001, SPEC-VFY-016 AC3). A line that
// gives an example says so with the marker below; general wording comes first.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const PLUGIN = join(HERE, '..', '..');

/** On a line: the tool named there is an example, not the procedure. */
const EXAMPLE_MARKER = 'language-example';

const BUILD_TOOLS = [
  'cargo', 'rustc', 'rustfmt', 'clippy',
  'npm', 'npx', 'pnpm', 'yarn', 'tsc', 'eslint', 'prettier', 'vitest', 'jest',
  'pytest', 'mypy', 'ruff', 'tox', 'pip',
  'gradle', 'mvn', 'maven', 'dotnet', 'msbuild', 'cmake', 'ctest',
  'go test', 'go build', 'go vet',
  'make test', 'make check', 'make build', 'make lint',
];

// A lockfile name (`Cargo.lock`, `pnpm-lock.yaml`) names a file, not a tool to run.
const FORBIDDEN = new RegExp(`\\b(${BUILD_TOOLS.join('|')})\\b(?!\\\\?\\.lock|-lock)`, 'i');

const markdown = (dir, keep) =>
  readdirSync(join(PLUGIN, dir))
    .filter((name) => name.endsWith('.md') && keep(name))
    .map((name) => join(dir, name));

const FILES = [
  ...markdown('agents', (name) => name.startsWith('session-') || name === 'elite-developer.md'),
  join('commands', 'session-loop.md'),
  join('commands', 'bugfix-loop.md'),
  join('skills', 'session-loop-plan', 'SKILL.md'),
  join('skills', 'design-decisions', 'SKILL.md'),
  join('workflows', 'session-execute.js'),
];

/** `line: tool` for every build tool `text` names outside a marked line. */
function findings(text) {
  return text.split('\n').flatMap((line, index) => {
    const match = !line.includes(EXAMPLE_MARKER) && FORBIDDEN.exec(line);
    return match ? [`${index + 1}: ${match[1]}`] : [];
  });
}

test('the check finds a tool name, and only outside a marked line or a lockfile name', () => {
  assert.deepEqual(findings('Run `cargo test`.'), ['1: cargo']);
  assert.deepEqual(findings('a\nthen npm run lint'), ['2: npm']);
  assert.deepEqual(findings('use `go test ./...`'), ['1: go test']);
  assert.deepEqual(findings(`for example \`pytest\` <!-- ${EXAMPLE_MARKER} -->`), []);
  assert.deepEqual(findings('/Cargo\\.lock$/, pnpm-lock.yaml, `cargo_json`'), []);
  assert.deepEqual(findings('make the change pass'), []);
});

test('the list of files holds the definitions, the procedures and the workflow', () => {
  for (const name of ['session-developer.md', 'session-integration-tester.md', 'elite-developer.md']) {
    assert.ok(FILES.includes(join('agents', name)), name);
  }
});

for (const file of FILES) {
  test(`no build tool of one language: ${file}`, () => {
    assert.deepEqual(findings(readFileSync(join(PLUGIN, file), 'utf8')), []);
  });
}
