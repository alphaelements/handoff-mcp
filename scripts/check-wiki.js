#!/usr/bin/env node
/*
 * Checks the pages of the public wiki against the program.
 *
 *   node scripts/check-wiki.js <wiki directory> [--bin <handoff-mcp>]
 *
 * - links between pages and to headings lead somewhere, and every page can be
 *   reached from the sidebar
 * - every tool, command, option and setting a page names exists
 * - every JSON example is valid, and fits the tool named before it
 * - the generated pages are those of docs/reference/
 *
 * With --bin the `handoff-mcp` examples run too, page after page, each page in
 * a project of its own. Exit code 1 when something was found.
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const REFERENCE = fileURLToPath(new URL("../docs/reference", import.meta.url));

/** Anchor GitHub gives a heading. */
function anchor(heading) {
  return heading
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s_-]/gu, "")
    .trim()
    .replace(/\s/g, "-");
}

/** The code blocks of a page as {lang, text, line}, and the text without them. */
function split(text) {
  const blocks = [];
  const prose = [];
  let open = null;
  text.split("\n").forEach((line, index) => {
    const fence = /^\s*(`{3,}|~{3,})\s*(\S*)/.exec(line);
    if (open) {
      if (fence && fence[1].startsWith(open.fence) && !fence[2]) {
        blocks.push(open);
        open = null;
      } else {
        open.lines.push(line);
      }
      prose.push("");
    } else if (fence) {
      open = { fence: fence[1], lang: fence[2], lines: [], line: index + 1 };
      prose.push("");
    } else {
      prose.push(line);
    }
  });
  return { blocks, prose };
}

function anchorsOf(text) {
  const seen = new Map();
  const anchors = new Set();
  for (const line of split(text).prose) {
    const heading = /^#{1,6}\s+(.*)$/.exec(line);
    if (!heading) continue;
    const base = anchor(heading[1]);
    const count = seen.get(base) || 0;
    seen.set(base, count + 1);
    anchors.add(count ? `${base}-${count}` : base);
  }
  return anchors;
}

function checkLinks(pages) {
  const problems = [];
  const reached = new Set(["Home", "_Sidebar", "_Footer"]);
  const anchors = new Map([...pages].map(([name, text]) => [name, anchorsOf(text)]));
  for (const [name, text] of pages) {
    split(text).prose.forEach((line, index) => {
      for (const [, target] of line.replace(/`[^`]*`/g, "").matchAll(/\]\(([^)\s]+)\)/g)) {
        if (/^(https?|mailto):/.test(target)) continue;
        const [page, fragment] = target.split("#");
        const to = page || name;
        if (!pages.has(to)) problems.push(`${name}:${index + 1}: no page ${to}`);
        else if (fragment && !anchors.get(to).has(fragment))
          problems.push(`${name}:${index + 1}: no heading #${fragment} in ${to}`);
        if (name === "_Sidebar") reached.add(to);
      }
    });
  }
  for (const [name, text] of pages) {
    if (!reached.has(name) && !/^This page has moved to /m.test(text))
      problems.push(`${name}: is not in the sidebar`);
  }
  return problems;
}

/** What the program knows, read from the generated pages. */
function known() {
  const read = (name) => fs.readFileSync(path.join(REFERENCE, name), "utf8").replace(/\r\n/g, "\n");
  const tools = new Map();
  let tool = null;
  for (const line of read("Reference-Tools.md").split("\n")) {
    const heading = /^### `(\w+)`/.exec(line);
    if (heading) tools.set(heading[1], (tool = { all: new Set(["project_dir"]), required: [] }));
    const argument = /^\| `(\w+)`( \(required\))? \|/.exec(line);
    if (argument && tool) {
      tool.all.add(argument[1]);
      if (argument[2]) tool.required.push(argument[1]);
    }
  }
  // The table of commands with a tool, and the usage text of those without one.
  const listed = /^(?:\| `handoff-mcp ([^`]+)`| {4}handoff-mcp ([a-z][a-z-]* [a-z][a-z-]*))/gm;
  const commands = new Set([...read("Reference-CLI.md").matchAll(listed)].map((m) => m[1] || m[2]));
  const settings = [...read("Reference-Configuration.md").matchAll(/^\| `([^`]+)` \|/gm)].map((m) => m[1]);
  return { tools, commands, settings };
}

