//! Application-wide UI & HTML zoom state.
//!
//! GPUI scales all `rems`-based typography, spacing, and `gpui-component`
//! widgets from `window.rem_size()` + `Theme::{font_size, mono_font_size}`.
//! `BlitzMailView` reads the same `AppZoom` global and applies it to
//! `Viewport::zoom`, so native GPUI chrome, `TextView`, and Blitz HTML emails
//! all zoom together smoothly.

use gpui_kit::component::Theme;
use gpui_kit::*;

pub const BASE_REM_PX: f32 = 16.0;
pub const BASE_MONO_PX: f32 = 13.0;
pub const MIN_ZOOM: f32 = 0.6;
pub const MAX_ZOOM: f32 = 2.5;
pub const ZOOM_STEP: f32 = 0.1;

#[derive(Copy, Clone, Debug)]
pub struct AppZoom {
    factor: f32,
}

impl Global for AppZoom {}

/// Clamp a zoom factor to `[MIN_ZOOM, MAX_ZOOM]` and round to 2 decimal places
/// so repeated +/- steps never drift (e.g. `1.3000001`).
pub fn clamp_zoom(factor: f32) -> f32 {
    if !factor.is_finite() {
        return 1.0;
    }
    ((factor * 100.0).round() / 100.0).clamp(MIN_ZOOM, MAX_ZOOM)
}

impl AppZoom {
    pub fn factor(cx: &App) -> f32 {
        cx.try_global::<Self>().map(|z| z.factor).unwrap_or(1.0)
    }

    pub fn percent(cx: &App) -> u32 {
        (Self::factor(cx) * 100.0).round() as u32
    }

    /// Apply an initial zoom factor when opening a window (e.g. from `--zoom`).
    pub fn apply_initial(factor: f32, window: &mut Window, cx: &mut App) {
        let clamped = clamp_zoom(factor);
        cx.set_global(Self { factor: clamped });
        Self::sync_window_and_theme(clamped, window, cx);
    }

    /// Set zoom to `factor`, returning `true` if the effective zoom changed.
    pub fn set(factor: f32, window: &mut Window, cx: &mut App) -> bool {
        let prev = Self::factor(cx);
        let next = clamp_zoom(factor);
        if (next - prev).abs() < 0.001 {
            return false;
        }
        cx.set_global(Self { factor: next });
        Self::sync_window_and_theme(next, window, cx);
        true
    }

    pub fn step(delta: f32, window: &mut Window, cx: &mut App) -> bool {
        Self::set(Self::factor(cx) + delta, window, cx)
    }

    pub fn reset(window: &mut Window, cx: &mut App) -> bool {
        Self::set(1.0, window, cx)
    }

    fn sync_window_and_theme(factor: f32, window: &mut Window, cx: &mut App) {
        Theme::update(cx, |theme| {
            theme.font_size = px(BASE_REM_PX * factor);
            theme.mono_font_size = px(BASE_MONO_PX * factor);
        });
        window.set_rem_size(px(BASE_REM_PX * factor));
        window.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn clamps_and_rounds_zoom_cleanly() {
        assert_eq!(clamp_zoom(1.0), 1.0);
        assert_eq!(clamp_zoom(0.1), MIN_ZOOM);
        assert_eq!(clamp_zoom(5.0), MAX_ZOOM);
        assert_eq!(clamp_zoom(f32::NAN), 1.0);
        assert_eq!(clamp_zoom(1.0 + 0.1 + 0.1 + 0.1), 1.3);
    }
}
