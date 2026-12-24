//! Find-in-thread: matching across messages, highlighting, and the find bar.

use crate::icons::lucide_icon;
use crate::keymap;
use crate::mail::find::{count_matches_in_text, find_matches_in_text, highlight_html_matches};
use crate::mail::message::load_email;
use gpui_kit::component::{ActiveTheme, input::Input, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use std::path::PathBuf;
use std::time::Duration;

use super::*;

/// Estimate the vertical offset (in logical GPUI pixels from the top of the
/// message card) of byte offset `match_start` inside a `text_sm()` plain-text
/// body that starts `body_top` px below the card top, accounting for hard
/// newlines and soft line wrapping.
fn estimate_plain_text_match_y(
    text: &str,
    match_start: usize,
    viewport_w_px: f32,
    rem_px: f32,
    body_top: f32,
) -> f32 {
    let rem = rem_px.max(8.0);
    // Body top + its top padding (1rem).
    let header_and_pad = body_top + rem;
    // GPUI `text_sm()` uses `1.25rem` line-height and ~`0.52rem` average glyph advance.
    let line_h = 1.25 * rem;
    let usable_w = (viewport_w_px - 5.0 * rem).max(200.0);
    let chars_per_line = (usable_w / (0.52 * rem)).max(24.0);

    let prefix = &text[..match_start.min(text.len())];
    let mut lines = prefix.split('\n').peekable();
    let mut visual_lines = 0usize;
    while let Some(line) = lines.next() {
        let char_count = line.chars().count();
        if lines.peek().is_some() {
            // Complete line before a newline.
            visual_lines += ((char_count as f32 / chars_per_line).ceil() as usize).max(1);
        } else {
            // Partial line up to the match itself.
            visual_lines += (char_count as f32 / chars_per_line).floor() as usize;
        }
    }

    header_and_pad + (visual_lines as f32) * line_h
}

impl ThreadView {
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = true;
        let input_focus = self.find_input.read(cx).focus_handle(cx);
        window.focus(&input_focus, cx);
        self.find_input.update(cx, |input, cx| {
            input.select_all(window, cx);
        });
        cx.notify();
    }

    pub(super) fn clear_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = false;
        self.find_debounce_task = None;
        self.find_generation = self.find_generation.wrapping_add(1);
        self.scanning_collapsed = 0;
        self.collapsed_match_counts.clear();
        let had_query = !self.find_query.is_empty();
        self.find_query.clear();
        self.find_matches.clear();
        self.find_cursor = 0;
        if !self.find_input.read(cx).value().is_empty() {
            self.find_input.update(cx, |input, cx| {
                input.set_value(String::new(), window, cx);
            });
        }
        if had_query {
            self.sync_find_highlights(cx);
            if !self.messages.is_empty() {
                self.list_state.remeasure_items(0..self.messages.len());
            }
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(super) fn schedule_find_query(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.find_debounce_task = None;
        if query.is_empty() {
            self.on_find_query_changed(query, window, cx);
            return;
        }
        self.find_debounce_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.find_debounce_task = None;
                this.on_find_query_changed(query, window, cx);
            });
        }));
    }

    pub(super) fn on_find_query_changed(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find_query == query {
            return;
        }
        self.find_query = query;
        self.find_cursor = 0;
        self.collapsed_match_counts.clear();
        self.find_generation = self.find_generation.wrapping_add(1);

        if self.find_query.is_empty() {
            self.find_matches.clear();
            self.scanning_collapsed = 0;
            self.sync_find_highlights(cx);
            if !self.messages.is_empty() {
                self.list_state.remeasure_items(0..self.messages.len());
            }
            cx.notify();
            return;
        }

        self.rebuild_find_matches(cx);
        self.scan_collapsed_for_find(cx);
        if !self.find_matches.is_empty() {
            self.jump_to_current_find_match(window, cx);
        }
        cx.notify();
    }

    fn scan_collapsed_for_find(&mut self, cx: &mut Context<Self>) {
        let collapsed: Vec<(usize, PathBuf)> = self
            .messages
            .iter()
            .enumerate()
            .filter(|&(_ix, slot)| slot.loaded.is_none())
            .map(|(ix, slot)| (ix, slot.meta.path.clone()))
            .collect();
        self.scanning_collapsed = collapsed.len();
        if collapsed.is_empty() {
            return;
        }
        let generation = self.find_generation;
        let query = self.find_query.clone();
        let default_use_text = self.default_use_textview;
        cx.spawn(async move |this, cx| {
            let results: Vec<(usize, usize)> = cx
                .background_executor()
                .spawn(async move {
                    collapsed
                        .into_iter()
                        .filter_map(|(ix, path)| {
                            let email = load_email(&path).ok()?;
                            let use_blitz = email.html.is_some()
                                && !(email.text_html.is_some() && default_use_text);
                            let count = if use_blitz {
                                let html = email.html.as_deref().unwrap_or("");
                                highlight_html_matches(html, &query, None).1
                            } else {
                                count_matches_in_text(&email.plain_text, &query)
                            };
                            (count > 0).then_some((ix, count))
                        })
                        .collect()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.find_generation != generation {
                    return;
                }
                this.scanning_collapsed = 0;
                for (ix, count) in results {
                    if this.messages.get(ix).is_some_and(|s| s.loaded.is_none()) {
                        this.collapsed_match_counts.insert(ix, count);
                    }
                }
                this.rebuild_find_matches(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Recompute the ordered `(message_ix, local_match_ix)` table across all
    /// messages and push highlights into every expanded Blitz view.
    pub(super) fn rebuild_find_matches(&mut self, cx: &mut Context<Self>) {
        let prev_target = self.find_matches.get(self.find_cursor).copied();
        let query = self.find_query.clone();
        let mut counts: Vec<usize> = Vec::with_capacity(self.messages.len());

        if query.is_empty() {
            self.find_matches.clear();
            self.find_cursor = 0;
            self.sync_find_highlights(cx);
            return;
        }

        for (ix, slot) in self.messages.iter().enumerate() {
            let count = match &slot.loaded {
                Some(Ok(loaded)) => {
                    if loaded.uses_blitz() {
                        if let Some(blitz) = &loaded.blitz {
                            blitz.update(cx, |b, cx| b.set_find_highlight(&query, None, cx))
                        } else {
                            0
                        }
                    } else {
                        count_matches_in_text(&loaded.plain_text, &query)
                    }
                }
                Some(Err(_)) => 0,
                None => self.collapsed_match_counts.get(&ix).copied().unwrap_or(0),
            };
            counts.push(count);
        }

        self.find_matches.clear();
        for (msg_ix, count) in counts.into_iter().enumerate() {
            for local_ix in 0..count {
                self.find_matches.push((msg_ix, local_ix));
            }
        }

        if self.find_matches.is_empty() {
            self.find_cursor = 0;
        } else if let Some(prev) = prev_target {
            self.find_cursor = self
                .find_matches
                .iter()
                .position(|&m| m == prev)
                .unwrap_or_else(|| self.find_cursor.min(self.find_matches.len() - 1));
        } else {
            // Start at the first match in or after the currently focused message.
            let focused = self.focused_index;
            self.find_cursor = self
                .find_matches
                .iter()
                .position(|&(m, _)| m >= focused)
                .unwrap_or(0);
        }

        self.sync_find_highlights(cx);
        if !self.messages.is_empty() {
            self.list_state.remeasure_items(0..self.messages.len());
        }
    }

    pub(super) fn active_match_in_message(&self, msg_ix: usize) -> Option<usize> {
        if self.find_query.is_empty() {
            return None;
        }
        self.find_matches
            .get(self.find_cursor)
            .and_then(|&(m, local)| (m == msg_ix).then_some(local))
    }

    fn sync_find_highlights(&mut self, cx: &mut Context<Self>) {
        let query = self.find_query.clone();
        for (ix, slot) in self.messages.iter().enumerate() {
            if let Some(Ok(loaded)) = &slot.loaded
                && let Some(blitz) = &loaded.blitz
            {
                let active = if loaded.uses_blitz() {
                    self.active_match_in_message(ix)
                } else {
                    None
                };
                let q = if loaded.uses_blitz() {
                    query.as_str()
                } else {
                    ""
                };
                blitz.update(cx, |b, cx| {
                    b.set_find_highlight(q, active, cx);
                });
            }
        }
    }

    pub(super) fn step_find_match(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.find_matches.len();
        if len == 0 {
            return;
        }
        self.find_cursor = ((self.find_cursor as isize + delta).rem_euclid(len as isize)) as usize;
        self.jump_to_current_find_match(window, cx);
        cx.notify();
    }

    fn jump_to_current_find_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&(msg_ix, local_ix)) = self.find_matches.get(self.find_cursor) else {
            return;
        };
        self.focused_index = msg_ix;

        // Auto-expand collapsed message containing the match.
        let needs_expand = self.messages.get(msg_ix).is_some_and(|s| !s.expanded);
        if needs_expand {
            self.expand_slot(msg_ix, cx);
            self.rebuild_find_matches(cx);
        } else {
            self.sync_find_highlights(cx);
        }

        let vb = self.list_state.viewport_bounds().size;
        let vh = f32::from(vb.height);
        let vw = f32::from(vb.width);
        let rem_px: f32 = window.rem_size().into();
        // Card header + meta panel above the body, as last painted. A card expanded
        // just now has not been painted: assume the header and a one-row meta panel.
        let body_top = self
            .messages
            .get(msg_ix)
            .and_then(|s| s.body_offset.get())
            .unwrap_or(4.5 * rem_px);

        // Determine the Y offset of the active match within card `msg_ix` so we
        // scroll straight to the match instead of jumping back to the top of a tall email.
        let match_target = self
            .messages
            .get(msg_ix)
            .and_then(|s| s.loaded.as_ref())
            .and_then(|r| r.as_ref().ok())
            .map(|loaded| {
                if loaded.uses_blitz() {
                    (loaded.blitz.clone(), None)
                } else {
                    let y = find_matches_in_text(&loaded.plain_text, &self.find_query)
                        .get(local_ix)
                        .map(|range| {
                            estimate_plain_text_match_y(
                                &loaded.plain_text,
                                range.start,
                                vw,
                                rem_px,
                                body_top,
                            )
                        });
                    (None, y)
                }
            });

        match match_target {
            Some((Some(blitz), _)) => {
                // Body top + top padding (~1rem) plus Blitz's laid-out match Y.
                let match_y = blitz
                    .update(cx, |b, _| b.active_match_y_logical())
                    .map(|y| y + body_top + rem_px);
                if let Some(y) = match_y {
                    let target_offset = (y - (vh * 0.35).max(80.0)).max(0.0);
                    self.smooth.stop();
                    self.list_state.scroll_to(ListOffset {
                        item_ix: msg_ix,
                        offset_in_item: px(target_offset),
                    });
                } else {
                    self.smooth.stop();
                    self.list_state.scroll_to_reveal_item(msg_ix);
                }
            }
            Some((None, Some(match_y))) => {
                let target_offset = (match_y - (vh * 0.35).max(80.0)).max(0.0);
                self.smooth.stop();
                self.list_state.scroll_to(ListOffset {
                    item_ix: msg_ix,
                    offset_in_item: px(target_offset),
                });
            }
            _ => {
                self.smooth.stop();
                self.list_state.scroll_to_reveal_item(msg_ix);
            }
        }
    }

    pub(super) fn render_find_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let bg = theme.secondary;
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.list_hover;
        let danger = theme.danger;

        let total = self.find_matches.len();
        let has_query = !self.find_query.is_empty();
        let (counter_text, no_matches) = if !has_query {
            (String::new(), false)
        } else if total > 0 {
            let cur = self.find_cursor.min(total - 1) + 1;
            let suffix = if self.scanning_collapsed > 0 {
                format!(" (+{} collapsed…)", self.scanning_collapsed)
            } else {
                String::new()
            };
            (format!("{cur}/{total}{suffix}"), false)
        } else if self.scanning_collapsed > 0 {
            (
                format!("Searching {} collapsed…", self.scanning_collapsed),
                false,
            )
        } else {
            ("No matches".to_string(), true)
        };

        let nav_btn = |id: &'static str, icon: &'static str, tip: &'static str, enabled: bool| {
            div()
                .id(id)
                .w_6()
                .h_6()
                .rounded_sm()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .text_color(muted_fg)
                .when(!enabled, |el| el.opacity(0.35))
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                })
                .child(lucide_icon(icon).size_3p5())
        };

        div()
            .id("thread-find-bar")
            .key_context("FindBar")
            .on_action(cx.listener(|this, _: &keymap::FindEscape, window, cx| {
                this.clear_find(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadFind, window, cx| {
                this.open_find(window, cx);
            }))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .py_1p5()
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .child(
                lucide_icon("search")
                    .size_4()
                    .flex_shrink_0()
                    .text_color(muted_fg),
            )
            .child(
                div()
                    .w(rems(22.0))
                    .max_w_full()
                    .child(Input::new(&self.find_input).small().cleanable(true)),
            )
            .when(!counter_text.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if no_matches { danger } else { muted_fg })
                        .child(counter_text),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_0p5()
                    .child(
                        nav_btn("find-prev", "chevron-up", "Previous match (p)", total > 0).when(
                            total > 0,
                            |el| {
                                el.on_click(cx.listener(|this, _, window, cx| {
                                    this.step_find_match(-1, window, cx);
                                }))
                            },
                        ),
                    )
                    .child(
                        nav_btn("find-next", "chevron-down", "Next match (n)", total > 0).when(
                            total > 0,
                            |el| {
                                el.on_click(cx.listener(|this, _, window, cx| {
                                    this.step_find_match(1, window, cx);
                                }))
                            },
                        ),
                    )
                    .child(
                        nav_btn("find-close", "x", "Clear find (Esc)", true).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.clear_find(window, cx);
                            },
                        )),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .text_right()
                    .text_xs()
                    .text_color(muted_fg)
                    .truncate()
                    .child("smart case · Enter keeps · n/p step · Esc clears"),
            )
    }
}
