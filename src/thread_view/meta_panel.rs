//! The panel under an expanded card's header: To/Cc chips and the subject,
//! or all the message's headers (`.`).

use crate::config::{AppConfig, RecipientForm};
use crate::icons::lucide_icon;
use crate::mail::recipients::{Recipient, Recipients, chips_that_fit};
use crate::mail::subject::subject_changed;
use gpui_kit::component::{ActiveTheme, text::TextView, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;

use super::*;

/// What every To/Cc chip row of one card shares.
struct ChipRowCtx<'a> {
    ix: usize,
    /// Wrapped rows with every person (`,`), else one cut-off line each.
    wide: bool,
    /// Show "Name <address>" rather than the short label.
    full_form: bool,
    /// Accent the user's own addresses (only among others).
    accent_mine: bool,
    /// The rows' width at the last paint, 0 before.
    avail: f32,
    view: &'a Entity<ThreadView>,
}

impl ThreadView {
    /// All RFC 5322 headers of the message as selectable text, with
    /// "Copy all" and "Hide headers" buttons.
    pub(super) fn render_headers_panel(
        &self,
        ix: usize,
        view: &Entity<Self>,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        let slot = &self.messages[ix];
        let theme = cx.theme();
        let (header_count, raw_copy_text) = match &slot.loaded {
            Some(Ok(loaded)) => {
                let raw = loaded
                    .headers
                    .iter()
                    .map(|h| format!("{}: {}", h.name, h.raw))
                    .collect::<Vec<_>>()
                    .join("\n");
                (loaded.headers.len(), raw)
            }
            _ => (0, String::new()),
        };
        let headers_state = slot.headers_panel.as_ref().map(|p| p.state.clone());
        // Shown instead of the headers when there are none to show.
        let headers_note = match &slot.loaded {
            _ if headers_state.is_some() => None,
            Some(Err(_)) => Some("Headers unavailable: the message failed to load"),
            _ => Some("Loading headers…"),
        };
        let link_button = |id: &'static str, label: &'static str| {
            div()
                .id((id, ix))
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .text_xs()
                .text_color(theme.muted_foreground)
                .hover(|s| s.bg(theme.list_hover).text_color(theme.foreground))
                .cursor_pointer()
                .child(label)
        };
        div()
            .w_full()
            .px_3()
            .py_2()
            .bg(theme.secondary)
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .pb_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(format!("All headers ({header_count})")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(link_button("msg-copy-headers", "Copy all").on_mouse_down(
                                MouseButton::Left,
                                move |_, _, cx| {
                                    cx.stop_propagation();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        raw_copy_text.clone(),
                                    ));
                                },
                            ))
                            .child(
                                link_button("msg-hide-headers", "Hide headers (.)").on_mouse_down(
                                    MouseButton::Left,
                                    window.listener_for(view, move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_headers_at(ix, cx);
                                    }),
                                ),
                            ),
                    ),
            )
            .when_some(headers_note, |el, note| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(note),
                )
            })
            .when_some(headers_state, |el, state| {
                el.child(
                    Self::with_copy_menu(div(), view)
                        .w_full()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(TextView::new(&state).scrollable(false).selectable(true)),
                )
            })
            .into_any_element()
    }

    /// To and Cc as rows of chips, the message's own subject, and the
    /// "To/Cc" and "Headers" toggles.
    pub(super) fn render_recipients_panel(
        &self,
        ix: usize,
        header_bg: Hsla,
        view: &Entity<Self>,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        let slot = &self.messages[ix];
        let theme = cx.theme();
        let wide = slot.wide_recipients;
        let has_to = !slot.meta.to.is_empty();
        let has_cc = !slot.meta.cc.is_empty();
        let recipients = slot.recipients.clone();
        let rows = ChipRowCtx {
            ix,
            wide,
            full_form: AppConfig::global(cx).recipient_form == RecipientForm::Full,
            // Picking yourself out only helps among others.
            accent_mine: recipients.to.len() + recipients.cc.len() > 1,
            avail: slot.rcpt_width.get(),
            view,
        };

        div()
            .w_full()
            .px_3()
            .py_1p5()
            .bg(header_bg)
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .flex_row()
            .items_start()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .relative()
                    .when(!wide, |el| {
                        // The rows' width, for `shown_chip_count` on the next frame.
                        let width = slot.rcpt_width.clone();
                        el.child(
                            canvas(
                                move |bounds, window, _| {
                                    let w = f32::from(bounds.size.width);
                                    if (width.get() - w).abs() > 0.5 {
                                        width.set(w);
                                        window.on_next_frame(|window, _| window.refresh());
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .w_full()
                            .h_0(),
                        )
                    })
                    .when(has_to, |el| {
                        el.child(Self::render_chip_row(
                            &rows,
                            "msg-to",
                            "To",
                            &recipients.to,
                            window,
                            cx,
                        ))
                    })
                    .when(has_cc, |el| {
                        el.child(Self::render_chip_row(
                            &rows,
                            "msg-cc",
                            "Cc",
                            &recipients.cc,
                            window,
                            cx,
                        ))
                    })
                    .child(self.render_subject_row(ix, cx)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .when(has_to || has_cc, |el| {
                        el.child(
                            div()
                                .id(("msg-toggle-rcpt-btn", ix))
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .when(wide, |d| {
                                    d.bg(theme.primary).text_color(theme.primary_foreground)
                                })
                                .when(!wide, |d| {
                                    d.text_color(theme.muted_foreground).hover(|s| {
                                        s.bg(theme.list_hover).text_color(theme.foreground)
                                    })
                                })
                                .tooltip(|window, cx| {
                                    Tooltip::new("Toggle full To/Cc recipients (,)")
                                        .build(window, cx)
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    window.listener_for(view, move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_recipients_at(ix, cx);
                                    }),
                                )
                                .child(if wide { "Less" } else { "To/Cc" }),
                        )
                    })
                    .child(
                        div()
                            .id(("msg-toggle-hdrs-btn", ix))
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.list_hover).text_color(theme.foreground))
                            .cursor_pointer()
                            .tooltip(|window, cx| {
                                Tooltip::new("Show all headers (.)").build(window, cx)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                window.listener_for(view, move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_headers_at(ix, cx);
                                }),
                            )
                            .child("Headers"),
                    ),
            )
            .into_any_element()
    }

    /// The message's own subject. Always shown (the toolbar title may be cut
    /// short); accented when it says something the thread's doesn't.
    fn render_subject_row(&self, ix: usize, cx: &App) -> impl IntoElement {
        let slot = &self.messages[ix];
        let theme = cx.theme();
        let own_subject = shown_subject(slot);
        let subject_is_new = subject_changed(own_subject, &self.subject);
        let own_subject = if own_subject.trim().is_empty() {
            "(no subject)".to_string()
        } else {
            own_subject.to_string()
        };
        div()
            .flex()
            .min_w_0()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().flex_shrink_0().child("Subject:\u{a0}"))
            .child(
                div()
                    .min_w_0()
                    .when(!slot.wide_recipients, |el| el.truncate())
                    .when(subject_is_new, |el| {
                        // Primary is a fill color; link is the readable one
                        // for text.
                        el.text_color(theme.link).font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(own_subject),
            )
    }

    /// One "To:" or "Cc:" row: a chip per person with the address on hover
    /// and a copy icon. Wide (`,`): wrapped, then "Copy all"; else one line,
    /// cut off, a click opening the wide one. Collapsed: as many whole chips
    /// as the line holds, then "+N".
    fn render_chip_row(
        rows: &ChipRowCtx,
        id_tag: &'static str,
        label: &'static str,
        list: &[Recipient],
        window: &Window,
        cx: &App,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let ChipRowCtx {
            ix,
            wide,
            full_form,
            accent_mine,
            view,
            ..
        } = *rows;
        let copy_listener = |text: String, what: String| {
            window.listener_for(view, move |_, _: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                cx.emit(ThreadViewEvent::Toast(format!("Copied {what}"), false));
            })
        };
        let shown = Self::shown_chip_count(rows, label, list, window, cx);
        let mut row = div()
            .id((id_tag, ix))
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .text_xs()
            .map(|d| {
                if wide {
                    d.flex_wrap()
                } else {
                    d.overflow_hidden()
                        .cursor_pointer()
                        .tooltip(|window, cx| {
                            Tooltip::new("Show full recipients (,)").build(window, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            window.listener_for(view, move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_recipients_at(ix, cx);
                            }),
                        )
                }
            })
            .child(
                div()
                    .flex_shrink_0()
                    .mr_0p5()
                    .text_color(theme.muted_foreground)
                    .child(format!("{label}:")),
            );
        for (i, p) in list.iter().take(shown).enumerate() {
            let group = SharedString::from(format!("{id_tag}-{ix}-{i}"));
            let tip = if p.mine {
                format!("{} (you)", p.mailbox())
            } else {
                p.mailbox()
            };
            row = row.child(
                div()
                    .id(("rcpt", i))
                    .group(group.clone())
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .pl_1()
                    .rounded_sm()
                    .hover(|s| s.bg(theme.list_hover))
                    .map(|d| {
                        if p.mine && accent_mine {
                            d.text_color(theme.link).font_weight(FontWeight::SEMIBOLD)
                        } else {
                            d.text_color(theme.foreground)
                        }
                    })
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(if full_form { p.full() } else { p.label.clone() })
                    .child(
                        // A dot after each name (none after the last), the
                        // copy icon in its place on hover: the same box, so
                        // nothing moves.
                        div()
                            .id(("rcpt-copy", i))
                            .relative()
                            .size_3()
                            .flex_shrink_0()
                            .cursor_pointer()
                            .tooltip(|window, cx| {
                                Tooltip::new("Copy the address").build(window, cx)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                copy_listener(p.address.clone(), p.address.clone()),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(theme.muted_foreground)
                                    .when(i + 1 == shown, |d| d.opacity(0.))
                                    .group_hover(group.clone(), |s| s.opacity(0.))
                                    .child("\u{2022}"),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .opacity(0.)
                                    .group_hover(group, |s| s.opacity(1.))
                                    .child(
                                        lucide_icon("copy")
                                            .size_3()
                                            .text_color(theme.muted_foreground),
                                    ),
                            ),
                    ),
            );
        }
        if shown < list.len() {
            let more = list.len() - shown;
            row = row.child(
                div()
                    .id("rcpt-more")
                    .flex_shrink_0()
                    .ml_1()
                    .px_1()
                    .rounded_sm()
                    .bg(theme.secondary)
                    .text_color(theme.muted_foreground)
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("{more} more: show all (,)")).build(window, cx)
                    })
                    .child(format!("+{more}")),
            );
        }
        if wide && list.len() > 1 {
            let what = format!("{} {label} addresses", list.len());
            row = row.child(
                div()
                    .id("rcpt-copy-all")
                    .ml_1()
                    .px_1()
                    .rounded_sm()
                    .text_color(theme.muted_foreground)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover).text_color(theme.foreground))
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("Copy all {label} as \"Name <address>, …\""))
                            .build(window, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        copy_listener(Recipients::joined(list), what),
                    )
                    .child("Copy all"),
            );
        }
        row
    }

    /// How many of `list`'s chips a collapsed row shows: all when wide or
    /// not measured yet, else as many whole chips as fit with a "+N" badge.
    fn shown_chip_count(
        rows: &ChipRowCtx,
        label: &str,
        list: &[Recipient],
        window: &Window,
        cx: &App,
    ) -> usize {
        if rows.wide || rows.avail <= 0.0 {
            return list.len();
        }
        let rem = f32::from(window.rem_size());
        let measure = |text: &str, weight: FontWeight| measure_text_xs(text, weight, window, cx);
        // Paddings, gaps and the dot box, in rems (see `render_chip_row`).
        let label_w = measure(&format!("{label}:"), FontWeight::NORMAL) + 0.125 * rem;
        let widths: Vec<f32> = list
            .iter()
            .map(|p| {
                let text = if rows.full_form {
                    p.full()
                } else {
                    p.label.clone()
                };
                let weight = if p.mine && rows.accent_mine {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                };
                measure(&text, weight) + 1.25 * rem
            })
            .collect();
        let badge = |n: usize| measure(&format!("+{n}"), FontWeight::NORMAL) + 0.75 * rem;
        // A little slack for rounding.
        chips_that_fit(label_w, &widths, badge, rows.avail - 2.0)
    }
}

/// Width in pixels of `text` set in the UI font at `text_xs` size.
fn measure_text_xs(text: &str, weight: FontWeight, window: &Window, cx: &App) -> f32 {
    let theme = cx.theme();
    let text_px = px(0.75 * f32::from(window.rem_size()));
    let run = TextRun {
        len: text.len(),
        font: Font {
            weight,
            ..font(theme.font_family.clone())
        },
        color: theme.foreground,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(
        SharedString::from(text.to_string()),
        text_px,
        &[run],
        None,
    );
    f32::from(line.width())
}
