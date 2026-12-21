# Bolide

A fast, modern **notmuch** email client inspired by [Astroid](https://github.com/astroidmail/astroid): a bolide is a bright meteor, a rock from the same sky.

Native-Wayland **notmuch** email client prototype in pure Rust using [GPUI](https://gpui.rs) (`gpui-kit` 0.13) + [Blitz](https://github.com/dioxuslabs/blitz) (`blitz-dom` / `blitz-paint` / `anyrender_vello_cpu`) — no GTK, no WebKitGTK, no X11/XWayland.

## Features
- **Notmuch search & streaming thread list (`src/notmuch_db.rs`, `src/thread_list.rs`)**:
  - Editable query bar (pre-filled with `tag:inbox`, or pass `-q "..."`) + quick preset buttons (`inbox`, `unread`, `flagged`, `all`).
  - Streams threads from `libnotmuch` on a background thread in batches (100 rows first for instant paint, then 2000/batch) with automatic cancellation when starting a new query.
  - Virtualized `uniform_list` handles 70k+ threads smoothly at 120 FPS.
  - Astroid-style keyboard navigation:
    - `/` or `Ctrl+L`: focus query bar (select all)
    - `Enter` (in query bar): run query and return focus to list
    - `Esc` (in query bar): return focus to list
    - `j` / `k` / `↑` / `↓` / `PgUp` / `PgDn` / `g` / `G`: move selection
    - `r`: refresh current query
    - `Enter` or double-click: open the thread in a tab (`Esc` / `q` returns to list); with the preview pane, `Enter` moves into the preview and `Shift+Enter` opens a tab
    - `Ctrl+\`: toggle the preview pane
    - `Ctrl+Q`: quit
- **Preview pane (`[display] preview-pane`, `Ctrl+\` or the tab-bar button)**:
  - The selected thread shows beside the list, following the cursor (debounced, loaded in the background); `Enter` moves into it, `q` / `Esc` back, `J` / `K` step the list.
  - List rows stack authors and date, subject, and tags on 2 or 3 lines (`preview-row-lines`), compact to comfortable (`preview-row-spacing`); the wide layout's column settings (`line-spacing`, `date-position`, `date-width`, `authors-width`) don't apply there.
  - Unread threads are marked read after `preview-read-delay` seconds, or on moving into the preview. The divider is draggable (`preview-list-width`).
  - HTML mail wider than the pane (fixed-width newsletter tables) is scaled down to fit, to half size at most.
  - Toolbars stay on one row: buttons that don't fit go into a `⋯` menu, and a cramped query field takes the whole row while focused.
- **Themes (`[display] theme`, `src/themes.rs`)**:
  - Light, dark (neutral grey), following the system, Tokyo Night (Night, Storm, Day) and Catppuccin (Mocha, Macchiato, Frappé, Latte); the status bar's palette button switches and saves.
  - Your own themes as `[themes.<name>]` tables: `bg`, `fg` and `accent` (or a built-in `base`), with every other colour optional and mixed from those when left out, or from a base16 scheme (a `.yaml` file or `base00` … `base0F`). See `config.example.toml`.
- **HTML email viewer (`src/blitz_view.rs`, `src/mail.rs`)**:
  - Pure-Rust Blitz HTML+CSS renderer (with link clicking, hover URL preview, drag-to-select + `Ctrl+C`, and privacy-first **Load Remote Images** toggle) plus optional `TextView::html` side-by-side comparison.

## Running

```bash
# Build & test inside NixOS shell (provides libnotmuch, vulkan-loader, wayland, fontconfig, etc.)
nix-shell --run "cargo test --release && cargo build --release"

# Open notmuch thread list (defaults to `tag:inbox`)
nix-shell --run "./target/release/bolide"

# Start with a custom notmuch query
nix-shell --run "./target/release/bolide -q 'tag:unread'"

# Or open a single Maildir file / built-in sample directly
nix-shell --run "./target/release/bolide --file ~/Mail/INBOX/cur/<msg>"
nix-shell --run "./target/release/bolide --sample"
```

Bolide is Wayland-native. X11 support is the optional `x11` Cargo feature
(`cargo build --release --features x11`, or the flake's `.#x11` package); Wayland still wins
when both are available. Without it, a session with only `DISPLAY` set gets a clear error
instead of a window.

As a Nix package: `nix build` (result/bin/bolide, with its desktop entry and icons) or
`nix run`; other flakes can take `packages.<system>.default` (or `.x11`) or `overlays.default`. The Rust
release is pinned in `rust-toolchain.toml` (used by rustup and by the flake).

`just install-desktop` installs the app icon (`assets/icons/`) and a desktop entry that runs this
checkout's release build, so launchers and bars show Bolide with its icon.

Configuration lives in `~/.config/bolide/config.toml` (see `config.example.toml`), state such as
query history and compose autosaves in `~/.local/state/bolide/`.

## License

Copyright (C) 2026 Alex Yosifov

Bolide is free software: you can redistribute it and/or modify it under the terms of the GNU
General Public License as published by the Free Software Foundation, either version 3 of the
License, or (at your option) any later version. See [LICENSE](LICENSE).

It links [notmuch](https://notmuchmail.org), which is GPL-3.0-or-later as well.
