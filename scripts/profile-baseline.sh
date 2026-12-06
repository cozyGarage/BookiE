#!/usr/bin/env bash
# Performance baseline for large results. Run on the Arch runner from the repository root:
#   bash scripts/profile-baseline.sh
# Prints driver-level time and peak memory and an allocation profile.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
target="${CARGO_TARGET_DIR:-$PWD/target}"

echo "== driver level: rows returned, time, peak memory"
cargo build --release -q -p bookie-driver-sqlite --example materialize_profile
for rows in 10000 100000 500000 1000000; do
  /usr/bin/time -f 'wall_s=%e maxrss_kb=%M' "$target/release/examples/materialize_profile" "$rows" 2>&1 | tr '\n' ' '
  echo
done

echo "== allocation profile at 100000 rows"
(cd /tmp && heaptrack -o /tmp/heaptrack.profile "$target/release/examples/materialize_profile" 100000 >/dev/null 2>&1)
heaptrack_print /tmp/heaptrack.profile.zst 2>/dev/null |
  grep -E '^(calls to allocation functions|temporary memory allocations|peak heap memory consumption)'

