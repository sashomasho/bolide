//! Astroid-inspired notmuch thread list with a query bar and virtualized rows.
//!
//! GPUI patterns illustrated in this module:
//! - `Entity<InputState>` + `cx.subscribe` to react to `InputEvent::PressEnter`
//! - `actions!` + `key_context("ThreadList")` so Vim/Astroid keys (`j`/`k`/`/`/`r`)
//!   work on the list without interfering when typing in the query input
//! - `cx.spawn` reading streaming search batches from a background thread
//! - `uniform_list` + `cx.processor` + `UniformListScrollHandle` for 120 FPS
//!   virtualized scrolling over tens of thousands of threads
//! - `EventEmitter<OpenThreadEvent>` to decouple the list from the message viewer

use crate::config::{AppConfig, DatePosition};
use crate::mail::notmuch_db::{DbRevision, ThreadRow};
use crate::menu::MenuRequest;
use crate::toolbar::{self};
use crate::zoom::AppZoom;
use crate::{dates, keymap, mail::addresses, wheel};
use gpui_kit::component::{
    ActiveTheme,
    input::{InputEvent, InputState},
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, atomic::AtomicU64};

mod columns;
mod query_bar;
mod row;
mod row_menu;
mod search;
mod selection;
mod status_bar;
mod tag_chips;
use columns::{ColumnDrag, ResizeColumn};
use query_bar::{HistoryWalk, QueryWalk};
use search::SearchStatus;
pub(crate) use tag_chips::{
    TagBudget, fit_tags, render_more_tags, render_status_icons, render_tag_chip, tag_colors,
    text_em,
};

/// Events emitted from `ThreadListView` to `AppView`.
#[derive(Clone, Debug)]
pub enum ThreadListEvent {
    /// `in_tab`: open in a thread tab even when the preview pane shows
    /// (Shift+Enter, double-click); otherwise the preview takes it.
    OpenThread {
        thread_id: String,
        in_tab: bool,
    },
    QueryChanged {
        query: String,
    },
    MutateThreadsTags {
        thread_ids: Vec<String>,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
        /// Optional `(prompt, is_danger)` confirmation dialog before running.
        confirm: Option<(String, bool)>,
    },
    PromptThreadsTags {
        thread_ids: Vec<String>,
        title: String,
        subtitle: String,
        current_tags: Vec<String>,
    },
    SearchSender {
        thread_id: String,
    },
    PersistDisplayWidth {
        key: &'static str,
        width_px: u32,
    },
    /// Right-click on a row.
    OpenContextMenu(MenuRequest),
    /// A short message for the status toast (`is_error`).
    Toast(String, bool),
}

pub struct ThreadListView {
    focus_handle: FocusHandle,
    query_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
    active_query: String,
    threads: Vec<ThreadRow>,
    /// Thread IDs that no longer match `active_query` after a tag mutation;
    /// kept visible (dimmed) until the next search or refresh (`$` / `r`).
    stale_threads: HashSet<String>,
    /// Unread threads the shown query matches (the sidebar badge's number).
    unread_count: Option<u32>,
    unread_task: Option<Task<()>>,
    /// Thread IDs explicitly marked for bulk actions (`t`, `T`, `v`, Ctrl/Shift+Click).
    marked: HashSet<String>,
    /// While a context-menu item runs: the threads it acts on (the row
    /// right-clicked, or the marked ones), instead of `target_rows`' choice.
    menu_targets: Option<Vec<String>>,
    /// Active visual range selection `(anchor_index, base_marked_before_visual)`.
    visual: Option<(usize, HashSet<String>)>,
    selected_index: usize,
    scroll_handle: UniformListScrollHandle,
    /// Eased wheel scrolling (keys move the selection instead).
    smooth: wheel::Smooth,
    search_generation: Arc<AtomicU64>,
    search_task: Option<Task<()>>,
    /// Database revision this list currently reflects (for incremental auto-refresh).
    seen_rev: Option<DbRevision>,
    syncing: bool,
    pending_sync_rev: Option<DbRevision>,
    sync_task: Option<Task<()>>,
    /// Re-renders every minute so relative dates ("5m ago") stay fresh.
    _clock: Task<()>,
    /// Cached list of all notmuch tags for query-bar `tag:` / `is:` completion.
    all_tags: Vec<String>,
    /// Only show query-bar tag suggestions after the user starts editing.
    query_edited: bool,
    /// Walking the suggestions with ↑/↓ (C-n/C-p), vim-style: each one is
    /// put in the query as it is reached.
    query_walk: Option<QueryWalk>,
    /// Walking the query history with ↑/↓ (C-p/C-n) while no suggestions show.
    history_walk: Option<HistoryWalk>,
    /// Address suggestions for the `from:` / `to:` stem they were looked up for.
    address_sugg: Option<(String, Vec<String>)>,
    status: SearchStatus,
    active_drag: Option<ColumnDrag>,
    /// Width of the query bar row at the last layout, to fit its buttons.
    toolbar_width: Rc<Cell<Option<Pixels>>>,
    /// Show the window-wide frame meter and zoom badge in the status bar
    /// (off beside a previewed thread, whose status bar shows them).
    pub window_status: bool,
}

