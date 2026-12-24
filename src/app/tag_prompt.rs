//! The tag prompt: editing tags on threads or messages, with completion.

use crate::keymap;
use crate::{
    config::AppConfig,
    mail::notmuch_db::{self, parse_tag_ops},
    mail::tag_complete::{
        TagEditCompletion, accept_tag_edit, complete_tag_edit, fit_tags_in_lines, preview_tag_edit,
        toggle_remove_tag_token,
    },
    thread_list::tag_colors,
};
use gpui_kit::component::input::{Input, InputEvent, InputState, Position};
use gpui_kit::{
    App, AppContext, Context, Entity, Focusable, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, StrikethroughStyle, Styled, Subscription, Window,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::FluentBuilder,
    px, rems, rgba, transparent_black,
};

use super::tags::format_tag_label;
use super::*;

pub(super) struct TagPromptState {
    target: TagTarget,
    input: Entity<InputState>,
    all_tags: Vec<String>,
    /// Walking the suggestions with ↑/↓ (C-n/C-p), vim-style: each one is
    /// put in the text as it is reached.
    walk: Option<TagWalk>,
    _sub: Subscription,
}

/// Suggestions being walked in the tag prompt, and what was typed before.
struct TagWalk {
    typed: String,
    /// Caret (byte) in `typed`.
    caret: usize,
    /// The completion for `typed`, its candidates cut to those shown.
    comp: TagEditCompletion,
    /// The walked-to suggestion; `None` shows what was typed.
    sel: Option<usize>,
}

