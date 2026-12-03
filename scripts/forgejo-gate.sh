#!/usr/bin/env bash
set -euo pipefail

branch="${1:-$(git rev-parse --abbrev-ref HEAD)}"
target="${2:-$branch}"
remote="${FORGEJO_REMOTE:-forgejo}"
token_file="${FORGEJO_TOKEN_FILE:-$HOME/.config/forgejo/token}"
remote_url="$(git remote get-url "$remote")"
default_api="$(printf '%s' "$remote_url" | sed -E 's#^(https?://)([^/@]*@)?([^/]+)/(.+)\.git$#\1\3/api/v1/repos/\4#')"
api="${FORGEJO_API:-$default_api}"
timeout_minutes="${FORGEJO_GATE_TIMEOUT_MINUTES:-60}"
github_status_repo="${FORGEJO_GATE_GITHUB_REPO-cozyGarage/BookiE}"
web="${FORGEJO_WEB_URL:-${api/\/api\/v1\/repos\//\/}}"

export GIT_ASKPASS="${GIT_ASKPASS:-$HOME/.config/forgejo/askpass.sh}"
checkout_sha="$(git rev-parse HEAD)"
sha="$(git rev-parse "$branch")"
if [ "$sha" != "$checkout_sha" ]; then
  echo "refusing to gate $branch ($sha): checkout HEAD is $checkout_sha; switch to the exact revision first" >&2
  exit 1
fi
token="$(cat "$token_file")"

api_get() {
  curl -fsS --retry 5 --retry-delay 5 --retry-all-errors --max-time 60 \
    --config <(printf 'header = "Authorization: token %s"\n' "$token") "$@"
}
api_post() {
  curl -fsS --max-time 60 \
    --config <(printf 'header = "Authorization: token %s"\n' "$token") "$@"
}

report_github_status() {
  local state="$1" description="$2" run_number="$3"
  [ -n "$github_status_repo" ] || return 0
  if ! command -v gh >/dev/null 2>&1 || ! gh auth status >/dev/null 2>&1; then
    echo "warning: gh is missing or not signed in; the Forgejo gate result was not posted to GitHub" >&2
    return 0
  fi
  if ! gh api --method POST "repos/$github_status_repo/statuses/$sha" \
    -f state="$state" -f context="Forgejo regression gate" \
    -f target_url="$web/actions/runs/$run_number" -f description="$description" >/dev/null 2>&1; then
    echo "warning: could not post the Forgejo gate result to GitHub for $sha" >&2
  fi
}

docs_only() {
  git fetch --quiet "$remote" main || return 1
  local changed
  changed="$(git diff --name-only "$remote/main...$sha")"
  [ -n "$changed" ] && [ -z "$(printf '%s\n' "$changed" | grep -vE '(\.md$|^docs/)')" ]
}
if docs_only; then
  (cd "$(git rev-parse --show-toplevel)" &&
    python3 scripts/inventory-ignored-tests.py --check &&
    python3 scripts/check-doc-links.py)
  echo "documentation only: no Forgejo run is needed for $sha; the documentation checks passed"
  exit 0
fi

lock_key="$(printf '%s/%s' "$remote" "$target" | sha256sum | cut -c1-20)"
exec 9>"${FORGEJO_GATE_LOCK:-${TMPDIR:-/tmp}/forgejo-gate-${lock_key}.lock}"
if ! flock -n 9; then
  echo "another gate is running on this host; waiting for it to finish"
  flock 9
fi
gate_lock_dir="${FORGEJO_GATE_LOCK_DIR:-${XDG_RUNTIME_DIR:-$HOME/.cache}/bookie-forgejo-gates}"
mkdir -p "$gate_lock_dir"
slot_acquired=0
exec {slot_1_fd}>"$gate_lock_dir/slot-1.lock"
exec {slot_2_fd}>"$gate_lock_dir/slot-2.lock"
try_acquire_slot() {
  local slot_fd
  for slot_fd in "$slot_1_fd" "$slot_2_fd"; do
    if flock -n "$slot_fd"; then
      slot_acquired=1
      return 0
    fi
  done
  return 1
}
if ! try_acquire_slot; then
  echo "two Forgejo gates are already running on this host; waiting for a slot"
  until try_acquire_slot; do sleep 1; done
fi
latest_run_id() {
  local runs
  runs="$(api_get "$api/actions/runs?page=1&limit=1")" || return 1
  python3 -c '
import json, sys
runs = json.load(sys.stdin)["workflow_runs"]
print(runs[0]["id"] if runs else 0)
' <<< "$runs"
}
cancel_superseded() {
  [ "$target" != main ] || return 0
  local state id
  for state in running waiting; do
    { api_get "$api/actions/runs?status=$state&page=1&limit=50" | python3 -c '
import json, sys
target, sha = sys.argv[1], sys.argv[2]
for run in json.load(sys.stdin)["workflow_runs"]:
    if (
        run.get("prettyref") == target
        and run.get("commit_sha") != sha
        and run.get("workflow_id") == "ci.yml"
        and run.get("status") in ("running", "waiting")
    ):
        print(run["id"])
' "$target" "$sha" | while read -r id; do
        if api_post --request POST "$api/actions/runs/$id/cancel" >/dev/null; then
          echo "cancelled the superseded gate run (API id $id) on $target"
        fi
      done; } || true
  done
}
if ! after="$(latest_run_id)"; then
  echo "Forgejo verdict unknown; could not read the latest run marker, so no gate was dispatched" >&2
  exit 2
