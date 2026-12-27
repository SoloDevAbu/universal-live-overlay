#!/usr/bin/env bash
# Decides the "CI result" check, the one check a merge waits for.
#
# It passes only when every job that should have run succeeded. A job that was
# skipped because its files did not change is fine. A job that failed, was
# cancelled, timed out or never got a runner is not.
#
# The workflow's own `needs.*.result` is not enough: when one leg of a matrix
# is cancelled before it starts, the matrix as a whole can still report
# success. So the jobs of the run are also read from the GitHub API, where
# each leg has its own conclusion.
#
# Input (environment):
#   NEEDS_JSON  `toJSON(needs)` of the gate job.
#   JOBS_FILE   File holding the API response of
#               /repos/{repo}/actions/runs/{id}/attempts/{n}/jobs
#   GATE_JOB    Name of the gate job itself, which is still running.
#
# Each line of EXPECTATIONS below is:
#   <key in needs>  <output of the changes job that switches it on>  <job name prefix>
set -euo pipefail

EXPECTATIONS='frontend frontend Frontend
rust-lint rust Rust format and dependency policy
desktop desktop Desktop (
desktop e2e Desktop ('

: "${NEEDS_JSON:?}" "${JOBS_FILE:?}" "${GATE_JOB:?}"

problems=0
problem() {
  echo "::error::$1"
  problems=$((problems + 1))
}

if ! jq -e '(.jobs | type) == "array" and all(.jobs[]; (.name | type) == "string")' "$JOBS_FILE" >/dev/null 2>&1; then
  echo "::error::Could not read the job list of this run, so nothing can be confirmed."
  exit 1
fi
if ! jq -e 'type == "object"' <<<"$NEEDS_JSON" >/dev/null 2>&1; then
  echo "::error::Could not read the results of the needed jobs."
  exit 1
fi

changes_result=$(jq -r '.changes.result // "missing"' <<<"$NEEDS_JSON")
if [ "$changes_result" != "success" ]; then
  problem "The change detection job did not succeed (result: $changes_result)."
fi

# Every job of the run, except the gate, must have ended in success or skipped.
unfinished=$(jq -r --arg gate "$GATE_JOB" '
  .jobs[] | select(.name != $gate)
  | select(.conclusion != "success" and .conclusion != "skipped")
  | "\(.name): \(.conclusion // .status)"' "$JOBS_FILE")
if [ -n "$unfinished" ]; then
  while IFS= read -r line; do problem "Job did not succeed: $line"; done <<<"$unfinished"
fi

total=$(jq --arg gate "$GATE_JOB" '[.jobs[] | select(.name != $gate)] | length' "$JOBS_FILE")
if [ "$total" -eq 0 ]; then
  problem "The job list of this run is empty, so nothing can be confirmed."
fi

while read -r key output prefix; do
  wanted=$(jq -r --arg output "$output" '.changes.outputs[$output] // ""' <<<"$NEEDS_JSON")
  result=$(jq -r --arg key "$key" '.[$key].result // "missing"' <<<"$NEEDS_JSON")
  succeeded=$(jq --arg prefix "$prefix" \
    '[.jobs[] | select(.name | startswith($prefix)) | select(.conclusion == "success")] | length' "$JOBS_FILE")
  not_succeeded=$(jq --arg prefix "$prefix" \
    '[.jobs[] | select(.name | startswith($prefix)) | select(.conclusion != "success")] | length' "$JOBS_FILE")

  if [ "$wanted" = "true" ]; then
    # Its files changed, so it must really have run, every leg of it.
    if [ "$result" != "success" ] || [ "$succeeded" -eq 0 ] || [ "$not_succeeded" -ne 0 ]; then
      problem "'$key' had to run and succeed (result: $result, legs succeeded: $succeeded, legs not succeeded: $not_succeeded)."
    fi
  elif [ "$result" != "skipped" ] && [ "$result" != "success" ]; then
    problem "'$key' was not needed but ended as: $result."
  fi
done <<<"$EXPECTATIONS"

if [ "$problems" -ne 0 ]; then
  echo "CI result: FAILED ($problems problem(s))."
  exit 1
fi
echo "CI result: all required jobs passed, and the rest were not needed."
