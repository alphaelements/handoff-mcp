# Tracks in worktrees, and merging them

The Manager follows this for a plan run with two tracks and `track_mode: worktree` (both tracks
with something to start), and to merge tasks that such a run left waiting. Only the Manager runs
git steps that merge, and it runs each block below as one shell call, with the variables named in
the block set in the same call.

## Integration target

The first of: `integration_branch` in the `settings` of the plan (create it from the next one when
it does not exist: `git branch <name> <from>`); the base branch of the approval
(`handoff_get_session(session_id="<yours>")`, `roadmap.approval.base_branch`); the current branch
of the primary worktree. Whether it is a default branch:

<!-- git-step: default-branch -->
```bash
# TARGET: the integration target. Prints `default` or `not-default`.
remote_heads=$(git for-each-ref --format='%(symref:short)' 'refs/remotes/*/HEAD')
configured=$(git config --get init.defaultBranch || true)  # unset is normal: no extra name then
# A remote added by hand records no HEAD here, so ask it. One that does not tell leaves the
# question open, and an open question counts as `default`.
unknown=
for remote in $(git remote); do
  git symbolic-ref --quiet "refs/remotes/$remote/HEAD" >/dev/null && continue
  head=$(GIT_TERMINAL_PROMPT=0 git ls-remote --symref "$remote" HEAD |
    awk '$1 == "ref:" && $3 == "HEAD" { sub("^refs/heads/", "", $2); print $2 }')
  if [ -n "$head" ]; then
    remote_heads=$(printf '%s\n%s/%s' "$remote_heads" "$remote" "$head")
  else
    unknown=$remote; echo "the default branch of remote $remote is unknown" >&2
  fi
done
if [ -n "$unknown" ] || [ "$TARGET" = main ] || [ "$TARGET" = master ] || [ "$TARGET" = "$configured" ] ||
   printf '%s\n' "$remote_heads" | sed 's|^[^/]*/||' | grep -Fxq -- "$TARGET"; then
  echo default
else
  echo not-default
fi
```

Show in the session plan which track goes to which worktree and branch
(`feat/<plan-slug>-main`, `feat/<plan-slug>-bugs`), the integration target, whether merging into it
asks for its own approval, and the files both tracks touch.

## Worktrees, sessions and agents

A worktree already on the track's branch is reused; a branch without one gets
`git worktree add ../<project>-wt<N> <branch>`; a new branch is made from the target with
`git worktree add ../<project>-wt<N> -b <branch> <target>`. Before delegating, bring each branch up
to date:

