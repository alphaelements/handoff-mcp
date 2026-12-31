#!/usr/bin/env bash
# Starts a GitHub Actions run again when every job that did not succeed was
# ended by GitHub's side and not by its own steps:
#
#   - no runner took the job ("was not acquired by Runner"), or
#   - the runner stopped answering ("lost communication with the server").
#
# Usage: rerun-lost-runners.sh <run id> <workflow name>   (needs GH_TOKEN, GH_REPO)
#
# In the Release workflow only the first kind counts: a job that never started
# has published nothing, while one that was lost may have.
set -euo pipefail

run_id="${1:?run id}"
workflow="${2:?workflow name}"

# `gh api` for reading, tried again when GitHub does not answer.
read_api() {
  local try
  for try in 1 2 3 4 5; do
    if gh api "$@"; then return 0; fi
    sleep "${RERUN_RETRY_SECONDS:-15}"
  done
  return 1
}

never_started='was not acquired by Runner'
lost='lost communication with the server'
if [ "$workflow" = "Release" ]; then
  pattern="$never_started"
else
  pattern="$never_started|$lost"
fi

jobs="$(read_api --paginate "repos/$GH_REPO/actions/runs/$run_id/jobs?per_page=100" \
  --jq '.jobs[] | select(.conclusion != "success" and .conclusion != "skipped" and .conclusion != "neutral") | .id')"
if [ -z "$jobs" ]; then
  echo "no job of run $run_id failed"
  exit 0
fi

count=0
for job in $jobs; do
  reasons="$(read_api "repos/$GH_REPO/check-runs/$job/annotations" --jq '.[].message')"
  if ! grep -qE "$pattern" <<<"$reasons"; then
    echo "job $job was not ended by a lost runner; run $run_id stays as it is"
    exit 0
  fi
  count=$((count + 1))
done

# The run of one job includes the jobs that wait for it.
if [ "$count" -eq 1 ]; then
  gh api --method POST "repos/$GH_REPO/actions/jobs/$jobs/rerun"
elif [ "$workflow" = "Release" ]; then
  gh api --method POST "repos/$GH_REPO/actions/runs/$run_id/rerun-failed-jobs"
else
  gh api --method POST "repos/$GH_REPO/actions/runs/$run_id/rerun"
fi
echo "::notice::run $run_id lost $count runner(s) and was started again"
