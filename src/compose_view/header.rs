//! The header block above the body: From (with the identity picker), To,
//! Cc, Bcc, Subject, and the attachments strip.

use crate::keymap;
use gpui_kit::component::{Sizable, input::Input};
use gpui_kit::prelude::FluentBuilder;

use super::*;

impl ComposeView {
    /// The header fields, each on a labeled row, then the attachments.
    pub(super) fn render_headers(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .bg(theme.secondary)
            .child(self.render_header_row(
                "From",
                self.render_from_field(theme, cx).into_any_element(),
                theme,
            ))
            .child(self.render_address_row("To", AddressField::To, &self.to_input, theme, cx))
            .child(self.render_address_row("Cc", AddressField::Cc, &self.cc_input, theme, cx))
            .child(self.render_address_row("Bcc", AddressField::Bcc, &self.bcc_input, theme, cx))
            .child(self.render_header_row(
                "Subject",
                self.render_subject_field(cx).into_any_element(),
                theme,
            ))
            .when_some(self.render_attachments_strip(theme, cx), |hdr, strip| {
                hdr.child(strip)
            })
    }

    /// One header row: its label, then `content`.
    pub(super) fn render_header_row(&self, label: &str, content: AnyElement, theme: &Theme) -> Div {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .w(rems(4.5))
                    .flex_shrink_0()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(label.to_string()),
            )
            .child(div().flex_1().min_w_0().child(content))
    }

    /// A plain header field (From, Subject): Tab and Shift-Tab move between
    /// the header fields.
    fn header_field(cx: &mut Context<Self>) -> Div {
        div()
            .key_context("ComposeHeaderField")
            .on_action(
                cx.listener(|this, _: &keymap::ComposeNextField, window, cx| {
                    this.focus_next_header_field(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ComposePrevField, window, cx| {
                    this.focus_prev_header_field(window, cx);
                }),
            )
    }

    /// The From input, outlined while empty, with an "Accounts ▾" toggle
    /// when there is more than one identity, and the picker under it.
    fn render_from_field(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let from_missing = self.loaded && self.draft.from.trim().is_empty();
        Self::header_field(cx)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(from_missing, |d| {
                                d.rounded_sm().border_1().border_color(theme.warning)
                            })
                            .child(
                                Input::new(&self.from_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .small()
                                    .disabled(self.sending),
                            ),
                    )
                    .when(self.identities.len() > 1, |el| {
                        el.child(
                            div()
                                .id("compose-from-picker-toggle")
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .bg(theme.background)
                                .border_1()
                                .border_color(theme.border)
                                .text_color(theme.muted_foreground)
                                .hover(|s| s.bg(theme.list_hover).text_color(theme.foreground))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _w, cx| {
                                        this.show_identity_picker = !this.show_identity_picker;
                                        cx.notify();
                                    }),
                                )
                                .child("Accounts ▾"),
                        )
                    }),
            )
            .when(
                self.show_identity_picker && !self.identities.is_empty(),
                |el| el.child(self.render_identity_picker(theme, cx)),
            )
    }

    /// A pill per identity, the current From one filled; a click selects it.
    fn render_identity_picker(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let cur = self.draft.from.trim().to_string();
        div().flex().flex_row().flex_wrap().gap_1().pb_1().children(
            self.identities.iter().cloned().enumerate().map(|(ix, id)| {
                let selected = cur.eq_ignore_ascii_case(&id);
                let id_click = id.clone();
                div()
                    .id(("compose-id-pill", ix))
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .text_xs()
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.bg(theme.primary).text_color(theme.primary_foreground)
                    })
                    .when(!selected, |d| {
                        d.bg(theme.background)
                            .border_1()
                            .border_color(theme.border)
                            .text_color(theme.foreground)
                            .hover(|s| s.bg(theme.list_hover))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.select_identity(id_click.clone(), window, cx);
                        }),
                    )
                    .child(id)
            }),
        )
    }

    fn render_subject_field(&self, cx: &mut Context<Self>) -> Div {
        Self::header_field(cx).child(
            Input::new(&self.subject_input)
                .appearance(false)
                .bordered(false)
                .small()
                .disabled(self.sending),
        )
    }
}
