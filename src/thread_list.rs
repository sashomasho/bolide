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

use crate::addresses;
use crate::config::{
    AppConfig, DEFAULT_AUTHORS_WIDTH_PX, DEFAULT_DATE_WIDTH_PX, DatePosition, RowSpacing,
    StatusIconsPosition,
};
use crate::dates;
use crate::icons::{lucide_icon, tag_icon_tooltip};
use crate::keymap;
use crate::menu::{self, MenuItem, MenuRequest, MenuRun};
use crate::notmuch_db::{
    DbRevision, SearchChanges, SearchEvent, TagUpdate, ThreadRow, all_tags as load_all_tags,
    changes_since, spawn_search,
};
use crate::perf;
use crate::query_history;
use crate::tag_complete::{
    QueryTagTerm, QueryTermKind, accept_query_tag, bare_address, complete_query_tags,
    preview_query_tag, query_tag_term,
};
use crate::toolbar::{self, Tool, ToolbarColors};
use crate::wheel;
use crate::zoom::AppZoom;
use gpui_kit::component::{
    ActiveTheme, Sizable,
    input::{Input, InputEvent, InputState, Position},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use jiff::ZonedDateTime;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// Minimum batch size that always prompts for confirmation before mutating.
const BULK_CONFIRM_THRESHOLD: usize = 500;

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
    /// `first_ms`: when the first batch arrived (for the perf stats).
    Searching {
        first_ms: Option<f32>,
    },
    Done {
        count: usize,
        elapsed_ms: f64,
        first_ms: Option<f32>,
        total_ms: f32,
    },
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

/// Suggestions being walked, and what was typed before.
struct QueryWalk {
    typed: String,
    /// Caret (byte) in `typed`.
    caret: usize,
    term: QueryTagTerm,
    candidates: Vec<String>,
    /// The walked-to suggestion; `None` shows what was typed.
    sel: Option<usize>,
}

/// The query history being walked, and what was typed before.
struct HistoryWalk {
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

    fn submit_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query_input.read(cx).value().to_string();
        let typed = query.clone();
        cx.background_executor()
            .spawn(async move { query_history::record(&typed) })
            .detach();
        window.focus(&self.focus_handle, cx);
        self.start_search(query, false, cx);
    }

    /// Re-run the active query, dropping dimmed stale rows while keeping the
    /// cursor on the same thread (if it still matches) and pruning marks.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let q = self.active_query.clone();
        self.start_search(q, true, cx);
    }

    fn start_search(&mut self, query: String, preserve_selection: bool, cx: &mut Context<Self>) {
        let generation = self.search_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let restore_id = if preserve_selection {
            self.threads.get(self.selected_index).map(|r| r.id.clone())
        } else {
            None
        };
        self.active_query = query.clone();
        cx.emit(ThreadListEvent::QueryChanged {
            query: query.clone(),
        });
        self.threads.clear();
        self.stale_threads.clear();
        if !preserve_selection {
            self.marked.clear();
            self.selected_index = 0;
            self.smooth.stop();
            self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.visual = None;
        self.seen_rev = None;
        self.syncing = false;
        self.pending_sync_rev = None;
        self.sync_task = None;
        self.status = SearchStatus::Searching { first_ms: None };
        let t0 = std::time::Instant::now();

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
                                let first_ms = match this.status {
                                    SearchStatus::Searching {
                                        first_ms: Some(ms), ..
                                    } => ms,
                                    _ => perf::ms_since(t0),
                                };
                                this.status = SearchStatus::Searching {
                                    first_ms: Some(first_ms),
                                };
                                cx.notify();
                                true
                            }
                            SearchEvent::Finished {
                                generation: g,
                                count,
                                elapsed_ms,
                                revision,
                            } if g == current => {
                                let first_ms = match this.status {
                                    SearchStatus::Searching { first_ms, .. } => first_ms,
                                    _ => None,
                                };
                                this.status = SearchStatus::Done {
                                    count,
                                    elapsed_ms,
                                    first_ms,
                                    total_ms: perf::ms_since(t0),
                                };
                                this.seen_rev = Some(revision);
                                this.refresh_unread(cx);
                                if preserve_selection {
                                    if !this.marked.is_empty() {
                                        let present: HashSet<&str> =
                                            this.threads.iter().map(|r| r.id.as_str()).collect();
                                        this.marked.retain(|id| present.contains(id.as_str()));
                                    }
                                    if let Some(ref target_id) = restore_id
                                        && let Some(pos) =
                                            this.threads.iter().position(|r| &r.id == target_id)
                                    {
                                        this.selected_index = pos;
                                        this.scroll_handle
                                            .scroll_to_item(pos, ScrollStrategy::Nearest);
                                    }
                                }
                                if !this.threads.is_empty()
                                    && this.selected_index >= this.threads.len()
                                {
                                    this.selected_index = this.threads.len() - 1;
                                }
                                if let Some(pending) = this.pending_sync_rev.take() {
                                    this.on_db_revision(pending, cx);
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

    /// Incrementally sync this list when the notmuch database revision advances
    /// (e.g. new mail arrived or another client updated tags).
    pub fn on_db_revision(&mut self, rev: DbRevision, cx: &mut Context<Self>) {
        let Some(since) = self.seen_rev.clone() else {
            // Initial search still streaming; remember so we sync right after.
            self.pending_sync_rev = Some(rev);
            return;
        };
        if since.uuid == rev.uuid && since.revision >= rev.revision {
            return;
        }
        if self.syncing {
            self.pending_sync_rev = Some(rev);
            return;
        }

        self.syncing = true;
        let query = self.active_query.clone();
        let gen_expected = self.search_generation.load(Ordering::Acquire);
        self.sync_task = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { changes_since(&query, &since) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.syncing = false;
                if this.search_generation.load(Ordering::Acquire) != gen_expected {
                    return;
                }
                match res {
                    Ok(Some(changes)) => {
                        this.seen_rev = Some(changes.revision.clone());
                        if !changes.changed.is_empty() {
                            this.apply_changes(changes, cx);
                            this.refresh_unread(cx);
                        }
                    }
                    Ok(None) => {
                        // Database UUID changed or >1000 threads changed: full refresh.
                        this.refresh(cx);
                        return;
                    }
                    Err(_) => {
                        // Transient lock error (e.g. mid `notmuch new`); retry next poll.
                    }
                }
                if let Some(pending) = this.pending_sync_rev.take() {
                    this.on_db_revision(pending, cx);
                }
            });
        }));
    }

    fn apply_changes(&mut self, changes: SearchChanges, cx: &mut Context<Self>) {
        let sel_id = self.threads.get(self.selected_index).map(|r| r.id.clone());
        let mut index_by_id: HashMap<String, usize> = self
            .threads
            .iter()
            .enumerate()
            .map(|(ix, r)| (r.id.clone(), ix))
            .collect();
        let mut fresh: HashMap<String, ThreadRow> = changes
            .matching
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();

        let mut to_insert: Vec<ThreadRow> = Vec::new();
        for id in changes.changed {
            match fresh.remove(&id) {
                None => {
                    if index_by_id.contains_key(&id) {
                        self.stale_threads.insert(id);
                    }
                }
                Some(row) => {
                    self.stale_threads.remove(&id);
                    if let Some(&ix) = index_by_id.get(&id) {
                        let is_selected = sel_id.as_deref() == Some(id.as_str());
                        if self.threads[ix].newest_date == row.newest_date || is_selected {
                            self.threads[ix] = row;
                        } else {
                            to_insert.push(row);
                        }
                    } else {
                        to_insert.push(row);
                    }
                }
            }
        }

        if !to_insert.is_empty() {
            let moved: HashSet<String> = to_insert.iter().map(|r| r.id.clone()).collect();
            self.threads.retain(|r| !moved.contains(&r.id));
            // Insert newest-first by `newest_date`.
            for row in to_insert {
                let pos = self
                    .threads
                    .iter()
                    .position(|r| r.newest_date < row.newest_date)
                    .unwrap_or(self.threads.len());
                self.threads.insert(pos, row);
            }
            index_by_id = self
                .threads
                .iter()
                .enumerate()
                .map(|(ix, r)| (r.id.clone(), ix))
                .collect();
        }

        if let Some(ref target_id) = sel_id
            && let Some(&ix) = index_by_id.get(target_id)
        {
            self.selected_index = ix;
        }
        if !self.threads.is_empty() && self.selected_index >= self.threads.len() {
            self.selected_index = self.threads.len() - 1;
        }
        if let SearchStatus::Done { count, .. } = &mut self.status {
            *count = self.threads.len();
        }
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
        if let Some((anchor, base)) = self.visual.clone() {
            self.mark_range(anchor, clamped, &base);
        }
        self.smooth.stop();
        self.scroll_handle
            .scroll_to_item(clamped, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn clear_marks(&mut self, cx: &mut Context<Self>) {
        if !self.marked.is_empty() || self.visual.is_some() {
            self.marked.clear();
            self.visual = None;
            cx.notify();
        }
    }

    fn escape_marks(&mut self, cx: &mut Context<Self>) {
        if self.visual.take().is_some() {
            cx.notify();
        } else if !self.marked.is_empty() {
            self.marked.clear();
            cx.notify();
        }
    }

    fn mark_range(&mut self, a: usize, b: usize, base: &HashSet<String>) {
        if self.threads.is_empty() {
            return;
        }
        let mut next = base.clone();
        let lo = a.min(b).min(self.threads.len() - 1);
        let hi = a.max(b).min(self.threads.len() - 1);
        for row in &self.threads[lo..=hi] {
            next.insert(row.id.clone());
        }
        self.marked = next;
    }

    fn toggle_mark_at(&mut self, index: usize, advance: bool, cx: &mut Context<Self>) {
        let Some(row) = self.threads.get(index) else {
            return;
        };
        self.visual = None;
        let id = row.id.clone();
        if !self.marked.remove(&id) {
            self.marked.insert(id);
        }
        if advance && index + 1 < self.threads.len() {
            self.select_index(index + 1, cx);
        } else {
            cx.notify();
        }
    }

    fn toggle_mark_all(&mut self, cx: &mut Context<Self>) {
        self.visual = None;
        if self.threads.is_empty() {
            return;
        }
        let all_marked = self.threads.iter().all(|r| self.marked.contains(&r.id));
        if all_marked {
            self.marked.clear();
        } else {
            self.marked = self.threads.iter().map(|r| r.id.clone()).collect();
        }
        cx.notify();
    }

    fn toggle_visual(&mut self, cx: &mut Context<Self>) {
        if self.threads.is_empty() {
            return;
        }
        if self.visual.take().is_some() {
            cx.notify();
            return;
        }
        let base = self.marked.clone();
        let anchor = self.selected_index.min(self.threads.len() - 1);
        self.mark_range(anchor, anchor, &base);
        self.visual = Some((anchor, base));
        cx.notify();
    }

    /// Active targets for tag actions: all marked threads in list order when
    /// any are marked, otherwise the currently focused thread.
    fn target_rows(&self) -> Vec<&ThreadRow> {
        if let Some(ids) = &self.menu_targets {
            return self
                .threads
                .iter()
                .filter(|r| ids.contains(&r.id))
                .collect();
        }
        if !self.marked.is_empty() {
            let rows: Vec<&ThreadRow> = self
                .threads
                .iter()
                .filter(|r| self.marked.contains(&r.id))
                .collect();
            if !rows.is_empty() {
                return rows;
            }
        }
        self.threads.get(self.selected_index).into_iter().collect()
    }

    fn archive(&mut self, cx: &mut Context<Self>) {
        self.toggle_tag_on_targets("inbox", "Moved to inbox", "Archived", true, cx);
    }

    fn spam(&mut self, cx: &mut Context<Self>) {
        self.toggle_exclude_tag_on_targets("spam", "Marked spam", "Removed spam", cx);
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        self.toggle_exclude_tag_on_targets("deleted", "Marked deleted", "Undeleted", cx);
    }

    fn toggle_unread(&mut self, cx: &mut Context<Self>) {
        self.toggle_tag_on_targets("unread", "Marked unread", "Marked read", false, cx);
    }

    fn toggle_flag(&mut self, cx: &mut Context<Self>) {
        self.toggle_tag_on_targets("flagged", "Flagged", "Unflagged", false, cx);
    }

    /// Right-click on row `ix`: on a marked row the menu acts on the marked
    /// threads; on any other row on that row alone (which it selects; marks stay).
    fn open_row_menu(
        &mut self,
        ix: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.threads.get(ix).cloned() else {
            return;
        };
        let on_marked = self.marked.contains(&row.id);
        if !on_marked {
            self.select_index(ix, cx);
        }
        let targets: Vec<ThreadRow> = if on_marked {
            self.target_rows().into_iter().cloned().collect()
        } else {
            vec![row.clone()]
        };
        let ids: Vec<String> = targets.iter().map(|t| t.id.clone()).collect();
        let has = |tag: &str| targets.iter().any(|t| t.tags.iter().any(|x| x == tag));
        let all = |tag: &str| targets.iter().all(|t| t.tags.iter().any(|x| x == tag));
        let n = if targets.len() > 1 {
            format!(" ({} threads)", targets.len())
        } else {
            String::new()
        };

        let weak = cx.entity().downgrade();
        let focus = self.focus_handle.clone();
        let key = |action: &dyn Action| menu::shortcut(window, action, Some(&focus));
        // Runs `f` on the list with the menu's threads as the targets.
        let run = |f: fn(&mut Self, &mut Context<Self>)| {
            let (weak, ids) = (weak.clone(), ids.clone());
            MenuRun::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.menu_targets = Some(ids.clone());
                    f(this, cx);
                    this.menu_targets = None;
                });
            })
        };
        // Runs `f` on the list with the right-clicked thread's current index.
        let on_row = |f: fn(&mut Self, usize, &mut Context<Self>)| {
            let (weak, id) = (weak.clone(), row.id.clone());
            MenuRun::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(ix) = this.threads.iter().position(|r| r.id == id) {
                        f(this, ix, cx);
                    }
                });
            })
        };
        let copy = |what: &'static str, text: String| {
            let weak = weak.clone();
            MenuRun::new(move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                let _ = weak.update(cx, |_, cx| {
                    cx.emit(ThreadListEvent::Toast(
                        format!("Copied {what}: {text}"),
                        false,
                    ))
                });
            })
        };
        let item = |icon, label: String, shortcut, run| MenuItem::Item {
            icon,
            label,
            shortcut,
            enabled: true,
            run,
        };

        let mut items = vec![
            item(
                "external-link",
                "Open".into(),
                key(&keymap::ListOpen),
                on_row(|this, ix, cx| this.open_thread_at(ix, false, cx)),
            ),
            item(
                "app-window",
                "Open in tab".into(),
                key(&keymap::ListOpenTab),
                on_row(|this, ix, cx| this.open_thread_at(ix, true, cx)),
            ),
            item(
                "user-search",
                "More from sender".into(),
                key(&keymap::ListSender),
                on_row(|this, ix, cx| {
                    if let Some(row) = this.threads.get(ix) {
                        cx.emit(ThreadListEvent::SearchSender {
                            thread_id: row.id.clone(),
                        });
                    }
                }),
            ),
            MenuItem::Separator,
            item(
                if has("inbox") { "archive" } else { "inbox" },
                format!(
                    "{}{n}",
                    if has("inbox") {
                        "Archive"
                    } else {
                        "Back to inbox"
                    }
                ),
                key(&keymap::ListArchive),
                run(Self::archive),
            ),
            item(
                "shield-alert",
                format!("{}{n}", if all("spam") { "Not spam" } else { "Spam" }),
                key(&keymap::ListSpam),
                run(Self::spam),
            ),
            item(
                "trash",
                format!("{}{n}", if all("deleted") { "Undelete" } else { "Delete" }),
                key(&keymap::ListDelete),
                run(Self::delete),
            ),
            MenuItem::Separator,
            item(
                if has("unread") { "mail-open" } else { "mail" },
                format!(
                    "{}{n}",
                    if has("unread") {
                        "Mark read"
                    } else {
                        "Mark unread"
                    }
                ),
                key(&keymap::ListToggleUnread),
                run(Self::toggle_unread),
            ),
            item(
                "star",
                format!("{}{n}", if has("flagged") { "Unflag" } else { "Flag" }),
                key(&keymap::ListToggleFlag),
                run(Self::toggle_flag),
            ),
            item(
                "tag",
                format!("Edit tags…{n}"),
                key(&keymap::ListEditTags),
                run(Self::edit_tags_on_targets),
            ),
            MenuItem::Separator,
            item(
                if on_marked { "square-check" } else { "square" },
                if on_marked { "Unmark" } else { "Mark" }.into(),
                key(&keymap::ListToggleMark),
                on_row(|this, ix, cx| this.toggle_mark_at(ix, false, cx)),
            ),
        ];
        if !self.marked.is_empty() {
            items.push(item(
                "x",
                "Clear marks".into(),
                key(&keymap::ListClearMarks),
                run(Self::clear_marks),
            ));
        }
        items.extend([
            MenuItem::Separator,
            item(
                "copy",
                "Copy subject".into(),
                None,
                copy("subject", row.subject.clone()),
            ),
            item(
                "fingerprint-pattern",
                "Copy thread query".into(),
                None,
                copy("query", format!("thread:{}", row.id)),
            ),
        ]);

        let header = if on_marked && targets.len() > 1 {
            format!("{} threads marked", targets.len())
        } else {
            row.subject.clone()
        };
        cx.emit(ThreadListEvent::OpenContextMenu(MenuRequest {
            position,
            header: Some(header),
            items: menu::tidy(items),
        }));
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

    /// Update a thread row's tags, unread status, matched count, and stale
    /// (no-longer-matching) state in place after a notmuch mutation.
    /// Count the shown query's unread threads in the background.
    fn refresh_unread(&mut self, cx: &mut Context<Self>) {
        let query = self.active_query.clone();
        // Replacing the task drops an older count still running.
        self.unread_task = Some(cx.spawn(async move |this, cx| {
            let count = cx
                .background_executor()
                .spawn(async move { crate::notmuch_db::count_unread_for_queries(&[query]) })
                .await
                .into_iter()
                .next()
                .flatten();
            let _ = this.update(cx, |this, cx| {
                this.unread_count = count;
                cx.notify();
            });
        }));
    }

    pub fn apply_tag_update(&mut self, update: &TagUpdate, cx: &mut Context<Self>) {
        self.refresh_unread(cx);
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

    fn toggle_tag_on_targets(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        advance_on_remove: bool,
        cx: &mut Context<Self>,
    ) {
        let targets = self.target_rows();
        if targets.is_empty() {
            return;
        }
        let bulk = !self.marked.is_empty();
        let n = targets.len();
        let any_has = targets.iter().any(|r| r.tags.iter().any(|t| t == tag));
        let thread_ids: Vec<String> = targets.iter().map(|r| r.id.clone()).collect();
        let (add, remove, base_label) = if any_has {
            (Vec::new(), vec![tag.to_string()], remove_label)
        } else {
            (vec![tag.to_string()], Vec::new(), add_label)
        };
        let label = if n > 1 {
            format!("{base_label} ({n} threads)")
        } else {
            base_label.to_string()
        };
        let confirm =
            (n >= BULK_CONFIRM_THRESHOLD).then(|| (format!("{base_label} {n} threads?"), false));
        let ended_visual = self.visual.take().is_some();
        cx.emit(ThreadListEvent::MutateThreadsTags {
            thread_ids,
            add,
            remove,
            label,
            confirm,
        });
        if !bulk && any_has && advance_on_remove {
            self.move_by(1, cx);
        } else if ended_visual {
            cx.notify();
        }
    }

    fn toggle_exclude_tag_on_targets(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        cx: &mut Context<Self>,
    ) {
        let targets = self.target_rows();
        if targets.is_empty() {
            return;
        }
        let bulk = !self.marked.is_empty();
        let n = targets.len();
        let all_have = targets.iter().all(|r| r.tags.iter().any(|t| t == tag));
        let thread_ids: Vec<String> = targets.iter().map(|r| r.id.clone()).collect();
        let (add, remove, base_label) = if all_have {
            (Vec::new(), vec![tag.to_string()], remove_label)
        } else {
            (vec![tag.to_string()], vec!["inbox".to_string()], add_label)
        };
        let label = if n > 1 {
            format!("{base_label} ({n} threads)")
        } else {
            base_label.to_string()
        };
        let confirm = if n > 1 {
            let prompt = if all_have {
                format!("{remove_label} on {n} threads?")
            } else {
                format!("{add_label} on {n} threads?")
            };
            Some((prompt, !all_have))
        } else {
            None
        };
        let ended_visual = self.visual.take().is_some();
        cx.emit(ThreadListEvent::MutateThreadsTags {
            thread_ids,
            add,
            remove,
            label,
            confirm,
        });
        if !bulk && !all_have {
            self.move_by(1, cx);
        } else if ended_visual {
            cx.notify();
        }
    }

    fn edit_tags_on_targets(&mut self, cx: &mut Context<Self>) {
        let targets = self.target_rows();
        if targets.is_empty() {
            return;
        }
        let n = targets.len();
        let thread_ids: Vec<String> = targets.iter().map(|r| r.id.clone()).collect();
        let mut tag_set: HashSet<String> = HashSet::new();
        for row in &targets {
            for t in &row.tags {
                tag_set.insert(t.clone());
            }
        }
        let mut current_tags: Vec<String> = tag_set.into_iter().collect();
        current_tags.sort();
        let (title, subtitle) = if n == 1 {
            ("Edit thread tags".to_string(), targets[0].subject.clone())
        } else {
            (
                format!("Edit tags ({n} threads)"),
                format!("{n} marked threads"),
            )
        };
        if self.visual.take().is_some() {
            cx.notify();
        }
        cx.emit(ThreadListEvent::PromptThreadsTags {
            thread_ids,
            title,
            subtitle,
            current_tags,
        });
    }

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

    fn refresh_all_tags(&mut self, cx: &mut Context<Self>) {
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
    fn lookup_addresses(&mut self, cx: &App) {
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

    fn render_query_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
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

    #[allow(clippy::too_many_arguments)]
    fn render_row(
        row: &ThreadRow,
        ix: usize,
        selected: bool,
        list_focused: bool,
        marked: bool,
        any_marked: bool,
        stale: bool,
        list_rem: Option<f32>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let gone = row.tags.iter().any(|t| t == "deleted" || t == "spam");
        // The selection fades while focus is elsewhere (preview, query bar,
        // sidebar), so the bright one always marks where keys go.
        let selected_bg = if list_focused {
            theme.list_active
        } else {
            theme.list_active.opacity(0.45)
        };
        let row_bg = if selected {
            selected_bg
        } else if marked {
            theme.primary.opacity(0.16)
        } else if ix % 2 == 1 {
            theme.list_even
        } else {
            theme.background
        };
        let hover_bg = if selected {
            selected_bg
        } else if marked {
            theme.primary.opacity(0.24)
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
        // Beside the preview pane the list is narrow: authors, subject and
        // tags stack on two or three lines instead of sharing one.
        let stacked = cfg.preview_pane;
        let lines = cfg.preview_row_lines;
        let row_height = if stacked {
            stacked_row_height(lines, cfg.preview_row_spacing)
        } else {
            rems(cfg.row_height_px as f32 / 16.0)
        };
        let row_separators = cfg.row_separators;
        let date_width_px = cfg.date_width_px;
        let date_w = rems(date_width_px as f32 / 16.0);
        let authors_w = rems(cfg.authors_width_px as f32 / 16.0);
        let date_label = dates::format_compact(
            row.newest_date,
            &ZonedDateTime::now(),
            cfg.relative_hours,
            cfg.time_format,
        );
        let stacked_date = stacked.then(|| date_label.clone());
        let date_overflows = estimate_date_px(&date_label, row.unread) > date_width_px as f32;
        let date_at_end = cfg.date_position == DatePosition::End;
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

        let all_tags: Vec<&String> = row.tags.iter().filter(|t| !cfg.is_tag_hidden(t)).collect();
        // Beside the preview with the tags on a line of their own, they get
        // the row's width; sharing a line with the subject, about half of it.
        // Elsewhere (or before the list is measured) a fixed count.
        let tag_budget = match list_rem {
            Some(width) if stacked => {
                let slots = cfg.resolve_status_slots(&row.tags);
                let icons = if icon_pos == StatusIconsPosition::Fixed {
                    slots.len()
                } else {
                    slots.iter().filter(|s| s.is_some()).count()
                };
                let icons_rem = if icons == 0 {
                    0.0
                } else {
                    icons as f32 * 1.25 + 0.125
                };
                let mark_rem = if any_marked { 1.5 } else { 0.0 };
                // Row padding, the scrollbar's gutter and a margin for the estimate.
                let room = width - 1.5 - 1.0 - mark_rem - icons_rem;
                TagBudget::Width(if lines >= 3 { room } else { room * 0.5 })
            }
            _ => TagBudget::Count(6),
        };
        let shown = fit_tags(&all_tags, tag_budget, |t| cfg.pill_icon(t).is_some());
        let hidden_tags: Vec<String> = all_tags[shown..].iter().map(|t| t.to_string()).collect();
        let tag_strip = if all_tags.is_empty() {
            None
        } else {
            let mut strip = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .flex_shrink_0();
            for tag in &all_tags[..shown] {
                strip = strip.child(render_tag_chip(
                    "row-tag",
                    ix,
                    tag,
                    cfg,
                    theme.is_dark(),
                    theme.muted_foreground,
                ));
            }
            if !hidden_tags.is_empty() {
                strip = strip.child(render_more_tags("row-tag-more", ix, &hidden_tags, cx));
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
                    // Always muted, softer than the authors (bold still marks unread).
                    .text_color(theme.muted_foreground)
                    .child(date_label),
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

        let mark_box = any_marked.then(|| {
            div()
                .id(("row-mark-box", ix))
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
                    cx.listener(move |this, _, window, cx| {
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

        let (date_first, date_last) = if date_at_end {
            (None, Some(date_cell))
        } else {
            (Some(date_cell), None)
        };

        let strike = move |mut el: Div| {
            if gone {
                el.text_style().strikethrough = Some(StrikethroughStyle {
                    thickness: strike_thickness,
                    ..Default::default()
                });
            }
            el
        };

        // Dim the row's contents (keeping the selection highlight/left bar crisp)
        // when the thread no longer matches the active query.
        let content = if let Some(date_label) = stacked_date {
            let authors_line = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    strike(div().flex_1().min_w_0().truncate().text_color(fg))
                        .child(row.authors.clone()),
                )
                .when_some(count_badge, |el, badge| el.child(badge.flex_shrink_0()))
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(date_label),
                );
            let subject = strike(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.foreground),
            )
            .child(row.subject.clone());
            let meta = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .flex_shrink_0()
                .overflow_hidden()
                .when_some(meta_strip, |el, meta| el.child(meta))
                .when_some(trailing_icons, |el, icons| el.child(icons));
            let column = if lines >= 3 {
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(authors_line)
                    .child(div().flex().flex_row().child(subject))
                    .child(meta.h(rems(1.25)))
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(authors_line)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(subject)
                            .child(meta),
                    )
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .font_weight(weight)
                .when(stale || gone, |el| {
                    el.opacity(if gone { 0.45 } else { 0.4 })
                })
                .when_some(mark_box, |el, box_el| el.child(box_el))
                .child(column)
        } else {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .font_weight(weight)
                .when(stale || gone, |el| {
                    el.opacity(if gone { 0.45 } else { 0.4 })
                })
                .when_some(mark_box, |el, box_el| el.child(box_el))
                .when_some(date_first, |el, date| el.child(date))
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
                .when_some(trailing_icons, |el, icons| el.child(icons))
                .when_some(date_last, |el, date| el.child(date))
        };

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
            .hover(move |s| s.bg(hover_bg))
            .cursor_pointer()
            .text_sm()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    if event.modifiers.control || event.modifiers.platform {
                        this.visual = None;
                        this.toggle_mark_at(ix, false, cx);
                        this.select_index(ix, cx);
                    } else if event.modifiers.shift {
                        let anchor = this.selected_index;
                        let base = this.marked.clone();
                        this.visual = None;
                        this.mark_range(anchor, ix, &base);
                        this.select_index(ix, cx);
                    } else {
                        this.select_index(ix, cx);
                        if event.click_count >= 2 {
                            this.open_thread_at(ix, true, cx);
                        }
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus_handle, cx);
                    this.open_row_menu(ix, event.position, window, cx);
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
        let mut dx_screen: f32 = (event.position.x - drag.start_x).into();
        // A date column at the row's end grows leftwards (its handle is on its left edge).
        if drag.column == ResizeColumn::Date
            && AppConfig::global(cx).date_position == DatePosition::End
        {
            dx_screen = -dx_screen;
        }
        let next_w = drag
            .column
            .clamp(drag.start_width_px as i32 + (dx_screen * scale).round() as i32);
        let cur_w = drag.column.read_width(AppConfig::global(cx));
        if next_w != cur_w {
            drag.column
                .write_width(cx.global_mut::<AppConfig>(), next_w);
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

    #[allow(clippy::too_many_arguments)]
    fn render_resize_handle(
        &self,
        id: &'static str,
        group: &'static str,
        column: ResizeColumn,
        center_rem: f32,
        from_right: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let accent = cx.theme().list_active_border;
        let dragging = self.active_drag.is_some_and(|drag| drag.column == column);
        let rem_px: f32 = window.rem_size().into();
        let edge_px = px(center_rem * rem_px - 4.0);

        div()
            .id(id)
            .group(group)
            .absolute()
            .top_0()
            .bottom_0()
            .map(|el| {
                if from_right {
                    el.right(edge_px)
                } else {
                    el.left(edge_px)
                }
            })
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
                        s.bg(if dragging {
                            accent
                        } else {
                            accent.opacity(0.6)
                        })
                    }),
            )
    }

    fn render_status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let theme_button = crate::themes::status_button(
            "list-theme",
            move |req, _, cx| {
                let _ = weak.update(cx, |_, cx| cx.emit(ThreadListEvent::OpenContextMenu(req)));
            },
            cx,
        );
        let theme = cx.theme();
        let zoom_pct = AppZoom::percent(cx);
        let stale_count = self.stale_threads.len();
        let show_perf = perf::shown(cx);
        let first_page = |first_ms: &Option<f32>| match first_ms {
            Some(ms) if show_perf => format!(" · first page {ms:.0} ms"),
            _ => String::new(),
        };
        // Like notmuch-tauri: position · unread · marks, then the result count.
        let searching = matches!(self.status, SearchStatus::Searching { .. });
        let position = if self.threads.is_empty() {
            "0".to_string()
        } else {
            format!("{}/{}", self.selected_index + 1, self.threads.len())
        };
        let unread = self.unread_count.filter(|_| !searching);
        let (status_text, is_error) = match &self.status {
            SearchStatus::Searching { first_ms, .. } => {
                (format!("searching…{}", first_page(first_ms)), false)
            }
            SearchStatus::Done {
                count,
                elapsed_ms,
                first_ms,
                total_ms,
            } => {
                let active_count = count.saturating_sub(stale_count);
                let stale_suffix = if stale_count > 0 {
                    format!(" · {stale_count} no longer match ($ to drop)")
                } else {
                    String::new()
                };
                let timing = if show_perf {
                    format!(
                        "{} · all {total_ms:.0} ms (backend {elapsed_ms:.0})",
                        first_page(first_ms)
                    )
                } else {
                    format!(" ({elapsed_ms:.0} ms)")
                };
                (
                    format!(
                        "{active_count} thread{}{stale_suffix}{timing}",
                        if active_count == 1 { "" } else { "s" },
                    ),
                    false,
                )
            }
            SearchStatus::Error(msg) => (format!("Error: {msg}"), true),
        };

        let mark_count = self.marked.len();
        let mark_badge = if self.visual.is_some() {
            Some(format!("-- VISUAL -- {mark_count} marked (Esc ends range)"))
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
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground)
                            .child(format!("{position}{}", if searching { " ⋯" } else { "" })),
                    )
                    .when_some(unread, |el, n| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child("·"),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child(format!("{n} unread")),
                        )
                    })
                    .when_some(mark_badge, |el, badge| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child("·"),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.primary)
                                .child(badge),
                        )
                    })
                    .child(
                        div()
                            .ml_3()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(if is_error {
                                theme.danger
                            } else {
                                theme.muted_foreground
                            })
                            .child(status_text),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .flex_shrink_0()
                    .when(self.window_status, |el| {
                        el.children(perf::meter_element(cx))
                    })
                    .when(self.window_status && zoom_pct != 100, |el| {
                        el.child(
                            div()
                                .id("list-zoom-reset")
                                .px_1p5()
                                .rounded_sm()
                                .bg(theme.muted)
                                .text_color(theme.foreground)
                                .cursor_pointer()
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(keymap::ZoomReset), cx);
                                })
                                .child(format!("{zoom_pct}%")),
                        )
                    })
                    // Last, so it stays put when the zoom badge comes and goes.
                    .when(self.window_status, |el| el.child(theme_button)),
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

