# gpui-mail-viewer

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
    - `Enter` or double-click: open thread's newest message in Blitz (`Esc` / `q` returns to list)
    - `Ctrl+Q`: quit
- **HTML email viewer (`src/blitz_view.rs`, `src/mail.rs`)**:
  - Pure-Rust Blitz HTML+CSS renderer (with link clicking, hover URL preview, drag-to-select + `Ctrl+C`, and privacy-first **Load Remote Images** toggle) plus optional `TextView::html` side-by-side comparison.

## Running

```bash
# Build & test inside NixOS shell (provides libnotmuch, vulkan-loader, wayland, fontconfig, etc.)
nix-shell --run "cargo test --release && cargo build --release"

# Open notmuch thread list (defaults to `tag:inbox`)
nix-shell --run "./target/release/gpui-mail-viewer"

# Start with a custom notmuch query
nix-shell --run "./target/release/gpui-mail-viewer -q 'tag:unread'"

# Or open a single Maildir file / built-in sample directly
nix-shell --run "./target/release/gpui-mail-viewer --file ~/Mail/INBOX/cur/<msg>"
nix-shell --run "./target/release/gpui-mail-viewer --sample"
```
