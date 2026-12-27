//! The status bar under the list: counts, search state and controls.

use crate::zoom::AppZoom;
use crate::{keymap, perf};
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use search::SearchStatus;

use super::*;

impl ThreadListView {
    pub(super) fn render_status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let theme_button = crate::themes::status_button(
            "list-theme",
            move |req, _, cx| {
                let _ = weak.update(cx, |_, cx| cx.emit(ThreadListEvent::OpenContextMenu(req)));
            },
            cx,
        );
        let preview_button = crate::toolbar::preview_status_button("list-preview", cx);
        let theme = cx.theme();
        let zoom_pct = AppZoom::percent(cx);
        let stale_count = self.stale_threads.len();
        let show_perf = perf::shown(cx);
        let first_page = |first_ms: &Option<f32>| match first_ms {
            Some(ms) if show_perf => format!(" · first page {ms:.0} ms"),
            _ => String::new(),
        };
        // Like notmuch-tauri: position · unread · marks, then the result count.
        let searching = matches!(self.status, SearchStatus::Searching { .. });
        let position = if self.threads.is_empty() {
            "0".to_string()
        } else {
            format!("{}/{}", self.selected_index + 1, self.threads.len())
        };
        let unread = self.unread_count.filter(|_| !searching);
        let (status_text, is_error) = match &self.status {
            SearchStatus::Searching { first_ms, .. } => {
                (format!("searching…{}", first_page(first_ms)), false)
            }
            SearchStatus::Done {
                count,
                elapsed_ms,
                first_ms,
                total_ms,
            } => {
                let active_count = count.saturating_sub(stale_count);
                let stale_suffix = if stale_count > 0 {
                    format!(" · {stale_count} no longer match ($ to drop)")
                } else {
                    String::new()
                };
                let timing = if show_perf {
                    format!(
                        "{} · all {total_ms:.0} ms (backend {elapsed_ms:.0})",
                        first_page(first_ms)
                    )
                } else {
                    format!(" ({elapsed_ms:.0} ms)")
                };
                (
                    format!(
                        "{active_count} thread{}{stale_suffix}{timing}",
                        if active_count == 1 { "" } else { "s" },
                    ),
                    false,
                )
            }
            SearchStatus::Error(msg) => (format!("Error: {msg}"), true),
        };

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
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground)
                            .child(format!("{position}{}", if searching { " ⋯" } else { "" })),
                    )
                    .when_some(unread, |el, n| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child("·"),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child(format!("{n} unread")),
                        )
                    })
                    .when_some(mark_badge, |el, badge| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child("·"),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.primary)
                                .child(badge),
                        )
                    })
                    .child(
                        div()
                            .ml_3()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(if is_error {
                                theme.danger
                            } else {
                                theme.muted_foreground
                            })
                            .child(status_text),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .flex_shrink_0()
                    .when(self.window_status, |el| {
                        el.children(perf::meter_element(cx))
                    })
                    .when(self.window_status && zoom_pct != 100, |el| {
                        el.child(
                            div()
                                .id("list-zoom-reset")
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
                    .when(self.window_status, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(theme_button)
                                .child(preview_button),
                        )
                    }),
            )
    }
}
