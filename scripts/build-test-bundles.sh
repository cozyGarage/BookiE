#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
revision=${BOOKIE_SOURCE_COMMIT:-$(git rev-parse HEAD)}
if [[ "$revision" != "$(git rev-parse HEAD)" ]]; then
  echo 'requested bundle revision differs from the checkout' >&2
  exit 1
fi
output=${1:?Usage: build-test-bundles.sh OUTPUT_DIRECTORY}
requested_group=${2:-default}
case "$requested_group" in
  default) groups=(default) ;;
  gpui) groups=(gpui) ;;
  all) groups=() ;;
  *) printf 'Unknown test bundle group: %s\n' "$requested_group" >&2; exit 2 ;;
esac
mkdir -p "$output"
output=$(realpath "$output")
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-8}
export CARGO_PROFILE_TEST_DEBUG=${CARGO_PROFILE_TEST_DEBUG:-0}
export CARGO_PROFILE_TEST_STRIP="${CARGO_PROFILE_TEST_STRIP:-symbols}"
nextest="$(bash scripts/ensure-nextest.sh)"
cargo metadata --locked --format-version 1 >/dev/null
build_workspace_bundles() {
  local config="$ROOT/scripts/ci-test-bundle-groups.json"
  build_messages="$output/default-build.jsonl"
  if [[ ! -f "$build_messages" ]]; then
    cargo test --locked --workspace --exclude bookie-app --exclude bookie-gpui --lib --bins --tests --no-run --message-format=json-render-diagnostics > "$build_messages"
  fi
  mapfile -t selected_groups < <(python3 -c 'import json,sys; print(*json.load(open(sys.argv[1]))["publish_groups"], sep="\n")' "$config")
  for group in "${selected_groups[@]}"; do
    local args=(--messages "$build_messages" --group "$group")
    while IFS= read -r package_kind; do args+=(--package-kind "$package_kind"); done < <(
      python3 -c 'import json,sys; group=json.load(open(sys.argv[1]))["groups"][sys.argv[2]]; print(*(f"{package}:{kind}" for kind,packages in group.items() for package in packages), sep="\n")' "$config" "$group"
    )
    python3 scripts/ci-test-bundle.py create "$output/$group" "$revision" "${args[@]}"
  done
  "$nextest" nextest archive --locked --workspace --exclude bookie-app --exclude bookie-gpui --lib --bins --tests \
    --archive-file "$output/workspace-nextest.tar.zst"
  python3 scripts/ci-test-bundle.py create "$output/workspace" "$revision" --messages "$build_messages" \
    --group workspace --archive "$output/workspace-nextest.tar.zst" --archive-only
}
for group in "${groups[@]}"; do
  selection=(--workspace)
  if [[ "$group" == gpui ]]; then
    selection=()
  fi
  package=()
  if [[ "$group" == gpui ]]; then package=(-p bookie-gpui); fi
  cargo test --locked "${package[@]}" "${selection[@]}" --lib --bins --tests --no-run --message-format=json-render-diagnostics > "$output/$group-build.jsonl"
  "$nextest" nextest archive --locked "${package[@]}" "${selection[@]}" --lib --bins --tests --archive-file "$output/$group-nextest.tar.zst"
  args=()
  if [[ "$group" == gpui ]]; then args+=(--archive-only); fi
  python3 scripts/ci-test-bundle.py create "$output/$group" "$revision" --messages "$output/$group-build.jsonl" \
    --group "$group" --archive "$output/$group-nextest.tar.zst" "${args[@]}"
done
if [[ "$requested_group" == all ]]; then
  build_workspace_bundles
fi
