//! Attachment handling: the attachments modal, opening/saving, and the risky-file confirmation.

use crate::keymap;
use crate::{
    attachment_label::render_attachment_name,
    config::AppConfig,
    icons::lucide_icon,
    mail::attachments::{
        self, AttachmentMeta, AttachmentOp, OpenOutcome, attachment_icon, attachment_kind,
        format_size,
    },
};
use gpui_kit::{
    Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, StatefulInteractiveElement, Styled, Window,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder,
    px, rems, rgba, transparent_black,
};
use std::path::PathBuf;

use super::*;

pub(super) struct AttachmentConfirmState {
    message_path: PathBuf,
    index: usize,
    name: String,
    reason: String,
}

pub(super) struct AttachmentModalState {
    message_path: PathBuf,
    from: String,
    items: Vec<AttachmentMeta>,
    cursor: usize,
    error: Option<String>,
    pub(super) focus_handle: FocusHandle,
}

impl AppView {
    pub(super) fn handle_attachment_op(
        &mut self,
        message_path: PathBuf,
        index: usize,
        name: String,
        op: AttachmentOp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match op {
            AttachmentOp::Preview => {
                self.preview_attachment(message_path, index, window, cx);
            }
            AttachmentOp::Open if attachments::is_email(&name) => {
                self.open_attached_email(message_path, index, window, cx);
            }
            AttachmentOp::Open | AttachmentOp::OpenWithSystem => {
                self.open_attachment(message_path, index, false, window, cx);
            }
            AttachmentOp::Save => {
                let save_dir = match attachments::resolve_save_dir(
                    AppConfig::global(cx).save_dir.as_deref(),
                ) {
                    Ok(dir) => dir,
                    Err(err) => {
                        self.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        return;
                    }
                };
                cx.spawn(async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move {
                            attachments::save_attachment(&message_path, index, &save_dir)
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| match res {
                        Ok(dest) => {
                            this.show_toast(format!("Saved {}", dest.display()), false, cx);
                        }
                        Err(err) => {
                            this.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        }
                    });
                })
                .detach();
            }
            AttachmentOp::SaveAs => {
                let save_dir = match attachments::resolve_save_dir(
                    AppConfig::global(cx).save_dir.as_deref(),
                ) {
                    Ok(dir) => dir,
                    Err(err) => {
                        self.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        return;
                    }
                };
                let suggested = if name.is_empty() {
                    "attachment".to_string()
                } else {
                    attachments::safe_name(&name)
                };
                let _ = std::fs::create_dir_all(&save_dir);
                let prompt_rx = cx.prompt_for_new_path(&save_dir, Some(&suggested));
                cx.spawn(async move |this, cx| {
                    let picked = match prompt_rx.await {
                        Ok(Ok(Some(path))) => path,
                        Ok(Ok(None)) => return,
                        Ok(Err(err)) => {
                            let _ = this.update(cx, |this, cx| {
                                this.show_toast(format!("Save dialog error: {err:#}"), true, cx);
                            });
                            return;
                        }
                        Err(_) => return,
                    };
                    let res = cx
                        .background_executor()
                        .spawn(async move {
                            let (_, _, bytes) =
                                attachments::load_attachment_bytes(&message_path, index)?;
                            std::fs::write(&picked, &bytes)?;
                            Ok::<PathBuf, anyhow::Error>(picked)
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| match res {
                        Ok(dest) => {
                            this.show_toast(format!("Saved {}", dest.display()), false, cx);
                        }
                        Err(err) => {
                            this.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        }
                    });
                })
                .detach();
            }
            AttachmentOp::SaveAll => {
                let save_dir = match attachments::resolve_save_dir(
                    AppConfig::global(cx).save_dir.as_deref(),
                ) {
                    Ok(dir) => dir,
                    Err(err) => {
                        self.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        return;
                    }
                };
                let dir_display = save_dir.display().to_string();
                cx.spawn(async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move {
                            attachments::save_all_attachments(&message_path, &save_dir)
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| match res {
                        Ok(paths) if paths.is_empty() => {
                            this.show_toast("No attachments to save".to_string(), false, cx);
                        }
                        Ok(paths) if paths.len() == 1 => {
                            this.show_toast(format!("Saved {}", paths[0].display()), false, cx);
                        }
                        Ok(paths) => {
                            this.show_toast(
                                format!("Saved {} attachments to {dir_display}", paths.len()),
                                false,
                                cx,
                            );
                        }
                        Err(err) => {
                            this.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn open_attachment(
        &mut self,
        message_path: PathBuf,
        index: usize,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path_for_confirm = message_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    attachments::prepare_open_attachment(&message_path, index, confirmed)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match res {
                Ok(OpenOutcome::Ready { name, path }) => {
                    cx.open_with_system(&path);
                    this.show_toast(format!("Opened {name}"), false, cx);
                }
                Ok(OpenOutcome::Risky { name, reason }) => {
                    this.open_attachment_confirm(
                        AttachmentConfirmState {
                            message_path: path_for_confirm,
                            index,
                            name,
                            reason,
                        },
                        window,
                        cx,
                    );
                }
                Err(err) => {
                    this.show_toast(format!("Attachment error: {err:#}"), true, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn open_attachment_modal(
        &mut self,
        message_path: PathBuf,
        from: String,
        items: Vec<AttachmentMeta>,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        self.attachment_modal = Some(AttachmentModalState {
            message_path,
            from,
            items,
            cursor: 0,
            error,
            focus_handle,
        });
        cx.notify();
    }

    /// The lightbox at attachment `index` of a message, stepping through
    /// its images (listed in the background: the message is parsed again).
    fn preview_attachment(
        &mut self,
        message_path: PathBuf,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let path = message_path.clone();
            let listed = cx
                .background_executor()
                .spawn(async move { attachments::list_attachments_from_file(&path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let items: Vec<AttachmentMeta> = match listed {
                    Ok(all) => all
                        .into_iter()
                        .filter(attachments::wants_thumbnail)
                        .collect(),
                    Err(err) => {
                        this.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        return;
                    }
                };
                match items.iter().position(|a| a.index == index) {
                    Some(at) => this.open_lightbox(message_path, items, at, window, cx),
                    None => this.show_toast("Not an image this viewer can show".into(), true, cx),
                }
            });
        })
        .detach();
    }

    fn close_attachment_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.attachment_modal.take().is_some() {
            self.focus_active_tab(window, cx);
            cx.notify();
        }
    }

    fn step_attachment_modal(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(modal) = &mut self.attachment_modal else {
            return;
        };
        if modal.items.is_empty() {
            return;
        }
        let max = (modal.items.len() - 1) as isize;
        let next = (modal.cursor as isize + delta).clamp(0, max) as usize;
        if next != modal.cursor {
            modal.cursor = next;
            cx.notify();
        }
    }

    fn select_attachment_modal(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(modal) = &mut self.attachment_modal else {
            return;
        };
        if index < modal.items.len() {
            modal.cursor = index;
            cx.notify();
        }
    }

    fn trigger_attachment_modal_op(
        &mut self,
        index: usize,
        op: AttachmentOp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.attachment_modal.as_ref().and_then(|m| {
            m.items
                .get(index)
                .map(|att| (m.message_path.clone(), att.index, att.name.clone()))
        });
        if let Some((path, att_index, name)) = target {
            self.handle_attachment_op(path, att_index, name, op, window, cx);
        }
    }

    fn trigger_attachment_modal_save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.attachment_modal.as_ref().and_then(|m| {
            if m.items.is_empty() {
                None
            } else {
                Some(m.message_path.clone())
            }
        });
        if let Some(message_path) = path {
            self.close_attachment_modal(window, cx);
            self.handle_attachment_op(
                message_path,
                0,
                String::new(),
                AttachmentOp::SaveAll,
                window,
                cx,
            );
        }
    }

    fn open_attachment_confirm(
        &mut self,
        state: AttachmentConfirmState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = Some(state);
        window.focus(&self.attachment_confirm_focus, cx);
        cx.notify();
    }

    fn close_attachment_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.attachment_confirm.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn confirm_risky_attachment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.attachment_confirm.take() else {
            return;
        };
        self.restore_focus(window, cx);
        self.open_attachment(state.message_path, state.index, true, window, cx);
        cx.notify();
    }

    pub(super) fn render_attachment_modal_overlay(
        &self,
        modal: &AttachmentModalState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let bg = theme.background;
        let sec_bg = theme.secondary;
        let muted_bg = theme.muted;
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.list_hover;
        let active_bg = theme.list_active;
        let danger = theme.danger;

        let total = modal.items.len();
        let total_bytes: usize = modal.items.iter().map(|a| a.size).sum();
        let summary = if total > 0 {
            Some(format!(
                "{total} file{} · {}",
                if total == 1 { "" } else { "s" },
                format_size(total_bytes)
            ))
        } else {
            None
        };

        let mut list_box = div()
            .id("attach-modal-rows")
            .max_h(rems(22.0))
            .overflow_y_scroll()
            .flex()
            .flex_col();

        if let Some(err) = &modal.error {
            list_box = list_box.child(
                div()
                    .p_4()
                    .text_sm()
                    .text_color(danger)
                    .child(format!("Error reading attachments: {err}")),
            );
        } else if total == 0 {
            list_box = list_box.child(
                div()
                    .p_4()
                    .text_sm()
                    .text_color(muted_fg)
                    .child("No attachments on this message."),
            );
        } else {
            for (ix, att) in modal.items.iter().enumerate() {
                let selected = ix == modal.cursor;
                let icon_name = attachment_icon(&att.name, &att.mime);
                let kind = attachment_kind(&att.name, &att.mime);
                let size_label = format_size(att.size);
                let num_label = if ix < 9 {
                    format!("{}", ix + 1)
                } else {
                    String::new()
                };
                let mime_tip = att.mime.clone();
                let name_menu = att.name.clone();
                let path_menu = modal.message_path.clone();
                let att_index = att.index;
                let previewable = attachments::wants_thumbnail(att);

                let row_action_btn = |id: (&'static str, usize),
                                      icon: &'static str,
                                      tip: &'static str,
                                      op: AttachmentOp| {
                    div()
                        .id(id)
                        .w_7()
                        .h_7()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(move |s| s.bg(muted_bg).text_color(fg))
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.select_attachment_modal(ix, cx);
                                this.trigger_attachment_modal_op(ix, op, window, cx);
                            }),
                        )
                        .child(lucide_icon(icon).size_3p5().text_color(muted_fg))
                };

                list_box = list_box.child(
                    div()
                        .id(("attach-modal-row", ix))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2p5()
                        .px_3()
                        .py_2()
                        .bg(if selected {
                            active_bg
                        } else {
                            transparent_black()
                        })
                        .when(ix == 0, |el| el.rounded_t(px(5.0)))
                        .when(ix + 1 == total, |el| el.rounded_b(px(5.0)))
                        .when(ix + 1 < total, |el| {
                            el.border_b_1().border_color(border.opacity(0.55))
                        })
                        .hover(move |s| s.bg(if selected { active_bg } else { hover_bg }))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                this.select_attachment_modal(ix, cx);
                                let op = if event.modifiers.shift {
                                    AttachmentOp::Save
                                } else {
                                    AttachmentOp::Open
                                };
                                this.trigger_attachment_modal_op(ix, op, window, cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.select_attachment_modal(ix, cx);
                                this.open_attachment_context_menu(
                                    path_menu.clone(),
                                    att_index,
                                    name_menu.clone(),
                                    previewable,
                                    total,
                                    event.position,
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .when(!num_label.is_empty(), |el| {
                            el.child(
                                div()
                                    .w_5()
                                    .h_5()
                                    .rounded_sm()
                                    .bg(muted_bg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(muted_fg)
                                    .child(num_label),
                            )
                        })
                        .child(
                            div()
                                .w_7()
                                .h_7()
                                .rounded_md()
                                .bg(muted_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .child(lucide_icon(icon_name).size_4().text_color(if selected {
                                    fg
                                } else {
                                    muted_fg
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    render_attachment_name(&att.name)
                                        .text_sm()
                                        .font_weight(if selected {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(fg),
                                )
                                .child(
                                    div()
                                        .id(("attach-modal-meta", ix))
                                        .text_xs()
                                        .text_color(muted_fg)
                                        .truncate()
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(mime_tip.clone()).build(window, cx)
                                        })
                                        .child(format!("{kind} · {size_label}")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_0p5()
                                .flex_shrink_0()
                                .when(previewable, |el| {
                                    el.child(row_action_btn(
                                        ("attach-modal-preview", ix),
                                        "eye",
                                        "Preview (v)",
                                        AttachmentOp::Preview,
                                    ))
                                })
                                .child(row_action_btn(
                                    ("attach-modal-open", ix),
                                    "external-link",
                                    "Open (Enter)",
                                    AttachmentOp::Open,
                                ))
                                .child(row_action_btn(
                                    ("attach-modal-save", ix),
                                    "download",
                                    "Save (s)",
                                    AttachmentOp::Save,
                                ))
                                .child(row_action_btn(
                                    ("attach-modal-save-as", ix),
                                    "save",
                                    "Save as… (a)",
                                    AttachmentOp::SaveAs,
                                )),
                        ),
                );
            }
        }

        div()
            .id("attachment-modal-backdrop")
            .occlude()
            .track_focus(&modal.focus_handle)
            .key_context("AttachmentBar")
            .on_action(cx.listener(|this, _: &keymap::AttachDown, _, cx| {
                this.step_attachment_modal(1, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachUp, _, cx| {
                this.step_attachment_modal(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachOpen, window, cx| {
                if let Some(ix) = this.attachment_modal.as_ref().map(|m| m.cursor) {
                    this.trigger_attachment_modal_op(ix, AttachmentOp::Open, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSave, window, cx| {
                if let Some(ix) = this.attachment_modal.as_ref().map(|m| m.cursor) {
                    this.trigger_attachment_modal_op(ix, AttachmentOp::Save, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSaveAs, window, cx| {
                if let Some(ix) = this.attachment_modal.as_ref().map(|m| m.cursor) {
                    this.trigger_attachment_modal_op(ix, AttachmentOp::SaveAs, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSaveAll, window, cx| {
                this.trigger_attachment_modal_save_all(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachClose, window, cx| {
                this.close_attachment_modal(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSelect1, _, cx| {
                this.select_attachment_modal(0, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSelect2, _, cx| {
                this.select_attachment_modal(1, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSelect3, _, cx| {
                this.select_attachment_modal(2, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSelect4, _, cx| {
                this.select_attachment_modal(3, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSelect5, _, cx| {
                this.select_attachment_modal(4, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSelect6, _, cx| {
                this.select_attachment_modal(5, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSelect7, _, cx| {
                this.select_attachment_modal(6, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSelect8, _, cx| {
                this.select_attachment_modal(7, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachPreview, window, cx| {
                if let Some(ix) = this.attachment_modal.as_ref().map(|m| m.cursor) {
                    this.trigger_attachment_modal_op(ix, AttachmentOp::Preview, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::AttachSelect9, _, cx| {
                this.select_attachment_modal(8, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_attachment_modal(window, cx);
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
                    .id("attachment-modal-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(36.0))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                lucide_icon("paperclip")
                                                    .size_4()
                                                    .flex_shrink_0()
                                                    .text_color(muted_fg),
                                            )
                                            .child(
                                                div()
                                                    .text_base()
                                                    .font_weight(FontWeight::BOLD)
                                                    .child("Attachments"),
                                            )
                                            .when_some(summary, |el, s| {
                                                el.child(
                                                    div()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded_sm()
                                                        .bg(muted_bg)
                                                        .text_xs()
                                                        .text_color(muted_fg)
                                                        .child(s),
                                                )
                                            }),
                                    )
                                    .when(!modal.from.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(muted_fg)
                                                .truncate()
                                                .child(modal.from.clone()),
                                        )
                                    }),
                            )
                            .child(
                                Button::new("attach-modal-close")
                                    .xsmall()
                                    .outline()
                                    .label("Esc")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_attachment_modal(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .rounded_md()
                            .border_1()
                            .border_color(border)
                            .bg(sec_bg)
                            .overflow_hidden()
                            .child(list_box),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(muted_fg)
                                    .truncate()
                                    .child(
                                        "j/k · 1-9 · Enter open · s save · a save as · S save all",
                                    ),
                            )
                            .when(total > 1, |el| {
                                el.child(
                                    Button::new("attach-modal-save-all")
                                        .small()
                                        .primary()
                                        .label(format!("Save all ({total})"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.trigger_attachment_modal_save_all(window, cx);
                                        })),
                                )
                            }),
                    ),
            )
    }

    pub(super) fn render_attachment_confirm_overlay(
        &self,
        confirm: &AttachmentConfirmState,
        cx: &mut Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        let theme = cx.theme();
        div()
            .id("attach-confirm-backdrop")
            .occlude()
            .track_focus(&self.attachment_confirm_focus)
            .key_context("ConfirmAttachment")
            .on_action(cx.listener(|this, _: &keymap::ConfirmOverlay, window, cx| {
                this.confirm_risky_attachment(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::DismissOverlay, window, cx| {
                this.close_attachment_confirm(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_attachment_confirm(window, cx);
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
                    .id("attach-confirm-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(28.0))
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
                            .child(
                                lucide_icon("triangle-alert")
                                    .size_4()
                                    .text_color(theme.danger),
                            )
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .child("Open potentially unsafe attachment?"),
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
                                render_attachment_name(&confirm.name)
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground),
                            )
                            .child(div().text_color(theme.muted_foreground).child(format!(
                                "{}. Only open files from senders you trust.",
                                confirm.reason
                            ))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("attach-confirm-cancel")
                                    .small()
                                    .outline()
                                    .label("Cancel (Esc / n)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_attachment_confirm(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("attach-confirm-ok")
                                    .small()
                                    .danger()
                                    .label("Open anyway (Enter / y)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_risky_attachment(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}
