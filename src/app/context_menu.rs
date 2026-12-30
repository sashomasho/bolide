//! Context menus (sidebar, tab, attachment) and the actions they run.

use crate::keymap;
use crate::{
    config::SavedSearch,
    icons::lucide_icon,
    mail::attachments::AttachmentOp,
    mail::compose::ComposeStart,
    menu::{self, MenuItem, MenuRequest, MenuRun},
    sidebar::SidebarMenuTarget,
};
use gpui_kit::{
    Action, ClipboardItem, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, Point, SharedString, StatefulInteractiveElement, Styled,
    Window, anchored, component::ActiveTheme, div, point, prelude::FluentBuilder, px,
    transparent_black,
};
use std::path::PathBuf;

use super::*;

#[derive(Clone, Debug)]
enum ContextMenuAction {
    OpenSearch {
        query: String,
        new_tab: bool,
    },
    EditSearch(SavedSearch),
    RequestDeleteSearch(String),
    MoveEntry {
        name: String,
        delta: isize,
    },
    CopyQuery(String),
    ToggleGroup(String),
    MoveGroup {
        name: String,
        delta: isize,
    },
    NewSearch {
        group: Option<String>,
    },
    ToggleSidebar,
    Attachment {
        message_path: PathBuf,
        index: usize,
        name: String,
        op: AttachmentOp,
    },
    /// An item of a menu a view asked for (`menu::MenuRequest`).
    Run(MenuRun),
    CloseTab(u64),
    /// Close every tab but `keep` (only those right of it with `right_only`);
    /// compose tabs stay.
    CloseOtherTabs {
        keep: u64,
        right_only: bool,
    },
    Copy {
        text: String,
        what: &'static str,
    },
    NewSearchTab,
    ComposeNew,
}

#[derive(Clone, Debug)]
enum ContextMenuEntry {
    Item {
        icon: &'static str,
        label: String,
        shortcut: Option<SharedString>,
        enabled: bool,
        action: ContextMenuAction,
    },
    Separator,
}

pub(super) struct ContextMenuState {
    position: Point<Pixels>,
    header: Option<String>,
    entries: Vec<ContextMenuEntry>,
    selected: usize,
    focus: FocusHandle,
}

