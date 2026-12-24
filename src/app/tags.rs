//! Tag mutations on threads and messages, undo, and the bulk-change confirmation.

use crate::keymap;
use crate::{
    icons::lucide_icon,
    mail::notmuch_db::{self, BatchTagUpdate, TagChange, TagUpdate},
};
use gpui_kit::{
    Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement, Styled,
    Window,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::FluentBuilder,
    rems, rgba,
};

use super::*;

const MAX_UNDO_HISTORY: usize = 50;

#[derive(Clone, Debug)]
pub(super) struct UndoEntry {
    label: String,
    thread_ids: Vec<String>,
    changes: Vec<TagChange>,
}

#[derive(Clone, Debug)]
pub(super) enum TagTarget {
    Threads {
        thread_ids: Vec<String>,
        title: String,
        subtitle: String,
        current_tags: Vec<String>,
    },
    Messages {
        thread_id: String,
        message_ids: Vec<String>,
        title: String,
        subtitle: String,
        current_tags: Vec<String>,
    },
}

impl TagTarget {
    pub(super) fn title(&self) -> &str {
        match self {
            TagTarget::Threads { title, .. } | TagTarget::Messages { title, .. } => title,
        }
    }

    pub(super) fn subtitle(&self) -> &str {
        match self {
            TagTarget::Threads { subtitle, .. } | TagTarget::Messages { subtitle, .. } => subtitle,
        }
    }

    pub(super) fn current_tags(&self) -> &[String] {
        match self {
            TagTarget::Threads { current_tags, .. } | TagTarget::Messages { current_tags, .. } => {
                current_tags
            }
        }
    }
}

pub(super) struct BulkConfirmState {
    pub(super) thread_ids: Vec<String>,
    pub(super) add: Vec<String>,
    pub(super) remove: Vec<String>,
    pub(super) label: String,
    pub(super) prompt: String,
    pub(super) is_danger: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TagFeedback {
    RecordUndo,
    Undone,
    Silent,
}

/// The 2px line over a split pane: the accent while it has focus.
pub(super) fn format_tag_label(add: &[String], remove: &[String]) -> String {
    let mut parts = Vec::with_capacity(add.len() + remove.len());
    for tag in add {
        parts.push(format!("+{tag}"));
    }
    for tag in remove {
        parts.push(format!("-{tag}"));
    }
    parts.join(" ")
}

impl AppView {
    fn apply_tag_update_result(
        &mut self,
        result: anyhow::Result<TagUpdate>,
        label: String,
        feedback: TagFeedback,
        cx: &mut Context<Self>,
    ) {
        let batch = result.map(|update| {
            let changes = update.changes.clone();
            BatchTagUpdate {
                updates: vec![update],
                changes,
            }
        });
        self.apply_batch_tag_update_result(batch, label, feedback, cx);
    }

    fn apply_batch_tag_update_result(
        &mut self,
        result: anyhow::Result<BatchTagUpdate>,
        label: String,
        feedback: TagFeedback,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(batch) => {
                // Propagate live tag updates to EVERY open search tab and matching thread tab.
                let thread_views = self.thread_views();
                for update in &batch.updates {
                    for tab in &self.tabs {
                        if let TabKind::Search { view, .. } = &tab.kind {
                            view.update(cx, |list, cx| list.apply_tag_update(update, cx));
                        }
                    }
                    for view in &thread_views {
                        view.update(cx, |t, cx| t.apply_tag_update(update, cx));
                    }
                }
                self.sidebar.update(cx, |s, cx| s.refresh_counts(cx));
                if !batch.changes.is_empty() {
                    self.check_db_revision(cx);
                }
                match feedback {
                    TagFeedback::Silent => {}
                    TagFeedback::RecordUndo => {
                        if batch.changes.is_empty() {
                            self.show_toast(format!("{label} (no change)"), false, cx);
                        } else {
                            let thread_ids =
                                batch.updates.into_iter().map(|u| u.thread_id).collect();
                            self.undo_stack.push(UndoEntry {
                                label: label.clone(),
                                thread_ids,
                                changes: batch.changes,
                            });
                            if self.undo_stack.len() > MAX_UNDO_HISTORY {
                                self.undo_stack.remove(0);
                            }
                            self.show_toast(format!("{label} · u to undo"), false, cx);
                        }
                    }
                    TagFeedback::Undone => {
                        if batch.changes.is_empty() {
                            self.show_toast(format!("{label} (no change)"), false, cx);
                        } else {
                            self.show_toast(format!("Undone: {label}"), false, cx);
                        }
                    }
                }
            }
            Err(err) => {
                self.show_toast(format!("Tag error: {err:#}"), true, cx);
            }
        }
    }

