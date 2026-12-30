//! Message body rendering: plain text, text view, filtered parts and attachments.

use crate::attachment_label::render_attachment_name;
use crate::icons::lucide_icon;
use crate::links;
use crate::mail::attachments::{
    self, AttachmentMeta, AttachmentOp, attachment_icon, attachment_kind, format_size,
};
use crate::mail::message::FOLD_SCHEME;
use crate::text_style::{message_text_box, message_text_style};
use gpui_kit::component::{
    ActiveTheme,
    text::{TextView, TextViewState},
    tooltip::Tooltip,
};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use super::*;

impl ThreadView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_message_attachments(
        &self,
        msg_ix: usize,
        message_path: &Path,
        attachments: &[AttachmentMeta],
        thumbs: Option<&HashMap<usize, Arc<RenderImage>>>,
        view: &Entity<Self>,
        window: &mut Window,
        cx: &App,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let total = attachments.len();
        let mut strip = div()
            .w_full()
            .px_3()
            .py_2()
            .bg(theme.secondary)
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .flex_row()
            .flex_wrap()
            // Chips line up at the bottom, under the thumbnails.
            .items_end()
            .gap_1p5();

        for att in attachments {
            let icon_name = attachment_icon(&att.name, &att.mime);
            let kind = attachment_kind(&att.name, &att.mime);
            let size_label = format_size(att.size);
            let tip = format!(
                "{} · {kind} · {size_label} · Click: open · Shift+Click: save · Right-click: menu",
                att.name
            );
            let path_click = message_path.to_path_buf();
            let path_menu = message_path.to_path_buf();
            let name_click = att.name.clone();
            let name_menu = att.name.clone();
            let att_index = att.index;
            let previewable = attachments::wants_thumbnail(att);

            let chip = div()
                .id(("att-chip", (msg_ix << 12) | att.index))
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_2()
                .py_1()
                .max_w(rems(22.0))
                .rounded_md()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .hover(|s| s.bg(theme.list_hover))
                .cursor_pointer()
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_mouse_down(
                    MouseButton::Left,
                    window.listener_for(view, move |_this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let op = if event.modifiers.shift {
                            AttachmentOp::Save
                        } else {
                            AttachmentOp::Open
                        };
                        cx.emit(ThreadViewEvent::AttachmentAction {
                            message_path: path_click.clone().to_path_buf(),
                            index: att_index,
                            name: name_click.clone(),
                            op,
                        });
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    window.listener_for(view, move |_this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(ThreadViewEvent::OpenAttachmentMenu {
                            message_path: path_menu.clone().to_path_buf(),
                            index: att_index,
                            name: name_menu.clone(),
                            previewable,
                            total_count: total,
                            position: event.position,
                        });
                    }),
                )
                .child(
                    lucide_icon(icon_name)
                        .size_3p5()
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    render_attachment_name(&att.name)
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(size_label),
                );
            let Some(thumb) = thumbs.and_then(|m| m.get(&att.index)) else {
                strip = strip.child(chip);
                continue;
            };
            // Shown at up to 240 × 120 (half its pixels: sharp on HiDPI), a
            // small image at its own size.
            let size = thumb.size(0);
            let (w, h) = (size.width.0 as f32, size.height.0 as f32);
            let scale = (240.0 / w).min(120.0 / h).min(1.0);
            let (path_open, name_open) = (message_path.to_path_buf(), att.name.clone());
            let thumb_tip = format!("{} · Click: preview · Shift+Click: save", att.name);
            strip = strip.child(
                div()
                    .flex()
                    .flex_col()
                    // Centred over its chip (a portrait image is narrower).
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id(("att-thumb", (msg_ix << 12) | att.index))
                            .group("att-thumb")
                            .w(px(w * scale))
                            .h(px(h * scale))
                            .rounded_md()
                            .overflow_hidden()
                            .border_1()
                            .border_color(theme.border)
                            // Hover: the accent border, the image a touch dimmed.
                            .hover(|s| s.border_color(theme.ring))
                            .cursor_pointer()
                            .tooltip(move |window, cx| {
                                Tooltip::new(thumb_tip.clone()).build(window, cx)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                window.listener_for(
                                    view,
                                    move |this, event: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        if event.modifiers.shift {
                                            cx.emit(ThreadViewEvent::AttachmentAction {
                                                message_path: path_open.clone(),
                                                index: att_index,
                                                name: name_open.clone(),
                                                op: AttachmentOp::Save,
                                            });
                                        } else {
                                            this.preview_attachment(msg_ix, att_index, cx);
                                        }
                                    },
                                ),
                            )
                            // The image's own corners: the box's clip is square.
                            .child(
                                img(thumb.clone())
                                    .size_full()
                                    .rounded_md()
                                    .group_hover("att-thumb", |s| s.opacity(0.85)),
                            ),
                    )
                    .child(chip),
            );
        }

        if total > 1 {
            let path_all = message_path.to_path_buf();
            strip = strip.child(
                div()
                    .id(("att-save-all", msg_ix))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme.muted)
                    .hover(|s| s.bg(theme.list_hover))
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("Save all {total} attachments")).build(window, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        window.listener_for(view, move |_this, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(ThreadViewEvent::AttachmentAction {
                                message_path: path_all.clone(),
                                index: 0,
                                name: String::new(),
                                op: AttachmentOp::SaveAll,
                            });
                        }),
                    )
                    .child(
                        lucide_icon("download")
                            .size_3p5()
                            .text_color(theme.muted_foreground),
                    )
                    .child(format!("Save all ({total})")),
            );
        }

        strip
    }

    /// The message's inline images, under its text: the large ones, then how
    /// many small ones there are, which a click shows.
    pub(super) fn render_inline_images(
        msg_ix: usize,
        images: &attachments::InlineImages<Arc<RenderImage>>,
        show_small: bool,
        view: &Entity<Self>,
        window: &mut Window,
        cx: &App,
    ) -> Div {
        // `width` from the image's pixels; narrower if the message is.
        let row = |images: &[Arc<RenderImage>], width: fn(f32) -> f32| {
            div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap_2()
                .children(images.iter().map(|image| {
                    let size = image.size(0);
                    let (w, h) = (size.width.0 as f32, size.height.0 as f32);
                    div()
                        .w(px(width(w)))
                        .max_w_full()
                        .aspect_ratio(w / h)
                        .child(img(image.clone()).size_full().rounded_md())
                }))
        };
        let count = images.small.len();
        let label = match (show_small, count) {
            (true, _) => "▾ Hide small images".to_string(),
            (false, 1) => "▸ +1 small image".to_string(),
            (false, _) => format!("▸ +{count} small images"),
        };
        div()
            .w_full()
            .px_4()
            .pb_4()
            .flex()
            .flex_col()
            .gap_2()
            // Half its pixels: sharp on HiDPI.
            .when(!images.large.is_empty(), |el| {
                el.child(row(&images.large, |w| w / 2.0))
            })
            .when(count > 0, |el| {
                el.child(
                    div().flex().child(
                        div()
                            .id(("small-images", msg_ix))
                            .text_sm()
                            .italic()
                            .text_color(cx.theme().link)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .tooltip(|window, cx| {
                                Tooltip::new("Show / hide small images")
                                    .action(&keymap::ThreadToggleSmallImages, None)
                                    .build(window, cx)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                window.listener_for(
                                    view,
                                    move |this, _: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_small_images(msg_ix, cx);
                                    },
                                ),
                            )
                            .child(label),
                    ),
                )
            })
            .when(show_small && count > 0, |el| {
                el.child(row(&images.small, |w| w.min(320.0)))
            })
    }

    /// Open the lightbox on an attachment; it steps through the message's
    /// images that have a thumbnail.
    fn preview_attachment(&self, msg_ix: usize, att_index: usize, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get(msg_ix) else {
            return;
        };
        let Some(Ok(loaded)) = &slot.loaded else {
            return;
        };
        let Thumbs::Ready(thumbs) = &loaded.thumbs else {
            return;
        };
        let items: Vec<AttachmentMeta> = loaded
            .attachments
            .iter()
            .filter(|a| thumbs.contains_key(&a.index))
            .cloned()
            .collect();
        let Some(index) = items.iter().position(|a| a.index == att_index) else {
            return;
        };
        cx.emit(ThreadViewEvent::PreviewAttachments {
            message_path: slot.meta.path.clone(),
            items,
            index,
        });
    }

    pub(super) fn render_plain_body(
        &self,
        msg_ix: usize,
        loaded: &LoadedMessage,
        text_state: &Entity<TextViewState>,
        border: Hsla,
        fg: Hsla,
        view: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        if !self.find_query.is_empty() {
            let matches = loaded.find_in_text(&self.find_query);
            if !matches.is_empty() {
                let active_local = self.active_match_in_message(msg_ix);
                let highlights = matches
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(local_ix, range)| {
                        let is_cur = active_local == Some(local_ix);
                        let style = if is_cur {
                            HighlightStyle {
                                background_color: Some(rgba(0xff9632ff).into()),
                                color: Some(rgba(0x000000ff).into()),
                                ..Default::default()
                            }
                        } else {
                            HighlightStyle {
                                background_color: Some(rgba(0xffe066ff).into()),
                                color: Some(rgba(0x000000ff).into()),
                                ..Default::default()
                            }
                        };
                        (range, style)
                    });
                let text = StyledText::new(loaded.plain_text.clone()).with_highlights(highlights);
                // Jumping to a match: scroll once the text, drawn before this
                // canvas, says where it is.
                let reveal = active_local
                    .filter(|_| self.find_reveal)
                    .and_then(|local_ix| matches.get(local_ix))
                    .map(|range| {
                        let (start, layout) = (range.start, text.layout().clone());
                        let card_top = Rc::clone(&self.messages[msg_ix].card_top);
                        let view = view.clone();
                        canvas(
                            move |_, window, cx| {
                                let Some(at) = layout.position_for_index(start) else {
                                    return;
                                };
                                let y = f32::from(at.y) - card_top.get();
                                window.defer(cx, move |_, cx| {
                                    view.update(cx, |this, cx| {
                                        this.reveal_text_match(msg_ix, y, cx);
                                    });
                                });
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_0()
                    });
                return message_text_box(loaded.text_converted, cx)
                    .w_full()
                    .p_4()
                    .border_t_1()
                    .border_color(border)
                    .text_sm()
                    .text_color(fg)
                    .child(text)
                    .children(reveal)
                    .into_any_element();
            }
        }
        Self::render_textview_body(msg_ix, text_state, loaded.text_converted, border, view, cx)
    }

    pub(super) fn render_empty_body(border: Hsla, muted_fg: Hsla) -> AnyElement {
        div()
            .w_full()
            .p_4()
            .border_t_1()
            .border_color(border)
            .text_sm()
            .text_color(muted_fg)
            .child("(Empty email body)")
            .into_any_element()
    }

    /// A `[[part-filter]]`'s output: what it shows, then the text (or why it failed).
    pub(super) fn render_filtered_part(
        ix: usize,
        fx: usize,
        f: &FilteredView,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let label = match &f.part.name {
            Some(name) => format!("{name} · {}", f.part.mime),
            None => f.part.mime.clone(),
        };
        let tip = format!("Shown by: {}", f.part.command);
        let head = div()
            .id(("part-filter-head", ix * 64 + fx))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_4()
            .pt_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(lucide_icon("funnel").size_3p5())
            .child(label);
        let body = match (&f.state, &f.part.error) {
            (Some((state, _)), _) => div()
                .px_4()
                .pb_2()
                .child(TextView::new(state).scrollable(false).selectable(true))
                .into_any_element(),
            (None, error) => div()
                .px_4()
                .pt_1()
                .pb_3()
                .text_xs()
                .text_color(theme.danger)
                .child(format!(
                    "Filter failed: {}",
                    error.as_deref().unwrap_or("no output")
                ))
                .into_any_element(),
        };
        div()
            .w_full()
            .border_t_1()
            .border_color(theme.border)
            .child(head)
            .child(body)
            .into_any_element()
    }

    fn render_textview_body(
        msg_ix: usize,
        state: &Entity<TextViewState>,
        converted: bool,
        border: Hsla,
        view: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let view = view.clone();
        message_text_box(converted, cx)
            .w_full()
            .p_4()
            .border_t_1()
            .border_color(border)
            .child(
                TextView::new(state)
                    .style(message_text_style())
                    .scrollable(false)
                    .selectable(true)
                    .on_link_click(move |url, _event, _window, cx| {
                        if let Some(quote) = url.strip_prefix(FOLD_SCHEME) {
                            if let Ok(quote) = quote.parse() {
                                view.update(cx, |this, cx| this.toggle_quote(msg_ix, quote, cx));
                            }
                        } else {
                            links::open(url, cx);
                        }
                    })
                    .link_tooltip(|url, window, cx| {
                        let tip = if url.starts_with(FOLD_SCHEME) {
                            Tooltip::new("Show / hide this part")
                                .action(&keymap::ThreadToggleQuotes, None)
                        } else {
                            Tooltip::new(url.clone())
                        };
                        tip.build(window, cx)
                    }),
            )
            .into_any_element()
    }
}
