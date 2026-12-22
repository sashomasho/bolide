//! Base16 colour schemes (https://github.com/tinted-theming/home) for user
//! themes: a scheme file's 16 colours, read from its YAML (both the current
//! tinted-theming format and the older one), and how they map onto a theme's
//! colours (`palette`).

use crate::themes::{Palette, mix};
use std::borrow::Cow;

/// `base00` … `base0F`: the slot's index, any case.
pub fn slot(name: &str) -> Option<usize> {
    let hex = name.trim().to_ascii_lowercase();
    let digit = hex.strip_prefix("base0")?;
    if digit.len() != 1 {
        return None;
    }
    usize::from_str_radix(digit, 16).ok()
}

/// What a scheme file says: the slots it sets, and whether it is dark
/// (`variant`), if it says.
#[derive(Debug, Default, PartialEq)]
pub struct SchemeFile {
    pub slots: [Option<u32>; 16],
    pub dark: Option<bool>,
}

/// Read a base16 scheme's YAML. Only flat `key: value` lines matter (the
/// slots, at the top level or under `palette:`, and `variant`), so this reads
/// lines, not YAML in general. A colour is `"282828"` or `"#282828"`.
pub fn parse_scheme(src: &str) -> Result<SchemeFile, String> {
    let mut out = SchemeFile::default();
    for line in src.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().trim_matches(|c| c == '"' || c == '\'');
        let value = yaml_scalar(value);
        if key == "variant" {
            out.dark = match value.to_ascii_lowercase().as_str() {
                "dark" => Some(true),
                "light" => Some(false),
                _ => None,
            };
        } else if let Some(ix) = slot(key) {
            let hex = value.trim_start_matches('#');
            let rgb = (hex.len() == 6)
                .then(|| u32::from_str_radix(hex, 16).ok())
                .flatten()
                .ok_or_else(|| format!("{key} is not a colour: \"{value}\""))?;
            out.slots[ix] = Some(rgb);
        }
    }
    if out.slots.iter().all(Option::is_none) {
        return Err("no base00 … base0F colours in it".to_string());
    }
    Ok(out)
}

/// A YAML scalar's text: quoted (up to the closing quote) or bare (up to a
/// comment).
fn yaml_scalar(raw: &str) -> &str {
    let raw = raw.trim();
    for q in ['"', '\''] {
        if let Some(rest) = raw.strip_prefix(q) {
            return rest.split(q).next().unwrap_or("");
        }
    }
    raw.split(" #").next().unwrap_or("").trim()
}

/// A theme from a full set of slots, as the base16 styling guide assigns
/// them: base00 the background, base01 bars and popups, base02 the selection
/// and lines, base04 secondary text, base05 the text, base0D the accent and
/// links (blue in most schemes), and base08 / 09 / 0B / 0C the status colours.
/// `dark` defaults to how light base00 is.
pub fn palette(name: String, s: &[u32; 16], dark: Option<bool>) -> Palette {
    let dark = dark.unwrap_or_else(|| !crate::themes::is_light(s[0x0]));
    let (bg, fg, accent) = (s[0x0], s[0x5], s[0xD]);
    Palette {
        name: Cow::Owned(name),
        dark,
        bg,
        fg,
        muted: s[0x4],
        border: s[0x2],
        sel_bg: s[0x2],
        accent,
        on_accent: crate::themes::on_color(accent, bg),
        bar_bg: s[0x1],
        overlay_bg: s[0x1],
        overlay_border: mix(s[0x3], 60, s[0x2]),
        link: accent,
        red: s[0x8],
        orange: s[0x9],
        green: s[0xB],
        cyan: s[0xC],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRUVBOX: &str = r##"
system: "base16"
name: "Gruvbox dark, medium"
author: "Dawid Kurek (dawikur@gmail.com), morhetz (https://github.com/morhetz/gruvbox)"
variant: "dark"
palette:
  base00: "#282828" # ----
  base01: "#3c3836" # ---
  base02: "#504945" # --
  base03: "#665c54" # -
  base04: "#bdae93" # +
  base05: "#d5c4a1" # ++
  base06: "#ebdbb2" # +++
  base07: "#fbf1c7" # ++++
  base08: "#fb4934" # red
  base09: "#fe8019" # orange
  base0A: "#fabd2f" # yellow
  base0B: "#b8bb26" # green
  base0C: "#8ec07c" # aqua/cyan
  base0D: "#83a598" # blue
  base0E: "#d3869b" # purple
  base0F: "#d65d0e" # brown
"##;

    #[::core::prelude::v1::test]
    fn reads_both_scheme_formats() {
        let new = parse_scheme(GRUVBOX).unwrap();
        assert_eq!(new.dark, Some(true));
        assert_eq!(
            (new.slots[0x0], new.slots[0xD]),
            (Some(0x282828), Some(0x83a598))
        );
        assert!(new.slots.iter().all(Option::is_some));

        // The older format: bare keys, no `#`, no variant, comments.
        let old = parse_scheme(
            "scheme: \"Paper\"\nauthor: x\nbase00: \"f2eede\" # bg\nbase05: 'eeeeee'\nbase0D: 1e6fcc\n",
        )
        .unwrap();
        assert_eq!(old.dark, None);
        assert_eq!(
            (
                old.slots[0x0],
                old.slots[0x5],
                old.slots[0xD],
                old.slots[0x1]
            ),
            (Some(0xf2eede), Some(0xeeeeee), Some(0x1e6fcc), None)
        );

        assert!(
            parse_scheme("base00: \"nope\"\n")
                .unwrap_err()
                .contains("base00")
        );
        assert!(parse_scheme("name: empty\n").is_err());
    }

    #[::core::prelude::v1::test]
    fn slots_are_named_in_any_case() {
        assert_eq!(slot("base0D"), Some(13));
        assert_eq!(slot("BASE0a"), Some(10));
        assert_eq!(slot("base00"), Some(0));
        assert_eq!(
            (slot("base10"), slot("base0G"), slot("bg")),
            (None, None, None)
        );
    }

    #[::core::prelude::v1::test]
    fn maps_slots_by_the_styling_guide() {
        let s = parse_scheme(GRUVBOX).unwrap().slots.map(Option::unwrap);
        let p = palette("gruvbox".into(), &s, None);
        assert!(p.dark);
        assert_eq!(
            (p.bg, p.fg, p.accent, p.link),
            (0x282828, 0xd5c4a1, 0x83a598, 0x83a598)
        );
        assert_eq!(
            (p.bar_bg, p.sel_bg, p.muted),
            (0x3c3836, 0x504945, 0xbdae93)
        );
        assert_eq!(
            (p.red, p.orange, p.green, p.cyan),
            (0xfb4934, 0xfe8019, 0xb8bb26, 0x8ec07c)
        );
    }
}
