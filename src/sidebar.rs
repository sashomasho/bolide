//! Saved-searches sidebar with Lucide SVG icons, collapsible groups, live
//! unread counts, narrow icon rail (`B`), and full keyboard navigation (`s`).

use crate::config::{AppConfig, SavedSearch};
use crate::icons::{effective_search_icon, lucide_icon};
use crate::keymap::{
    SidebarDelete, SidebarDown, SidebarEdit, SidebarEscape, SidebarMoveDown, SidebarMoveUp,
    SidebarNew, SidebarOpen, SidebarOpenNewTab, SidebarUp, ToggleHelp,
};
use crate::notmuch_db;
use gpui_kit::component::{ActiveTheme, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::collections::HashSet;

/// Target of a right-click context menu in the sidebar.
#[derive(Clone, Debug)]
pub enum SidebarMenuTarget {
    Entry {
        entry: SavedSearch,
        can_move_up: bool,
        can_move_down: bool,
    },
    Group {
        name: String,
        is_collapsed: bool,
        can_move_up: bool,
        can_move_down: bool,
    },
    Empty,
}

/// Events emitted by `SidebarView` to `AppView`.
#[derive(Clone, Debug)]
pub enum SidebarEvent {
    OpenSearch {
        query: String,
        new_tab: bool,
    },
    RequestAddSearch {
        group: Option<String>,
    },
    RequestEditSearch(SavedSearch),
    RequestDeleteSearch(SavedSearch),
    ReorderSearches(Vec<String>),
    OpenContextMenu {
        target: SidebarMenuTarget,
        position: Point<Pixels>,
        collapsed: bool,
    },
    ReturnFocus,
}

#[derive(Clone, Debug)]
enum SidebarRow {
    Group {
        name: String,
        members: Vec<usize>,
    },
    Entry(usize),
}

pub struct SidebarView {
    focus_handle: FocusHandle,
    entries: Vec<SavedSearch>,
    unread_counts: Vec<Option<u32>>,
    counts_generation: u64,
    collapsed_groups: HashSet<String>,
    collapsed: bool,
    /// Expanded temporarily because the user pressed `s` while in rail mode.
    temporary_expanded: bool,
    active_query: Option<String>,
    cursor: usize,
}

impl EventEmitter<SidebarEvent> for SidebarView {}

impl Focusable for SidebarView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[derive(Clone, Debug)]
enum MoveTarget<'a> {
    Entry(&'a str),
    Group(&'a str),
}

/// Split `entries` (already grouped by `order_entries_by_group`) into top-level
/// contiguous blocks: each ungrouped entry is a 1-element block, and each
/// group is a block of all its members.
fn top_level_blocks(entries: &[SavedSearch]) -> Vec<(Option<&str>, std::ops::Range<usize>)> {
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < entries.len() {
        let g = entries[i]
            .group
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(group) = g {
            let start = i;
            while i < entries.len()
                && entries[i].group.as_deref().map(str::trim) == Some(group)
            {
                i += 1;
            }
            blocks.push((Some(group), start..i));
        } else {
            blocks.push((None, i..i + 1));
            i += 1;
        }
    }
    blocks
}

/// Compute the new ordered list of search names after moving an entry or group
/// by `delta` (`-1` = up, `+1` = down). Returns `None` if already at the boundary.
fn compute_reordered_names(
    entries: &[SavedSearch],
    target: MoveTarget<'_>,
    delta: isize,
) -> Option<Vec<String>> {
    if delta == 0 {
        return None;
    }
    let mut reordered = entries.to_vec();
    match target {
        MoveTarget::Entry(name) => {
            let ix = reordered.iter().position(|e| e.name == name)?;
            let group = reordered[ix]
                .group
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(g) = group {
                // Move within the same group.
                let next = (ix as isize + delta) as usize;
                if (ix == 0 && delta < 0) || next >= reordered.len() {
                    return None;
                }
                if reordered[next].group.as_deref().map(str::trim) != Some(g.as_str()) {
                    return None;
                }
                reordered.swap(ix, next);
            } else {
                // Move ungrouped entry across adjacent top-level block.
                let blocks = top_level_blocks(&reordered);
                let b_ix = blocks.iter().position(|(_, r)| r.start == ix)?;
                let next_b = (b_ix as isize + delta) as usize;
                if (b_ix == 0 && delta < 0) || next_b >= blocks.len() {
                    return None;
                }
                let mut new_list = Vec::with_capacity(reordered.len());
                let mut block_ranges: Vec<std::ops::Range<usize>> =
                    blocks.into_iter().map(|(_, r)| r).collect();
                block_ranges.swap(b_ix, next_b);
                for range in block_ranges {
                    new_list.extend_from_slice(&reordered[range]);
                }
                reordered = new_list;
            }
        }
        MoveTarget::Group(group_name) => {
            let blocks = top_level_blocks(&reordered);
            let b_ix = blocks.iter().position(|(g, _)| *g == Some(group_name))?;
            let next_b = (b_ix as isize + delta) as usize;
            if (b_ix == 0 && delta < 0) || next_b >= blocks.len() {
                return None;
            }
            let mut new_list = Vec::with_capacity(reordered.len());
            let mut block_ranges: Vec<std::ops::Range<usize>> =
                blocks.into_iter().map(|(_, r)| r).collect();
            block_ranges.swap(b_ix, next_b);
            for range in block_ranges {
                new_list.extend_from_slice(&reordered[range]);
            }
            reordered = new_list;
        }
    }
    Some(reordered.into_iter().map(|e| e.name).collect())
}

/// Arrange saved searches in file order while clustering members of the same
/// `group` together at the position of the group's first entry.
fn order_entries_by_group(list: Vec<SavedSearch>) -> Vec<SavedSearch> {
    let mut out = Vec::with_capacity(list.len());
    let mut placed_groups: HashSet<String> = HashSet::new();
    for entry in &list {
        match entry.group.as_deref().map(str::trim).filter(|g| !g.is_empty()) {
            None => out.push(entry.clone()),
            Some(group) => {
                if placed_groups.insert(group.to_string()) {
                    for candidate in &list {
                        if candidate.group.as_deref().map(str::trim) == Some(group) {
                            out.push(candidate.clone());
                        }
                    }
                }
            }
        }
    }
    out
}

impl SidebarView {
    pub fn new(active_query: Option<String>, cx: &mut Context<Self>) -> Self {
        let cfg = AppConfig::global(cx);
        let entries = order_entries_by_group(cfg.effective_searches());
        let collapsed = cfg.sidebar_collapsed;
        let mut view = Self {
            focus_handle: cx.focus_handle(),
            unread_counts: vec![None; entries.len()],
            entries,
            counts_generation: 0,
            collapsed_groups: HashSet::new(),
            collapsed,
            temporary_expanded: false,
            active_query,
            cursor: 0,
        };
        view.refresh_counts(cx);
        view
    }

    /// Reload saved searches from the global `AppConfig` and re-query unread counts.
    pub fn reload_from_config(&mut self, cx: &mut Context<Self>) {
        // Remember which entry or group the cursor was on so reordering keeps
        // the cursor glued to the moved item.
        let prev_cursor_target = match self.visible_rows().get(self.cursor) {
            Some(SidebarRow::Entry(ix)) => self.entries.get(*ix).map(|e| (false, e.name.clone())),
            Some(SidebarRow::Group { name, .. }) => Some((true, name.clone())),
            None => None,
        };
        let prev_counts: std::collections::HashMap<String, Option<u32>> = self
            .entries
            .iter()
            .zip(self.unread_counts.iter().copied())
            .map(|(e, c)| (e.query.clone(), c))
            .collect();

        let entries = order_entries_by_group(AppConfig::global(cx).effective_searches());
        self.unread_counts = entries
            .iter()
            .map(|e| prev_counts.get(&e.query).copied().flatten())
            .collect();
        self.entries = entries;

        let rows = self.visible_rows();
        if let Some((is_group, target_name)) = prev_cursor_target {
            if let Some(new_pos) = rows.iter().position(|r| match r {
                SidebarRow::Group { name, .. } => is_group && name == &target_name,
                SidebarRow::Entry(ix) => {
                    !is_group
                        && self
                            .entries
                            .get(*ix)
                            .is_some_and(|e| e.name == target_name)
                }
            }) {
                self.cursor = new_pos;
            } else {
                self.cursor = self.cursor.min(rows.len().saturating_sub(1));
            }
        } else {
            self.cursor = self.cursor.min(rows.len().saturating_sub(1));
        }
        self.refresh_counts(cx);
        cx.notify();
    }

    /// Update which search query is highlighted as active.
    pub fn set_active_query(&mut self, query: Option<String>, cx: &mut Context<Self>) {
        if self.active_query != query {
            self.active_query = query;
            cx.notify();
        }
    }

    /// Refresh unread thread counts asynchronously across all sidebar searches.
    pub fn refresh_counts(&mut self, cx: &mut Context<Self>) {
        self.counts_generation = self.counts_generation.wrapping_add(1);
        let generation = self.counts_generation;
        let queries: Vec<String> = self.entries.iter().map(|e| e.query.clone()).collect();
        if queries.is_empty() {
            self.unread_counts.clear();
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| {
            let counts = cx
                .background_executor()
                .spawn(async move { notmuch_db::count_unread_for_queries(&queries) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.counts_generation == generation && counts.len() == this.entries.len() {
                    this.unread_counts = counts;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Focus the sidebar (`s`). If currently collapsed to the narrow rail,
    /// temporarily expands until the user leaves or pins it with `B`.
    pub fn focus_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.collapsed {
            self.collapsed = false;
            self.temporary_expanded = true;
        }
        // Place cursor on the active search row if visible.
        if let Some(active_q) = self.active_query.as_deref() {
            let rows = self.visible_rows();
            if let Some(pos) = rows.iter().position(|r| match r {
                SidebarRow::Entry(ix) => self
                    .entries
                    .get(*ix)
                    .is_some_and(|e| e.query.trim() == active_q.trim()),
                SidebarRow::Group { .. } => false,
            }) {
                self.cursor = pos;
            }
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Whether the sidebar is currently collapsed to the narrow icon rail.
    pub fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    /// Toggle between full sidebar and narrow icon rail (`B`).
    pub fn toggle_collapsed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.temporary_expanded {
            // Pin the temporarily expanded sidebar open.
            self.temporary_expanded = false;
            self.collapsed = false;
        } else {
            self.collapsed = !self.collapsed;
            if self.collapsed && self.focus_handle.is_focused(window) {
                cx.emit(SidebarEvent::ReturnFocus);
            }
        }
        cx.notify();
    }

    fn finish_temporary_expand(&mut self) {
        if self.temporary_expanded {
            self.temporary_expanded = false;
            self.collapsed = true;
        }
    }

    fn visible_rows(&self) -> Vec<SidebarRow> {
        let mut rows = Vec::new();
        for (ix, entry) in self.entries.iter().enumerate() {
            let group = entry
                .group
                .as_deref()
                .map(str::trim)
                .filter(|g| !g.is_empty());
            if let Some(g) = group {
                let prev_group = ix
                    .checked_sub(1)
                    .and_then(|p| self.entries.get(p))
                    .and_then(|e| e.group.as_deref())
                    .map(str::trim);
                if prev_group != Some(g) {
                    let members: Vec<usize> = self
                        .entries
                        .iter()
                        .enumerate()
                        .filter_map(|(j, e)| {
                            (e.group.as_deref().map(str::trim) == Some(g)).then_some(j)
                        })
                        .collect();
                    rows.push(SidebarRow::Group {
                        name: g.to_string(),
                        members,
                    });
                }
                if !self.collapsed_groups.contains(g) {
                    rows.push(SidebarRow::Entry(ix));
                }
            } else {
                rows.push(SidebarRow::Entry(ix));
            }
        }
        rows
    }

    pub fn toggle_group_by_name(&mut self, group: &str, cx: &mut Context<Self>) {
        self.toggle_group(group, cx);
    }

    pub fn plan_move_entry(&self, name: &str, delta: isize) -> Option<Vec<String>> {
        compute_reordered_names(&self.entries, MoveTarget::Entry(name), delta)
    }

    pub fn plan_move_group(&self, group: &str, delta: isize) -> Option<Vec<String>> {
        compute_reordered_names(&self.entries, MoveTarget::Group(group), delta)
    }

    fn move_cursor_item(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.visible_rows();
        match rows.get(self.cursor) {
            Some(SidebarRow::Entry(ix)) => {
                if let Some(entry) = self.entries.get(*ix) {
                    let name = entry.name.clone();
                    if let Some(names) =
                        compute_reordered_names(&self.entries, MoveTarget::Entry(&name), delta)
                    {
                        cx.emit(SidebarEvent::ReorderSearches(names));
                    }
                }
            }
            Some(SidebarRow::Group { name, .. }) => {
                let name = name.clone();
                if let Some(names) =
                    compute_reordered_names(&self.entries, MoveTarget::Group(&name), delta)
                {
                    cx.emit(SidebarEvent::ReorderSearches(names));
                }
            }
            None => {}
        }
    }

    fn toggle_group(&mut self, group: &str, cx: &mut Context<Self>) {
        if !self.collapsed_groups.remove(group) {
            self.collapsed_groups.insert(group.to_string());
        }
        let max = self.visible_rows().len().saturating_sub(1);
        self.cursor = self.cursor.min(max);
        cx.notify();
    }

    fn move_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.visible_rows().len();
        if len == 0 {
            self.cursor = 0;
            return;
        }
        let max = (len - 1) as isize;
        self.cursor = (self.cursor as isize + delta).clamp(0, max) as usize;
        cx.notify();
    }

    fn activate_cursor(&mut self, new_tab: bool, cx: &mut Context<Self>) {
        let rows = self.visible_rows();
        match rows.get(self.cursor) {
            Some(SidebarRow::Group { name, .. }) => {
                let name = name.clone();
                self.toggle_group(&name, cx);
            }
            Some(SidebarRow::Entry(ix)) => {
                if let Some(entry) = self.entries.get(*ix) {
                    let query = entry.query.clone();
                    self.finish_temporary_expand();
                    cx.emit(SidebarEvent::OpenSearch { query, new_tab });
                    cx.notify();
                }
            }
            None => {}
        }
    }

    fn focused_entry(&self) -> Option<SavedSearch> {
        let rows = self.visible_rows();
        match rows.get(self.cursor) {
            Some(SidebarRow::Entry(ix)) => self.entries.get(*ix).cloned(),
            _ => None,
        }
    }

    fn render_collapsed_rail(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme();
        let sidebar_bg = theme.sidebar;
        let border = theme.border;
        let fg = theme.sidebar_foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.sidebar_accent;
        let active_bg = theme.list_active;
        let accent = theme.list_active_border;

        let mut items = div()
            .id("sidebar-rail-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .py_1p5();

        let mut prev_group: Option<&str> = None;
        for (ix, entry) in self.entries.iter().enumerate() {
            let group = entry
                .group
                .as_deref()
                .map(str::trim)
                .filter(|g| !g.is_empty());
            if ix > 0 && group != prev_group {
                items = items.child(div().w_5().h(px(1.0)).my_0p5().bg(border));
            }
            prev_group = group;

            let is_active = self
                .active_query
                .as_deref()
                .is_some_and(|q| q.trim() == entry.query.trim());
            let unread = self.unread_counts.get(ix).copied().flatten().unwrap_or(0);
            let icon_name =
                effective_search_icon(entry.icon.as_deref(), &entry.name, &entry.query);
            let query_left = entry.query.clone();
            let query_mid = entry.query.clone();
            let ctx_entry = entry.clone();
            let can_up =
                compute_reordered_names(&self.entries, MoveTarget::Entry(&entry.name), -1)
                    .is_some();
            let can_down =
                compute_reordered_names(&self.entries, MoveTarget::Entry(&entry.name), 1).is_some();
            let tip_text = if unread > 0 {
                format!("{} ({unread} unread)", entry.name)
            } else {
                entry.name.clone()
            };

            items = items.child(
                div()
                    .id(("sidebar-rail-item", ix))
                    .relative()
                    .w_8()
                    .h_8()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(if is_active {
                        active_bg
                    } else {
                        transparent_black()
                    })
                    .hover(move |s| s.bg(if is_active { active_bg } else { hover_bg }))
                    .tooltip(move |window, cx| Tooltip::new(tip_text.clone()).build(window, cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, _, cx| {
                            cx.emit(SidebarEvent::OpenSearch {
                                query: query_left.clone(),
                                new_tab: false,
                            });
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |_, _, _, cx| {
                            cx.emit(SidebarEvent::OpenSearch {
                                query: query_mid.clone(),
                                new_tab: true,
                            });
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            cx.emit(SidebarEvent::OpenContextMenu {
                                target: SidebarMenuTarget::Entry {
                                    entry: ctx_entry.clone(),
                                    can_move_up: can_up,
                                    can_move_down: can_down,
                                },
                                position: event.position,
                                collapsed: this.collapsed,
                            });
                        }),
                    )
                    .child(
                        lucide_icon(icon_name)
                            .size_4()
                            .text_color(if is_active || unread > 0 {
                                fg
                            } else {
                                muted_fg
                            }),
                    )
                    .when(unread > 0, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_1()
                                .right_1()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(accent),
                        )
                    }),
            );
        }

        div()
            .id("sidebar-root")
            .track_focus(&self.focus_handle)
            .key_context("Sidebar")
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.emit(SidebarEvent::OpenContextMenu {
                        target: SidebarMenuTarget::Empty,
                        position: event.position,
                        collapsed: this.collapsed,
                    });
                }),
            )
            .w(rems(2.75))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(border)
            .child(
                div()
                    .id("sidebar-rail-expand")
                    .mt_2()
                    .mb_1()
                    .w_8()
                    .h_8()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(muted_fg)
                    .hover(move |s| s.bg(hover_bg).text_color(fg))
                    .tooltip(|window, cx| Tooltip::new("Expand sidebar (B)").build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_collapsed(window, cx);
                    }))
                    .child(lucide_icon("panel-left-open").size_4()),
            )
            .child(items)
            .child(
                div()
                    .id("sidebar-rail-add")
                    .mt_2()
                    .w_8()
                    .h_8()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(muted_fg)
                    .hover(move |s| s.bg(hover_bg).text_color(fg))
                    .tooltip(|window, cx| Tooltip::new("Add saved search (a)").build(window, cx))
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(SidebarEvent::RequestAddSearch { group: None });
                    }))
                    .child(lucide_icon("plus").size_4()),
            )
            .child(
                div()
                    .id("sidebar-rail-help")
                    .mt_1()
                    .mb_2()
                    .w_8()
                    .h_8()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(muted_fg)
                    .hover(move |s| s.bg(hover_bg).text_color(fg))
                    .tooltip(help_tooltip)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleHelp), cx))
                    .child(lucide_icon("circle-question-mark").size_4()),
            )
    }
}

