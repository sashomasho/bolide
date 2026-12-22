//! Performance stats in the status bars, as in notmuch-tauri: a frame meter
//! (fps, slowest frame and jank, frames over 25 ms, in a rolling 2 s window)
//! and search / thread / HTML timings. Off by default; `P` toggles it, kept
//! in `[display] show-perf`.

use crate::config::AppConfig;
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(2);
const REPORT_EVERY: Duration = Duration::from_millis(250);
const JANK_MS: f32 = 25.0;

#[derive(Copy, Clone, Default)]
pub struct FrameStats {
    pub fps: f32,
    pub max_ms: f32,
    pub janky: usize,
}

#[derive(Default)]
struct FrameMeter {
    frames: VecDeque<Instant>,
    last_report: Option<Instant>,
    stats: FrameStats,
}

impl Global for FrameMeter {}

pub fn shown(cx: &App) -> bool {
    AppConfig::global(cx).show_perf
}

/// Called from the root view's render: counts the frame and, while the stats
/// are shown, asks for the next one (like `requestAnimationFrame`, this keeps
/// the window repainting).
pub fn on_frame(window: &mut Window, cx: &mut App) {
    if !shown(cx) {
        if cx.has_global::<FrameMeter>() {
            cx.remove_global::<FrameMeter>();
        }
        return;
    }
    let now = Instant::now();
    let meter = cx.default_global::<FrameMeter>();
    meter.frames.push_back(now);
    while meter.frames.front().is_some_and(|&t| now - t > WINDOW) {
        meter.frames.pop_front();
    }
    if meter.last_report.is_none_or(|t| now - t >= REPORT_EVERY) {
        meter.stats = frame_stats(meter.frames.iter().copied());
        meter.last_report = Some(now);
    }
    window.request_animation_frame();
}

fn frame_stats(frames: impl Iterator<Item = Instant>) -> FrameStats {
    let frames: Vec<Instant> = frames.collect();
    let mut stats = FrameStats::default();
    for pair in frames.windows(2) {
        let ms = (pair[1] - pair[0]).as_secs_f32() * 1000.0;
        stats.max_ms = stats.max_ms.max(ms);
        if ms > JANK_MS {
            stats.janky += 1;
        }
    }
    if let (Some(first), Some(last)) = (frames.first(), frames.last()) {
        let span = (*last - *first).as_secs_f32();
        if span > 0.0 {
            stats.fps = (frames.len() - 1) as f32 / span;
        }
    }
    stats
}

/// The frame meter for a status bar's right side, while the stats are shown.
pub fn meter_element(cx: &App) -> Option<AnyElement> {
    if !shown(cx) {
        return None;
    }
    let s = cx
        .try_global::<FrameMeter>()
        .map(|m| m.stats)
        .unwrap_or_default();
    let theme = cx.theme();
    Some(
        div()
            .flex_shrink_0()
            .text_color(if s.janky > 0 {
                theme.danger
            } else {
                theme.muted_foreground
            })
            .child(format!(
                "{:.0} fps · max {:.0} ms · jank {}",
                s.fps, s.max_ms, s.janky
            ))
            .into_any_element(),
    )
}

/// Milliseconds since `t0`.
pub fn ms_since(t0: Instant) -> f32 {
    t0.elapsed().as_secs_f32() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::frame_stats;
    use std::time::{Duration, Instant};

    #[::core::prelude::v1::test]
    fn counts_fps_max_and_jank() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        // 16 ms frames, one 50 ms hitch.
        let s = frame_stats([0, 16, 32, 82, 98].into_iter().map(ms));
        assert_eq!(s.janky, 1);
        assert!((s.max_ms - 50.0).abs() < 0.5);
        assert!((s.fps - 4.0 / 0.098).abs() < 0.1);
        assert_eq!(frame_stats(std::iter::empty()).fps, 0.0);
    }
}
