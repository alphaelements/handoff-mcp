// scripts/rerun-lost-runners.sh with a `gh` that answers from a table.

import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const ROOT = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
const NOT_ACQUIRED =
  "The job was not acquired by Runner of type hosted even after multiple attempts";
const LOST = "The hosted runner lost communication with the server. Anything in your workflow";
const FAILED = "Process completed with exit code 101.";

/** Runs the script on a run whose unsuccessful jobs have these annotations; returns the POSTs. */
function rerun(jobs, workflow = "CI") {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "rerun-"));
  try {
    const ids = Object.keys(jobs);
    for (const id of ids) fs.writeFileSync(path.join(dir, `job-${id}`), jobs[id].join("\n") + "\n");
    fs.writeFileSync(path.join(dir, "jobs"), ids.map((id) => id + "\n").join(""));
    fs.writeFileSync(
      path.join(dir, "gh"),
      `#!/usr/bin/env bash
for arg; do case "$arg" in repos/*) url="$arg" ;; esac; done
case "$*" in *"--method POST"*) echo "$url" >> "${dir}/posts"; exit 0 ;; esac
case "$url" in
  */jobs\\?*) cat "${dir}/jobs" ;;
  */annotations) id="\${url%/annotations}"; cat "${dir}/job-\${id##*/}" ;;
  *) echo "unexpected $url" >&2; exit 1 ;;
esac
`,
      { mode: 0o755 },
    );
    const r = spawnSync("bash", [path.join(ROOT, "scripts/rerun-lost-runners.sh"), "7", workflow], {
      encoding: "utf8",
      env: { ...process.env, PATH: `${dir}:${process.env.PATH}`, GH_REPO: "o/r", GH_TOKEN: "x" },
    });
    assert.equal(r.status, 0, r.stderr);
    const posts = path.join(dir, "posts");
    return fs.existsSync(posts) ? fs.readFileSync(posts, "utf8").trim().split("\n") : [];
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

const skip = process.platform === "win32";

test("a single lost job is started again, whichever way it was lost", { skip }, () => {
  assert.deepEqual(rerun({ 1: [NOT_ACQUIRED, "Due to capacity constraints"] }), ["repos/o/r/actions/jobs/1/rerun"]);
  assert.deepEqual(rerun({ 1: [LOST] }, "Security"), ["repos/o/r/actions/jobs/1/rerun"]);
});

test("several lost jobs start the run again", { skip }, () => {
  assert.deepEqual(rerun({ 1: [NOT_ACQUIRED], 2: [LOST] }), ["repos/o/r/actions/runs/7/rerun"]);
});

test("a real failure is never run again, alone or beside a lost job", { skip }, () => {
  assert.deepEqual(rerun({ 1: [FAILED] }), []);
  assert.deepEqual(rerun({ 1: [LOST], 2: [FAILED] }), []);
  assert.deepEqual(rerun({ 1: [] }), []);
  assert.deepEqual(rerun({}), []);
});

test("a release job is started again only if it never started", { skip }, () => {
  assert.deepEqual(rerun({ 1: [NOT_ACQUIRED] }, "Release"), ["repos/o/r/actions/jobs/1/rerun"]);
  assert.deepEqual(rerun({ 1: [NOT_ACQUIRED], 2: [NOT_ACQUIRED] }, "Release"), ["repos/o/r/actions/runs/7/rerun-failed-jobs"]);
  assert.deepEqual(rerun({ 1: [LOST] }, "Release"), []);
});

test("the workflow starts a run again at most once and watches existing workflows", () => {
  const dir = path.join(ROOT, ".github/workflows");
  const yml = fs.readFileSync(path.join(dir, "rerun-lost-runners.yml"), "utf8");
  assert.match(yml, /run_attempt == 1/);
  const names = fs.readdirSync(dir).map((f) => fs.readFileSync(path.join(dir, f), "utf8").match(/^name: (.+)$/m)[1]);
  for (const name of yml.match(/workflows: \[(.+)\]/)[1].split(", ")) assert.ok(names.includes(name), name);
});
