//! The To/Cc/Bcc fields: address completion and the address rows.

use crate::{keymap, mail::addresses};
use gpui_kit::component::{
    Sizable, Theme,
    input::{Input, InputEvent, InputState, Position},
};
use gpui_kit::prelude::FluentBuilder;

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AddressField {
    To,
    Cc,
    Bcc,
}

#[derive(Clone, Debug)]
pub(super) struct AddressSugg {
    field: AddressField,
    items: Vec<String>,
    selected: usize,
}

impl ComposeView {
    pub(super) fn on_address_input_event(
        &mut self,
        field: AddressField,
        state: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let (val, cursor) = {
                    let s = state.read(cx);
                    (s.value().to_string(), s.cursor())
                };
                match field {
                    AddressField::To => self.draft.to = val.clone(),
                    AddressField::Cc => self.draft.cc = val.clone(),
                    AddressField::Bcc => self.draft.bcc = val.clone(),
                }
                self.error = None;
                let (_, _, query) = addresses::active_address_token(&val, cursor);
                if query.chars().count() >= 2 {
                    let items = addresses::complete_address(&query, 8);
                    self.sugg = if items.is_empty() {
                        None
                    } else {
                        Some(AddressSugg {
                            field,
                            items,
                            selected: 0,
                        })
                    };
                } else if self.sugg.as_ref().is_some_and(|s| s.field == field) {
                    self.sugg = None;
                }
                self.schedule_autosave(cx);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                if let Some(item) = self
                    .sugg
                    .as_ref()
                    .filter(|s| s.field == field)
                    .and_then(|s| s.items.get(s.selected))
                    .cloned()
                {
                    self.accept_address(field, &item, window, cx);
                } else {
                    self.focus_next_header_field(window, cx);
                }
            }
            InputEvent::Blur => {
                if self.sugg.as_ref().is_some_and(|s| s.field == field) {
                    self.sugg = None;
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn input_for_address_field(&self, field: AddressField) -> &Entity<InputState> {
        match field {
            AddressField::To => &self.to_input,
            AddressField::Cc => &self.cc_input,
            AddressField::Bcc => &self.bcc_input,
        }
    }

    fn accept_address(
        &mut self,
        field: AddressField,
        chosen: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.input_for_address_field(field).clone();
        let (val, cursor) = {
            let s = input.read(cx);
            (s.value().to_string(), s.cursor())
        };
        let (next, new_cursor_byte) = addresses::accept_address_completion(&val, cursor, chosen);
        let col = next[..new_cursor_byte.min(next.len())]
            .encode_utf16()
            .count() as u32;
        input.update(cx, |s, cx| {
            s.set_value(next.clone(), window, cx);
            s.set_cursor_position(Position::new(0, col), window, cx);
        });
        match field {
            AddressField::To => self.draft.to = next,
            AddressField::Cc => self.draft.cc = next,
            AddressField::Bcc => self.draft.bcc = next,
        }
        self.sugg = None;
        self.schedule_autosave(cx);
        cx.notify();
    }

    pub(super) fn render_address_row(
        &self,
        label: &str,
        field: AddressField,
        input: &Entity<InputState>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let active_sugg = self.sugg.as_ref().filter(|s| s.field == field);
        let input_el = div()
            .key_context("ComposeAddressField")
            .on_action(
                cx.listener(move |this, _: &keymap::CompleteAccept, window, cx| {
                    if let Some(item) = this
                        .sugg
                        .as_ref()
                        .filter(|s| s.field == field)
                        .and_then(|s| s.items.get(s.selected))
                        .cloned()
                    {
                        this.accept_address(field, &item, window, cx);
                    } else {
                        this.focus_next_header_field(window, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(move |this, _: &keymap::CompleteNext, _window, cx| {
                    if let Some(s) = this.sugg.as_mut().filter(|s| s.field == field)
                        && !s.items.is_empty()
                    {
                        s.selected = (s.selected + 1) % s.items.len();
                        cx.notify();
                    }
                }),
            )
            .on_action(
                cx.listener(move |this, _: &keymap::CompletePrev, _window, cx| {
                    if let Some(s) = this.sugg.as_mut().filter(|s| s.field == field)
                        && !s.items.is_empty()
                    {
                        s.selected = (s.selected + s.items.len() - 1) % s.items.len();
                        cx.notify();
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ComposePrevField, window, cx| {
                    this.focus_prev_header_field(window, cx);
                }),
            )
            .flex()
            .flex_col()
            .child(
                Input::new(input)
                    .appearance(false)
                    .bordered(false)
                    .small()
                    .disabled(self.sending),
            )
            .when_some(active_sugg, |el, sugg| {
                let items = sugg.items.clone();
                let selected = sugg.selected;
                let last_ix = items.len().saturating_sub(1);
                el.child(
                    div()
                        .mt_1()
                        .rounded_md()
                        .bg(theme.popover)
                        .border_1()
                        .border_color(theme.border)
                        .flex()
                        .flex_col()
                        .children(items.into_iter().enumerate().map(|(ix, item)| {
                            let is_sel = ix == selected;
                            let item_click = item.clone();
                            div()
                                .id(("compose-sugg", ix))
                                .px_2()
                                .py_1()
                                .text_xs()
                                .cursor_pointer()
                                .when(ix == 0, |d| d.rounded_t(px(5.0)))
                                .when(ix == last_ix, |d| d.rounded_b(px(5.0)))
                                .when(is_sel, |d| {
                                    d.bg(theme.primary).text_color(theme.primary_foreground)
                                })
                                .when(!is_sel, |d| {
                                    d.text_color(theme.foreground)
                                        .hover(|s| s.bg(theme.secondary))
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.accept_address(field, &item_click, window, cx);
                                    }),
                                )
                                .child(item)
                        })),
                )
            });

        self.render_header_row(label, input_el.into_any_element(), theme)
    }
}
