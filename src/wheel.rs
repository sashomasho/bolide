//! Mouse-wheel steps like WebKitGTK's (notmuch-tauri's webview): a notch
//! scrolls (visible height)^(2/3) page px, page zoom enlarging it on screen,
//! where GPUI's lists move a fixed 3 lines (60 px). Times `[display]
//! scroll-speed`. Touchpad (pixel) scrolling stays GPUI's.

use gpui_kit::*;

/// Pixels per wheel notch for a viewport `page_h` page px tall (GTK's rule),
/// never less than GPUI's own step.
pub fn step_px(page_h: f32) -> f32 {
    page_h.max(0.0).powf(2.0 / 3.0).max(60.0)
}

/// An invisible overlay (place it `absolute` over the scrolled area, inside a
/// `relative` parent) taking wheel notches in the capture phase, before the
/// list: `scroll_down(px, cx)` scrolls by that many px (negative: up) given
/// the viewport height `viewport_h()`, then the view `view_id` is redrawn.
pub fn overlay(
    viewport_h: impl Fn() -> f32 + 'static,
    scroll_down: impl Fn(f32, &mut App) + 'static,
    view_id: EntityId,
    speed: f32,
    zoom: f32,
) -> impl IntoElement {
    let viewport_h = std::rc::Rc::new(viewport_h);
    let scroll_down = std::rc::Rc::new(scroll_down);
    canvas(
        // A see-through hitbox: rows below still get hover and clicks, and a
        // popup's backdrop (`occlude`) hides it from the wheel.
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let (viewport_h, scroll_down) = (viewport_h.clone(), scroll_down.clone());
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
                scroll_down(-lines.y / 3.0 * step, cx);
                cx.notify(view_id);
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
    use super::step_px;

    #[::core::prelude::v1::test]
    fn steps_grow_with_the_viewport() {
        assert_eq!(step_px(100.0), 60.0, "never below GPUI's own step");
        assert!((step_px(1000.0) - 100.0).abs() < 0.01);
        assert!((step_px(1500.0) - 131.0).abs() < 0.5);
    }
}
