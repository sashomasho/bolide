//! The collapsed sidebar: a rail of saved-search icons.

use crate::icons::{effective_search_icon, lucide_icon};
use crate::keymap;
use gpui_kit::component::{ActiveTheme, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use reorder::{MoveTarget, compute_reordered_names};

use super::*;

impl SidebarView {
    pub(super) fn render_collapsed_rail(&self, cx: &mut Context<Self>) -> Stateful<Div> {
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
            let icon_name = effective_search_icon(entry.icon.as_deref(), &entry.name, &entry.query);
            let query_left = entry.query.clone();
            let query_mid = entry.query.clone();
            let ctx_entry = entry.clone();
            let can_up = compute_reordered_names(&self.entries, MoveTarget::Entry(&entry.name), -1)
                .is_some();
            let can_down =
                compute_reordered_names(&self.entries, MoveTarget::Entry(&entry.name), 1).is_some();
            let tip_text = if unread > 0 {
                format!("{} ({unread} unread)", entry.name)
            } else {
                entry.name.clone()
            };

            items =
                items.child(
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
                        .child(lucide_icon(icon_name).size_4().text_color(
                            if is_active || unread > 0 {
                                fg
                            } else {
                                muted_fg
                            },
                        ))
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
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(keymap::ToggleHelp), cx)
                    })
                    .child(lucide_icon("circle-question-mark").size_4()),
            )
    }
}
