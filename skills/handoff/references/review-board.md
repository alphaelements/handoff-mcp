# User Review Board

The review board is one plain Markdown file, `.handoff/review_board.md`, where
the AI puts questions and material for the user to review. The user answers in
any editor or in the Markdown preview: tick the checkbox, write a memo, or edit
an attribute. There is no frontmatter; `##` headings are categories and `###`
headings are items.

## Layout of an item

```markdown
### Choose the storage layout <!-- rb-id: R-001 -->
- priority: high
- assignee: erika
- task_id: t12
- date: 2026-11-17

Option A keeps everything in one file.

![mockup.png](review_board_assets/mockup.png)

- [ ] 確認済み

メモ:
```

- The stable id (`R-001`, one more than the highest id used so far) lives in an
  HTML comment on the heading line, so it is invisible in a preview.
- `priority`, `assignee`, `task_id` and `doc_id` appear only when given;
  `date` is always written. They are plain `- key: value` lines the user can
  edit.
- An item the user has answered has `- [x] 確認済み` or text after `メモ:`. A
  `decision` item is also answered once one of its choices is ticked. A choice may
  be nested and may start with `-`, `*`, `+` or a number.

## Tools

| tool | use |
|---|---|
| `handoff_review_init()` | create the board with the default categories (設計判断, 実装確認, テスト確認, その他); an existing board is left byte-identical. Optional: `handoff_review_add` creates the board on first use |
| `handoff_review_add(title, category, body?, priority?, assignee?, image_paths?, task_id?, doc_id?, item_type?)` | append an item at the end of the `##` section named `category` (created when missing); returns `{id, category, category_created, board_created, path}`. `item_type` (`decision` / `confirmation` / `information` / `action`) is stored as a first `- item_type:` line and read back by list and read; the body template is the caller's job. Write the choices of a `decision` unticked: a ticked one is the user's answer, so the item is rejected. `warnings` names a decision with fewer than two choices, a `task_id` or `doc_id` that does not exist, and `similarity_pct` / `threshold` in different units |
| `handoff_review_list(status_filter?, assignee_filter?, category_filter?)` | list the items with `{id, title, status, item_type, priority, assignee, date, has_images, category}` plus `{total, pending, answered}` counts, without loading the whole board; filters combine with AND, a missing board gives an empty list |
| `handoff_review_read(id? \| seq?, format?)` | read ONE item section without loading the whole board. `id` is the stable id (`R-001`), `seq` the 0-based index among `###` items (`id` wins when both are given). Returns `{seq, id, title, category, body, status, item_type, priority, assignee, date, task_id, doc_id, images[], checkbox_checked, memo, content_hash}`; `format: "meta"` omits `body` and `memo`. `status` is `answered` once the user ticked the checkbox, wrote a memo or, in a `decision` item, ticked a choice, else `pending`. An unknown id, an out-of-range `seq`, neither argument, or a missing board is an error |
| `handoff_review_update(id, expected_hash, updates)` | rewrite ONE item section under an optimistic lock; every other byte of the file is kept exactly and the file is replaced atomically. `updates` keys (at least one): `body`, `priority`, `assignee` (empty string removes the line), `checkbox_checked`, `memo` (empty clears it), `images` (replaces the body's image links; empty array removes them), `expected_image` / `actual_image` / `diff_image` (empty string removes the line). Returns `{id, updated[], status, checkbox_checked, content_hash}` |
| `handoff_review_resolve(id, decision, record_session_decision?)` | move ONE item (pending or answered) from the board to `.handoff/review_board_decisions.md`. The archive starts with `# Decisions`; each entry is `### <title> <!-- rb-id: R-NNN -->`, `- date:`, the item's `- item_type:` / `- task_id:` / `- doc_id:` (links back to the task and document) when it had them, `- original_id:` and the decision text followed by the checked body checkboxes (`**Selected choices:**`) and the memo (`**Memo:**`, quoted), newest entry first. The archive is written first, then the board (both atomically), so a failed board write keeps the entry and the item; a retry does not duplicate it. Resolved ids are never reused. Returns `{id, title, task_id, doc_id, memo, selected_choices[], decision: {decision, reason, confidence}, decisions_path, warnings[]}` (pass `decision` as-is to `handoff_save_context`); an unknown id or an empty decision is an error |

## Reading and updating one item

1. `handoff_review_read({id: "R-001"})` and keep its `content_hash`.
2. `handoff_review_update({id: "R-001", expected_hash: <content_hash>, updates: {...}})`.
3. If the user edited that item in the meantime, the call fails, writes nothing,
   and the error carries `current_hash`. Re-read the item (its body may have
   changed), reapply your change, and retry with the new hash. Edits to other
   items never cause a mismatch.

The `content_hash` returned by an update is the hash for the next update, so a
chain of updates needs no re-read. `handoff_review_update` rejects, and writes
nothing for, text that would restructure the board: a `##` or `###` heading
line, an unclosed code fence, or a checkbox line inside `memo`. The heading and
its `rb-id` comment never change. A resolved item has already left the board,
so it is never returned.

`handoff_review_add` rejects, and writes nothing for, a title, category or
attribute that spans several lines, a title containing `<!--` or `-->`, a body
with a `##` or `###` heading line (use `####` or bold instead), and a body with
an unclosed code fence.

### Images

Give an image in `image_paths` (with `handoff_review_update`: `images`), or as
`expected_image`, `actual_image` and `diff_image` when it belongs to a
comparison. Write each path relative to the project directory (`project_dir`,
not the shell's current directory), or absolute:

```
handoff_review_add(title="Check the login screen", category="実装確認",
  item_type="confirmation", body="Same fields, nothing overlaps.",
  image_paths=["design/login.png"], actual_image="out/login.png")
```

- The file must exist inside the project and be a PNG, JPEG, GIF, WebP or SVG of
  at most 10 MB. Otherwise nothing is written, and the error names the places
  that were tried. Take the screenshot first, then file the item.
- An image outside `.handoff/` is copied to `.handoff/review_board_assets/`,
  which Git ignores. The item still shows it when the original changes or its
  worktree is removed.
- `images` in the reply says what was stored for each path
  (`{field, given, written, copied}`). The stored form starts at `.handoff/`;
  a later update accepts it as it is.
- An image link written in the `body` is stored as it is and read from
  `.handoff/`; a warning names each one that leads nowhere. Prefer `image_paths`.
- When a task goes to `review`, its item shows the images of the latest visual
  evidence. A missing image is left out with a warning; the status changes all
  the same.

## Answered items in `handoff_load_context`

`handoff_load_context` returns `review_board: {pending_count, answered_count,
answered_items[]}` (`null` without a board; a count-only task fallback when tasks wait in review). Each answered item carries
`{id, title, answer_summary, selected[], memo, item_type, task_id, doc_id}`;
`selected` is the checked body checkboxes the user chose (an auto-synced Task
Review item offers none: its checkboxes are the task's done criteria).

The default (compact) call lists **at most 3** answered items, each with its
`selected` + `memo` text cut to 200 characters (`truncated: true` marks a cut
entry), and keeps `review_board` under 2 KB; when titles alone would exceed that,
trailing entries are dropped and `review_board.truncated` is `true`. When
`pending_count` is 0 the list is empty, however many answers wait.
`answered_count` always stays exact. A caller that must process every answered
item (for example a session-loop that applies decisions) cannot rely on the
compact list: call `handoff_review_list(status_filter: "answered")` and
`handoff_review_read` per item, or `handoff_load_context(task_tree: "full")`.

## Reflecting answered items

At session start (after the session is active), when `review_board.answered_count`
is above 0, process the answers. The compact list holds at most 3 items, and none
once nothing is pending; when `answered_count` is larger than the list, fetch all with
`handoff_review_list(status_filter: "answered")` and `handoff_review_read` per item.
Route by `item_type`:

- `decision`: apply the selected choice (and memo) to its target with
  `handoff_update_task` (notes/status), `handoff_doc_update_section`, or
  `handoff_update_config`. Read a memo first, before the ticks: unless it plainly
  agrees with the recommendation, tell the user the direction you read, or ask.
  Two or more ticked choices: ask. A `provisional` item (the work already goes on
  with its `recommended` choice) is approved by that choice or by only the
  confirmation box ticked; another choice means: correct the spec and create a task
  labelled `rework` with the item's `task_id` as `origin_task_id`, and make the
  unstarted tasks built on the old choice depend on it. A task blocked with
  `waiting for R-nnn` goes back to `todo`.
- `confirmation`: OK, proceed; NG, create a rework task quoting the memo.
- `action`: record the completion in the linked task's notes.
- An auto-synced Task Review item (`task_id`, no `item_type`, no selected
  choices) follows the task status; leave it alone.

After a successful reflection call `handoff_review_resolve(id, decision)`, pass
the returned `decision` to `handoff_update_session(add_decision=...)`, and add a
`context` handoff note with the result. On failure, do NOT call
`handoff_review_resolve`: the item stays unresolved; record the item id, the
target and the error as a `caution` handoff note via
`handoff_update_session(add_handoff_note=...)`.
