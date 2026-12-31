//! Find-in-thread: matching across messages, highlighting, and the find bar.

use crate::icons::lucide_icon;
use crate::keymap;
use crate::mail::find::{count_matches_in_text, highlight_html_matches};
use crate::mail::message::load_email;
use crate::text_style::match_backgrounds;
use gpui_kit::base::{CaretAffinity, RangeHighlight, RenderedText};
use gpui_kit::component::{ActiveTheme, input::Input, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::*;

/// Where the matches of a query are in the text drawn, and which of them is
/// highlighted as the current one.
pub(super) struct Highlighted {
    text: RenderedText,
    query: String,
    ranges: Vec<Option<Range<usize>>>,
    current: Option<usize>,
}

/// A match in plain text to scroll to.
pub(super) struct Reveal {
    msg_ix: usize,
    /// In the text find searches.
    at: Range<usize>,
    /// How far below the top of the view it goes; a third of the way down if
    /// not given.
    top: Option<f32>,
    asked: Instant,
    /// Where the view was then.
    from: (usize, f32),
    tries: usize,
}

impl ThreadView {
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = true;
        let input_focus = self.find_input.read(cx).focus_handle(cx);
        window.focus(&input_focus, cx);
        self.find_input.update(cx, |input, cx| {
            input.select_all(window, cx);
        });
        // Ready by the time there is something to highlight.
        for ix in 0..self.messages.len() {
            self.prepare_long_text(ix, cx);
        }
        cx.notify();
    }

    pub(super) fn clear_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_found_quotes(cx);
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

    /// When the find ends: fold the quotes it opened, except the one the
    /// current match is in, which stays where it is.
    fn close_found_quotes(&mut self, cx: &mut Context<Self>) {
        let current = self.find_matches.get(self.find_cursor).copied();
        self.find_reveal = None;
        for ix in 0..self.messages.len() {
            let Some(Ok(loaded)) = &self.messages[ix].loaded else {
                continue;
            };
            if loaded.found_quotes.is_empty() {
                continue;
            }
            let at = current
                .filter(|&(msg_ix, _)| msg_ix == ix)
                .and_then(|(_, local)| loaded.find_in_text(&self.find_query).get(local).cloned());
            let top = at
                .as_ref()
                .and_then(|at| self.painted_match_top(ix, at, cx));
            let Some(Ok(loaded)) = &mut self.messages[ix].loaded else {
                continue;
            };
            let before = loaded.shown_quotes();
            let found = std::mem::take(&mut loaded.found_quotes);
            let fold = at.as_ref().and_then(|at| loaded.fold_of(at));
            if let Some(fold) = fold.filter(|fold| found.contains(fold)) {
                loaded.open_quotes.insert(fold);
            }
            if loaded.shown_quotes() == before {
                continue;
            }
            let viewport = f32::from(self.list_state.viewport_bounds().size.height);
            if let (Some(at), Some(top)) = (at, top.filter(|top| (0.0..viewport).contains(top))) {
                self.reveal(ix, at, Some(top), cx);
            }
            self.show_quotes(ix, cx);
        }
    }

    /// Open the long quotes of message `ix` that have matches, and fold the
    /// ones opened for the last query.
    fn open_found_quotes(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(Ok(loaded)) = &mut self.messages[ix].loaded else {
            return;
        };
        if !loaded.shows_text() || !loaded.has_folds() {
            return;
        }
        let before = loaded.shown_quotes();
        loaded.found_quotes = loaded
            .find_in_text(&self.find_query)
            .iter()
            .filter_map(|at| loaded.fold_of(at))
            .collect();
        if loaded.shown_quotes() != before {
            self.show_quotes(ix, cx);
        }
    }

    /// Highlight the matches in the plain text of message `ix`, if it shows
    /// and is parsed; called again when it is.
    pub(super) fn highlight_text(&mut self, ix: usize, cx: &mut Context<Self>) {
        let current = self.active_match_in_message(ix);
        let Some(Some(Ok(loaded))) = self.messages.get_mut(ix).map(|s| s.loaded.as_mut()) else {
            return;
        };
        let (Some(rich), Some(state)) = (&loaded.rich_text, &loaded.text_state) else {
            return;
        };
        let matches = loaded.find_in_text(&self.find_query);
        if matches.is_empty() || !loaded.shows_text() {
            if loaded.highlighted.take().is_some() {
                state.update(cx, |state, cx| state.clear_range_highlights(cx));
            }
            return;
        }
        if !loaded.is_markdown {
            self.prepare_long_text(ix, cx);
            return;
        }
        if state.read(cx).is_parsing() {
            return;
        }
        let text = state.read(cx).rendered_text();
        let last = loaded.highlighted.take();
        let last = last.filter(|last| last.text == text && last.query == self.find_query);
        if last.as_ref().is_some_and(|last| last.current == current) {
            loaded.highlighted = last;
            return;
        }
        let ranges = match last {
            Some(last) => last.ranges,
            None => {
                let search = loaded.search.get_or_init(|| rich.search_text());
                rich.rendered_ranges(search, &matches, &loaded.shown_quotes(), text.as_str())
            }
        };
        let (other_color, current_color) = match_backgrounds(cx);
        let highlights: Vec<_> = ranges
            .iter()
            .enumerate()
            .filter_map(|(n, range)| {
                let is_current = current == Some(n);
                let color = if is_current {
                    current_color
                } else {
                    other_color
                };
                Some(RangeHighlight::new(range.clone()?, color))
            })
            .collect();
        let state = state.clone();
        // Before the state changes, which calls this again.
        loaded.highlighted = Some(Highlighted {
            text,
            query: self.find_query.clone(),
            ranges,
            current,
        });
        state.update(cx, |state, cx| {
            // Only fails for ranges of another text.
            let _ = state.set_range_highlights(highlights, cx);
        });
    }

    /// Make the Markdown of message `ix`'s text if it is so long that it shows
    /// as HTML, and show that once it is parsed: it takes a while, and looks
    /// the same.
    fn prepare_long_text(&mut self, ix: usize, cx: &mut Context<Self>) {
        let slot = &mut self.messages[ix];
        let Some(Ok(loaded)) = &mut slot.loaded else {
            return;
        };
        if loaded.is_markdown || loaded.next_text.is_some() || !loaded.shows_text() {
            return;
        }
        let Some(rich) = &loaded.rich_text else {
            return;
        };
        let open = loaded.shown_quotes();
        let markdown = rich.markdown(Some(&open));
        let state = cx.new(|cx| TextViewState::markdown(&markdown, cx));
        let id = slot.meta.id.clone();
        let sub = cx.observe(&state, move |this, state, cx| {
            if !state.read(cx).is_parsing() {
                this.show_prepared_text(&id, &open, cx);
            }
        });
        let parsed = !state.read(cx).is_parsing();
        loaded.next_text = Some((state.clone(), sub));
        if parsed {
            state.update(cx, |_, cx| cx.notify());
        }
    }

    fn show_prepared_text(&mut self, id: &str, open: &HashSet<usize>, cx: &mut Context<Self>) {
        let Some(ix) = self.messages.iter().position(|s| s.meta.id == id) else {
            return;
        };
        let Some(Ok(loaded)) = &mut self.messages[ix].loaded else {
            return;
        };
        let Some((state, _)) = loaded.next_text.take() else {
            return;
        };
        loaded._text_sub = Some(Self::watch_text(id.to_string(), &state, cx));
        loaded.text_state = Some(state);
        loaded.is_markdown = true;
        if loaded.shown_quotes() != *open {
            self.show_quotes(ix, cx);
        }
        self.remeasure_message(id, cx);
        self.highlight_text(ix, cx);
    }

    /// Scroll to `at` in message `msg_ix`'s text once it is drawn.
    fn reveal(
        &mut self,
        msg_ix: usize,
        at: Range<usize>,
        top: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        self.find_reveal = Some(Reveal {
            msg_ix,
            at,
            top,
            asked: Instant::now(),
            from: self.scroll_position(),
            tries: 0,
        });
        self.record_text_positions(msg_ix, cx);
        cx.notify();
    }

    /// Have the text of message `ix` tell where it is painted.
    fn record_text_positions(&self, ix: usize, cx: &mut Context<Self>) {
        if let Some(Ok(loaded)) = &self.messages[ix].loaded
            && let Some(state) = &loaded.text_state
        {
            state.update(cx, |state, cx| state.set_hit_testable(true, cx));
        }
    }

    fn scroll_position(&self) -> (usize, f32) {
        let top = self.list_state.logical_scroll_top();
        (top.item_ix, top.offset_in_item.into())
    }

    pub(super) fn reveals_in(&self, msg_ix: usize) -> bool {
        self.find_reveal
            .as_ref()
            .is_some_and(|reveal| reveal.msg_ix == msg_ix)
    }

    /// Where `at` in message `ix`'s text is drawn; `None` in a folded quote.
    fn rendered_match(&self, ix: usize, at: &Range<usize>, cx: &App) -> Option<Range<usize>> {
        let Some(Ok(loaded)) = &self.messages.get(ix)?.loaded else {
            return None;
        };
        let text = loaded.text_state.as_ref()?.read(cx).rendered_text();
        loaded
            .rich_text
            .as_ref()?
            .rendered_ranges(
                loaded.search()?,
                std::slice::from_ref(at),
                &loaded.shown_quotes(),
                text.as_str(),
            )
            .pop()?
    }

    /// How far below the top of the view `at` in message `ix`'s text was last
    /// painted.
    fn painted_match_top(&self, ix: usize, at: &Range<usize>, cx: &App) -> Option<f32> {
        let range = self.rendered_match(ix, at, cx)?;
        let Some(Ok(loaded)) = &self.messages[ix].loaded else {
            return None;
        };
        let state = loaded.text_state.as_ref()?.read(cx);
        let source = source_offset(&state.rendered_text(), range.start)?;
        let bounds = state.bounds_for_source_offset(source, CaretAffinity::Downstream)?;
        Some(f32::from(
            bounds.top() - self.list_state.viewport_bounds().top(),
        ))
    }

    /// The message with the match to scroll to was painted.
    pub(super) fn reveal_text_match(&mut self, msg_ix: usize, cx: &mut Context<Self>) {
        // Enough for the list to measure what it scrolls past.
        const TRIES: usize = 10;
        const PATIENCE: Duration = Duration::from_millis(500);
        let Some(mut reveal) = self.find_reveal.take_if(|r| r.msg_ix == msg_ix) else {
            return;
        };
        let Some(Some(Ok(loaded))) = self.messages.get(msg_ix).map(|s| s.loaded.as_ref()) else {
            return;
        };
        let Some(state) = loaded.text_state.clone().filter(|_| loaded.shows_text()) else {
            return;
        };
        if !loaded.is_markdown || state.read(cx).is_parsing() {
            // The end of the parsing draws it again.
            self.find_reveal = Some(reveal);
            return;
        }
        // Scrolled elsewhere while very long text was parsed.
        let waited = reveal.tries == 0 && reveal.asked.elapsed() > PATIENCE;
        if waited && self.scroll_position() != reveal.from {
            return;
        }
        if let Some(top) = self.painted_match_top(msg_ix, &reveal.at, cx) {
            let viewport = f32::from(self.list_state.viewport_bounds().top());
            let y = top + viewport - self.messages[msg_ix].card_top.get();
            match reveal.top {
                Some(top) => self.scroll_to_y(msg_ix, y - top),
                None => self.scroll_to_match(msg_ix, y),
            }
            cx.notify();
            return;
        }
        // Text far out of view isn't painted: have it scrolled there first.
        reveal.tries += 1;
        if reveal.tries > TRIES {
            return;
        }
        if reveal.tries == 1
            && let Some(range) = self.rendered_match(msg_ix, &reveal.at, cx)
        {
            state.update(cx, |state, cx| {
                state.set_hit_testable(true, cx);
                let _ = state.reveal_range(range, cx);
            });
        }
        self.find_reveal = Some(reveal);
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
        if query.is_empty() {
            self.close_found_quotes(cx);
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

        for ix in 0..self.messages.len() {
            self.open_found_quotes(ix, cx);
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
                                && !(email.rich_text.is_some() && default_use_text);
                            let count = if use_blitz {
                                let html = email.html.as_deref().unwrap_or("");
                                highlight_html_matches(html, &query, None).1
                            } else {
                                let text = email.rich_text?.search_text().text;
                                count_matches_in_text(&text, &text_query(&query))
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
                        loaded.find_in_text(&query).len()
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
        for ix in 0..self.messages.len() {
            self.highlight_text(ix, cx);
        }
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
            self.open_found_quotes(msg_ix, cx);
            self.rebuild_find_matches(cx);
        } else {
            self.sync_find_highlights(cx);
        }

        self.smooth.stop();
        self.find_reveal = None;
        let blitz = self
            .messages
            .get(msg_ix)
            .and_then(|s| s.loaded.as_ref())
            .and_then(|r| r.as_ref().ok())
            .map(|loaded| loaded.blitz.clone().filter(|_| loaded.uses_blitz()));
        match blitz {
            Some(Some(blitz)) => {
                let rem_px: f32 = window.rem_size().into();
                // Card header + meta panel above the body, as last painted. A card
                // expanded just now has not been painted: assume the header and a
                // one-row meta panel.
                let body_top = self.messages[msg_ix]
                    .body_offset
                    .get()
                    .unwrap_or(4.5 * rem_px);
                // Body top + top padding (~1rem) plus Blitz's laid-out match Y.
                match blitz.update(cx, |b, _| b.active_match_y_logical()) {
                    Some(y) => self.scroll_to_match(msg_ix, y + body_top + rem_px),
                    None => self.list_state.scroll_to_reveal_item(msg_ix),
                }
            }
            // Plain text knows where the match is once it is painted: have the
            // message drawn, then `render_plain_body` scrolls to the match.
            Some(None) => {
                let Some(Ok(loaded)) = &mut self.messages[msg_ix].loaded else {
                    return;
                };
                let Some(at) = loaded.find_in_text(&self.find_query).get(local_ix).cloned() else {
                    return;
                };
                // Folded by hand since.
                if let Some(fold) = loaded.fold_of(&at)
                    && !loaded.shown_quotes().contains(&fold)
                {
                    loaded.found_quotes.insert(fold);
                    self.show_quotes(msg_ix, cx);
                }
                let viewport = self.list_state.viewport_bounds();
                let drawn = self
                    .list_state
                    .bounds_for_item(msg_ix)
                    .is_some_and(|item| item.intersects(&viewport));
                if !drawn {
                    self.scroll_to_match(msg_ix, 0.0);
                }
                self.reveal(msg_ix, at, None, cx);
            }
            None => self.list_state.scroll_to_reveal_item(msg_ix),
        }
    }

    /// Scroll to a match `y` px below the top of message `msg_ix`'s card, a
    /// third of the way down the view.
    fn scroll_to_match(&self, msg_ix: usize, y: f32) {
        let vh = f32::from(self.list_state.viewport_bounds().size.height);
        self.scroll_to_y(msg_ix, y - (vh * 0.35).max(80.0));
    }

    /// Scroll so that the view starts `y` px below the top of message
    /// `msg_ix`'s card.
    fn scroll_to_y(&self, msg_ix: usize, y: f32) {
        self.list_state.scroll_to(ListOffset {
            item_ix: msg_ix,
            offset_in_item: px((y + card_gap(msg_ix)).max(0.0)),
        });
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

/// The offset in the Markdown source of the character at `at` of `text`.
fn source_offset(text: &RenderedText, at: usize) -> Option<usize> {
    let source = text.source();
    // The least that renders up to that character.
    let (mut low, mut high) = (0, source.len());
    while low < high {
        let mid = source.floor_char_boundary(low + (high - low) / 2);
        let renders = text
            .range_for_source(0..mid)
            .is_some_and(|range| range.end > at);
        if renders {
            high = mid;
        } else {
            low = source.ceil_char_boundary(mid + 1);
        }
    }
    // It ends there: its start is before it.
    let end = source.ceil_char_boundary(high);
    let start = source[..end].char_indices().next_back()?.0;
    (end <= source.len()).then_some(start)
}