impl AppView {
    pub(super) fn open_tag_prompt(
        &mut self,
        target: TagTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("+add -remove (↑/↓ choose, Tab accept, Enter apply)")
        });
        let input_focus = input.read(cx).focus_handle(cx);
        window.focus(&input_focus, cx);

        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_tag_prompt(window, cx),
                InputEvent::Change => {
                    // Typing takes the walked-to suggestion as typed text.
                    if let Some(prompt) = &mut this.tag_prompt {
                        prompt.walk = None;
                    }
                    cx.notify();
                }
                _ => {}
            },
        );

        self.tag_prompt = Some(TagPromptState {
            target,
            input,
            all_tags: Vec::new(),
            walk: None,
            _sub: sub,
        });

        cx.spawn(async move |this, cx| {
            let tags = cx
                .background_executor()
                .spawn(async { notmuch_db::all_tags().unwrap_or_default() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(prompt) = &mut this.tag_prompt {
                    prompt.all_tags = tags;
                    cx.notify();
                }
            });
        })
        .detach();

        cx.notify();
    }

    fn close_tag_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tag_prompt.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    /// What was typed and its completion: while walking, the list stays the
    /// one for what was typed.
    fn tag_prompt_completion(&self, cx: &App) -> Option<(String, TagEditCompletion)> {
        let prompt = self.tag_prompt.as_ref()?;
        if let Some(walk) = &prompt.walk {
            return Some((walk.typed.clone(), walk.comp.clone()));
        }
        let state = prompt.input.read(cx);
        let raw = state.value().to_string();
        let caret = state.cursor();
        let comp = complete_tag_edit(&raw, caret, &prompt.all_tags, prompt.target.current_tags());
        Some((raw, comp))
    }

    fn tag_prompt_shown_count(candidates: &[String]) -> usize {
        // Card inner width is 34rem - 2 * 1.25rem = 31.5rem; fill up to 3 rows.
        fit_tags_in_lines(candidates, 3, 31.5)
    }

    /// Walk the suggestions: put the next (`delta` 1) or previous (-1) one in
    /// the text, and past either end what was typed.
    fn step_tag_prompt_suggestion(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tag_prompt.as_ref().is_some_and(|p| p.walk.is_none()) {
            let Some((typed, mut comp)) = self.tag_prompt_completion(cx) else {
                return;
            };
            comp.candidates
                .truncate(Self::tag_prompt_shown_count(&comp.candidates));
            if comp.candidates.is_empty() {
                return;
            }
            let Some(prompt) = &mut self.tag_prompt else {
                return;
            };
            let caret = prompt.input.read(cx).cursor();
            prompt.walk = Some(TagWalk {
                typed,
                caret,
                comp,
                sel: None,
            });
        }
        let Some(walk) = self.tag_prompt.as_mut().and_then(|p| p.walk.as_mut()) else {
            return;
        };
        // Positions 0..n are the suggestions, n is what was typed.
        let n = walk.comp.candidates.len() as isize;
        let cur = walk.sel.map_or(n, |i| i as isize);
        let next = (cur + delta).rem_euclid(n + 1);
        walk.sel = (next < n).then_some(next as usize);
        let (text, caret) = match walk.sel {
            Some(ix) => preview_tag_edit(&walk.typed, &walk.comp, &walk.comp.candidates[ix]),
            None => (walk.typed.clone(), walk.caret),
        };
        self.set_tag_prompt_text(text, caret, window, cx);
    }

    /// Put back what was typed before walking. False when not walking.
    fn cancel_tag_prompt_walk(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(walk) = self.tag_prompt.as_mut().and_then(|p| p.walk.take()) else {
            return false;
        };
        self.set_tag_prompt_text(walk.typed, walk.caret, window, cx);
        true
    }

    /// Set the tag prompt's text (no change event) with the caret at `caret_byte`.
    fn set_tag_prompt_text(
        &mut self,
        text: String,
        caret_byte: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = &self.tag_prompt else {
            return;
        };
        let col = text[..caret_byte].encode_utf16().count() as u32;
        prompt.input.clone().update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.set_cursor_position(Position::new(0, col), window, cx);
        });
        cx.notify();
    }

    /// Accept suggestion `explicit_ix`, else the walked-to one, else the first:
    /// it goes in with a space after.
    fn accept_tag_prompt_suggestion(
        &mut self,
        explicit_ix: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((typed, comp)) = self.tag_prompt_completion(cx) else {
            return;
        };
        let shown_len = Self::tag_prompt_shown_count(&comp.candidates);
        if shown_len == 0 {
            return;
        }
        let walked = self
            .tag_prompt
            .as_mut()
            .and_then(|p| p.walk.take())
            .and_then(|w| w.sel);
        let ix = explicit_ix.or(walked).unwrap_or(0).min(shown_len - 1);
        let (next, caret_byte) = accept_tag_edit(&typed, &comp, &comp.candidates[ix]);
        self.set_tag_prompt_text(next, caret_byte, window, cx);
    }

    fn toggle_tag_prompt_remove(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = &mut self.tag_prompt else {
            return;
        };
        let input = prompt.input.clone();
        let current = input.read(cx).value().to_string();
        let next = toggle_remove_tag_token(&current, tag);
        let col = next.encode_utf16().count() as u32;
        prompt.walk = None;
        input.update(cx, |state, cx| {
            state.set_value(next, window, cx);
            state.set_cursor_position(Position::new(0, col), window, cx);
        });
        cx.notify();
    }

    fn submit_tag_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.tag_prompt.take() else {
            return;
        };
        let raw = prompt.input.read(cx).value().to_string();
        self.restore_focus(window, cx);
        let (add, remove) = parse_tag_ops(&raw);
        if add.is_empty() && remove.is_empty() {
            cx.notify();
            return;
        }
        let base_label = format_tag_label(&add, &remove);
        match prompt.target {
            TagTarget::Threads { thread_ids, .. } => {
                let n = thread_ids.len();
                let label = if n > 1 {
                    format!("{base_label} ({n} threads)")
                } else {
                    base_label.clone()
                };
                let adds_destructive = add.iter().any(|t| t == "deleted" || t == "spam");
                if n >= 500 || (n > 1 && adds_destructive) {
                    self.open_bulk_confirm(
                        BulkConfirmState {
                            thread_ids,
                            add,
                            remove,
                            label,
                            prompt: format!("Apply `{base_label}` to {n} threads?"),
                            is_danger: adds_destructive,
                        },
                        window,
                        cx,
                    );
                } else {
                    self.run_threads_tag_mutation(thread_ids, add, remove, label, cx);
                }
            }
            TagTarget::Messages {
                thread_id,
                message_ids,
                ..
            } => {
                let n = message_ids.len();
                let label = if n > 1 {
                    format!("{base_label} ({n} messages)")
                } else {
                    base_label
                };
                self.run_messages_tag_mutation(thread_id, message_ids, add, remove, label, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn render_tag_prompt_overlay(
        &self,
        prompt: &TagPromptState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let is_dark = theme.is_dark();
        let state = prompt.input.read(cx);
        let raw = state.value().to_string();
        let caret = state.cursor();
        let comp = match &prompt.walk {
            Some(walk) => walk.comp.clone(),
            None => complete_tag_edit(&raw, caret, &prompt.all_tags, prompt.target.current_tags()),
        };
        let is_remove = comp.sign == "-";
        let prefix = if is_remove { "-" } else { "+" };
        let queued_removals: std::collections::HashSet<&str> = raw
            .split_whitespace()
            .filter_map(|w| w.strip_prefix('-'))
            .filter(|t| !t.is_empty())
            .collect();

        let mut current_row = div().flex().flex_row().flex_wrap().gap_1();
        for (ix, tag) in prompt.target.current_tags().iter().enumerate() {
            let (pill_bg, pill_fg) = tag_colors(tag, is_dark, AppConfig::global(cx));
            let queued = queued_removals.contains(tag.as_str());
            let tag_click = tag.clone();
            current_row = current_row.child(
                div()
                    .id(("prompt-cur-tag", ix))
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(pill_bg)
                    .text_color(pill_fg)
                    .text_xs()
                    .cursor_pointer()
                    .when(queued, |mut el| {
                        el.text_style().strikethrough = Some(StrikethroughStyle {
                            thickness: px(1.5),
                            ..Default::default()
                        });
                        el.opacity(0.45)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.toggle_tag_prompt_remove(&tag_click, window, cx);
                        }),
                    )
                    .child(if queued {
                        format!("-{tag}")
                    } else {
                        format!("{tag} ×")
                    }),
            );
        }

        let total_candidates = comp.candidates.len();
        let shown_count = Self::tag_prompt_shown_count(&comp.candidates);
        let shown: Vec<String> = comp.candidates.into_iter().take(shown_count).collect();
        let sel_ix = prompt.walk.as_ref().and_then(|w| w.sel);
        let highlight_color = if is_remove {
            theme.danger
        } else {
            theme.list_active_border
        };

        let mut suggestions_row = div()
            .h(rems(6.0))
            .overflow_hidden()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_start()
            .content_start()
            .gap_1p5();

        if shown.is_empty() {
            suggestions_row = suggestions_row.child(
                div()
                    .py_0p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if prompt.all_tags.is_empty() {
                        "Loading tags…"
                    } else {
                        "No matching tags"
                    }),
            );
        } else {
            for (ix, tag) in shown.iter().enumerate() {
                let (pill_bg, pill_fg) = tag_colors(tag, is_dark, AppConfig::global(cx));
                let is_sel = sel_ix == Some(ix);
                let label = format!("{prefix}{tag}");
                suggestions_row = suggestions_row.child(
                    div()
                        .id(("prompt-sug-tag", ix))
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(pill_bg)
                        .text_color(pill_fg)
                        .border_2()
                        .border_color(if is_sel {
                            highlight_color
                        } else {
                            transparent_black()
                        })
                        .when(is_sel, |el| el.font_weight(FontWeight::BOLD))
                        .when(!is_sel, |el| el.hover(|s| s.opacity(0.85)))
                        .text_xs()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.accept_tag_prompt_suggestion(Some(ix), window, cx);
                            }),
                        )
                        .child(label),
                );
            }
            if total_candidates > shown_count {
                suggestions_row = suggestions_row.child(
                    div()
                        .py_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("+{} more", total_candidates - shown_count)),
                );
            }
        }

        div()
            .id("tag-prompt-backdrop")
            .occlude()
            .key_context("TagPrompt")
            .on_action(cx.listener(|this, _: &keymap::DismissOverlay, window, cx| {
                if !this.cancel_tag_prompt_walk(window, cx) {
                    this.close_tag_prompt(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::CompleteAccept, window, cx| {
                this.accept_tag_prompt_suggestion(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::CompleteNext, window, cx| {
                this.step_tag_prompt_suggestion(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::CompletePrev, window, cx| {
                this.step_tag_prompt_suggestion(-1, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_tag_prompt(window, cx);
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
                    .id("tag-prompt-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(34.0))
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
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(prompt.target.title().to_string()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(prompt.target.subtitle().to_string()),
                            ),
                    )
                    .when(!prompt.target.current_tags().is_empty(), |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("Current tags (click to toggle removal):"),
                                )
                                .child(current_row),
                        )
                    })
                    .child(Input::new(&prompt.input).small().cleanable(true))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(if is_remove { "Remove tag:" } else { "Add tag:" })
                                    .child("↑/↓ choose · Tab accept · Esc back"),
                            )
                            .child(suggestions_row),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("tag-prompt-cancel")
                                    .small()
                                    .outline()
                                    .label("Cancel (Esc)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_tag_prompt(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("tag-prompt-apply")
                                    .small()
                                    .primary()
                                    .label("Apply (Enter)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_tag_prompt(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}