<!-- git-step: update-track -->
```bash
set -eu
# WORKTREE: the track's worktree. TARGET: the integration target.
# A clean tree can still hold ignored files, which git overwrites or deletes without a word.
in_the_way() { # $@: the two sides of the diff that says what is about to be written
  git diff --name-only "$@" >/dev/null || return 1 # a diff that fails does not mean "nothing"
  git diff -z --no-renames --name-only --diff-filter=AMT "$@" | xargs -0 sh -c '
  for file do
    # A directory that turns into a file takes what git does not track in it along.
    if [ -d "$file" ] && [ ! -L "$file" ]; then git --literal-pathspecs ls-files --others -- "$file"; fi
    path=$file
    while [ "$path" != . ]; do
      if [ -L "$path" ] || { [ -e "$path" ] && [ ! -d "$path" ]; }; then
        git --literal-pathspecs ls-files --error-unmatch -- "$path" >/dev/null 2>&1 || printf "%s\n" "$path"
      fi
      path=$(dirname -- "$path")
    done
  done' sh
}
# `skip-worktree` and `assume-unchanged` hide a change from `git status` and from git's own checks,
# so the marked files are compared again in a copy of the index without the marks.
hidden_changes() ( # $1: a worktree. $2: list only what taking this commit or tree would write
  scratch=$(mktemp -d) || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  git -C "$1" ls-files -v -z >"$scratch/listed" || exit 1
  xargs -0 sh -c '
  for entry do
    case $entry in ([[:lower:]]" "* | "S "*) printf "%s\0" "${entry#??}" ;; esac
  done' sh <"$scratch/listed" >"$scratch/marked" || exit 1
  [ -s "$scratch/marked" ] || exit 0
  directory=$(git -C "$1" rev-parse --absolute-git-dir) || exit 1
  cp -p -- "$directory/index" "$scratch/index" || exit 1
  worktree=$1
  unmarked() {
    GIT_INDEX_FILE="$scratch/index" git -C "$worktree" -c core.fsmonitor=false -c core.quotePath=false "$@"
  }
  unmarked update-index --no-assume-unchanged -z --stdin <"$scratch/marked" || exit 1
  unmarked update-index --no-skip-worktree -z --stdin <"$scratch/marked" || exit 1
  # A marked file that is not there, as in a sparse checkout, has nothing to lose.
  unmarked diff --name-only -z --no-renames --diff-filter=d >"$scratch/changed" || exit 1
  xargs -0 sh -c '
  worktree=$1 taken=$2; shift 2
  for file do
    if [ -n "$taken" ] &&
       git -C "$worktree" --literal-pathspecs diff --quiet --no-renames HEAD "$taken" -- "$file"; then continue; fi
    printf "%s\n" "$file"
  done' sh "$1" "${2-}" <"$scratch/changed"
)
dirty=$(git -C "$WORKTREE" status --porcelain -- . ':(exclude).handoff')
if [ -n "$dirty" ]; then
  printf 'STOP: uncommitted changes in %s:\n%s\n' "$WORKTREE" "$dirty"; exit 10
fi
# The paths git will write are those of the merge result, renamed directories included, so it
# is computed first (git 2.38 or later). A conflict ends with 1 and names a tree as well.
code=0
result=$(git -C "$WORKTREE" merge-tree --write-tree HEAD "$TARGET") || code=$?
tree=$(printf '%s\n' "$result" | sed -n 1p)
if [ "$code" -gt 1 ] || ! git cat-file -e "$tree^{tree}" 2>/dev/null; then
  echo "STOP: the result of merging $TARGET cannot be computed beforehand (git 2.38 or later is needed); nothing was changed"; exit 15
fi
hidden=$(cd "$WORKTREE" && in_the_way HEAD "$tree")
if [ -n "$hidden" ]; then
  printf 'STOP: %s would overwrite ignored files in %s:\n%s\n' "$TARGET" "$WORKTREE" "$hidden"; exit 13
fi
# A real merge puts the committed content back over an `assume-unchanged` change that it refuses
# to overwrite, so what a mark hides is looked for first.
unseen=$(hidden_changes "$WORKTREE" "$tree")
if [ -n "$unseen" ]; then
  printf 'STOP: uncommitted changes behind skip-worktree or assume-unchanged in %s:\n%s\n' "$WORKTREE" "$unseen"; exit 10
fi
if ! git -C "$WORKTREE" merge -s ort --no-edit "$TARGET"; then
  git -C "$WORKTREE" -c core.quotePath=false diff --name-only --diff-filter=U
  if git -C "$WORKTREE" rev-parse -q --verify MERGE_HEAD >/dev/null; then
    git -C "$WORKTREE" merge --abort
  fi
  echo "CONFLICT: $WORKTREE does not take $TARGET and was left as it was"; exit 11
fi
```

On exit 10 leave the uncommitted work of the unfinished task, or the change that `skip-worktree` or
`assume-unchanged` hides where the merge would write, alone and work on the branch as it is.
On exit 13 the merge would overwrite
an ignored file of that worktree: nothing was changed, leave the file and show it to the user.
On exit 15 git cannot compute the result of the merge beforehand (git older than 2.38): nothing was
changed, work on the branch as it is and tell the user.
On exit 11 report the conflict; when a task of the track went back to `todo` after a failed merge,
its developer resolves it in the worktree.