impl EventEmitter<ThreadListEvent> for ThreadListView {}

impl Focusable for ThreadListView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ThreadListView {
    pub fn new(initial_query: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter notmuch query (e.g. tag:inbox, from:alice, date:7d..)")
                .default_value(initial_query.clone())
        });

        let sub = cx.subscribe_in(
            &query_input,
            window,
            |this, _input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    // A walked-to suggestion is already in the query.
                    this.query_edited = false;
                    this.query_walk = None;
                    this.history_walk = None;
                    this.submit_query(window, cx);
                }
                InputEvent::Change => {
                    // Typing takes the walked-to suggestion as typed text.
                    this.query_edited = true;
                    this.query_walk = None;
                    this.history_walk = None;
                    this.refresh_all_tags(cx);
                    this.lookup_addresses(cx);
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.refresh_all_tags(cx);
                    addresses::warm_addresses();
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.query_edited = false;
                    this.query_walk = None;
                    this.history_walk = None;
                    cx.notify();
                }
            },
        );

        let focus_handle = cx.focus_handle();
        // Start with focus on the thread list so j/k/Enter work immediately.
        window.focus(&focus_handle, cx);

        let mut view = Self {
            focus_handle,
            query_input,
            _subscriptions: vec![sub],
            active_query: initial_query.clone(),
            threads: Vec::new(),
            stale_threads: HashSet::new(),
            unread_count: None,
            unread_task: None,
            marked: HashSet::new(),
            menu_targets: None,
            visual: None,
            selected_index: 0,
            scroll_handle: UniformListScrollHandle::new(),
            smooth: wheel::Smooth::default(),
            search_generation: Arc::new(AtomicU64::new(0)),
            search_task: None,
            seen_rev: None,
            syncing: false,
            pending_sync_rev: None,
            sync_task: None,
            _clock: dates::spawn_minute_tick(cx),
            all_tags: Vec::new(),
            query_edited: false,
            query_walk: None,
            history_walk: None,
            address_sugg: None,
            status: SearchStatus::Searching { first_ms: None },
            active_drag: None,
            toolbar_width: Rc::default(),
            window_status: true,
        };

        view.start_search(initial_query, false, cx);
        view
    }

    /// Focus the thread list (used when returning from a message view).
    pub fn focus_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
    }

    /// Step the selected thread by `delta` (`+1` for `J`, `-1` for `K`) and return
    /// the newly selected thread ID if movement occurred.
    pub fn step_and_get_thread_id(
        &mut self,
        delta: isize,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.threads.is_empty() {
            return None;
        }
        let max = (self.threads.len() - 1) as isize;
        let next = (self.selected_index as isize + delta).clamp(0, max) as usize;
        if next == self.selected_index {
            return None;
        }
        self.select_index(next, cx);
        self.threads.get(next).map(|row| row.id.clone())
    }

    fn jump_unread(&mut self, forward: bool, cx: &mut Context<Self>) {
        let len = self.threads.len();
        if len == 0 {
            return;
        }
        for step in 1..=len {
            let ix = if forward {
                (self.selected_index + step) % len
            } else {
                (self.selected_index + len - step) % len
            };
            if self.threads[ix].unread && !self.stale_threads.contains(&self.threads[ix].id) {
                self.select_index(ix, cx);
                return;
            }
        }
    }

    fn select_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.threads.is_empty() {
            self.selected_index = 0;
            return;
        }
        let clamped = index.min(self.threads.len() - 1);
        self.selected_index = clamped;
        if let Some((anchor, base)) = self.visual.clone() {
            self.mark_range(anchor, clamped, &base);
        }
        self.smooth.stop();
        self.scroll_handle
            .scroll_to_item(clamped, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.threads.is_empty() {
            return;
        }
        let max = (self.threads.len() - 1) as isize;
        let next = (self.selected_index as isize + delta).clamp(0, max) as usize;
        self.select_index(next, cx);
    }

    fn open_thread_at(&mut self, index: usize, in_tab: bool, cx: &mut Context<Self>) {
        if let Some(row) = self.threads.get(index) {
            self.selected_index = index;
            cx.emit(ThreadListEvent::OpenThread {
                thread_id: row.id.clone(),
                in_tab,
            });
        }
    }

    /// The thread under the cursor, for the preview pane.
    pub fn selected_thread_id(&self) -> Option<&str> {
        self.threads.get(self.selected_index).map(|r| r.id.as_str())
    }
}