pub(crate) fn tag_colors(tag: &str, dark: bool, cfg: &AppConfig) -> (Hsla, Hsla) {
    cfg.tag_pill_colors(tag, dark)
}

/// A tag in a pill strip: its `[tag-icons]` icon (in the tag's color, the
/// name on hover) when it has one, else a pill with its name.
pub(crate) fn render_tag_chip(
    id_prefix: &str,
    item_ix: usize,
    tag: &str,
    cfg: &AppConfig,
    dark: bool,
    muted_fg: Hsla,
) -> AnyElement {
    if let Some(icon_name) = cfg.pill_icon(tag) {
        let tip = tag_icon_tooltip(tag).to_string();
        return div()
            .id(SharedString::from(format!("{id_prefix}-{item_ix}-{tag}")))
            .w_4()
            .h_4()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(
                lucide_icon(icon_name)
                    .size_3p5()
                    .text_color(cfg.tag_icon_color(tag, muted_fg)),
            )
            .into_any_element();
    }
    let (pill_bg, pill_fg) = tag_colors(tag, dark, cfg);
    div()
        .px_1p5()
        .py_0p5()
        .rounded_sm()
        .bg(pill_bg)
        .text_color(pill_fg)
        .text_xs()
        .font_weight(FontWeight::NORMAL)
        .child(tag.to_string())
        .into_any_element()
}

