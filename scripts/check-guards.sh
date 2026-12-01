#!/usr/bin/env bash
set -u

cd "$(git rev-parse --show-toplevel)"

steps=(
  "cargo fmt --all -- --check"
  "python3 scripts/check-ui-patterns.py"
  "python3 scripts/check-comment-lines.py"
  "bash scripts/check-file-size.sh"
  "python3 scripts/check-function-size.py"
  "bash scripts/check-panic-sites.sh"
  "bash scripts/check-bounded-operations.sh"
  "python3 scripts/check-driver-id-branches.py"
  "python3 scripts/release-notes.py fragments"
  "cargo fetch --locked"
  "python3 scripts/check-crate-boundaries.py"
  "bash scripts/test-harness.sh"
)

keep_going=0
[ "${1:-}" = "--keep-going" ] && keep_going=1

log="$(mktemp)"
trap 'rm -f "$log"' EXIT
failed=0
for step in "${steps[@]}"; do
  bash -c "$step" >"$log" 2>&1
  code=$?
  if [ "$code" -eq 0 ]; then
    echo "ok     $step"
    continue
  fi
  echo "FAILED $step (exit $code)"
  tail -n 8 "$log"
  failed=1
  [ "$keep_going" = 1 ] || exit "$code"
done
exit "$failed"
