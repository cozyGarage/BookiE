#!/usr/bin/env bash
set -euo pipefail

target="${1:?cargo target directory}"
bundle="${2:?BookiE.app bundle destination directory}"
version="${3:?bundle version}"

if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]]; then
  echo "Invalid bundle version: $version" >&2
  exit 1
fi

macos_dir="$bundle/Contents/MacOS"
resources_dir="$bundle/Contents/Resources"
mkdir -p "$macos_dir" "$resources_dir/licenses/icons" "$resources_dir/licenses/themes"

binaries=(bookie bookie-askpass bookie-agentd bookie-audit)
for binary in "${binaries[@]}"; do
  install -m 0755 "$target/release/$binary" "$macos_dir/$binary"
done

sed "s/__VERSION__/${version}/g" apps/gpui/packaging/Info.plist.in > "$bundle/Contents/Info.plist"
chmod 0644 "$bundle/Contents/Info.plist"
if command -v plutil >/dev/null 2>&1; then
  plutil -lint "$bundle/Contents/Info.plist"
fi

if command -v iconutil >/dev/null 2>&1 && command -v sips >/dev/null 2>&1; then
  iconset_root="$(mktemp -d)"
  trap 'rm -rf -- "$iconset_root"' EXIT
  iconset="$iconset_root/BookiE.iconset"
  mkdir -p "$iconset"
  src_png="apps/gpui/packaging/bookie.png"
  for size in 16 32 128 256 512; do
    double=$((size * 2))
    sips -s format png -z "$size" "$size" "$src_png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    sips -s format png -z "$double" "$double" "$src_png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
  done
  iconutil -c icns "$iconset" -o "$resources_dir/BookiE.icns"
  chmod 0644 "$resources_dir/BookiE.icns"
elif [ "$(uname -s)" = "Darwin" ]; then
  echo "iconutil and sips are required to generate BookiE.icns on macOS" >&2
  exit 1
else
  install -m 0644 apps/gpui/packaging/bookie.png "$resources_dir/BookiE.png"
fi

install -m 0644 LICENSE.md "$resources_dir/LICENSE.md"
install -m 0644 "$target/THIRD_PARTY_NOTICES.md" "$resources_dir/THIRD_PARTY_NOTICES.md"
install -m 0644 apps/gpui/assets/icons/LICENSE "$resources_dir/licenses/icons/LICENSE"
install -m 0644 docs/adopted-code-attribution.md "$resources_dir/licenses/adopted-code-attribution.md"
install -m 0644 apps/gpui/themes/*-LICENSE.txt "$resources_dir/licenses/themes/"

if command -v otool >/dev/null 2>&1; then
  for binary in "${binaries[@]}"; do
    printf '%s\n' "$binary"
    otool -L "$macos_dir/$binary"
  done > "$resources_dir/RUNTIME_DEPENDENCIES.txt"
  if grep -E '^[[:space:]]+(/opt/homebrew/|/usr/local/|@rpath/|@loader_path/)' "$resources_dir/RUNTIME_DEPENDENCIES.txt"; then
    echo "Packaged macOS binaries must not depend on unbundled external libraries" >&2
    cat "$resources_dir/RUNTIME_DEPENDENCIES.txt" >&2
    exit 1
  fi
elif [ "$(uname -s)" = "Darwin" ]; then
  echo "otool is required on macOS to verify runtime dependencies" >&2
  exit 1
else
  printf 'otool unavailable on %s; dynamic library verification skipped\n' "$(uname -s)" > "$resources_dir/RUNTIME_DEPENDENCIES.txt"
fi
chmod 0644 "$resources_dir/RUNTIME_DEPENDENCIES.txt"

printf '%s\n' "$version" > "$resources_dir/VERSION"
printf '%s\n' "$(git rev-parse HEAD)" > "$resources_dir/SOURCE_COMMIT"
chmod 0644 "$resources_dir/VERSION" "$resources_dir/SOURCE_COMMIT"
