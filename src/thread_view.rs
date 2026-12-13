//! Astroid-style multi-message thread view inside a single GPUI scroll container.
//!
//! GPUI patterns illustrated here:
//! - Lazy per-card mounting: collapsed messages are 100% pure GPUI (zero Blitz
//!   or Maildir I/O cost until expanded); collapsing drops GPU textures cleanly.
//! - Auto-height tiled `BlitzMailView` (`BlitzSizing::AutoHeight`) stacked
//!   alongside native GPUI `TextView` cards with no nested scrollbars.
//! - Scoped `key_context("ThreadView")` actions (`j`/`k`/`n`/`p`, `Enter`/`Space`,
//!   `e` expand/collapse all, `q`/`Esc` back to thread list).

use crate::attachments::{
    AttachmentMeta, AttachmentOp, attachment_icon, attachment_kind, format_size,
    list_attachments_from_file,
};
use crate::blitz_view::{BlitzMailView, BlitzSizing, BlitzViewEvent};
use crate::config::AppConfig;
use crate::find::{count_matches_in_text, find_matches_in_text, highlight_html_matches};
use crate::icons::lucide_icon;
use crate::keymap::{
    AttachClose, AttachDown, AttachOpen, AttachSave, AttachSaveAll, AttachSaveAs, AttachSelect1,
    AttachSelect2, AttachSelect3, AttachSelect4, AttachSelect5, AttachSelect6, AttachSelect7,
    AttachSelect8, AttachSelect9, AttachUp, FindEscape, ThreadArchive, ThreadAttachments,
    ThreadBottom, ThreadClose, ThreadDelete, ThreadEditTags, ThreadFind, ThreadHalfPageDown,
    ThreadHalfPageUp, ThreadMarkAll, ThreadNextMessage, ThreadNextThread, ThreadNextUnread,
    ThreadPageDown, ThreadPageUp, ThreadPrevMessage, ThreadPrevThread, ThreadPrevUnread,
    ThreadRemoteImages, ThreadScrollDown, ThreadScrollUp, ThreadSender, ThreadSpam,
    ThreadToggleAll, ThreadToggleFlag, ThreadToggleHtml, ThreadToggleMark, ThreadToggleMessage,
    ThreadToggleUnread, ThreadTop, ThreadVisual, UndoTag, ZoomReset,
};
use crate::mail::load_email;
use crate::notmuch_db::{TagUpdate, ThreadDetail, ThreadMessageMeta, from_sender_query};
use crate::thread_list::{render_status_icons, tag_colors};
use crate::zoom::AppZoom;
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::Button,
    input::{Input, InputEvent, InputState},
    scroll::Scrollbar,
    text::{TextView, TextViewState},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// Events emitted from `ThreadView` to `AppView`.
pub enum ThreadViewEvent {
    Close,
    /// Step to next (`+1`, `J`) or previous (`-1`, `K`) thread in the list.
    StepThread(isize),
    MutateThreadTags {
        thread_id: String,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
    },
    MutateMessagesTags {
        thread_id: String,
        message_ids: Vec<String>,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
    },
    PromptMessagesTags {
        thread_id: String,
        message_ids: Vec<String>,
        title: String,
        subtitle: String,
        current_tags: Vec<String>,
    },
    /// Open a new search tab for a query (e.g. `F` — more from this sender).
    OpenSearchNewTab(String),
    /// Perform an open / save / save-as / save-all action on a message's attachments.
    AttachmentAction {
        message_path: PathBuf,
        index: usize,
        name: String,
        op: AttachmentOp,
    },
    /// Open right-click context menu for an attachment chip or bar row.
    OpenAttachmentMenu {
        message_path: PathBuf,
        index: usize,
        name: String,
        total_count: usize,
        position: Point<Pixels>,
    },
}

struct AttachmentBarState {
    message_path: PathBuf,
    items: Vec<AttachmentMeta>,
    cursor: usize,
    error: Option<String>,
    focus_handle: FocusHandle,
}

struct LoadedMessage {
    /// Persistent `TextViewState` entity built strictly from the email's genuine
    /// `text/plain` part (or `html2text` conversion for HTML-only emails).
    text_state: Option<Entity<TextViewState>>,
    /// Plain-text body string used for smart-case in-thread find and
    /// `StyledText` match highlighting when find is active.
    plain_text: String,
    /// Built strictly from the email's genuine `text/html` part, rendered by Blitz.
    blitz: Option<Entity<BlitzMailView>>,
    /// When a message has both HTML and plain-text parts, toggles between them (`H`).
    show_text: bool,
    /// Downloadable/openable MIME attachments parsed from this message.
    attachments: Vec<AttachmentMeta>,
    /// Keeps height-change observers alive for the lifetime of this loaded card.
    _subscriptions: Vec<Subscription>,
}

impl LoadedMessage {
    fn can_toggle(&self) -> bool {
        self.blitz.is_some() && self.text_state.is_some()
    }

    fn uses_blitz(&self) -> bool {
        !self.show_text && self.blitz.is_some() || (self.text_state.is_none() && self.blitz.is_some())
    }
}

struct MessageSlot {
    meta: ThreadMessageMeta,
    expanded: bool,
    loaded: Option<Result<LoadedMessage, String>>,
}

pub struct ThreadView {
    focus_handle: FocusHandle,
    list_state: ListState,
    thread_id: String,
    subject: String,
    messages: Vec<MessageSlot>,
    focused_index: usize,
    /// Message IDs explicitly marked for bulk message-level actions (`t`, `T`, `v`).
    marked: HashSet<String>,
    /// Active visual range selection `(anchor_index, base_marked_before_visual)`.
    visual: Option<(usize, HashSet<String>)>,
    allow_remote_images: bool,
    default_use_textview: bool,
    find_open: bool,
    find_input: Entity<InputState>,
    _find_sub: Subscription,
    find_query: String,
    /// `(message_ix, local_match_ix)` pairs across all messages in thread order.
    find_matches: Vec<(usize, usize)>,
    find_cursor: usize,
    find_generation: u64,
    /// Match counts found in collapsed (unloaded) messages via background scan.
    collapsed_match_counts: HashMap<usize, usize>,
    scanning_collapsed: usize,
    find_debounce_task: Option<Task<()>>,
    attachment_bar: Option<AttachmentBarState>,
}

impl EventEmitter<ThreadViewEvent> for ThreadView {}