For each worktree: `handoff_save_context(project_dir="<worktree>", session_status="active",
summary="...")`, then `handoff_claim_task(project_dir="<worktree>", task_id="<id>",
session_id="<that id>", lease_ttl=7200)`, and
`handoff_update_task(project_dir="<worktree>", task={id: "<id>", notes_append: "merge branch: <branch>"})`.
Pass the same `project_dir` on every later handoff call for that track, the close of its session
included. Tell the developer, tester and reviewer to work only inside the worktree. In a linked
worktree `.handoff` is a link to the shared state: never add or commit it (the ignore rule that covers
the link is `/.handoff`, without a trailing slash). After the gates pass,
commit on the track branch, staging files by name.

## Closing tasks of a track

A task that meets the conditions of `done` is not set `done`: in one `handoff_update_task` call set
`status: "review"` and the label `awaiting-merge`, keeping its other labels. Any other task stays in
`review` without the label. When the check of such a task is done later: before the merge add
`awaiting-merge`, after it (its notes have a `merged:` line) set `done`. Never `done` before the
merge, whoever closes it. No item is filed on the Review Board for a task that waits for the merge.
Record `track="both"`.

## Merging

Only the Manager merges, with no child agent still working. Merge before the next batch when
`merge_recommended` is true, when `state` is `merge_needed`, and when a track has nothing left to
start while its tasks wait. The tasks are the `waiting` entries with reason `merge`; the
`merge branch:` note of each names its branch. One branch at a time, the one the other depends on
first:

1. A branch that also holds an unfinished task: say so and ask first.
2. Approval. Into a default branch, ask for this merge, naming branch, target and tasks: a
   `per_plan` approval does not cover it. Into another branch, ask only when neither the approval
   of this run's plan nor a valid approval holds.
3. Merge (always with a merge commit), then switch back to the branch you were on
   (`git switch --no-overwrite-ignore <branch>`; when git refuses, stay and tell the user):

