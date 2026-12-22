//! Named colour schemes for `[display] theme`, besides "light", "dark" and
//! "auto": a few semantic colours per scheme (from its published palette),
//! spread over the UI kit's theme colours by `apply`.

use gpui_kit::Hsla;
use gpui_kit::component::Theme;
use std::borrow::Cow;
use std::sync::Arc;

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

/// The schemes, then short names for some.
pub static PALETTES: &[Palette] = &[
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
    PALETTES.iter().map(|p| p.name.as_ref()).collect()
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
        name: Cow::Borrowed(name),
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
    base: 0x1e1e2e,
    mantle: 0x181825,
    crust: 0x11111b,
    surface0: 0x313244,
    surface1: 0x45475a,
    surface2: 0x585b70,
    overlay2: 0x9399b2,
    text: 0xcdd6f4,
    blue: 0x89b4fa,
    mauve: 0xcba6f7,
    sapphire: 0x74c7ec,
    peach: 0xfab387,
    red: 0xf38ba8,
    green: 0xa6e3a1,
};
const MACCHIATO: Catppuccin = Catppuccin {
    base: 0x24273a,
    mantle: 0x1e2030,
    crust: 0x181926,
    surface0: 0x363a4f,
    surface1: 0x494d64,
    surface2: 0x5b6078,
    overlay2: 0x939ab7,
    text: 0xcad3f5,
    blue: 0x8aadf4,
    mauve: 0xc6a0f6,
    sapphire: 0x7dc4e4,
    peach: 0xf5a97f,
    red: 0xed8796,
    green: 0xa6da95,
};
const FRAPPE: Catppuccin = Catppuccin {
    base: 0x303446,
    mantle: 0x292c3c,
    crust: 0x232634,
    surface0: 0x414559,
    surface1: 0x51576d,
    surface2: 0x626880,
    overlay2: 0x949cbb,
    text: 0xc6d0f5,
    blue: 0x8caaee,
    mauve: 0xca9ee6,
    sapphire: 0x85c1dc,
    peach: 0xef9f76,
    red: 0xe78284,
    green: 0xa6d189,
};
const LATTE: Catppuccin = Catppuccin {
    base: 0xeff1f5,
    mantle: 0xe6e9ef,
    crust: 0xdce0e8,
    surface0: 0xccd0da,
    surface1: 0xbcc0cc,
    surface2: 0xacb0be,
    overlay2: 0x7c7f93,
    text: 0x4c4f69,
    blue: 0x1e66f5,
    mauve: 0x8839ef,
    sapphire: 0x209fb5,
    peach: 0xfe640b,
    red: 0xd20f39,
    green: 0x40a02b,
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
        name: Cow::Borrowed(name),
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
    bg: 0x1a1b26,
    bg_dark: 0x16161e,
    border: 0x292e42,
    visual: 0x283457,
    popup: 0x24283b,
    popup_border: 0x3b4261,
    fg: 0xc0caf5,
    dark5: 0x737aa2,
    blue: 0x7aa2f7,
    cyan: 0x7dcfff,
    orange: 0xff9e64,
    red: 0xf7768e,
    green: 0x9ece6a,
};
const STORM: TokyoNight = TokyoNight {
    bg: 0x24283b,
    bg_dark: 0x1f2335,
    border: 0x2f344d,
    visual: 0x2e3c64,
    popup: 0x2f3549,
    popup_border: 0x414868,
    ..NIGHT
};
const DAY: TokyoNight = TokyoNight {
    bg: 0xe1e2e7,
    bg_dark: 0xd0d5e3,
    border: 0xc4c8da,
    visual: 0xb7c1e3,
    popup: 0xeceef3,
    popup_border: 0xa8aecb,
    fg: 0x3760bf,
    dark5: 0x68709a,
    blue: 0x2e7de9,
    cyan: 0x007197,
    orange: 0xb15c00,
    red: 0xf52a65,
    green: 0x587539,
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

/// The colours a `[themes.<name>]` table may set. `bg`, `fg` and `accent`
/// are needed (or a base); the others are derived when left out.
const USER_KEYS: &[&str] = &[
    "bg",
    "fg",
    "accent",
    "muted",
    "border",
    "selection",
    "on-accent",
    "bar-bg",
    "overlay-bg",
    "overlay-border",
    "link",
    "red",
    "orange",
    "green",
    "cyan",
];

/// Whether text on `rgb` reads better dark (a light background).
pub(crate) fn is_light(rgb: u32) -> bool {
    let ch = |shift: u32| ((rgb >> shift) & 0xff) as f32;
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0) > 140.0
}

