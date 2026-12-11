# Progress — `gpui-mail-viewer`

Last updated: 2026-12-11

## Goal
Build a pure-Rust, native-Wayland **notmuch** email client (Astroid-inspired) using **GPUI** (`gpui-kit`) for all UI chrome and **Blitz** for HTML email rendering, while keeping the codebase clean and idiomatic for learning GPUI.

## Completed & Verified

### Architecture & Tooling
- **Pure Rust + Native Wayland**: Zero GTK, WebKitGTK, GLib, libsoup, or X11/XWayland dependencies (`ldd target/release/gpui-mail-viewer` links only `libxkbcommon`, `libfontconfig`, `libfreetype`, `libnotmuch`, compression/PNG libs, `libc`, plus runtime-loaded Vulkan/Wayland).
- **NixOS shell (`shell.nix`) & `.justfile`**:
  - Minimal `shell.nix` (`vulkan-loader`, `wayland`, `libxkbcommon`, `fontconfig`, `freetype`, `notmuch`, `openssl`, `cacert`).
  - `.justfile` auto-detects `IN_NIX_SHELL` and supports `just build`, `just dev`, `just release`, `just run`, `just run-release`, `just test`, `just test-release`, `just check`, `just sample`.
- **Build profiles (`Cargo.toml`)**:
  - `anyrender_vello_cpu` with `features = ["multithreading"]`.
  - `[profile.dev]` uses `debug = "line-tables-only"` and `[profile.dev.package."*"] opt-level = 2`.
  - `[profile.release]` uses `strip = true`, `lto = "thin"` (~60 MB binary).

### Notmuch Query & Thread List (`src/notmuch_db.rs`, `src/thread_list.rs`)
- Read-only `libnotmuch` (`notmuch = "0.8.1"`) with automatic `search.exclude_tags` support.
- Background streaming search (`100` rows first for fast paint, then `2000`/batch) with generation-based cancellation on new queries.
- Editable GPUI `Input` query bar (`Enter` to search, `Esc` to return to list) + quick preset buttons (`inbox`, `unread`, `flagged`, `all`).
- Virtualized `uniform_list` with Astroid-style columns (date, message count, authors, bold unread subject, colored tag pills) and scoped `key_context("ThreadList")` bindings (`/`, `Ctrl+L`, `j`/`k`/arrows, `PgUp`/`PgDn`, `g`/`G`, `r`, `Enter`).

### Message & Thread Views (`src/blitz_view.rs`, `src/thread_view.rs`, `src/mail.rs`, `src/main.rs`)
- **Shared Blitz resources (`BlitzGlobals`)**: Single shared `tokio::Runtime` and `blitz_dom::FontContext` via GPUI `Global`.
- **Plain-text emails (`!had_html_part`)**: rendered natively in GPUI `TextView` with persisted `Entity<TextViewState>`, converting `>` reply quotes to `<blockquote>` and auto-linking `http(s)://` URLs with clickable browser open + native GPUI `Tooltip` on hover.
- **HTML emails (`had_html_part`)**: rendered via headless **Blitz** (`blitz-html` + `blitz-dom` + `blitz-paint` + `blitz-net` + multithreaded `anyrender_vello_cpu`) into `gpui::RenderImage` at exact `1:1` physical pixel sizing:
  - Supports both `FillViewport` (standalone) and `AutoHeight` (tiled vertical strips up to `1024px` tall, dropping GPU textures when collapsed).
  - Calls `self.renderer.reset()` before each paint, `self.doc.clear_changes()` after `resolve_frame`, and tracks scroll origin without waking entities on scroll.
  - Privacy-first remote image gating (`Load Remote Images` / `i`), inline `cid:`/`data:` image resolution, clickable links, `#fragment` scrolling, dynamic cursor + URL preview pill, drag-to-select text + `Ctrl+C`/`Cmd+C`.
- **Multi-message Astroid-style `ThreadView`**:
  - Loads full reply trees (`toplevel_messages()` + recursive `replies()` with depth indentation) from notmuch.
  - Virtualized `gpui::list` (`ListState`) + `Scrollbar::vertical` with automatic re-measurement on expand/collapse, async HTML parse, Blitz height updates, and zoom changes.
  - Auto-expands unread messages (or newest if all read); collapsed cards stay pure GPUI with zero Blitz/Maildir cost; per-message Blitz ↔ TextView toggle (`H`).

### Keyboard Navigation & Zoom (`src/keymap.rs`, `src/zoom.rs`)
- Centralized Astroid/`notmuch-tauri` actions and context-scoped keybindings (`ThreadList`, `QueryBar`, `ThreadView`, `BlitzMailView`, `HelpOverlay`), including multi-key `"g g"`, `Tab`/`Shift+Tab` unread jumps, `n`/`p` message focus, `o`/`O` expand/collapse, `J`/`K` next/prev thread, and `?` shortcuts overlay.
- Application-wide zoom (`Ctrl++`/`Ctrl+=`, `Ctrl+-`, `Ctrl+0`, `--zoom <factor>`, clickable status bar zoom indicator) scaling GPUI `rem_size`, `Theme` font sizes, `rems`-based layouts, and Blitz `Viewport::zoom` + hit-testing in lockstep.

### Tagging & Mutations (`src/notmuch_db.rs`, `src/main.rs`, `src/thread_list.rs`, `src/thread_view.rs`)
- Short-lived `open_rw()` with Xapian lock retry, atomic sections (`begin_atomic`/`end_atomic`), and `maildir.synchronize_flags` support (`tags_to_maildir_flags`).
- Astroid/`notmuch-tauri` actions in both thread list and thread view: `a` archive/unarchive (`-/+inbox`), `N` toggle `unread`, `*` toggle `flagged`, `l` interactive tag prompt modal (`+add -remove`, clickable current-tag removal chips, live-filtered DB tag suggestions), and `u` exact per-message undo stack with toast feedback and live in-place list/thread updates.

### Multi-Tab Workspace (`src/main.rs`, `src/keymap.rs`, `src/thread_list.rs`)
- Borderless elevated tab bar with bundled Lucide SVG icons (`Inbox`, `Search`, `FileText`, `Close`, `Plus`), hover-revealed close buttons, middle-click close, and deduplicated thread tabs.
- Keyboard-first tab navigation (`Ctrl+t` new search tab, `Ctrl+w` / `q` close tab, `g t` / `g T` & `Ctrl+Tab` / `Ctrl+Shift+Tab` cycle tabs, `Alt+1..9` jump to tab).
- Source-list tracking via `WeakEntity<ThreadListView>` for `J`/`K` stepping and return-to-source on close, plus live cross-tab propagation of tag mutations/undo and zoom.

## Next Steps
1. **Config file**:
   - Optional TOML config (default query, saved searches, zoom, theme, keybinding overrides matching `notmuch-tauri`).
2. **Attachments & message actions**:
   - Attachment bar (save/open attachments) and external compose/reply hooks.
