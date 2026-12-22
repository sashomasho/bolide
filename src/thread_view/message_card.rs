//! Rendering one message card (header, banners, events and body).

use crate::config::{AppConfig, RecipientForm};
use crate::dates;
use crate::event_card::{self, CardActions};
use crate::icons::lucide_icon;
use crate::recipients::{Recipient, Recipients, chips_that_fit};
use crate::subject::subject_changed;
use crate::thread_list::{
    TagBudget, fit_tags, render_more_tags, render_status_icons, render_tag_chip, text_em,
};
use crate::toolbar::{self};
use gpui_kit::component::{ActiveTheme, Sizable, button::Button, text::TextView, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use jiff::ZonedDateTime;

use super::*;

impl ThreadView {
    /// Open or close an event card's attendee list or description.
    fn toggle_event_part(
        &mut self,
        ix: usize,
        ev_ix: usize,
        description: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(Some(Ok(loaded))) = self.messages.get_mut(ix).map(|s| s.loaded.as_mut()) else {
            return;
        };
        let Some(entry) = loaded.events.get_mut(ev_ix) else {
            return;
        };
        if description {
            entry.show_description = !entry.show_description;
        } else {
            entry.show_people = !entry.show_people;
        }
        self.list_state.remeasure_items(ix..ix + 1);
        cx.notify();
    }

    pub(super) fn render_message_card(
        &self,
        ix: usize,
        view: &Entity<Self>,
        window: &mut Window,
        cx: &App,
    ) -> AnyElement {
        let slot = &self.messages[ix];
        let theme = cx.theme();
        let focused = ix == self.focused_index;
        // The focused card's border fades while focus is outside this view.
        let view_focused = self.focus_handle.contains_focused(window, cx);
        let marked = self.marked.contains(&slot.meta.id);
        let any_marked = !self.marked.is_empty();
        let indent_rems = (slot.meta.depth.min(5) as f32) * 1.0;

        let chevron = if slot.expanded { "▾" } else { "▸" };
        let from_weight = if slot.meta.unread {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        };

        let cfg = AppConfig::global(cx);
        let mut tags_el = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0();
        if let Some(status_icons) = render_status_icons(
            "msg-status-icon",
            ix,
            &slot.meta.tags,
            cfg,
            theme.muted_foreground,
            false,
            false,
        ) {
            tags_el = tags_el.child(status_icons);
        }
        let date_label = dates::format_exact(
            slot.meta.date,
            ZonedDateTime::now().time_zone(),
            cfg.time_format,
        );
        let can_toggle =
            slot.expanded && matches!(&slot.loaded, Some(Ok(loaded)) if loaded.can_toggle());
        // The tags get what the header row leaves once the sender keeps a
        // few words and the toggle and date have their room; what doesn't
        // fit goes into a "+N" badge. When that row is too narrow for more
        // than a tag or two, the toggle and tags move to a second line under
        // the sender, where they have the card's width. Before the view is
        // measured, one line and four tags.
        let all_tags: Vec<&String> = slot
            .meta
            .tags
            .iter()
            .filter(|t| !cfg.is_tag_hidden(t))
            .collect();
        let is_icon = |t: &str| cfg.pill_icon(t).is_some();
        let mark_rem = if any_marked { 1.5 } else { 0.0 };
        // The sender's start: list and card padding, the card's border,
        // the thread indent, the mark box and the chevron.
        let lead_rem = 1.0 + 0.85 + indent_rems + mark_rem + 1.4;
        let (two_lines, shown) = match toolbar::to_rems(self.toolbar_width.get(), window) {
            Some(width) => {
                let icons = cfg
                    .resolve_status_slots(&slot.meta.tags)
                    .iter()
                    .filter(|s| s.is_some())
                    .count();
                let icons_rem = if icons == 0 { 0.0 } else { icons as f32 * 1.25 };
                let toggle_rem = if can_toggle {
                    text_em("Show Plain Text") * 0.75 + 1.75
                } else {
                    0.0
                };
                let date_rem = text_em(&date_label) * 0.75 + 0.5;
                // The row's other edge: card padding and border, list
                // padding and the scrollbar.
                let room = width - lead_rem - 1.0 - 0.85 - 1.0;
                let one_line = room - 6.0 - 0.75 - date_rem - toggle_rem - icons_rem;
                let fits = fit_tags(&all_tags, TagBudget::Width(one_line), is_icon);
                if one_line < 0.0 || (fits < all_tags.len() && one_line < 10.0) {
                    let second = room - toggle_rem - icons_rem;
                    (true, fit_tags(&all_tags, TagBudget::Width(second), is_icon))
                } else {
                    (false, fits)
                }
            }
            None => (false, fit_tags(&all_tags, TagBudget::Count(4), is_icon)),
        };
        for tag in &all_tags[..shown] {
            tags_el = tags_el.child(render_tag_chip(
                "msg-tag",
                ix,
                tag,
                cfg,
                theme.is_dark(),
                theme.muted_foreground,
            ));
        }
        if shown < all_tags.len() {
            let hidden: Vec<String> = all_tags[shown..].iter().map(|t| t.to_string()).collect();
            tags_el = tags_el.child(render_more_tags("msg-tag-more", ix, &hidden, cx));
        }
        let has_tag_line = !all_tags.is_empty()
            || cfg
                .resolve_status_slots(&slot.meta.tags)
                .iter()
                .any(|s| s.is_some());

        // Per-message HTML (Blitz) <-> Plain Text (TextView) toggle when both parts exist.
        let renderer_toggle: Option<AnyElement> = if slot.expanded {
            if let Some(Ok(loaded)) = &slot.loaded {
                if loaded.can_toggle() {
                    let label = if loaded.show_text {
                        "Show HTML"
                    } else {
                        "Show Plain Text"
                    };
                    Some(
                        Button::new(("msg-renderer-toggle", ix))
                            .xsmall()
                            .outline()
                            .label(label)
                            .on_click(window.listener_for(view, move |this, _, _, cx| {
                                this.toggle_message_renderer(ix, cx);
                            }))
                            .into_any_element(),
                    )
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let mark_box = any_marked.then(|| {
            div()
                .id(("msg-mark-box", ix))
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
                    window.listener_for(view, move |this, _, window, cx| {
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

        let header_bg = if marked {
            theme.primary.opacity(0.16)
        } else if slot.expanded {
            theme.muted
        } else {
            theme.secondary
        };

        let sender = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .min_w_0()
            .flex_1()
            .when_some(mark_box, |el, box_el| el.child(box_el))
            .child(
                div()
                    .w(rems(0.9))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(chevron),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_sm()
                    .font_weight(from_weight)
                    .truncate()
                    .child(slot.meta.from.clone()),
            );
        let toggle = renderer_toggle.map(|btn| {
            div()
                .flex_shrink_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(btn)
        });
        let date = div()
            .flex_shrink_0()
            .whitespace_nowrap()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(date_label);
        let header = div()
            .id(("msg-header", ix))
            .flex()
            .when(two_lines, |el| el.flex_col().gap_1p5())
            .when(!two_lines, |el| {
                el.flex_row().items_center().justify_between().gap_3()
            })
            .px_3()
            .py_2()
            .bg(header_bg)
            .hover(|s| {
                s.bg(if marked {
                    theme.primary.opacity(0.24)
                } else {
                    theme.list_hover
                })
            })
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Right,
                window.listener_for(view, move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus_handle, cx);
                    this.open_message_menu(ix, event.position, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                window.listener_for(view, move |this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    if event.modifiers.control || event.modifiers.platform {
                        this.visual = None;
                        this.toggle_mark_at(ix, false, cx);
                        this.set_focus(ix, false, cx);
                    } else if event.modifiers.shift {
                        let anchor = this.focused_index;
                        let base = this.marked.clone();
                        this.visual = None;
                        this.mark_range(anchor, ix, &base);
                        this.set_focus(ix, false, cx);
                    } else {
                        this.toggle_message(ix, window, cx);
                    }
                }),
            )
            .map(|el| {
                if two_lines {
                    el.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(sender)
                            .child(date),
                    )
                    .when(toggle.is_some() || has_tag_line, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                // Under the sender, past the chevron.
                                .pl(rems(mark_rem + 1.4))
                                .when_some(toggle, |el, t| el.child(t))
                                .child(tags_el),
                        )
                    })
                } else {
                    el.child(sender).child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .flex_shrink_0()
                            .when_some(toggle, |el, t| el.child(t))
                            .child(tags_el)
                            .child(date),
                    )
                }
            });

        let mut card = div()
            .w_full()
            .flex()
            .flex_col()
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(if focused && view_focused {
                theme.list_active_border
            } else if focused {
                theme.list_active_border.opacity(0.4)
            } else if marked {
                theme.primary
            } else {
                theme.border
            })
            .bg(theme.background)
            .child({
                let card_top = slot.card_top.clone();
                canvas(
                    move |bounds, _, _| card_top.set(f32::from(bounds.origin.y)),
                    |_, _, _, _| {},
                )
                .w_full()
                .h_0()
            })
            .child(header);

        if slot.expanded {
            let meta_panel: AnyElement = if slot.show_headers {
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
                                    .child(
                                        div()
                                            .id(("msg-copy-headers", ix))
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .hover(|s| {
                                                s.bg(theme.list_hover).text_color(theme.foreground)
                                            })
                                            .cursor_pointer()
                                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                                cx.stop_propagation();
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    raw_copy_text.clone(),
                                                ));
                                            })
                                            .child("Copy all"),
                                    )
                                    .child(
                                        div()
                                            .id(("msg-hide-headers", ix))
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .hover(|s| {
                                                s.bg(theme.list_hover).text_color(theme.foreground)
                                            })
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                window.listener_for(view, move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.toggle_headers_at(ix, cx);
                                                }),
                                            )
                                            .child("Hide headers (.)"),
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
                            div()
                                .w_full()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(TextView::new(&state).scrollable(false).selectable(true)),
                        )
                    })
                    .into_any_element()
            } else {
                let wide = slot.wide_recipients;
                let has_to = !slot.meta.to.is_empty();
                let has_cc = !slot.meta.cc.is_empty();
                // Always shown (the toolbar title may be cut short); accented
                // when it says something the thread's doesn't.
                let own_subject = shown_subject(slot);
                let subject_is_new = subject_changed(own_subject, &self.subject);
                let own_subject = if own_subject.trim().is_empty() {
                    "(no subject)".to_string()
                } else {
                    own_subject.to_string()
                };
                let recipients = slot.recipients.clone();
                // Picking yourself out only helps among others.
                let accent_mine = recipients.to.len() + recipients.cc.len() > 1;
                let full_form = cfg.recipient_form == RecipientForm::Full;
                let copy_listener = |text: String, what: String| {
                    window.listener_for(view, move |_, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        cx.emit(ThreadViewEvent::Toast(format!("Copied {what}"), false));
                    })
                };
                // A chip per person with the address on hover and a copy icon.
                // Wide (`,`): wrapped, then "Copy all"; else one line, cut
                // off, a click opening the wide one.
                // Collapsed: as many whole chips as the line holds, then "+N".
                let rem = f32::from(window.rem_size());
                let text_px = px(0.75 * rem);
                let measure = |text: &str, weight: FontWeight| -> f32 {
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
                };
                let avail = slot.rcpt_width.get();
                let shown_count = |label: &str, list: &[Recipient]| -> usize {
                    if wide || avail <= 0.0 {
                        return list.len();
                    }
                    // Paddings, gaps and the dot box, in rems (see the chips below).
                    let label_w = measure(&format!("{label}:"), FontWeight::NORMAL) + 0.125 * rem;
                    let widths: Vec<f32> = list
                        .iter()
                        .map(|p| {
                            let text = if full_form { p.full() } else { p.label.clone() };
                            let weight = if p.mine && accent_mine {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            };
                            measure(&text, weight) + 1.25 * rem
                        })
                        .collect();
                    let badge =
                        |n: usize| measure(&format!("+{n}"), FontWeight::NORMAL) + 0.75 * rem;
                    // A little slack for rounding.
                    chips_that_fit(label_w, &widths, badge, avail - 2.0)
                };
                let chip_row = |id_tag: &'static str, label: &'static str, list: &[Recipient]| {
                    let shown = shown_count(label, list);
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
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .child(if full_form { p.full() } else { p.label.clone() })
                                .child(
                                    // A dot after each name (none after the last),
                                    // the copy icon in its place on hover: the
                                    // same box, so nothing moves.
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
                                    Tooltip::new(format!("{more} more: show all (,)"))
                                        .build(window, cx)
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
                                    Tooltip::new(format!(
                                        "Copy all {label} as \"Name <address>, …\""
                                    ))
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
                                // The rows' width, for `shown_count` on the next frame.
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
                                el.child(chip_row("msg-to", "To", &recipients.to))
                            })
                            .when(has_cc, |el| {
                                el.child(chip_row("msg-cc", "Cc", &recipients.cc))
                            })
                            .child(
                                div()
                                    .flex()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(div().flex_shrink_0().child("Subject:\u{a0}"))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .when(!wide, |el| el.truncate())
                                            .when(subject_is_new, |el| {
                                                // Primary is a fill color; link is
                                                // the readable one for text.
                                                el.text_color(theme.link)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                            })
                                            .child(own_subject),
                                    ),
                            ),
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
            };

            card = card.child(meta_panel);

            if let Some(Ok(loaded)) = &slot.loaded {
                let now = ZonedDateTime::now();
                for (ev_ix, entry) in loaded.events.iter().enumerate() {
                    let toggle = |description: bool| {
                        Box::new(window.listener_for(view, move |this, _, _, cx| {
                            this.toggle_event_part(ix, ev_ix, description, cx);
                        }))
                            as Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>
                    };
                    let actions = CardActions {
                        toggle_people: toggle(false),
                        toggle_description: toggle(true),
                    };
                    card = card.child(event_card::render(
                        entry,
                        ix * 64 + ev_ix,
                        actions,
                        &now,
                        cfg.time_format,
                        cx,
                    ));
                }
            }

            // Records how far the body starts below the card top (see `card_top`
            // canvas above the header), for find-in-thread scrolling.
            let card_top = slot.card_top.clone();
            let body_offset = slot.body_offset.clone();
            card = card.child(
                canvas(
                    move |bounds, _, _| {
                        body_offset.set(Some(f32::from(bounds.origin.y) - card_top.get()));
                    },
                    |_, _, _, _| {},
                )
                .w_full()
                .h_0(),
            );

            let body: AnyElement = match &slot.loaded {
                Some(Ok(loaded)) => {
                    if !loaded.show_text {
                        if let Some(blitz) = &loaded.blitz {
                            div()
                                .w_full()
                                .border_t_1()
                                .border_color(theme.border)
                                .child(blitz.clone())
                                .into_any_element()
                        } else if let Some(text_state) = &loaded.text_state {
                            self.render_plain_body(
                                ix,
                                loaded,
                                text_state,
                                theme.border,
                                theme.foreground,
                            )
                        } else {
                            Self::render_empty_body(theme.border, theme.muted_foreground)
                        }
                    } else if let Some(text_state) = &loaded.text_state {
                        self.render_plain_body(
                            ix,
                            loaded,
                            text_state,
                            theme.border,
                            theme.foreground,
                        )
                    } else if let Some(blitz) = &loaded.blitz {
                        div()
                            .w_full()
                            .border_t_1()
                            .border_color(theme.border)
                            .child(blitz.clone())
                            .into_any_element()
                    } else {
                        Self::render_empty_body(theme.border, theme.muted_foreground)
                    }
                }
                Some(Err(err)) => div()
                    .p_4()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_sm()
                    .text_color(theme.danger)
                    .child(err.clone())
                    .into_any_element(),
                None => div()
                    .p_4()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Loading message…")
                    .into_any_element(),
            };
            // Crypto: what was decrypted or checked, then the body, or the
            // Decrypt panel in its place (before the parts in the clear when
            // only part of the message is encrypted).
            if let Some(Ok(loaded)) = &slot.loaded {
                for banner in Self::crypto_banners(ix, loaded, cx) {
                    card = card.child(banner);
                }
                if loaded.encrypted {
                    card = card.child(Self::render_encrypted_panel(
                        ix,
                        slot,
                        loaded,
                        view.clone(),
                        window,
                        cx,
                    ));
                }
            }
            let body_hidden =
                matches!(&slot.loaded, Some(Ok(l)) if l.encrypted && !l.partly_encrypted);
            if !body_hidden {
                card = card.child(body);
            }
            if let Some(Ok(loaded)) = &slot.loaded {
                for (fx, f) in loaded.filtered.iter().enumerate() {
                    card = card.child(Self::render_filtered_part(ix, fx, f, cx));
                }
                if !loaded.attachments.is_empty() {
                    let thumbs = match &loaded.thumbs {
                        Thumbs::Ready(map) if cfg.attachment_thumbnails => Some(map),
                        _ => None,
                    };
                    card = card.child(self.render_message_attachments(
                        ix,
                        &slot.meta.path,
                        &loaded.attachments,
                        thumbs,
                        view,
                        window,
                        cx,
                    ));
                }
            }
        }

        div()
            .w_full()
            .pl(rems(indent_rems))
            .child(card)
            .into_any_element()
    }
}
