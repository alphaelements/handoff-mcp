// ============================================================
// merge-stage — developers in worktrees of their own, and the merge after them
// ============================================================
// SINGLE SOURCE OF TRUTH. See lib/verdict-logic.js for why this file is
// mirrored rather than imported: the Workflow runtime rejects import()/require,
// and session-execute.js has a top-level `return` so Node cannot import it.
//
// Edit THIS file, then run `scripts/sync-workflow-inline.sh` to sync.
//
// Everything between the INLINE markers must be self-contained: no imports, no
// runtime globals (agent/phase/parallel/log/args), no module-level mutable state.

// --- BEGIN INLINE: merge-stage ---

/** The only value of `args.dev_isolation`. */
const DEV_ISOLATION_WORKTREE = 'worktree';

/** The verdicts of `handoff-mcp verify isolation`, the values of `args.isolation_check`. */
const ISOLATION_VERDICTS = ['shared', 'separate', 'unverified'];

/** Refusals of `handoff_worktree_merge` that the developer of the branch can fix. */
const DEVELOPER_REFUSALS = ['conflict', 'branch_uncommitted', 'commit_missing'];

const MERGE_SCHEMA = {
  type: 'object',
  properties: {
    results: {
      type: 'array',
      description: 'One entry per branch, in the order they were merged',
      items: {
        type: 'object',
        properties: {
          branch: { type: 'string' },
          status: { type: 'string', enum: ['merged', 'already_merged', 'refused', 'error'] },
          reason: { type: 'string' },
          files: { type: 'array', items: { type: 'string' } },
          message: { type: 'string' },
          before: { type: 'string' },
          after: { type: 'string' },
          worktree_removed: { type: 'boolean' },
          kept_files: { type: 'array', items: { type: 'string' } },
        },
        required: ['branch', 'status'],
      },
    },
    error: { type: 'string', description: 'Set when the branches could not be tried at all' },
  },
  required: ['results'],
};

const isCommit = (value) => typeof value === 'string' && /^[0-9a-f]{7,64}$/i.test(value);

/** A branch name that cannot be read as an option or split into two words. */
const isBranchName = (value) => typeof value === 'string' && /^[^\s-][^\s]*$/.test(value);

/**
 * Read the isolation arguments (SPEC-RMAP-017): `null` without `dev_isolation`
 * (nothing changes then), else `{ baseSha, into, allowDefaultBranch }`. Any
 * unknown or incomplete value throws before an agent is launched.
 */
function resolveIsolation(args, sessionBranch) {
  const value = args.dev_isolation;
  if (value === undefined || value === null || value === '') return null;
  const fail = (message) => {
    throw new Error(`session-execute: ${message}`);
  };
  if (value !== DEV_ISOLATION_WORKTREE) {
    fail(`unknown dev_isolation ${JSON.stringify(value)}. Expected ${DEV_ISOLATION_WORKTREE}, or omit it.`);
  }
  if (!isCommit(args.base_sha)) {
    fail(`dev_isolation needs base_sha, the commit of the integration branch at the start (\`git rev-parse HEAD\`); got ${JSON.stringify(args.base_sha)}.`);
  }
  const into = args.integration_branch || sessionBranch;
  if (!isBranchName(into)) {
    fail(`dev_isolation needs the branch to merge into: integration_branch or context.branch; got ${JSON.stringify(into)}.`);
  }
  const allow = args.allow_default_branch;
  if (allow !== undefined && allow !== null && typeof allow !== 'boolean') {
    fail(`allow_default_branch must be true or false, got ${JSON.stringify(allow)}.`);
  }
  return { baseSha: args.base_sha, into, allowDefaultBranch: allow === true };
}

/** One reason of `verify isolation` (`{ source, detail, path }`) as one line. */
function reasonLine(reason) {
  if (typeof reason === 'string') return reason;
  const { source, detail, path } = reason || {};
  const text = [source, detail].filter(Boolean).join(': ');
  if (!text && !path) return JSON.stringify(reason);
  return [text, path ? `(${path})` : ''].filter(Boolean).join(' ');
}

/**
 * Read `args.isolation_check`, what `handoff-mcp verify isolation` answered:
 * `null` when not given, else `{ verdict, reasons }` with one line per reason.
 * Anything else throws before an agent is launched.
 */
