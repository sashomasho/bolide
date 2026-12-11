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

### Message Rendering (`src/blitz_view.rs`, `src/mail.rs`, `src/main.rs`)
- **Plain-text emails (`!had_html_part`)**: rendered natively in GPUI `TextView` (no Blitz overhead), converting `>` reply quotes to `<blockquote>` and auto-linking `http(s)://` URLs with clickable browser open + native GPUI `Tooltip` on hover.
- **HTML emails (`had_html_part`)**: rendered via headless **Blitz** (`blitz-html` + `blitz-dom` + `blitz-paint` + `blitz-net` + multithreaded `anyrender_vello_cpu`) into `gpui::RenderImage` at exact `1:1` physical pixel sizing:
  - Calls `self.renderer.reset()` before each paint (prevents frame stacking / crushed AA edges) and defers initial bounds updates via `window.defer` (prevents zoomed placeholder frames).
  - Privacy-first remote image gating (`Load Remote Images` toggle), inline `cid:`/`data:` image resolution, clickable links, `#fragment` scrolling, dynamic cursor + bottom-left URL preview pill, drag-to-select text + `Ctrl+C`/`Cmd+C`.

## Next Steps
1. **Shared Blitz resources (`Global`)**: Share one `tokio::Runtime` and one `parley::FontContext` across all `BlitzMailView` instances so multi-message threads open instantaneously.
2. **Multi-message Astroid-style `ThreadView`**:
   - Load all messages in a thread from notmuch (with tags, headers, snippet, read/unread state).
   - Stack messages inside a single GPUI scroll view with expand/collapse (auto-expanding unread messages, or the latest message if all are read; collapsed cards in pure GPUI with zero Blitz cost).
   - Auto-height Blitz rendering (tiled vertical strips for tall emails) so there are no nested scrollbars inside a thread.
3. **Tagging & multi-query tabs** (future):
   - Astroid tag actions (`a` archive, `u` toggle unread, `f` flag, `+`/`-` tag prompt) using `open_rw()` + live list updates.
   - Multi-tab workspace (`TabBar`) for multiple simultaneous queries and open threads.
