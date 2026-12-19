//! Named colour schemes for `[display] theme`, besides "light", "dark" and
//! "auto": a few semantic colours per scheme (from its published palette),
//! spread over the UI kit's theme colours by `apply`.

use gpui_kit::component::Theme;
use gpui_kit::{Hsla, Rgba};

/// A scheme's colours, as `0xRRGGBB`.
#[derive(Debug, PartialEq, Eq)]
pub struct Palette {
    pub name: &'static str,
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

/// The schemes, then short names for some.
pub const PALETTES: &[Palette] = &[
    tokyonight("tokyonight-night", true, &NIGHT),
    tokyonight("tokyonight-storm", true, &STORM),
    tokyonight("tokyonight-day", false, &DAY),
    catppuccin("catppuccin-mocha", true, &MOCHA),
    catppuccin("catppuccin-macchiato", true, &MACCHIATO),
    catppuccin("catppuccin-frappe", true, &FRAPPE),
    catppuccin("catppuccin-latte", false, &LATTE),
];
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
    PALETTES.iter().map(|p| p.name).collect()
}

/// Catppuccin (https://catppuccin.com/palette), from its named colours.
struct Catppuccin {
    base: u32,
    mantle: u32,
    crust: u32,
    surface0: u32,
    surface1: u32,
    surface2: u32,
    overlay2: u32,
    text: u32,
    blue: u32,
    /// The accent Catppuccin's own app ports use by default.
    mauve: u32,
    sapphire: u32,
    peach: u32,
    red: u32,
    green: u32,
}

const fn catppuccin(name: &'static str, dark: bool, c: &Catppuccin) -> Palette {
    Palette {
        name,
        dark,
        bg: c.base,
        fg: c.text,
        muted: c.overlay2,
        border: if dark { c.surface0 } else { c.crust },
        sel_bg: mix(c.mauve, if dark { 20 } else { 16 }, c.base),
        accent: c.mauve,
        on_accent: if dark { c.crust } else { 0xffffff },
        bar_bg: c.mantle,
        overlay_bg: if dark { c.surface0 } else { c.base },
        overlay_border: if dark { c.surface2 } else { c.surface1 },
        link: c.blue,
        red: c.red,
        orange: c.peach,
        green: c.green,
        cyan: c.sapphire,
    }
}

const MOCHA: Catppuccin = Catppuccin {
    base: 0x1e1e2e, mantle: 0x181825, crust: 0x11111b, surface0: 0x313244, surface1: 0x45475a,
    surface2: 0x585b70, overlay2: 0x9399b2, text: 0xcdd6f4,
    blue: 0x89b4fa, mauve: 0xcba6f7, sapphire: 0x74c7ec, peach: 0xfab387, red: 0xf38ba8, green: 0xa6e3a1,
};
const MACCHIATO: Catppuccin = Catppuccin {
    base: 0x24273a, mantle: 0x1e2030, crust: 0x181926, surface0: 0x363a4f, surface1: 0x494d64,
    surface2: 0x5b6078, overlay2: 0x939ab7, text: 0xcad3f5,
    blue: 0x8aadf4, mauve: 0xc6a0f6, sapphire: 0x7dc4e4, peach: 0xf5a97f, red: 0xed8796, green: 0xa6da95,
};
const FRAPPE: Catppuccin = Catppuccin {
    base: 0x303446, mantle: 0x292c3c, crust: 0x232634, surface0: 0x414559, surface1: 0x51576d,
    surface2: 0x626880, overlay2: 0x949cbb, text: 0xc6d0f5,
    blue: 0x8caaee, mauve: 0xca9ee6, sapphire: 0x85c1dc, peach: 0xef9f76, red: 0xe78284, green: 0xa6d189,
};
const LATTE: Catppuccin = Catppuccin {
    base: 0xeff1f5, mantle: 0xe6e9ef, crust: 0xdce0e8, surface0: 0xccd0da, surface1: 0xbcc0cc,
    surface2: 0xacb0be, overlay2: 0x7c7f93, text: 0x4c4f69,
    blue: 0x1e66f5, mauve: 0x8839ef, sapphire: 0x209fb5, peach: 0xfe640b, red: 0xd20f39, green: 0x40a02b,
};

/// Tokyo Night (folke/tokyonight.nvim), from its named colours.
struct TokyoNight {
    bg: u32,
    bg_dark: u32,
    border: u32,
    visual: u32,
    popup: u32,
    popup_border: u32,
    fg: u32,
    dark5: u32,
    blue: u32,
    cyan: u32,
    orange: u32,
    red: u32,
    green: u32,
}

const fn tokyonight(name: &'static str, dark: bool, c: &TokyoNight) -> Palette {
    Palette {
        name,
        dark,
        bg: c.bg,
        fg: c.fg,
        muted: c.dark5,
        border: c.border,
        sel_bg: c.visual,
        accent: c.blue,
        on_accent: if dark { c.bg_dark } else { 0xffffff },
        bar_bg: c.bg_dark,
        overlay_bg: c.popup,
        overlay_border: c.popup_border,
        link: c.blue,
        red: c.red,
        orange: c.orange,
        green: c.green,
        cyan: c.cyan,
    }
}

