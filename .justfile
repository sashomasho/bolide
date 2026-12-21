set positional-arguments

# Runs through shell.nix unless already inside a Nix shell (nix-shell / direnv).
dev_bin := "target/debug/bolide"
rel_bin := "target/release/bolide"

# List recipes
default:
    @just --list

# Build debug binary (deps optimized at opt-level=2 via Cargo.toml)
build:
    @just _exec cargo build

# Build stripped release binary -> target/release/bolide
release:
    @just _exec cargo build --release

# Build debug and run (pass extra CLI args, e.g. `just dev -q 'tag:unread'`)
dev *args: build
    @just _exec {{dev_bin}} "$@"

# Run last debug build without rebuilding
run-dev *args:
    @just _exec {{dev_bin}} "$@"

# Build release and run (pass extra CLI args, e.g. `just run-release -q 'tag:unread'`)
run-release *args: release
    @just _exec {{rel_bin}} "$@"

# Run last release build without rebuilding
run *args:
    @just _exec {{rel_bin}} "$@"

# Run unit tests (debug)
test:
    @just _exec cargo test

# Run unit tests (release)
test-release:
    @just _exec cargo test --release

# Run clippy across all targets
check:
    @just _exec cargo clippy --all-targets

# Run built-in sample HTML email in release mode
sample: release
    @just _exec {{rel_bin}} --sample --allow-remote-images

# Install the icon and a desktop entry (running this checkout's release build) for the current user
install-desktop: release
    #!/usr/bin/env bash
    set -euo pipefail
    data="${XDG_DATA_HOME:-$HOME/.local/share}"
    for f in assets/icons/hicolor/*/apps/bolide.*; do
        install -Dm644 "$f" "$data/icons/${f#assets/icons/}"
    done
    mkdir -p "$data/applications"
    sed "s|^Exec=bolide$|Exec=$PWD/{{rel_bin}}|" assets/bolide.desktop > "$data/applications/bolide.desktop"
    echo "Installed to $data (icon: bolide, entry: applications/bolide.desktop)"

# Internal helper: execute directly if already in nix-shell, otherwise via shell.nix preserving args
[private]
_exec +cmd:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -n "${IN_NIX_SHELL:-}" ]; then
        exec "$@"
    else
        quoted=$(printf '%q ' "$@")
        exec nix-shell --run "$quoted"
    fi