/// The user's own themes (`[themes.<name>]`), in name order. A theme starts
/// from a base, a built-in theme (`base`) or a base16 scheme (`base16`, a
/// scheme file, relative to `dir`, and / or `base00` … `base0F` keys), or
/// sets `bg`, `fg` and `accent` itself; it may set any colour of `USER_KEYS`,
/// as `"#rrggbb"` or, with a base16 scheme, a slot (`"base0E"`). A colour it
/// leaves out comes from the base while the colours it is made of are the
/// base's, else is mixed from bg, fg and accent like the built-in themes'
/// shades. Problems go to `errors`.
pub fn parse_user_themes(
    val: &toml::Value,
    dir: &std::path::Path,
    errors: &mut Vec<String>,
) -> Vec<Arc<Palette>> {
    let Some(table) = val.as_table() else {
        errors.push("`[themes]` must hold tables like `[themes.my-theme]`".to_string());
        return Vec::new();
    };
    let mut out: Vec<Arc<Palette>> = Vec::new();
    for (raw_name, v) in table {
        let name = raw_name.trim().to_lowercase();
        let at = format!("`[themes.{raw_name}]`");
        if matches!(name.as_str(), "auto" | "light" | "dark") || find(&name).is_some() {
            errors.push(format!(
                "{at}: \"{name}\" is a built-in theme; pick another name"
            ));
            continue;
        }
        if name.is_empty() || out.iter().any(|p| p.name == name) {
            errors.push(format!("{at}: needs a name of its own"));
            continue;
        }
        let Some(t) = v.as_table() else {
            errors.push(format!("{at} must be a table of colours"));
            continue;
        };
        if let Some(p) = parse_user_theme(name, &at, t, dir, errors) {
            out.push(Arc::new(p));
        }
    }
    out
}

/// The base16 scheme a theme table gives, from its `base16` file and its
/// `base00` … `base0F` keys (which win): all 16 slots, and whether the file
/// says it is dark. `None` without either; `Err` (reported) when it can't be
/// read or misses slots.
fn base16_scheme(
    at: &str,
    t: &toml::map::Map<String, toml::Value>,
    dir: &std::path::Path,
    errors: &mut Vec<String>,
) -> Result<Option<([u32; 16], Option<bool>)>, ()> {
    let mut scheme = crate::base16::SchemeFile::default();
    let mut any = false;
    if let Some(v) = t.get("base16") {
        any = true;
        let Some(raw) = v.as_str() else {
            errors.push(format!("{at} base16 must be the path of a scheme file"));
            return Err(());
        };
        let path = crate::config::expand_tilde_path(raw.trim());
        let path = if path.is_relative() {
            dir.join(path)
        } else {
            path
        };
        let read = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|src| crate::base16::parse_scheme(&src));
        match read {
            Ok(file) => scheme = file,
            Err(e) => {
                errors.push(format!("{at} base16 \"{}\": {e}", path.display()));
                return Err(());
            }
        }
    }
    for (key, v) in t {
        let Some(ix) = crate::base16::slot(key) else {
            continue;
        };
        any = true;
        match v.as_str().and_then(crate::config::parse_hex_rgb) {
            Some(rgb) => scheme.slots[ix] = Some(rgb),
            None => {
                errors.push(format!("{at} {key} must be a colour like \"#1e1e2e\""));
                return Err(());
            }
        }
    }
    if !any {
        return Ok(None);
    }
    let missing: Vec<String> = (0..16)
        .filter(|&i| scheme.slots[i].is_none())
        .map(|i| format!("base0{i:X}"))
        .collect();
    if !missing.is_empty() {
        errors.push(format!("{at} base16 scheme misses {}", missing.join(", ")));
        return Err(());
    }
    Ok(Some((scheme.slots.map(|s| s.unwrap_or(0)), scheme.dark)))
}

