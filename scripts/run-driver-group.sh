#!/usr/bin/env bash
set -euo pipefail

group=${1:?usage: run-driver-group.sh <core|analytics|extended|check|DRIVER>}
all_drivers=(mssql mysql postgres clickhouse mongodb redis cassandra duckdb oracle)
conformance_drivers=" mssql mysql postgres clickhouse redis duckdb "
integrity_drivers=" mysql postgres clickhouse redis "

check_suite() {
  local file=$1 declared=$2
  if [[ "$declared" == yes && ! -f "$file" ]]; then
    echo "declared test suite is missing: $file" >&2
    return 1
  fi
  if [[ "$declared" == no && -f "$file" ]]; then
    echo "test suite is not declared in scripts/run-driver-group.sh: $file" >&2
    return 1
  fi
}

check_driver_suites() {
  local driver=$1 declared failed=0
  declared=no; [[ "$conformance_drivers" == *" $driver "* ]] && declared=yes
  check_suite "crates/drivers/$driver/tests/conformance.rs" "$declared" || failed=1
  [[ "$driver" == duckdb ]] && return "$failed"
  declared=no; [[ "$integrity_drivers" == *" $driver "* ]] && declared=yes
  check_suite "tests/data-integrity/tests/$driver.rs" "$declared" || failed=1
  return "$failed"
}

if [[ "$group" == check ]]; then
  failed=0
  for driver in "${all_drivers[@]}"; do
    check_driver_suites "$driver" || failed=1
  done
  exit "$failed"
fi
case "$group" in
  core) drivers=(mssql mysql postgres) ;;
  analytics) drivers=(clickhouse mongodb redis) ;;
  extended) drivers=(cassandra duckdb oracle) ;;
  *)
    case " mssql mysql postgres clickhouse mongodb redis cassandra duckdb oracle " in
      *" $group "*) drivers=("$group") ;;
      *) echo "unknown driver group or driver: $group" >&2; exit 2 ;;
    esac
    ;;
esac

for driver in "${drivers[@]}"; do
  check_driver_suites "$driver"
done

export BOOKIE_REQUIRE_EACH_TEST_TARGET=1
base_run_id=${BOOKIE_TEST_RUN_ID:-ci-$$}
current_run_id=
mkdir -p "${TMPDIR:-/tmp}"
cleanup_current() {
  if [[ -n "$current_run_id" ]]; then
    python3 scripts/cleanup-testcontainers.py "$current_run_id"
    current_run_id=
  fi
}
finish() {
  status=$?
  trap - EXIT
  cleanup_current || status=$?
  exit "$status"
}
trap finish EXIT
trap 'exit 143' TERM
trap 'exit 130' INT

for driver in "${drivers[@]}"; do
  current_run_id="$base_run_id-$driver"
  export BOOKIE_TEST_RUN_ID="$current_run_id"
  if [[ "$driver" != duckdb ]]; then
    bash scripts/prepull-test-images.sh "$driver"
  fi
  if [[ "$driver" == duckdb ]]; then
    bash scripts/run-rust-tests.sh --locked -p bookie-driver-duckdb \
      --test integration --test read_only --test missing_file --test conformance -- --include-ignored --test-threads=1
  else
    test_targets=(--test integration)
    if [[ "$conformance_drivers" == *" $driver "* ]]; then
      test_targets+=(--test conformance)
    fi
    bash scripts/run-rust-tests.sh --locked -p "bookie-driver-$driver" \
      "${test_targets[@]}" -- --include-ignored --test-threads=1
  fi
  if [[ "$integrity_drivers" == *" $driver "* ]]; then
    bash scripts/run-rust-tests.sh --locked -p bookie-data-integrity-tests \
      --test "$driver" -- --include-ignored --test-threads=1 --nocapture
  fi
  if [[ "$driver" == oracle ]]; then
    bash scripts/run-rust-tests.sh --locked -p bookie-policy \
      --test oracle_stored_function -- --include-ignored --test-threads=1
  fi
  cleanup_current
done