impl AppView {
    pub(super) fn open_sidebar_context_menu(
        &mut self,
        target: &SidebarMenuTarget,
        position: Point<Pixels>,
        collapsed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;

        let sidebar_toggle_item = ContextMenuEntry::Item {
            icon: if collapsed {
                "panel-left-open"
            } else {
                "panel-left-close"
            },
            label: if collapsed {
                "Expand sidebar".to_string()
            } else {
                "Collapse sidebar".to_string()
            },
            shortcut: Some("B".into()),
            enabled: true,
            action: ContextMenuAction::ToggleSidebar,
        };

        let (header, entries) = match target {
            SidebarMenuTarget::Entry {
                entry,
                can_move_up,
                can_move_down,
            } => (
                Some(entry.name.clone()),
                vec![
                    ContextMenuEntry::Item {
                        icon: "list-filter",
                        label: "Open".to_string(),
                        shortcut: Some("Enter".into()),
                        enabled: true,
                        action: ContextMenuAction::OpenSearch {
                            query: entry.query.clone(),
                            new_tab: false,
                        },
                    },
                    ContextMenuEntry::Item {
                        icon: "square-arrow-out-up-right",
                        label: "Open in new tab".to_string(),
                        shortcut: None,
                        enabled: true,
                        action: ContextMenuAction::OpenSearch {
                            query: entry.query.clone(),
                            new_tab: true,
                        },
                    },
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item {
                        icon: "pencil",
                        label: "Edit…".to_string(),
                        shortcut: Some("E".into()),
                        enabled: true,
                        action: ContextMenuAction::EditSearch(entry.clone()),
                    },
                    ContextMenuEntry::Item {
                        icon: "trash",
                        label: "Delete…".to_string(),
                        shortcut: Some("D".into()),
                        enabled: true,
                        action: ContextMenuAction::RequestDeleteSearch(entry.name.clone()),
                    },
                    ContextMenuEntry::Item {
                        icon: "arrow-up",
                        label: "Move up".to_string(),
                        shortcut: Some("K".into()),
                        enabled: *can_move_up,
                        action: ContextMenuAction::MoveEntry {
                            name: entry.name.clone(),
                            delta: -1,
                        },
                    },
                    ContextMenuEntry::Item {
                        icon: "arrow-down",
                        label: "Move down".to_string(),
                        shortcut: Some("J".into()),
                        enabled: *can_move_down,
                        action: ContextMenuAction::MoveEntry {
                            name: entry.name.clone(),
                            delta: 1,
                        },
                    },
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item {
                        icon: "copy",
                        label: "Copy query".to_string(),
                        shortcut: None,
                        enabled: true,
                        action: ContextMenuAction::CopyQuery(entry.query.clone()),
                    },
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item {
                        icon: "plus",
                        label: "New saved search…".to_string(),
                        shortcut: None,
                        enabled: true,
                        action: ContextMenuAction::NewSearch {
                            group: entry.group.clone(),
                        },
                    },
                    sidebar_toggle_item,
                ],
            ),
            SidebarMenuTarget::Group {
                name,
                is_collapsed,
                can_move_up,
                can_move_down,
            } => (
                Some(name.clone()),
                vec![
                    ContextMenuEntry::Item {
                        icon: if *is_collapsed {
                            "chevron-right"
                        } else {
                            "chevron-down"
                        },
                        label: if *is_collapsed {
                            "Expand group".to_string()
                        } else {
                            "Collapse group".to_string()
                        },
                        shortcut: Some("Enter".into()),
                        enabled: true,
                        action: ContextMenuAction::ToggleGroup(name.clone()),
                    },
                    ContextMenuEntry::Item {
                        icon: "plus",
                        label: format!("New search in \"{name}\"…"),
                        shortcut: None,
                        enabled: true,
                        action: ContextMenuAction::NewSearch {
                            group: Some(name.clone()),
                        },
                    },
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item {
                        icon: "arrow-up",
                        label: "Move group up".to_string(),
                        shortcut: Some("K".into()),
                        enabled: *can_move_up,
                        action: ContextMenuAction::MoveGroup {
                            name: name.clone(),
                            delta: -1,
                        },
                    },
                    ContextMenuEntry::Item {
                        icon: "arrow-down",
                        label: "Move group down".to_string(),
                        shortcut: Some("J".into()),
                        enabled: *can_move_down,
                        action: ContextMenuAction::MoveGroup {
                            name: name.clone(),
                            delta: 1,
                        },
                    },
                    ContextMenuEntry::Separator,
                    sidebar_toggle_item,
                ],
            ),
            SidebarMenuTarget::Empty => (
                Some("Saved Searches".to_string()),
                vec![
                    ContextMenuEntry::Item {
                        icon: "plus",
                        label: "New saved search…".to_string(),
                        shortcut: Some("a".into()),
                        enabled: true,
                        action: ContextMenuAction::NewSearch { group: None },
                    },
                    sidebar_toggle_item,
                ],
            ),
        };

        let selected = entries
            .iter()
            .position(|e| matches!(e, ContextMenuEntry::Item { enabled: true, .. }))
            .unwrap_or(0);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.context_menu = Some(ContextMenuState {
            position,
            header,
            entries,
            selected,
            focus,
        });
        cx.notify();
    }

    /// Open a menu (closing the other overlays), its first enabled item chosen.
    fn show_context_menu(
        &mut self,
        position: Point<Pixels>,
        header: Option<String>,
        entries: Vec<ContextMenuEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        let selected = entries
            .iter()
            .position(|e| matches!(e, ContextMenuEntry::Item { enabled: true, .. }))
            .unwrap_or(0);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.context_menu = Some(ContextMenuState {
            position,
            header,
            entries,
            selected,
            focus,
        });
        cx.notify();
    }

    /// A menu a view asked for (thread list rows, ...).
    pub(super) fn open_requested_menu(
        &mut self,
        req: &MenuRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = req
            .items
            .iter()
            .map(|it| match it {
                MenuItem::Item {
                    icon,
                    label,
                    shortcut,
                    enabled,
                    run,
                } => ContextMenuEntry::Item {
                    icon,
                    label: label.clone(),
                    shortcut: shortcut.clone(),
                    enabled: *enabled,
                    action: ContextMenuAction::Run(run.clone()),
                },
                MenuItem::Separator => ContextMenuEntry::Separator,
            })
            .collect();
        self.show_context_menu(req.position, req.header.clone(), entries, window, cx);
    }

