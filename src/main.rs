mod app;
mod attachment_label;
mod base16;
mod blitz_view;
mod compose_view;
mod config;
mod dates;
mod event_card;
mod icons;
mod keymap;
mod lightbox;
mod links;
mod mail;
mod mail_viewer;
mod menu;
mod perf;
mod sidebar;
mod text_style;
mod themes;
mod thread_list;
mod thread_view;
mod toolbar;
#[cfg(test)]
mod unicode_stress;
mod wheel;
mod zoom;

use clap::{Parser, ValueEnum};
use config::{BodyPref, load_config};
use gpui_kit::*;
use mail::message::{load_email, sample_email};
use std::path::PathBuf;

use crate::{
    app::{AppView, apply_window_appearance_and_zoom},
    mail_viewer::{MailViewer, ViewMode},
};

/// The app's name as shown to people, such as in the window title. Paths and the
/// window's app id use [`mail::paths::APP_DIR`].
const APP_NAME: &str = "Bolide";

actions!(mail_viewer, [BackToList]);

#[derive(Parser, Debug)]
#[command(
    name = "bolide",
    about = "Native-Wayland notmuch email client (Astroid-inspired)"
)]
struct Cli {
    /// Path to a TOML config file (default: $XDG_CONFIG_HOME/bolide/config.toml)
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Initial notmuch search query (overrides first `[[searches]]` entry / `tag:inbox`)
    #[arg(short, long)]
    query: Option<String>,

    /// Open a single Maildir file or folder directly instead of the notmuch thread list
    #[arg(short, long)]
    file: Option<PathBuf>,

    /// Render the built-in rich HTML sample email directly
    #[arg(long)]
    sample: bool,

    /// Initial message render mode (overrides `[display] body`)
    #[arg(long, value_enum)]
    mode: Option<UserViewMode>,

    /// Allow HTML emails to load remote http(s) images and styles by default
    #[arg(long)]
    allow_remote_images: bool,

    /// Initial application zoom factor (e.g. 1.2 for 120%, clamped to 0.6..=2.5)
    #[arg(long)]
    zoom: Option<f32>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum UserViewMode {
    #[value(name = "html", alias = "blitz")]
    Blitz,
    #[value(name = "text", alias = "textview")]
    Textview,
    Both,
}

impl From<UserViewMode> for ViewMode {
    fn from(value: UserViewMode) -> Self {
        match value {
            UserViewMode::Blitz => ViewMode::Blitz,
            UserViewMode::Textview => ViewMode::Textview,
            UserViewMode::Both => ViewMode::Both,
        }
    }
}

/// Make glibc give every allocation of 1 MiB or more its own mapping, handed
/// back to the system on free. By default glibc raises this threshold to the
/// size of each large block freed, so HTML tile bitmaps (6-12 MiB, drawn on
/// many background threads) end up in per-thread arenas that keep their
/// memory after the tiles are gone: hundreds of MiB after some reading.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn fix_large_allocations() {
    unsafe extern "C" {
        fn mallopt(param: i32, value: i32) -> i32;
    }
    const M_MMAP_THRESHOLD: i32 = -3;
    // Setting it also turns off glibc's dynamic adjustment.
    unsafe { mallopt(M_MMAP_THRESHOLD, 1 << 20) };
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn fix_large_allocations() {}

/// Whether there is a display server to open the window on: Wayland
/// (`WAYLAND_DISPLAY`), or X11 (`DISPLAY`) in a build with the `x11` feature,
/// as GPUI picks them.
fn display_check(wayland: bool, x11_display: bool, x11_built: bool) -> Result<(), &'static str> {
    match (wayland, x11_display, x11_built) {
        (true, _, _) | (false, true, true) => Ok(()),
        (false, true, false) => Err(
            "only an X11 display ($DISPLAY) is set, and this build has no X11 support: \
             run it under Wayland, or build it with `--features x11`",
        ),
        (false, false, _) => Err("no display: WAYLAND_DISPLAY (or DISPLAY) isn't set"),
    }
}

