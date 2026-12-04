#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ -n "${BOOKIE_TEST_BUNDLE:-}" ]]; then
  exec python3 "$ROOT/scripts/run-prebuilt-tests.py" "$@"
fi
if [[ "${BOOKIE_REQUIRE_PREBUILT:-0}" == 1 ]]; then
  echo 'a source-matched prebuilt test bundle is required' >&2
  exit 1
fi
if [[ "${BOOKIE_REQUIRE_EACH_TEST_TARGET:-0}" == 1 ]]; then
  expected=0
  for arg in "$@"; do
    case "$arg" in
      --) break ;;
      --test|--test=*) expected=$((expected + 1)) ;;
    esac
  done
  if cargo test "$@" | awk -v expected="$expected" '
    { print; fflush() }
    /^test result: ok\. [0-9]+ passed; 0 failed;/ {
      summaries++
      if ($4 == 0) empty++
    }
    END {
      if (!expected || summaries != expected || empty) {
        print "missing or empty driver test target result" > "/dev/stderr"
        exit 1
      }
    }
  '; then
    exit 0
  else
    statuses=("${PIPESTATUS[@]}")
    if ((statuses[0] != 0)); then
      exit "${statuses[0]}"
    fi
    exit "${statuses[1]}"
  fi
else
  exec cargo test "$@"
fi
