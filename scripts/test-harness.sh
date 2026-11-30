#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

on_ci="${CI:-}${GITHUB_ACTIONS:-}${GITEA_ACTIONS:-}${FORGEJO_ACTIONS:-}"
python3 scripts/inventory-ignored-tests.py --check
if [[ -z "$on_ci" ]]; then
  python3 scripts/check-gtk-blocking.py
  python3 scripts/check-gtk-markup.py
fi
python3 scripts/check-doc-links.py
python3 scripts/check-doc-symbols.py
if [[ -z "$on_ci" ]]; then
  python3 scripts/update-translations.py --check
  python3 scripts/check-packaging-metadata.py
fi
python3 scripts/check-moved-paths.py
python3 scripts/check-release-version.py
if [ -z "${CARGO_ABOUT:-}" ]; then
  CARGO_ABOUT="$(scripts/ensure-cargo-about.sh)"
  export CARGO_ABOUT
fi
if [[ -z "$on_ci" ]]; then
  python3 scripts/update-third-party-notices.py --check --cached
else
  notice_output="$(mktemp "${TMPDIR:-/tmp}/bookie-gpui-notices.XXXXXX")"
  trap 'rm -f -- "$notice_output"' EXIT
  python3 scripts/update-third-party-notices.py --gpui-output "$notice_output"
fi
if [[ -n "$on_ci" || -n "${BOOKIE_SERIAL_SCRIPT_TESTS:-}" ]]; then
  python3 -m unittest discover -s scripts/tests -p 'test_*.py'
else
  python3 scripts/run-script-tests.py
fi
if [[ -z "$on_ci" ]]; then
  python3 -m unittest discover -s scripts/tests -p 'gtk_test_*.py'
  python3 scripts/tests/test_arch_candidate.py
  python3 scripts/tests/test_deb_package.py
fi
