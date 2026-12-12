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

use crate::config::AppConfig;
use crate::icons::{lucide_icon, tag_icon_tooltip};
use crate::keymap::{
    ListArchive, ListBottom, ListDown, ListEditTags, ListHalfPageDown, ListHalfPageUp,
    ListNextUnread, ListOpen, ListPageDown, ListPageUp, ListPrevUnread, ListRefresh, ListSearch,
    ListToggleFlag, ListToggleUnread, ListTop, ListUp, QueryEscape, ZoomReset,
};
use crate::notmuch_db::{SearchEvent, TagUpdate, ThreadRow, spawn_search};
use crate::zoom::AppZoom;
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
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

    fn run_preset(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let q = query.to_string();
        self.query_input.update(cx, |input, cx| {
            input.set_value(q.clone(), window, cx);
        });
        window.focus(&self.focus_handle, cx);
        self.start_search(q, cx);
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
        let muted_fg = theme.muted_foreground;
        let searches = AppConfig::global(cx).effective_searches();

        let mut presets = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .pl_2()
            .border_l_1()
            .border_color(border);
        for (ix, search) in searches.into_iter().enumerate() {
            let active = self.active_query.trim() == search.query.trim();
            let query = search.query;
            let btn = Button::new(("preset-search", ix)).small().label(search.name);
            let btn = if active { btn.primary() } else { btn.outline() };
            presets = presets.child(btn.on_click(cx.listener(move |this, _, window, cx| {
                this.run_preset(&query, window, cx);
            })));
        }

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
            .py_2()
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted_fg)
                    .child("Query:"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.query_input).small().cleanable(true)),
            )
            .child(
                Button::new("run-query")
                    .small()
                    .primary()
                    .label("Search")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_query(window, cx);
                    })),
            )
            .child(presets)
    }

    fn render_column_header(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let slot_count = AppConfig::global(cx).status_icons.len();
        let status_width = if slot_count > 0 {
            Some(rems(
                slot_count as f32 * 1.0 + slot_count.saturating_sub(1) as f32 * 0.25,
            ))
        } else {
            None
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_3()
            .py_1()
            .bg(theme.list_head)
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted_foreground)
            .child(div().w(rems(5.25)).text_right().child("Date"))
            .child(div().w(rems(3.0)).text_right().child("Msgs"))
            .child(div().w(rems(13.25)).child("Authors"))
            .child(div().flex_1().min_w_0().child("Subject"))
            .when_some(status_width, |el, w| el.child(div().w(w).flex_shrink_0()))
            .child(div().w(rems(11.25)).text_right().child("Tags"))
    }

    fn render_row(
        row: &ThreadRow,
        ix: usize,
        selected: bool,
        stale: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let gone = stale && row.tags.iter().any(|t| t == "deleted" || t == "spam");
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
        let count_text = if row.matched == row.total {
            format!("({})", row.total)
        } else {
            format!("({}/{})", row.matched, row.total)
        };

        let cfg = AppConfig::global(cx);
        let row_height = rems(cfg.row_height_px as f32 / 16.0);
        let row_separators = cfg.row_separators;

        let status_icons = render_status_icons(
            "row-status-icon",
            ix,
            &row.tags,
            cfg,
            theme.muted_foreground,
            true,
        );

        let mut tag_strip = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap_1()
            .w(rems(11.25))
            .overflow_hidden()
            .flex_shrink_0();

        for tag in row
            .tags
            .iter()
            .filter(|t| !cfg.is_tag_hidden(t))
            .take(4)
        {
            let (pill_bg, pill_fg) = tag_colors(tag, theme.is_dark(), cfg);
            tag_strip = tag_strip.child(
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
            .when(stale, |el| el.opacity(if gone { 0.45 } else { 0.4 }))
            .child(
                div()
                    .w(rems(5.25))
                    .flex_shrink_0()
                    .text_right()
                    .text_xs()
                    .text_color(fg)
                    .child(row.date_label.clone()),
            )
            .child(
                div()
                    .w(rems(3.0))
                    .flex_shrink_0()
                    .text_right()
                    .text_xs()
                    .text_color(fg)
                    .child(count_text),
            )
            .child(
                div()
                    .w(rems(13.25))
                    .flex_shrink_0()
                    .truncate()
                    .text_color(fg)
                    .when(gone, |el| el.line_through())
                    .child(row.authors.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.foreground)
                    .when(gone, |el| el.line_through())
                    .child(row.subject.clone()),
            )
            .when_some(status_icons, |el, icons| el.child(icons))
            .child(tag_strip);

        div()
            .id(("thread-row", ix))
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
                            .child("/ query · j/k move · a archive · N unread · * flag · l tags · u undo · ? help"),
                    ),
            )
    }
}

impl Render for ThreadListView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let count = self.threads.len();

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
                .text_color(theme.muted_foreground)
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

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.render_query_bar(cx))
            .child(self.render_column_header(cx))
            .child(
                div()
                    .id("thread-list-focus-scope")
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
                    .on_action(cx.listener(|this, _: &ListToggleUnread, _, cx| {
                        this.toggle_tag_on_selected("unread", "Marked unread", "Marked read", cx);
                    }))
                    .on_action(cx.listener(|this, _: &ListToggleFlag, _, cx| {
                        this.toggle_tag_on_selected("flagged", "Flagged", "Unflagged", cx);
                    }))
                    .on_action(cx.listener(|this, _: &ListEditTags, _, cx| {
                        this.edit_tags_on_selected(cx);
                    }))
                    .on_action(cx.listener(|this, _: &ListOpen, _, cx| {
                        this.open_thread_at(this.selected_index, cx);
                    }))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(body),
            )
            .child(self.render_status_bar(cx))
    }
}

pub(crate) fn tag_colors(tag: &str, dark: bool, cfg: &AppConfig) -> (Hsla, Hsla) {
    cfg.tag_pill_colors(tag, dark)
}

/// Render status-tag icons (`[display] status-icons` + `[tag-icons]`).
/// When `fixed_slots` is `true` (thread list), empty slots keep their width so
/// columns stay vertically aligned across rows. When `false` (message headers),
/// only active icons are rendered so headers don't have blank gaps.
pub(crate) fn render_status_icons(
    id_prefix: &'static str,
    item_ix: usize,
    tags: &[String],
    cfg: &AppConfig,
    muted_fg: Hsla,
    fixed_slots: bool,
) -> Option<Div> {
    if cfg.status_icons.is_empty() {
        return None;
    }
    let resolved = cfg.resolve_status_slots(tags);
    if !fixed_slots && resolved.iter().all(Option::is_none) {
        return None;
    }

    let mut strip = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .flex_shrink_0();

    for (slot_ix, hit) in resolved.into_iter().enumerate() {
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