    pub(super) fn mark_thread_read_silently(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let queries = self.active_search_queries();
        let remove = vec!["unread".to_string()];
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { notmuch_db::tag_thread(&thread_id, &[], &remove, &queries) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.apply_tag_update_result(res, String::new(), TagFeedback::Silent, cx);
            });
        })
        .detach();
    }

    pub(super) fn run_thread_tag_mutation(
        &mut self,
        thread_id: String,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
        cx: &mut Context<Self>,
    ) {
        self.run_threads_tag_mutation(vec![thread_id], add, remove, label, cx);
    }

    pub(super) fn run_threads_tag_mutation(
        &mut self,
        thread_ids: Vec<String>,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
        cx: &mut Context<Self>,
    ) {
        if thread_ids.is_empty() || (add.is_empty() && remove.is_empty()) {
            return;
        }
        let queries = self.active_search_queries();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { notmuch_db::tag_threads(&thread_ids, &add, &remove, &queries) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.apply_batch_tag_update_result(res, label, TagFeedback::RecordUndo, cx);
            });
        })
        .detach();
    }

    pub(super) fn run_messages_tag_mutation(
        &mut self,
        thread_id: String,
        message_ids: Vec<String>,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
        cx: &mut Context<Self>,
    ) {
        if message_ids.is_empty() || (add.is_empty() && remove.is_empty()) {
            return;
        }
        let queries = self.active_search_queries();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    notmuch_db::tag_messages(&thread_id, &message_ids, &add, &remove, &queries)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.apply_tag_update_result(res, label, TagFeedback::RecordUndo, cx);
            });
        })
        .detach();
    }

    pub(super) fn open_bulk_confirm(
        &mut self,
        state: BulkConfirmState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;
        self.bulk_confirm = Some(state);
        window.focus(&self.bulk_confirm_focus, cx);
        cx.notify();
    }

    fn close_bulk_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bulk_confirm.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn confirm_bulk_mutation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.bulk_confirm.take() else {
            return;
        };
        self.restore_focus(window, cx);
        self.run_threads_tag_mutation(state.thread_ids, state.add, state.remove, state.label, cx);
        cx.notify();
    }

    pub(super) fn request_undo_last_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.undo_stack.is_empty() {
            self.show_toast("Nothing to undo".to_string(), false, cx);
            return;
        }
        self.help_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;
        self.undo_confirm_open = true;
        window.focus(&self.undo_confirm_focus, cx);
        cx.notify();
    }

    fn close_undo_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.undo_confirm_open {
            return;
        }
        self.undo_confirm_open = false;
        self.restore_focus(window, cx);
        cx.notify();
    }

    fn confirm_undo_last_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.undo_confirm_open = false;
        self.restore_focus(window, cx);
        let Some(entry) = self.undo_stack.pop() else {
            cx.notify();
            return;
        };
        let label = entry.label;
        let thread_ids = entry.thread_ids;
        let changes = entry.changes;
        let queries = self.active_search_queries();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { notmuch_db::undo_batch(&thread_ids, &changes, &queries) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.apply_batch_tag_update_result(res, label, TagFeedback::Undone, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_undo_confirm_overlay(
        &self,
        entry: &UndoEntry,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let msg_count = entry.changes.len();
        let mut to_restore: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        let mut to_remove: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for ch in &entry.changes {
            for t in &ch.removed {
                to_restore.insert(t.as_str());
            }
            for t in &ch.added {
                to_remove.insert(t.as_str());
            }
        }
        let mut diff_parts = Vec::new();
        for t in to_restore {
            diff_parts.push(format!("+{t}"));
        }
        for t in to_remove {
            diff_parts.push(format!("-{t}"));
        }
        let diff_summary = diff_parts.join(" ");

        div()
            .id("undo-confirm-backdrop")
            .occlude()
            .track_focus(&self.undo_confirm_focus)
            .key_context("ConfirmUndo")
            .on_action(cx.listener(|this, _: &keymap::ConfirmOverlay, window, cx| {
                this.confirm_undo_last_tag(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::DismissOverlay, window, cx| {
                this.close_undo_confirm(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_undo_confirm(window, cx);
                }),
            )
            .absolute()
            .inset_0()
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                div()
                    .id("undo-confirm-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(26.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Undo last tag change?"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_3()
                            .rounded_md()
                            .bg(theme.secondary)
                            .text_xs()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(format!(
                                        "{} ({msg_count} message{})",
                                        entry.label,
                                        if msg_count == 1 { "" } else { "s" }
                                    )),
                            )
                            .when(!diff_summary.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("Will apply: {diff_summary}")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("undo-confirm-cancel")
                                    .small()
                                    .outline()
                                    .label("Cancel (Esc / n)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_undo_confirm(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("undo-confirm-ok")
                                    .small()
                                    .primary()
                                    .label("Undo (Enter / y)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_undo_last_tag(window, cx);
                                    })),
                            ),
                    ),
            )
    }

    pub(super) fn render_bulk_confirm_overlay(
        &self,
        confirm: &BulkConfirmState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let diff_summary = format_tag_label(&confirm.add, &confirm.remove);
        let icon_name = if confirm.add.iter().any(|t| t == "deleted") {
            "trash"
        } else if confirm.add.iter().any(|t| t == "spam") {
            "octagon-alert"
        } else {
            "tag"
        };
        let icon_color = if confirm.is_danger {
            theme.danger
        } else {
            theme.primary
        };
        let confirm_btn = {
            let btn = Button::new("bulk-confirm-ok")
                .small()
                .label("Apply (Enter / y)");
            let btn = if confirm.is_danger {
                btn.danger()
            } else {
                btn.primary()
            };
            btn.on_click(cx.listener(|this, _, window, cx| {
                this.confirm_bulk_mutation(window, cx);
            }))
        };

        div()
            .id("bulk-confirm-backdrop")
            .occlude()
            .track_focus(&self.bulk_confirm_focus)
            .key_context("ConfirmBulk")
            .on_action(cx.listener(|this, _: &keymap::ConfirmOverlay, window, cx| {
                this.confirm_bulk_mutation(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::DismissOverlay, window, cx| {
                this.close_bulk_confirm(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_bulk_confirm(window, cx);
                }),
            )
            .absolute()
            .inset_0()
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                div()
                    .id("bulk-confirm-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(26.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(lucide_icon(icon_name).size_4().text_color(icon_color))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .child("Confirm bulk action"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_3()
                            .rounded_md()
                            .bg(theme.secondary)
                            .text_xs()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(confirm.prompt.clone()),
                            )
                            .when(!diff_summary.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("Tag changes: {diff_summary} (u to undo)")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("bulk-confirm-cancel")
                                    .small()
                                    .outline()
                                    .label("Cancel (Esc / n)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_bulk_confirm(window, cx);
                                    })),
                            )
                            .child(confirm_btn),
                    ),
            )
    }
}
