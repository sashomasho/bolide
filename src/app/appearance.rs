//! Window appearance: theme, palette tweaks and UI font fixups.

use crate::{
    config::{self, AppConfig, ThemePref},
    themes,
    zoom::AppZoom,
};
use config_reload::config_file_stamp;
use gpui_kit::{
    App, Context, Font, FontWeight, Hsla, TextSystem, Window,
    component::{ActiveTheme, Theme, ThemeMode},
    rgba,
};

use super::*;

/// Apply theme mode (`[display] theme`), optional UI font override (or static
/// bold-capable fallback), and initial zoom factor when opening a window.
///
/// Order matters: `Theme::change` reloads theme defaults (including resetting
/// `font_family` and `font_size`), so font selection and zoom are applied after it.
pub fn apply_window_appearance_and_zoom(initial_zoom: f32, window: &mut Window, cx: &mut App) {
    let theme_pref = AppConfig::global(cx).theme.clone();
    let mode = match theme_pref {
        ThemePref::Auto => ThemeMode::from(window.appearance()),
        ThemePref::Light => ThemeMode::Light,
        ThemePref::Dark => ThemeMode::Dark,
        ThemePref::Named(ref p) if p.dark => ThemeMode::Dark,
        ThemePref::Named(_) => ThemeMode::Light,
    };
    Theme::change(mode, Some(window), cx);
    if let ThemePref::Named(palette) = theme_pref {
        Theme::update(cx, |theme| themes::apply(theme, &palette));
    } else if mode.is_dark() {
        Theme::update(cx, apply_soft_dark_palette);
    }

    let configured_font = AppConfig::global(cx).font_family.clone();
    if let Some(family) = configured_font {
        Theme::update(cx, |theme| {
            theme.font_family = family.into();
        });
    } else {
        ensure_ui_font_supports_bold(cx);
    }

    AppZoom::apply_initial(initial_zoom, window, cx);
}

/// Soften `gpui-component`'s default dark theme (which uses near-black `#09090b`
/// backgrounds and near-white `#fafafa` text/primary buttons) into a calmer,
/// lower-contrast charcoal slate palette for comfortable long reading sessions.
fn apply_soft_dark_palette(theme: &mut Theme) {
    let hex = |rgb: u32| -> Hsla { rgba((rgb << 8) | 0xff).into() };
    let c = &mut theme.colors;

    // Surfaces (neutral charcoal greys, no pure black, no blue tint)
    c.background = hex(0x202020);
    c.list = hex(0x202020);
    c.list_even = hex(0x242424);
    c.list_head = hex(0x262626);
    c.list_hover = hex(0x2d2d2d);
    c.list_active = hex(0x3d3f44);
    c.list_active_border = hex(0xa9adb3);
    c.secondary = hex(0x282828);
    c.secondary_hover = hex(0x313131);
    c.secondary_active = hex(0x252525);
    c.muted = hex(0x2f2f2f);
    c.accent = hex(0x323232);
    c.popover = hex(0x282828);
    c.sidebar = hex(0x1d1d1d);
    c.sidebar_accent = hex(0x2d2d2d);

    // Borders & inputs
    c.border = hex(0x363636);
    c.input = hex(0x3c3c3c);
    c.ring = hex(0xa9adb3);

    // Text (soft off-white & mid grey, no harsh pure white)
    c.foreground = hex(0xd4d4d4);
    c.secondary_foreground = hex(0xcbcbcb);
    c.accent_foreground = hex(0xd4d4d4);
    c.popover_foreground = hex(0xd4d4d4);
    c.sidebar_foreground = hex(0xcbcbcb);
    c.sidebar_accent_foreground = hex(0xd4d4d4);
    c.muted_foreground = hex(0x939393);
    c.caret = hex(0xd4d4d4);

    // Buttons & primary accent (quiet grey; links keep the only blue)
    c.primary = hex(0x5a5d63);
    c.primary_hover = hex(0x66696f);
    c.primary_active = hex(0x4e5156);
    c.primary_foreground = hex(0xf0f0f0);
    c.button = hex(0x2e2e2e);
    c.button_hover = hex(0x383838);
    c.button_active = hex(0x282828);
    c.button_foreground = hex(0xd4d4d4);
    c.button_primary = hex(0x5a5d63);
    c.button_primary_hover = hex(0x66696f);
    c.button_primary_active = hex(0x4e5156);
    c.button_primary_foreground = hex(0xf0f0f0);
    c.button_secondary = hex(0x2e2e2e);
    c.button_secondary_hover = hex(0x383838);
    c.button_secondary_active = hex(0x282828);
    c.button_secondary_foreground = hex(0xd4d4d4);

    // Links, selection & scrollbars
    c.link = hex(0x7aa2e8);
    c.link_hover = hex(0x93b6f0);
    c.link_active = hex(0x648fd9);
    c.selection = rgba(0x8a8d9455).into();
    c.scrollbar_thumb = hex(0x454545);
    c.scrollbar_thumb_hover = hex(0x5d5d5d);
}

/// Work around a `gpui-pre-wgpu` / `CosmicTextSystem` limitation on Linux where
/// variable-weight single-file fonts (such as NixOS's `NotoSans.ttf`) resolve
/// `FontWeight::NORMAL` and `FontWeight::BOLD` to the exact same `FontId`,
/// rendering every weight as Regular 400. When that happens, switch the theme's
/// UI font to the first installed static sans-serif family with distinct normal
/// and bold faces.
fn ensure_ui_font_supports_bold(cx: &mut App) {
    let has_distinct_bold = |ts: &TextSystem, family: &str| -> bool {
        let normal = ts.resolve_font(&Font {
            family: family.to_string().into(),
            weight: FontWeight::NORMAL,
            ..Default::default()
        });
        let bold = ts.resolve_font(&Font {
            family: family.to_string().into(),
            weight: FontWeight::BOLD,
            ..Default::default()
        });
        normal != bold
    };

    let current = cx.theme().font_family.clone();
    if has_distinct_bold(cx.text_system(), current.as_ref()) {
        return;
    }

    let installed: std::collections::HashSet<String> =
        cx.text_system().all_font_names().into_iter().collect();
    const CANDIDATES: &[&str] = &[
        "DejaVu Sans",
        "Liberation Sans",
        "Inter",
        "Ubuntu",
        "Cantarell",
        "Roboto",
        "FreeSans",
    ];
    for candidate in CANDIDATES {
        if installed.contains(*candidate) && has_distinct_bold(cx.text_system(), candidate) {
            Theme::update(cx, |theme| {
                theme.font_family = (*candidate).into();
            });
            return;
        }
    }
}

impl AppView {
    /// Switch to the theme `name` (from the status bar's theme menu) and save it.
    pub(super) fn set_theme(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pref) = ThemePref::from_name(name, &AppConfig::global(cx).user_themes) else {
            return;
        };
        if AppConfig::global(cx).theme != pref {
            cx.global_mut::<AppConfig>().theme = pref.clone();
            apply_window_appearance_and_zoom(AppZoom::factor(cx), window, cx);
            self.sidebar.update(cx, |_, cx| cx.notify());
            self.notify_lists_and_compose(cx);
            for view in self.thread_views() {
                view.update(cx, |_, cx| cx.notify());
            }
        }
        let path = AppConfig::global(cx).path.clone();
        if let Err(err) = config::set_display_str_on_disk(&path, "theme", pref.name()) {
            self.show_toast(format!("Could not save theme: {err:#}"), true, cx);
        } else {
            self.config_stamp = config_file_stamp(&path);
        }
        cx.notify();
    }
}
