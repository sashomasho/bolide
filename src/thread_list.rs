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

use crate::config::{
    AppConfig, DEFAULT_AUTHORS_WIDTH_PX, DEFAULT_DATE_WIDTH_PX, StatusIconsPosition,
};
use crate::icons::{lucide_icon, tag_icon_tooltip};
use crate::keymap::{
    ListArchive, ListBottom, ListDelete, ListDown, ListEditTags, ListHalfPageDown, ListHalfPageUp,
    ListNextUnread, ListOpen, ListPageDown, ListPageUp, ListPrevUnread, ListRefresh, ListSearch,
    ListSender, ListSpam, ListToggleFlag, ListToggleUnread, ListTop, ListUp, QueryEscape,
    SaveCurrentSearch, UndoTag, ZoomReset,
};
use crate::notmuch_db::{SearchEvent, TagUpdate, ThreadRow, spawn_search};
use crate::zoom::AppZoom;
use gpui_kit::component::{
    ActiveTheme, Sizable,
    input::{Input, InputEvent, InputState},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::collections::HashSet;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// Events emitted from `ThreadListView` to `AppView`.
#[derive(Clone, Debug)]
pub enum ThreadListEvent {
    OpenThread {
        thread_id: String,
    },
    QueryChanged {
        query: String,
    },
    MutateThreadTags {
        thread_id: String,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
    },
    PromptThreadTags {
        thread_id: String,
        subject: String,
        current_tags: Vec<String>,
    },
    SearchSender {
        thread_id: String,
    },
    PersistDisplayWidth {
        key: &'static str,
        width_px: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResizeColumn {
    Date,
    Authors,
}

impl ResizeColumn {
    fn config_key(self) -> &'static str {
        match self {
            ResizeColumn::Date => "date-width",
            ResizeColumn::Authors => "authors-width",
        }
    }

    fn default_width(self) -> u32 {
        match self {
            ResizeColumn::Date => DEFAULT_DATE_WIDTH_PX,
            ResizeColumn::Authors => DEFAULT_AUTHORS_WIDTH_PX,
        }
    }

    fn clamp(self, px: i32) -> u32 {
        match self {
            ResizeColumn::Date => px.clamp(48, 200) as u32,
            ResizeColumn::Authors => px.clamp(120, 560) as u32,
        }
    }

    fn read_width(self, cfg: &AppConfig) -> u32 {
        match self {
            ResizeColumn::Date => cfg.date_width_px,
            ResizeColumn::Authors => cfg.authors_width_px,
        }
    }

    fn write_width(self, cfg: &mut AppConfig, width_px: u32) {
        match self {
            ResizeColumn::Date => cfg.date_width_px = width_px,
            ResizeColumn::Authors => cfg.authors_width_px = width_px,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ColumnDrag {
    column: ResizeColumn,
    start_x: Pixels,
    start_width_px: u32,
}

#[derive(Clone, Debug)]
enum SearchStatus {
    Searching { loaded: usize },
    Done { count: usize, elapsed_ms: f64 },
    Error(String),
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
    selected_index: usize,
    scroll_handle: UniformListScrollHandle,
    search_generation: Arc<AtomicU64>,
    search_task: Option<Task<()>>,
    status: SearchStatus,
    active_drag: Option<ColumnDrag>,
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
            |this, _input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_query(window, cx);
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
            selected_index: 0,
            scroll_handle: UniformListScrollHandle::new(),
            search_generation: Arc::new(AtomicU64::new(0)),
            search_task: None,
            status: SearchStatus::Searching { loaded: 0 },
            active_drag: None,
        };

        view.start_search(initial_query, cx);
        view
    }

    /// Focus the thread list (used when returning from a message view).
    pub fn focus_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
    }

    fn submit_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query_input.read(cx).value().to_string();
        window.focus(&self.focus_handle, cx);
        self.start_search(query, cx);
    }

    fn start_search(&mut self, query: String, cx: &mut Context<Self>) {
        let generation = self.search_generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.active_query = query.clone();
        cx.emit(ThreadListEvent::QueryChanged {
            query: query.clone(),
        });
        self.threads.clear();
        self.stale_threads.clear();
        self.selected_index = 0;
        self.status = SearchStatus::Searching { loaded: 0 };
        self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);

        let mut rx = spawn_search(query, generation, self.search_generation.clone());

        // Dropping the previous Task cancels receiving from any earlier query.
        self.search_task = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
                let keep_going = this
                    .update(cx, |this, cx| {
                        let current = this.search_generation.load(Ordering::Acquire);
                        match event {
                            SearchEvent::Batch {
                                generation: g,
                                threads,
                            } if g == current => {
                                this.threads.extend(threads);
                                this.status = SearchStatus::Searching {
                                    loaded: this.threads.len(),
                                };
                                cx.notify();
                                true
                            }
                            SearchEvent::Finished {
                                generation: g,
                                count,
                                elapsed_ms,
                            } if g == current => {
                                this.status = SearchStatus::Done { count, elapsed_ms };
                                if !this.threads.is_empty()
                                    && this.selected_index >= this.threads.len()
                                {
                                    this.selected_index = this.threads.len() - 1;
                                }
                                cx.notify();
                                false
                            }
                            SearchEvent::Error {
                                generation: g,
                                message,
                            } if g == current => {
                                this.status = SearchStatus::Error(message);
                                cx.notify();
                                false
                            }
                            _ => false,
                        }
                    })
                    .unwrap_or(false);

                if !keep_going {
                    break;
                }
            }
        }));

        cx.notify();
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

    fn open_thread_at(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.threads.get(index) {
            self.selected_index = index;
            cx.emit(ThreadListEvent::OpenThread {
                thread_id: row.id.clone(),
            });
        }
    }

    /// Update a thread row's tags, unread status, matched count, and stale
    /// (no-longer-matching) state in place after a notmuch mutation.
    pub fn apply_tag_update(&mut self, update: &TagUpdate, cx: &mut Context<Self>) {
        if let Some(row) = self.threads.iter_mut().find(|r| r.id == update.thread_id) {
            row.tags = update.thread_tags.clone();
            row.unread = row.tags.iter().any(|t| t == "unread");
            if let Some(matched_opt) = update.query_matches.get(&self.active_query) {
                match matched_opt {
                    Some(matched) => {
                        row.matched = *matched;
                        self.stale_threads.remove(&update.thread_id);
                    }
                    None => {
                        self.stale_threads.insert(update.thread_id.clone());
                    }
                }
            }
            cx.notify();
        }
    }

    fn toggle_tag_on_selected(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.threads.get(self.selected_index) else {
            return;
        };
        let has_tag = row.tags.iter().any(|t| t == tag);
        let (add, remove, label) = if has_tag {
            (Vec::new(), vec![tag.to_string()], remove_label.to_string())
        } else {
            (vec![tag.to_string()], Vec::new(), add_label.to_string())
        };
        cx.emit(ThreadListEvent::MutateThreadTags {
            thread_id: row.id.clone(),
            add,
            remove,
            label,
        });
    }

    fn toggle_exclude_tag_on_selected(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.threads.get(self.selected_index) else {
            return;
        };
        let has_tag = row.tags.iter().any(|t| t == tag);
        let (add, remove, label) = if has_tag {
            (Vec::new(), vec![tag.to_string()], remove_label.to_string())
        } else {
            (
                vec![tag.to_string()],
                vec!["inbox".to_string()],
                add_label.to_string(),
            )
        };
        cx.emit(ThreadListEvent::MutateThreadTags {
            thread_id: row.id.clone(),
            add,
            remove,
            label,
        });
        if !has_tag {
            self.move_by(1, cx);
        }
    }

    fn edit_tags_on_selected(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.threads.get(self.selected_index) else {
            return;
        };
        cx.emit(ThreadListEvent::PromptThreadTags {
            thread_id: row.id.clone(),
            subject: row.subject.clone(),
            current_tags: row.tags.clone(),
        });
    }

    pub fn focus_query_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input_focus = self.query_input.read(cx).focus_handle(cx);
        window.focus(&input_focus, cx);
        self.query_input.update(cx, |input, cx| {
            input.select_all(window, cx);
        });
    }

    fn render_query_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let bg = theme.secondary;
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.list_hover;
        let active_bg = theme.list_active;
        let active_fg = theme.list_active_border;

        let selected = self.threads.get(self.selected_index);
        let has_sel = selected.is_some();
        let in_inbox = selected.is_some_and(|r| r.tags.iter().any(|t| t == "inbox"));
        let is_spam = selected.is_some_and(|r| r.tags.iter().any(|t| t == "spam"));
        let is_deleted = selected.is_some_and(|r| r.tags.iter().any(|t| t == "deleted"));
        let is_unread = selected.is_some_and(|r| r.unread);
        let is_flagged = selected.is_some_and(|r| r.tags.iter().any(|t| t == "flagged"));

        let tool_btn = |id: &'static str,
                        icon: &'static str,
                        tip: &'static str,
                        active: bool,
                        enabled: bool| {
            let icon_color = if active {
                active_fg
            } else if enabled {
                muted_fg
            } else {
                muted_fg
            };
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
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                })
                .child(lucide_icon(icon).size_4().text_color(icon_color))
        };

        let sep = || div().w(px(1.0)).h_4().mx_1().bg(border).flex_shrink_0();

        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_0p5()
            .flex_shrink_0()
            .child(
                tool_btn(
                    "tb-archive",
                    if in_inbox { "archive" } else { "inbox" },
                    if in_inbox {
                        "Archive thread (a)"
                    } else {
                        "Move to inbox (a)"
                    },
                    false,
                    has_sel,
                )
                .when(has_sel, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_tag_on_selected("inbox", "Moved to inbox", "Archived", cx);
                    }))
                }),
            )
            .child(
                tool_btn(
                    "tb-spam",
                    "octagon-alert",
                    if is_spam {
                        "Not spam (S)"
                    } else {
                        "Mark spam (S)"
                    },
                    is_spam,
                    has_sel,
                )
                .when(has_sel, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_exclude_tag_on_selected(
                            "spam",
                            "Marked spam",
                            "Removed spam",
                            cx,
                        );
                    }))
                }),
            )
            .child(
                tool_btn(
                    "tb-delete",
                    "trash",
                    if is_deleted {
                        "Undelete (D)"
                    } else {
                        "Delete (D)"
                    },
                    is_deleted,
                    has_sel,
                )
                .when(has_sel, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_exclude_tag_on_selected(
                            "deleted",
                            "Marked deleted",
                            "Undeleted",
                            cx,
                        );
                    }))
                }),
            )
            .child(sep())
            .child(
                tool_btn(
                    "tb-unread",
                    if is_unread { "mail-open" } else { "mail" },
                    if is_unread {
                        "Mark read (N)"
                    } else {
                        "Mark unread (N)"
                    },
                    is_unread,
                    has_sel,
                )
                .when(has_sel, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_tag_on_selected("unread", "Marked unread", "Marked read", cx);
                    }))
                }),
            )
            .child(
                tool_btn(
                    "tb-flag",
                    "star",
                    if is_flagged {
                        "Unflag (*)"
                    } else {
                        "Flag (*)"
                    },
                    is_flagged,
                    has_sel,
                )
                .when(has_sel, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_tag_on_selected("flagged", "Flagged", "Unflagged", cx);
                    }))
                }),
            )
            .child(
                tool_btn("tb-tags", "tag", "Edit tags (l)", false, has_sel).when(has_sel, |el| {
                    el.on_click(cx.listener(|this, _, _, cx| {
                        this.edit_tags_on_selected(cx);
                    }))
                }),
            )
            .child(sep())
            .child(
                tool_btn("tb-refresh", "refresh-cw", "Refresh ($ / r)", false, true).on_click(
                    cx.listener(|this, _, _, cx| {
                        let q = this.active_query.clone();
                        this.start_search(q, cx);
                    }),
                ),
            )
            .child(
                tool_btn("tb-undo", "undo-2", "Undo last tag change (u)", false, true).on_click(
                    |_, window, cx| {
                        window.dispatch_action(Box::new(UndoTag), cx);
                    },
                ),
            )
            .child(
                tool_btn(
                    "tb-save-search",
                    "bookmark-plus",
                    "Save current search (W)",
                    false,
                    true,
                )
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(SaveCurrentSearch), cx);
                }),
            );

        div()
            .key_context("QueryBar")
            .on_action(cx.listener(|this, _: &QueryEscape, window, cx| {
                window.focus(&this.focus_handle, cx);
            }))
            .on_action(cx.listener(|this, _: &ListSearch, window, cx| {
                this.focus_query_bar(window, cx);
            }))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .child(lucide_icon("search").size_4().flex_shrink_0().text_color(muted_fg))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.query_input).small().cleanable(true)),
            )
            .child(toolbar)
    }

    fn render_row(
        row: &ThreadRow,
        ix: usize,
        selected: bool,
        stale: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let gone = row.tags.iter().any(|t| t == "deleted" || t == "spam");
        let row_bg = if selected {
            theme.list_active
        } else if ix % 2 == 1 {
            theme.list_even
        } else {
            theme.background
        };
        let hover_bg = if selected {
            theme.list_active
        } else {
            theme.list_hover
        };

        let weight = if row.unread {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        };
        let fg = if row.unread {
            theme.foreground
        } else {
            theme.muted_foreground
        };

        let cfg = AppConfig::global(cx);
        let zoom = AppZoom::factor(cx);
        let strike_thickness = px((2.0 * zoom).max(1.5));
        let row_height = rems(cfg.row_height_px as f32 / 16.0);
        let row_separators = cfg.row_separators;
        let date_width_px = cfg.date_width_px;
        let date_w = rems(date_width_px as f32 / 16.0);
        let authors_w = rems(cfg.authors_width_px as f32 / 16.0);
        let date_overflows = estimate_date_px(&row.date_label, row.unread) > date_width_px as f32;
        let row_group: SharedString = format!("thread-row-g-{ix}").into();

        let count_badge = if row.total > 1 {
            let label = if row.matched < row.total {
                format!("{}/{}", row.matched, row.total)
            } else {
                row.total.to_string()
            };
            let tip = format!("{} of {} messages match", row.matched, row.total);
            Some(
                div()
                    .id(("thread-count-badge", ix))
                    .min_w(rems(1.35))
                    .px_1p5()
                    .py_0p5()
                    .rounded_full()
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground)
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .line_height(rems(0.9))
                    .text_center()
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(label),
            )
        } else {
            None
        };

        let icon_pos = cfg.status_icons_position;
        let status_icons = render_status_icons(
            "row-status-icon",
            ix,
            &row.tags,
            cfg,
            theme.muted_foreground,
            icon_pos == StatusIconsPosition::Fixed,
            icon_pos == StatusIconsPosition::End,
        );

        let visible_tags: Vec<&String> = row
            .tags
            .iter()
            .filter(|t| !cfg.is_tag_hidden(t))
            .take(6)
            .collect();
        let tag_strip = if visible_tags.is_empty() {
            None
        } else {
            let mut strip = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .flex_shrink_0();
            for tag in visible_tags {
                let (pill_bg, pill_fg) = tag_colors(tag, theme.is_dark(), cfg);
                strip = strip.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(pill_bg)
                        .text_color(pill_fg)
                        .text_xs()
                        .font_weight(FontWeight::NORMAL)
                        .child(tag.clone()),
                );
            }
            Some(strip)
        };

        let date_cell = div()
            .relative()
            .w(date_w)
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .whitespace_nowrap()
                    .when(!date_overflows, |el| el.text_right())
                    .text_xs()
                    .text_color(fg)
                    .child(row.date_label.clone()),
            )
            .when(date_overflows, |el| {
                let fade_normal = linear_gradient(
                    90.0,
                    linear_color_stop(row_bg.opacity(0.0), 0.0),
                    linear_color_stop(row_bg, 1.0),
                );
                let fade_hover = linear_gradient(
                    90.0,
                    linear_color_stop(hover_bg.opacity(0.0), 0.0),
                    linear_color_stop(hover_bg, 1.0),
                );
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(rems(1.25))
                        .bg(fade_normal)
                        .group_hover(row_group.clone(), move |s| s.bg(fade_hover)),
                )
            });

        let (leading_icons, trailing_icons) = match icon_pos {
            StatusIconsPosition::End => (None, status_icons),
            StatusIconsPosition::BeforeTags | StatusIconsPosition::Fixed => (status_icons, None),
        };
        let meta_strip = if leading_icons.is_some() || tag_strip.is_some() {
            Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .flex_shrink_0()
                    .when_some(leading_icons, |el, icons| el.child(icons))
                    .when_some(tag_strip, |el, tags| el.child(tags)),
            )
        } else {
            None
        };

        // Dim the row's contents (keeping the selection highlight/left bar crisp)
        // when the thread no longer matches the active query.
        let content = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .font_weight(weight)
            .when(stale || gone, |el| el.opacity(if gone { 0.45 } else { 0.4 }))
            .child(date_cell)
            .child(
                div()
                    .w(authors_w)
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(fg)
                            .when(gone, |mut el| {
                                el.text_style().strikethrough = Some(StrikethroughStyle {
                                    thickness: strike_thickness,
                                    ..Default::default()
                                });
                                el
                            })
                            .child(row.authors.clone()),
                    )
                    .when_some(count_badge, |el, badge| el.child(badge.flex_shrink_0())),
            )
            .when_some(meta_strip, |el, meta| el.child(meta))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.foreground)
                    .when(gone, |mut el| {
                        el.text_style().strikethrough = Some(StrikethroughStyle {
                            thickness: strike_thickness,
                            ..Default::default()
                        });
                        el
                    })
                    .child(row.subject.clone()),
            )
            .when_some(trailing_icons, |el, icons| el.child(icons));

        div()
            .id(("thread-row", ix))
            .group(row_group)
            .h(row_height)
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .px_3()
            .bg(row_bg)
            .when(row_separators, |el| {
                el.border_b_1().border_color(theme.border.opacity(0.45))
            })
            .when(selected, |el| {
                el.border_l_2().border_color(theme.list_active_border)
            })
            .hover(move |s| s.bg(hover_bg))
            .cursor_pointer()
            .text_sm()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    this.select_index(ix, cx);
                    if event.click_count >= 2 {
                        this.open_thread_at(ix, cx);
                    }
                }),
            )
            .child(content)
    }

    fn start_or_reset_column_drag(
        &mut self,
        column: ResizeColumn,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        if event.click_count >= 2 {
            self.active_drag = None;
            let default_w = column.default_width();
            column.write_width(cx.global_mut::<AppConfig>(), default_w);
            cx.emit(ThreadListEvent::PersistDisplayWidth {
                key: column.config_key(),
                width_px: default_w,
            });
            cx.notify();
            return;
        }
        let start_width_px = column.read_width(AppConfig::global(cx));
        self.active_drag = Some(ColumnDrag {
            column,
            start_x: event.position.x,
            start_width_px,
        });
        cx.notify();
    }

    fn update_column_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.active_drag else {
            return;
        };
        if !event.dragging() {
            self.finish_column_drag(cx);
            return;
        }
        let rem_px: f32 = window.rem_size().into();
        let scale = if rem_px > 0.0 { 16.0 / rem_px } else { 1.0 };
        let dx_screen: f32 = (event.position.x - drag.start_x).into();
        let next_w = drag
            .column
            .clamp(drag.start_width_px as i32 + (dx_screen * scale).round() as i32);
        let cur_w = drag.column.read_width(AppConfig::global(cx));
        if next_w != cur_w {
            drag.column.write_width(cx.global_mut::<AppConfig>(), next_w);
            cx.notify();
        }
    }

    fn finish_column_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.active_drag.take() {
            let final_w = drag.column.read_width(AppConfig::global(cx));
            if final_w != drag.start_width_px {
                cx.emit(ThreadListEvent::PersistDisplayWidth {
                    key: drag.column.config_key(),
                    width_px: final_w,
                });
            }
            cx.notify();
        }
    }

    fn render_resize_handle(
        &self,
        id: &'static str,
        group: &'static str,
        column: ResizeColumn,
        center_rem: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let accent = cx.theme().list_active_border;
        let dragging = self
            .active_drag
            .is_some_and(|drag| drag.column == column);
        let rem_px: f32 = window.rem_size().into();
        let left_px = px(center_rem * rem_px - 4.0);

        div()
            .id(id)
            .group(group)
            .absolute()
            .top_0()
            .bottom_0()
            .left(left_px)
            .w(px(8.0))
            .cursor_col_resize()
            .flex()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.start_or_reset_column_drag(column, event, cx);
                }),
            )
            .child(
                div()
                    .w(px(2.0))
                    .h_full()
                    .bg(if dragging {
                        accent
                    } else {
                        transparent_black()
                    })
                    .group_hover(group, move |s| {
                        s.bg(if dragging { accent } else { accent.opacity(0.6) })
                    }),
            )
    }

    fn render_status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let zoom_pct = AppZoom::percent(cx);
        let stale_count = self.stale_threads.len();
        let (status_text, is_error) = match &self.status {
            SearchStatus::Searching { loaded } => {
                (format!("Searching `{}`… ({loaded} loaded)", self.active_query), false)
            }
            SearchStatus::Done { count, elapsed_ms } => {
                let active_count = count.saturating_sub(stale_count);
                let stale_suffix = if stale_count > 0 {
                    format!(" · {stale_count} no longer match ($ to drop)")
                } else {
                    String::new()
                };
                (
                    format!(
                        "{active_count} thread{} for `{}`{stale_suffix} ({elapsed_ms:.0} ms)",
                        if active_count == 1 { "" } else { "s" },
                        self.active_query
                    ),
                    false,
                )
            }
            SearchStatus::Error(msg) => (format!("Error: {msg}"), true),
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .px_3()
            .py_1()
            .bg(theme.secondary)
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(if is_error {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    })
                    .child(status_text),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .flex_shrink_0()
                    .when(zoom_pct != 100, |el| {
                        el.child(
                            div()
                                .id("list-zoom-reset")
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
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child("/ query · j/k move · a archive · D del · N unread · * flag · l tags · u undo · ? help"),
                    ),
            )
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
        // Centered in each `gap_3()` (0.75rem) between columns after `.px_3()` (0.75rem).
        let date_handle_rem = 0.75 + date_rem + 0.375;
        let authors_handle_rem = 0.75 + date_rem + 0.75 + authors_rem + 0.375;
        let show_handles = count > 0;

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
            uniform_list(
                "notmuch-thread-list",
                count,
                cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                    let selected = this.selected_index;
                    range
                        .filter_map(|ix| {
                            this.threads.get(ix).cloned().map(|row| {
                                let stale = this.stale_threads.contains(&row.id);
                                Self::render_row(&row, ix, ix == selected, stale, cx)
                            })
                        })
                        .collect()
                }),
            )
            .track_scroll(&self.scroll_handle)
            .flex_1()
            .size_full()
            .into_any_element()
        };

        let date_handle = show_handles.then(|| {
            self.render_resize_handle(
                "col-resize-date",
                "col-resize-date-g",
                ResizeColumn::Date,
                date_handle_rem,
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
            .child(self.render_query_bar(cx))
            .child(
                div()
                    .id("thread-list-focus-scope")
                    .relative()
                    .track_focus(&self.focus_handle)
                    .key_context("ThreadList")
                    .on_action(cx.listener(|this, _: &ListDown, _, cx| this.move_by(1, cx)))
                    .on_action(cx.listener(|this, _: &ListUp, _, cx| this.move_by(-1, cx)))
                    .on_action(cx.listener(|this, _: &ListHalfPageDown, _, cx| this.move_by(12, cx)))
                    .on_action(cx.listener(|this, _: &ListHalfPageUp, _, cx| this.move_by(-12, cx)))
                    .on_action(cx.listener(|this, _: &ListPageDown, _, cx| this.move_by(24, cx)))
                    .on_action(cx.listener(|this, _: &ListPageUp, _, cx| this.move_by(-24, cx)))
                    .on_action(cx.listener(|this, _: &ListTop, _, cx| this.select_index(0, cx)))
                    .on_action(cx.listener(|this, _: &ListBottom, _, cx| {
                        let last = this.threads.len().saturating_sub(1);
                        this.select_index(last, cx);
                    }))
                    .on_action(
                        cx.listener(|this, _: &ListNextUnread, _, cx| this.jump_unread(true, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &ListPrevUnread, _, cx| this.jump_unread(false, cx)),
                    )
                    .on_action(cx.listener(|this, _: &ListSearch, window, cx| {
                        this.focus_query_bar(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &ListRefresh, _, cx| {
                        let q = this.active_query.clone();
                        this.start_search(q, cx);
                    }))
                    .on_action(cx.listener(|this, _: &ListArchive, _, cx| {
                        this.toggle_tag_on_selected("inbox", "Moved to inbox", "Archived", cx);
                    }))
                    .on_action(cx.listener(|this, _: &ListSpam, _, cx| {
                        this.toggle_exclude_tag_on_selected(
                            "spam",
                            "Marked spam",
                            "Removed spam",
                            cx,
                        );
                    }))
                    .on_action(cx.listener(|this, _: &ListDelete, _, cx| {
                        this.toggle_exclude_tag_on_selected(
                            "deleted",
                            "Marked deleted",
                            "Undeleted",
                            cx,
                        );
                    }))
                    .on_action(cx.listener(|this, _: &ListToggleUnread, _, cx| {
                        this.toggle_tag_on_selected("unread", "Marked unread", "Marked read", cx);
                    }))
                    .on_action(cx.listener(|this, _: &ListToggleFlag, _, cx| {
                        this.toggle_tag_on_selected("flagged", "Flagged", "Unflagged", cx);
                    }))
                    .on_action(cx.listener(|this, _: &ListEditTags, _, cx| {
                        this.edit_tags_on_selected(cx);
                    }))
                    .on_action(cx.listener(|this, _: &ListSender, _, cx| {
                        if let Some(row) = this.threads.get(this.selected_index) {
                            cx.emit(ThreadListEvent::SearchSender {
                                thread_id: row.id.clone(),
                            });
                        }
                    }))
                    .on_action(cx.listener(|this, _: &ListOpen, _, cx| {
                        this.open_thread_at(this.selected_index, cx);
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

pub(crate) fn tag_colors(tag: &str, dark: bool, cfg: &AppConfig) -> (Hsla, Hsla) {
    cfg.tag_pill_colors(tag, dark)
}

/// Approximate width (in base `1.0x` pixels) of a `text_xs()` date label so
/// we only apply the right-edge fade mask when the Date column is narrower
/// than the date text.
fn estimate_date_px(label: &str, bold: bool) -> f32 {
    let scale = if bold { 1.08 } else { 1.0 };
    let base: f32 = label
        .chars()
        .map(|c| match c {
            '0'..='9' => 7.7,
            '-' | ':' | '.' | ' ' => 4.4,
            'A'..='Z' => 8.6,
            'i' | 'l' | 't' | 'f' | 'r' => 4.8,
            _ => 7.2,
        })
        .sum();
    base * scale
}

/// Render status-tag icons (`[display] status-icons` + `[tag-icons]`).
/// When `fixed_slots` is `true`, empty slots keep their width; when `false`,
/// only active icons are rendered. When `reverse` is `true` (for right-aligned
/// strips), slot 0 (`inbox`) is anchored on the far right so additional icons
/// grow smoothly to the left without shifting the right-edge icon.
pub(crate) fn render_status_icons(
    id_prefix: &'static str,
    item_ix: usize,
    tags: &[String],
    cfg: &AppConfig,
    muted_fg: Hsla,
    fixed_slots: bool,
    reverse: bool,
) -> Option<Div> {
    if cfg.status_icons.is_empty() {
        return None;
    }
    let mut resolved: Vec<(usize, Option<(&str, &'static str)>)> = cfg
        .resolve_status_slots(tags)
        .into_iter()
        .enumerate()
        .collect();
    if !fixed_slots && resolved.iter().all(|(_, hit)| hit.is_none()) {
        return None;
    }
    if reverse {
        resolved.reverse();
    }

    let mut strip = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .flex_shrink_0();

    for (slot_ix, hit) in resolved {
        match hit {
            Some((tag, icon_name)) => {
                let color = cfg.tag_icon_color(tag, muted_fg);
                let tip = tag_icon_tooltip(tag).to_string();
                let slot_id = (item_ix << 8) | slot_ix;
                strip = strip.child(
                    div()
                        .id((id_prefix, slot_id))
                        .w_4()
                        .h_4()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(lucide_icon(icon_name).size_3p5().text_color(color)),
                );
            }
            None if fixed_slots => {
                strip = strip.child(div().w_4().h_4().flex_shrink_0());
            }
            None => {}
        }
    }

    Some(strip)
}