    /// Right-click on a tab.
    pub(super) fn open_tab_context_menu(
        &mut self,
        ix: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(ix) else {
            return;
        };
        let (id, n) = (tab.id, self.tabs.len());
        let key = |action: &dyn Action| menu::shortcut(window, action, None);
        let item = |icon, label: &str, shortcut, enabled, action| ContextMenuEntry::Item {
            icon,
            label: label.to_string(),
            shortcut,
            enabled,
            action,
        };
        let mut entries = vec![
            item(
                "x",
                "Close tab",
                key(&keymap::CloseTab),
                n > 1,
                ContextMenuAction::CloseTab(id),
            ),
            item(
                "copy-x",
                "Close other tabs",
                None,
                n > 1,
                ContextMenuAction::CloseOtherTabs {
                    keep: id,
                    right_only: false,
                },
            ),
            item(
                "arrow-right-to-line",
                "Close tabs to the right",
                None,
                ix + 1 < n,
                ContextMenuAction::CloseOtherTabs {
                    keep: id,
                    right_only: true,
                },
            ),
            ContextMenuEntry::Separator,
        ];
        match &tab.kind {
            TabKind::Search { query, .. } => entries.push(item(
                "copy",
                "Copy query",
                None,
                true,
                ContextMenuAction::Copy {
                    text: query.clone(),
                    what: "query",
                },
            )),
            TabKind::Thread {
                thread_id, subject, ..
            } => {
                entries.push(item(
                    "copy",
                    "Copy subject",
                    None,
                    true,
                    ContextMenuAction::Copy {
                        text: subject.clone(),
                        what: "subject",
                    },
                ));
                // As a query: ready for notmuch or the search prompt.
                entries.push(item(
                    "fingerprint-pattern",
                    "Copy thread query",
                    None,
                    true,
                    ContextMenuAction::Copy {
                        text: format!("thread:{thread_id}"),
                        what: "query",
                    },
                ));
            }
            TabKind::Attached { subject: title, .. } | TabKind::Compose { title, .. } => entries
                .push(item(
                    "copy",
                    "Copy subject",
                    None,
                    true,
                    ContextMenuAction::Copy {
                        text: title.clone(),
                        what: "subject",
                    },
                )),
        }
        entries.push(item(
            "plus",
            "New search tab",
            key(&keymap::NewSearchTab),
            true,
            ContextMenuAction::NewSearchTab,
        ));
        entries.push(item(
            "square-pen",
            "New message",
            key(&keymap::ComposeNew),
            true,
            ContextMenuAction::ComposeNew,
        ));
        let header = Some(tab.label().to_string());
        self.show_context_menu(position, header, entries, window, cx);
    }

    fn close_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn step_context_menu(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        let len = menu.entries.len();
        if len == 0 {
            return;
        }
        let mut idx = menu.selected;
        for _ in 0..len {
            idx = ((idx as isize + delta).rem_euclid(len as isize)) as usize;
            if matches!(
                menu.entries.get(idx),
                Some(ContextMenuEntry::Item { enabled: true, .. })
            ) {
                menu.selected = idx;
                cx.notify();
                return;
            }
        }
    }

    fn activate_context_menu_item(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action = match self.context_menu.as_ref().and_then(|m| m.entries.get(ix)) {
            Some(ContextMenuEntry::Item {
                enabled: true,
                action,
                ..
            }) => action.clone(),
            _ => return,
        };
        self.context_menu = None;
        self.execute_context_menu_action(action, window, cx);
    }

