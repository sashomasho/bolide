//! Live reload of the config file when it changes on disk.

use crate::keymap;
use crate::{
    BackToList,
    config::{AppConfig, BodyPref, load_config},
    mail::filters,
    zoom::AppZoom,
};
use gpui_kit::{BorrowAppContext, Context, KeyBinding, Window, WindowDecorations};
use std::{path::Path, time::SystemTime};

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ConfigStamp {
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    ino: u64,
}

pub(super) fn config_file_stamp(path: &Path) -> Option<ConfigStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(ConfigStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
        #[cfg(unix)]
        ino: std::os::unix::fs::MetadataExt::ino(&meta),
    })
}

impl AppView {
    pub(super) fn check_config_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = AppConfig::global(cx).path.clone();
        let next_stamp = config_file_stamp(&path);
        if next_stamp == self.config_stamp {
            return;
        }
        self.config_stamp = next_stamp;
        self.reload_config_live(window, cx);
    }

    /// Hot-reload `config.toml` from disk and apply every section live:
    /// display theme/font/zoom/html-zoom/row styling, tag colors & icons,
    /// saved searches, attachment/database settings, and `[keys.*]` bindings.
    fn reload_config_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let old_decorations = AppConfig::global(cx).client_decorations;
        let (path, old_theme, old_font, old_zoom, old_html_zoom, old_keys, old_preview) = {
            let old = AppConfig::global(cx);
            (
                old.path.clone(),
                old.theme.clone(),
                old.font_family.clone(),
                old.zoom,
                old.html_zoom,
                old.keys.clone(),
                old.preview_pane,
            )
        };

        let mut reloaded = load_config(Some(&path));
        let keys_changed = reloaded.keys != old_keys;
        let appearance_changed =
            reloaded.theme != old_theme || reloaded.font_family != old_font || keys_changed;
        let font_changed = reloaded.font_family != old_font
            || reloaded.text_font_family != AppConfig::global(cx).text_font_family;
        let zoom_changed = reloaded.zoom != old_zoom;
        let html_zoom_changed = (reloaded.html_zoom - old_html_zoom).abs() > 0.001;
        let preview_changed = reloaded.preview_pane != old_preview;

        if reloaded.client_decorations != old_decorations {
            window.request_decorations(if reloaded.client_decorations {
                WindowDecorations::Client
            } else {
                WindowDecorations::Server
            });
        }

        self.default_use_textview = reloaded.body == BodyPref::Text;
        self.allow_remote_images = reloaded.allow_remote_images;
        filters::set_active(reloaded.part_filters.clone());

        if keys_changed {
            cx.clear_key_bindings();
            gpui_kit::init(cx);
            let key_errors = keymap::bind_keys_with_config(cx, &reloaded);
            reloaded.errors.extend(key_errors);
            cx.bind_keys([
                KeyBinding::new("escape", BackToList, Some("MailViewer")),
                KeyBinding::new("q", BackToList, Some("MailViewer")),
            ]);
        }

        let errors = reloaded.errors.clone();
        cx.set_global(reloaded);

        if appearance_changed || zoom_changed {
            let target_zoom = if zoom_changed {
                AppConfig::global(cx).zoom.unwrap_or(1.0)
            } else {
                AppZoom::factor(cx)
            };
            apply_window_appearance_and_zoom(target_zoom, window, cx);
        }

        self.sidebar.update(cx, |s, cx| s.reload_from_config(cx));
        self.notify_lists_and_compose(cx);
        for view in self.thread_views() {
            // Any of these changes the height of messages.
            if zoom_changed || html_zoom_changed || font_changed {
                view.update(cx, |t, cx| t.on_zoom_changed(cx));
            } else {
                view.update(cx, |_, cx| cx.notify());
            }
        }
        if preview_changed {
            self.refresh_previews(window, cx);
        }

        if !errors.is_empty() {
            for err in &errors {
                eprintln!("config warning: {err}");
            }
            let summary = if errors.len() == 1 {
                format!("Config warning: {}", errors[0])
            } else {
                format!("Config warning ({} issues): {}", errors.len(), errors[0])
            };
            self.show_toast(summary, true, cx);
        } else {
            self.show_toast("Reloaded config.toml".to_string(), false, cx);
        }
        cx.notify();
    }

    pub(super) fn reload_config_and_notify(&mut self, cx: &mut Context<Self>) {
        let path = AppConfig::global(cx).path.clone();
        self.config_stamp = config_file_stamp(&path);
        let reloaded = load_config(Some(&path));
        cx.set_global(reloaded);
        self.sidebar.update(cx, |s, cx| s.reload_from_config(cx));
        self.notify_lists_and_compose(cx);
        for view in self.thread_views() {
            view.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }
}
