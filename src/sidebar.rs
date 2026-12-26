//! Saved-searches sidebar with Lucide SVG icons, collapsible groups, live
//! unread counts, narrow icon rail (`B`), and full keyboard navigation (`s`).

use crate::config::{AppConfig, SavedSearch};
use crate::icons::lucide_icon;
use crate::{keymap, mail::notmuch_db};
use gpui_kit::component::{ActiveTheme, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::collections::HashSet;

mod navigation;
mod rail;
mod reorder;
mod rows;
use reorder::{MoveTarget, compute_reordered_names, order_entries_by_group};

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
    Group { name: String, members: Vec<usize> },
    Entry(usize),
}

/// The theme colors the sidebar draws with.
#[derive(Clone, Copy)]
struct SidebarColors {
    bg: Hsla,
    border: Hsla,
    fg: Hsla,
    muted_fg: Hsla,
    hover_bg: Hsla,
    /// The active search's row in the full sidebar.
    active_bg: Hsla,
    /// The active search's icon in the collapsed rail.
    rail_active_bg: Hsla,
    cursor_bg: Hsla,
    cursor_fg: Hsla,
    /// The active search's icon, the header icon, the focus stripe, and the
    /// collapsed rail's accent.
    focus_border: Hsla,
    badge_bg: Hsla,
}

impl SidebarColors {
    fn of(cx: &App) -> Self {
        let theme = cx.theme();
        Self {
            bg: theme.sidebar,
            border: theme.border,
            fg: theme.sidebar_foreground,
            muted_fg: theme.muted_foreground,
            hover_bg: theme.sidebar_accent,
            active_bg: theme.sidebar_accent,
            rail_active_bg: theme.list_active,
            cursor_bg: theme.primary,
            cursor_fg: theme.primary_foreground,
            focus_border: theme.list_active_border,
            badge_bg: theme.muted,
        }
    }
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

impl SidebarView {
    pub fn new(active_query: Option<String>, cx: &mut Context<Self>) -> Self {
        let cfg = AppConfig::global(cx);
        let entries = order_entries_by_group(cfg.effective_searches().to_vec());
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

        let entries = order_entries_by_group(AppConfig::global(cx).effective_searches().to_vec());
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
                    !is_group && self.entries.get(*ix).is_some_and(|e| e.name == target_name)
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
}

/// "Keys and commands (?)", with the configured key.
fn help_tooltip(window: &mut Window, cx: &mut App) -> AnyView {
    let text = match crate::menu::shortcut(window, &keymap::ToggleHelp, None) {
        Some(key) => format!("Keys and commands ({key})"),
        None => "Keys and commands".to_string(),
    };
    Tooltip::new(text).build(window, cx)
}

impl SidebarView {
    /// The sidebar's key actions: moving, opening, adding, editing,
    /// deleting and reordering searches, and Escape.
    fn on_sidebar_actions(el: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        el.on_action(cx.listener(|this, _: &keymap::SidebarDown, _, cx| this.move_cursor(1, cx)))
            .on_action(cx.listener(|this, _: &keymap::SidebarUp, _, cx| this.move_cursor(-1, cx)))
            .on_action(cx.listener(|this, _: &keymap::SidebarOpen, _, cx| {
                this.activate_cursor(false, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SidebarOpenNewTab, _, cx| {
                this.activate_cursor(true, cx);
            }))
            .on_action(cx.listener(|_, _: &keymap::SidebarNew, _, cx| {
                cx.emit(SidebarEvent::RequestAddSearch { group: None });
            }))
            .on_action(cx.listener(|this, _: &keymap::SidebarEdit, _, cx| {
                if let Some(entry) = this.focused_entry() {
                    cx.emit(SidebarEvent::RequestEditSearch(entry));
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::SidebarDelete, _, cx| {
                if let Some(entry) = this.focused_entry() {
                    cx.emit(SidebarEvent::RequestDeleteSearch(entry));
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::SidebarMoveUp, _, cx| {
                this.move_cursor_item(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SidebarMoveDown, _, cx| {
                this.move_cursor_item(1, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::SidebarEscape, _, cx| {
                this.finish_temporary_expand();
                cx.emit(SidebarEvent::ReturnFocus);
                cx.notify();
            }))
    }

    /// "Searches" with the add and collapse-to-rail buttons.
    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let SidebarColors {
            border,
            fg,
            muted_fg,
            hover_bg,
            focus_border,
            ..
        } = SidebarColors::of(cx);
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
            )
    }

    /// The Help button, and the sidebar's keys while it has focus.
    fn render_footer(focused: bool, cx: &App) -> impl IntoElement {
        let SidebarColors {
            border,
            fg,
            muted_fg,
            hover_bg,
            ..
        } = SidebarColors::of(cx);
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
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(keymap::ToggleHelp), cx)
                    })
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
            })
    }
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.collapsed {
            return self.render_collapsed_rail(cx);
        }

        let focused = self.focus_handle.is_focused(window);
        let width_px = AppConfig::global(cx).sidebar_width_px;
        let colors = SidebarColors::of(cx);
        let root = div()
            .id("sidebar-root")
            .track_focus(&self.focus_handle)
            .key_context("Sidebar");
        Self::on_sidebar_actions(root, cx)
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
            .bg(colors.bg)
            // The focus stripe is drawn over the 1px border (see the end) rather
            // than widening it, which would shift the badges by a pixel.
            .relative()
            .border_r_1()
            .border_color(colors.border)
            .child(self.render_header(cx))
            .child(self.render_entries(focused, cx))
            .child(Self::render_footer(focused, cx))
            // Over the border and the pixel inside it: 2px wide, in place of a
            // 2px border, without taking room from the rows.
            .when(focused, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(-1.))
                        .w(px(2.))
                        .bg(colors.focus_border),
                )
            })
    }
}

#[cfg(test)]
mod tests;