/// "Keys and commands (?)", with the configured key.
fn help_tooltip(window: &mut Window, cx: &mut App) -> AnyView {
    let text = match crate::menu::shortcut(window, &ToggleHelp, None) {
        Some(key) => format!("Keys and commands ({key})"),
        None => "Keys and commands".to_string(),
    };
    Tooltip::new(text).build(window, cx)
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.collapsed {
            return self.render_collapsed_rail(cx);
        }

        let focused = self.focus_handle.is_focused(window);
        let width_px = AppConfig::global(cx).sidebar_width_px;
        let theme = cx.theme();
        let sidebar_bg = theme.sidebar;
        let border = theme.border;
        let fg = theme.sidebar_foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.sidebar_accent;
        let active_bg = theme.sidebar_accent;
        let cursor_bg = theme.primary;
        let cursor_fg = theme.primary_foreground;
        let focus_border = theme.list_active_border;
        let badge_bg = theme.muted;

        let rows = self.visible_rows();
        let mut list = div()
            .id("sidebar-entries")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_0p5()
            .px_2()
            .py_1p5();

        for (row_ix, row) in rows.iter().enumerate() {
            let is_cursor = focused && row_ix == self.cursor;
            match row {
                SidebarRow::Group { name, members } => {
                    let is_collapsed = self.collapsed_groups.contains(name);
                    let group_unread: u32 = members
                        .iter()
                        .filter_map(|&m| self.unread_counts.get(m).copied().flatten())
                        .sum();
                    let group_name = name.clone();
                    let ctx_group_name = name.clone();
                    let can_up =
                        compute_reordered_names(&self.entries, MoveTarget::Group(name), -1)
                            .is_some();
                    let can_down =
                        compute_reordered_names(&self.entries, MoveTarget::Group(name), 1)
                            .is_some();
                    let chevron = if is_collapsed {
                        "chevron-right"
                    } else {
                        "chevron-down"
                    };

                    list = list.child(
                        div()
                            .id(("sidebar-group", row_ix))
                            .mt_2()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .cursor_pointer()
                            .bg(if is_cursor {
                                cursor_bg
                            } else {
                                transparent_black()
                            })
                            .hover(move |s| s.bg(if is_cursor { cursor_bg } else { hover_bg }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cursor = row_ix;
                                this.toggle_group(&group_name, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.cursor = row_ix;
                                    cx.emit(SidebarEvent::OpenContextMenu {
                                        target: SidebarMenuTarget::Group {
                                            name: ctx_group_name.clone(),
                                            is_collapsed,
                                            can_move_up: can_up,
                                            can_move_down: can_down,
                                        },
                                        position: event.position,
                                        collapsed: this.collapsed,
                                    });
                                }),
                            )
                            .child(
                                lucide_icon(chevron)
                                    .size_3p5()
                                    .text_color(if is_cursor { cursor_fg } else { muted_fg }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if is_cursor { cursor_fg } else { muted_fg })
                                    .child(name.clone()),
                            )
                            .when(is_collapsed && group_unread > 0, |el| {
                                el.child(
                                    div()
                                        .px_1p5()
                                        .rounded_sm()
                                        .bg(if is_cursor {
                                            cursor_fg.opacity(0.2)
                                        } else {
                                            badge_bg
                                        })
                                        .text_xs()
                                        .text_color(if is_cursor { cursor_fg } else { muted_fg })
                                        .child(group_unread.to_string()),
                                )
                            }),
                    );
                }
                SidebarRow::Entry(ix) => {
                    let Some(entry) = self.entries.get(*ix) else {
                        continue;
                    };
                    let is_active = self
                        .active_query
                        .as_deref()
                        .is_some_and(|q| q.trim() == entry.query.trim());
                    let unread = self.unread_counts.get(*ix).copied().flatten().unwrap_or(0);
                    let indented = entry
                        .group
                        .as_deref()
                        .is_some_and(|g| !g.trim().is_empty());
                    let icon_name =
                        effective_search_icon(entry.icon.as_deref(), &entry.name, &entry.query);
                    let query_left = entry.query.clone();
                    let query_mid = entry.query.clone();
                    let edit_entry = entry.clone();
                    let ctx_entry = entry.clone();
                    let can_up = compute_reordered_names(
                        &self.entries,
                        MoveTarget::Entry(&entry.name),
                        -1,
                    )
                    .is_some();
                    let can_down = compute_reordered_names(
                        &self.entries,
                        MoveTarget::Entry(&entry.name),
                        1,
                    )
                    .is_some();
                    let group_id: SharedString = format!("sidebar-row-{ix}").into();

                    let row_bg = if is_cursor {
                        cursor_bg
                    } else if is_active {
                        active_bg
                    } else {
                        transparent_black()
                    };

                    list = list.child(
                        div()
                            .id(("sidebar-entry", row_ix))
                            .group(group_id.clone())
                            .py_1p5()
                            .pr_2()
                            .pl(if indented { rems(1.25) } else { rems(0.5) })
                            .rounded_md()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .bg(row_bg)
                            .hover(move |s| s.bg(if is_cursor { cursor_bg } else { hover_bg }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.cursor = row_ix;
                                    this.finish_temporary_expand();
                                    cx.emit(SidebarEvent::OpenSearch {
                                        query: query_left.clone(),
                                        new_tab: false,
                                    });
                                    cx.notify();
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |this, _, _, cx| {
                                    this.cursor = row_ix;
                                    this.finish_temporary_expand();
                                    cx.emit(SidebarEvent::OpenSearch {
                                        query: query_mid.clone(),
                                        new_tab: true,
                                    });
                                    cx.notify();
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.cursor = row_ix;
                                    cx.emit(SidebarEvent::OpenContextMenu {
                                        target: SidebarMenuTarget::Entry {
                                            entry: ctx_entry.clone(),
                                            can_move_up: can_up,
                                            can_move_down: can_down,
                                        },
                                        position: event.position,
                                        collapsed: this.collapsed,
                                    });
                                }),
                            )
                            .child(
                                lucide_icon(icon_name)
                                    .size_4()
                                    .flex_shrink_0()
                                    .text_color(if is_cursor {
                                        cursor_fg
                                    } else if is_active {
                                        focus_border
                                    } else if unread > 0 {
                                        fg
                                    } else {
                                        muted_fg
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(if is_active || unread > 0 {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if is_cursor {
                                        cursor_fg
                                    } else if is_active || unread > 0 {
                                        fg
                                    } else {
                                        muted_fg
                                    })
                                    .child(entry.name.clone()),
                            )
                            .child(
                                div()
                                    .id(("sidebar-edit-btn", *ix))
                                    .p_0p5()
                                    .rounded_sm()
                                    .text_color(if is_cursor { cursor_fg } else { muted_fg })
                                    .hover(move |s| {
                                        s.text_color(if is_cursor { cursor_fg } else { fg })
                                    })
                                    .invisible()
                                    .group_hover(group_id, |s| s.visible())
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(SidebarEvent::RequestEditSearch(
                                            edit_entry.clone(),
                                        ));
                                    }))
                                    .child(lucide_icon("pencil").size_3p5()),
                            )
                            .when(unread > 0, |el| {
                                el.child(
                                    div()
                                        .px_1p5()
                                        .rounded_sm()
                                        .bg(if is_cursor {
                                            cursor_fg.opacity(0.2)
                                        } else {
                                            badge_bg
                                        })
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(if is_cursor { cursor_fg } else { fg })
                                        .child(unread.to_string()),
                                )
                            }),
                    );
                }
            }
        }

        div()
            .id("sidebar-root")
            .track_focus(&self.focus_handle)
            .key_context("Sidebar")
            .on_action(cx.listener(|this, _: &SidebarDown, _, cx| this.move_cursor(1, cx)))
            .on_action(cx.listener(|this, _: &SidebarUp, _, cx| this.move_cursor(-1, cx)))
            .on_action(cx.listener(|this, _: &SidebarOpen, _, cx| {
                this.activate_cursor(false, cx);
            }))
            .on_action(cx.listener(|this, _: &SidebarOpenNewTab, _, cx| {
                this.activate_cursor(true, cx);
            }))
            .on_action(cx.listener(|_, _: &SidebarNew, _, cx| {
                cx.emit(SidebarEvent::RequestAddSearch { group: None });
            }))
            .on_action(cx.listener(|this, _: &SidebarEdit, _, cx| {
                if let Some(entry) = this.focused_entry() {
                    cx.emit(SidebarEvent::RequestEditSearch(entry));
                }
            }))
            .on_action(cx.listener(|this, _: &SidebarDelete, _, cx| {
                if let Some(entry) = this.focused_entry() {
                    cx.emit(SidebarEvent::RequestDeleteSearch(entry));
                }
            }))
            .on_action(cx.listener(|this, _: &SidebarMoveUp, _, cx| {
                this.move_cursor_item(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &SidebarMoveDown, _, cx| {
                this.move_cursor_item(1, cx);
            }))
            .on_action(cx.listener(|this, _: &SidebarEscape, _, cx| {
                this.finish_temporary_expand();
                cx.emit(SidebarEvent::ReturnFocus);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.emit(SidebarEvent::OpenContextMenu {
                        target: SidebarMenuTarget::Empty,
                        position: event.position,
                        collapsed: this.collapsed,
                    });
                }),
            )
            .w(rems(width_px as f32 / 16.0))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(sidebar_bg)
            .when(focused, |el| el.border_r_2().border_color(focus_border))
            .when(!focused, |el| el.border_r_1().border_color(border))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(lucide_icon("mail").size_4().text_color(focus_border))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(fg)
                                    .truncate()
                                    .child("Searches"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_0p5()
                            .child(
                                div()
                                    .id("sidebar-add-btn")
                                    .p_1()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .text_color(muted_fg)
                                    .hover(move |s| s.bg(hover_bg).text_color(fg))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("Add saved search (a)").build(window, cx)
                                    })
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(SidebarEvent::RequestAddSearch { group: None });
                                    }))
                                    .child(lucide_icon("plus").size_4()),
                            )
                            .child(
                                div()
                                    .id("sidebar-collapse-btn")
                                    .p_1()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .text_color(muted_fg)
                                    .hover(move |s| s.bg(hover_bg).text_color(fg))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("Collapse to icon rail (B)").build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_collapsed(window, cx);
                                    }))
                                    .child(lucide_icon("panel-left-close").size_4()),
                            ),
                    ),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .border_t_1()
                    .border_color(border)
                    .text_xs()
                    .text_color(muted_fg)
                    .child(
                        div()
                            .id("sidebar-help-btn")
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .py_0p5()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg).text_color(fg))
                            .tooltip(help_tooltip)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleHelp), cx))
                            .child(lucide_icon("circle-question-mark").size_4())
                            .child("Help"),
                    )
                    // Only while the sidebar has focus, as in notmuch-tauri.
                    .when(focused, |el| {
                        el.child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .child("Enter open · o new tab · a/e/D edit · J/K move · Esc back"),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn clusters_grouped_entries_at_first_member_position() {
        let mk = |name: &str, group: Option<&str>| SavedSearch {
            name: name.to_string(),
            query: format!("tag:{name}"),
            icon: None,
            group: group.map(str::to_string),
            key: None,
        };
        let ordered = order_entries_by_group(vec![
            mk("Inbox", None),
            mk("Alerts", Some("Work")),
            mk("Personal", None),
            mk("GitLab", Some("Work")),
            mk("Receipts", Some("Finance")),
        ]);
        let names: Vec<&str> = ordered.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Inbox", "Alerts", "GitLab", "Personal", "Receipts"]);

        // Move inside a group: GitLab up swaps with Alerts.
        let moved_in_group =
            compute_reordered_names(&ordered, MoveTarget::Entry("GitLab"), -1).unwrap();
        assert_eq!(
            moved_in_group,
            vec!["Inbox", "GitLab", "Alerts", "Personal", "Receipts"]
        );
        // Moving Alerts up hits the top of its group.
        assert!(compute_reordered_names(&ordered, MoveTarget::Entry("Alerts"), -1).is_none());

        // Moving an ungrouped entry (Inbox) down moves it past the whole Work group.
        let moved_ungrouped =
            compute_reordered_names(&ordered, MoveTarget::Entry("Inbox"), 1).unwrap();
        assert_eq!(
            moved_ungrouped,
            vec!["Alerts", "GitLab", "Inbox", "Personal", "Receipts"]
        );

        // Moving a whole group (Work) down swaps it past Personal.
        let moved_group =
            compute_reordered_names(&ordered, MoveTarget::Group("Work"), 1).unwrap();
        assert_eq!(
            moved_group,
            vec!["Inbox", "Personal", "Alerts", "GitLab", "Receipts"]
        );
    }
}