/// Approximate width (in base `1.0x` pixels) of a `text_xs()` date label so
/// we only apply the right-edge fade mask when the Date column is narrower
/// than the date text.
/// How many tags a row may show: a fixed count, or the room (in rems) the
/// strip has.
#[derive(Clone, Copy, Debug)]
pub(crate) enum TagBudget {
    Count(usize),
    Width(f32),
}

/// The "+N" badge for tags left out of a strip; its tooltip names them.
pub(crate) fn render_more_tags(
    id: &'static str,
    ix: usize,
    hidden: &[String],
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let tip = hidden.join(", ");
    div()
        .id((id, ix))
        .flex_shrink_0()
        .px_1p5()
        .py_0p5()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .text_color(theme.muted_foreground)
        .text_xs()
        .font_weight(FontWeight::NORMAL)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(format!("+{}", hidden.len()))
        .into_any_element()
}

/// Estimated width in rems of a `text_xs()` tag pill, padding included.
pub(crate) fn tag_pill_rem(tag: &str) -> f32 {
    text_em(tag) * 0.75 + 0.75
}

/// Estimated width of `text` in ems of the UI font.
pub(crate) fn text_em(text: &str) -> f32 {
    text.chars()
        .map(|c| match c {
            'i' | 'l' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | '\'' | '|' => 0.32,
            'm' | 'w' | 'M' | 'W' => 0.88,
            c if c.is_uppercase() => 0.68,
            c if c.is_ascii() => 0.56,
            // Wide scripts and symbols.
            _ => 0.75,
        })
        .sum()
}