function checkNames(pages, { tools, commands, settings }) {
  const problems = [];
  const extra = ["setup", "release-check", "--version", "--help"];
  const isSetting = (key) =>
    settings.some((s) => {
      const pattern = s.split("*").map((p) => p.replace(/\./g, "\\."));
      return new RegExp(`^${pattern.join(".+")}$`).test(key);
    });
  for (const [name, text] of pages) {
    if (name.startsWith("Reference-")) continue;
    text.split("\n").forEach((line, index) => {
      const at = `${name}:${index + 1}`;
      for (const [word] of line.matchAll(/\bhandoff_[a-z_]+\b/g))
        if (!tools.has(word) && !["handoff_root", "handoff_notes"].includes(word) && !word.endsWith("_"))
          problems.push(`${at}: no tool ${word}`);
      for (const [, first, second] of line.matchAll(/\bhandoff-mcp (--?[a-z]+|[a-z][a-z-]*)(?: ([a-z][a-z-]*))?/g)) {
        const isCommand =
          extra.includes(first) || commands.has(first) || commands.has(`${first} ${second}`);
        if (!isCommand && /(^|`|\$ )\s*handoff-mcp /.test(line)) problems.push(`${at}: no command ${first} ${second || ""}`);
      }
      for (const [, key] of line.matchAll(/"((?:settings|trace|commands|release|onboarding|session_loop|roadmap|calendar)\.[a-z_.]+)":/g))
        if (!isSetting(key)) problems.push(`${at}: no setting ${key}`);
    });
  }
  return problems;
}

/** JSON examples: the tool is the last one named in the lines before. */
function checkJson(pages, { tools }) {
  const problems = [];
  for (const [name, text] of pages) {
    const { blocks } = split(text);
    const lines = text.split("\n");
    for (const block of blocks.filter((b) => b.lang === "json")) {
      const at = `${name}:${block.line}`;
      let example;
      try {
        example = JSON.parse(block.lines.join("\n"));
      } catch (e) {
        problems.push(`${at}: ${e.message}`);
        continue;
      }
      const nearby = lines.slice(Math.max(0, block.line - 9), block.line + block.lines.length + 4);
      const named = [...nearby.join("\n").matchAll(/\bhandoff_\w+/g)].map((m) => m[0]);
      const candidates = [...new Set(named)].filter((t) => tools.has(t));
      const fits = (t) =>
        Object.keys(example).every((k) => tools.get(t).all.has(k)) &&
        tools.get(t).required.every((k) => k in example);
      if (example.id && example.title) continue; // an answer, not a call
      if (candidates.length && !candidates.some(fits))
        problems.push(`${at}: the example fits none of ${candidates.join(", ")}`);
    }
  }
  return problems;
}

function checkGenerated(pages) {
  return fs
    .readdirSync(REFERENCE)
    .map((file) => file.replace(/\.md$/, ""))
    .filter((name) => {
      const master = fs.readFileSync(path.join(REFERENCE, `${name}.md`), "utf8");
      return pages.get(name) !== master.replace(/\r\n/g, "\n");
    })
    .map((name) => `${name}: differs from docs/reference/${name}.md; copy it again`);
}

/** `handoff-mcp` command lines of a bash block, continued lines joined. */
function commandsOf(block) {
  const text = block.lines.map((line) => line.replace(/^ {2}(?=handoff-mcp)/, "")).join("\n");
  const found = [];
  let command = "";
  for (const line of text.split("\n")) {
    if (!command && !line.startsWith("handoff-mcp ")) continue;
    command += (command ? "\n" : "") + line;
    const quotes = (command.match(/'/g) || []).length % 2 || (command.replace(/'[^']*'/g, "").replace(/\\"/g, "").match(/"/g) || []).length % 2;
    if (!quotes && !line.endsWith("\\")) {
      found.push(command);
      command = "";
    }
  }
  return found;
}

/** What the examples of a page start from. */
function prepare(run, root) {
  const project = path.join(root, "address-book");
  const other = path.join(root, "mail");
  for (const dir of [project, other]) fs.mkdirSync(dir);
  run(other, 'handoff-mcp init --project-name "Mail"');
  return project;
}

const REQUIREMENTS = `# Address Book Requirements

### REQ-001 Find a contact by name

- priority: P0

#### Acceptance criteria

- With "ann" in the search field, "Ann Lee" is listed
- With an unknown name the list is empty

### REQ-002 No contact is stored twice

- priority: P1

#### Acceptance criteria

- Saving an existing contact is refused
`;

/** Examples that end with an error on purpose, or need another machine. */
const EXPECTED = [
  [/release-check/, [0, 1]],
  [/setup --check/, [0, 1]],
  [/trace lint/, [0, 1]],
  [/worktree merge/, null],
  [/handoff-mcp setup$/, null],
  [/<[a-z -]+>/, null],
];

function runExamples(pages, bin) {
  const problems = [];
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "wiki-"));
  const home = path.join(root, "home");
  fs.mkdirSync(home);
  const tools = path.join(root, "bin");
  fs.mkdirSync(tools);
  fs.symlinkSync(path.resolve(bin), path.join(tools, "handoff-mcp"));
  const env = { ...process.env, HOME: home, PATH: `${tools}${path.delimiter}${process.env.PATH}` };
  const run = (cwd, command) => spawnSync("bash", ["-c", command], { cwd, env, encoding: "utf8", timeout: 60000 });
  let count = 0;
  for (const [name, text] of pages) {
    const commands = split(text)
      .blocks.filter((b) => b.lang === "bash")
      .flatMap((b) => commandsOf(b).map((command) => ({ command, line: b.line })));
    if (!commands.length || name.startsWith("Reference-")) continue;
    const area = fs.mkdtempSync(path.join(root, "page-"));
    const project = prepare(run, area);
    const plan = /```markdown\n(# Address Book Roadmap[\s\S]*?)```/.exec(pages.get("Roadmap") || "");
    fs.writeFileSync(path.join(project, "req.md"), REQUIREMENTS);
    if (plan) fs.writeFileSync(path.join(project, "roadmap.md"), plan[1]);
    if (!commands.some(({ command }) => command.startsWith("handoff-mcp init"))) {
      run(project, 'handoff-mcp init --project-name "Address Book"');
      if (name !== "Roadmap") {
        const setup = [
          "handoff-mcp config update --updates '{\"trace.profile\":\"minimal\"}'",
          "handoff-mcp milestone add --name v1.0 --date 2027-01-31",
        ];
        if (!text.includes("--body-file req.md"))
          setup.push('handoff-mcp doc save --slug address-book-requirements --title "Address Book Requirements" --doc-type spec --layer requirement --body-file req.md');
        if (name !== "Tasks")
          setup.push(
            "handoff-mcp task update --title One --requirement-ids REQ-001 --estimate-hours 1",
            "handoff-mcp task update --title Two --requirement-ids REQ-002 --estimate-hours 1",
          );
        if (name.startsWith("Roadmap") || name === "Split-the-Work")
          setup.push('handoff-mcp doc save --slug roadmap --title "Address Book Roadmap" --doc-type plan --layer requirement --body-file roadmap.md');
        if (name === "Traceability")
          setup.push(
            "handoff-mcp trace record --results '[{\"item\":\"REQ-001#AC1\",\"result\":\"pass\"}]'",
            "sed -i.bak 's/is listed/is listed first/; s/Find a contact by name/Find a contact by name or number/' req.md && handoff-mcp doc save --doc-id address-book-requirements --layer requirement --body-file req.md",
          );
        if (name === "Accept-and-Release") setup.push("handoff-mcp milestone remove --name v1.0");
        for (const command of setup) {
          const { status, stdout, stderr } = run(project, command);
          if (status !== 0) problems.push(`${name}: preparation failed: ${command}\n${stdout}${stderr}`);
        }
      }
    }
    for (const { command, line } of commands) {
      const rule = EXPECTED.find(([pattern]) => pattern.test(command));
      if (rule && !rule[1]) continue;
      count += 1;
      const { status, stdout, stderr } = run(project, command);
      if (!(rule ? rule[1] : [0]).includes(status))
        problems.push(`${name}:${line}: exit ${status}: ${command}\n    ${(stdout + stderr).trim().slice(0, 400)}`);
    }
  }
  fs.rmSync(root, { recursive: true, force: true });
  return { problems, count };
}

function readPages(dir) {
  const files = fs.readdirSync(dir).filter((file) => file.endsWith(".md")).sort();
  return new Map(
    files.map((file) => [file.slice(0, -3), fs.readFileSync(path.join(dir, file), "utf8").replace(/\r\n/g, "\n")]),
  );
}

function check(pages) {
  const names = known();
  return [...checkLinks(pages), ...checkNames(pages, names), ...checkJson(pages, names), ...checkGenerated(pages)];
}

function main(argv) {
  const at = argv.indexOf("--bin");
  const bin = at >= 0 ? argv.splice(at, 2)[1] : null;
  if (argv.length !== 1) {
    console.error("usage: check-wiki.js <wiki directory> [--bin <handoff-mcp>]");
    return 2;
  }
  const pages = readPages(argv[0]);
  const problems = check(pages);
  if (bin) {
    const examples = runExamples(pages, bin);
    problems.push(...examples.problems);
    console.log(`${examples.count} example commands ran`);
  }
  for (const problem of problems) console.log(problem);
  console.log(`${pages.size} pages, ${problems.length} problem(s)`);
  return problems.length ? 1 : 0;
}

if (process.argv[1] && fs.realpathSync(process.argv[1]) === fileURLToPath(import.meta.url))
  process.exit(main(process.argv.slice(2)));
export { anchor, split, checkLinks, checkNames, checkJson, commandsOf, known };
