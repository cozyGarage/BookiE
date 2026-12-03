#!/usr/bin/env bash
set -euo pipefail

target="${1:?cargo target directory}"
destination="${2:?package staging directory}"

mkdir -p "$destination"
install -m 0755 "$target/release/"{bookie,bookie-askpass,bookie-agentd,bookie-audit} "$destination/"
install -m 0644 LICENSE.md "$destination/LICENSE.md"
install -m 0644 "$target/THIRD_PARTY_NOTICES.md" "$destination/THIRD_PARTY_NOTICES.md"
install -Dm644 apps/gpui/assets/icons/LICENSE "$destination/licenses/icons/LICENSE"
install -Dm644 apps/gpui/packaging/com.bookie.linux.desktop "$destination/share/applications/com.bookie.linux.desktop"
install -Dm644 apps/gpui/packaging/com.bookie.linux-duckdb.xml "$destination/share/mime/packages/com.bookie.linux-duckdb.xml"
install -Dm644 apps/linux/flatpak/icons/scalable/com.bookie.linux.svg "$destination/share/icons/hicolor/scalable/apps/com.bookie.linux.svg"
install -Dm644 docs/adopted-code-attribution.md "$destination/licenses/adopted-code-attribution.md"
install -d "$destination/licenses/themes"
install -m 0644 apps/gpui/themes/*-LICENSE.txt "$destination/licenses/themes/"
for binary in bookie bookie-askpass bookie-agentd bookie-audit; do
  printf '%s\n' "$binary"
  ldd "$destination/$binary"
done > "$destination/RUNTIME_DEPENDENCIES.txt"
if grep -Fq 'not found' "$destination/RUNTIME_DEPENDENCIES.txt"; then
  cat "$destination/RUNTIME_DEPENDENCIES.txt" >&2
  exit 1
fi
printf '%s\n' "$(git rev-parse HEAD)" > "$destination/SOURCE_COMMIT"