fn main() {
    fix_large_allocations();
    mail::attachments::clean_temp();
    let cli = Cli::parse();
    // GPUI quietly runs headless (no window at all) when the environment names
    // no display server this build can use: say so and stop instead.
    let env_set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if let Err(msg) = display_check(
        env_set("WAYLAND_DISPLAY"),
        env_set("DISPLAY"),
        cfg!(feature = "x11"),
    ) {
        eprintln!("bolide: {msg}");
        std::process::exit(1);
    }
    let mut cfg = load_config(cli.config.as_deref());
    mail::filters::set_active(cfg.part_filters.clone());

    let mode = cli
        .mode
        .unwrap_or(match cfg.body {
            BodyPref::Html => UserViewMode::Blitz,
            BodyPref::Text => UserViewMode::Textview,
        })
        .into();
    let allow_remote_images = cli.allow_remote_images || cfg.allow_remote_images;
    let initial_zoom = cli.zoom.or(cfg.zoom).unwrap_or(1.0);
    let initial_query = cli.query.unwrap_or_else(|| cfg.default_startup_query());

    // Optional single-message mode (`--sample` or `--file <path>`).
    let single_email = if cli.sample {
        Some(sample_email())
    } else if let Some(path) = &cli.file {
        match load_email(path) {
            Ok(email) => Some(email),
            Err(err) => {
                eprintln!("Error: {err:#}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };

    let window_title = match &single_email {
        Some(email) => format!("{APP_NAME} — {}", email.subject),
        None => format!("{APP_NAME} — {initial_query}"),
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);

            cx.on_action(|_: &keymap::Quit, cx| cx.quit());
            let key_errors = keymap::bind_keys_with_config(cx, &cfg);
            cfg.errors.extend(key_errors);
            cx.set_global(cfg);
            cx.bind_keys([
                KeyBinding::new("escape", BackToList, Some("MailViewer")),
                KeyBinding::new("q", BackToList, Some("MailViewer")),
            ]);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.0), px(860.0)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some(window_title.into()),
                    ..Default::default()
                }),
                app_id: Some(mail::paths::APP_DIR.to_string()),
                ..Default::default()
            };

            if let Some(email) = single_email {
                gpui_kit::open_window(options, cx, move |window, cx| {
                    apply_window_appearance_and_zoom(initial_zoom, window, cx);
                    cx.new(|cx| {
                        MailViewer::new(email, mode, allow_remote_images, false, window, cx)
                    })
                })
                .detach_and_log_err(cx);
            } else {
                // Only this window draws its own buttons. Unset, GPUI asks for
                // the system's title bar.
                let options = WindowOptions {
                    window_decorations: config::AppConfig::global(cx)
                        .client_decorations
                        .then_some(WindowDecorations::Client),
                    ..options
                };
                gpui_kit::open_window(options, cx, move |window, cx| {
                    apply_window_appearance_and_zoom(initial_zoom, window, cx);
                    cx.new(|cx| AppView::new(initial_query, mode, allow_remote_images, window, cx))
                })
                .detach_and_log_err(cx);
            }
        });
}

#[cfg(test)]
mod layers;

#[cfg(test)]
mod display_tests {
    use super::display_check;

    #[::core::prelude::v1::test]
    fn a_window_needs_a_display_the_build_can_use() {
        assert!(display_check(true, false, false).is_ok(), "Wayland");
        assert!(
            display_check(true, true, false).is_ok(),
            "Wayland wins over X11"
        );
        assert!(
            display_check(false, true, true).is_ok(),
            "X11 in an x11 build"
        );
        assert!(
            display_check(false, true, false)
                .unwrap_err()
                .contains("--features x11")
        );
        assert!(display_check(false, false, true).is_err(), "nothing set");
    }
}
