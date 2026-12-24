//! Sending, and the send/discard confirmation.

use crate::config::AppConfig;
use crate::icons::lucide_icon;
use crate::mail::compose::{self, Draft};
use crate::{keymap, mail::attachments};
use drafts::DraftContent;
use gpui_kit::component::Theme;
use gpui_kit::prelude::FluentBuilder;

use super::*;

#[derive(Clone, Debug)]
pub(super) enum PendingConfirm {
    Send {
        draft: Box<Draft>,
        from_addr: String,
        recipients_summary: String,
        subject_summary: String,
        attachments_summary: Option<String>,
        large_warning: bool,
    },
    Discard {
        has_saved_draft: bool,
    },
}

impl ComposeView {
    pub(super) fn request_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.loaded || self.sending || self.saving {
            return;
        }
        if self.external_editing {
            self.error = Some("The text is open in the external editor: quit it first".to_string());
            cx.notify();
            return;
        }
        self.sync_draft_from_inputs(cx);
        if self.draft.from.trim().is_empty() {
            self.error = Some("Choose a From address to send".to_string());
            self.show_identity_picker = self.identities.len() > 1;
            self.from_input.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
            return;
        }
        let rcpt = compose::recipient_list(&self.draft);
        if rcpt.is_empty() {
            self.error = Some("No recipients: fill in To, Cc, or Bcc".to_string());
            self.focus_to(window, cx);
            cx.notify();
            return;
        }

        let recipients_summary = if rcpt.len() > 3 {
            format!("{} and {} more", rcpt[..3].join(", "), rcpt.len() - 3)
        } else {
            rcpt.join(", ")
        };
        let subject_summary = if self.draft.subject.trim().is_empty() {
            "(no subject)".to_string()
        } else {
            format!("“{}”", self.draft.subject.trim())
        };
        let total_count =
            self.draft.attachments.len() + self.draft.messages.len() + self.draft.files.len();
        let total_bytes: usize = self
            .draft
            .attachments
            .iter()
            .map(|a| a.size)
            .chain(self.draft.messages.iter().map(|m| m.size))
            .chain(self.draft.files.iter().map(|f| f.size))
            .sum();
        let large_warning = total_bytes > 20 * 1024 * 1024;
        let attachments_summary = if total_count > 0 {
            Some(format!(
                "{total_count} attachment{} ({}){}",
                if total_count == 1 { "" } else { "s" },
                attachments::format_size(total_bytes),
                if large_warning {
                    " — many servers refuse mail over 20–25 MB"
                } else {
                    ""
                }
            ))
        } else {
            None
        };

        self.error = None;
        self.sugg = None;
        self.pending_confirm = Some(PendingConfirm::Send {
            draft: self.draft.clone(),
            from_addr: compose::address_of(&self.draft.from),
            recipients_summary,
            subject_summary,
            attachments_summary,
            large_warning,
        });
        window.focus(&self.confirm_focus, cx);
        cx.notify();
    }

    fn execute_send(&mut self, draft: Box<Draft>, window: &mut Window, cx: &mut Context<Self>) {
        let compose_cfg = AppConfig::global(cx).compose.clone();
        self.sending = true;
        self.error = None;
        cx.notify();

        let bg = cx.background_executor().clone();
        let sent_draft = draft.clone();
        self._action_task = Some(cx.spawn_in(window, async move |this, cx| {
            let res = bg
                .spawn(async move { compose::send_draft(&draft, &compose_cfg) })
                .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                this.sending = false;
                match res {
                    Ok(result) => {
                        this.saved_content = Some(DraftContent::of(&sent_draft).into_owned());
                        this.clear_autosave(cx);
                        cx.emit(ComposeEvent::Sent { result });
                    }
                    Err(e) => {
                        this.error = Some(e);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn confirm_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(confirm) = self.pending_confirm.take() else {
            return;
        };
        match confirm {
            PendingConfirm::Send { draft, .. } => {
                self.execute_send(draft, window, cx);
            }
            PendingConfirm::Discard { .. } => {
                self.clear_autosave(cx);
                cx.emit(ComposeEvent::ConfirmedClose);
            }
        }
        cx.notify();
    }

    fn dismiss_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_confirm.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    pub(super) fn render_confirm_modal(
        &self,
        confirm: &PendingConfirm,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (title, icon_name, icon_color, body_el, confirm_label, confirm_danger) = match confirm {
            PendingConfirm::Send {
                from_addr,
                recipients_summary,
                subject_summary,
                attachments_summary,
                large_warning,
                ..
            } => (
                "Send message?",
                "send",
                if *large_warning {
                    theme.danger
                } else {
                    theme.primary
                },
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
                            .child(subject_summary.clone()),
                    )
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(format!("From: {from_addr}")),
                    )
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(format!("To: {recipients_summary}")),
                    )
                    .when_some(attachments_summary.as_ref(), |el, summary| {
                        el.child(
                            div()
                                .text_color(if *large_warning {
                                    theme.danger
                                } else {
                                    theme.muted_foreground
                                })
                                .child(summary.clone()),
                        )
                    }),
                "Send (Enter)",
                *large_warning,
            ),
            PendingConfirm::Discard { has_saved_draft } => (
                "Discard unsaved changes?",
                "trash",
                theme.danger,
                div()
                    .p_3()
                    .rounded_md()
                    .bg(theme.secondary)
                    .text_sm()
                    .text_color(theme.foreground)
                    .child(if *has_saved_draft {
                        "Discard changes since the draft was last saved?"
                    } else {
                        "Discard this message?"
                    }),
                "Discard (Enter)",
                true,
            ),
        };

        div()
            .id("compose-confirm-backdrop")
            .occlude()
            .track_focus(&self.confirm_focus)
            .key_context("ConfirmCompose")
            .on_action(cx.listener(|this, _: &keymap::ConfirmOverlay, window, cx| {
                this.confirm_pending(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::DismissOverlay, window, cx| {
                this.dismiss_pending(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.dismiss_pending(window, cx);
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
                    .id("compose-confirm-card")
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
                            .child(lucide_icon(icon_name).size_4().text_color(icon_color))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.foreground)
                                    .child(title),
                            ),
                    )
                    .child(body_el)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("compose-confirm-cancel")
                                    .px_3()
                                    .py_1p5()
                                    .rounded_md()
                                    .bg(theme.secondary)
                                    .text_sm()
                                    .text_color(theme.foreground)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.muted))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            this.dismiss_pending(window, cx);
                                        }),
                                    )
                                    .child("Cancel (Esc)"),
                            )
                            .child(
                                div()
                                    .id("compose-confirm-ok")
                                    .px_3()
                                    .py_1p5()
                                    .rounded_md()
                                    .bg(if confirm_danger {
                                        theme.danger
                                    } else {
                                        theme.primary
                                    })
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.primary_foreground)
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| {
                                            this.confirm_pending(window, cx);
                                        }),
                                    )
                                    .child(confirm_label),
                            ),
                    ),
            )
    }
}
