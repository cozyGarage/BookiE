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
  cargo test "$@" | awk '
    { print; fflush() }
    /^test result: ok\. [0-9]+ passed; 0 failed;/ {
      summaries++
      if ($4 == 0) empty++
    }
    END {
      if (!summaries || empty) {
        print "missing or empty driver test target result" > "/dev/stderr"
        exit 1
      }
    }
  '
else
  exec cargo test "$@"
fi
