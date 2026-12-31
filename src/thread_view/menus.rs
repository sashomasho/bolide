//! The message and link context menus.

use crate::keymap;
use crate::links;
use crate::mail::notmuch_db::from_sender_query;
use crate::menu::{self, MenuItem, MenuRequest, MenuRun};
use crate::text_style::selected_text;

use super::message_card::{CONVERTED_ICON, HTML_ICON, TEXT_ICON};
use super::*;

impl ThreadView {
    /// Right-click on message `ix`'s header: focuses it; on a marked message
    /// the tag entries act on the marked messages, else on this one alone.
    pub(super) fn open_message_menu(
        &mut self,
        ix: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.messages.get(ix) else {
            return;
        };
        let m = slot.meta.clone();
        let expanded = slot.expanded;
        let (can_toggle_html, has_attachments) = match &slot.loaded {
            Some(Ok(l)) => (l.can_toggle(), !l.attachments.is_empty()),
            _ => (false, m.tags.iter().any(|t| t == "attachment")),
        };
        let has_folds = expanded && matches!(&slot.loaded, Some(Ok(l)) if l.has_folds());
        // What the renderer toggle switches to.
        let (other_icon, show_other) = match &slot.loaded {
            Some(Ok(l)) if !l.show_text && l.text_converted => {
                (CONVERTED_ICON, "Show as text (converted from HTML)")
            }
            Some(Ok(l)) if !l.show_text => (TEXT_ICON, "Show plain text"),
            _ => (HTML_ICON, "Show HTML"),
        };
        let (wide, headers) = (slot.wide_recipients, slot.show_headers);
        let on_marked = self.marked.contains(&m.id);
        self.set_focus(ix, false, cx);

        let targets: Vec<(String, Vec<String>)> = if on_marked {
            self.target_messages()
                .into_iter()
                .map(|s| (s.meta.id.clone(), s.meta.tags.clone()))
                .collect()
        } else {
            vec![(m.id.clone(), m.tags.clone())]
        };
        let ids: Vec<String> = targets.iter().map(|(id, _)| id.clone()).collect();
        let has = |tag: &str| {
            targets
                .iter()
                .any(|(_, tags)| tags.iter().any(|t| t == tag))
        };
        let thread_has = |tag: &str| {
            self.messages
                .iter()
                .any(|s| s.meta.tags.iter().any(|t| t == tag))
        };
        let n = if targets.len() > 1 {
            format!(" ({} messages)", targets.len())
        } else {
            String::new()
        };
        let addr = m
            .from
            .split_once('<')
            .and_then(|(_, rest)| rest.split_once('>'))
            .map_or(m.from.trim(), |(a, _)| a.trim())
            .to_string();

        let weak = cx.entity().downgrade();
        let focus = self.focus_handle.clone();
        let key = |action: &dyn Action| menu::shortcut(window, action, Some(&focus));
        // Runs `f` with the menu's messages as the targets.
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
        // Runs `f` with the right-clicked message focused (at its current index).
        let on_msg = |f: fn(&mut Self, usize, &mut Window, &mut Context<Self>)| {
            let (weak, id) = (weak.clone(), m.id.clone());
            MenuRun::new(move |window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(ix) = this.messages.iter().position(|s| s.meta.id == id) {
                        this.focused_index = ix;
                        f(this, ix, window, cx);
                    }
                });
            })
        };
        let copy = |what: &'static str, text: String| {
            let weak = weak.clone();
            MenuRun::new(move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                let _ = weak.update(cx, |_, cx| {
                    cx.emit(ThreadViewEvent::Toast(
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

        let mut items = Vec::new();
        if m.tags.iter().any(|t| t == "draft") {
            items.push(item(
                "file-pen",
                "Edit draft".into(),
                key(&keymap::ThreadEditDraft),
                on_msg(|this, _, _, cx| this.edit_focused_draft(cx)),
            ));
        }
        let encrypted = self
            .messages
            .get(ix)
            .is_some_and(|s| matches!(&s.loaded, Some(Ok(l)) if l.encrypted));
        // Not for an email that is only an attachment: what acts on messages
        // of the mailbox.
        let in_mailbox = self.attached_to.is_none();
        if encrypted && in_mailbox {
            items.push(item(
                "lock-open",
                "Decrypt".into(),
                key(&keymap::ThreadDecrypt),
                on_msg(|this, _, _, cx| this.decrypt_focused(cx)),
            ));
        }
        if in_mailbox {
            items.extend([
                item(
                    "reply",
                    "Reply".into(),
                    key(&keymap::ThreadReply),
                    on_msg(|this, _, _, cx| this.reply_focused(false, cx)),
                ),
                item(
                    "reply-all",
                    "Reply all".into(),
                    key(&keymap::ThreadReplyAll),
                    on_msg(|this, _, _, cx| this.reply_focused(true, cx)),
                ),
                item(
                    "forward",
                    "Forward".into(),
                    key(&keymap::ThreadForward),
                    on_msg(|this, _, _, cx| this.forward_focused(false, cx)),
                ),
                item(
                    "paperclip",
                    "Forward as attachment".into(),
                    key(&keymap::ThreadForwardAttached),
                    on_msg(|this, _, _, cx| this.forward_focused(true, cx)),
                ),
                MenuItem::Separator,
            ]);
        }
        items.extend([item(
            if expanded {
                "fold-vertical"
            } else {
                "unfold-vertical"
            },
            if expanded { "Collapse" } else { "Expand" }.into(),
            key(&keymap::ThreadToggleMessage),
            on_msg(|this, ix, window, cx| this.toggle_message(ix, window, cx)),
        )]);
        if can_toggle_html {
            items.push(item(
                other_icon,
                show_other.into(),
                key(&keymap::ThreadToggleHtml),
                on_msg(|this, ix, _, cx| this.toggle_message_renderer(ix, cx)),
            ));
        }
        if has_folds {
            items.push(item(
                "text-quote",
                "Show / hide quoted text".into(),
                key(&keymap::ThreadToggleQuotes),
                on_msg(|this, ix, _, cx| this.toggle_quotes(ix, cx)),
            ));
        }
        items.extend([
            item(
                "image",
                if self.allow_remote_images {
                    "Block remote content"
                } else {
                    "Load remote content"
                }
                .into(),
                key(&keymap::ThreadRemoteImages),
                on_msg(|this, _, _, cx| this.toggle_remote_images(cx)),
            ),
            item(
                "users",
                if wide {
                    "Collapse recipients"
                } else {
                    "Show all recipients"
                }
                .into(),
                key(&keymap::ThreadToggleRecipients),
                on_msg(|this, ix, _, cx| this.toggle_recipients_at(ix, cx)),
            ),
            item(
                "list",
                if headers {
                    "Hide header fields"
                } else {
                    "Show all header fields"
                }
                .into(),
                key(&keymap::ThreadToggleHeaders),
                on_msg(|this, ix, _, cx| this.toggle_headers_at(ix, cx)),
            ),
            MenuItem::Item {
                icon: "paperclip",
                label: "Attachments…".into(),
                shortcut: key(&keymap::ThreadAttachments),
                enabled: has_attachments,
                run: on_msg(|this, _, _, cx| this.open_attachments_modal(cx)),
            },
        ]);
        if in_mailbox {
            items.extend([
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
                    key(&keymap::ThreadToggleUnread),
                    run(Self::toggle_unread_targets),
                ),
                item(
                    "star",
                    format!("{}{n}", if has("flagged") { "Unflag" } else { "Flag" }),
                    key(&keymap::ThreadToggleFlag),
                    run(Self::toggle_flag_targets),
                ),
                item(
                    "tag",
                    format!("Edit tags…{n}"),
                    key(&keymap::ThreadEditTags),
                    run(Self::edit_tags_on_target_messages),
                ),
                MenuItem::Separator,
                item(
                    if on_marked { "square-check" } else { "square" },
                    if on_marked { "Unmark" } else { "Mark" }.into(),
                    key(&keymap::ThreadToggleMark),
                    on_msg(|this, ix, _, cx| this.toggle_mark_at(ix, false, cx)),
                ),
            ]);
        }
        if !self.marked.is_empty() {
            items.push(item(
                "x",
                "Clear marks".into(),
                None,
                run(Self::clear_marks),
            ));
        }
        let sender_query = from_sender_query(&m.from);
        items.extend([
            MenuItem::Separator,
            MenuItem::Item {
                icon: "user-search",
                label: "More from sender".into(),
                shortcut: key(&keymap::ThreadSender),
                enabled: sender_query.is_some(),
                run: {
                    let weak = weak.clone();
                    MenuRun::new(move |_, cx| {
                        if let Some(q) = sender_query.clone() {
                            let _ = weak
                                .update(cx, |_, cx| cx.emit(ThreadViewEvent::OpenSearchNewTab(q)));
                        }
                    })
                },
            },
            item(
                "at-sign",
                "Copy sender address".into(),
                None,
                copy("address", addr),
            ),
            item(
                "copy",
                "Copy subject".into(),
                None,
                copy("subject", m.subject.clone()),
            ),
        ]);
        if in_mailbox {
            items.push(item(
                "fingerprint-pattern",
                "Copy message query".into(),
                None,
                copy("query", format!("id:{}", m.id)),
            ));
        }
        items.push(item(
            "file-code",
            "View source".into(),
            None,
            on_msg(|this, ix, _, cx| this.view_source(ix, cx)),
        ));
        if in_mailbox {
            items.extend([
                MenuItem::Separator,
                item(
                    if thread_has("inbox") {
                        "archive"
                    } else {
                        "inbox"
                    },
                    if thread_has("inbox") {
                        "Archive thread"
                    } else {
                        "Thread back to inbox"
                    }
                    .into(),
                    key(&keymap::ThreadArchive),
                    run(Self::toggle_archive_thread),
                ),
                item(
                    "shield-alert",
                    if thread_has("spam") {
                        "Thread not spam"
                    } else {
                        "Spam thread"
                    }
                    .into(),
                    key(&keymap::ThreadSpam),
                    run(Self::spam_thread),
                ),
                item(
                    "trash",
                    if thread_has("deleted") {
                        "Undelete thread"
                    } else {
                        "Delete thread"
                    }
                    .into(),
                    key(&keymap::ThreadDelete),
                    run(Self::delete_thread),
                ),
            ]);
        }

        let header = if on_marked && targets.len() > 1 {
            format!("{} messages marked", targets.len())
        } else {
            m.from.clone()
        };
        cx.emit(ThreadViewEvent::OpenContextMenu(MenuRequest {
            position,
            header: Some(header),
            items: menu::tidy(items),
        }));
    }

    /// `text_box`, which shows selectable text, with a right-click menu to copy
    /// what is selected. No menu when nothing is.
    pub(super) fn with_copy_menu(text_box: Div, view: &Entity<Self>) -> Div {
        let view = view.clone();
        text_box.on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                // Taken now: choosing the item may clear the selection.
                let Some(text) = selected_text(window, cx) else {
                    return;
                };
                cx.stop_propagation();
                let request = MenuRequest {
                    position: event.position,
                    header: None,
                    items: vec![MenuItem::Item {
                        icon: "copy",
                        label: "Copy".into(),
                        shortcut: menu::shortcut(window, &Copy, None),
                        enabled: true,
                        run: MenuRun::new(move |_, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        }),
                    }],
                };
                view.update(cx, |_, cx| {
                    cx.emit(ThreadViewEvent::OpenContextMenu(request));
                });
            },
        )
    }

    /// The right-click menu of a link in an HTML message: open it, copy it
    /// (a `mailto:` link's address without the scheme and parameters).
    pub(super) fn open_link_menu(
        &mut self,
        href: String,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        let mail = href
            .get(..7)
            .filter(|s| s.eq_ignore_ascii_case("mailto:"))
            .map(|_| href[7..].split('?').next().unwrap_or_default().to_string())
            .filter(|a| !a.is_empty());
        let (open_icon, open_label, label, what, text) = match mail {
            Some(addr) => (
                "pencil",
                "Write to this address",
                "Copy email address",
                "address",
                addr,
            ),
            None => (
                "external-link",
                "Open link",
                "Copy link address",
                "link",
                href.clone(),
            ),
        };
        let open_url = href.clone();
        let items = vec![
            MenuItem::Item {
                icon: open_icon,
                label: open_label.into(),
                shortcut: None,
                enabled: true,
                run: MenuRun::new(move |_, cx| {
                    if open_url.starts_with("tel:") {
                        cx.open_url(&open_url);
                    } else {
                        links::open(&open_url, cx);
                    }
                }),
            },
            MenuItem::Item {
                icon: "copy",
                label: label.into(),
                shortcut: None,
                enabled: true,
                run: MenuRun::new(move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    let _ = weak.update(cx, |_, cx| {
                        cx.emit(ThreadViewEvent::Toast(
                            format!("Copied {what}: {text}"),
                            false,
                        ))
                    });
                }),
            },
        ];
        cx.emit(ThreadViewEvent::OpenContextMenu(MenuRequest {
            position,
            header: Some(href),
            items,
        }));
    }
}
