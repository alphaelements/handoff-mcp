// ============================================================
// design-decisions — choices the spec leaves open, in session-execute
// ============================================================
// SINGLE SOURCE OF TRUTH. See lib/verdict-logic.js for why this file is
// mirrored rather than imported: the Workflow runtime rejects import()/require,
// and session-execute.js has a top-level `return` so Node cannot import it.
//
// Edit THIS file, then run `scripts/sync-workflow-inline.sh` to sync.
//
// Everything between the INLINE markers must be self-contained: no imports, no
// runtime globals (agent/phase/parallel/log/args), no module-level mutable state.
//
// The rules for the manager are in skills/design-decisions/SKILL.md; this module
// carries them to the agents of the workflow and carries their reports back.

// --- BEGIN INLINE: design-decisions ---

const DECISION_MODES = Object.freeze(['board', 'ask']);
const DEFAULT_DECISION_MODE = 'board';

/** What never goes on with a recommendation, in either mode. */
const STOP_DECISIONS = Object.freeze([
  'push',
  'publishing (a release, a package, a deploy)',
  'irreversible deletion',
  'an irreversible data migration',
  'costs or contracts',
  'rewriting a baseline the user approved (a golden image, an approved spec or value)',
  'merging into the default branch',
  'anything a `stop` section of the plan document names',
]);

const DECISION_MODE_RULES = Object.freeze({
  board:
    'Under `board`: implement the option you recommend, finish the task, and report the decision with\n' +
    '`"implemented": true`. The user confirms or changes it later.',
  ask:
    'Under `ask`: do not implement the part that depends on it. Finish what does not, and report the\n' +
    'decision with `"implemented": false`. The manager asks the user.',
});

/**
 * The mode of this run. Leaving it out means `board`, the built-in default; the
 * manager resolves the argument, the plan and config.toml before it passes one.
 */
function resolveDecisionMode(value) {
  if (value === undefined || value === null || value === '') return DEFAULT_DECISION_MODE;
  if (DECISION_MODES.includes(value)) return value;
  throw new Error(
    `session-execute: unknown decision_mode ${JSON.stringify(value)}. Expected one of: ${DECISION_MODES.join(', ')}.`,
  );
}

/** A decision whose part is left undone until the user answers. */
function isWaitingDecision(decision, mode) {
  return decision.implemented === false && (mode === 'ask' || decision.stop === true);
}

/** One line per decision, for the prompts that only need to know its state. */
function decisionLine(decision, mode) {
  let state = `implemented as recommended (${decision.recommended || 'no option named'})`;
  if (isWaitingDecision(decision, mode)) state = 'waits for the user, deliberately not implemented';
  else if (decision.implemented !== true) state = 'not implemented';
  return `- ${decision.task_id || '(task not named)'}: ${decision.title} — ${state}`;
}

/** The section of a developer prompt. `reported` repeats earlier rounds on a rework. */
function buildDecisionSection(mode, reported) {
  const example = JSON.stringify({
    task_id: '<task id>',
    title: '<what is decided>',
    context: '<why the spec does not settle it>',
    options: [{ label: '<option>', pros: '<good>', cons: '<bad>' }],
    recommended: '<the label of one option>',
    switch_cost: '<what to change to take another option, and about how long>',
    files: ['<path: the functions or tests that are this decision\'s own>'],
    implemented: true,
    stop: false,
  });
  const lines = [
    `## Design decisions (decision_mode: ${mode})`,
    `A design decision is a choice that the spec, the requirements and your instructions do not settle and`,
    `whose answer changes what users see or how costly a later change is. What they do settle, internal names`,
    `and small implementation details are not design decisions.`,
    DECISION_MODE_RULES[mode],
    `Never go on with a recommendation, in either mode, for:`,
    ...STOP_DECISIONS.map((s) => `- ${s}`),
    `Leave such an operation undone and report it with \`"implemented": false\` and \`"stop": true\`.`,
    `A task with a part left undone has status \`blocked\`, and the done_criteria that depend on it are`,
    `\`met: false\`. The wait itself is not a finding and not a pending follow-up.`,
    `The manager files every decision on the Review Board from your report: never call \`handoff_review_add\`.`,
    ``,
    `In each \`## dev result:\` block, report the decisions of that task as a JSON array under this heading,`,
    `with the texts in the response language. Keep the heading exactly as written here. With nothing to`,
    `report, write \`- None\` and nothing else under it:`,
    `### Design decisions`,
    '```json',
    `[${example}]`,
    '```',
    `The manager files your words as they are. Name two options or more and give every option its`,
    `\`pros\` and \`cons\`, with \`recommended\` as the label of one of them. Always fill \`switch_cost\``,
    `and \`files\` (name your own functions or tests, so that decisions sharing a file can be told apart).`,
    `For a \`stop\` entry, one option is not to carry it out.`,
  ];
  if (Array.isArray(reported) && reported.length > 0) {
    lines.push(
      ``,
      `Already reported. Keep the same title for the same decision, report it again when its state changed,`,
      `and leave a waiting one unimplemented:`,
      ...reported.map((d) => decisionLine(d, mode)),
    );
  }
  return lines.join('\n');
}

