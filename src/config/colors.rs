//! Tag colors: hues from tag names, pill colors (OKLCH), and hex parsing.

use color::{Oklch, OpaqueColor, Srgb};

use super::*;

/// How many evenly spaced hues tags without a `[tag-colors]` entry get.
const TAG_HUE_STEPS: u32 = 12;

/// Deterministic hue for `tag`: one of [`TAG_HUE_STEPS`] evenly spaced hues
/// (30° apart: pink, red, orange, yellow, lime, green, teal, cyan, sky, blue,
/// purple, magenta), picked by hashing the name with FNV-1a 32-bit over UTF-16 code
/// units, so it is stable across sessions, platforms and Rust versions.
///
/// The step comes straight from the hash rather than from rounding a
/// `0..360` hue: rounding would merge names whose hues land close together
/// into one color, where the hash spreads them over the steps.
pub fn tag_hue(tag: &str) -> f32 {
    let mut h: u32 = 0x811c_9dc5;
    for unit in tag.encode_utf16() {
        h ^= unit as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    (h % TAG_HUE_STEPS) as f32 * (360.0 / TAG_HUE_STEPS as f32)
}

/// Perceptually uniform OKLCH pill colors `(bg, fg)` for `hue_deg`, tuned to
/// match `notmuch-tauri` in both light and dark themes.
///
/// The dark background is more saturated, so dark hues stay apart (orange and
/// yellow otherwise both read as brown); it is as saturated as sRGB allows
/// at that lightness for hues that can't reach it.
pub fn hue_pill_colors(hue_deg: f32, dark: bool) -> (Hsla, Hsla) {
    let hue = hue_deg.rem_euclid(360.0);
    if dark {
        (
            oklch_to_hsla_in_gamut(0.33, 0.09, hue),
            oklch_to_hsla(0.86, 0.09, hue),
        )
    } else {
        (
            oklch_to_hsla(0.93, 0.045, hue),
            oklch_to_hsla(0.42, 0.12, hue),
        )
    }
}

/// Convert OKLCH `(l, c, h_deg)` into GPUI's `Hsla`, clipping each sRGB
/// channel to the displayable range.
pub(super) fn oklch_to_hsla(l: f32, c: f32, h_deg: f32) -> Hsla {
    let [r, g, b] = OpaqueColor::<Oklch>::new([l, c, h_deg])
        .convert::<Srgb>()
        .components
        .map(|x| x.clamp(0.0, 1.0));
    Rgba { r, g, b, a: 1.0 }.into()
}

/// Like [`oklch_to_hsla`], but lowers the chroma until the color fits in
/// sRGB instead of clipping its channels, so hue and lightness stay exact.
pub(super) fn oklch_to_hsla_in_gamut(l: f32, c: f32, h_deg: f32) -> Hsla {
    let fits = |c: f32| {
        OpaqueColor::<Oklch>::new([l, c, h_deg])
            .convert::<Srgb>()
            .components
            .iter()
            .all(|x| (-1e-4..=1.0 + 1e-4).contains(x))
    };
    if fits(c) {
        return oklch_to_hsla(l, c, h_deg);
    }
    // Grey always fits; bisect for the largest chroma that does.
    let (mut lo, mut hi) = (0.0, c);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.0;
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    oklch_to_hsla(l, lo, h_deg)
}

/// Parse `#rrggbb` or `#rgb` into `0x00RRGGBB`.
pub fn parse_hex_rgb(raw: &str) -> Option<u32> {
    let hex = raw.trim().strip_prefix('#')?;
    match hex.len() {
        6 => u32::from_str_radix(hex, 16).ok(),
        3 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            let r = (v >> 8) & 0xf;
            let g = (v >> 4) & 0xf;
            let b = v & 0xf;
            Some(((r * 17) << 16) | ((g * 17) << 8) | (b * 17))
        }
        _ => None,
    }
}

/// WCAG relative luminance check: returns `true` when dark text gives better
/// contrast against `rgb` (`0x00RRGGBB`).
pub(super) fn needs_dark_text(rgb: u32) -> bool {
    let channel = |shift: u32| -> f64 {
        let c = ((rgb >> shift) & 0xff) as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0);
    lum > 0.35
}
