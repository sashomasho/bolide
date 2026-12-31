# Bolide

[![CI](https://github.com/sashomasho/bolide/actions/workflows/ci.yml/badge.svg)](https://github.com/sashomasho/bolide/actions/workflows/ci.yml)

A fast, keyboard-driven [notmuch](https://notmuchmail.org) email client for Linux, inspired
by [Astroid](https://github.com/astroidmail/astroid). It is written in Rust: the interface uses
[GPUI](https://gpui.rs) and HTML mail is drawn by [Blitz](https://github.com/DioxusLabs/blitz).
It needs no GTK and no WebKit.

*A bolide is a bright meteor: a rock from the same sky as an asteroid.*

![Bolide showing a conversation beside the thread list](docs/screenshots/conversation.png)

> **Status:** young but in daily use by its author. Expect rough edges and config changes
> between releases. Bug reports are welcome.

## Features

- **Search first.** Every view is a notmuch query. Saved searches sit in a sidebar, grouped
  and with unread counts. Search tabs and thread tabs open side by side, and the query bar keeps
  a history.
- **Large mailboxes.** The thread list streams results in the background and stays smooth with
  tens of thousands of threads.
- **Conversation view.** Threads show as a reply tree. Unread messages open on their own, and
  `/` finds text across every message in the thread.
- **HTML mail without a browser engine.** Blitz renders the HTML and CSS. Remote images stay
  blocked until you ask for them. Newsletters wider than the pane are scaled to fit, and any
  message can switch to plain text.
- **Preview pane or wide list.** The selected thread can show beside the list, or the list can
  use one line per thread across the whole window (`Ctrl+\` switches).
- **Tagging.** Archive, flag, mark read or unread, spam, delete, or edit tags with completion.
  Actions apply to one thread or to a selection (`t` marks a thread, `v` selects a range), and
  `u` undoes them. Changes stay in sync with maildir flags.
- **Writing mail.** Reply, reply all, forward and edit drafts. The composer completes addresses
  from your own mail and supports signatures, attachments and an external editor
  (`$EDITOR`). Drafts are autosaved. Mail goes out through any sendmail-compatible command,
  msmtp by default.
- **PGP/MIME and S/MIME.** Signatures are verified and messages decrypted through notmuch and
  GnuPG, so your keyring and gpg-agent work as usual.
- **Calendar invites** show as event cards, in your local time.
- **Attachments** can be opened or saved. Part filters can show a part's text, a PDF for
  example, through a command of your choice.
- **Themes.** Light, dark, Tokyo Night and Catppuccin are built in. You can define your own
  theme, or load a base16 scheme. Tags get stable colours, which you can override, and can show
  as icons.
- **Configurable.** Every key binding can be changed, zoom applies to the whole app, and the
  config reloads while the app runs.

<table>
  <tr>
    <td><img src="docs/screenshots/html-mail.png" alt="An HTML newsletter in the light theme"></td>
    <td><img src="docs/screenshots/wide-layout.png" alt="The wide one-line thread list"></td>
  </tr>
  <tr>
    <td align="center">HTML mail, light theme</td>
    <td align="center">Wide layout, Tokyo Night</td>
  </tr>
</table>

![The same view in four themes](docs/screenshots/themes.png)

## Requirements

- Linux with a Wayland compositor. X11 is an optional build feature (see [X11](#x11)).
- A GPU with Vulkan support: its driver and the Vulkan loader.
- [notmuch](https://notmuchmail.org), both the library and the `notmuch` command, with a
  database already set up (`notmuch setup` and `notmuch new`). Bolide reads your notmuch
  config and does not fetch mail itself. [Setting up mail](docs/mail-setup.md) lists the tools
  for fetching (mbsync, lieer for Gmail, …), sending, tagging and new-mail notifications.
- To send mail, a sendmail-compatible command such as [msmtp](https://marlam.de/msmtp/).
- Optional: GnuPG for PGP/MIME, gpgsm for S/MIME.

## Installing

### Prebuilt binaries

Every [release](https://github.com/sashomasho/bolide/releases) has tarballs for x86_64 and
aarch64 Linux. They run on any distribution from Ubuntu 22.04 (glibc 2.35) onwards that has
notmuch, the Vulkan loader and libxkbcommon-x11 installed (the last two are `libvulkan1` and
`libxkbcommon-x11-0` on Debian and Ubuntu, `vulkan-loader` and `libxkbcommon-x11` on Fedora).
Each tarball is laid out as an install prefix, so this puts the binary in `~/.local/bin` and the
desktop entry and icons in `~/.local/share`:

```sh
tar -xzf bolide-v*-x86_64-linux.tar.gz -C ~/.local --strip-components=1
```

The binaries include X11 support.

### With Nix

The repository is a flake:

```sh
nix run github:sashomasho/bolide          # try it
nix profile install github:sashomasho/bolide
```

`.#x11` builds with X11 support. For NixOS or Home Manager, add the flake as an input and use
`packages.<system>.default`, or apply `overlays.default` to get `pkgs.bolide`. The package
installs the desktop entry and icons.

### From source

Bolide builds with Rust 1.100. `rust-toolchain.toml` pins that release, and rustup installs it
on the first build. You also need these build tools and development packages:

- pkg-config, cmake, clang (for bindgen) and python3
- notmuch, wayland, libxkbcommon, fontconfig, freetype and openssl
- the Vulkan loader, needed at run time

On Debian or Ubuntu these are:

```sh
sudo apt install pkg-config cmake clang python3 libnotmuch-dev libwayland-dev \
  libxkbcommon-dev libfontconfig-dev libfreetype-dev libssl-dev libvulkan1
```

On Fedora:

```sh
sudo dnf install pkgconf cmake clang python3 notmuch-devel wayland-devel \
  libxkbcommon-devel fontconfig-devel freetype-devel openssl-devel vulkan-loader
```

Then build and install:

```sh
cargo build --release
cp target/release/bolide ~/.local/bin/
just install-desktop    # optional: icon and desktop entry for app launchers
```

On Nix without flakes, `nix-shell` provides all of these.

### X11

Bolide is Wayland-native. Build with `--features x11` (or `nix build .#x11`) to add X11
support, which also needs libxcb and libxkbcommon-x11. When both are available, Wayland is
used. A build without X11 that starts in an X-only session prints an error and exits.

## Usage

```sh
bolide                     # opens the first saved search, or tag:inbox
bolide -q 'tag:unread'     # start with a query
bolide --file message.eml  # open one message file or maildir folder
bolide --help
```

Press `?` at any time to see every shortcut for the current view. The defaults follow Astroid
and Vim:

| Where | Keys |
| --- | --- |
| Everywhere | `?` help · `m` compose · `u` undo · `s` sidebar · `Ctrl+T` new search · `Ctrl+W` close tab · `Alt+1…9` go to tab · `Ctrl+\` preview pane · `Ctrl+=` / `Ctrl+-` / `Ctrl+0` zoom |
| Thread list | `j` / `k` move · `/` search · `Enter` open · `Tab` next unread · `a` archive · `*` flag · `N` read/unread · `l` edit tags · `t` mark · `v` select range · `D` delete · `S` spam · `r` refresh |
| Thread | `j` / `k` scroll · `n` / `p` next or previous message · `Enter` expand · `r` reply · `R` reply all · `f` forward · `A` attachments · `H` HTML or text · `i` remote images · `J` / `K` next or previous thread · `q` close |
| Compose | `i` edit · `a` attach · `E` external editor · `S` signature |

## Configuration

Bolide works without a config file. To change anything, copy
[`config.example.toml`](config.example.toml) to `~/.config/bolide/config.toml` and uncomment
what you need. Every option is documented there: saved searches, display and layout, themes,
tag colours and icons, key bindings, compose and sending, crypto, attachments and part filters.
Changes apply while the app is running.

Mail account settings, such as your name, addresses and the database path, come from notmuch's
own config. Query history and draft autosaves are kept in `~/.local/state/bolide/`.

## Building and hacking

```sh
nix-shell --run "cargo test"         # or plain cargo with the packages above
nix-shell --run "cargo run -- --sample"
```

The `.justfile` has shortcuts for these (`just test`, `just run`, `just sample`, …).

## Acknowledgements

Bolide owes its workflow to [Astroid](https://github.com/astroidmail/astroid) and all its mail
handling to [notmuch](https://notmuchmail.org). It is built on [GPUI](https://gpui.rs), from
the Zed editor, and on [Blitz](https://github.com/DioxusLabs/blitz), from Dioxus. The icons in
the interface are from [Lucide](https://lucide.dev).

## License

Copyright (C) 2026 Alex Yosifov

Bolide is free software: you can redistribute it and/or modify it under the terms of the GNU
General Public License as published by the Free Software Foundation, either version 3 of the
License, or (at your option) any later version. See [LICENSE](LICENSE).
