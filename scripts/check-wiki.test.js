import assert from "node:assert/strict";
import { test } from "node:test";
import { anchor, checkJson, checkLinks, checkNames, commandsOf, known, split } from "./check-wiki.js";

const names = known();
const wiki = (pages) => new Map(Object.entries(pages));

test("anchors are those of GitHub", () => {
  assert.equal(anchor("`.handoff/` and Git"), "handoff-and-git");
  assert.equal(anchor("What you decide?"), "what-you-decide");
});

test("a broken link, a broken anchor and a page nobody links are found", () => {
  const problems = checkLinks(
    wiki({ _Sidebar: "[A](A)", A: "# A\n[x](B) [y](#none) [z](A#a) `[no](Link)`", C: "# C" }),
  );
  assert.deepEqual(problems, ["A:2: no page B", "A:2: no heading #none in A", "C: is not in the sidebar"]);
});

test("names that the program does not know are found", () => {
  const text = "`handoff_lod_context`\nhandoff-mcp task lst\nhandoff-mcp task list\n{\"settings.nope\": 1}\n{\"commands.test\": 1}";
  assert.deepEqual(checkNames(wiki({ A: text }), names), [
    "A:1: no tool handoff_lod_context",
    "A:2: no command task lst",
    "A:4: no setting settings.nope",
  ]);
});

test("a JSON example has to be valid and to fit its tool", () => {
  const page = (json) => wiki({ A: `\`handoff_get_task\`:\n\n\`\`\`json\n${json}\n\`\`\`\n` });
  assert.deepEqual(checkJson(page('{"task_id": "t1"}'), names), []);
  assert.match(checkJson(page('{"task": "t1"}'), names)[0], /fits none of handoff_get_task/);
  assert.equal(checkJson(page('{"task_id": }'), names).length, 1);
});

test("commands are taken over several lines", () => {
  const text = "```bash\nls\nhandoff-mcp a \\\n  --b '[\n1]'\nhandoff-mcp c\n```";
  const [block] = split(text).blocks;
  assert.deepEqual(commandsOf(block), ["handoff-mcp a \\\n  --b '[\n1]'", "handoff-mcp c"]);
});
