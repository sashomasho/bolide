//! Named colour schemes for `[display] theme`, besides "light", "dark" and
//! "auto": a few semantic colours per scheme (from its published palette),
//! spread over the UI kit's theme colours by `apply`.

use gpui_kit::Hsla;
use gpui_kit::component::Theme;
use std::borrow::Cow;

mod builtin;
mod menu;
mod user;
pub use builtin::PALETTES;
pub use menu::status_button;
pub use user::parse_user_themes;

/// A scheme's colours, as `0xRRGGBB`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub name: Cow<'static, str>,
    pub dark: bool,
    pub bg: u32,
    pub fg: u32,
    pub muted: u32,
    pub border: u32,
    /// Selected rows.
    pub sel_bg: u32,
    /// Selection bar, primary buttons, focus rings.
    pub accent: u32,
    /// Text on `accent`.
    pub on_accent: u32,
    /// Sidebar, status bar and other strips.
    pub bar_bg: u32,
    /// Menus, popups, tooltips.
    pub overlay_bg: u32,
    pub overlay_border: u32,
    pub link: u32,
    pub red: u32,
    pub orange: u32,
    pub green: u32,
    pub cyan: u32,
}

const ALIASES: &[(&str, &str)] = &[
    ("tokyonight", "tokyonight-night"),
    ("catppuccin", "catppuccin-mocha"),
    ("catppuccin-frappé", "catppuccin-frappe"),
];

/// The scheme called `name` (or one of its short names).
pub fn find(name: &str) -> Option<&'static Palette> {
    let name = ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .map_or(name, |(_, full)| full);
    PALETTES.iter().find(|p| p.name == name)
}

/// Every scheme name, for messages and docs.
pub fn names() -> Vec<&'static str> {
    PALETTES.iter().map(|p| p.name.as_ref()).collect()
}

/// `pct`% of `a` over `b`, like CSS `color-mix(in srgb, a pct%, b)`.
pub const fn mix(a: u32, pct: u32, b: u32) -> u32 {
    const fn ch(a: u32, pct: u32, b: u32, shift: u32) -> u32 {
        let x = (a >> shift) & 0xff;
        let y = (b >> shift) & 0xff;
        ((x * pct + y * (100 - pct) + 50) / 100) << shift
    }
    ch(a, pct, b, 16) | ch(a, pct, b, 8) | ch(a, pct, b, 0)
}

fn hsla(rgb: u32) -> Hsla {
    gpui_kit::rgb(rgb).into()
}

fn hsla_alpha(rgb: u32, alpha: u8) -> Hsla {
    gpui_kit::rgba((rgb << 8) | alpha as u32).into()
}