fn parse_user_theme(
    name: String,
    at: &str,
    t: &toml::map::Map<String, toml::Value>,
    dir: &std::path::Path,
    errors: &mut Vec<String>,
) -> Option<Palette> {
    let scheme = base16_scheme(at, t, dir, errors).ok()?;
    let base: Option<Palette> = match (t.get("base"), &scheme) {
        (Some(_), Some(_)) => {
            errors.push(format!(
                "{at}: base and a base16 scheme don't go together; pick one"
            ));
            return None;
        }
        (Some(v), None) => match v.as_str().and_then(find) {
            Some(p) => Some(p.clone()),
            None => {
                errors.push(format!("{at} base must be one of: {}", names().join(", ")));
                return None;
            }
        },
        (None, Some((slots, dark))) => Some(crate::base16::palette(name.clone(), slots, *dark)),
        (None, None) => None,
    };
    let slots = scheme.as_ref().map(|(slots, _)| slots);
    let mut set = std::collections::HashMap::new();
    let mut dark = None;
    for (key, v) in t {
        match key.as_str() {
            "base" | "base16" => {}
            k if crate::base16::slot(k).is_some() => {}
            "dark" => match v.as_bool() {
                Some(b) => dark = Some(b),
                None => errors.push(format!("{at} dark must be true or false")),
            },
            k if USER_KEYS.contains(&k) => {
                let raw = v.as_str().unwrap_or("");
                let rgb = crate::config::parse_hex_rgb(raw)
                    .or_else(|| Some(slots?[crate::base16::slot(raw)?]));
                match rgb {
                    Some(rgb) => {
                        set.insert(k, rgb);
                    }
                    None if slots.is_some() => errors.push(format!(
                        "{at} {k} must be a colour like \"#1e1e2e\" or a slot like \"base0E\" (derived instead)"
                    )),
                    None => errors.push(format!(
                        "{at} {k} must be a colour like \"#1e1e2e\" (derived instead)"
                    )),
                }
            }
            k => errors.push(format!("{at}: unknown key `{k}`")),
        }
    }
    let base = base.as_ref();
    let pick = |key: &str, from_base: Option<u32>| set.get(key).copied().or(from_base);
    let (Some(bg), Some(fg), Some(accent)) = (
        pick("bg", base.map(|b| b.bg)),
        pick("fg", base.map(|b| b.fg)),
        pick("accent", base.map(|b| b.accent)),
    ) else {
        errors.push(format!(
            "{at} needs bg, fg and accent (or a base theme or base16 scheme)"
        ));
        return None;
    };
    let dark = dark.unwrap_or_else(|| {
        base.map_or(!is_light(bg), |b| {
            if set.contains_key("bg") {
                !is_light(bg)
            } else {
                b.dark
            }
        })
    });
    // A base's own shades fit only while the colours they are made of are
    // kept: surfaces from bg and fg, the selection and text on the accent
    // from bg and the accent. A base16 scheme's selection is a surface
    // (base02), not a shade of its accent.
    let surfaces = base.filter(|b| b.bg == bg && b.fg == fg);
    let accents = base.filter(|b| b.bg == bg && b.accent == accent);
    let selection = if scheme.is_some() { surfaces } else { accents };
    let color = |key: &str, kept: Option<&Palette>, of_base: fn(&Palette) -> u32, derived: u32| {
        set.get(key)
            .copied()
            .or(kept.map(of_base))
            .unwrap_or(derived)
    };
    // Status colours don't depend on bg, fg or accent: a base's are kept.
    let status = |key: &str, of_base: fn(&Palette) -> u32, light: u32, dark_c: u32| {
        set.get(key)
            .copied()
            .or(base.map(of_base))
            .unwrap_or(if dark { dark_c } else { light })
    };
    Some(Palette {
        name: Cow::Owned(name),
        dark,
        bg,
        fg,
        accent,
        muted: color("muted", surfaces, |b| b.muted, mix(fg, 55, bg)),
        border: color("border", surfaces, |b| b.border, mix(fg, 15, bg)),
        sel_bg: color(
            "selection",
            selection,
            |b| b.sel_bg,
            mix(accent, if dark { 20 } else { 16 }, bg),
        ),
        on_accent: color("on-accent", accents, |b| b.on_accent, on_color(accent, bg)),
        bar_bg: color(
            "bar-bg",
            surfaces,
            |b| b.bar_bg,
            mix(0x000000, if dark { 15 } else { 5 }, bg),
        ),
        overlay_bg: color(
            "overlay-bg",
            surfaces,
            |b| b.overlay_bg,
            if dark {
                mix(fg, 8, bg)
            } else {
                mix(0xffffff, 50, bg)
            },
        ),
        overlay_border: color(
            "overlay-border",
            surfaces,
            |b| b.overlay_border,
            mix(fg, 25, bg),
        ),
        // A base's link colour stays (Catppuccin's blue beside a mauve
        // accent); without a base, links take the accent.
        link: set
            .get("link")
            .copied()
            .or(base.map(|b| b.link))
            .unwrap_or(accent),
        red: status("red", |b| b.red, 0xd20f39, 0xf7768e),
        orange: status("orange", |b| b.orange, 0xb15c00, 0xff9e64),
        green: status("green", |b| b.green, 0x40a02b, 0x9ece6a),
        cyan: status("cyan", |b| b.cyan, 0x007197, 0x7dcfff),
    })
}

