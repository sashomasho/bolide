//! The list of saved searches: group headers and entry rows.

use crate::icons::{effective_search_icon, lucide_icon};

use super::*;

impl SidebarView {
    /// The scrolling list of rows, the cursor row highlighted while focused.
    pub(super) fn render_entries(&self, focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = SidebarColors::of(cx);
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
        for (row_ix, row) in self.visible_rows().iter().enumerate() {
            let is_cursor = focused && row_ix == self.cursor;
            list = match row {
                SidebarRow::Group { name, members } => {
                    list.child(self.render_group_row(row_ix, name, members, is_cursor, colors, cx))
                }
                SidebarRow::Entry(ix) => match self.entries.get(*ix) {
                    Some(entry) => {
                        list.child(self.render_entry_row(row_ix, *ix, entry, is_cursor, colors, cx))
                    }
                    None => list,
                },
            };
        }
        list
    }

    /// A group header: chevron and name, its unread total while folded. A
    /// click folds or unfolds it; a right click opens its menu.
    fn render_group_row(
        &self,
        row_ix: usize,
        name: &str,
        members: &[usize],
        is_cursor: bool,
        colors: SidebarColors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let SidebarColors {
            hover_bg,
            cursor_bg,
            cursor_fg,
            muted_fg,
            badge_bg,
            ..
        } = colors;
        let is_collapsed = self.collapsed_groups.contains(name);
        let group_unread: u32 = members
            .iter()
            .filter_map(|&m| self.unread_counts.get(m).copied().flatten())
            .sum();
        let group_name = name.to_string();
        let ctx_group_name = name.to_string();
        let can_up = compute_reordered_names(&self.entries, MoveTarget::Group(name), -1).is_some();
        let can_down = compute_reordered_names(&self.entries, MoveTarget::Group(name), 1).is_some();
        let chevron = if is_collapsed {
            "chevron-right"
        } else {
            "chevron-down"
        };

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
            .child(lucide_icon(chevron).size_3p5().text_color(if is_cursor {
                cursor_fg
            } else {
                muted_fg
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(if is_cursor { cursor_fg } else { muted_fg })
                    .child(name.to_string()),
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
            })
    }

    /// A saved search: icon, name, an edit button on hover and its unread
    /// count. A click opens it (middle click in a new tab); a right click
    /// opens its menu.
    fn render_entry_row(
        &self,
        row_ix: usize,
        ix: usize,
        entry: &SavedSearch,
        is_cursor: bool,
        colors: SidebarColors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let SidebarColors {
            bg,
            fg,
            muted_fg,
            hover_bg,
            active_bg,
            cursor_bg,
            cursor_fg,
            focus_border,
            badge_bg,
            ..
        } = colors;
        let is_active = self
            .active_query
            .as_deref()
            .is_some_and(|q| q.trim() == entry.query.trim());
        let unread = self.unread_counts.get(ix).copied().flatten().unwrap_or(0);
        let indented = entry.group.as_deref().is_some_and(|g| !g.trim().is_empty());
        let icon_name = effective_search_icon(entry.icon.as_deref(), &entry.name, &entry.query);
        let query_left = entry.query.clone();
        let query_mid = entry.query.clone();
        let edit_entry = entry.clone();
        let ctx_entry = entry.clone();
        let can_up =
            compute_reordered_names(&self.entries, MoveTarget::Entry(&entry.name), -1).is_some();
        let can_down =
            compute_reordered_names(&self.entries, MoveTarget::Entry(&entry.name), 1).is_some();
        let group_id: SharedString = format!("sidebar-row-{ix}").into();
        let row_bg = if is_cursor {
            cursor_bg
        } else if is_active {
            active_bg
        } else {
            transparent_black()
        };

        // The row under the pointer, opaque, so the edit button's fade can
        // cover the end of the name.
        let hover_fill = bg.blend(if is_cursor { cursor_bg } else { hover_bg });
        let fade = linear_gradient(
            90.0,
            linear_color_stop(hover_fill.opacity(0.0), 0.0),
            linear_color_stop(hover_fill, 0.55),
        );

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
            // The name takes the room up to the count; the edit button shows
            // over its end on hover, the name fading out under it.
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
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
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .flex()
                            .items_center()
                            .pl_6()
                            .bg(fade)
                            .invisible()
                            .group_hover(group_id, |s| s.visible())
                            .child(
                                div()
                                    .id(("sidebar-edit-btn", ix))
                                    .p_0p5()
                                    .rounded_sm()
                                    .text_color(if is_cursor { cursor_fg } else { muted_fg })
                                    .hover(move |s| {
                                        s.text_color(if is_cursor { cursor_fg } else { fg })
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(SidebarEvent::RequestEditSearch(
                                            edit_entry.clone(),
                                        ));
                                    }))
                                    .child(lucide_icon("pencil").size_3p5()),
                            ),
                    ),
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
            })
    }
}
