//! The query bar: editing the search, tag/address completion and query history.

use crate::config::AppConfig;
use crate::icons::lucide_icon;
use crate::menu::{MenuRequest, MenuRun};
use crate::notmuch_db::all_tags as load_all_tags;
use crate::tag_complete::{
    QueryTagTerm, QueryTermKind, accept_query_tag, bare_address, complete_query_tags,
    preview_query_tag, query_tag_term,
};
use crate::toolbar::{self, Tool, ToolbarColors};
use crate::{addresses, keymap, query_history};
use gpui_kit::component::{
    ActiveTheme, Sizable,
    input::{Input, Position},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder;
use std::rc::Rc;

use super::*;

/// Suggestions being walked, and what was typed before.
pub(super) struct QueryWalk {
    typed: String,
    /// Caret (byte) in `typed`.
    caret: usize,
    term: QueryTagTerm,
    candidates: Vec<String>,
    /// The walked-to suggestion; `None` shows what was typed.
    sel: Option<usize>,
}

/// The query history being walked, and what was typed before.
pub(super) struct HistoryWalk {
    /// Saved queries, oldest first, as loaded when the walk started.
    entries: Vec<String>,
    /// Shown entry; `entries.len()` is what was typed.
    pos: usize,
    /// Only entries starting with this are shown.
    prefix: String,
    typed: String,
    /// Caret (byte) in `typed`.
    caret: usize,
}

/// Narrowest the query field gets beside the buttons, in rems.
const QUERY_MIN_REM: f32 = 6.0;

/// While the query field is at least this wide beside all the buttons, it
/// doesn't take the whole row on focus (in rems).
const QUERY_ROOMY_REM: f32 = 24.0;

/// Most suggestions the search bar shows at once.
const QUERY_SUGGESTIONS: usize = 12;

impl ThreadListView {
    /// Whether the query bar has focus.
    pub fn query_focused(&self, window: &Window, cx: &App) -> bool {
        self.query_input
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
    }

    pub fn focus_query_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query_edited = false;
        self.query_walk = None;
        self.history_walk = None;
        self.refresh_all_tags(cx);
        let input_focus = self.query_input.read(cx).focus_handle(cx);
        window.focus(&input_focus, cx);
        self.query_input.update(cx, |input, cx| {
            input.select_all(window, cx);
        });
    }

    pub(super) fn refresh_all_tags(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let tags = cx
                .background_executor()
                .spawn(async { load_all_tags().unwrap_or_default() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.all_tags != tags {
                    this.all_tags = tags;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Look up addresses for a `from:` / `to:` term under the caret (two
    /// characters at least, as in the composer).
    pub(super) fn lookup_addresses(&mut self, cx: &App) {
        let state = self.query_input.read(cx);
        let raw = state.value().to_string();
        self.address_sugg = query_tag_term(&raw, state.cursor())
            .filter(|t| t.kind == QueryTermKind::Address && t.stem.chars().count() >= 2)
            .map(|t| {
                let found = addresses::complete_address(&t.stem, QUERY_SUGGESTIONS);
                (t.stem, found)
            });
    }

    /// The query, the completable term under the caret, and its suggestions:
    /// tag names, or `Name <addr>` labels for `from:` / `to:`.
    fn query_completion(&self, cx: &App) -> Option<(String, QueryTagTerm, Vec<String>)> {
        if !self.query_edited || self.history_walk.is_some() {
            return None;
        }
        // While walking, the list stays the one for what was typed.
        if let Some(walk) = &self.query_walk {
            return Some((
                walk.typed.clone(),
                walk.term.clone(),
                walk.candidates.clone(),
            ));
        }
        let state = self.query_input.read(cx);
        let raw = state.value().to_string();
        let caret = state.cursor();
        let term = query_tag_term(&raw, caret)?;
        let candidates = match term.kind {
            QueryTermKind::Tag => complete_query_tags(&term.stem, &self.all_tags),
            QueryTermKind::Address => match &self.address_sugg {
                Some((stem, found)) if *stem == term.stem => found.clone(),
                _ => Vec::new(),
            },
        };
        if candidates.is_empty() {
            None
        } else {
            Some((raw, term, candidates))
        }
    }

    /// Walk the suggestions: put the next (`delta` 1) or previous (-1) one in
    /// the query, and past either end what was typed.
    /// False when there are no suggestions to walk.
    fn step_query_suggestion(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.query_walk.is_none() {
            let Some((typed, term, mut candidates)) = self.query_completion(cx) else {
                return false;
            };
            candidates.truncate(QUERY_SUGGESTIONS);
            let caret = self.query_input.read(cx).cursor();
            self.query_walk = Some(QueryWalk {
                typed,
                caret,
                term,
                candidates,
                sel: None,
            });
        }
        let Some(walk) = self.query_walk.as_mut() else {
            return false;
        };
        // Positions 0..n are the suggestions, n is what was typed.
        let n = walk.candidates.len() as isize;
        let cur = walk.sel.map_or(n, |i| i as isize);
        let next = (cur + delta).rem_euclid(n + 1);
        walk.sel = (next < n).then_some(next as usize);
        let (text, caret) = match walk.sel {
            Some(ix) => {
                let value = match walk.term.kind {
                    QueryTermKind::Tag => walk.candidates[ix].as_str(),
                    QueryTermKind::Address => bare_address(&walk.candidates[ix]),
                };
                preview_query_tag(&walk.typed, &walk.term, value)
            }
            None => (walk.typed.clone(), walk.caret),
        };
        self.set_query_text(text, caret, window, cx);
        true
    }

    /// Show the next older (`dir` -1) or newer (+1) query from the history,
    /// fish-style: only those starting with what was typed (all of them while
    /// the query bar's text is untouched). Newer past the last one brings
    /// back what was typed.
    fn step_history(&mut self, dir: isize, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.query_input.read(cx);
        let shown = state.value().to_string();
        let walk = match self.history_walk.take() {
            Some(walk) => walk,
            None => {
                let entries = query_history::load();
                HistoryWalk {
                    pos: entries.len(),
                    entries,
                    prefix: if self.query_edited {
                        shown.clone()
                    } else {
                        String::new()
                    },
                    typed: shown.clone(),
                    caret: state.cursor(),
                }
            }
        };
        let Some(pos) = query_history::step(&walk.entries, walk.pos, dir, &walk.prefix, &shown)
        else {
            if walk.pos < walk.entries.len() {
                self.history_walk = Some(walk);
            }
            return;
        };
        if pos == walk.entries.len() {
            self.set_query_text(walk.typed, walk.caret, window, cx);
            return;
        }
        let text = walk.entries[pos].clone();
        let end = text.len();
        self.history_walk = Some(HistoryWalk { pos, ..walk });
        self.set_query_text(text, end, window, cx);
    }

    /// Put back what was typed before walking the history. False when not walking.
    fn cancel_history_walk(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(walk) = self.history_walk.take() else {
            return false;
        };
        self.set_query_text(walk.typed, walk.caret, window, cx);
        true
    }

    /// Put back what was typed before walking. False when not walking.
    fn cancel_query_walk(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(walk) = self.query_walk.take() else {
            return false;
        };
        self.set_query_text(walk.typed, walk.caret, window, cx);
        true
    }

    /// Set the query text (no change event) with the caret at `caret_byte`.
    fn set_query_text(
        &mut self,
        text: String,
        caret_byte: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let col = text[..caret_byte].encode_utf16().count() as u32;
        self.query_input.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.set_cursor_position(Position::new(0, col), window, cx);
        });
        cx.notify();
    }

    /// Accept suggestion `explicit_ix`, else the walked-to one, else the first:
    /// it goes in with a space after, and the suggestions close.
    fn accept_query_suggestion(
        &mut self,
        explicit_ix: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((typed, term, candidates)) = self.query_completion(cx) else {
            return;
        };
        let shown_len = candidates.len().min(QUERY_SUGGESTIONS);
        if shown_len == 0 {
            return;
        }
        let walked = self.query_walk.take().and_then(|w| w.sel);
        let ix = explicit_ix.or(walked).unwrap_or(0).min(shown_len - 1);
        let value = match term.kind {
            QueryTermKind::Tag => candidates[ix].as_str(),
            QueryTermKind::Address => bare_address(&candidates[ix]),
        };
        let (next, caret_byte) = accept_query_tag(&typed, &term, value);
        self.address_sugg = None;
        self.set_query_text(next, caret_byte, window, cx);
    }

    pub(super) fn render_query_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // Beside the preview, the list (query bar included) underlines its
        // toolbar while it has focus.
        let pane_focused = AppConfig::global(cx).preview_pane
            && (self.focus_handle.contains_focused(window, cx) || self.query_focused(window, cx));
        let theme = cx.theme();
        let border = theme.border;
        let bg = theme.secondary;
        let muted_fg = theme.muted_foreground;
        let active_fg = theme.list_active_border;

        let primary = theme.primary;
        let primary_fg = theme.primary_foreground;

        let targets = self.target_rows();
        let has_sel = !targets.is_empty();
        let mark_count = self.marked.len();
        let target_suffix = if mark_count > 1 {
            format!(" ({mark_count} threads)")
        } else {
            String::new()
        };
        let in_inbox = targets.iter().any(|r| r.tags.iter().any(|t| t == "inbox"));
        let is_spam = has_sel && targets.iter().all(|r| r.tags.iter().any(|t| t == "spam"));
        let is_deleted = has_sel
            && targets
                .iter()
                .all(|r| r.tags.iter().any(|t| t == "deleted"));
        let is_unread = targets.iter().any(|r| r.unread);
        let is_flagged = targets
            .iter()
            .any(|r| r.tags.iter().any(|t| t == "flagged"));

        let weak = cx.weak_entity();
        // Runs `f` on this list (from a button, or the overflow menu).
        let on = |f: fn(&mut Self, &mut Context<Self>)| {
            let weak = weak.clone();
            MenuRun::new(move |_, cx| {
                let _ = weak.update(cx, f);
            })
        };

        let mark_pill = (mark_count > 0).then(|| {
            let clear_tip = format!(
                "Clear {mark_count} marked thread{} (Esc)",
                if mark_count == 1 { "" } else { "s" }
            );
            div()
                .id("tb-clear-marks")
                .h_6()
                .px_2()
                .flex_shrink_0()
                .rounded_full()
                .bg(primary)
                .text_color(primary_fg)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .hover(move |s| s.opacity(0.85))
                .tooltip(move |window, cx| Tooltip::new(clear_tip.clone()).build(window, cx))
                .on_click(cx.listener(|this, _, _, cx| this.clear_marks(cx)))
                .child(format!("{mark_count}"))
                .child(lucide_icon("x").size_3().text_color(primary_fg))
        });

        let tools = vec![
            Tool::button(
                "tb-archive",
                if in_inbox { "archive" } else { "inbox" },
                format!(
                    "{}{target_suffix}",
                    if in_inbox {
                        "Archive (a)"
                    } else {
                        "Move to inbox (a)"
                    }
                ),
                false,
                has_sel,
                on(|this, cx| {
                    this.toggle_tag_on_targets("inbox", "Moved to inbox", "Archived", true, cx)
                }),
            ),
            Tool::button(
                "tb-spam",
                "octagon-alert",
                format!(
                    "{}{target_suffix}",
                    if is_spam {
                        "Not spam (S)"
                    } else {
                        "Mark spam (S)"
                    }
                ),
                is_spam,
                has_sel,
                on(|this, cx| {
                    this.toggle_exclude_tag_on_targets("spam", "Marked spam", "Removed spam", cx)
                }),
            ),
            Tool::button(
                "tb-delete",
                "trash",
                format!(
                    "{}{target_suffix}",
                    if is_deleted {
                        "Undelete (D)"
                    } else {
                        "Delete (D)"
                    }
                ),
                is_deleted,
                has_sel,
                on(|this, cx| {
                    this.toggle_exclude_tag_on_targets("deleted", "Marked deleted", "Undeleted", cx)
                }),
            ),
            Tool::Sep,
            Tool::button(
                "tb-unread",
                if is_unread { "mail-open" } else { "mail" },
                format!(
                    "{}{target_suffix}",
                    if is_unread {
                        "Mark read (N)"
                    } else {
                        "Mark unread (N)"
                    }
                ),
                is_unread,
                has_sel,
                on(|this, cx| {
                    this.toggle_tag_on_targets("unread", "Marked unread", "Marked read", false, cx)
                }),
            ),
            Tool::button(
                "tb-flag",
                "star",
                format!(
                    "{}{target_suffix}",
                    if is_flagged { "Unflag (*)" } else { "Flag (*)" }
                ),
                is_flagged,
                has_sel,
                on(|this, cx| {
                    this.toggle_tag_on_targets("flagged", "Flagged", "Unflagged", false, cx)
                }),
            ),
            Tool::button(
                "tb-tags",
                "tag",
                format!("Edit tags (l){target_suffix}"),
                false,
                has_sel,
                on(|this, cx| this.edit_tags_on_targets(cx)),
            ),
            Tool::Sep,
            Tool::button(
                "tb-refresh",
                "refresh-cw",
                "Refresh ($ / r)",
                false,
                true,
                on(|this, cx| this.refresh(cx)),
            ),
            Tool::button(
                "tb-undo",
                "undo-2",
                "Undo last tag change (u)",
                false,
                true,
                MenuRun::new(|window, cx| window.dispatch_action(Box::new(keymap::UndoTag), cx)),
            ),
            Tool::button(
                "tb-save-search",
                "bookmark-plus",
                "Save current search (W)",
                false,
                true,
                MenuRun::new(|window, cx| {
                    window.dispatch_action(Box::new(keymap::SaveCurrentSearch), cx)
                }),
            ),
        ];

        let input_focused = self
            .query_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        // Room in the row besides the query: padding, search icon, marks
        // pill, and the gaps between.
        let row_rem = toolbar::to_rems(self.toolbar_width.get(), window);
        let fixed_rem = 1.5 + 1.0 + 0.5 + 0.5 + if mark_count > 0 { 3.0 + 0.5 } else { 0.0 };
        let cramped =
            row_rem.is_some_and(|w| w - fixed_rem - toolbar::row_rem(&tools) < QUERY_ROOMY_REM);
        let suggest_strip = if input_focused {
            self.query_completion(cx).map(|(_, term, candidates)| {
                const MAX_SHOWN: usize = QUERY_SUGGESTIONS;
                let is_dark = theme.is_dark();
                let cfg = AppConfig::global(cx);
                let total = candidates.len();
                let shown: Vec<String> = candidates.into_iter().take(MAX_SHOWN).collect();
                let sel_ix = self.query_walk.as_ref().and_then(|w| w.sel);

                let mut pills = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .flex_1()
                    .min_w_0();

                for (ix, tag) in shown.iter().enumerate() {
                    let (pill_bg, pill_fg, label) = match term.kind {
                        QueryTermKind::Tag => {
                            let (bg, fg) = tag_colors(tag, is_dark, cfg);
                            (bg, fg, format!("{}{tag}", term.lead))
                        }
                        QueryTermKind::Address => (theme.muted, theme.foreground, tag.clone()),
                    };
                    let is_sel = sel_ix == Some(ix);
                    pills = pills.child(
                        div()
                            .id(("query-sug-tag", ix))
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(pill_bg)
                            .text_color(pill_fg)
                            .text_xs()
                            .cursor_pointer()
                            .border_2()
                            .border_color(if is_sel {
                                active_fg
                            } else {
                                transparent_black()
                            })
                            .when(is_sel, |el| el.font_weight(FontWeight::BOLD))
                            .when(!is_sel, |el| el.hover(|s| s.opacity(0.85)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.accept_query_suggestion(Some(ix), window, cx);
                                }),
                            )
                            .child(label),
                    );
                }
                if total > MAX_SHOWN {
                    pills = pills.child(
                        div()
                            .text_xs()
                            .text_color(muted_fg)
                            .child(format!("+{} more", total - MAX_SHOWN)),
                    );
                }

                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_3()
                    .py_1p5()
                    .bg(bg)
                    .border_t_1()
                    .border_color(border.opacity(0.6))
                    .child(pills)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(muted_fg)
                            .child("↑/↓ choose · Tab accept · Esc back"),
                    )
            })
        } else {
            None
        };

        div()
            .key_context("QueryBar")
            .on_action(cx.listener(|this, _: &keymap::QueryEscape, window, cx| {
                if this.cancel_query_walk(window, cx) || this.cancel_history_walk(window, cx) {
                    return;
                }
                this.query_edited = false;
                window.focus(&this.focus_handle, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &keymap::ListSearch, window, cx| {
                this.focus_query_bar(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::CompleteAccept, window, cx| {
                this.accept_query_suggestion(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::CompleteNext, window, cx| {
                if !this.step_query_suggestion(1, window, cx) {
                    this.step_history(1, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::CompletePrev, window, cx| {
                if !this.step_query_suggestion(-1, window, cx) {
                    this.step_history(-1, window, cx);
                }
            }))
            .relative()
            .flex()
            .flex_col()
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .when(pane_focused, |el| el.child(toolbar::focus_line(cx)))
            .child(
                // The buttons keep their room and the query takes what is left
                // (6rem at least; buttons that don't fit go into "⋯"). When
                // that leaves it cramped, the query takes the whole row while
                // it has focus. The row has one fixed height (the buttons'
                // 1.75rem and its padding), so hiding them moves nothing below.
                div()
                    .relative()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .flex_shrink_0()
                    .h(rems(1.75 + 2.0 * 0.375))
                    .child(toolbar::width_probe(
                        self.toolbar_width.clone(),
                        cx.entity_id(),
                    ))
                    .child(
                        lucide_icon("search")
                            .size_4()
                            .flex_shrink_0()
                            .text_color(muted_fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(rems(QUERY_MIN_REM))
                            .child(Input::new(&self.query_input).small().cleanable(true)),
                    )
                    .when(!input_focused || !cramped, |el| {
                        let avail = row_rem.map(|w| w - fixed_rem - QUERY_MIN_REM);
                        let (shown, overflow) = toolbar::split(tools, avail);
                        let weak = cx.weak_entity();
                        let open_menu: Rc<dyn Fn(MenuRequest, &mut Window, &mut App)> =
                            Rc::new(move |req, _, cx| {
                                let _ = weak.update(cx, |_, cx| {
                                    cx.emit(ThreadListEvent::OpenContextMenu(req))
                                });
                            });
                        el.when_some(mark_pill, |el, pill| el.child(pill))
                            .child(toolbar::render(
                                shown,
                                overflow,
                                ToolbarColors::from_theme(cx),
                                open_menu,
                            ))
                    }),
            )
            .when_some(suggest_strip, |el, strip| el.child(strip))
    }
}
