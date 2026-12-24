//! The image lightbox overlay: loading, stepping, zooming and panning.

use crate::keymap;
use crate::{
    icons::lucide_icon,
    lightbox::{self},
    mail::attachments::{self, AttachmentMeta, AttachmentOp},
};
use gpui_kit::{
    AnyElement, Bounds, Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, Point, RenderImage, ScrollDelta, ScrollEvent,
    StatefulInteractiveElement, Styled, Window, canvas,
    component::{ActiveTheme, tooltip::Tooltip},
    div, hsla, img,
    prelude::FluentBuilder,
    px,
};
use std::sync::Arc;
use std::{cell::Cell, path::PathBuf, rc::Rc};

use super::*;

impl AppView {
    pub(super) fn open_lightbox(
        &mut self,
        message_path: PathBuf,
        items: Vec<AttachmentMeta>,
        cursor: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        self.close_lightbox(window, cx);
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        self.lightbox = Some(lightbox::LightboxState {
            message_path,
            cursor: cursor.min(items.len() - 1),
            items,
            image: None,
            generation: 0,
            focus_handle,
            zoom: None,
            pan: (0.0, 0.0),
            drag: None,
            stage: Rc::new(Cell::new(Bounds::default())),
        });
        self.load_lightbox_image(window, cx);
    }