<!-- git-step: merge -->
```bash
set -eu
# TARGET: the integration target. BRANCH: the track branch. Run in the primary worktree.
cd "$(git rev-parse --show-toplevel)"
# `skip-worktree` and `assume-unchanged` hide a change from `git status` and from git's own checks,
# so the marked files are compared again in a copy of the index without the marks.
hidden_changes() ( # $1: a worktree. $2: list only what taking this commit or tree would write
  scratch=$(mktemp -d) || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  git -C "$1" ls-files -v -z >"$scratch/listed" || exit 1
  xargs -0 sh -c '
  for entry do
    case $entry in ([[:lower:]]" "* | "S "*) printf "%s\0" "${entry#??}" ;; esac
  done' sh <"$scratch/listed" >"$scratch/marked" || exit 1
  [ -s "$scratch/marked" ] || exit 0
  directory=$(git -C "$1" rev-parse --absolute-git-dir) || exit 1
  cp -p -- "$directory/index" "$scratch/index" || exit 1
  worktree=$1
  unmarked() {
    GIT_INDEX_FILE="$scratch/index" git -C "$worktree" -c core.fsmonitor=false -c core.quotePath=false "$@"
  }
  unmarked update-index --no-assume-unchanged -z --stdin <"$scratch/marked" || exit 1
  unmarked update-index --no-skip-worktree -z --stdin <"$scratch/marked" || exit 1
  # A marked file that is not there, as in a sparse checkout, has nothing to lose.
  unmarked diff --name-only -z --no-renames --diff-filter=d >"$scratch/changed" || exit 1
  xargs -0 sh -c '
  worktree=$1 taken=$2; shift 2
  for file do
    if [ -n "$taken" ] &&
       git -C "$worktree" --literal-pathspecs diff --quiet --no-renames HEAD "$taken" -- "$file"; then continue; fi
    printf "%s\n" "$file"
  done' sh "$1" "${2-}" <"$scratch/changed"
)
# What the track has not committed would be missing from the merge.
track=$(git worktree list --porcelain |
  awk -v ref="refs/heads/$BRANCH" '/^worktree /{dir=substr($0,10)} $1=="branch" && $2==ref {print dir}')
if [ -n "$track" ]; then
  left=$(git -C "$track" status --porcelain -- . ':(exclude).handoff')
  unseen=$(hidden_changes "$track")
  if [ -n "$left$unseen" ]; then
    printf 'STOP: uncommitted changes in %s:\n%s\n%s\n' "$track" "$left" "$unseen"; exit 14
  fi
fi
dirty=$(git status --porcelain -- . ':(exclude).handoff')
if [ -n "$dirty" ]; then
  printf 'STOP: uncommitted changes in the working tree:\n%s\n' "$dirty"; exit 10
fi
git switch --quiet --no-overwrite-ignore "$TARGET"
before=$(git rev-parse HEAD)
# A clean tree can still hold ignored files, which git overwrites or deletes without a word.
in_the_way() { # $@: the two sides of the diff that says what is about to be written
  git diff --name-only "$@" >/dev/null || return 1 # a diff that fails does not mean "nothing"
  git diff -z --no-renames --name-only --diff-filter=AMT "$@" | xargs -0 sh -c '
  for file do
    # A directory that turns into a file takes what git does not track in it along.
    if [ -d "$file" ] && [ ! -L "$file" ]; then git --literal-pathspecs ls-files --others -- "$file"; fi
    path=$file
    while [ "$path" != . ]; do
      if [ -L "$path" ] || { [ -e "$path" ] && [ ! -d "$path" ]; }; then
        git --literal-pathspecs ls-files --error-unmatch -- "$path" >/dev/null 2>&1 || printf "%s\n" "$path"
      fi
      path=$(dirname -- "$path")
    done
  done' sh
}
# The paths git will write are those of the merge result, renamed directories included, so it
# is computed first (git 2.38 or later). A conflict ends with 1 and names a tree as well.
code=0
result=$(git merge-tree --write-tree HEAD "$BRANCH") || code=$?
tree=$(printf '%s\n' "$result" | sed -n 1p)
if [ "$code" -gt 1 ] || ! git cat-file -e "$tree^{tree}" 2>/dev/null; then
  echo "STOP: the result of merging $BRANCH cannot be computed beforehand (git 2.38 or later is needed); nothing was changed"; exit 15
fi
hidden=$(in_the_way HEAD "$tree")
if [ -n "$hidden" ]; then
  printf 'STOP: %s would overwrite ignored files:\n%s\n' "$BRANCH" "$hidden"; exit 13
fi
# A real merge puts the committed content back over an `assume-unchanged` change that it refuses
# to overwrite, so what a mark hides is looked for first.
unseen=$(hidden_changes . "$tree")
if [ -n "$unseen" ]; then
  printf 'STOP: uncommitted changes behind skip-worktree or assume-unchanged in the working tree:\n%s\n' "$unseen"; exit 10
fi
if ! git merge -s ort --no-ff --no-edit "$BRANCH"; then
  git -c core.quotePath=false diff --name-only --diff-filter=U
  if git rev-parse -q --verify MERGE_HEAD >/dev/null; then git merge --abort; fi
  echo "FAILED: the merge did not go through and was undone, $TARGET is still at $before"; exit 11
fi
echo "BEFORE=$before"
echo "MERGED=$(git rev-parse HEAD)"
```

   On exit 10 or 13 nothing was merged: show what is in the way and ask the user; never stash,
   discard, move or commit their work. A change behind `skip-worktree` or `assume-unchanged` counts
   where the merge would write; never take the mark off. On exit 15 nothing was merged, because git could not compute
   the result beforehand (git older than 2.38, or histories with no common commit): show the message
   and ask the user; do not merge by hand, and do not count it as a failed merge. On exit 14 commit
   what the waiting tasks left uncommitted on the track (stage by name) and run the step again. On
   exit 11 the target is unchanged: a failed merge. Any other exit is git refusing or failing (a
   switch that would overwrite an ignored file included): nothing was merged, show it and leave the
   file where it is.
