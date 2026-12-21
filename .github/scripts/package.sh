#!/bin/sh
# Lay out a release tarball as an install prefix:
#   tar -xzf bolide-*.tar.gz -C ~/.local --strip-components=1
set -eu
name=$1
rm -rf "$name" && mkdir -p "$name/bin" "$name/share/applications" "$name/share/doc/bolide"
install -m755 target/release/bolide "$name/bin/"
install -m644 assets/bolide.desktop "$name/share/applications/"
cp -r assets/icons "$name/share/"
install -m644 README.md LICENSE config.example.toml "$name/share/doc/bolide/"
cp -r docs/mail-setup.md "$name/share/doc/bolide/"
tar -czf "$name.tar.gz" "$name"
sha256sum "$name.tar.gz" > "$name.tar.gz.sha256"
