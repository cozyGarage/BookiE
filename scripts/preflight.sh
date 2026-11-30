#!/usr/bin/env bash
# Fast local gate before a full GTK or GPUI UI link.
# Intentionally skips bookie-app and bookie-gpui from CRATES clippy/nextest so the
# gate stays seconds-to-minutes; fmt, deny, crate-boundaries, bounded-operations,
# driver-id branches and the other guards still cover both UI crates (ADR 0061).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [[ -f "$ROOT/scripts/dev-env.sh" ]]; then
  # shellcheck source=/dev/null
  source "$ROOT/scripts/dev-env.sh"
fi

# Keep builds on disk; agent environments sometimes point CARGO_TARGET_DIR at tmpfs.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
case "$CARGO_TARGET_DIR" in
  /tmp/*) export CARGO_TARGET_DIR="$ROOT/target" ;;
esac

CRATES=(
  bookie-core
  bookie-driver-registry
  bookie-policy
  bookie-storage
  bookie-transport
  bookie-app-services
  bookie-results
  bookie-ssh
  bookie-checks
  bookie-kafka-browser
  bookie-avro-container
  bookie-pg-sessions
  bookie-dump
  bookie-mcp
  bookie-agentd
  bookie-audit
  bookie-driver-postgres
  bookie-driver-mysql
  bookie-driver-sqlite
  bookie-driver-mssql
  bookie-driver-clickhouse
  bookie-driver-redis
  bookie-driver-mongodb
  bookie-driver-oracle
  bookie-driver-cassandra
  bookie-release-tests
  bookie-driver-tls-tests
  bookie-data-integrity-tests
)

PKG_ARGS=()
for c in "${CRATES[@]}"; do
  PKG_ARGS+=(-p "$c")
done

echo "==> script harness"
bash scripts/test-harness.sh

echo "==> file size guardrail"
"$ROOT/scripts/check-file-size.sh"

echo "==> bounded database operations in the GUI"
"$ROOT/scripts/check-bounded-operations.sh"

echo "==> panic sites in production code"
"$ROOT/scripts/check-panic-sites.sh"

echo "==> crate boundaries"
python3 scripts/check-crate-boundaries.py

echo "==> driver id branches"
python3 scripts/check-driver-id-branches.py
python3 scripts/check-ui-patterns.py

echo "==> function sizes"
python3 scripts/check-function-size.py

echo "==> comment lines"
python3 scripts/check-comment-lines.py
python3 scripts/release-notes.py fragments

echo "==> cargo fmt --check (workspace)"
cargo fmt --all -- --check

echo "==> cargo clippy (non-GTK crates)"
cargo clippy "${PKG_ARGS[@]}" --all-targets -- -D warnings

echo "==> nextest --lib --bins (non-GTK crates)"
NEXTEST="$("$ROOT/scripts/ensure-nextest.sh")"
unit_bundle="${BOOKIE_UNIT_BUNDLE:-${BOOKIE_TEST_BUNDLE:-}}"
if [[ -n "$unit_bundle" ]]; then
  expected_group=()
  if [[ -n "${BOOKIE_UNIT_BUNDLE:-}" ]]; then expected_group+=(--expected-group workspace); fi
  python3 "$ROOT/scripts/ci-test-bundle.py" verify "$unit_bundle" \
    "${BOOKIE_SOURCE_COMMIT:-${GITHUB_SHA:?source revision required}}" "${expected_group[@]}"
  packages=""
  for crate in "${CRATES[@]}"; do
    packages+="${packages:+ | }package(=$crate)"
  done
  "$NEXTEST" nextest run --archive-file "$unit_bundle/nextest.tar.zst" \
    --workspace-remap "$ROOT" --profile "${BOOKIE_NEXTEST_PROFILE:-default}" --no-tests=fail \
    -E "($packages) & (kind(lib) | kind(bin))"
elif [[ "${BOOKIE_REQUIRE_PREBUILT:-0}" == 1 ]]; then
  echo 'a source-matched prebuilt test bundle is required' >&2
  exit 1
else
  "$NEXTEST" nextest run "${PKG_ARGS[@]}" --lib --bins --profile "${BOOKIE_NEXTEST_PROFILE:-default}" --no-tests=fail
fi

echo "==> sandbox integration tier"
"$ROOT/scripts/test-sandbox.sh"

echo "Preflight passed. Next:"
echo "  ./scripts/ci-local.sh        # full workspace incl. GTK app"
echo "  ./scripts/build-deb.sh       # only when you need a local package"