4. Run the project's whole test suite and quality gates on the merged target.
5. All green: for every waiting task of the branch, one call (when `MERGED` equals `BEFORE` the
   branch held nothing new: check first that the work of each task is in the target):
   `handoff_update_task(task={id: "<id>", status: "done", labels: [<its labels without "awaiting-merge">], notes_append: "merged: <branch> into <target> (<MERGED>)"})`.
   Never remove the label in an earlier call: that files a Review Board item again. A task of the
   branch still in plain `review` gets the note only.
6. Anything fails: undo the merge.

<!-- git-step: undo -->
```bash
set -eu
# TARGET, BEFORE, MERGED: as the merge step printed them. Run in the primary worktree.
cd "$(git rev-parse --show-toplevel)"
if [ "$(git branch --show-current)" != "$TARGET" ] || [ "$(git rev-parse HEAD)" != "$MERGED" ]; then
  echo "STOP: $TARGET moved since the merge and was not undone"; exit 12
fi
dirty=$(git status --porcelain --untracked-files=no -- . ':(exclude).handoff')
if [ -n "$dirty" ]; then
  printf 'STOP: changes since the merge, so it was not undone:\n%s\n' "$dirty"; exit 10
fi
# A clean tree can still hold ignored files, which git overwrites or deletes without a word.
in_the_way() { # $@: the two sides of the diff that says what is about to be written
  git diff --name-only "$@" >/dev/null || return 1 # a diff that fails does not mean "nothing"
  git diff -z --no-renames --name-only --diff-filter=AMT "$@" | xargs -0 sh -c '
  for file do
    # A directory that turns into a file takes what git does not track in it along.
    if [ -d "$file" ] && [ ! -L "$file" ]; then git --literal-pathspecs ls-files --others -- "$file"; fi
    path=$file
    while [ "$path" != . ]; do
      if [ -L "$path" ] || { [ -e "$path" ] && [ ! -d "$path" ]; }; then
        git --literal-pathspecs ls-files --error-unmatch -- "$path" >/dev/null 2>&1 || printf "%s\n" "$path"
      fi
      path=$(dirname -- "$path")
    done
  done' sh
}
hidden=$(in_the_way HEAD "$BEFORE")
if [ -n "$hidden" ]; then
  printf 'STOP: undoing would overwrite ignored files, so the merge was not undone:\n%s\n' "$hidden"; exit 13
fi
git reset --keep "$BEFORE"
```

   On exit 10, 12 or 13 the merge is still there: tell the user and leave the decision to them. Never
   `git reset --hard`.

A failed merge leaves the tasks in `review` with `awaiting-merge`. Add
`merge failed: <conflicting files or failing tests>` to the notes of each and report it. When the
same failure happens twice in a row, set them `todo` and remove the label in the same call; their
developer fixes it on the track branch.

## Cleanup

Keep the track branches for the next session. With `[worktree.session_loop] auto_cleanup = true`
(`handoff_get_config`) remove the worktrees after each run, without asking. Otherwise remove them
when the loop stops with nothing left to merge, after asking. Then delete the merged branches with
`git branch -d`. Never push. Every removal of a worktree is this step:

