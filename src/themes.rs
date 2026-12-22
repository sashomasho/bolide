//! Named colour schemes for `[display] theme`, besides "light", "dark" and
//! "auto": a few semantic colours per scheme (from its published palette),
//! spread over the UI kit's theme colours by `apply`.

use crate::keymap;
use gpui_kit::Hsla;
use gpui_kit::component::Theme;
use std::borrow::Cow;
use std::sync::Arc;

mod builtin;
pub use builtin::PALETTES;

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
                window.dispatch_action(Box::new(keymap::SetTheme { name: name.clone() }), cx);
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
mod tests;
