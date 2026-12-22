//! Mouse-wheel steps like WebKitGTK's (notmuch-tauri's webview): a notch
//! scrolls (visible height)^(2/3) page px, page zoom enlarging it on screen,
//! where GPUI's lists move a fixed 3 lines (60 px). Times `[display]
//! scroll-speed`. Touchpad (pixel) scrolling stays GPUI's.

use crate::config::AppConfig;
use gpui_kit::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

/// Pixels per wheel notch for a viewport `page_h` page px tall (GTK's rule),
/// never less than GPUI's own step.
pub fn step_px(page_h: f32) -> f32 {
    page_h.max(0.0).powf(2.0 / 3.0).max(60.0)
}

/// Eased scrolling for wheel notches and scroll keys, like WebKitGTK's: each
/// request adds its distance to what is left, and every frame scrolls a share
/// of that (exponential ease-out: ~95% of a step in ~135 ms), so quick
/// repeats run together. Off with `[display] smooth-scroll = false` or the
/// system's reduce-motion setting. Cheap to clone; clones share the motion.
#[derive(Clone, Default)]
pub struct Smooth(Rc<RefCell<SmoothState>>);

/// Scrolls the view down by the given px (negative: up) and redraws it.
pub type ApplyScroll = Rc<dyn Fn(f32, &mut App)>;

#[derive(Default)]
struct SmoothState {
    remaining: f32,
    last_frame: Option<Instant>,
    running: bool,
    apply: Option<ApplyScroll>,
}

/// Time constant of the ease-out: after it, 63% of the distance is covered.
const EASE_TAU_MS: f32 = 45.0;

impl Smooth {
    /// Scroll by `delta` px (positive: down) through `apply`, eased over the
    /// next frames.
    pub fn scroll(&self, delta: f32, apply: ApplyScroll, window: &mut Window, cx: &mut App) {
        if !AppConfig::global(cx).smooth_scroll || cx.reduce_motion() {
            self.stop();
            apply(delta, cx);
            return;
        }
        let start = {
            let mut s = self.0.borrow_mut();
            // Turning around drops what was left of the other direction.
            if s.remaining * delta < 0.0 {
                s.remaining = 0.0;
            }
            s.remaining += delta;
            s.apply = Some(apply);
            let start = !s.running;
            if start {
                s.running = true;
                s.last_frame = None;
            }
            start
        };
        if start {
            self.schedule(window);
        }
    }

    /// Drop what is left (a jump elsewhere supersedes it).
    pub fn stop(&self) {
        self.0.borrow_mut().remaining = 0.0;
    }

    fn schedule(&self, window: &mut Window) {
        let this = self.clone();
        window.on_next_frame(move |window, cx| this.tick(window, cx));
    }

    fn tick(&self, window: &mut Window, cx: &mut App) {
        let now = Instant::now();
        let (step, apply, more) = {
            let mut s = self.0.borrow_mut();
            let dt_ms = s
                .last_frame
                .map_or(16.0, |t| (now - t).as_secs_f32() * 1000.0)
                .min(50.0);
            s.last_frame = Some(now);
            let step = ease_step(s.remaining, dt_ms);
            s.remaining -= step;
            let more = s.remaining != 0.0;
            s.running = more;
            (step, s.apply.clone(), more)
        };
        if let Some(apply) = apply.filter(|_| step != 0.0) {
            apply(step, cx);
        }
        if more {
            self.schedule(window);
        }
    }
}

/// The part of `remaining` px to scroll in a frame of `dt_ms`; all of it once
/// under half a pixel would be left.
fn ease_step(remaining: f32, dt_ms: f32) -> f32 {
    let step = remaining * (1.0 - (-dt_ms / EASE_TAU_MS).exp());
    if (remaining - step).abs() < 0.5 {
        remaining
    } else {
        step
    }
}

/// An invisible overlay (place it `absolute` over the scrolled area, inside a
/// `relative` parent) taking wheel notches in the capture phase, before the
/// list, and scrolling them through `smooth` with `apply`, given the
/// viewport height `viewport_h()`.
pub fn overlay(
    viewport_h: impl Fn() -> f32 + 'static,
    apply: ApplyScroll,
    smooth: Smooth,
    speed: f32,
    zoom: f32,
) -> impl IntoElement {
    let viewport_h = Rc::new(viewport_h);
    canvas(
        // A see-through hitbox: rows below still get hover and clicks, and a
        // popup's backdrop (`occlude`) hides it from the wheel.
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let (viewport_h, apply, smooth) = (viewport_h.clone(), apply.clone(), smooth.clone());
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                let ScrollDelta::Lines(lines) = event.delta else {
                    return;
                };
                if phase != DispatchPhase::Capture
                    || lines.y == 0.0
                    || !hitbox.should_handle_scroll(window)
                {
                    return;
                }
                cx.stop_propagation();
                // The viewport in page px (as if unzoomed), the step back on screen.
                let zoom = zoom.max(0.1);
                let step = step_px(viewport_h() / zoom) * zoom * speed;
                // GPUI reports 3 lines per notch; positive y scrolls up.
                smooth.scroll(-lines.y / 3.0 * step, apply.clone(), window, cx);
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::{ease_step, step_px};

    #[::core::prelude::v1::test]
    fn eases_out_and_lands_exactly() {
        // A 60 Hz frame moves about 30% of what is left.
        let first = ease_step(100.0, 16.0);
        assert!((first - 29.9).abs() < 0.5, "{first}");
        let (mut left, mut frames) = (130.0f32, 0);
        while left != 0.0 {
            left -= ease_step(left, 16.0);
            frames += 1;
        }
        // ~95% within 135 ms; the last half pixel snaps.
        assert!((10..=20).contains(&frames), "{frames} frames");
        assert_eq!(ease_step(-0.4, 16.0), -0.4);
    }

    #[::core::prelude::v1::test]
    fn steps_grow_with_the_viewport() {
        assert_eq!(step_px(100.0), 60.0, "never below GPUI's own step");
        assert!((step_px(1000.0) - 100.0).abs() < 0.01);
        assert!((step_px(1500.0) - 131.0).abs() < 0.5);
    }
}