<!-- git-step: remove-worktree -->
```bash
set -eu
# WORKTREE: the worktree to remove. Run in the primary worktree.
# `git worktree remove` deletes ignored files without a word, so this looks first. Build output
# may go: a directory with one of the names below that is ignored itself. Anything else keeps the
# worktree, also a directory that git lists as ignored only because every file in it is.
listing=$(git -C "$WORKTREE" -c core.quotePath=false status --porcelain --ignored --untracked-files=normal)
keep=$(printf '%s\n' "$listing" | while IFS= read -r line; do
  case $line in
    ('') continue ;;
    ('?? .handoff' | '!! .handoff') if [ -L "$WORKTREE/.handoff" ]; then continue; fi ;;
    ('!! '*/)
      # Not `path`: zsh ties that name to PATH.
      entry=${line#'!! '}; name=${entry%/}; name=${name##*/}
      case $name in
        (node_modules | target | dist | build | .next | .venv | __pycache__ | .pytest_cache | .mypy_cache | .ruff_cache)
          if git -C "$WORKTREE" check-ignore --quiet -- "$entry"; then continue; fi ;;
      esac ;;
  esac
  printf '%s\n' "$line"
done)
# `skip-worktree` and `assume-unchanged` hide a change from `git status` and from git's own checks,
# so the marked files are compared again in a copy of the index without the marks.
hidden_changes() ( # $1: a worktree. $2: list only what taking this commit or tree would write
  scratch=$(mktemp -d) || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  git -C "$1" ls-files -v -z >"$scratch/listed" || exit 1
  xargs -0 sh -c '
  for entry do
    case $entry in ([[:lower:]]" "* | "S "*) printf "%s\0" "${entry#??}" ;; esac
  done' sh <"$scratch/listed" >"$scratch/marked" || exit 1
  [ -s "$scratch/marked" ] || exit 0
  directory=$(git -C "$1" rev-parse --absolute-git-dir) || exit 1
  cp -p -- "$directory/index" "$scratch/index" || exit 1
  worktree=$1
  unmarked() {
    GIT_INDEX_FILE="$scratch/index" git -C "$worktree" -c core.fsmonitor=false -c core.quotePath=false "$@"
  }
  unmarked update-index --no-assume-unchanged -z --stdin <"$scratch/marked" || exit 1
  unmarked update-index --no-skip-worktree -z --stdin <"$scratch/marked" || exit 1
  # A marked file that is not there, as in a sparse checkout, has nothing to lose.
  unmarked diff --name-only -z --no-renames --diff-filter=d >"$scratch/changed" || exit 1
  xargs -0 sh -c '
  worktree=$1 taken=$2; shift 2
  for file do
    if [ -n "$taken" ] &&
       git -C "$worktree" --literal-pathspecs diff --quiet --no-renames HEAD "$taken" -- "$file"; then continue; fi
    printf "%s\n" "$file"
  done' sh "$1" "${2-}" <"$scratch/changed"
)
changed=$(hidden_changes "$WORKTREE")
if [ -n "$changed" ]; then
  keep=$(printf '%s\nchanged behind skip-worktree or assume-unchanged:\n%s' "$keep" "$changed")
fi
if [ -n "$keep" ]; then
  printf 'KEEP: %s was not removed, these files would be lost:\n%s\n' "$WORKTREE" "$keep"; exit 16
fi
# The link only: the shared state it points to stays. It comes back when git refuses to remove.
link=
if [ -L "$WORKTREE/.handoff" ]; then link=$(readlink "$WORKTREE/.handoff"); rm -- "$WORKTREE/.handoff"; fi
code=0
git worktree remove "$WORKTREE" || code=$?
if [ "$code" != 0 ]; then
  if [ -n "$link" ] && [ -d "$WORKTREE" ]; then ln -s "$link" "$WORKTREE/.handoff"; fi
  exit "$code"
fi
```

Build output is a directory named `node_modules`, `target`, `dist`, `build`, `.next`, `.venv`,
`__pycache__`, `.pytest_cache`, `.mypy_cache` or `.ruff_cache` that the ignore rules, or its own
`.gitignore`, ignore **as a whole**. Everything else counts as the user's: other ignored files
(`.env`, logs, local settings), also inside a directory with one of these names that is not ignored
itself, untracked files and changes, also a change that `skip-worktree` or `assume-unchanged` hides
from `git status`.
On exit 16 the worktree was kept: show the listed files to the user and leave them where they
are. Remove it only after the user has moved them away or says that they may be deleted,
also with `auto_cleanup`, and never add `--force` on your own.