/** A body that says there is nothing, and nothing else. */
const NOTHING_REPORTED = /^[("'`*_]*(?:none|n\/a|(?:該当)?なし)[)"'`*_.。]*$/i;
const THEMATIC_BREAK = /^[ \t]*(?:-{3,}|\*{3,}|_{3,})[ \t]*$/gm;
const CODE_FENCE = /```(?:json)?[ \t]*\n([\s\S]*?)\n[ \t]*```/g;
const BULLET = /^[-*][ \t]+/;

/** How much of the text left beside the JSON is quoted to the manager. */
const OUTSIDE_EXCERPT_MAX = 80;

/**
 * The entries of one `### Design decisions` body: an empty list for "None", null
 * when the body cannot be read, which the caller reports as a problem. Every code
 * block is read. An empty result counts only when the body says nothing else:
 * text after "None" may be a decision.
 */
function parseDecisionBody(body) {
  const text = body.replace(THEMATIC_BREAK, '').trim();
  const unbulleted = text.replace(BULLET, '');
  if (NOTHING_REPORTED.test(unbulleted)) return [];
  const fenced = [...text.matchAll(CODE_FENCE)].map((m) => m[1]);
  const titled = (e) => e !== null && typeof e === 'object' && typeof e.title === 'string' && e.title.trim() !== '';
  const entries = [];
  for (const raw of fenced.length > 0 ? fenced : [unbulleted]) {
    let parsed;
    try {
      parsed = JSON.parse(raw);
    } catch {
      return null;
    }
    const list = Array.isArray(parsed) ? parsed : [parsed];
    if (!list.every(titled)) return null;
    entries.push(...list);
  }
  if (entries.length === 0 && fenced.length > 0 && text.replace(CODE_FENCE, '').trim() !== '') return null;
  return entries;
}

/**
 * What a body that has code blocks says beside them, as one line cut to an
 * excerpt: nothing there is parsed, so it may be a decision nobody filed.
 * Blank lines, separators and bare punctuation say nothing.
 */
function textOutsideJson(body) {
  const rest = body.replace(THEMATIC_BREAK, '');
  if (rest.search(CODE_FENCE) === -1) return '';
  const text = rest.replace(CODE_FENCE, ' ').replace(/\s+/g, ' ').trim();
  if (!/[\p{L}\p{N}]/u.test(text)) return '';
  return text.length > OUTSIDE_EXCERPT_MAX ? `${text.slice(0, OUTSIDE_EXCERPT_MAX)}…` : text;
}

/** The text of a line that is written as a heading (`#`, bold, or the bare words), else null. */
function headingText(line) {
  const marked = line.match(/^[ \t]*(?:#{1,6}[ \t]+(.*)|\*\*([^*]+)\*\*)/);
  if (marked) return marked[1] ?? marked[2];
  return /^[ \t]*(?:design[ \t_-]*decisions?|設計判断)[ \t]*[:：]?[ \t]*$/i.test(line) ? line : null;
}

/**
 * The `### Design decisions` sections of a report, each with the task of its
 * `## dev result:` block, and the headings that name design decisions without
 * being that exact one: what stands under them is not read, so the caller reports
 * them. Code fences are not tracked: no line of a JSON block can look like a
 * heading, and an unclosed fence elsewhere in the report must not hide a section.
 */
function decisionSections(report) {
  const sections = [];
  const nearMisses = [];
  let blockTask = null;
  let open = null;
  for (const line of report.split('\n')) {
    const block = line.match(/^##[ \t]+dev[ \t]+result[ \t]*:[ \t]*[`*]*([\w.+-]+)/i);
    const exact = /^###[ \t]+design[ \t]+decisions[ \t]*$/i.test(line.trimEnd());
    if (!block && !exact && /design[ \t_-]*decisions?|設計判断/i.test(headingText(line) ?? '')) {
      nearMisses.push({ blockTask, heading: line.trim() });
    }
    if (/^#{1,3}[ \t]/.test(line)) {
      if (block) blockTask = block[1];
      open = null;
      if (exact) {
        open = { blockTask, body: [] };
        sections.push(open);
      }
    } else if (open) {
      open.body.push(line);
    }
  }
  return { sections: sections.map((s) => ({ blockTask: s.blockTask, body: s.body.join('\n') })), nearMisses };
}

/** The underlying task a decision belongs to; a bundled `t1+t2` names both. */
function decisionTaskId(stated, blockTask, owned) {
  const known = owned.flatMap((id) => String(id).split('+'));
  if (known.includes(stated)) return stated;
  if (known.includes(blockTask)) return blockTask;
  return known.length === 1 ? known[0] : null;
}

/**
 * The decisions of the developer reports. `reports[i]` is the report text for the
 * tasks `owners[i]`. A report without the section carries none. A section that
 * cannot be read, or an entry that does not say what happened, is returned in
 * `problems` so that the manager reads the report itself.
 */
function extractDesignDecisions(reports, owners) {
  const decisions = [];
  const problems = [];
  reports.forEach((report, i) => {
    if (typeof report !== 'string') return;
    const owned = owners[i] || [];
    const { sections, nearMisses } = decisionSections(report);
    for (const miss of nearMisses) {
      problems.push(
        `the report for ${miss.blockTask || owned.join(', ')} has the heading "${miss.heading}" instead of ` +
          `"### Design decisions", so what stands under it was not read; read the report and file its decisions by hand`,
      );
    }
    for (const section of sections) {
      const entries = parseDecisionBody(section.body);
      if (entries === null) {
        problems.push(
          `the "Design decisions" section of the report for ${section.blockTask || owned.join(', ')} cannot be ` +
            `read; read the report and file its decisions by hand`,
        );
        continue;
      }
      const outside = textOutsideJson(section.body);
      if (outside !== '') {
        problems.push(
          `the "Design decisions" section of the report for ${section.blockTask || owned.join(', ')} has text ` +
            `outside its JSON, which was not read: "${outside}"; file by hand any decision it names`,
        );
      }
      for (const e of entries) {
        const decision = {
          task_id: decisionTaskId(e.task_id, section.blockTask, owned),
          title: e.title.trim(),
          ...(typeof e.context === 'string' ? { context: e.context } : {}),
          options: Array.isArray(e.options) ? e.options : [],
          recommended: typeof e.recommended === 'string' ? e.recommended : null,
          switch_cost: typeof e.switch_cost === 'string' ? e.switch_cost : null,
          files: Array.isArray(e.files) ? e.files : [],
          implemented: typeof e.implemented === 'boolean' ? e.implemented : null,
          stop: e.stop === true,
        };
        if (decision.task_id === null) {
          problems.push(`"${decision.title}" (reported for ${owned.join(', ')}) names no task of the session`);
        }
        if (decision.implemented === null || (e.stop !== undefined && typeof e.stop !== 'boolean')) {
          problems.push(`"${decision.title}" does not say with true or false whether it was implemented and stops`);
        }
        decisions.push(decision);
      }
    }
  });
  return { decisions, problems };
}

/** Earlier decisions with the later report of the same task and title in their place. */
function mergeDesignDecisions(earlier, later) {
  const key = (d) => `${d.task_id}\n${d.title.toLowerCase()}`;
  const merged = new Map();
  for (const d of [...earlier, ...later]) merged.set(key(d), d);
  return [...merged.values()];
}

/** Reports that contradict the rules, for the manager to settle before committing. */
function designDecisionWarnings(decisions, mode) {
  const warnings = [];
  for (const d of decisions) {
    const name = `${d.task_id || '(task not named)'} "${d.title}"`;
    if (d.stop && d.implemented === true) {
      warnings.push(
        `design_decisions: ${name} is on the stop list but the report says it was carried out: check it and ` +
          `do not commit it before the user answers`,
      );
    } else if (mode === 'ask' && d.implemented === true) {
      warnings.push(`design_decisions: ${name} was implemented although decision_mode is ask: ask before committing it`);
    } else if (mode === 'board' && d.implemented === false && !d.stop) {
      warnings.push(`design_decisions: ${name} was left unimplemented although it is not on the stop list`);
    }
  }
  return warnings;
}

/** The Review Board category of a design decision on a default board. */
const DECISION_ITEM_CATEGORY = '設計判断';

/** The fixed words of an item, by the language of the reports; any other language gets English. */
const ITEM_WORDS = Object.freeze({
  English: Object.freeze({
    decide: 'To decide',
    inUse: 'recommended; the work goes on with this',
    advised: 'recommended',
    good: 'good',
    bad: 'bad',
    switching: 'To switch',
    changed: 'Changes of this decision',
    touched: 'Files',
  }),
  Japanese: Object.freeze({
    decide: '決めること',
    inUse: '推奨。この案で進めています',
    advised: '推奨',
    good: '良い点',
    bad: '困る点',
    switching: '別の案にする場合',
    changed: 'この判断の変更箇所',
    touched: '対象ファイル',
  }),
});

/** Report text as one line that cannot open a heading, a code block or a comment on the board. */
function oneLine(value) {
  if (typeof value !== 'string') return '';
  return value.replace(/<!--/g, '<! --').replace(/-->/g, '-- >').replace(/\s+/g, ' ').trim();
}

/**
 * How the manager files a decision: `provisional` (the work goes on with the
 * recommendation), `waiting` (a stop-list operation that was not carried out),
 * or null when there is nothing to file.
 */
function filingKind(decision, mode) {
  if (decision.stop) return decision.implemented === false ? 'waiting' : null;
  return mode === 'board' && decision.implemented === true ? 'provisional' : null;
}

/** A recommendation mark at the end of a label; the item sets its own. */
const WRITTEN_MARK = /\s*[(（]\s*(?:recommended(?:; the work goes on with this)?|推奨(?:。[^()（）]*)?)\s*[)）]$/i;

/** The name of an option, as a label or a recommendation gives it. */
const optionName = (value) => oneLine(value).replace(WRITTEN_MARK, '');

function itemOptions(decision) {
  return decision.options.map((o) => ({ label: optionName(o?.label), pros: oneLine(o?.pros), cons: oneLine(o?.cons) }));
}

const itemFiles = (decision) => decision.files.map(oneLine).filter(Boolean);

/** The option `recommended` names: the equal one, else the only one starting with it; else -1. */
function recommendedIndex(options, recommended) {
  const wanted = optionName(recommended);
  if (wanted === '') return -1;
  const equal = options.findIndex((o) => o.label === wanted);
  if (equal !== -1) return equal;
  const starting = options.flatMap((o, i) => (o.label.startsWith(wanted) ? [i] : []));
  return starting.length === 1 ? starting[0] : -1;
}

/** What an entry that has to be filed still lacks. */
function missingItemParts(decision, mode) {
  const kind = filingKind(decision, mode);
  if (kind === null) return [];
  const missing = [];
  if (!decision.task_id) missing.push('task_id');
  const options = itemOptions(decision);
  if (options.length < 2) missing.push('two or more options');
  options.forEach((o, i) => {
    if (o.label === '') {
      missing.push(`label of option ${i + 1}`);
      return;
    }
    if (o.pros === '') missing.push(`pros of "${o.label}"`);
    if (o.cons === '') missing.push(`cons of "${o.label}"`);
  });
  const labels = options.map((o) => o.label).filter(Boolean);
  if (new Set(labels).size < labels.length) missing.push('a different label for each option');
  if (recommendedIndex(options, decision.recommended) === -1) missing.push('recommended (the label of one option)');
  if (oneLine(decision.switch_cost) === '') missing.push('switch_cost');
  // Only work that was done has changes to tell apart from those of other decisions.
  if (kind === 'provisional' && itemFiles(decision).length === 0) missing.push('files');
  return missing;
}

/**
 * The arguments of `handoff_review_add` for a decision, or null when there is
 * nothing to file or a part is missing. The recommended option comes first and
 * is marked in the choice itself, so the body stays complete on a server that
 * knows neither `recommended` nor `provisional`.
 */
function reviewItemOf(decision, mode, language) {
  const kind = filingKind(decision, mode);
  if (kind === null || missingItemParts(decision, mode).length > 0) return null;
  const words = ITEM_WORDS[language] || ITEM_WORDS.English;
  const provisional = kind === 'provisional';
  const options = itemOptions(decision);
  const first = recommendedIndex(options, decision.recommended);
  const ordered = [options[first], ...options.filter((_, i) => i !== first)];
  const marked = `${ordered[0].label} (${provisional ? words.inUse : words.advised})`;
  const files = itemFiles(decision);
  const paragraphs = [
    `${words.decide}: ${oneLine(decision.context) || oneLine(decision.title)}`,
    [marked, ...ordered.slice(1).map((o) => o.label)].map((choice) => `- [ ] ${choice}`).join('\n'),
    ...ordered.map((o) => `**${o.label}**: ${words.good}: ${o.pros} / ${words.bad}: ${o.cons}`),
    `${words.switching}: ${oneLine(decision.switch_cost)}`,
  ];
  if (files.length > 0) paragraphs.push(`${provisional ? words.changed : words.touched}: ${files.join(', ')}`);
  return {
    title: oneLine(decision.title),
    category: DECISION_ITEM_CATEGORY,
    item_type: 'decision',
    task_id: decision.task_id,
    recommended: marked,
    ...(provisional ? { provisional: true } : {}),
    body: paragraphs.join('\n\n'),
  };
}

/** Each decision with the item to file (`review_item`), and what it lacks when that is why there is none. */
function withReviewItems(decisions, mode, language) {
  return decisions.map((d) => {
    const missing = missingItemParts(d, mode);
    return {
      ...d,
      review_item: reviewItemOf(d, mode, language),
      ...(missing.length > 0 ? { review_item_missing: missing } : {}),
    };
  });
}

/** One warning per decision that has to be filed and cannot be as it was reported. */
function reviewItemWarnings(decisions, mode) {
  return decisions.flatMap((d) => {
    const missing = missingItemParts(d, mode);
    if (missing.length === 0) return [];
    return [
      `design_decisions: ${d.task_id || '(task not named)'} "${d.title}" has no item ready to file, the ` +
        `report lacks: ${missing.join(', ')}; complete them from the report and the code, then file it in ` +
        `the shape of section 4 of the design-decisions skill`,
    ];
  });
}

/** The task ids of the session (bundled ids included) that wait for an answer. */
function waitingTaskIds(decisions, mode, taskIds) {
  const waiting = new Set(decisions.filter((d) => isWaitingDecision(d, mode)).map((d) => d.task_id));
  return taskIds.filter((id) => String(id).split('+').some((part) => waiting.has(part)));
}

/** The section of the tester and reviewer prompts; '' when nothing was reported. */
function renderDecisionsForVerifiers(decisions, mode) {
  if (decisions.length === 0) return '';
  return [
    `## Design decisions reported by the developers (decision_mode: ${mode})`,
    ...decisions.map((d) => decisionLine(d, mode)),
    `The manager files these for the user. A part that waits for the user, and the done_criteria that depend`,
    `on it, are not a finding: do not reject the session for them. Report a finding when the spec does settle`,
    `a listed choice, when something is left undone that neither is on the stop list nor is under \`ask\`, or`,
    `when an operation of the stop list was carried out.`,
  ].join('\n');
}

/** The section of the closer prompt; '' when no task waits. */
function renderWaitingForCloser(decisions, mode) {
  const waiting = decisions.filter((d) => isWaitingDecision(d, mode));
  if (waiting.length === 0) return '';
  return [
    `## Tasks waiting for a design decision`,
    ...waiting.map((d) => `- ${d.task_id || '(task not named)'}: ${d.title}`),
    `These tasks wait for the user's answer. Do steps 1 to 3 and 4b for them, but set no status in step 4:`,
    `leave each in progress and report \`status_set: "in_progress"\`. The manager files the decision and`,
    `blocks the task.`,
  ].join('\n');
}

// --- END INLINE: design-decisions ---

export {
  DECISION_MODES,
  DEFAULT_DECISION_MODE,
  STOP_DECISIONS,
  resolveDecisionMode,
  isWaitingDecision,
  buildDecisionSection,
  extractDesignDecisions,
  mergeDesignDecisions,
  designDecisionWarnings,
  waitingTaskIds,
  renderDecisionsForVerifiers,
  renderWaitingForCloser,
  DECISION_ITEM_CATEGORY,
  ITEM_WORDS,
  missingItemParts,
  reviewItemOf,
  withReviewItems,
  reviewItemWarnings,
};