function resolveIsolationCheck(args) {
  const check = args.isolation_check;
  if (check === undefined || check === null) return null;
  const fail = (message) => {
    throw new Error(`session-execute: ${message}`);
  };
  const valid = `${ISOLATION_VERDICTS.slice(0, -1).join(', ')} or ${ISOLATION_VERDICTS[ISOLATION_VERDICTS.length - 1]}`;
  if (typeof check !== 'object' || Array.isArray(check)) {
    fail(`isolation_check must be an object { verdict, reasons } with the verdict ${valid}, got ${JSON.stringify(check)}. Pass what \`handoff-mcp verify isolation\` answered, or omit it.`);
  }
  if (!ISOLATION_VERDICTS.includes(check.verdict)) {
    fail(`unknown isolation_check.verdict ${JSON.stringify(check.verdict)}. Expected ${valid} (the answer of \`handoff-mcp verify isolation\`), or omit isolation_check.`);
  }
  const reasons = check.reasons === undefined || check.reasons === null ? [] : check.reasons;
  if (!Array.isArray(reasons)) fail(`isolation_check.reasons must be an array, got ${JSON.stringify(reasons)}.`);
  return { verdict: check.verdict, reasons: reasons.map(reasonLine) };
}

/**
 * Decide from the check whether the worktrees of `isolation` (as
 * `resolveIsolation` gives it) are used: `{ worktrees, verdict, warnings }`.
 * `worktrees` is null for a shared output place; `verdict` is what the result
 * reports, null without `dev_isolation`. No check counts as unverified.
 */
function applyIsolationCheck(isolation, check) {
  if (!isolation) return { worktrees: null, verdict: null, warnings: [] };
  const verdict = check ? check.verdict : 'unverified';
  const reasons = check ? check.reasons.join('; ') : '';
  if (verdict === 'shared') {
    return {
      worktrees: null,
      verdict,
      warnings: [
        `isolation: shared — the worktrees were not used: the developers ran one at a time, in order, in the current working tree. Reasons: ${reasons || 'no reason was given'}`,
      ],
    };
  }
  const warnings =
    verdict === 'unverified'
      ? [
          `isolation: unverified — the developers worked side by side in worktrees, and it is not confirmed that their build outputs are apart.${reasons ? ` Reasons: ${reasons}` : ''}`,
        ]
      : [];
  return { worktrees: isolation, verdict, warnings };
}

/**
 * The `### Worktree` section of a developer report: `{ branch, commit }`, with
 * `branch: null` for `none`, or `undefined` when there is no usable section.
 */
