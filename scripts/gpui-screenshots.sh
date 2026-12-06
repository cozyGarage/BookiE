#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
export BOOKIE_SCREENSHOT_DIR="${1:-${BOOKIE_SCREENSHOT_DIR:-$root/target/screenshots}}"
cd "$root/apps/gpui"
cargo test --bin bookie render_documentation_screenshots -- --ignored --nocapture
echo "screenshots written to $BOOKIE_SCREENSHOT_DIR"
