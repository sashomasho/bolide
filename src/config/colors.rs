//! Tag colors: hues from tag names, pill colors (OKLCH), and hex parsing.

use super::*;

/// Deterministic hue in `0..360` hashed from `tag`'s name via FNV-1a 32-bit
/// over UTF-16 code units (matches `notmuch-tauri`'s `tagHue` exactly, stable
/// across sessions, platforms, and Rust versions).
pub fn tag_hue(tag: &str) -> f32 {
    let mut h: u32 = 0x811c_9dc5;
    for unit in tag.encode_utf16() {
        h ^= unit as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    (h % 360) as f32
}

/// Perceptually uniform OKLCH pill colors `(bg, fg)` for `hue_deg`, tuned to
/// match `notmuch-tauri` in both light and dark themes.
pub fn hue_pill_colors(hue_deg: f32, dark: bool) -> (Hsla, Hsla) {
    let hue = hue_deg.rem_euclid(360.0);
    if dark {
        (
            oklch_to_hsla(0.33, 0.06, hue),
            oklch_to_hsla(0.86, 0.09, hue),
        )
    } else {
        (
            oklch_to_hsla(0.93, 0.045, hue),
            oklch_to_hsla(0.42, 0.12, hue),
        )
    }
}

/// Convert OKLCH `(l, c, h_deg)` into GPUI's `Hsla` via Oklab → linear sRGB → sRGB.
pub(super) fn oklch_to_hsla(l: f32, c: f32, h_deg: f32) -> Hsla {
    let rad = h_deg.to_radians();
    let a = c * rad.cos();
    let b = c * rad.sin();

    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;

    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;

    let r_lin = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let g_lin = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3;
    let b_lin = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;

    let to_srgb = |x: f32| -> f32 {
        let x = x.clamp(0.0, 1.0);
        if x <= 0.003_130_8 {
            12.92 * x
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        }
    };

    Rgba {
        r: to_srgb(r_lin),
        g: to_srgb(g_lin),
        b: to_srgb(b_lin),
        a: 1.0,
    }
    .into()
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
