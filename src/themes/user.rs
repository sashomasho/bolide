//! User themes from the config: `[themes.<name>]` tables and base16 schemes.

use std::borrow::Cow;
use std::sync::Arc;

use super::*;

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

/// A base16 scheme with all 16 slots filled.
struct Base16Scheme {
    slots: [u32; 16],
    /// Whether the scheme file says it is dark.
    dark: Option<bool>,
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
) -> Result<Option<Base16Scheme>, ()> {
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
    Ok(Some(Base16Scheme {
        slots: scheme.slots.map(|s| s.unwrap_or(0)),
        dark: scheme.dark,
    }))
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
        (None, Some(Base16Scheme { slots, dark })) => {
            Some(crate::base16::palette(name.clone(), slots, *dark))
        }
        (None, None) => None,
    };
    let slots = scheme.as_ref().map(|s| &s.slots);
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