    fn execute_context_menu_action(
        &mut self,
        action: ContextMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ContextMenuAction::OpenSearch { query, new_tab } => {
                self.open_saved_search(query, new_tab, window, cx);
            }
            ContextMenuAction::EditSearch(entry) => {
                self.open_search_editor(
                    Some(entry.name.clone()),
                    entry.name,
                    entry.query,
                    entry.icon,
                    entry.group,
                    window,
                    cx,
                );
            }
            ContextMenuAction::RequestDeleteSearch(name) => {
                self.request_delete_saved_search(name, window, cx);
            }
            ContextMenuAction::MoveEntry { name, delta } => {
                let reordered = self.sidebar.read(cx).plan_move_entry(&name, delta);
                if let Some(names) = reordered {
                    self.reorder_saved_searches(&names, cx);
                }
                self.restore_focus(window, cx);
            }
            ContextMenuAction::CopyQuery(query) => {
                cx.write_to_clipboard(ClipboardItem::new_string(query.clone()));
                self.show_toast(format!("Copied query: {query}"), false, cx);
                self.restore_focus(window, cx);
            }
            ContextMenuAction::ToggleGroup(name) => {
                self.sidebar
                    .update(cx, |s, cx| s.toggle_group_by_name(&name, cx));
                self.restore_focus(window, cx);
            }
            ContextMenuAction::MoveGroup { name, delta } => {
                let reordered = self.sidebar.read(cx).plan_move_group(&name, delta);
                if let Some(names) = reordered {
                    self.reorder_saved_searches(&names, cx);
                }
                self.restore_focus(window, cx);
            }
            ContextMenuAction::NewSearch { group } => {
                self.open_search_editor(
                    None,
                    String::new(),
                    String::new(),
                    None,
                    group,
                    window,
                    cx,
                );
            }
            ContextMenuAction::ToggleSidebar => {
                self.sidebar
                    .update(cx, |s, cx| s.toggle_collapsed(window, cx));
                self.restore_focus(window, cx);
            }
            ContextMenuAction::Attachment {
                message_path,
                index,
                name,
                op,
            } => {
                self.restore_focus(window, cx);
                self.handle_attachment_op(message_path, index, name, op, window, cx);
            }
            ContextMenuAction::Run(run) => {
                self.restore_focus(window, cx);
                (run.0)(window, cx);
            }
            ContextMenuAction::CloseTab(id) => {
                self.restore_focus(window, cx);
                self.close_tab_by_id(id, window, cx);
            }
            ContextMenuAction::CloseOtherTabs { keep, right_only } => {
                self.close_other_tabs(keep, right_only, window, cx);
            }
            ContextMenuAction::Copy { text, what } => {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                self.show_toast(format!("Copied {what}: {text}"), false, cx);
                self.restore_focus(window, cx);
            }
            ContextMenuAction::NewSearchTab => {
                let q = self.default_new_tab_query(cx);
                self.open_search_tab(q, true, window, cx);
            }
            ContextMenuAction::ComposeNew => {
                self.open_compose_tab(ComposeStart::New, window, cx);
            }
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_attachment_context_menu(
        &mut self,
        message_path: PathBuf,
        index: usize,
        name: String,
        previewable: bool,
        total_count: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;

        let mut entries = Vec::new();
        if previewable {
            entries.push(ContextMenuEntry::Item {
                icon: "eye",
                label: "Preview".to_string(),
                shortcut: Some("v".into()),
                enabled: true,
                action: ContextMenuAction::Attachment {
                    message_path: message_path.clone(),
                    index,
                    name: name.clone(),
                    op: AttachmentOp::Preview,
                },
            });
        }
        let is_email = crate::mail::attachments::is_email(&name);
        entries.push(ContextMenuEntry::Item {
            icon: if is_email { "mail" } else { "external-link" },
            label: "Open".to_string(),
            shortcut: Some("Enter".into()),
            enabled: true,
            action: ContextMenuAction::Attachment {
                message_path: message_path.clone(),
                index,
                name: name.clone(),
                op: AttachmentOp::Open,
            },
        });
        // Emails open in Bolide; this leaves the system's mail program at hand.
        if is_email {
            entries.push(ContextMenuEntry::Item {
                icon: "external-link",
                label: "Open with system".to_string(),
                shortcut: None,
                enabled: true,
                action: ContextMenuAction::Attachment {
                    message_path: message_path.clone(),
                    index,
                    name: name.clone(),
                    op: AttachmentOp::OpenWithSystem,
                },
            });
        }
        entries.extend([
            ContextMenuEntry::Item {
                icon: "download",
                label: "Save".to_string(),
                shortcut: Some("s".into()),
                enabled: true,
                action: ContextMenuAction::Attachment {
                    message_path: message_path.clone(),
                    index,
                    name: name.clone(),
                    op: AttachmentOp::Save,
                },
            },
            ContextMenuEntry::Item {
                icon: "save",
                label: "Save as…".to_string(),
                shortcut: Some("a".into()),
                enabled: true,
                action: ContextMenuAction::Attachment {
                    message_path: message_path.clone(),
                    index,
                    name: name.clone(),
                    op: AttachmentOp::SaveAs,
                },
            },
        ]);

        if total_count > 1 {
            entries.push(ContextMenuEntry::Separator);
            entries.push(ContextMenuEntry::Item {
                icon: "download",
                label: format!("Save all ({total_count})"),
                shortcut: Some("S".into()),
                enabled: true,
                action: ContextMenuAction::Attachment {
                    message_path,
                    index: 0,
                    name: String::new(),
                    op: AttachmentOp::SaveAll,
                },
            });
        }

        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.context_menu = Some(ContextMenuState {
            position,
            header: Some(name),
            entries,
            selected: 0,
            focus,
        });
        cx.notify();
    }

    pub(super) fn render_context_menu_overlay(
        &self,
        menu: &ContextMenuState,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let bg = theme.popover;
        let fg = theme.popover_foreground;
        let muted_fg = theme.muted_foreground;
        let border = theme.border;
        let active_bg = theme.primary;
        let active_fg = theme.primary_foreground;

        let rem_px: f32 = window.rem_size().into();
        let menu_w = px(15.0 * rem_px);
        let mut est_h = 0.6 * rem_px;
        if menu.header.is_some() {
            est_h += 2.0 * rem_px;
        }
        for entry in &menu.entries {
            est_h += match entry {
                ContextMenuEntry::Item { .. } => 2.0 * rem_px,
                ContextMenuEntry::Separator => 0.6 * rem_px,
            };
        }
        let menu_h = px(est_h);
        let viewport = window.viewport_size();
        let margin = px(8.0);
        let max_x = (viewport.width - menu_w - margin).max(margin);
        let max_y = (viewport.height - menu_h - margin).max(margin);
        let left = menu.position.x.min(max_x).max(margin);
        let top = menu.position.y.min(max_y).max(margin);

        let mut card = div()
            .id("sidebar-context-menu-card")
            .w(menu_w)
            .py_1()
            .rounded_lg()
            .bg(bg)
            .border_1()
            .border_color(border)
            .shadow_lg()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        if let Some(header) = &menu.header {
            card = card
                .child(
                    div()
                        .px_3()
                        .py_1p5()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted_fg)
                        .truncate()
                        .child(header.clone()),
                )
                .child(div().w_full().h(px(1.0)).mb_1().bg(border));
        }

        for (ix, entry) in menu.entries.iter().enumerate() {
            match entry {
                ContextMenuEntry::Separator => {
                    card = card.child(div().w_full().h(px(1.0)).my_1().bg(border));
                }
                ContextMenuEntry::Item {
                    icon,
                    label,
                    shortcut,
                    enabled,
                    ..
                } => {
                    let enabled = *enabled;
                    let is_selected = enabled && menu.selected == ix;
                    let row_bg = if is_selected {
                        active_bg
                    } else {
                        transparent_black()
                    };
                    let icon_fg = if is_selected { active_fg } else { muted_fg };
                    let label_fg = if is_selected {
                        active_fg
                    } else if enabled {
                        fg
                    } else {
                        muted_fg
                    };
                    let key_fg = if is_selected { active_fg } else { muted_fg };

                    let mut row = div()
                        .id(("ctx-menu-item", ix))
                        .px_3()
                        .py_1p5()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2p5()
                        .bg(row_bg)
                        .when(!enabled, |el| el.opacity(0.45))
                        .when(enabled, |el| {
                            el.cursor_pointer()
                                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                    if *hovered
                                        && let Some(m) = &mut this.context_menu
                                        && m.selected != ix
                                    {
                                        m.selected = ix;
                                        cx.notify();
                                    }
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.activate_context_menu_item(ix, window, cx);
                                    }),
                                )
                        })
                        .child(if icon.is_empty() {
                            // No icon (an unchecked choice): keep the labels aligned.
                            div().size_4().flex_shrink_0().into_any_element()
                        } else {
                            lucide_icon(icon)
                                .size_4()
                                .flex_shrink_0()
                                .text_color(icon_fg)
                                .into_any_element()
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(label_fg)
                                .child(label.clone()),
                        );

                    if let Some(key) = shortcut {
                        row = row.child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(key_fg)
                                .child(key.clone()),
                        );
                    }

                    card = card.child(row);
                }
            }
        }

        div()
            .id("sidebar-context-menu-backdrop")
            .occlude()
            .track_focus(&menu.focus)
            .key_context("ContextMenu")
            .on_action(cx.listener(|this, _: &keymap::DismissOverlay, window, cx| {
                this.close_context_menu(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::MenuDown, _, cx| {
                this.step_context_menu(1, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::MenuUp, _, cx| {
                this.step_context_menu(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::MenuSelect, window, cx| {
                if let Some(ix) = this.context_menu.as_ref().map(|m| m.selected) {
                    this.activate_context_menu_item(ix, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_context_menu(window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    this.close_context_menu(window, cx);
                }),
            )
            .absolute()
            .inset_0()
            // Placed by its measured size, so a long menu opened near the
            // bottom (the status bar's theme menu) still fits the window.
            .child(
                anchored()
                    .position(point(left, top))
                    .snap_to_window_with_margin(margin)
                    .child(card),
            )
    }
}
