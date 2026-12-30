//! Rendering one message card (header, banners, events and body).

use crate::config::AppConfig;
use crate::dates;
use crate::event_card::{self, CardActions};
use crate::icons::lucide_icon;
use crate::thread_list::{
    TagBudget, fit_tags, render_more_tags, render_status_icons, render_tag_chip, text_em,
};
use crate::toolbar;
use gpui_kit::component::{ActiveTheme, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use jiff::ZonedDateTime;

use super::*;

/// The message as HTML, as its text part, and as text converted from HTML.
pub(super) const HTML_ICON: &str = "code-xml";
pub(super) const TEXT_ICON: &str = "text-align-start";
pub(super) const CONVERTED_ICON: &str = "remove-formatting";

/// The header row's tags, and how the row is laid out to fit them.
struct CardTags {
    /// Status icons, the tag chips that fit, and a "+N" badge for the rest.
    el: Div,
    /// The toggle and tags go on a second line under the sender.
    two_lines: bool,
    /// There is something to show on the tag line (tags or status icons).
    any: bool,
}

/// How far a reply `depth` levels down is indented: in small steps, so that
/// long exchanges keep their shape, up to a limit that leaves room for the text.
fn thread_indent_rems(depth: usize) -> f32 {
    depth.min(12) as f32 * 0.7
}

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
        let indent_rems = thread_indent_rems(slot.meta.depth);
        let header_bg = self.card_header_bg(ix, cx);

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
            .child(self.render_card_header(ix, header_bg, view, window, cx));

        if slot.expanded {
            card = card
                .child(if slot.show_headers {
                    self.render_headers_panel(ix, view, window, cx)
                } else {
                    self.render_recipients_panel(ix, header_bg, view, window, cx)
                })
                .children(self.render_event_cards(ix, view, window, cx))
                .child({
                    // Records how far the body starts below the card top (see
                    // `card_top` canvas above the header), for find-in-thread
                    // scrolling.
                    let card_top = slot.card_top.clone();
                    let body_offset = slot.body_offset.clone();
                    canvas(
                        move |bounds, _, _| {
                            body_offset.set(Some(f32::from(bounds.origin.y) - card_top.get()));
                        },
                        |_, _, _, _| {},
                    )
                    .w_full()
                    .h_0()
                })
                .children(self.render_card_content(ix, view, window, cx));
        }

        div()
            .w_full()
            .pl(rems(indent_rems))
            .child(card)
            .into_any_element()
    }

    /// Background of a card's header row, also used by its recipients panel.
    fn card_header_bg(&self, ix: usize, cx: &App) -> Hsla {
        let slot = &self.messages[ix];
        let theme = cx.theme();
        if self.marked.contains(&slot.meta.id) {
            theme.primary.opacity(0.16)
        } else if slot.expanded {
            theme.muted
        } else {
            theme.secondary
        }
    }

    /// Width of the mark boxes' column, in rems (none while nothing is marked).
    fn mark_rem(&self) -> f32 {
        if self.marked.is_empty() { 0.0 } else { 1.5 }
    }

    /// The card's header row: mark box, chevron and sender, then the
    /// renderer toggle, tags and date (on a second line when narrow).
    /// Clicking it toggles the message; with Ctrl/Shift it marks.
    fn render_card_header(
        &self,
        ix: usize,
        header_bg: Hsla,
        view: &Entity<Self>,
        window: &Window,
        cx: &App,
    ) -> impl IntoElement {
        let slot = &self.messages[ix];
        let theme = cx.theme();
        let marked = self.marked.contains(&slot.meta.id);
        let chevron = if slot.expanded { "▾" } else { "▸" };
        let from_weight = if slot.meta.unread {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        };
        let date_label = dates::format_exact(
            slot.meta.date,
            ZonedDateTime::now().time_zone(),
            AppConfig::global(cx).time_format,
        );
        let CardTags {
            el: tags_el,
            two_lines,
            any: has_tag_line,
        } = self.card_tags(ix, &date_label, window, cx);
        let mark_rem = self.mark_rem();

        let sender = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .min_w_0()
            .flex_1()
            .when(!self.marked.is_empty(), |el| {
                el.child(self.render_mark_box(ix, view, window, cx))
            })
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
        let toggle = self
            .render_renderer_toggle(ix, view, window, cx)
            .map(|btn| {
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

        div()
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
            })
    }

    /// The header row's status icons and tag chips.
    ///
    /// The tags get what the header row leaves once the sender keeps a few
    /// words and the toggle and date have their room; what doesn't fit goes
    /// into a "+N" badge. When that row is too narrow for more than a tag or
    /// two, the toggle and tags move to a second line under the sender, where
    /// they have the card's width. Before the view is measured, one line and
    /// four tags.
    fn card_tags(&self, ix: usize, date_label: &str, window: &Window, cx: &App) -> CardTags {
        let slot = &self.messages[ix];
        let theme = cx.theme();
        let cfg = AppConfig::global(cx);
        let mut el = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0();
        let status_slots = cfg.resolve_status_slots(&slot.meta.tags);
        if let Some(status_icons) = render_status_icons(
            "msg-status-icon",
            ix,
            &status_slots,
            cfg,
            theme.muted_foreground,
            false,
            false,
        ) {
            el = el.child(status_icons);
        }
        let can_toggle =
            slot.expanded && matches!(&slot.loaded, Some(Ok(loaded)) if loaded.can_toggle());
        let all_tags: Vec<&str> = slot
            .meta
            .tags
            .iter()
            .map(String::as_str)
            .filter(|t| !cfg.is_tag_hidden(t))
            .collect();
        let is_icon = |t: &str| cfg.pill_icon(t).is_some();
        let indent_rems = thread_indent_rems(slot.meta.depth);
        // The sender's start: list and card padding, the card's border,
        // the thread indent, the mark box and the chevron.
        let lead_rem = 1.0 + 0.85 + indent_rems + self.mark_rem() + 1.4;
        let (two_lines, shown) = match toolbar::to_rems(self.toolbar_width.get(), window) {
            Some(width) => {
                let icons = status_slots.iter().filter(|s| s.is_some()).count();
                let icons_rem = if icons == 0 { 0.0 } else { icons as f32 * 1.25 };
                let toggle_rem = if can_toggle {
                    // Two icons, the border and the gap after it.
                    2.0 * 1.6 + 0.125 + 0.5
                } else {
                    0.0
                };
                let date_rem = text_em(date_label) * 0.75 + 0.5;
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
            el = el.child(render_tag_chip(
                "msg-tag",
                ix,
                tag,
                cfg,
                theme.is_dark(),
                theme.muted_foreground,
            ));
        }
        if shown < all_tags.len() {
            el = el.child(render_more_tags("msg-tag-more", ix, &all_tags[shown..], cx));
        }
        let any = !all_tags.is_empty() || status_slots.iter().any(|s| s.is_some());
        CardTags { el, two_lines, any }
    }

    /// Per-message switch between HTML (Blitz) and text (TextView), when an
    /// expanded message has both: an icon for each, the one shown lit. Text
    /// converted from the HTML has its own icon.
    fn render_renderer_toggle(
        &self,
        ix: usize,
        view: &Entity<Self>,
        window: &Window,
        cx: &App,
    ) -> Option<AnyElement> {
        let slot = &self.messages[ix];
        if !slot.expanded {
            return None;
        }
        let Some(Ok(loaded)) = &slot.loaded else {
            return None;
        };
        if !loaded.can_toggle() {
            return None;
        }
        let theme = cx.theme();
        let (text_icon, text_tip) = if loaded.text_converted {
            (CONVERTED_ICON, "Text converted from HTML (no text part)")
        } else {
            (TEXT_ICON, "Plain text")
        };
        let part = |name, icon, tip: &str, text: bool| {
            let shown = loaded.show_text == text;
            let tip = if shown {
                format!("Showing: {tip}")
            } else {
                format!("Show: {tip}")
            };
            div()
                .id((name, ix))
                .flex()
                .items_center()
                .justify_center()
                .w(rems(1.6))
                .h(rems(1.25))
                // Inside the border's rounded corners.
                .map(|el| {
                    if text {
                        el.rounded_r(rems(0.3))
                    } else {
                        el.rounded_l(rems(0.3))
                    }
                })
                .map(|el| {
                    if shown {
                        el.bg(theme.primary.opacity(0.25))
                            .text_color(theme.foreground)
                    } else {
                        el.text_color(theme.muted_foreground)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover).text_color(theme.foreground))
                            .on_click(window.listener_for(view, move |this, _, _, cx| {
                                this.toggle_message_renderer(ix, cx);
                            }))
                    }
                })
                .tooltip(move |window, cx| {
                    Tooltip::new(tip.clone())
                        .action(&keymap::ThreadToggleHtml, None)
                        .build(window, cx)
                })
                .child(lucide_icon(icon).size_3p5())
        };
        Some(
            div()
                .flex()
                .flex_row()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .child(part("msg-show-html", HTML_ICON, "HTML", false))
                .child(part("msg-show-text", text_icon, text_tip, true))
                .into_any_element(),
        )
    }

    /// The checkbox before the sender, shown while any message is marked.
    fn render_mark_box(
        &self,
        ix: usize,
        view: &Entity<Self>,
        window: &Window,
        cx: &App,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let marked = self.marked.contains(&self.messages[ix].meta.id);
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
    }

    /// A card per calendar invite in the message, shown above the body.
    fn render_event_cards(
        &self,
        ix: usize,
        view: &Entity<Self>,
        window: &Window,
        cx: &App,
    ) -> Vec<AnyElement> {
        let Some(Ok(loaded)) = &self.messages[ix].loaded else {
            return Vec::new();
        };
        let now = ZonedDateTime::now();
        let time_format = AppConfig::global(cx).time_format;
        loaded
            .events
            .iter()
            .enumerate()
            .map(|(ev_ix, entry)| {
                let toggle = |description: bool| {
                    Box::new(window.listener_for(view, move |this, _, _, cx| {
                        this.toggle_event_part(ix, ev_ix, description, cx);
                    })) as Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>
                };
                let actions = CardActions {
                    toggle_people: toggle(false),
                    toggle_description: toggle(true),
                };
                event_card::render(entry, ix * 64 + ev_ix, actions, &now, time_format, cx)
            })
            .collect()
    }

    /// What follows the meta panel and event cards: crypto banners, then the
    /// body, or the Decrypt panel in its place (before the parts in the clear
    /// when only part of the message is encrypted), then the part-filter
    /// output and the attachments.
    fn render_card_content(
        &self,
        ix: usize,
        view: &Entity<Self>,
        window: &mut Window,
        cx: &App,
    ) -> Vec<AnyElement> {
        let slot = &self.messages[ix];
        let Some(Ok(loaded)) = &slot.loaded else {
            return vec![self.render_card_body(ix, view, cx)];
        };
        let mut out = Self::crypto_banners(ix, loaded, cx);
        if loaded.encrypted {
            out.push(Self::render_encrypted_panel(
                ix,
                slot,
                loaded,
                view.clone(),
                window,
                cx,
            ));
        }
        if !loaded.encrypted || loaded.partly_encrypted {
            out.push(self.render_card_body(ix, view, cx));
            if loaded.shows_text()
                && let InlineThumbs::Ready(images) = &loaded.inline_images
                && !(images.large.is_empty() && images.small.is_empty())
            {
                out.push(
                    Self::render_inline_images(
                        ix,
                        images,
                        loaded.show_small_images,
                        view,
                        window,
                        cx,
                    )
                    .into_any_element(),
                );
            }
        }
        for (fx, f) in loaded.filtered.iter().enumerate() {
            out.push(Self::render_filtered_part(ix, fx, f, cx));
        }
        if !loaded.attachments.is_empty() {
            let thumbs = match &loaded.thumbs {
                Thumbs::Ready(map) if AppConfig::global(cx).attachment_thumbnails => Some(map),
                _ => None,
            };
            out.push(
                self.render_message_attachments(
                    ix,
                    &slot.meta.path,
                    &loaded.attachments,
                    thumbs,
                    view,
                    window,
                    cx,
                )
                .into_any_element(),
            );
        }
        out
    }

    /// The message body: HTML (Blitz) or plain text, whichever the message
    /// shows (`H` toggles when it has both), falling back to the other; or
    /// the load error, or a loading note.
    fn render_card_body(&self, ix: usize, view: &Entity<Self>, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let loaded = match &self.messages[ix].loaded {
            Some(Ok(loaded)) => loaded,
            Some(Err(err)) => {
                return div()
                    .p_4()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_sm()
                    .text_color(theme.danger)
                    .child(err.clone())
                    .into_any_element();
            }
            None => {
                return div()
                    .p_4()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Loading message…")
                    .into_any_element();
            }
        };
        let html = loaded.blitz.as_ref().map(|blitz| {
            div()
                .w_full()
                .border_t_1()
                .border_color(theme.border)
                .child(blitz.clone())
                .into_any_element()
        });
        let plain = || {
            loaded.text_state.as_ref().map(|text_state| {
                self.render_plain_body(
                    ix,
                    loaded,
                    text_state,
                    theme.border,
                    theme.foreground,
                    view,
                    cx,
                )
            })
        };
        let body = if loaded.show_text {
            plain().or(html)
        } else {
            html.or_else(plain)
        };
        body.unwrap_or_else(|| Self::render_empty_body(theme.border, theme.muted_foreground))
    }
}
