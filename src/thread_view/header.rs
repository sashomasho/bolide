//! The message card header, the headers/recipients panels, and their toggles.

use crate::icons::lucide_icon;
use crate::keymap;
use crate::mail::message::HeaderField;
use crate::menu::MenuRun;
use crate::toolbar::{self, Tool, ToolbarColors};
use gpui_kit::component::{ActiveTheme, text::TextViewState, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use std::cell::Cell;
use std::rc::Rc;

use super::*;

/// Escape text for safe inclusion in TextView HTML.
pub(super) fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Render all headers as selectable HTML (one `<p>` per header, bold name).
fn headers_to_html(headers: &[HeaderField]) -> String {
    let mut out = String::new();
    for HeaderField { name, value, .. } in headers {
        out.push_str("<p><b>");
        out.push_str(&escape_html(name));
        out.push_str(":</b> ");
        out.push_str(&escape_html(value));
        out.push_str("</p>");
    }
    if out.is_empty() {
        out.push_str("<p>(no headers)</p>");
    }
    out
}

impl ThreadView {
    /// Rebuild the open meta panels after a refresh: To, Cc and Subject (own or
    /// the thread's) may have changed, and a reloaded message lost its headers panel.
    pub(super) fn refresh_panels(&mut self, cx: &mut Context<Self>) {
        for ix in 0..self.messages.len() {
            let slot = &mut self.messages[ix];
            if slot.wide_recipients || slot.show_headers {
                Self::sync_panels(slot, cx);
                self.list_state.remeasure_items(ix..ix + 1);
            }
        }
    }

    /// Selectable HTML block whose card is re-measured once the HTML is parsed.
    fn panel_text(msg_id: &str, html: &str, cx: &mut Context<Self>) -> PanelText {
        let state = cx.new(|cx| TextViewState::html(html, cx));
        let last_len = Cell::new(state.read(cx).rendered_text().as_str().len());
        let id = msg_id.to_string();
        let sub = cx.observe(&state, move |this, state, cx| {
            let next_len = state.read(cx).rendered_text().as_str().len();
            if next_len != last_len.get() {
                last_len.set(next_len);
                this.remeasure_message(&id, cx);
            }
        });
        PanelText { state, _sub: sub }
    }

    /// Build the headers panel when the slot's flag turns it on, drop it when
    /// off. It waits for the message to load.
    pub(super) fn sync_panels(slot: &mut MessageSlot, cx: &mut Context<Self>) {
        if !slot.show_headers {
            slot.headers_panel = None;
        } else if slot.headers_panel.is_none()
            && let Some(Ok(loaded)) = &slot.loaded
        {
            let html = headers_to_html(&loaded.headers);
            slot.headers_panel = Some(Self::panel_text(&slot.meta.id, &html, cx));
        }
    }

    /// Toggle a meta panel of message `ix` (`.` all headers, `,` full recipients).
    /// On a collapsed message it expands it with the panel open.
    fn toggle_panel_at(&mut self, ix: usize, headers: bool, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get(ix) else {
            return;
        };
        let was_collapsed = !slot.expanded;
        self.focused_index = ix;
        if was_collapsed {
            self.expand_slot(ix, cx);
        }
        let slot = &mut self.messages[ix];
        if headers {
            slot.show_headers = was_collapsed || !slot.show_headers;
        } else {
            slot.wide_recipients = was_collapsed || !slot.wide_recipients;
            slot.show_headers = false;
        }
        Self::sync_panels(slot, cx);
        self.list_state.remeasure_items(ix..ix + 1);
        if was_collapsed && !self.find_query.is_empty() {
            self.rebuild_find_matches(cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_headers_at(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.toggle_panel_at(ix, true, cx);
    }

    pub(super) fn toggle_recipients_at(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.toggle_panel_at(ix, false, cx);
    }

    /// Under the header of an attached email: where it came from.
    pub(super) fn render_attached_note(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let outer = self.attached_to.as_ref()?;
        let theme = cx.theme();
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .bg(theme.secondary)
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .child(
                    lucide_icon("paperclip")
                        .size_3p5()
                        .flex_shrink_0()
                        .text_color(theme.warning),
                )
                .child(div().min_w_0().truncate().child(format!(
                    "Attached to: {outer} · not in your mailbox, so its sender and date are unconfirmed"
                ))),
        )
    }

    pub(super) fn render_header(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let bg = theme.secondary;
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.list_hover;
        let active_bg = theme.list_active;
        let active_fg = theme.list_active_border;
        let primary = theme.primary;
        let primary_fg = theme.primary_foreground;

        let total = self.messages.len();
        let expanded_count = self.messages.iter().filter(|m| m.expanded).count();
        let all_expanded = total > 0 && expanded_count == total;
        let has_any_html = self.messages.iter().any(|m| {
            m.loaded
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .is_some_and(|l| l.blitz.is_some())
        });
        let thread_has = |tag: &str| {
            self.messages
                .iter()
                .any(|m| m.meta.tags.iter().any(|t| t == tag))
        };
        let target_msgs = self.target_messages();
        let has_msg = !target_msgs.is_empty();
        let mark_count = self.marked.len();
        let msg_suffix = if mark_count > 1 {
            format!(" ({mark_count} messages)")
        } else {
            String::new()
        };
        let in_inbox = thread_has("inbox");
        let is_spam = thread_has("spam");
        let is_deleted = thread_has("deleted");
        let msg_unread = target_msgs.iter().any(|m| m.meta.unread);
        let msg_flagged = target_msgs
            .iter()
            .any(|m| m.meta.tags.iter().any(|t| t == "flagged"));
        let find_active = self.find_open || !self.find_query.is_empty();

        let tool_btn =
            |id: &'static str, icon: &'static str, tip: String, active: bool, enabled: bool| {
                let icon_color = if active { active_fg } else { muted_fg };
                div()
                    .id(id)
                    .w_7()
                    .h_7()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .bg(if active {
                        active_bg
                    } else {
                        transparent_black()
                    })
                    .when(!enabled, |el| el.opacity(0.35))
                    .when(enabled, |el| {
                        el.cursor_pointer()
                            .hover(move |s| {
                                s.bg(if active { active_bg } else { hover_bg })
                                    .text_color(if active { active_fg } else { fg })
                            })
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })
                    .child(lucide_icon(icon).size_4().text_color(icon_color))
            };

        let weak = cx.weak_entity();
        // Runs `f` on this view (from a button, or the overflow menu).
        let on = |f: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let weak = weak.clone();
            MenuRun::new(move |window, cx| {
                let _ = weak.update(cx, |this, cx| f(this, window, cx));
            })
        };

        let mark_pill = (mark_count > 0).then(|| {
            let clear_tip = format!(
                "Clear {mark_count} marked message{} (Esc)",
                if mark_count == 1 { "" } else { "s" }
            );
            div()
                .id("tv-clear-marks")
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

        let mut tools = vec![
            Tool::button(
                "tv-archive",
                if in_inbox { "archive" } else { "inbox" },
                if in_inbox {
                    "Archive thread (a)"
                } else {
                    "Move thread to inbox (a)"
                },
                false,
                true,
                on(|this, _, cx| this.toggle_archive_thread(cx)),
            ),
            Tool::button(
                "tv-spam",
                "octagon-alert",
                if is_spam {
                    "Not spam (S)"
                } else {
                    "Mark thread spam (S)"
                },
                is_spam,
                true,
                on(|this, _, cx| {
                    this.toggle_exclude_tag_thread("spam", "Marked thread spam", "Removed spam", cx)
                }),
            ),
            Tool::button(
                "tv-delete",
                "trash",
                if is_deleted {
                    "Undelete thread (D)"
                } else {
                    "Delete thread (D)"
                },
                is_deleted,
                true,
                on(|this, _, cx| {
                    this.toggle_exclude_tag_thread(
                        "deleted",
                        "Marked thread deleted",
                        "Undeleted thread",
                        cx,
                    )
                }),
            ),
            Tool::Sep,
        ];

        let focused_is_draft = self
            .messages
            .get(self.focused_index)
            .is_some_and(|m| m.meta.tags.iter().any(|t| t == "draft"));
        if focused_is_draft {
            tools.push(Tool::button(
                "tv-edit-draft",
                "file-pen-line",
                "Edit draft (e)",
                false,
                has_msg,
                on(|this, _, cx| this.edit_focused_draft(cx)),
            ));
        }
        // Replying comes before tagging, so it is the last to go into "⋯".
        tools.extend([
            Tool::button(
                "tv-reply",
                "reply",
                "Reply (r)",
                false,
                has_msg,
                on(|this, _, cx| this.reply_focused(false, cx)),
            ),
            Tool::button(
                "tv-reply-all",
                "reply-all",
                "Reply all (R)",
                false,
                has_msg,
                on(|this, _, cx| this.reply_focused(true, cx)),
            ),
            Tool::button(
                "tv-forward",
                "forward",
                "Forward (f · Alt+f as attachment)",
                false,
                has_msg,
                on(|this, _, cx| this.forward_focused(false, cx)),
            ),
            Tool::Sep,
            Tool::button(
                "tv-unread",
                if msg_unread { "mail-open" } else { "mail" },
                format!(
                    "{}{msg_suffix}",
                    if msg_unread {
                        "Mark read (N)"
                    } else {
                        "Mark unread (N)"
                    }
                ),
                msg_unread,
                has_msg,
                on(|this, _, cx| {
                    this.toggle_tag_on_target_messages("unread", "Marked unread", "Marked read", cx)
                }),
            ),
            Tool::button(
                "tv-flag",
                "star",
                format!(
                    "{}{msg_suffix}",
                    if msg_flagged {
                        "Unflag (*)"
                    } else {
                        "Flag (*)"
                    }
                ),
                msg_flagged,
                has_msg,
                on(|this, _, cx| {
                    this.toggle_tag_on_target_messages("flagged", "Flagged", "Unflagged", cx)
                }),
            ),
            Tool::button(
                "tv-tags",
                "tag",
                format!("Edit tags (l){msg_suffix}"),
                false,
                has_msg,
                on(|this, _, cx| this.edit_tags_on_target_messages(cx)),
            ),
            Tool::Sep,
        ]);

        // All of the above act on messages of the mailbox.
        let attached = self.attached_to.is_some();
        if attached {
            tools.clear();
        }

        let focused_has_att = self.focused_has_attachments();
        let any_has_att = focused_has_att
            || self.messages.iter().any(|m| {
                m.loaded
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .is_some_and(|l| !l.attachments.is_empty())
                    || m.meta.tags.iter().any(|t| t == "attachment")
            });
        if any_has_att {
            tools.push(Tool::button(
                "tv-attachments",
                "paperclip",
                "Attachments (A)",
                false,
                focused_has_att,
                on(|this, _, cx| this.open_attachments_modal(cx)),
            ));
        }
        if has_any_html {
            tools.push(Tool::button(
                "tv-remote-images",
                "image",
                if self.allow_remote_images {
                    "Remote images: On (i)"
                } else {
                    "Load remote images (i)"
                },
                self.allow_remote_images,
                true,
                on(|this, _, cx| this.toggle_remote_images(cx)),
            ));
        }
        tools.push(Tool::button(
            "tv-find",
            "search",
            "Find in thread (/ or Ctrl+f)",
            find_active,
            true,
            on(|this, window, cx| this.open_find(window, cx)),
        ));
        if total > 1 {
            tools.push(Tool::button(
                "tv-expand-all",
                if all_expanded {
                    "chevrons-down-up"
                } else {
                    "chevrons-up-down"
                },
                if all_expanded {
                    "Collapse all messages (O)"
                } else {
                    "Expand all messages (O)"
                },
                false,
                true,
                on(|this, window, cx| this.toggle_expand_all(window, cx)),
            ));
        }
        if !attached {
            tools.push(Tool::button(
                "tv-undo",
                "undo-2",
                "Undo last tag change (u)",
                false,
                true,
                MenuRun::new(|window, cx| window.dispatch_action(Box::new(keymap::UndoTag), cx)),
            ));
        }

        // Room left for the buttons: the row less its padding, the nav
        // buttons, the subject's least width, the position badge, the marks
        // pill, and the gaps between them.
        let nav_buttons = match (self.preview, attached) {
            (_, true) => 1.0,
            (true, _) => 2.0,
            _ => 3.0,
        };
        let fixed_rem = 1.5
            + nav_buttons * 1.75
            + (nav_buttons - 1.0) * 0.125
            + SUBJECT_MIN_REM
            + if total > 0 { 2.5 + 0.625 } else { 0.0 }
            + if mark_count > 0 { 3.5 } else { 0.0 }
            + 2.0 * 0.75;
        let avail = toolbar::to_rems(self.toolbar_width.get(), window).map(|w| w - fixed_rem);
        let (shown, overflow) = toolbar::split(tools, avail);
        let weak = cx.weak_entity();
        let open_menu: toolbar::OpenMenu = Rc::new(move |req, _, cx| {
            let _ = weak.update(cx, |_, cx| cx.emit(ThreadViewEvent::OpenContextMenu(req)));
        });
        let toolbar = toolbar::render(shown, overflow, ToolbarColors::from_theme(cx), open_menu);

        let nav_group = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_0p5()
            .flex_shrink_0()
            .when(!self.preview, |el| {
                el.child(
                    tool_btn(
                        "tv-back",
                        "arrow-left",
                        "Back to list (q / Esc)".to_string(),
                        false,
                        true,
                    )
                    .on_click(cx.listener(|_this, _, _, cx| {
                        cx.emit(ThreadViewEvent::Close);
                    })),
                )
            })
            .when(!attached, |el| {
                el.child(
                    tool_btn(
                        "tv-prev-thread",
                        "chevron-up",
                        "Previous thread (K)".to_string(),
                        false,
                        true,
                    )
                    .on_click(cx.listener(|_this, _, _, cx| {
                        cx.emit(ThreadViewEvent::StepThread(-1));
                    })),
                )
                .child(
                    tool_btn(
                        "tv-next-thread",
                        "chevron-down",
                        "Next thread (J)".to_string(),
                        false,
                        true,
                    )
                    .on_click(cx.listener(|_this, _, _, cx| {
                        cx.emit(ThreadViewEvent::StepThread(1));
                    })),
                )
            });

        let pos_badge = if total > 0 {
            let cur = self.focused_index.min(total - 1) + 1;
            let tip = if total > 1 {
                format!("Message {cur} of {total}")
            } else {
                "Single message".to_string()
            };
            Some(
                div()
                    .id("thread-pos-badge")
                    .flex_shrink_0()
                    .min_w(rems(1.75))
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground)
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .line_height(rems(0.95))
                    .text_center()
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(format!("{cur}/{total}")),
            )
        } else {
            None
        };

        // One row: the subject keeps `SUBJECT_MIN_REM`, and the buttons that
        // don't fit beside it go into "⋯".
        div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_3()
            .py_1p5()
            .bg(bg)
            .border_b_1()
            .border_color(border)
            // As the preview, it underlines its toolbar while it has focus.
            .when(
                self.preview && self.focus_handle.contains_focused(window, cx),
                |el| el.child(toolbar::focus_line(cx)),
            )
            .child(toolbar::width_probe(
                self.toolbar_width.clone(),
                cx.entity_id(),
            ))
            .child(nav_group)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2p5()
                    .min_w(rems(SUBJECT_MIN_REM))
                    .flex_1()
                    .child(
                        div()
                            .min_w_0()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .truncate()
                            .child(self.subject.clone()),
                    )
                    .when_some(pos_badge, |el, badge| el.child(badge)),
            )
            .when_some(mark_pill, |el, pill| el.child(pill))
            .child(toolbar)
    }
}