function parseWorktreeSection(report) {
  if (typeof report !== 'string') return undefined;
  const lines = report.split('\n');
  const start = lines.findIndex((line) => /^#{2,4}\s+Worktree\s*$/.test(line));
  if (start < 0) return undefined;
  const values = {};
  for (const line of lines.slice(start + 1)) {
    if (/^#{1,6}\s/.test(line)) break;
    const match = line.match(/^\s*-\s*(branch|commit)\s*:\s*(.*?)\s*$/);
    if (match) values[match[1]] = match[2].replace(/^`(.*)`$/, '$1');
  }
  if (values.branch === 'none') return { branch: null, commit: null };
  if (!isBranchName(values.branch)) return undefined;
  return { branch: values.branch, commit: isCommit(values.commit) ? values.commit : null };
}

/**
 * What the merge stage knows over the rounds: the commit the next developers
 * start from, and per developer the branches not merged yet (oldest first).
 */
function createMergeState(developers, baseSha) {
  return {
    head: baseSha,
    devs: Array.from({ length: developers }, () => ({ pending: [], unreported: false })),
  };
}

/**
 * Take over the branches the developers `devIndexes` reported; `reports[i]` is
 * the report of developer `i`. Returns a failure per developer that reported
 * none.
 */
function recordBranches(state, devIndexes, reports) {
  const failures = [];
  for (const dev of devIndexes) {
    const section = parseWorktreeSection(reports[dev]);
    const entry = state.devs[dev];
    entry.unreported = section === undefined;
    if (section === undefined) {
      failures.push({ dev, branch: null, reason: 'no_branch_reported', files: [], message: '', developer: true });
    } else if (section.branch !== null) {
      const known = entry.pending.find((p) => p.branch === section.branch);
      if (known) known.commit = section.commit;
      else entry.pending.push({ branch: section.branch, commit: section.commit, reason: null, files: [] });
    }
  }
  return failures;
}

/** The branches to merge, the newest of each developer first: it holds the older ones it took over. */
function pendingBranches(state) {
  return state.devs.flatMap((d, dev) => d.pending.map((p) => ({ dev, branch: p.branch, commit: p.commit })).reverse());
}

/**
 * Apply the merger's answers. Returns the failures, one per branch that is
 * still unmerged; `developer` says whether its developer can fix it.
 */
function foldMergeResult(state, result) {
  const answers = result && Array.isArray(result.results) ? result.results.filter(Boolean) : [];
  const failures = [];
  for (const { dev, branch } of pendingBranches(state)) {
    const answer = answers.find((a) => a.branch === branch);
    const entry = state.devs[dev];
    if (answer && (answer.status === 'merged' || answer.status === 'already_merged')) {
      entry.pending = entry.pending.filter((p) => p.branch !== branch);
      continue;
    }
    let reason = 'not_reported';
    if (answer) reason = answer.status === 'refused' ? answer.reason || 'refused' : 'merge_error';
    const files = answer && Array.isArray(answer.files) ? answer.files : [];
    Object.assign(entry.pending.find((p) => p.branch === branch), { reason, files });
    failures.push({
      dev,
      branch,
      reason,
      files,
      message: (answer && answer.message) || '',
      developer: reason === 'merge_error' || DEVELOPER_REFUSALS.includes(reason),
    });
  }
  const head = [...answers].reverse().find((a) => isCommit(a.after));
  if (head) state.head = head.after;
  return failures;
}

/** The tasks whose work is not (all) in the integration branch. */
function unmergedTasks(state, assignments) {
  return state.devs.flatMap((d, dev) => {
    if (!d.unreported && d.pending.length === 0) return [];
    const last = d.pending[d.pending.length - 1];
    const reason = d.unreported ? 'no_branch_reported' : last.reason || 'not_merged';
    const files = d.unreported ? [] : last.files;
    const branches = d.pending.map((p) => p.branch);
    return assignments[dev].tasks.map((task_id) => ({ task_id, branches, reason, files }));
  });
}

/** Rework notes per task id for the failures a developer can fix. */
function unmergedReworkNotes(failures, assignments, round) {
  const notes = new Map();
  for (const failure of failures) {
    if (!failure.developer) continue;
    let text;
    if (failure.reason === 'no_branch_reported') {
      text =
        'Your report had no readable `### Worktree` section, so your work could not be merged. ' +
        'Commit it and report your branch and commit under `### Worktree`.';
    } else {
      const files = failure.files.length > 0 ? `\nFiles: ${failure.files.join(', ')}` : '';
      text = `Your branch ${failure.branch} was not merged (${failure.reason}). ${failure.message}${files}`;
    }
    const note = `[Merge feedback, round ${round}]\n${text}`;
    for (const taskId of assignments[failure.dev].tasks) {
      notes.set(taskId, notes.has(taskId) ? `${notes.get(taskId)}\n${note}` : note);
    }
  }
  return notes;
}

/** The part of the developer prompt for a worktree of its own. */
function buildIsolationSection({ baseSha, into, previous }) {
  const steps = [
    `Before any change, check your starting point: \`test "$(git rev-parse HEAD)" = "$(git rev-parse ${baseSha})"\`. When it fails (your worktree started from another commit, older or newer: what it holds beyond this one must not be merged), go over to the right one with \`git switch --no-overwrite-ignore -c "$(git branch --show-current)-at-base" ${baseSha}\` and work there. Then remove the empty branch you left with \`git branch -d <its name>\`; when Git refuses, leave it and say so in your report.`,
    ...(previous.length > 0
      ? [
          `Take your earlier work that is not merged yet into your branch: ${previous.map((b) => `\`git merge --no-ff ${b}\``).join(', ')}. Resolve the conflicts, keeping what both sides intend, and commit. When the feedback says uncommitted files are left in the worktree of an earlier branch, first commit there what belongs to it (\`git -C <that worktree> add <files>\`, then \`git -C <that worktree> commit\`).`,
        ]
      : []),
    `Commit your work on your own branch once your tests pass (this replaces "Do not commit"). Add your files by name, never \`.handoff\`; hooks run, never bypass them.`,
    `Never push, never merge into ${into}, and never run \`git worktree remove\`, \`git reset --hard\` or \`git stash\`: after all developers finished, the workflow merges your branch.`,
    `End your report with this section (\`- branch: none\` when you changed no file):\n### Worktree\n- branch: <output of \`git branch --show-current\`>\n- commit: <output of \`git rev-parse HEAD\`>`,
  ];
  return [
    `## Your own git worktree (dev_isolation: worktree)`,
    `Other developers work in worktrees of their own at the same time. Only committed files are here (and what \`.worktreeinclude\` names): install or build what you need inside your worktree.`,
    ...steps.map((step, i) => `${i + 1}. ${step}`),
  ].join('\n');
}

/** The part of the developer prompt when a shared output place keeps the developers in one tree. */
function buildSharedTreeSection() {
  return [
    `## Shared working tree`,
    `The developers of this session run one at a time in this working tree: it holds the uncommitted changes of the developers who ran before you (in a rework round, of all of them). Build on them; never revert, stash, overwrite or delete them.`,
  ].join('\n');
}

/** The prompt of the session-merger; `branches` as `pendingBranches` gives them. */
function buildMergePrompt({ into, allowDefaultBranch, branches }) {
  const allow = allowDefaultBranch ? ', allow_default_branch=true' : '';
  return [
    `You are a session-merger. Merge the branches of the developers into \`${into}\`, one at a time, in this order, and call the tool for every one of them also when an earlier one was refused:`,
    ...branches.map(
      ({ branch, commit }, i) =>
        `${i + 1}. handoff_worktree_merge(branch="${branch}", into="${into}"${commit ? `, commit="${commit}"` : ''}${allow})`,
    ),
    ``,
    `Without the MCP tool use the CLI: \`handoff-mcp worktree merge --branch <branch> --into ${into} --commit <commit>${allowDefaultBranch ? ' --allow-default-branch' : ''} --project-dir .\`.`,
    allowDefaultBranch
      ? `The user approved merging into this default branch for this session.`
      : `Do not pass allow_default_branch: the user has not approved a merge into a default branch.`,
    `This tool is your only write operation: never run git merge, git worktree remove, git branch -d, git reset, git stash, git checkout or git push, and never edit, move or delete a file. A refusal is an answer to report, not something to work around.`,
    `When a call timed out or gave no answer, or was refused with in_progress because another merge is running, make the same call again until it answers: with \`commit\` a branch that was merged meanwhile answers already_merged.`,
    `Report one result per branch from the tool's answer: branch, status, reason, files, message, before, after, worktree_removed (cleanup.removed) and kept_files (cleanup.kept_files). When a call fails, report status "error" with the error text as message.`,
  ].join('\n');
}

/** What the tester and the reviewer are told about the merged tree. */
function buildMergedWorkSection({ into, head, mergedIds, unmerged }) {
  return [
    `## Merged developer work (dev_isolation: worktree)`,
    `The developers' branches were merged into ${into} (HEAD ${head}); the primary working tree holds the merged result. Verify that tree.`,
    `Merged tasks: ${mergedIds.join(', ') || 'none'}.`,
    ...(unmerged.length > 0
      ? [
          `Not merged, so not in this tree: do not verify these or report findings for them.`,
          ...unmerged.map((u) => `- ${u.task_id} (${u.reason}${u.files.length > 0 ? `: ${u.files.join(', ')}` : ''})`),
        ]
      : []),
    `Do not edit, create or delete any file in this tree: a change left here would block the next merge and be missing where the next developers start. Report findings instead.`,
  ].join('\n');
}

/** How step 4 of the closer changes for a session with isolated developers. */
function buildUnmergedCloserSection({ into, unmerged }) {
  const merged = `Every task not listed as unmerged was merged into ${into}: close it as step 4 says, and if it still carries the label "awaiting-merge" remove that label in the same call.`;
  if (unmerged.length === 0) {
    return [`## Merged branches (dev_isolation: worktree; changes step 4)`, merged].join('\n');
  }
  return [
    `## Unmerged tasks (dev_isolation: worktree; changes step 4)`,
    `The work of these tasks is not merged into ${into}:`,
    ...unmerged.map(
      (u) => `- ${u.task_id}: ${u.branches.join(', ') || 'no branch reported'} — ${u.reason}${u.files.length > 0 ? `: ${u.files.join(', ')}` : ''}`,
    ),
    `Never set these to \`done\`, whatever their criteria say: in one \`handoff_update_task\` call set \`status: "review"\` with the label "awaiting-merge" (keeping the labels the task has) and \`notes_append\` naming the branch and what blocked the merge. Report \`status_set: "review"\` and \`awaiting_merge: true\`. A task that waits for a design decision stays in progress instead.`,
    merged,
  ].join('\n');
}

// --- END INLINE: merge-stage ---

export {
  DEV_ISOLATION_WORKTREE,
  MERGE_SCHEMA,
  applyIsolationCheck,
  buildIsolationSection,
  buildMergePrompt,
  buildMergedWorkSection,
  buildSharedTreeSection,
  buildUnmergedCloserSection,
  createMergeState,
  foldMergeResult,
  unmergedReworkNotes,
  parseWorktreeSection,
  pendingBranches,
  recordBranches,
  resolveIsolation,
  resolveIsolationCheck,
  unmergedTasks,
};
