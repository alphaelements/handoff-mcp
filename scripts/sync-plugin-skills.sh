#!/usr/bin/env bash
# Sync skills/ -> plugin/skills/ for plugin distribution, and the references
# the task loop plugins (Claude Code and Codex) share with them.
#
# plugin/skills/ is generated, but it is COMMITTED: the marketplace serves the
# plugin straight from the repository, so a skill that is not committed there
# never reaches an installed plugin. Run this after editing skills/, and commit
# the result.
#
#   sync-plugin-skills.sh            sync skills/ -> plugin/skills/
#   sync-plugin-skills.sh --check    exit non-zero if they differ (no writes)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$SCRIPT_DIR")"

# The Codex task loop is installed on its own, without the skills above, so it
# carries its own copy of each reference it shares with them.
CODEX_REFS="plugins/handoff-task-loop-codex/skills/handoff-session-loop/references"
CODEX_SHARED=("skills/handoff/references/plan-settings.md")

# The task loop plugin of Claude Code is installed apart from the plugin that
# holds these skills, so a path into another plugin cannot be relied on: it
# ships the questions about a plan as a skill of its own, loaded by name.
QUESTIONS_SOURCE="skills/handoff/references/plan-settings.md"
QUESTIONS_SKILL="plugin-task-loop/skills/plan-settings/SKILL.md"

# A shared file with its links to files beside it turned into their names, since
# those files are not copied with it.
named_links() {
  sed 's/\[\([a-z-]*\.md\)\](\1)/`\1` of the `handoff` skill/g' "$ROOT/$1"
}

# That skill: the reference below a frontmatter.
questions_skill() {
  printf '%s\n' \
    '---' \
    'name: plan-settings' \
    'description: The questions about how a plan is to be carried out, and what each answer records. Loaded by /requirement-loop and /session-loop before they ask them; not started on its own.' \
    '---' \
    '' \
    "<!-- Generated from $QUESTIONS_SOURCE by scripts/sync-plugin-skills.sh: edit that file. -->" \
    ''
  named_links "$QUESTIONS_SOURCE"
}

# Running without an argument writes, so anything unknown is refused.
CHECK_MODE=0
if [ $# -eq 1 ] && [ "$1" = "--check" ]; then
  CHECK_MODE=1
elif [ $# -gt 0 ]; then
  echo "usage: $0 [--check]" >&2
  exit 2
fi

if [ "$CHECK_MODE" -eq 1 ]; then
  if [ ! -d "$ROOT/plugin/skills" ]; then
    echo "ERROR: plugin/skills/ is missing. Run './scripts/sync-plugin-skills.sh'." >&2
    exit 1
  fi
  if ! diff -rq "$ROOT/skills/" "$ROOT/plugin/skills/" >/dev/null 2>&1; then
    echo "ERROR: plugin/skills/ is out of sync with skills/:" >&2
    diff -rq "$ROOT/skills/" "$ROOT/plugin/skills/" >&2 || true
    echo "Run './scripts/sync-plugin-skills.sh' and commit the result." >&2
    exit 1
  fi
  for shared in "${CODEX_SHARED[@]}"; do
    if ! cmp -s <(named_links "$shared") "$ROOT/$CODEX_REFS/$(basename "$shared")"; then
      echo "ERROR: $CODEX_REFS/$(basename "$shared") differs from $shared." >&2
      echo "Run './scripts/sync-plugin-skills.sh' and commit the result." >&2
      exit 1
    fi
  done
  if ! cmp -s <(questions_skill) "$ROOT/$QUESTIONS_SKILL"; then
    echo "ERROR: $QUESTIONS_SKILL differs from $QUESTIONS_SOURCE." >&2
    echo "Run './scripts/sync-plugin-skills.sh' and commit the result." >&2
    exit 1
  fi
  echo "OK: plugin/skills/ is in sync with skills/."
  exit 0
fi

rm -rf "$ROOT/plugin/skills"
cp -a "$ROOT/skills" "$ROOT/plugin/skills"
for shared in "${CODEX_SHARED[@]}"; do
  named_links "$shared" >"$ROOT/$CODEX_REFS/$(basename "$shared")"
done
mkdir -p "$(dirname "$ROOT/$QUESTIONS_SKILL")"
questions_skill >"$ROOT/$QUESTIONS_SKILL"

echo "Synced skills/ -> plugin/skills/"
diff -rq "$ROOT/skills/" "$ROOT/plugin/skills/" && echo "No differences." || echo "WARNING: differences remain after sync."
