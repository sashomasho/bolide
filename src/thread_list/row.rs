//! Rendering one thread row (compact or stacked).

use crate::config::{AppConfig, DatePosition, RowSpacing, StatusIconsPosition};
use crate::dates;
use crate::icons::lucide_icon;
use crate::mail::notmuch_db::ThreadRow;
use crate::zoom::AppZoom;
use gpui_kit::component::{ActiveTheme, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use jiff::ZonedDateTime;

use super::*;

/// Height of a thread-list row stacked on `lines` lines beside the preview pane.
pub fn stacked_row_height(lines: u32, spacing: RowSpacing) -> Rems {
    rems(spacing.padding_rem() + lines as f32 * 1.375)
}

fn estimate_date_px(label: &str, bold: bool) -> f32 {
    let scale = if bold { 1.08 } else { 1.0 };
    let base: f32 = label
        .chars()
        .map(|c| match c {
            '0'..='9' => 7.7,
            '-' | ':' | '.' | ' ' => 4.4,
            'A'..='Z' => 8.6,
            'i' | 'l' | 't' | 'f' | 'r' => 4.8,
            _ => 7.2,
        })
        .sum();
    base * scale
}

impl ThreadListView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_row(
        row: &ThreadRow,
        ix: usize,
        selected: bool,
        list_focused: bool,
        marked: bool,
        any_marked: bool,
        stale: bool,
        list_rem: Option<f32>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let gone = row.tags.iter().any(|t| t == "deleted" || t == "spam");
        // The selection fades while focus is elsewhere (preview, query bar,
        // sidebar), so the bright one always marks where keys go.
        let selected_bg = if list_focused {
            theme.list_active
        } else {
            theme.list_active.opacity(0.45)
        };
        let row_bg = if selected {
            selected_bg
        } else if marked {
            theme.primary.opacity(0.16)
        } else if ix % 2 == 1 {
            theme.list_even
        } else {
            theme.background
        };
        let hover_bg = if selected {
            selected_bg
        } else if marked {
            theme.primary.opacity(0.24)
        } else {
            theme.list_hover
        };

        let weight = if row.unread {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        };
        let fg = if row.unread {
            theme.foreground
        } else {
            theme.muted_foreground
        };

        let cfg = AppConfig::global(cx);
        let zoom = AppZoom::factor(cx);
        let strike_thickness = px((2.0 * zoom).max(1.5));
        // Beside the preview pane the list is narrow: authors, subject and
        // tags stack on two or three lines instead of sharing one.
        let stacked = cfg.preview_pane;
        let lines = cfg.preview_row_lines;
        let row_height = if stacked {
            stacked_row_height(lines, cfg.preview_row_spacing)
        } else {
            rems(cfg.row_height_px as f32 / 16.0)
        };
        let row_separators = cfg.row_separators;
        let date_width_px = cfg.date_width_px;
        let date_w = rems(date_width_px as f32 / 16.0);
        let authors_w = rems(cfg.authors_width_px as f32 / 16.0);
        let date_label = dates::format_compact(
            row.newest_date,
            &ZonedDateTime::now(),
            cfg.relative_hours,
            cfg.time_format,
        );
        let stacked_date = stacked.then(|| date_label.clone());
        let date_overflows = estimate_date_px(&date_label, row.unread) > date_width_px as f32;
        let date_at_end = cfg.date_position == DatePosition::End;
        let row_group: SharedString = format!("thread-row-g-{ix}").into();

        let count_badge = if row.total > 1 {
            let label = if row.matched < row.total {
                format!("{}/{}", row.matched, row.total)
            } else {
                row.total.to_string()
            };
            let tip = format!("{} of {} messages match", row.matched, row.total);
            Some(
                div()
                    .id(("thread-count-badge", ix))
                    .min_w(rems(1.35))
                    .px_1p5()
                    .py_0p5()
                    .rounded_full()
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground)
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .line_height(rems(0.9))
                    .text_center()
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(label),
            )
        } else {
            None
        };

        let icon_pos = cfg.status_icons_position;
        let status_slots = cfg.resolve_status_slots(&row.tags);
        let status_icons = render_status_icons(
            "row-status-icon",
            ix,
            &status_slots,
            cfg,
            theme.muted_foreground,
            icon_pos == StatusIconsPosition::Fixed,
            icon_pos == StatusIconsPosition::End,
        );

        let all_tags: Vec<&str> = row
            .tags
            .iter()
            .map(String::as_str)
            .filter(|t| !cfg.is_tag_hidden(t))
            .collect();
        // Beside the preview with the tags on a line of their own, they get
        // the row's width; sharing a line with the subject, about half of it.
        // Elsewhere (or before the list is measured) a fixed count.
        let tag_budget = match list_rem {
            Some(width) if stacked => {
                let icons = if icon_pos == StatusIconsPosition::Fixed {
                    status_slots.len()
                } else {
                    status_slots.iter().filter(|s| s.is_some()).count()
                };
                let icons_rem = if icons == 0 {
                    0.0
                } else {
                    icons as f32 * 1.25 + 0.125
                };
                let mark_rem = if any_marked { 1.5 } else { 0.0 };
                // Row padding, the scrollbar's gutter and a margin for the estimate.
                let room = width - 1.5 - 1.0 - mark_rem - icons_rem;
                TagBudget::Width(if lines >= 3 { room } else { room * 0.5 })
            }
            _ => TagBudget::Count(6),
        };
        let shown = fit_tags(&all_tags, tag_budget, |t| cfg.pill_icon(t).is_some());
        let hidden_tags = &all_tags[shown..];
        let tag_strip = if all_tags.is_empty() {
            None
        } else {
            let mut strip = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .flex_shrink_0();
            for tag in &all_tags[..shown] {
                strip = strip.child(render_tag_chip(
                    "row-tag",
                    ix,
                    tag,
                    cfg,
                    theme.is_dark(),
                    theme.muted_foreground,
                ));
            }
            if !hidden_tags.is_empty() {
                strip = strip.child(render_more_tags("row-tag-more", ix, hidden_tags, cx));
            }
            Some(strip)
        };

        let date_cell = div()
            .relative()
            .w(date_w)
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .whitespace_nowrap()
                    .when(!date_overflows, |el| el.text_right())
                    .text_xs()
                    // Always muted, softer than the authors (bold still marks unread).
                    .text_color(theme.muted_foreground)
                    .child(date_label),
            )
            .when(date_overflows, |el| {
                let fade_normal = linear_gradient(
                    90.0,
                    linear_color_stop(row_bg.opacity(0.0), 0.0),
                    linear_color_stop(row_bg, 1.0),
                );
                let fade_hover = linear_gradient(
                    90.0,
                    linear_color_stop(hover_bg.opacity(0.0), 0.0),
                    linear_color_stop(hover_bg, 1.0),
                );
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(rems(1.25))
                        .bg(fade_normal)
                        .group_hover(row_group.clone(), move |s| s.bg(fade_hover)),
                )
            });

        let (leading_icons, trailing_icons) = match icon_pos {
            StatusIconsPosition::End => (None, status_icons),
            StatusIconsPosition::BeforeTags | StatusIconsPosition::Fixed => (status_icons, None),
        };
        let meta_strip = if leading_icons.is_some() || tag_strip.is_some() {
            Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .flex_shrink_0()
                    .when_some(leading_icons, |el, icons| el.child(icons))
                    .when_some(tag_strip, |el, tags| el.child(tags)),
            )
        } else {
            None
        };

        let mark_box = any_marked.then(|| {
            div()
                .id(("row-mark-box", ix))
                .w_4()
                .h_4()
                .flex_shrink_0()
                .rounded_sm()
                .border_1()
                .border_color(if marked { theme.primary } else { theme.border })
                .bg(if marked {
                    theme.primary
                } else {
                    transparent_black()
                })
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus_handle, cx);
                        this.toggle_mark_at(ix, false, cx);
                    }),
                )
                .when(marked, |el| {
                    el.child(
                        lucide_icon("check")
                            .size_3()
                            .text_color(theme.primary_foreground),
                    )
                })
        });

        let (date_first, date_last) = if date_at_end {
            (None, Some(date_cell))
        } else {
            (Some(date_cell), None)
        };

        let strike = move |mut el: Div| {
            if gone {
                el.text_style().strikethrough = Some(StrikethroughStyle {
                    thickness: strike_thickness,
                    ..Default::default()
                });
            }
            el
        };

        // Dim the row's contents (keeping the selection highlight/left bar crisp)
        // when the thread no longer matches the active query.
        let content = if let Some(date_label) = stacked_date {
            let authors_line = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    strike(div().flex_1().min_w_0().truncate().text_color(fg))
                        .child(row.authors.clone()),
                )
                .when_some(count_badge, |el, badge| el.child(badge.flex_shrink_0()))
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(date_label),
                );
            let subject = strike(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.foreground),
            )
            .child(row.subject.clone());
            let meta = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .flex_shrink_0()
                .overflow_hidden()
                .when_some(meta_strip, |el, meta| el.child(meta))
                .when_some(trailing_icons, |el, icons| el.child(icons));
            let column = if lines >= 3 {
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(authors_line)
                    .child(div().flex().flex_row().child(subject))
                    .child(meta.h(rems(1.25)))
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(authors_line)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(subject)
                            .child(meta),
                    )
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .font_weight(weight)
                .when(stale || gone, |el| {
                    el.opacity(if gone { 0.45 } else { 0.4 })
                })
                .when_some(mark_box, |el, box_el| el.child(box_el))
                .child(column)
        } else {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .font_weight(weight)
                .when(stale || gone, |el| {
                    el.opacity(if gone { 0.45 } else { 0.4 })
                })
                .when_some(mark_box, |el, box_el| el.child(box_el))
                .when_some(date_first, |el, date| el.child(date))
                .child(
                    div()
                        .w(authors_w)
                        .flex_shrink_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(fg)
                                .when(gone, |mut el| {
                                    el.text_style().strikethrough = Some(StrikethroughStyle {
                                        thickness: strike_thickness,
                                        ..Default::default()
                                    });
                                    el
                                })
                                .child(row.authors.clone()),
                        )
                        .when_some(count_badge, |el, badge| el.child(badge.flex_shrink_0())),
                )
                .when_some(meta_strip, |el, meta| el.child(meta))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.foreground)
                        .when(gone, |mut el| {
                            el.text_style().strikethrough = Some(StrikethroughStyle {
                                thickness: strike_thickness,
                                ..Default::default()
                            });
                            el
                        })
                        .child(row.subject.clone()),
                )
                .when_some(trailing_icons, |el, icons| el.child(icons))
                .when_some(date_last, |el, date| el.child(date))
        };

        div()
            .id(("thread-row", ix))
            .group(row_group)
            .h(row_height)
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .px_3()
            .bg(row_bg)
            .when(row_separators, |el| {
                el.border_b_1().border_color(theme.border.opacity(0.45))
            })
            .hover(move |s| s.bg(hover_bg))
            .cursor_pointer()
            .text_sm()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    if event.modifiers.control || event.modifiers.platform {
                        this.visual = None;
                        this.toggle_mark_at(ix, false, cx);
                        this.select_index(ix, cx);
                    } else if event.modifiers.shift {
                        let anchor = this.selected_index;
                        let base = this.marked.clone();
                        this.visual = None;
                        this.mark_range(anchor, ix, &base);
                        this.select_index(ix, cx);
                    } else {
                        this.select_index(ix, cx);
                        if event.click_count >= 2 {
                            this.open_thread_at(ix, true, cx);
                        }
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus_handle, cx);
                    this.open_row_menu(ix, event.position, window, cx);
                }),
            )
            .child(content)
    }
}