const NIGHT: TokyoNight = TokyoNight {
    bg: 0x1a1b26, bg_dark: 0x16161e, border: 0x292e42, visual: 0x283457,
    popup: 0x24283b, popup_border: 0x3b4261, fg: 0xc0caf5, dark5: 0x737aa2,
    blue: 0x7aa2f7, cyan: 0x7dcfff, orange: 0xff9e64, red: 0xf7768e, green: 0x9ece6a,
};
const STORM: TokyoNight = TokyoNight {
    bg: 0x24283b, bg_dark: 0x1f2335, border: 0x2f344d, visual: 0x2e3c64,
    popup: 0x2f3549, popup_border: 0x414868, ..NIGHT
};
const DAY: TokyoNight = TokyoNight {
    bg: 0xe1e2e7, bg_dark: 0xd0d5e3, border: 0xc4c8da, visual: 0xb7c1e3,
    popup: 0xeceef3, popup_border: 0xa8aecb, fg: 0x3760bf, dark5: 0x68709a,
    blue: 0x2e7de9, cyan: 0x007197, orange: 0xb15c00, red: 0xf52a65, green: 0x587539,
};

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
    Rgba::from(gpui_kit::rgb(rgb)).into()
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
        (&mut c.danger, &mut c.danger_hover, &mut c.danger_active, &mut c.danger_foreground, p.red),
        (&mut c.warning, &mut c.warning_hover, &mut c.warning_active, &mut c.warning_foreground, p.orange),
        (&mut c.success, &mut c.success_hover, &mut c.success_active, &mut c.success_foreground, p.green),
        (&mut c.info, &mut c.info_hover, &mut c.info_active, &mut c.info_foreground, p.cyan),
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

/// How a theme is listed in the status bar's menu: "Catppuccin Mocha".
pub fn label(name: &str) -> String {
    // The scheme's own name for its main variant.
    let name = name.strip_suffix("-night").unwrap_or(name);
    name.split('-')
        .map(|word| match word {
            "tokyonight" => "Tokyo Night".to_string(),
            "frappe" => "Frappé".to_string(),
            w => {
                let mut c = w.chars();
                c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The status bar's theme menu: the system's light or dark, light, dark, then
/// the schemes, with a check by the one in use. Choosing one switches to it
/// and saves it (`SetTheme`).
pub fn menu(position: gpui_kit::Point<gpui_kit::Pixels>, cx: &gpui_kit::App) -> crate::menu::MenuRequest {
    use crate::menu::{MenuItem, MenuRun};
    let current = crate::config::AppConfig::global(cx).theme.name();
    let item = |name: &'static str, label: String| MenuItem::Item {
        icon: if name == current { "check" } else { "" },
        label,
        shortcut: None,
        enabled: true,
        run: MenuRun::new(move |window, cx| {
            window.dispatch_action(Box::new(crate::keymap::SetTheme { name: name.to_string() }), cx);
        }),
    };
    let mut items = vec![
        item("auto", "System (light or dark)".to_string()),
        item("light", "Light".to_string()),
        item("dark", "Dark".to_string()),
        MenuItem::Separator,
    ];
    items.extend(PALETTES.iter().map(|p| item(p.name, label(p.name))));
    crate::menu::MenuRequest {
        position,
        header: Some("Theme".to_string()),
        items,
    }
}

/// The status bar's theme button, which opens `menu` through `open`.
pub fn status_button(
    id: &'static str,
    open: impl Fn(crate::menu::MenuRequest, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    cx: &gpui_kit::App,
) -> impl gpui_kit::IntoElement {
    use gpui_kit::component::{ActiveTheme, tooltip::Tooltip};
    use gpui_kit::*;
    let theme = cx.theme();
    let (muted, fg, hover_bg) = (theme.muted_foreground, theme.foreground, theme.muted);
    div()
        .id(id)
        .flex()
        .items_center()
        .px_1()
        .rounded_sm()
        .text_color(muted)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(fg))
        .tooltip(|window, cx| Tooltip::new("Theme").build(window, cx))
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            cx.stop_propagation();
            let req = menu(event.position, cx);
            open(req, window, cx);
        })
        .child(crate::icons::lucide_icon("palette").size_3p5())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn menu_labels_read_as_names() {
        assert_eq!(label("catppuccin-mocha"), "Catppuccin Mocha");
        assert_eq!(label("catppuccin-frappe"), "Catppuccin Frappé");
        assert_eq!(label("tokyonight-storm"), "Tokyo Night Storm");
        assert_eq!(label("tokyonight-night"), "Tokyo Night");
    }

    #[::core::prelude::v1::test]
    fn mixes_like_css_color_mix() {
        assert_eq!(mix(0xffffff, 100, 0x000000), 0xffffff);
        assert_eq!(mix(0xffffff, 0, 0x000000), 0x000000);
        assert_eq!(mix(0xff0000, 50, 0x0000ff), 0x800080);
        assert_eq!(mix(0x89b4fa, 20, 0x1e1e2e), 0x333c57);
    }

    #[::core::prelude::v1::test]
    fn schemes_are_found_by_name_or_short_name() {
        assert_eq!(find("catppuccin-latte").map(|p| p.dark), Some(false));
        assert_eq!(find("tokyonight").map(|p| p.name), Some("tokyonight-night"));
        assert_eq!(find("catppuccin-frappé").map(|p| p.name), Some("catppuccin-frappe"));
        assert!(find("solarized").is_none());
        // Storm only changes the surfaces.
        let storm = find("tokyonight-storm").unwrap();
        assert_eq!((storm.bg, storm.accent), (0x24283b, 0x7aa2f7));
        // Catppuccin's accent is mauve, as in its own ports; links stay blue.
        let mocha = find("catppuccin").unwrap();
        assert_eq!((mocha.accent, mocha.link), (0xcba6f7, 0x89b4fa));
    }
}