    /// Decode the lightbox's current image in the background (freeing the
    /// one shown before).
    fn load_lightbox_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lb) = &mut self.lightbox else {
            return;
        };
        if let Some(Ok(old)) = lb.image.take() {
            let _ = window.drop_image(old);
        }
        lb.generation += 1;
        lb.zoom = None;
        lb.pan = (0.0, 0.0);
        lb.drag = None;
        let generation = lb.generation;
        let path = lb.message_path.clone();
        let index = lb.items[lb.cursor].index;
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move { attachments::preview(&path, index) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(lb) = &mut this.lightbox else {
                    return;
                };
                if lb.generation != generation {
                    return;
                }
                lb.image = Some(decoded.map(|img| {
                    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                        img
                    )]))
                }));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn step_lightbox(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lb) = &mut self.lightbox else {
            return;
        };
        let n = lb.items.len() as isize;
        // Wraps around: past the last comes the first.
        let next = (lb.cursor as isize + delta).rem_euclid(n) as usize;
        if next != lb.cursor {
            lb.cursor = next;
            self.load_lightbox_image(window, cx);
        }
    }

    fn close_lightbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(lb) = self.lightbox.take() {
            if let Some(Ok(img)) = lb.image {
                let _ = window.drop_image(img);
            }
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    /// Zoom the lightbox image to `pick(current scale, fit scale)`, keeping the
    /// point under `anchor` (a window position; the middle without one) in
    /// place. A scale at or under the fit fits the image again.
    fn zoom_lightbox(
        &mut self,
        anchor: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
        pick: impl FnOnce(f32, f32) -> f32,
    ) {
        let Some(lb) = &mut self.lightbox else {
            return;
        };
        let Some(g) = lightbox::LightboxGeometry::of(lb, window) else {
            return;
        };
        let old = g.scale(lb.zoom);
        let new = pick(old, g.fit).min(lightbox::LIGHTBOX_MAX_ZOOM.max(g.fit));
        if new <= g.fit * 1.001 {
            lb.zoom = None;
            lb.pan = (0.0, 0.0);
        } else {
            let anchor = anchor.map_or((0.0, 0.0), |p| {
                let middle = lb.stage.get().center();
                (f32::from(p.x - middle.x), f32::from(p.y - middle.y))
            });
            lb.zoom = Some(new);
            lb.pan = g.clamp_pan(new, lightbox::pan_about(lb.pan, anchor, old, new));
        }
        cx.notify();
    }

    /// Fit ↔ 1:1 (or twice the size, for an image that already fits at 1:1).
    fn toggle_lightbox_zoom(
        &mut self,
        anchor: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let zoomed = self.lightbox.as_ref().is_some_and(|lb| lb.zoom.is_some());
        self.zoom_lightbox(anchor, window, cx, |_, fit| {
            if zoomed {
                fit
            } else if fit < 1.0 {
                1.0
            } else {
                2.0
            }
        });
    }

    /// Move the zoomed lightbox image to `to` px from the middle.
    fn pan_lightbox(&mut self, to: (f32, f32), window: &Window, cx: &mut Context<Self>) {
        let Some(lb) = &mut self.lightbox else {
            return;
        };
        let Some(g) = lightbox::LightboxGeometry::of(lb, window) else {
            return;
        };
        let pan = g.clamp_pan(g.scale(lb.zoom), to);
        if pan != lb.pan {
            lb.pan = pan;
            cx.notify();
        }
    }

    /// Open or save the lightbox's current image.
    fn lightbox_op(&mut self, op: AttachmentOp, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.lightbox.as_ref().map(|lb| {
            let att = &lb.items[lb.cursor];
            (lb.message_path.clone(), att.index, att.name.clone())
        });
        if let Some((path, index, name)) = target {
            self.handle_attachment_op(path, index, name, op, window, cx);
        }
    }

    pub(super) fn render_lightbox(
        &self,
        lb: &lightbox::LightboxState,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let att = &lb.items[lb.cursor];
        let many = lb.items.len() > 1;
        let fg = hsla(0.0, 0.0, 0.92, 1.0);
        let dim = hsla(0.0, 0.0, 0.70, 1.0);
        let button_bg = hsla(0.0, 0.0, 1.0, 0.10);
        let button_hover = hsla(0.0, 0.0, 1.0, 0.20);

        // The image at its own size (1:1 on screen pixels), shrunk to fit
        // between the bar and the arrows, or zoomed and moved.
        let geometry = lightbox::LightboxGeometry::of(lb, window);
        let scale = geometry.map(|g| g.scale(lb.zoom));
        let body: AnyElement = match &lb.image {
            None => div()
                .text_sm()
                .text_color(dim)
                .child("Loading…")
                .into_any_element(),
            Some(Err(err)) => div()
                .text_sm()
                .text_color(theme.danger)
                .child(format!("Cannot show {}: {err}", att.name))
                .into_any_element(),
            Some(Ok(image)) => {
                let g = geometry.expect("an image has a geometry");
                let s = g.scale(lb.zoom);
                let (shown_w, shown_h) = (g.w * s, g.h * s);
                // The pan as it fits now (the window may have changed size).
                let pan = g.clamp_pan(s, lb.pan);
                let movable = shown_w > g.area_w + 0.5 || shown_h > g.area_h + 0.5;
                let dragging = lb.drag.is_some();
                img(image.clone())
                    .id("lightbox-image")
                    .flex_shrink_0()
                    .w(px(shown_w))
                    .h(px(shown_h))
                    .relative()
                    .left(px(pan.0))
                    .top(px(pan.1))
                    .when(lb.zoom.is_none(), |el| el.rounded_md())
                    .when(movable, |el| {
                        if dragging {
                            el.cursor_grabbing()
                        } else {
                            el.cursor_grab()
                        }
                    })
                    // A click on the image itself keeps it open: it drags
                    // the image, and a double click zooms.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            if event.click_count >= 2 {
                                this.toggle_lightbox_zoom(Some(event.position), window, cx);
                            } else if let Some(lb) = &mut this.lightbox {
                                lb.drag = Some((event.position, pan));
                                cx.notify();
                            }
                        }),
                    )
                    .into_any_element()
            }
        };

        let button = |id: &'static str, icon: &'static str, tip: &'static str| {
            div()
                .id(id)
                .p_1p5()
                .rounded_md()
                .bg(button_bg)
                .hover(|s| s.bg(button_hover))
                .cursor_pointer()
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(lucide_icon(icon).size_4().text_color(fg))
        };
        let arrow = |id: &'static str, icon: &'static str, tip: &'static str, delta: isize| {
            div()
                .id(id)
                .flex_shrink_0()
                .w(px(lightbox::LIGHTBOX_ARROW_W))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .when(many, |d| {
                    d.child(
                        div()
                            .id((id, 1usize))
                            .p_2()
                            .rounded_full()
                            .bg(button_bg)
                            .hover(|s| s.bg(button_hover))
                            .cursor_pointer()
                            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.step_lightbox(delta, window, cx);
                                }),
                            )
                            .child(lucide_icon(icon).size_5().text_color(fg)),
                    )
                })
        };

        div()
            .id("lightbox")
            .occlude()
            .track_focus(&lb.focus_handle)
            .key_context("Lightbox")
            .on_action(cx.listener(|this, _: &keymap::LightboxNext, window, cx| {
                this.step_lightbox(1, window, cx)
            }))
            .on_action(cx.listener(|this, _: &keymap::LightboxPrev, window, cx| {
                this.step_lightbox(-1, window, cx)
            }))
            .on_action(cx.listener(|this, _: &keymap::LightboxOpen, window, cx| {
                this.lightbox_op(AttachmentOp::Open, window, cx)
            }))
            .on_action(cx.listener(|this, _: &keymap::LightboxSave, window, cx| {
                this.lightbox_op(AttachmentOp::Save, window, cx)
            }))
            .on_action(cx.listener(|this, _: &keymap::LightboxClose, window, cx| {
                this.close_lightbox(window, cx)
            }))
            .on_action(cx.listener(|this, _: &keymap::LightboxZoomIn, window, cx| {
                this.zoom_lightbox(None, window, cx, |s, _| s * 1.25)
            }))
            .on_action(
                cx.listener(|this, _: &keymap::LightboxZoomOut, window, cx| {
                    this.zoom_lightbox(None, window, cx, |s, _| s / 1.25)
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::LightboxFit, window, cx| {
                this.zoom_lightbox(None, window, cx, |_, fit| fit)
            }))
            .on_action(
                cx.listener(|this, _: &keymap::LightboxActualSize, window, cx| {
                    this.zoom_lightbox(None, window, cx, |_, _| 1.0)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                let Some((from, pan)) = this.lightbox.as_ref().and_then(|lb| lb.drag) else {
                    return;
                };
                if event.pressed_button != Some(MouseButton::Left) {
                    // Let go outside the window.
                    if let Some(lb) = &mut this.lightbox {
                        lb.drag = None;
                    }
                    cx.notify();
                    return;
                }
                let moved = event.position - from;
                this.pan_lightbox(
                    (pan.0 + f32::from(moved.x), pan.1 + f32::from(moved.y)),
                    window,
                    cx,
                );
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Some(lb) = &mut this.lightbox
                        && lb.drag.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
            // A click beside the image closes it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_lightbox(window, cx)),
            )
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.88))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(lightbox::LIGHTBOX_BAR_H))
                    .flex_shrink_0()
                    .px_4()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(fg)
                                    .child(att.name.clone()),
                            )
                            .child(div().flex_shrink_0().text_xs().text_color(dim).child(
                                if many {
                                    format!(
                                        "{} of {} · {}",
                                        lb.cursor + 1,
                                        lb.items.len(),
                                        attachments::format_size(att.size)
                                    )
                                } else {
                                    attachments::format_size(att.size)
                                },
                            )),
                    )
                    .when_some(scale, |el, s| {
                        el.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .child(
                                    button("lightbox-zoom-out", "zoom-out", "Zoom out (-)")
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.zoom_lightbox(None, window, cx, |s, _| {
                                                    s / 1.25
                                                });
                                            }),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("lightbox-zoom-level")
                                        .w(px(52.0))
                                        .py_1()
                                        .rounded_md()
                                        .flex()
                                        .justify_center()
                                        .text_xs()
                                        .text_color(dim)
                                        .hover(|st| st.bg(button_bg).text_color(fg))
                                        .cursor_pointer()
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Fit (0) · actual size (1)")
                                                .build(window, cx)
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.toggle_lightbox_zoom(None, window, cx);
                                            }),
                                        )
                                        .child(format!("{:.0}%", s * 100.0)),
                                )
                                .child(
                                    button("lightbox-zoom-in", "zoom-in", "Zoom in (+)")
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.zoom_lightbox(None, window, cx, |s, _| {
                                                    s * 1.25
                                                });
                                            }),
                                        ),
                                ),
                        )
                    })
                    .child(
                        button(
                            "lightbox-open",
                            "external-link",
                            "Open in another app (Enter)",
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.lightbox_op(AttachmentOp::Open, window, cx);
                            }),
                        ),
                    )
                    .child(
                        button("lightbox-save", "download", "Save (s)").on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.lightbox_op(AttachmentOp::Save, window, cx);
                            }),
                        ),
                    )
                    .child(button("lightbox-close", "x", "Close (Esc)").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_lightbox(window, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .pb_8()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(arrow("lightbox-prev", "chevron-left", "Previous (←)", -1))
                    .child(
                        div()
                            .id("lightbox-stage")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .relative()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            // The wheel zooms about the mouse; a touchpad's
                            // swipe moves a zoomed image (Ctrl+swipe zooms).
                            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                                cx.stop_propagation();
                                let zoom_by = match event.delta {
                                    ScrollDelta::Lines(lines) => 1.2f32.powf(lines.y),
                                    ScrollDelta::Pixels(d) if event.modifiers.control => {
                                        (f32::from(d.y) * 0.005).exp()
                                    }
                                    ScrollDelta::Pixels(d) => {
                                        if let Some(pan) = this.lightbox.as_ref().map(|lb| lb.pan) {
                                            this.pan_lightbox(
                                                (pan.0 + f32::from(d.x), pan.1 + f32::from(d.y)),
                                                window,
                                                cx,
                                            );
                                        }
                                        return;
                                    }
                                };
                                if zoom_by != 1.0 {
                                    this.zoom_lightbox(Some(event.position), window, cx, |s, _| {
                                        s * zoom_by
                                    });
                                }
                            }))
                            .child({
                                let stage = lb.stage.clone();
                                canvas(move |bounds, _, _| stage.set(bounds), |_, _, _, _| {})
                                    .absolute()
                                    .size_full()
                            })
                            .child(body),
                    )
                    .child(arrow("lightbox-next", "chevron-right", "Next (→)", 1)),
            )
    }
}
