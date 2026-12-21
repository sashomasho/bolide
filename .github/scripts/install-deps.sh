#!/bin/sh
# Build dependencies on Debian/Ubuntu, for CI and release builds.
set -eu
apt-get update
apt-get install -y --no-install-recommends \
  build-essential pkg-config cmake clang python3 \
  libnotmuch-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libxcb1-dev libfontconfig-dev libfreetype-dev libssl-dev
