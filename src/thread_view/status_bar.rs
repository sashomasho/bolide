//! The status bar under the thread: hovered link, perf stats and controls.

use crate::zoom::AppZoom;
use crate::{keymap, perf};
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;

use super::*;

impl ThreadView {
    /// Perf stats: thread load, and the focused message's parse and HTML
    /// layout / tile drawing times.
    fn perf_text(&self, cx: &App) -> Option<String> {
        if !perf::shown(cx) {
            return None;
        }
        let mut parts = Vec::new();
        if let Some(ms) = self.load_ms {
            parts.push(format!("thread {ms:.0} ms"));
        }
        let slot = self.messages.get(self.focused_index);
        if let Some(Some(Ok(loaded))) = slot.map(|s| &s.loaded) {
            parts.push(format!("parse {:.1} ms", loaded.parse_ms));
            if let Some(blitz) = loaded.blitz.as_ref().filter(|_| !loaded.show_text) {
                let s = blitz.read(cx).stats();
                if let Some(ms) = s.layout_ms {
                    parts.push(format!("layout {ms:.0} ms"));
                }
                if let Some(ms) = s.raster_ms {
                    parts.push(format!(
                        "tiles {} in {ms:.0} ms (record {:.1}) · {}/{} kept",
                        s.drawn, s.record_ms, s.kept, s.total
                    ));
                }
            }
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// The hovered link, while the HTML view it is in is still shown: one
    /// collapsed or switched to plain text under the pointer says nothing.
    fn shown_link(&self) -> Option<&str> {
        let (view, link) = self.hovered_link.as_ref()?;
        self.messages
            .iter()
            .filter(|m| m.expanded)
            .filter_map(|m| m.loaded.as_ref()?.as_ref().ok())
            .any(|l| !l.show_text && l.blitz.as_ref().is_some_and(|b| b.entity_id() == *view))
            .then_some(link.as_str())
    }

    pub(super) fn render_status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let theme_button = crate::themes::status_button(
            "thread-theme",
            move |req, _, cx| {
                let _ = weak.update(cx, |_, cx| cx.emit(ThreadViewEvent::OpenContextMenu(req)));
            },
            cx,
        );
        let preview_button = self
            .preview
            .then(|| crate::toolbar::preview_status_button("thread-preview", cx));
        let theme = cx.theme();
        let zoom_pct = AppZoom::percent(cx);
        let mark_count = self.marked.len();
        let mark_badge = if self.visual.is_some() {
            Some(format!("-- VISUAL -- {mark_count} marked (Esc ends range)"))
        } else if mark_count > 0 {
            Some(format!("{mark_count} marked (Esc clears)"))
        } else {
            None
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .px_3()
            .py_1()
            .bg(theme.secondary)
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .child(div().flex_shrink_0().child(format!(
                        "Message {}/{}",
                        self.focused_index + 1,
                        self.messages.len().max(1)
                    )))
                    .when_some(mark_badge, |el, badge| {
                        el.child("·").child(
                            div()
                                .flex_shrink_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.primary)
                                .child(badge),
                        )
                    })
                    // Like a browser, the hovered link takes the place of the rest.
                    .map(|el| match self.shown_link() {
                        Some(link) => el.child("·").child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(theme.link)
                                .child(link.to_string()),
                        ),
                        None => el.when_some(self.perf_text(cx), |el, text| {
                            el.child("·").child(div().min_w_0().truncate().child(text))
                        }),
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .flex_shrink_0()
                    .children(perf::meter_element(cx))
                    .when(zoom_pct != 100, |el| {
                        el.child(
                            div()
                                .id("thread-zoom-reset")
                                .px_1p5()
                                .rounded_sm()
                                .bg(theme.muted)
                                .text_color(theme.foreground)
                                .cursor_pointer()
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(keymap::ZoomReset), cx);
                                })
                                .child(format!("{zoom_pct}%")),
                        )
                    })
                    // Last, so it stays put when the zoom badge comes and goes.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            // A thread's own tab has no preview to toggle.
                            .child(theme_button)
                            .children(preview_button),
                    ),
            )
    }
}