fi
remote_sha="$(git ls-remote "$remote" "refs/heads/$target" | cut -f1)"
if [ "$remote_sha" != "$sha" ]; then
  if [ "$target" = main ]; then
    echo "refusing to update protected Forgejo main; gate a task branch instead" >&2
    exit 1
  fi
  for attempt in 1 2 3; do
    git push --quiet "$remote" "$sha:refs/heads/$target" && break
    [ "$attempt" -lt 3 ] || exit 1
    sleep 10
  done
fi
cancel_superseded
dispatch_payload="$(python3 -c 'import json,sys; print(json.dumps({"ref": sys.argv[1], "inputs": {"ref": sys.argv[2]}}))' "$target" "$sha")"
api_post --request POST --header 'Content-Type: application/json' \
  --data-binary "$dispatch_payload" "$api/actions/workflows/ci.yml/dispatches" >/dev/null
deadline=$((SECONDS + timeout_minutes * 60))
observed_run_id=0
observed_run_number=0
timeout_reported=0

summarize() {
  local runs
  runs="$(api_get "$api/actions/runs?page=1&limit=50")" || return 1
  python3 -c '
import json, sys
sha, after = sys.argv[1], int(sys.argv[2])
runs = [
    run for run in json.load(sys.stdin)["workflow_runs"]
    if run["commit_sha"] == sha and run["id"] > after and run.get("workflow_id") == "ci.yml"
]
if not runs:
    print("pending")
else:
    run = max(runs, key=lambda item: item["id"])
    print(run["status"], run["id"], run["index_in_repo"])
' "$sha" "$after" <<< "$runs"
}

while true; do
  if ! summary="$(summarize)"; then
    if [ "$observed_run_id" -gt 0 ]; then
      echo "Forgejo verdict unknown; run $observed_run_number (API id $observed_run_id) was last observed as $observed_run_status, but the API lookup failed" >&2
    else
      echo "Forgejo verdict unknown; no run status was observed because the API lookup failed" >&2
    fi
    exit 2
  fi
  read -r status run_id run_number <<<"$summary"
  if [ "$status" = running ] || [ "$status" = waiting ]; then
    observed_run_id="$run_id"
    observed_run_number="$run_number"
    observed_run_status="$status"
  fi
  case "$status" in
    success)
      echo "forgejo run $run_number (API id $run_id) passed for $sha: $web/actions/runs/$run_number"
      report_github_status success "Forgejo run $run_number passed" "$run_number"
      exit 0 ;;
    failure|cancelled)
      if ! jobs_json="$(api_get "$api/actions/runs/$run_id/jobs" 2>/dev/null)"; then
        echo "Forgejo verdict unknown; run $run_number (API id $run_id) is $status, but its job details could not be fetched: $web/actions/runs/$run_number" >&2
        exit 2
      fi
      if ! report="$(python3 -c '
import json, sys
try:
    jobs = json.load(sys.stdin)
    if not isinstance(jobs, list):
        raise ValueError
except (json.JSONDecodeError, ValueError):
    print("invalid Forgejo job response", file=sys.stderr)
    raise SystemExit(1)
by_name = {}
for job in jobs:
    for name in (job["name"], job["name"].split(" (", 1)[0]):
        by_name.setdefault(name, set()).add(job["status"])
waiting = [job for job in jobs if job["status"] == "waiting"]
blocked = {
    job.get("id") for job in waiting
    if any(
        any(status in ("failure", "cancelled", "skipped", "blocked") for status in by_name.get(need, ()))
        for need in job.get("needs", [])
    )
}
if any(job["status"] == "running" for job in jobs) or any(job.get("id") not in blocked for job in waiting):
    print("RUNNING")
else:
    for job in jobs:
        if job["status"] not in ("success", "skipped", "blocked") and job.get("id") not in blocked:
            print(job["status"], job["id"], job["name"], sep="\t")
' <<< "$jobs_json")"; then
        echo "Forgejo verdict unknown; run $run_number (API id $run_id) is $status, but its job response was invalid: $web/actions/runs/$run_number" >&2
        exit 2
      fi
      if [ "$report" != "RUNNING" ]; then
        echo "forgejo run $run_number (API id $run_id) $status for $sha: $web/actions/runs/$run_number"
        while IFS=$'\t' read -r job_status job_id job_name; do
          [ -n "$job_id" ] || continue
          echo "$job_status $job_name (job $job_id)"
          [ "$job_status" = "failure" ] || continue
          echo "last 80 log lines:"
          if ! api_get "$api/actions/jobs/$job_id/logs" | tail -n 80; then
            echo "could not retrieve the job log"
          fi
        done <<< "$report"
        report_github_status failure "Forgejo run $run_number $status" "$run_number"
        exit 1
      fi ;;
  esac
  if [ "$SECONDS" -ge "$deadline" ] && [ "$timeout_reported" -eq 0 ]; then
    if [ "$observed_run_id" -gt 0 ]; then
      echo "Forgejo run $observed_run_number (API id $observed_run_id) exceeded $timeout_minutes minutes; last observed as $observed_run_status; keeping the gate slot until Forgejo reports a terminal status: $web/actions/runs/$observed_run_number" >&2
      timeout_reported=1
    else
      echo "Forgejo did not start a run for $sha within $timeout_minutes minutes" >&2
      exit 2
    fi
  fi
  sleep 30
done