impl Focusable for ThreadView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ThreadView {
    pub fn new(
        detail: ThreadDetail,
        allow_remote_images: bool,
        default_use_textview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let any_unread = detail.messages.iter().any(|m| m.unread);
        let last_ix = detail.messages.len().saturating_sub(1);
        let first_expanded = detail
            .messages
            .iter()
            .position(|m| m.unread)
            .unwrap_or(last_ix);

        let mut messages: Vec<MessageSlot> = detail
            .messages
            .into_iter()
            .enumerate()
            .map(|(ix, meta)| {
                // Astroid convention: expand unread messages, or the latest message if all are read.
                let expanded = if any_unread {
                    meta.unread
                } else {
                    ix == last_ix
                };
                MessageSlot {
                    meta,
                    expanded,
                    loaded: None,
                }
            })
            .collect();

        for (ix, slot) in messages.iter_mut().enumerate() {
            if slot.expanded {
                Self::load_slot(ix, slot, allow_remote_images, default_use_textview, cx);
            }
        }

        let list_state = ListState::new(messages.len(), ListAlignment::Top, px(400.0));
        if first_expanded > 0 {
            list_state.scroll_to_reveal_item(first_expanded);
        }

        let find_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Find in thread (smart case · Enter keeps · Esc clears)")
        });
        let find_sub = cx.subscribe_in(
            &find_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let q = input.read(cx).value().to_string();
                    this.schedule_find_query(q, window, cx);
                }
                InputEvent::PressEnter { shift, .. } => {
                    let q = input.read(cx).value().to_string();
                    this.find_debounce_task = None;
                    if this.find_query != q {
                        this.on_find_query_changed(q, window, cx);
                    }
                    if *shift {
                        this.step_find_match(-1, window, cx);
                    } else if this.find_query.is_empty() {
                        this.clear_find(window, cx);
                    } else {
                        // Keep highlights active and return focus to ThreadView so n/p step matches.
                        window.focus(&this.focus_handle, cx);
                        cx.notify();
                    }
                }
                _ => {}
            },
        );

        Self {
            focus_handle,
            list_state,
            thread_id: detail.thread_id,
            subject: detail.subject,
            messages,
            focused_index: first_expanded,
            marked: HashSet::new(),
            visual: None,
            allow_remote_images,
            default_use_textview,
            find_open: false,
            find_input,
            _find_sub: find_sub,
            find_query: String::new(),
            find_matches: Vec::new(),
            find_cursor: 0,
            find_generation: 0,
            collapsed_match_counts: HashMap::new(),
            scanning_collapsed: 0,
            find_debounce_task: None,
            attachment_bar: None,
        }
    }

    fn load_slot(
        ix: usize,
        slot: &mut MessageSlot,
        allow_remote_images: bool,
        default_use_textview: bool,
        cx: &mut Context<Self>,
    ) {
        if slot.loaded.is_some() {
            return;
        }
        let result = load_email(&slot.meta.path)
            .map(|email| {
                let mut subscriptions = Vec::new();

                let text_state = email.text_html.as_deref().map(|text_html| {
                    let state = cx.new(|cx| TextViewState::html(text_html, cx));
                    // Large (>4 KiB) bodies finish parsing on a background thread;
                    // re-measure this virtualized list item once the parsed text lands.
                    let last_rendered_len =
                        Rc::new(Cell::new(state.read(cx).rendered_text().as_str().len()));
                    subscriptions.push(cx.observe(&state, move |this, state, cx| {
                        let next_len = state.read(cx).rendered_text().as_str().len();
                        if next_len != last_rendered_len.get() {
                            last_rendered_len.set(next_len);
                            this.list_state.remeasure_items(ix..ix + 1);
                            cx.notify();
                        }
                    }));
                    state
                });

                let blitz = email.html.map(|blitz_html| {
                    let entity = cx.new(|cx| {
                        BlitzMailView::new(
                            blitz_html,
                            allow_remote_images,
                            BlitzSizing::AutoHeight,
                            cx,
                        )
                    });
                    subscriptions.push(cx.subscribe(
                        &entity,
                        move |this, _, _: &BlitzViewEvent, cx| {
                            this.list_state.remeasure_items(ix..ix + 1);
                            cx.notify();
                        },
                    ));
                    entity
                });

                let show_text =
                    blitz.is_none() || (text_state.is_some() && default_use_textview);
                LoadedMessage {
                    text_state,
                    plain_text: email.plain_text,
                    blitz,
                    show_text,
                    attachments: email.attachments,
                    _subscriptions: subscriptions,
                }
            })
            .map_err(|err| format!("Failed to load {}: {err:#}", slot.meta.path.display()));
        slot.loaded = Some(result);
    }

    fn toggle_message(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get_mut(index) else {
            return;
        };
        self.focused_index = index;
        if slot.expanded {
            slot.expanded = false;
            // Release GPU tile textures when collapsing so collapsed cards stay lightweight.
            if let Some(Ok(loaded)) = &mut slot.loaded {
                if let Some(blitz) = &loaded.blitz {
                    blitz.update(cx, |b, _| b.drop_cached_images(window));
                }
            }
        } else {
            slot.expanded = true;
            let allow = self.allow_remote_images;
            let use_tv = self.default_use_textview;
            Self::load_slot(index, slot, allow, use_tv, cx);
            if let Some(Ok(loaded)) = &slot.loaded {
                if let Some(blitz) = &loaded.blitz {
                    blitz.update(cx, |b, cx| b.set_allow_remote_images(allow, cx));
                }
            }
        }
        self.list_state.remeasure_items(index..index + 1);
        if !self.find_query.is_empty() {
            self.rebuild_find_matches(cx);
        }
        cx.notify();
    }

    fn toggle_expand_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let all_expanded = self.messages.iter().all(|m| m.expanded);
        let target = !all_expanded;
        let allow = self.allow_remote_images;
        let use_tv = self.default_use_textview;

        for (ix, slot) in self.messages.iter_mut().enumerate() {
            slot.expanded = target;
            if target {
                Self::load_slot(ix, slot, allow, use_tv, cx);
                if let Some(Ok(loaded)) = &slot.loaded {
                    if let Some(blitz) = &loaded.blitz {
                        blitz.update(cx, |b, cx| b.set_allow_remote_images(allow, cx));
                    }
                }
            } else if let Some(Ok(loaded)) = &mut slot.loaded {
                if let Some(blitz) = &loaded.blitz {
                    blitz.update(cx, |b, _| b.drop_cached_images(window));
                }
            }
        }
        if !self.messages.is_empty() {
            self.list_state.remeasure_items(0..self.messages.len());
        }
        if !self.find_query.is_empty() {
            self.rebuild_find_matches(cx);
        }
        cx.notify();
    }

    fn toggle_remote_images(&mut self, cx: &mut Context<Self>) {
        self.allow_remote_images = !self.allow_remote_images;
        let allow = self.allow_remote_images;
        for slot in &self.messages {
            if slot.expanded {
                if let Some(Ok(loaded)) = &slot.loaded {
                    if let Some(blitz) = &loaded.blitz {
                        blitz.update(cx, |b, cx| b.set_allow_remote_images(allow, cx));
                    }
                }
            }
        }
        cx.notify();
    }

    fn toggle_message_renderer(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut toggled = false;
        if let Some(slot) = self.messages.get_mut(index) {
            if let Some(Ok(loaded)) = &mut slot.loaded {
                if loaded.can_toggle() {
                    loaded.show_text = !loaded.show_text;
                    toggled = true;
                }
            }
        }
        if toggled {
            self.list_state.remeasure_items(index..index + 1);
            if !self.find_query.is_empty() {
                self.rebuild_find_matches(cx);
            }
            cx.notify();
        }
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = true;
        let input_focus = self.find_input.read(cx).focus_handle(cx);
        window.focus(&input_focus, cx);
        self.find_input.update(cx, |input, cx| {
            input.select_all(window, cx);
        });
        cx.notify();
    }

    fn clear_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn schedule_find_query(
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

    fn on_find_query_changed(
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
            .filter_map(|(ix, slot)| {
                slot.loaded
                    .is_none()
                    .then(|| (ix, slot.meta.path.clone()))
            })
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
                            let use_blitz =
                                email.html.is_some() && !(email.text_html.is_some() && default_use_text);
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
    fn rebuild_find_matches(&mut self, cx: &mut Context<Self>) {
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

    fn active_match_in_message(&self, msg_ix: usize) -> Option<usize> {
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
            if let Some(Ok(loaded)) = &slot.loaded {
                if let Some(blitz) = &loaded.blitz {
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
    }

    fn step_find_match(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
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
            if let Some(slot) = self.messages.get_mut(msg_ix) {
                slot.expanded = true;
                let allow = self.allow_remote_images;
                let use_tv = self.default_use_textview;
                Self::load_slot(msg_ix, slot, allow, use_tv, cx);
                if let Some(Ok(loaded)) = &slot.loaded {
                    if let Some(blitz) = &loaded.blitz {
                        blitz.update(cx, |b, cx| b.set_allow_remote_images(allow, cx));
                    }
                }
            }
            self.collapsed_match_counts.remove(&msg_ix);
            self.rebuild_find_matches(cx);
        } else {
            self.sync_find_highlights(cx);
        }

        let vb = self.list_state.viewport_bounds().size;
        let vh = f32::from(vb.height);
        let vw = f32::from(vb.width);
        let rem_px: f32 = window.rem_size().into();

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
                            )
                        });
                    (None, y)
                }
            });

        match match_target {
            Some((Some(blitz), _)) => {
                // Header height + top padding (~4rem) plus Blitz's laid-out match Y.
                let match_y = blitz
                    .update(cx, |b, _| b.active_match_y_logical())
                    .map(|y| y + 4.0 * rem_px);
                if let Some(y) = match_y {
                    let target_offset = (y - (vh * 0.35).max(80.0)).max(0.0);
                    self.list_state.scroll_to(ListOffset {
                        item_ix: msg_ix,
                        offset_in_item: px(target_offset),
                    });
                } else {
                    self.list_state.scroll_to_reveal_item(msg_ix);
                }
            }
            Some((None, Some(match_y))) => {
                let target_offset = (match_y - (vh * 0.35).max(80.0)).max(0.0);
                self.list_state.scroll_to(ListOffset {
                    item_ix: msg_ix,
                    offset_in_item: px(target_offset),
                });
            }
            _ => {
                self.list_state.scroll_to_reveal_item(msg_ix);
            }
        }
    }

    pub fn focus_thread(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(bar) = &self.attachment_bar {
            window.focus(&bar.focus_handle, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// Update message tags and unread flags in place after a notmuch mutation.
    pub fn apply_tag_update(&mut self, update: &TagUpdate, cx: &mut Context<Self>) {
        if self.thread_id != update.thread_id {
            return;
        }
        let mut changed = false;
        for msg_tags in &update.messages {
            if let Some(slot) = self.messages.iter_mut().find(|s| s.meta.id == msg_tags.id) {
                slot.meta.tags = msg_tags.tags.clone();
                slot.meta.unread = slot.meta.tags.iter().any(|t| t == "unread");
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn toggle_archive_thread(&mut self, cx: &mut Context<Self>) {
        let in_inbox = self
            .messages
            .iter()
            .any(|m| m.meta.tags.iter().any(|t| t == "inbox"));
        let (add, remove, label) = if in_inbox {
            (Vec::new(), vec!["inbox".to_string()], "Archived".to_string())
        } else {
            (
                vec!["inbox".to_string()],
                Vec::new(),
                "Moved to inbox".to_string(),
            )
        };
        cx.emit(ThreadViewEvent::MutateThreadTags {
            thread_id: self.thread_id.clone(),
            add,
            remove,
            label,
        });
    }

    fn toggle_exclude_tag_thread(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        cx: &mut Context<Self>,
    ) {
        let has_tag = self
            .messages
            .iter()
            .any(|m| m.meta.tags.iter().any(|t| t == tag));
        let (add, remove, label) = if has_tag {
            (Vec::new(), vec![tag.to_string()], remove_label.to_string())
        } else {
            (
                vec![tag.to_string()],
                vec!["inbox".to_string()],
                add_label.to_string(),
            )
        };
        cx.emit(ThreadViewEvent::MutateThreadTags {
            thread_id: self.thread_id.clone(),
            add,
            remove,
            label,
        });
    }

    fn clear_marks(&mut self, cx: &mut Context<Self>) {
        if !self.marked.is_empty() || self.visual.is_some() {
            self.marked.clear();
            self.visual = None;
            cx.notify();
        }
    }

    fn mark_range(&mut self, a: usize, b: usize, base: &HashSet<String>) {
        if self.messages.is_empty() {
            return;
        }
        let mut next = base.clone();
        let lo = a.min(b).min(self.messages.len() - 1);
        let hi = a.max(b).min(self.messages.len() - 1);
        for slot in &self.messages[lo..=hi] {
            next.insert(slot.meta.id.clone());
        }
        self.marked = next;
    }

    fn set_focus(&mut self, index: usize, reveal: bool, cx: &mut Context<Self>) {
        if self.messages.is_empty() {
            self.focused_index = 0;
            return;
        }
        let clamped = index.min(self.messages.len() - 1);
        self.focused_index = clamped;
        if let Some((anchor, base)) = self.visual.clone() {
            self.mark_range(anchor, clamped, &base);
        }
        if reveal {
            self.list_state.scroll_to_reveal_item(clamped);
        }
        cx.notify();
    }

    fn toggle_mark_at(&mut self, index: usize, advance: bool, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get(index) else {
            return;
        };
        self.visual = None;
        let id = slot.meta.id.clone();
        if !self.marked.remove(&id) {
            self.marked.insert(id);
        }
        if advance && index + 1 < self.messages.len() {
            self.set_focus(index + 1, true, cx);
        } else {
            cx.notify();
        }
    }

    fn toggle_mark_all(&mut self, cx: &mut Context<Self>) {
        self.visual = None;
        if self.messages.is_empty() {
            return;
        }
        let all_marked = self
            .messages
            .iter()
            .all(|s| self.marked.contains(&s.meta.id));
        if all_marked {
            self.marked.clear();
        } else {
            self.marked = self.messages.iter().map(|s| s.meta.id.clone()).collect();
        }
        cx.notify();
    }

    fn toggle_visual(&mut self, cx: &mut Context<Self>) {
        if self.messages.is_empty() {
            return;
        }
        if self.visual.take().is_some() {
            cx.notify();
            return;
        }
        let base = self.marked.clone();
        let anchor = self.focused_index.min(self.messages.len() - 1);
        self.mark_range(anchor, anchor, &base);
        self.visual = Some((anchor, base));
        cx.notify();
    }

    fn target_messages(&self) -> Vec<&MessageSlot> {
        if !self.marked.is_empty() {
            let slots: Vec<&MessageSlot> = self
                .messages
                .iter()
                .filter(|s| self.marked.contains(&s.meta.id))
                .collect();
            if !slots.is_empty() {
                return slots;
            }
        }
        self.messages.get(self.focused_index).into_iter().collect()
    }

    fn toggle_tag_on_target_messages(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        cx: &mut Context<Self>,
    ) {
        let targets = self.target_messages();
        if targets.is_empty() {
            return;
        }
        let n = targets.len();
        let any_has = targets
            .iter()
            .any(|s| s.meta.tags.iter().any(|t| t == tag));
        let message_ids: Vec<String> = targets.iter().map(|s| s.meta.id.clone()).collect();
        let (add, remove, base_label) = if any_has {
            (Vec::new(), vec![tag.to_string()], remove_label)
        } else {
            (vec![tag.to_string()], Vec::new(), add_label)
        };
        let label = if n > 1 {
            format!("{base_label} ({n} messages)")
        } else {
            base_label.to_string()
        };
        if self.visual.take().is_some() {
            cx.notify();
        }
        cx.emit(ThreadViewEvent::MutateMessagesTags {
            thread_id: self.thread_id.clone(),
            message_ids,
            add,
            remove,
            label,
        });
    }

    fn edit_tags_on_target_messages(&mut self, cx: &mut Context<Self>) {
        let targets = self.target_messages();
        if targets.is_empty() {
            return;
        }
        let n = targets.len();
        let message_ids: Vec<String> = targets.iter().map(|s| s.meta.id.clone()).collect();
        let mut tag_set: HashSet<String> = HashSet::new();
        for slot in &targets {
            for t in &slot.meta.tags {
                tag_set.insert(t.clone());
            }
        }
        let mut current_tags: Vec<String> = tag_set.into_iter().collect();
        current_tags.sort();
        let (title, subtitle) = if n == 1 {
            ("Edit message tags".to_string(), targets[0].meta.from.clone())
        } else {
            (
                format!("Edit tags ({n} messages)"),
                format!("{n} marked messages"),
            )
        };
        if self.visual.take().is_some() {
            cx.notify();
        }
        cx.emit(ThreadViewEvent::PromptMessagesTags {
            thread_id: self.thread_id.clone(),
            message_ids,
            title,
            subtitle,
            current_tags,
        });
    }

    /// Re-measure virtualized message cards and re-render expanded Blitz HTML
    /// views whenever application zoom changes.
    pub fn on_zoom_changed(&mut self, cx: &mut Context<Self>) {
        for slot in &self.messages {
            if slot.expanded {
                if let Some(Ok(loaded)) = &slot.loaded {
                    if let Some(blitz) = &loaded.blitz {
                        blitz.update(cx, |_, cx| cx.notify());
                    }
                }
            }
        }
        self.list_state.remeasure();
        cx.notify();
    }

    fn scroll_by_px(&mut self, delta_down_px: f32, cx: &mut Context<Self>) {
        self.list_state.scroll_by(px(delta_down_px));
        cx.notify();
    }

    fn scroll_by_viewport_fraction(&mut self, fraction: f32, cx: &mut Context<Self>) {
        let viewport_h = f32::from(self.list_state.viewport_bounds().size.height).max(200.0);
        self.scroll_by_px(viewport_h * fraction, cx);
    }

    fn scroll_to_top(&mut self, cx: &mut Context<Self>) {
        self.list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });
        self.set_focus(0, false, cx);
    }

    fn scroll_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.list_state.scroll_to_end();
        let last = self.messages.len().saturating_sub(1);
        self.set_focus(last, false, cx);
    }

    fn jump_unread(&mut self, forward: bool, cx: &mut Context<Self>) {
        let len = self.messages.len();
        if len == 0 {
            return;
        }
        for step in 1..=len {
            let ix = if forward {
                (self.focused_index + step) % len
            } else {
                (self.focused_index + len - step) % len
            };
            if self.messages[ix].meta.unread {
                self.set_focus(ix, true, cx);
                return;
            }
        }
    }

    fn move_focus(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.messages.is_empty() {
            return;
        }
        let max = (self.messages.len() - 1) as isize;
        let next = (self.focused_index as isize + delta).clamp(0, max) as usize;
        self.set_focus(next, true, cx);
    }

    fn toggle_attachment_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.attachment_bar.is_some() {
            self.close_attachment_bar(window, cx);
            return;
        }
        let Some(slot) = self.messages.get(self.focused_index) else {
            return;
        };
        let message_path = slot.meta.path.clone();
        let (items, error) = match &slot.loaded {
            Some(Ok(loaded)) => (loaded.attachments.clone(), None),
            _ => match list_attachments_from_file(&message_path) {
                Ok(list) => (list, None),
                Err(err) => (Vec::new(), Some(format!("{err:#}"))),
            },
        };
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        self.attachment_bar = Some(AttachmentBarState {
            message_path,
            items,
            cursor: 0,
            error,
            focus_handle,
        });
        cx.notify();
    }

    fn close_attachment_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.attachment_bar.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn step_attachment_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.attachment_bar else {
            return;
        };
        if bar.items.is_empty() {
            return;
        }
        let max = (bar.items.len() - 1) as isize;
        let next = (bar.cursor as isize + delta).clamp(0, max) as usize;
        if next != bar.cursor {
            bar.cursor = next;
            cx.notify();
        }
    }

    fn select_attachment_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.attachment_bar else {
            return;
        };
        if index < bar.items.len() {
            bar.cursor = index;
            cx.notify();
        }
    }

    fn trigger_attachment_op(&mut self, index: usize, op: AttachmentOp, cx: &mut Context<Self>) {
        let Some(bar) = &self.attachment_bar else {
            return;
        };
        let Some(att) = bar.items.get(index) else {
            return;
        };
        cx.emit(ThreadViewEvent::AttachmentAction {
            message_path: bar.message_path.clone(),
            index: att.index,
            name: att.name.clone(),
            op,
        });
    }

    fn trigger_save_all_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = &self.attachment_bar else {
            return;
        };
        if bar.items.is_empty() {
            return;
        }
        let message_path = bar.message_path.clone();
        self.close_attachment_bar(window, cx);
        cx.emit(ThreadViewEvent::AttachmentAction {
            message_path,
            index: 0,
            name: String::new(),
            op: AttachmentOp::SaveAll,
        });
    }

    fn focused_has_attachments(&self) -> bool {
        let Some(slot) = self.messages.get(self.focused_index) else {
            return false;
        };
        match &slot.loaded {
            Some(Ok(loaded)) => !loaded.attachments.is_empty(),
            _ => slot.meta.tags.iter().any(|t| t == "attachment"),
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let bg = theme.secondary;
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.list_hover;
        let active_bg = theme.list_active;
        let active_fg = theme.list_active_border;
        let primary = theme.primary;
        let primary_fg = theme.primary_foreground;

        let total = self.messages.len();
        let expanded_count = self.messages.iter().filter(|m| m.expanded).count();
        let all_expanded = total > 0 && expanded_count == total;
        let has_any_html = self.messages.iter().any(|m| {
            m.loaded
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .is_some_and(|l| l.blitz.is_some())
        });
        let thread_has = |tag: &str| {
            self.messages
                .iter()
                .any(|m| m.meta.tags.iter().any(|t| t == tag))
        };
        let target_msgs = self.target_messages();
        let has_msg = !target_msgs.is_empty();
        let mark_count = self.marked.len();
        let msg_suffix = if mark_count > 1 {
            format!(" ({mark_count} messages)")
        } else {
            String::new()
        };
        let in_inbox = thread_has("inbox");
        let is_spam = thread_has("spam");
        let is_deleted = thread_has("deleted");
        let msg_unread = target_msgs.iter().any(|m| m.meta.unread);
        let msg_flagged = target_msgs
            .iter()
            .any(|m| m.meta.tags.iter().any(|t| t == "flagged"));
        let find_active = self.find_open || !self.find_query.is_empty();

        let tool_btn = |id: &'static str,
                        icon: &'static str,
                        tip: String,
                        active: bool,
                        enabled: bool| {
            let icon_color = if active { active_fg } else { muted_fg };
            div()
                .id(id)
                .w_7()
                .h_7()
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .bg(if active {
                    active_bg
                } else {
                    transparent_black()
                })
                .when(!enabled, |el| el.opacity(0.35))
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .hover(move |s| {
                            s.bg(if active { active_bg } else { hover_bg })
                                .text_color(if active { active_fg } else { fg })
                        })
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                })
                .child(lucide_icon(icon).size_4().text_color(icon_color))
        };

        let sep = || div().w(px(1.0)).h_4().mx_1().bg(border).flex_shrink_0();

        let mut toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_0p5()
            .flex_shrink_0()
            .child(
                tool_btn(
                    "tv-archive",
                    if in_inbox { "archive" } else { "inbox" },
                    if in_inbox {
                        "Archive thread (a)".to_string()
                    } else {
                        "Move thread to inbox (a)".to_string()
                    },
                    false,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_archive_thread(cx);
                })),
            )
            .child(
                tool_btn(
                    "tv-spam",
                    "octagon-alert",
                    if is_spam {
                        "Not spam (S)".to_string()
                    } else {
                        "Mark thread spam (S)".to_string()
                    },
                    is_spam,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_exclude_tag_thread(
                        "spam",
                        "Marked thread spam",
                        "Removed spam",
                        cx,
                    );
                })),
            )
            .child(
                tool_btn(
                    "tv-delete",
                    "trash",
                    if is_deleted {
                        "Undelete thread (D)".to_string()
                    } else {
                        "Delete thread (D)".to_string()
                    },
                    is_deleted,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_exclude_tag_thread(
                        "deleted",
                        "Marked thread deleted",
                        "Undeleted thread",
                        cx,
                    );
                })),
            )
            .child(sep())
            .when(mark_count > 0, |el| {
                let clear_tip = format!(
                    "Clear {mark_count} marked message{} (Esc)",
                    if mark_count == 1 { "" } else { "s" }
                );
                el.child(
                    div()
                        .id("tv-clear-marks")
                        .h_6()
                        .px_2()
                        .mr_1()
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
                        .child(lucide_icon("x").size_3().text_color(primary_fg)),
                )
            })
            .child(
                tool_btn(
                    "tv-unread",
                    if msg_unread { "mail-open" } else { "mail" },
                    format!(
                        "{}{msg_suffix}",
                        if msg_unread {
                            "Mark read (N)"
                        } else {
                            "Mark unread (N)"
                        }
                    ),
                    msg_unread,
                    has_msg,
                )
                .when(has_msg, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_tag_on_target_messages(
                            "unread",
                            "Marked unread",
                            "Marked read",
                            cx,
                        );
                    }))
                }),
            )
            .child(
                tool_btn(
                    "tv-flag",
                    "star",
                    format!(
                        "{}{msg_suffix}",
                        if msg_flagged {
                            "Unflag (*)"
                        } else {
                            "Flag (*)"
                        }
                    ),
                    msg_flagged,
                    has_msg,
                )
                .when(has_msg, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_tag_on_target_messages("flagged", "Flagged", "Unflagged", cx);
                    }))
                }),
            )
            .child(
                tool_btn(
                    "tv-tags",
                    "tag",
                    format!("Edit tags (l){msg_suffix}"),
                    false,
                    has_msg,
                )
                .when(has_msg, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.edit_tags_on_target_messages(cx);
                    }))
                }),
            )
            .child(sep());

        let focused_has_att = self.focused_has_attachments();
        let any_has_att = focused_has_att
            || self.messages.iter().any(|m| {
                m.loaded
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .is_some_and(|l| !l.attachments.is_empty())
                    || m.meta.tags.iter().any(|t| t == "attachment")
            });
        let attach_open = self.attachment_bar.is_some();

        if any_has_att || attach_open {
            toolbar = toolbar.child(
                tool_btn(
                    "tv-attachments",
                    "paperclip",
                    "Attachments (A)".to_string(),
                    attach_open,
                    focused_has_att || attach_open,
                )
                .when(focused_has_att || attach_open, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_attachment_bar(window, cx);
                    }))
                }),
            );
        }

        if has_any_html {
            toolbar = toolbar.child(
                tool_btn(
                    "tv-remote-images",
                    "image",
                    if self.allow_remote_images {
                        "Remote images: On (i)".to_string()
                    } else {
                        "Load remote images (i)".to_string()
                    },
                    self.allow_remote_images,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_remote_images(cx);
                })),
            );
        }

        toolbar = toolbar.child(
            tool_btn(
                "tv-find",
                "search",
                "Find in thread (/ or Ctrl+f)".to_string(),
                find_active,
                true,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_find(window, cx);
            })),
        );

        if total > 1 {
            toolbar = toolbar.child(
                tool_btn(
                    "tv-expand-all",
                    if all_expanded {
                        "chevrons-down-up"
                    } else {
                        "chevrons-up-down"
                    },
                    if all_expanded {
                        "Collapse all messages (O)".to_string()
                    } else {
                        "Expand all messages (O)".to_string()
                    },
                    false,
                    true,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_expand_all(window, cx);
                })),
            );
        }

        toolbar = toolbar.child(
            tool_btn(
                "tv-undo",
                "undo-2",
                "Undo last tag change (u)".to_string(),
                false,
                true,
            )
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(UndoTag), cx);
            }),
        );

        let nav_group = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_0p5()
            .flex_shrink_0()
            .child(
                tool_btn(
                    "tv-back",
                    "arrow-left",
                    "Back to list (q / Esc)".to_string(),
                    false,
                    true,
                )
                .on_click(cx.listener(|_this, _, _, cx| {
                    cx.emit(ThreadViewEvent::Close);
                })),
            )
            .child(
                tool_btn(
                    "tv-prev-thread",
                    "chevron-up",
                    "Previous thread (K)".to_string(),
                    false,
                    true,
                )
                .on_click(cx.listener(|_this, _, _, cx| {
                    cx.emit(ThreadViewEvent::StepThread(-1));
                })),
            )
            .child(
                tool_btn(
                    "tv-next-thread",
                    "chevron-down",
                    "Next thread (J)".to_string(),
                    false,
                    true,
                )
                .on_click(cx.listener(|_this, _, _, cx| {
                    cx.emit(ThreadViewEvent::StepThread(1));
                })),
            );

        let pos_badge = if total > 0 {
            let cur = self.focused_index.min(total - 1) + 1;
            let tip = if total > 1 {
                format!("Message {cur} of {total}")
            } else {
                "Single message".to_string()
            };
            Some(
                div()
                    .id("thread-pos-badge")
                    .flex_shrink_0()
                    .min_w(rems(1.75))
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground)
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .line_height(rems(0.95))
                    .text_center()
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(format!("{cur}/{total}")),
            )
        } else {
            None
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3()
            .py_1p5()
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .child(nav_group)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2p5()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .min_w_0()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .truncate()
                            .child(self.subject.clone()),
                    )
                    .when_some(pos_badge, |el, badge| el.child(badge)),
            )
            .child(toolbar)
    }

    fn render_message_card(
        &self,
        ix: usize,
        view: &Entity<Self>,
        window: &mut Window,
        cx: &App,
    ) -> AnyElement {
        let slot = &self.messages[ix];
        let theme = cx.theme();
        let focused = ix == self.focused_index;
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
        for tag in slot
            .meta
            .tags
            .iter()
            .filter(|t| !cfg.is_tag_hidden(t))
            .take(4)
        {
            let (pill_bg, pill_fg) = tag_colors(tag, theme.is_dark(), cfg);
            tags_el = tags_el.child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(pill_bg)
                    .text_color(pill_fg)
                    .text_xs()
                    .child(tag.clone()),
            );
        }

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

        let header = div()
            .id(("msg-header", ix))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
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
            .child(
                div()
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
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(from_weight)
                                    .truncate()
                                    .child(slot.meta.from.clone()),
                            )
                            .when(slot.expanded && !slot.meta.to.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(format!("To: {}", slot.meta.to)),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .when_some(renderer_toggle, |el, btn| {
                        el.child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(btn),
                        )
                    })
                    .child(tags_el)
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(slot.meta.date_label.clone()),
                    ),
            );

        let mut card = div()
            .w_full()
            .flex()
            .flex_col()
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(if focused {
                theme.list_active_border
            } else if marked {
                theme.primary
            } else {
                theme.border
            })
            .bg(theme.background)
            .child(header);

        if slot.expanded {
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
            card = card.child(body);
            if let Some(Ok(loaded)) = &slot.loaded {
                if !loaded.attachments.is_empty() {
                    card = card.child(self.render_message_attachments(
                        ix,
                        &slot.meta.path,
                        &loaded.attachments,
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

    fn render_message_attachments(
        &self,
        msg_ix: usize,
        message_path: &PathBuf,
        attachments: &[AttachmentMeta],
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
            .items_center()
            .gap_1p5();

        for att in attachments {
            let icon_name = attachment_icon(&att.name, &att.mime);
            let kind = attachment_kind(&att.name, &att.mime);
            let size_label = format_size(att.size);
            let tip = format!(
                "{} · {kind} · {size_label} · Click: open · Shift+Click: save · Right-click: menu",
                att.name
            );
            let path_click = message_path.clone();
            let path_menu = message_path.clone();
            let name_click = att.name.clone();
            let name_menu = att.name.clone();
            let att_index = att.index;

            strip = strip.child(
                div()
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
                                message_path: path_click.clone(),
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
                                message_path: path_menu.clone(),
                                index: att_index,
                                name: name_menu.clone(),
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
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(att.name.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(size_label),
                    ),
            );
        }

        if total > 1 {
            let path_all = message_path.clone();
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
                    .child(lucide_icon("download").size_3p5().text_color(theme.muted_foreground))
                    .child(format!("Save all ({total})")),
            );
        }

        strip
    }

    fn render_plain_body(
        &self,
        msg_ix: usize,
        loaded: &LoadedMessage,
        text_state: &Entity<TextViewState>,
        border: Hsla,
        fg: Hsla,
    ) -> AnyElement {
        if !self.find_query.is_empty() {
            let matches = find_matches_in_text(&loaded.plain_text, &self.find_query);
            if !matches.is_empty() {
                let active_local = self.active_match_in_message(msg_ix);
                let highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = matches
                    .into_iter()
                    .enumerate()
                    .map(|(local_ix, range)| {
                        let is_cur = active_local == Some(local_ix);
                        let style = if is_cur {
                            HighlightStyle {
                                background_color: Some(rgba(0xf97316ff).into()),
                                color: Some(rgba(0xffffffff).into()),
                                ..Default::default()
                            }
                        } else {
                            HighlightStyle {
                                background_color: Some(rgba(0xfde047ff).into()),
                                color: Some(rgba(0x111827ff).into()),
                                ..Default::default()
                            }
                        };
                        (range, style)
                    })
                    .collect();
                return div()
                    .w_full()
                    .p_4()
                    .border_t_1()
                    .border_color(border)
                    .text_sm()
                    .text_color(fg)
                    .child(StyledText::new(loaded.plain_text.clone()).with_highlights(highlights))
                    .into_any_element();
            }
        }
        Self::render_textview_body(text_state, border)
    }

    fn render_find_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
            (format!("Searching {} collapsed…", self.scanning_collapsed), false)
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
            .on_action(cx.listener(|this, _: &FindEscape, window, cx| {
                this.clear_find(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadFind, window, cx| {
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
            .child(lucide_icon("search").size_4().flex_shrink_0().text_color(muted_fg))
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
                        nav_btn("find-prev", "chevron-up", "Previous match (p)", total > 0)
                            .when(total > 0, |el| {
                                el.on_click(cx.listener(|this, _, window, cx| {
                                    this.step_find_match(-1, window, cx);
                                }))
                            }),
                    )
                    .child(
                        nav_btn("find-next", "chevron-down", "Next match (n)", total > 0)
                            .when(total > 0, |el| {
                                el.on_click(cx.listener(|this, _, window, cx| {
                                    this.step_find_match(1, window, cx);
                                }))
                            }),
                    )
                    .child(
                        nav_btn("find-close", "x", "Clear find (Esc)", true).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.clear_find(window, cx);
                            }),
                        ),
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

    fn render_empty_body(border: Hsla, muted_fg: Hsla) -> AnyElement {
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

    fn render_textview_body(state: &Entity<TextViewState>, border: Hsla) -> AnyElement {
        div()
            .w_full()
            .p_4()
            .border_t_1()
            .border_color(border)
            .child(
                TextView::new(state)
                    .scrollable(false)
                    .selectable(true)
                    .on_link_click(|url, _event, _window, cx| {
                        if url.starts_with("http://")
                            || url.starts_with("https://")
                            || url.starts_with("mailto:")
                        {
                            cx.open_url(url);
                        }
                    })
                    .link_tooltip(|url, window, cx| Tooltip::new(url.clone()).build(window, cx)),
            )
            .into_any_element()
    }

    fn render_attachment_bar(
        &self,
        bar: &AttachmentBarState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let bg = theme.secondary;
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.list_hover;
        let active_bg = theme.list_active;
        let active_border = theme.list_active_border;
        let primary = theme.primary;
        let danger = theme.danger;

        let total = bar.items.len();
        let mut rows = div()
            .id("attach-bar-rows")
            .max_h(rems(13.0))
            .overflow_y_scroll()
            .flex()
            .flex_col();

        if let Some(err) = &bar.error {
            rows = rows.child(
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(danger)
                    .child(format!("Error reading attachments: {err}")),
            );
        } else if total == 0 {
            rows = rows.child(
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(muted_fg)
                    .child("No attachments on this message"),
            );
        } else {
            for (ix, att) in bar.items.iter().enumerate() {
                let selected = ix == bar.cursor;
                let icon_name = attachment_icon(&att.name, &att.mime);
                let kind = attachment_kind(&att.name, &att.mime);
                let size_label = format_size(att.size);
                let num_label = if ix < 9 {
                    format!("{}", ix + 1)
                } else {
                    String::new()
                };
                let mime_tip = att.mime.clone();
                let name_menu = att.name.clone();
                let path_menu = bar.message_path.clone();
                let att_index = att.index;

                rows = rows.child(
                    div()
                        .id(("attach-bar-row", ix))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1p5()
                        .bg(if selected {
                            active_bg
                        } else {
                            transparent_black()
                        })
                        .when(selected, |el| {
                            el.border_l_2().border_color(active_border)
                        })
                        .hover(move |s| s.bg(if selected { active_bg } else { hover_bg }))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                this.select_attachment_index(ix, cx);
                                let op = if event.modifiers.shift {
                                    AttachmentOp::Save
                                } else {
                                    AttachmentOp::Open
                                };
                                this.trigger_attachment_op(ix, op, cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.select_attachment_index(ix, cx);
                                cx.emit(ThreadViewEvent::OpenAttachmentMenu {
                                    message_path: path_menu.clone(),
                                    index: att_index,
                                    name: name_menu.clone(),
                                    total_count: total,
                                    position: event.position,
                                });
                            }),
                        )
                        .child(
                            div()
                                .w_4()
                                .flex_shrink_0()
                                .text_xs()
                                .text_right()
                                .text_color(muted_fg)
                                .child(num_label),
                        )
                        .child(
                            lucide_icon(icon_name)
                                .size_4()
                                .flex_shrink_0()
                                .text_color(if selected { fg } else { muted_fg }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(fg)
                                .child(att.name.clone()),
                        )
                        .child(
                            div()
                                .id(("attach-bar-meta", ix))
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(muted_fg)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(mime_tip.clone()).build(window, cx)
                                })
                                .child(format!("{kind} · {size_label}")),
                        ),
                );
            }
        }

        let footer = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(border)
            .text_xs()
            .text_color(muted_fg)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child("j/k 1-9 choose · Enter/o open · s save · a save as… · S save all · Esc close"),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .flex_shrink_0()
                    .when(total > 1, |el| {
                        el.child(
                            Button::new("attach-bar-save-all")
                                .xsmall()
                                .outline()
                                .label(format!("Save all ({total})"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.trigger_save_all_attachments(window, cx);
                                })),
                        )
                    })
                    .child(
                        div()
                            .id("attach-bar-close")
                            .w_6()
                            .h_6()
                            .rounded_sm()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg).text_color(fg))
                            .tooltip(|window, cx| {
                                Tooltip::new("Close attachments (Esc)").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_attachment_bar(window, cx);
                            }))
                            .child(lucide_icon("x").size_3p5().text_color(muted_fg)),
                    ),
            );

        div()
            .id("thread-attachment-bar")
            .track_focus(&bar.focus_handle)
            .key_context("AttachmentBar")
            .on_action(cx.listener(|this, _: &AttachDown, _, cx| {
                this.step_attachment_cursor(1, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachUp, _, cx| {
                this.step_attachment_cursor(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachOpen, _, cx| {
                if let Some(ix) = this.attachment_bar.as_ref().map(|b| b.cursor) {
                    this.trigger_attachment_op(ix, AttachmentOp::Open, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AttachSave, _, cx| {
                if let Some(ix) = this.attachment_bar.as_ref().map(|b| b.cursor) {
                    this.trigger_attachment_op(ix, AttachmentOp::Save, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AttachSaveAs, _, cx| {
                if let Some(ix) = this.attachment_bar.as_ref().map(|b| b.cursor) {
                    this.trigger_attachment_op(ix, AttachmentOp::SaveAs, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AttachSaveAll, window, cx| {
                this.trigger_save_all_attachments(window, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachClose, window, cx| {
                this.close_attachment_bar(window, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect1, _, cx| {
                this.select_attachment_index(0, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect2, _, cx| {
                this.select_attachment_index(1, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect3, _, cx| {
                this.select_attachment_index(2, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect4, _, cx| {
                this.select_attachment_index(3, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect5, _, cx| {
                this.select_attachment_index(4, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect6, _, cx| {
                this.select_attachment_index(5, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect7, _, cx| {
                this.select_attachment_index(6, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect8, _, cx| {
                this.select_attachment_index(7, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect9, _, cx| {
                this.select_attachment_index(8, cx);
            }))
            .flex()
            .flex_col()
            .bg(bg)
            .border_t_2()
            .border_color(primary)
            .child(rows)
            .child(footer)
    }

    fn render_status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let zoom_pct = AppZoom::percent(cx);
        let mark_count = self.marked.len();
        let mark_badge = if self.visual.is_some() {
            Some(format!(
                "-- VISUAL -- {mark_count} marked (Esc ends range)"
            ))
        } else if mark_count > 0 {
            Some(format!("{mark_count} marked (Esc clears)"))
        } else {
            None
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px_3()
            .py_1()
            .bg(theme.secondary)
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(format!(
                        "Message {}/{}",
                        self.focused_index + 1,
                        self.messages.len().max(1)
                    ))
                    .when_some(mark_badge, |el, badge| {
                        el.child("·").child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.primary)
                                .child(badge),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .when(zoom_pct != 100, |el| {
                        el.child(
                            div()
                                .id("thread-zoom-reset")
                                .px_1p5()
                                .rounded_sm()
                                .bg(theme.muted)
                                .text_color(theme.foreground)
                                .cursor_pointer()
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(ZoomReset), cx);
                                })
                                .child(format!("{zoom_pct}%")),
                        )
                    })
                    .child("j/k scroll · / find · A attach · n/p msg · t/v mark · o/O toggle · a archive · N unread · * flag · l tags · u undo · q back"),
            )
    }
}

impl Render for ThreadView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let view = cx.entity();

        let stack = div()
            .id("thread-view-focus-scope")
            .track_focus(&self.focus_handle)
            .key_context("ThreadView")
            .on_action(cx.listener(|this, _: &ThreadClose, window, cx| {
                if this.find_open || !this.find_query.is_empty() {
                    this.clear_find(window, cx);
                } else if this.attachment_bar.is_some() {
                    this.close_attachment_bar(window, cx);
                } else if this.visual.take().is_some() {
                    cx.notify();
                } else if !this.marked.is_empty() {
                    this.marked.clear();
                    cx.notify();
                } else {
                    cx.emit(ThreadViewEvent::Close);
                }
            }))
            .on_action(cx.listener(|this, _: &ThreadAttachments, window, cx| {
                this.toggle_attachment_bar(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadToggleMark, _, cx| {
                let ix = this.focused_index;
                this.toggle_mark_at(ix, true, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadMarkAll, _, cx| {
                this.toggle_mark_all(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadVisual, _, cx| {
                this.toggle_visual(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadFind, window, cx| {
                this.open_find(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadScrollDown, _, cx| {
                this.scroll_by_px(72.0, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadScrollUp, _, cx| {
                this.scroll_by_px(-72.0, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadHalfPageDown, _, cx| {
                this.scroll_by_viewport_fraction(0.5, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadHalfPageUp, _, cx| {
                this.scroll_by_viewport_fraction(-0.5, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadPageDown, _, cx| {
                this.scroll_by_viewport_fraction(0.85, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadPageUp, _, cx| {
                this.scroll_by_viewport_fraction(-0.85, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadTop, _, cx| {
                this.scroll_to_top(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadBottom, _, cx| {
                this.scroll_to_bottom(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadNextMessage, window, cx| {
                if !this.find_query.is_empty() {
                    this.step_find_match(1, window, cx);
                } else {
                    this.move_focus(1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ThreadPrevMessage, window, cx| {
                if !this.find_query.is_empty() {
                    this.step_find_match(-1, window, cx);
                } else {
                    this.move_focus(-1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ThreadNextUnread, _, cx| {
                this.jump_unread(true, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadPrevUnread, _, cx| {
                this.jump_unread(false, cx);
            }))
            .on_action(
                cx.listener(|this, _: &ThreadToggleMessage, window, cx| {
                    let ix = this.focused_index;
                    this.toggle_message(ix, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &ThreadToggleAll, window, cx| {
                this.toggle_expand_all(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadRemoteImages, _, cx| {
                this.toggle_remote_images(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadToggleHtml, _, cx| {
                let ix = this.focused_index;
                this.toggle_message_renderer(ix, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadArchive, _, cx| {
                this.toggle_archive_thread(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadSpam, _, cx| {
                this.toggle_exclude_tag_thread("spam", "Marked thread spam", "Removed spam", cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadDelete, _, cx| {
                this.toggle_exclude_tag_thread(
                    "deleted",
                    "Marked thread deleted",
                    "Undeleted thread",
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &ThreadToggleUnread, _, cx| {
                this.toggle_tag_on_target_messages("unread", "Marked unread", "Marked read", cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadToggleFlag, _, cx| {
                this.toggle_tag_on_target_messages("flagged", "Flagged", "Unflagged", cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadEditTags, _, cx| {
                this.edit_tags_on_target_messages(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadSender, _, cx| {
                if let Some(slot) = this.messages.get(this.focused_index) {
                    if let Some(q) = from_sender_query(&slot.meta.from) {
                        cx.emit(ThreadViewEvent::OpenSearchNewTab(q));
                    }
                }
            }))
            .on_action(cx.listener(|_this, _: &ThreadNextThread, _, cx| {
                cx.emit(ThreadViewEvent::StepThread(1));
            }))
            .on_action(cx.listener(|_this, _: &ThreadPrevThread, _, cx| {
                cx.emit(ThreadViewEvent::StepThread(-1));
            }))
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                list(self.list_state.clone(), move |ix, window, cx| {
                    let card = view.read(cx).render_message_card(ix, &view, window, cx);
                    div()
                        .w_full()
                        .px_4()
                        .pt(if ix == 0 { px(16.0) } else { px(0.0) })
                        .pb_3()
                        .child(card)
                        .into_any_element()
                })
                .size_full(),
            )
            .child(
                div().absolute().inset_0().child(
                    Scrollbar::vertical(&self.list_state)
                        .id("thread-messages-scrollbar")
                        .viewport_from_layout(),
                ),
            );

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .child(self.render_header(cx))
            .when(self.find_open || !self.find_query.is_empty(), |el| {
                el.child(self.render_find_bar(cx))
            })
            .child(stack)
            .when_some(self.attachment_bar.as_ref(), |el, bar| {
                el.child(self.render_attachment_bar(bar, cx))
            })
            .child(self.render_status_bar(cx))
    }
}

/// Estimate the vertical offset (in logical GPUI pixels from the top of the
/// message card) of byte offset `match_start` inside a `text_sm()` plain-text
/// body, accounting for hard newlines and soft line wrapping.
fn estimate_plain_text_match_y(
    text: &str,
    match_start: usize,
    viewport_w_px: f32,
    rem_px: f32,
) -> f32 {
    let rem = rem_px.max(8.0);
    // Card header (~3rem) + body top padding (1rem).
    let header_and_pad = 4.0 * rem;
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
