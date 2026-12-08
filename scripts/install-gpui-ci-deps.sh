#!/usr/bin/env bash
set -euo pipefail

sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libx11-xcb-dev libxcb1-dev libxcb-xkb-dev libvulkan-dev mesa-vulkan-drivers libssl-dev libsqlite3-dev \
  libkrb5-dev libclang-dev pkg-config