/// Text on `color`: near-black (a shade of `bg`) on a light colour, else white.
pub(crate) fn on_color(color: u32, bg: u32) -> u32 {
    if is_light(color) {
        mix(0x000000, 70, bg)
    } else {
        0xffffff
    }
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
                c.next()
                    .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The status bar's theme menu: the system's light or dark, light, dark, the
/// built-in schemes, then the user's own, with a check by the one in use. Choosing one switches to it
/// and saves it (`SetTheme`).
pub fn menu(
    position: gpui_kit::Point<gpui_kit::Pixels>,
    cx: &gpui_kit::App,
) -> crate::menu::MenuRequest {
    use crate::menu::{MenuItem, MenuRun};
    let cfg = crate::config::AppConfig::global(cx);
    let current = cfg.theme.name();
    let item = |name: &str, label: String| {
        let name = name.to_string();
        MenuItem::Item {
            icon: if name == current { "check" } else { "" },
            label,
            shortcut: None,
            enabled: true,
            run: MenuRun::new(move |window, cx| {
                window
                    .dispatch_action(Box::new(crate::keymap::SetTheme { name: name.clone() }), cx);
            }),
        }
    };
    let mut items = vec![
        item("auto", "System (light or dark)".to_string()),
        item("light", "Light".to_string()),
        item("dark", "Dark".to_string()),
        MenuItem::Separator,
    ];
    items.extend(PALETTES.iter().map(|p| item(&p.name, label(&p.name))));
    if !cfg.user_themes.is_empty() {
        items.push(MenuItem::Separator);
        items.extend(
            cfg.user_themes
                .iter()
                .map(|p| item(&p.name, label(&p.name))),
        );
    }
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

    fn user(src: &str) -> (Vec<Arc<Palette>>, Vec<String>) {
        let val: toml::Value = toml::from_str(src).unwrap();
        let mut errors = Vec::new();
        let themes = parse_user_themes(
            val.get("themes").unwrap(),
            std::path::Path::new("."),
            &mut errors,
        );
        (themes, errors)
    }

    #[::core::prelude::v1::test]
    fn user_theme_derives_what_it_leaves_out() {
        let (themes, errors) = user(
            r##"
            [themes.Gruvbox]
            bg = "#282828"
            fg = "#ebdbb2"
            accent = "#d79921"
            red = "#fb4934"
            "##,
        );
        assert!(errors.is_empty(), "{errors:?}");
        let p = &themes[0];
        assert_eq!(p.name, "gruvbox");
        assert!(p.dark, "a dark bg makes a dark theme");
        assert_eq!(
            (p.bg, p.fg, p.accent, p.red),
            (0x282828, 0xebdbb2, 0xd79921, 0xfb4934)
        );
        assert_eq!(p.border, mix(0xebdbb2, 15, 0x282828));
        assert_eq!(p.sel_bg, mix(0xd79921, 20, 0x282828));
        assert_eq!(p.link, 0xd79921, "links take the accent");
        assert_eq!(p.green, 0x9ece6a, "dark status colours by default");

        let (themes, _) =
            user("[themes.paper]\nbg = \"#fafafa\"\nfg = \"#333\"\naccent = \"#0a6\"\n");
        assert!(!themes[0].dark);
        assert_eq!(themes[0].fg, 0x333333);
    }

    #[::core::prelude::v1::test]
    fn user_theme_on_a_base_keeps_the_shades_that_still_fit() {
        let mocha = find("catppuccin-mocha").unwrap();
        let (themes, errors) = user("[themes.mine]\nbase = \"catppuccin\"\n");
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            *themes[0],
            Palette {
                name: "mine".into(),
                ..mocha.clone()
            }
        );

        // A new accent: the surfaces stay Mocha's, the selection follows the accent.
        let (themes, _) =
            user("[themes.mine]\nbase = \"catppuccin-mocha\"\naccent = \"#a6e3a1\"\n");
        let p = &themes[0];
        assert_eq!(
            (p.border, p.bar_bg, p.muted),
            (mocha.border, mocha.bar_bg, mocha.muted)
        );
        assert_eq!(p.sel_bg, mix(0xa6e3a1, 20, mocha.bg));
        assert_eq!((p.link, p.red), (mocha.link, mocha.red));

        // A new background: the surfaces are mixed again; it's still dark.
        let (themes, _) = user("[themes.mine]\nbase = \"catppuccin-mocha\"\nbg = \"#000000\"\n");
        assert!(themes[0].dark);
        assert_eq!(themes[0].border, mix(mocha.fg, 15, 0x000000));
    }

    #[::core::prelude::v1::test]
    fn user_theme_problems_are_reported() {
        let (themes, errors) = user(
            r##"
            [themes.dark]
            bg = "#000000"
            [themes.tokyonight]
            base = "catppuccin"
            [themes.half]
            bg = "#101010"
            [themes.odd]
            base = "solarized"
            [themes.typo]
            base = "catppuccin"
            accent = "blue"
            backgroud = "#000000"
            "##,
        );
        assert_eq!(
            themes.iter().map(|p| p.name.as_ref()).collect::<Vec<_>>(),
            ["typo"]
        );
        let all = errors.join("\n");
        for needle in [
            "\"dark\" is a built-in theme",
            "\"tokyonight\" is a built-in theme",
            "[themes.half]` needs bg, fg and accent",
            "[themes.odd]` base must be one of",
            "accent must be a colour",
            "unknown key `backgroud`",
        ] {
            assert!(all.contains(needle), "missing {needle:?} in:\n{all}");
        }
        // The bad accent fell back to the base's.
        assert_eq!(themes[0].accent, find("catppuccin").unwrap().accent);
    }

    #[::core::prelude::v1::test]
    fn user_theme_from_a_base16_scheme() {
        let dir = std::env::temp_dir().join(format!("bolide-base16-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let slots: String = (0..16)
            .map(|i| format!("  base0{i:X}: \"#{:06x}\"\n", 0x101010 * i as u32))
            .collect();
        std::fs::write(
            dir.join("grey.yaml"),
            format!("system: base16\nvariant: light\npalette:\n{slots}"),
        )
        .unwrap();
        let parse = |src: &str| {
            let val: toml::Value = toml::from_str(src).unwrap();
            let mut errors = Vec::new();
            let themes = parse_user_themes(val.get("themes").unwrap(), &dir, &mut errors);
            (themes, errors)
        };

        // From the file (relative to the config's folder): the slots by the
        // guide, `variant` for dark.
        let (themes, errors) = parse("[themes.grey]\nbase16 = \"grey.yaml\"\n");
        assert!(errors.is_empty(), "{errors:?}");
        let p = &themes[0];
        assert!(!p.dark, "the file says light");
        assert_eq!(
            (p.bg, p.fg, p.accent, p.sel_bg),
            (0x000000, 0x505050, 0xd0d0d0, 0x202020)
        );

        // Inline slots win over the file's; the accent can name a slot, and
        // the selection stays base02.
        let (themes, errors) = parse(
            "[themes.grey]\nbase16 = \"grey.yaml\"\nbase0D = \"#0000ff\"\naccent = \"base0E\"\nselection = \"base03\"\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
        let p = &themes[0];
        assert_eq!((p.accent, p.link, p.sel_bg), (0xe0e0e0, 0x0000ff, 0x303030));

        // Only inline slots, all 16.
        let inline: String = (0..16)
            .map(|i| format!("base0{i:X} = \"#{:06x}\"\n", 0x111111 * i as u32))
            .collect();
        let (themes, errors) = parse(&format!("[themes.mine]\n{inline}"));
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!((themes[0].bg, themes[0].accent), (0x000000, 0xdddddd));
        assert!(themes[0].dark, "black base00, no variant: dark");

        // Problems.
        let (themes, errors) = parse(
            "[themes.a]\nbase16 = \"missing.yaml\"\n[themes.b]\nbase00 = \"#000000\"\n\
             [themes.c]\nbase = \"catppuccin\"\nbase16 = \"grey.yaml\"\n\
             [themes.d]\nbase = \"catppuccin\"\naccent = \"base0E\"\n",
        );
        let all = errors.join("\n");
        for needle in [
            "[themes.a]` base16 \"",
            "[themes.b]` base16 scheme misses base01",
            "[themes.c]`: base and a base16 scheme don't go together",
            "[themes.d]` accent must be a colour like \"#1e1e2e\" (derived",
        ] {
            assert!(all.contains(needle), "missing {needle:?} in:\n{all}");
        }
        assert_eq!(
            themes.iter().map(|p| p.name.as_ref()).collect::<Vec<_>>(),
            ["d"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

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
        assert_eq!(
            find("tokyonight").map(|p| p.name.as_ref()),
            Some("tokyonight-night")
        );
        assert_eq!(
            find("catppuccin-frappé").map(|p| p.name.as_ref()),
            Some("catppuccin-frappe")
        );
        assert!(find("solarized").is_none());
        // Storm only changes the surfaces.
        let storm = find("tokyonight-storm").unwrap();
        assert_eq!((storm.bg, storm.accent), (0x24283b, 0x7aa2f7));
        // Catppuccin's accent is mauve, as in its own ports; links stay blue.
        let mocha = find("catppuccin").unwrap();
        assert_eq!((mocha.accent, mocha.link), (0xcba6f7, 0x89b4fa));
    }
}