/// Spread `p` over the theme's colours. Call after `Theme::change` to the
/// palette's mode, which resets the rest.
pub fn apply(theme: &mut Theme, p: &Palette) {
    // Shades of the text over the background: hover, raised, pressed.
    let over = |pct| hsla(mix(p.fg, pct, p.bg));
    let c = &mut theme.colors;

    c.background = hsla(p.bg);
    c.foreground = hsla(p.fg);
    c.muted_foreground = hsla(p.muted);
    c.caret = hsla(p.fg);
    c.border = hsla(p.border);
    c.input = hsla(p.overlay_border);
    c.ring = hsla(p.accent);
    c.selection = hsla_alpha(p.accent, 0x55);
    c.overlay = hsla_alpha(0x000000, if p.dark { 0x80 } else { 0x55 });
    c.window_border = hsla(p.border);

    c.list = hsla(p.bg);
    c.list_even = over(2);
    c.list_head = hsla(p.bar_bg);
    c.list_hover = over(8);
    c.list_active = hsla(p.sel_bg);
    c.list_active_border = hsla(p.accent);
    c.table = c.list;
    c.table_even = c.list_even;
    c.table_head = c.list_head;
    c.table_hover = c.list_hover;
    c.table_active = c.list_active;
    c.table_active_border = c.list_active_border;

    c.secondary = over(5);
    c.secondary_hover = over(9);
    c.secondary_active = over(3);
    c.secondary_foreground = hsla(p.fg);
    c.muted = over(10);
    c.accent = over(12);
    c.accent_foreground = hsla(p.fg);
    c.popover = hsla(p.overlay_bg);
    c.popover_foreground = hsla(p.fg);

    c.sidebar = hsla(p.bar_bg);
    c.sidebar_foreground = hsla(p.fg);
    c.sidebar_accent = hsla(mix(p.fg, 8, p.bar_bg));
    c.sidebar_accent_foreground = hsla(p.fg);
    c.sidebar_border = hsla(p.border);
    c.sidebar_primary = hsla(p.accent);
    c.sidebar_primary_foreground = hsla(p.on_accent);
    c.title_bar = hsla(p.bar_bg);
    c.title_bar_border = hsla(p.border);
    c.status_bar = hsla(p.bar_bg);
    c.status_bar_border = hsla(p.border);
    c.tab_bar = hsla(p.bar_bg);
    c.tab = hsla(p.bar_bg);
    c.tab_active = hsla(p.bg);
    c.tab_foreground = hsla(p.muted);
    c.tab_active_foreground = hsla(p.fg);

    c.primary = hsla(p.accent);
    c.primary_hover = hsla(mix(p.fg, 15, p.accent));
    c.primary_active = hsla(mix(p.bg, 15, p.accent));
    c.primary_foreground = hsla(p.on_accent);
    c.button = over(7);
    c.button_hover = over(11);
    c.button_active = over(4);
    c.button_foreground = hsla(p.fg);
    c.button_secondary = c.button;
    c.button_secondary_hover = c.button_hover;
    c.button_secondary_active = c.button_active;
    c.button_secondary_foreground = hsla(p.fg);
    c.button_primary = c.primary;
    c.button_primary_hover = c.primary_hover;
    c.button_primary_active = c.primary_active;
    c.button_primary_foreground = c.primary_foreground;

    c.link = hsla(p.link);
    c.link_hover = hsla(mix(p.fg, 25, p.link));
    c.link_active = hsla(mix(p.bg, 20, p.link));
    c.scrollbar_thumb = over(22);
    c.scrollbar_thumb_hover = over(35);

    // Status colours, with the text on them.
    let on = if p.dark { p.bg } else { 0xffffff };
    for (base, hover, active, fg, color) in [
        (
            &mut c.danger,
            &mut c.danger_hover,
            &mut c.danger_active,
            &mut c.danger_foreground,
            p.red,
        ),
        (
            &mut c.warning,
            &mut c.warning_hover,
            &mut c.warning_active,
            &mut c.warning_foreground,
            p.orange,
        ),
        (
            &mut c.success,
            &mut c.success_hover,
            &mut c.success_active,
            &mut c.success_foreground,
            p.green,
        ),
        (
            &mut c.info,
            &mut c.info_hover,
            &mut c.info_active,
            &mut c.info_foreground,
            p.cyan,
        ),
    ] {
        *base = hsla(color);
        *hover = hsla(mix(p.fg, 15, color));
        *active = hsla(mix(p.bg, 15, color));
        *fg = hsla(on);
    }
    c.red = hsla(p.red);
    c.green = hsla(p.green);
    c.cyan = hsla(p.cyan);
    c.blue = hsla(p.accent);
}

/// Whether text on `rgb` reads better dark (a light background).
pub(crate) fn is_light(rgb: u32) -> bool {
    let ch = |shift: u32| ((rgb >> shift) & 0xff) as f32;
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0) > 140.0
}

/// Text on `color`: near-black (a shade of `bg`) on a light colour, else white.
pub(crate) fn on_color(color: u32, bg: u32) -> u32 {
    if is_light(color) {
        mix(0x000000, 70, bg)
    } else {
        0xffffff
    }
}

#[cfg(test)]
mod tests;