impl Render for ThreadListView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let muted_fg = cx.theme().muted_foreground;
        let count = self.threads.len();
        let cfg = AppConfig::global(cx);
        let date_rem = cfg.date_width_px as f32 / 16.0;
        let authors_rem = cfg.authors_width_px as f32 / 16.0;
        let mark_offset_rem = if self.marked.is_empty() { 0.0 } else { 1.75 };
        // Centered in each `gap_3()` (0.75rem) between columns after `.px_3()` (0.75rem).
        // With the date at the end its handle is on its left edge, measured
        // from the right.
        let date_at_end = cfg.date_position == DatePosition::End;
        let (date_handle_rem, authors_handle_rem) = if date_at_end {
            (
                0.75 + date_rem + 0.375,
                0.75 + mark_offset_rem + authors_rem + 0.375,
            )
        } else {
            (
                0.75 + mark_offset_rem + date_rem + 0.375,
                0.75 + mark_offset_rem + date_rem + 0.75 + authors_rem + 0.375,
            )
        };
        // Stacked rows (beside the preview pane) have no columns to resize.
        let show_handles = count > 0 && !cfg.preview_pane;

        let body: AnyElement = if count == 0 {
            let empty_msg = match &self.status {
                SearchStatus::Searching { .. } => "Searching notmuch database…".to_string(),
                SearchStatus::Error(err) => err.clone(),
                SearchStatus::Done { .. } => {
                    format!("No threads matched `{}`.", self.active_query)
                }
            };
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .text_sm()
                .text_color(muted_fg)
                .child(empty_msg)
                .into_any_element()
        } else {
            let list = uniform_list(
                "notmuch-thread-list",
                count,
                cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                    let selected = this.selected_index;
                    let focused = this.focus_handle.contains_focused(window, cx);
                    let any_marked = !this.marked.is_empty();
                    // The toolbar spans the list, so its width is the rows' width.
                    let list_rem = toolbar::to_rems(this.toolbar_width.get(), window);
                    range
                        .filter_map(|ix| {
                            this.threads.get(ix).cloned().map(|row| {
                                let marked = this.marked.contains(&row.id);
                                let stale = this.stale_threads.contains(&row.id);
                                Self::render_row(
                                    &row,
                                    ix,
                                    ix == selected,
                                    focused,
                                    marked,
                                    any_marked,
                                    stale,
                                    list_rem,
                                    cx,
                                )
                            })
                        })
                        .collect()
                }),
            )
            .track_scroll(&self.scroll_handle)
            .size_full();
            let (viewport, scroll) = (self.scroll_handle.clone(), self.scroll_handle.clone());
            let view = cx.entity_id();
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .size_full()
                .child(list)
                .child(wheel::overlay(
                    move || f32::from(viewport.0.borrow().base_handle.bounds().size.height),
                    std::rc::Rc::new(move |down, cx| {
                        let handle = scroll.0.borrow().base_handle.clone();
                        let (offset, max) = (handle.offset(), handle.max_offset());
                        // The offset is negative once scrolled down.
                        let y = (offset.y - px(down)).max(-max.y).min(px(0.0));
                        handle.set_offset(point(offset.x, y));
                        cx.notify(view);
                    }),
                    self.smooth.clone(),
                    AppConfig::global(cx).scroll_speed,
                    AppZoom::factor(cx),
                ))
                .into_any_element()
        };

        let date_handle = show_handles.then(|| {
            self.render_resize_handle(
                "col-resize-date",
                "col-resize-date-g",
                ResizeColumn::Date,
                date_handle_rem,
                date_at_end,
                window,
                cx,
            )
        });
        let authors_handle = show_handles.then(|| {
            self.render_resize_handle(
                "col-resize-authors",
                "col-resize-authors-g",
                ResizeColumn::Authors,
                authors_handle_rem,
                false,
                window,
                cx,
            )
        });

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .when(self.active_drag.is_some(), |el| el.cursor_col_resize())
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.update_column_drag(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_column_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_column_drag(cx)),
            )
            .child(self.render_query_bar(window, cx))
            .child(
                div()
                    .id("thread-list-focus-scope")
                    .relative()
                    .track_focus(&self.focus_handle)
                    .key_context("ThreadList")
                    .on_action(cx.listener(|this, _: &keymap::ListDown, _, cx| this.move_by(1, cx)))
                    .on_action(cx.listener(|this, _: &keymap::ListUp, _, cx| this.move_by(-1, cx)))
                    .on_action(
                        cx.listener(|this, _: &keymap::ListHalfPageDown, _, cx| {
                            this.move_by(12, cx)
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &keymap::ListHalfPageUp, _, cx| {
                            this.move_by(-12, cx)
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &keymap::ListPageDown, _, cx| this.move_by(24, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &keymap::ListPageUp, _, cx| this.move_by(-24, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &keymap::ListTop, _, cx| this.select_index(0, cx)),
                    )
                    .on_action(cx.listener(|this, _: &keymap::ListBottom, _, cx| {
                        let last = this.threads.len().saturating_sub(1);
                        this.select_index(last, cx);
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListNextUnread, _, cx| {
                        this.jump_unread(true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListPrevUnread, _, cx| {
                        this.jump_unread(false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListSearch, window, cx| {
                        this.focus_query_bar(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListRefresh, _, cx| {
                        this.refresh(cx);
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListToggleMark, _, cx| {
                        this.toggle_mark_at(this.selected_index, true, cx);
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListMarkAll, _, cx| {
                        this.toggle_mark_all(cx);
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListVisual, _, cx| {
                        this.toggle_visual(cx);
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListClearMarks, _, cx| {
                        this.escape_marks(cx);
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListArchive, _, cx| this.archive(cx)))
                    .on_action(cx.listener(|this, _: &keymap::ListSpam, _, cx| this.spam(cx)))
                    .on_action(cx.listener(|this, _: &keymap::ListDelete, _, cx| this.delete(cx)))
                    .on_action(cx.listener(|this, _: &keymap::ListToggleUnread, _, cx| {
                        this.toggle_unread(cx)
                    }))
                    .on_action(
                        cx.listener(|this, _: &keymap::ListToggleFlag, _, cx| this.toggle_flag(cx)),
                    )
                    .on_action(cx.listener(|this, _: &keymap::ListEditTags, _, cx| {
                        this.edit_tags_on_targets(cx);
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListSender, _, cx| {
                        if let Some(row) = this.threads.get(this.selected_index) {
                            cx.emit(ThreadListEvent::SearchSender {
                                thread_id: row.id.clone(),
                            });
                        }
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListOpenTab, _, cx| {
                        this.open_thread_at(this.selected_index, true, cx);
                    }))
                    .on_action(cx.listener(|this, _: &keymap::ListOpen, _, cx| {
                        this.open_thread_at(this.selected_index, false, cx);
                    }))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(body)
                    .when_some(date_handle, |el, h| el.child(h))
                    .when_some(authors_handle, |el, h| el.child(h)),
            )
            .child(self.render_status_bar(cx))
    }
}
