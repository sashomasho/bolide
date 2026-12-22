//! The keybinding help overlay.

use crate::config::AppConfig;
use crate::keymap;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    App, AppContext, Context, Focusable, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
    component::{ActiveTheme, Sizable, button::Button},
    div, point,
    prelude::FluentBuilder,
    px, rems, rgba,
};

use super::*;

impl AppView {
    pub(super) fn open_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tag_prompt = None;
        self.undo_confirm_open = false;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;
        self.help_open = true;
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter  /"));
        let sub = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            match event {
                // Back to the list, where j/k scroll the matches.
                InputEvent::PressEnter { .. } => window.focus(&this.help_focus, cx),
                InputEvent::Change => {
                    this.help_scroll.set_offset(point(px(0.0), px(0.0)));
                    cx.notify();
                }
                _ => {}
            }
        });
        self.help_filter = Some((input, sub));
        self.help_scroll.set_offset(point(px(0.0), px(0.0)));
        window.focus(&self.help_focus, cx);
        cx.notify();
    }

    fn help_filter_text(&self, cx: &App) -> String {
        self.help_filter
            .as_ref()
            .map(|(input, _)| input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Esc in the filter: clear it, or close help when it is already empty.
    fn help_filter_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.help_filter_text(cx).is_empty() {
            self.close_help(window, cx);
            return;
        }
        if let Some((input, _)) = &self.help_filter {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        window.focus(&self.help_focus, cx);
        cx.notify();
    }

    fn scroll_help(&mut self, delta: f32, cx: &mut Context<Self>) {
        let (offset, max) = (self.help_scroll.offset(), self.help_scroll.max_offset());
        // The offset is negative once scrolled down.
        let y = (offset.y - px(delta)).max(-max.y).min(px(0.0));
        self.help_scroll.set_offset(point(offset.x, y));
        cx.notify();
    }

    fn page_help(&mut self, direction: f32, cx: &mut Context<Self>) {
        let page = f32::from(self.help_scroll.bounds().size.height) - 60.0;
        self.scroll_help(direction * page.max(60.0), cx);
    }

    pub(super) fn close_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.help_open {
            return;
        }
        self.help_open = false;
        self.help_filter = None;
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn render_help_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let filter = self.help_filter_text(cx);
        let mut sections = div().flex().flex_col().gap_4();
        let mut any_match = false;

        // The fixed sections, then the saved searches' keys from the config.
        let search_rows: Vec<(SharedString, SharedString)> =
            keymap::saved_search_keys(AppConfig::global(cx), &[])
                .0
                .into_iter()
                .map(|k| {
                    (
                        k.key.into(),
                        format!("Open “{}” ({})", k.name, k.query).into(),
                    )
                })
                .collect();
        let mut all: Vec<(SharedString, Vec<(SharedString, SharedString)>)> = keymap::HELP_SECTIONS
            .iter()
            .map(|s| {
                let rows = s
                    .entries
                    .iter()
                    .map(|e| (e.keys.into(), e.description.into()))
                    .collect();
                (s.title.into(), rows)
            })
            .collect();
        if !search_rows.is_empty() {
            all.push(("Saved searches".into(), search_rows));
        }

        for (title, rows_all) in all {
            let entries: Vec<_> = rows_all
                .into_iter()
                .filter(|(keys, desc)| keymap::help_entry_matches(&filter, &title, keys, desc))
                .collect();
            if entries.is_empty() {
                continue;
            }
            any_match = true;
            let mut rows = div().flex().flex_col().gap_1();
            for (keys, description) in entries {
                rows = rows.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_6()
                        .py_0p5()
                        .text_xs()
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.muted)
                                .text_color(theme.foreground)
                                .font_weight(FontWeight::MEDIUM)
                                .child(keys),
                        )
                        .child(div().text_color(theme.muted_foreground).child(description)),
                );
            }
            sections = sections.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .child(rows),
            );
        }
        if !any_match {
            sections = sections.child(
                div()
                    .py_4()
                    .text_sm()
                    .text_center()
                    .text_color(theme.muted_foreground)
                    .child(format!("No shortcut matches “{}”", filter.trim())),
            );
        }

        div()
            .id("help-overlay-backdrop")
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_help(window, cx);
                }),
            )
            .absolute()
            .inset_0()
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                div()
                    .id("help-overlay-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(35.0))
                    .max_h(rems(42.5))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .child("Keyboard Shortcuts"),
                            )
                            .child(
                                // Its own key context: q / ? / j typed here are text.
                                div()
                                    .key_context("HelpFilter")
                                    .on_action(cx.listener(
                                        |this, _: &keymap::HelpFilterEscape, window, cx| {
                                            this.help_filter_escape(window, cx)
                                        },
                                    ))
                                    .on_action(cx.listener(
                                        |this, _: &keymap::HelpFilterDone, window, cx| {
                                            window.focus(&this.help_focus, cx)
                                        },
                                    ))
                                    .flex_1()
                                    .min_w_0()
                                    .when_some(self.help_filter.as_ref(), |el, (input, _)| {
                                        el.child(Input::new(input).small().cleanable(true))
                                    }),
                            )
                            .child(
                                Button::new("close-help")
                                    .xsmall()
                                    .outline()
                                    .label("Esc / ?")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_help(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("help-overlay-list")
                            .track_focus(&self.help_focus)
                            .key_context("HelpOverlay")
                            .on_action(cx.listener(
                                |this, _: &keymap::DismissOverlay, window, cx| {
                                    this.close_help(window, cx);
                                },
                            ))
                            .on_action(cx.listener(
                                |this, _: &keymap::HelpFocusFilter, window, cx| {
                                    if let Some((input, _)) = &this.help_filter {
                                        let focus = input.read(cx).focus_handle(cx);
                                        window.focus(&focus, cx);
                                    }
                                },
                            ))
                            .on_action(cx.listener(|this, _: &keymap::HelpScrollDown, _, cx| {
                                this.scroll_help(60.0, cx)
                            }))
                            .on_action(cx.listener(|this, _: &keymap::HelpScrollUp, _, cx| {
                                this.scroll_help(-60.0, cx)
                            }))
                            .on_action(cx.listener(|this, _: &keymap::HelpPageDown, _, cx| {
                                this.page_help(1.0, cx)
                            }))
                            .on_action(cx.listener(|this, _: &keymap::HelpPageUp, _, cx| {
                                this.page_help(-1.0, cx)
                            }))
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.help_scroll)
                            .child(sections),
                    )
                    .child(
                        div()
                            .pt_2()
                            .border_t_1()
                            .border_color(theme.border)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!("Config: {}", AppConfig::global(cx).path.display())),
                    ),
            )
    }
}
