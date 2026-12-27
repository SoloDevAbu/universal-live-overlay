#!/usr/bin/env bash
# Tests for ci-gate.sh. Run by the "CI result" job before the real check, so a
# change that makes the gate too lenient fails the pull request that makes it.
set -euo pipefail

cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failures=0

# needs <frontend> <rust> <desktop> <frontend result> <rust-lint result> <desktop result> [changes result]
# E2E=true says the interface changed, which switches on the Windows leg of the desktop job.
needs() {
  jq -n --arg f "$1" --arg r "$2" --arg d "$3" --arg fr "$4" --arg rr "$5" --arg dr "$6" \
    --arg cr "${7:-success}" --arg e "${E2E:-$3}" '{
      changes: { result: $cr, outputs: { frontend: $f, rust: $r, desktop: $d, e2e: $e } },
      frontend: { result: $fr }, "rust-lint": { result: $rr }, desktop: { result: $dr }
    }'
}

# jobs "<name>=<conclusion>" ...   The gate job itself is added as still running.
jobs() {
  local file="$work/jobs.json"
  if [ "$#" -gt 0 ]; then printf '%s\n' "$@"; fi | jq -R 'split("=") | { name: .[0], conclusion: (if .[1] == "null" then null else .[1] end), status: "completed" }' |
    jq -s '{ jobs: (. + [{ name: "CI result", conclusion: null, status: "in_progress" }]) }' >"$file"
  echo "$file"
}

# check <expected exit status> <description> <needs json> <jobs file>
check() {
  local status=0
  NEEDS_JSON="$3" JOBS_FILE="$4" GATE_JOB="CI result" ./ci-gate.sh >"$work/out.txt" 2>&1 || status=$?
  if [ "$status" -eq "$1" ]; then
    echo "ok: $2"
  else
    echo "FAILED: $2 (exit $status, wanted $1)"
    sed 's/^::error::/    /; s/^/    /' "$work/out.txt"
    failures=$((failures + 1))
  fi
}

ok=(Detect\ changes=success Frontend=success "Rust format and dependency policy=success"
  "Desktop (Windows x64)=success" "Desktop (macOS ARM64)=success")
skipped_desktop='Desktop (${{ matrix.name }})=skipped'

check 0 "everything ran and passed" \
  "$(needs true true true success success success)" "$(jobs "${ok[@]}")"

check 0 "jobs skipped because their files did not change" \
  "$(needs true false false success skipped skipped)" \
  "$(jobs "Detect changes=success" "Frontend=success" "Rust format and dependency policy=skipped" "$skipped_desktop")"

check 0 "an interface change runs the Windows leg alone, for the end-to-end test" \
  "$(E2E=true needs true false false success skipped success)" \
  "$(jobs "Detect changes=success" "Frontend=success" "Rust format and dependency policy=skipped" "Desktop (Windows x64)=success")"

check 1 "an interface change whose end-to-end test was skipped" \
  "$(E2E=true needs true false false success skipped skipped)" \
  "$(jobs "Detect changes=success" "Frontend=success" "Rust format and dependency policy=skipped" "$skipped_desktop")"

check 1 "an interface change whose end-to-end test failed" \
  "$(E2E=true needs true false false success skipped failure)" \
  "$(jobs "Detect changes=success" "Frontend=success" "Rust format and dependency policy=skipped" "Desktop (Windows x64)=failure")"

check 0 "nothing needed at all (documentation only)" \
  "$(needs false false false skipped skipped skipped)" \
  "$(jobs "Detect changes=success" "Frontend=skipped" "Rust format and dependency policy=skipped" "$skipped_desktop")"

# The case this script exists for: seen on pull request 3.
check 1 "a matrix leg cancelled before it started, while needs reports success" \
  "$(needs true true true success success success)" \
  "$(jobs "Detect changes=success" "Frontend=success" "Rust format and dependency policy=success" \
    "Desktop (Windows x64)=success" "Desktop (macOS ARM64)=cancelled")"

check 1 "a job failed" \
  "$(needs true true true success success failure)" \
  "$(jobs "Detect changes=success" "Frontend=success" "Rust format and dependency policy=success" \
    "Desktop (Windows x64)=success" "Desktop (macOS ARM64)=failure")"

check 1 "a job was cancelled" \
  "$(needs true true true cancelled success success)" \
  "$(jobs "Detect changes=success" "Frontend=cancelled" "Rust format and dependency policy=success" \
    "Desktop (Windows x64)=success" "Desktop (macOS ARM64)=success")"

check 1 "a job timed out" \
  "$(needs true true true success success failure)" \
  "$(jobs "Detect changes=success" "Frontend=success" "Rust format and dependency policy=success" \
    "Desktop (Windows x64)=timed_out" "Desktop (macOS ARM64)=success")"

check 1 "a job has no conclusion yet" \
  "$(needs true true true success success success)" \
  "$(jobs "Detect changes=success" "Frontend=success" "Rust format and dependency policy=success" \
    "Desktop (Windows x64)=success" "Desktop (macOS ARM64)=null")"

check 1 "a needed job was skipped" \
  "$(needs true true true success success skipped)" \
  "$(jobs "Detect changes=success" "Frontend=success" "Rust format and dependency policy=success" "$skipped_desktop")"

check 1 "a needed job is missing from the job list" \
  "$(needs true true true success success success)" \
  "$(jobs "Detect changes=success" "Frontend=success" "Rust format and dependency policy=success")"

check 1 "change detection failed, so every job was skipped" \
  "$(needs "" "" "" skipped skipped skipped failure)" \
  "$(jobs "Detect changes=failure" "Frontend=skipped" "Rust format and dependency policy=skipped" "$skipped_desktop")"

check 1 "the job list is empty" \
  "$(needs true false false success skipped skipped)" "$(jobs)"

echo '{ "message": "API rate limit exceeded" }' >"$work/error.json"
check 1 "the job list is an API error, not a list" \
  "$(needs true true true success success success)" "$work/error.json"

status=0
NEEDS_JSON='not json' JOBS_FILE="$(jobs "${ok[@]}")" GATE_JOB="CI result" ./ci-gate.sh >/dev/null 2>&1 || status=$?
if [ "$status" -ne 0 ]; then echo "ok: unreadable input fails"; else
  echo "FAILED: unreadable input passed"
  failures=$((failures + 1))
fi

if [ "$failures" -ne 0 ]; then
  echo "$failures gate test(s) failed."
  exit 1
fi
echo "All gate tests passed."