/// How many of `tags` (in order) fit in `budget`, keeping room for the
/// "+N" badge when some are left out. `is_icon` tags take an icon's width.
pub(crate) fn fit_tags(
    tags: &[&String],
    budget: TagBudget,
    is_icon: impl Fn(&str) -> bool,
) -> usize {
    let room = match budget {
        TagBudget::Count(n) => return tags.len().min(n),
        TagBudget::Width(room) => room,
    };
    const GAP: f32 = 0.25;
    let widths: Vec<f32> = tags
        .iter()
        .map(|t| if is_icon(t) { 1.0 } else { tag_pill_rem(t) } + GAP)
        .collect();
    if widths.iter().sum::<f32>() <= room + GAP {
        return tags.len();
    }
    let mut used = 0.0;
    for (n, w) in widths.iter().enumerate() {
        let badge = tag_pill_rem(&format!("+{}", tags.len() - n - 1)) + GAP;
        if used + w + badge > room + GAP {
            return n;
        }
        used += w;
    }
    tags.len()
}

/// Height of a thread-list row stacked on `lines` lines beside the preview pane.
pub fn stacked_row_height(lines: u32, spacing: RowSpacing) -> Rems {
    rems(spacing.padding_rem() + lines as f32 * 1.375)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[::core::prelude::v1::test]
    fn tags_fill_the_room_and_leave_space_for_the_badge() {
        let owned = tags(&[
            "archive", "boza", "deleted", "draft", "work", "later", "todo",
        ]);
        let all: Vec<&String> = owned.iter().collect();
        let no_icons = |_: &str| false;
        // A fixed count stops there.
        assert_eq!(fit_tags(&all, TagBudget::Count(6), no_icons), 6);
        // Plenty of room: every tag.
        assert_eq!(fit_tags(&all, TagBudget::Width(100.0), no_icons), all.len());
        // Tight room: fewer, and what is shown plus the badge fits.
        let room = 12.0;
        let n = fit_tags(&all, TagBudget::Width(room), no_icons);
        assert!(n > 0 && n < all.len());
        let used: f32 = all[..n].iter().map(|t| tag_pill_rem(t) + 0.25).sum::<f32>()
            + tag_pill_rem(&format!("+{}", all.len() - n));
        assert!(used <= room, "{used} > {room}");
        // Icon tags take an icon's width, so more of them fit.
        assert!(fit_tags(&all, TagBudget::Width(room), |_| true) > n);
        // No room at all: only the badge.
        assert_eq!(fit_tags(&all, TagBudget::Width(0.0), no_icons), 0);
    }
}
