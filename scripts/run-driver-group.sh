#!/usr/bin/env bash
set -euo pipefail

group=${1:?usage: run-driver-group.sh <core|analytics|extended|check|DRIVER>}
all_drivers=(mssql mysql postgres clickhouse mongodb redis cassandra duckdb oracle)
declare -A driver_targets integrity_targets policy_targets
declarations=$(python3 - <<'JSON'
import json

with open("scripts/test-layers.json") as catalog:
    for driver, suites in json.load(catalog)["driver_suites"].items():
        targets = suites["driver"]
        if not targets or len(set(targets)) != len(targets):
            raise ValueError(f"{driver}: expected distinct driver test targets")
        print(driver, " ".join(targets), "yes" if suites.get("integrity") else "no", suites.get("policy", ""), sep="|")
JSON
)
while IFS='|' read -r driver targets integrity policy; do
  driver_targets[$driver]=$targets
  integrity_targets[$driver]=$integrity
  policy_targets[$driver]=$policy
done <<< "$declarations"

check_suite() {
  local file=$1 declared=$2
  if [[ "$declared" == yes && ! -f "$file" ]]; then
    echo "declared test suite is missing: $file" >&2
    return 1
  fi
  if [[ "$declared" == no && -f "$file" ]]; then
    echo "test suite is not declared in scripts/test-layers.json: $file" >&2
    return 1
  fi
}

check_driver_suites() {
  local driver=$1 target declared=no failed=0
  local targets=${driver_targets[$driver]:?missing driver suite declaration for $driver}
  for target in $targets; do
    check_suite "crates/drivers/$driver/tests/$target.rs" yes || failed=1
  done
  [[ " $targets " == *" conformance "* ]] && declared=yes
  check_suite "crates/drivers/$driver/tests/conformance.rs" "$declared" || failed=1
  # DuckDB integrity runs in the corpus lane unless explicitly declared here.
  if [[ "$driver" != duckdb || ${integrity_targets[$driver]} == yes ]]; then
    check_suite "tests/data-integrity/tests/$driver.rs" "${integrity_targets[$driver]}" || failed=1
  fi
  if [[ -n ${policy_targets[$driver]} ]]; then
    check_suite "crates/policy/tests/${policy_targets[$driver]}.rs" yes || failed=1
  fi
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
  test_targets=()
  for target in ${driver_targets[$driver]}; do
    test_targets+=(--test "$target")
  done
  bash scripts/run-rust-tests.sh --locked -p "bookie-driver-$driver" \
    "${test_targets[@]}" -- --include-ignored --test-threads=1
  if [[ ${integrity_targets[$driver]} == yes ]]; then
    bash scripts/run-rust-tests.sh --locked -p bookie-data-integrity-tests \
      --test "$driver" -- --include-ignored --test-threads=1 --nocapture
  fi
  if [[ -n ${policy_targets[$driver]} ]]; then
    bash scripts/run-rust-tests.sh --locked -p bookie-policy \
      --test "${policy_targets[$driver]}" -- --include-ignored --test-threads=1
  fi
  cleanup_current
done
