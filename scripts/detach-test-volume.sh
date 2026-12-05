#!/usr/bin/env bash
set -euo pipefail

mountpoint=$(cd "${1:?mount point required}" && pwd -P)

is_mounted() {
  mount | awk -v target="$mountpoint" '$2 == "on" && $3 == target { found = 1 } END { if (found) print "yes"; else print "no" }'
}

if [ "$(is_mounted)" != yes ]; then
  exit 0
fi

if hdiutil detach "$mountpoint"; then
  exit 0
fi

if [ "$(is_mounted)" = yes ]; then
  hdiutil detach -force "$mountpoint"
fi
