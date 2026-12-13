//! Astroid-style multi-message thread view inside a single GPUI scroll container.
//!
//! GPUI patterns illustrated here:
//! - Lazy per-card mounting: collapsed messages are 100% pure GPUI (zero Blitz
//!   or Maildir I/O cost until expanded); collapsing drops GPU textures cleanly.
//! - Auto-height tiled `BlitzMailView` (`BlitzSizing::AutoHeight`) stacked
//!   alongside native GPUI `TextView` cards with no nested scrollbars.
//! - Scoped `key_context("ThreadView")` actions (`j`/`k`/`n`/`p`, `Enter`/`Space`,
//!   `e` expand/collapse all, `q`/`Esc` back to thread list).

use crate::blitz_view::{BlitzMailView, BlitzSizing, BlitzViewEvent};
use crate::config::AppConfig;
use crate::keymap::{
    ThreadArchive, ThreadBottom, ThreadClose, ThreadDelete, ThreadEditTags, ThreadHalfPageDown,
    ThreadHalfPageUp, ThreadNextMessage, ThreadNextThread, ThreadNextUnread, ThreadPageDown,
    ThreadPageUp, ThreadPrevMessage, ThreadPrevThread, ThreadPrevUnread, ThreadRemoteImages,
    ThreadScrollDown, ThreadScrollUp, ThreadSender, ThreadSpam, ThreadToggleAll, ThreadToggleFlag,
    ThreadToggleHtml, ThreadToggleMessage, ThreadToggleUnread, ThreadTop, ZoomReset,
};
use crate::mail::load_email;
use crate::notmuch_db::{TagUpdate, ThreadDetail, ThreadMessageMeta, from_sender_query};
use crate::thread_list::{render_status_icons, tag_colors};
use crate::zoom::AppZoom;
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    scroll::Scrollbar,
    text::{TextView, TextViewState},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

/// Events emitted from `ThreadView` to `AppView`.
pub enum ThreadViewEvent {
    Close,
    /// Step to next (`+1`, `J`) or previous (`-1`, `K`) thread in the list.
    StepThread(isize),
    MutateThreadTags {
        thread_id: String,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
    },
    MutateMessageTags {
        thread_id: String,
        message_id: String,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
    },
    PromptMessageTags {
        thread_id: String,
        message_id: String,
        from: String,
        current_tags: Vec<String>,
    },
    /// Open a new search tab for a query (e.g. `F` — more from this sender).
    OpenSearchNewTab(String),
}

struct LoadedMessage {
    /// Persistent `TextViewState` entity built strictly from the email's genuine
    /// `text/plain` part (never from raw HTML).
    text_state: Option<Entity<TextViewState>>,
    /// Built strictly from the email's genuine `text/html` part, rendered by Blitz.
    blitz: Option<Entity<BlitzMailView>>,
    /// When a message has both HTML and plain-text parts, toggles between them (`H`).
    show_text: bool,
    /// Keeps height-change observers alive for the lifetime of this loaded card.
    _subscriptions: Vec<Subscription>,
}

impl LoadedMessage {
    fn can_toggle(&self) -> bool {
        self.blitz.is_some() && self.text_state.is_some()
    }
}

struct MessageSlot {
    meta: ThreadMessageMeta,
    expanded: bool,
    loaded: Option<Result<LoadedMessage, String>>,
}

pub struct ThreadView {
    focus_handle: FocusHandle,
    list_state: ListState,
    thread_id: String,
    subject: String,
    messages: Vec<MessageSlot>,
    focused_index: usize,
    allow_remote_images: bool,
    default_use_textview: bool,
}

impl EventEmitter<ThreadViewEvent> for ThreadView {}

impl Focusable for ThreadView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ThreadView {
    pub fn new(
        detail: ThreadDetail,
        allow_remote_images: bool,
        default_use_textview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let any_unread = detail.messages.iter().any(|m| m.unread);
        let last_ix = detail.messages.len().saturating_sub(1);
        let first_expanded = detail
            .messages
            .iter()
            .position(|m| m.unread)
            .unwrap_or(last_ix);

        let mut messages: Vec<MessageSlot> = detail
            .messages
            .into_iter()
            .enumerate()
            .map(|(ix, meta)| {
                // Astroid convention: expand unread messages, or the latest message if all are read.
                let expanded = if any_unread {
                    meta.unread
                } else {
                    ix == last_ix
                };
                MessageSlot {
                    meta,
                    expanded,
                    loaded: None,
                }
            })
            .collect();

        for (ix, slot) in messages.iter_mut().enumerate() {
            if slot.expanded {
                Self::load_slot(ix, slot, allow_remote_images, default_use_textview, cx);
            }
        }

        let list_state = ListState::new(messages.len(), ListAlignment::Top, px(400.0));
        if first_expanded > 0 {
            list_state.scroll_to_reveal_item(first_expanded);
        }

        Self {
            focus_handle,
            list_state,
            thread_id: detail.thread_id,
            subject: detail.subject,
            messages,
            focused_index: first_expanded,
            allow_remote_images,
            default_use_textview,
        }
    }

    fn load_slot(
        ix: usize,
        slot: &mut MessageSlot,
        allow_remote_images: bool,
        default_use_textview: bool,
        cx: &mut Context<Self>,
    ) {
        if slot.loaded.is_some() {
            return;
        }
        let result = load_email(&slot.meta.path)
            .map(|email| {
                let mut subscriptions = Vec::new();

                let text_state = email.text_html.as_deref().map(|text_html| {
                    let state = cx.new(|cx| TextViewState::html(text_html, cx));
                    // Large (>4 KiB) bodies finish parsing on a background thread;
                    // re-measure this virtualized list item once the parsed text lands.
                    let last_rendered_len =
                        Rc::new(Cell::new(state.read(cx).rendered_text().as_str().len()));
                    subscriptions.push(cx.observe(&state, move |this, state, cx| {
                        let next_len = state.read(cx).rendered_text().as_str().len();
                        if next_len != last_rendered_len.get() {
                            last_rendered_len.set(next_len);
                            this.list_state.remeasure_items(ix..ix + 1);
                            cx.notify();
                        }
                    }));
                    state
                });

                let blitz = email.html.map(|blitz_html| {
                    let entity = cx.new(|cx| {
                        BlitzMailView::new(
                            blitz_html,
                            allow_remote_images,
                            BlitzSizing::AutoHeight,
                            cx,
                        )
                    });
                    subscriptions.push(cx.subscribe(
                        &entity,
                        move |this, _, _: &BlitzViewEvent, cx| {
                            this.list_state.remeasure_items(ix..ix + 1);
                            cx.notify();
                        },
                    ));
                    entity
                });

                let show_text =
                    blitz.is_none() || (text_state.is_some() && default_use_textview);
                LoadedMessage {
                    text_state,
                    blitz,
                    show_text,
                    _subscriptions: subscriptions,
                }
            })
            .map_err(|err| format!("Failed to load {}: {err:#}", slot.meta.path.display()));
        slot.loaded = Some(result);
    }

    fn toggle_message(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get_mut(index) else {
            return;
        };
        self.focused_index = index;
        if slot.expanded {
            slot.expanded = false;
            // Release GPU tile textures when collapsing so collapsed cards stay lightweight.
            if let Some(Ok(loaded)) = &mut slot.loaded {
                if let Some(blitz) = &loaded.blitz {
                    blitz.update(cx, |b, _| b.drop_cached_images(window));
                }
            }
        } else {
            slot.expanded = true;
            let allow = self.allow_remote_images;
            let use_tv = self.default_use_textview;
            Self::load_slot(index, slot, allow, use_tv, cx);
            if let Some(Ok(loaded)) = &slot.loaded {
                if let Some(blitz) = &loaded.blitz {
                    blitz.update(cx, |b, cx| b.set_allow_remote_images(allow, cx));
                }
            }
        }
        self.list_state.remeasure_items(index..index + 1);
        cx.notify();
    }

    fn toggle_expand_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let all_expanded = self.messages.iter().all(|m| m.expanded);
        let target = !all_expanded;
        let allow = self.allow_remote_images;
        let use_tv = self.default_use_textview;

        for (ix, slot) in self.messages.iter_mut().enumerate() {
            slot.expanded = target;
            if target {
                Self::load_slot(ix, slot, allow, use_tv, cx);
                if let Some(Ok(loaded)) = &slot.loaded {
                    if let Some(blitz) = &loaded.blitz {
                        blitz.update(cx, |b, cx| b.set_allow_remote_images(allow, cx));
                    }
                }
            } else if let Some(Ok(loaded)) = &mut slot.loaded {
                if let Some(blitz) = &loaded.blitz {
                    blitz.update(cx, |b, _| b.drop_cached_images(window));
                }
            }
        }
        if !self.messages.is_empty() {
            self.list_state.remeasure_items(0..self.messages.len());
        }
        cx.notify();
    }

    fn toggle_remote_images(&mut self, cx: &mut Context<Self>) {
        self.allow_remote_images = !self.allow_remote_images;
        let allow = self.allow_remote_images;
        for slot in &self.messages {
            if slot.expanded {
                if let Some(Ok(loaded)) = &slot.loaded {
                    if let Some(blitz) = &loaded.blitz {
                        blitz.update(cx, |b, cx| b.set_allow_remote_images(allow, cx));
                    }
                }
            }
        }
        cx.notify();
    }

    fn toggle_message_renderer(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(slot) = self.messages.get_mut(index) {
            if let Some(Ok(loaded)) = &mut slot.loaded {
                if loaded.can_toggle() {
                    loaded.show_text = !loaded.show_text;
                    self.list_state.remeasure_items(index..index + 1);
                    cx.notify();
                }
            }
        }
    }

    pub fn focus_thread(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
    }

    /// Update message tags and unread flags in place after a notmuch mutation.
    pub fn apply_tag_update(&mut self, update: &TagUpdate, cx: &mut Context<Self>) {
        if self.thread_id != update.thread_id {
            return;
        }
        let mut changed = false;
        for msg_tags in &update.messages {
            if let Some(slot) = self.messages.iter_mut().find(|s| s.meta.id == msg_tags.id) {
                slot.meta.tags = msg_tags.tags.clone();
                slot.meta.unread = slot.meta.tags.iter().any(|t| t == "unread");
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn toggle_archive_thread(&mut self, cx: &mut Context<Self>) {
        let in_inbox = self
            .messages
            .iter()
            .any(|m| m.meta.tags.iter().any(|t| t == "inbox"));
        let (add, remove, label) = if in_inbox {
            (Vec::new(), vec!["inbox".to_string()], "Archived".to_string())
        } else {
            (
                vec!["inbox".to_string()],
                Vec::new(),
                "Moved to inbox".to_string(),
            )
        };
        cx.emit(ThreadViewEvent::MutateThreadTags {
            thread_id: self.thread_id.clone(),
            add,
            remove,
            label,
        });
    }

    fn toggle_exclude_tag_thread(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        cx: &mut Context<Self>,
    ) {
        let has_tag = self
            .messages
            .iter()
            .any(|m| m.meta.tags.iter().any(|t| t == tag));
        let (add, remove, label) = if has_tag {
            (Vec::new(), vec![tag.to_string()], remove_label.to_string())
        } else {
            (
                vec![tag.to_string()],
                vec!["inbox".to_string()],
                add_label.to_string(),
            )
        };
        cx.emit(ThreadViewEvent::MutateThreadTags {
            thread_id: self.thread_id.clone(),
            add,
            remove,
            label,
        });
    }

    fn toggle_tag_on_focused_message(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.messages.get(self.focused_index) else {
            return;
        };
        let has_tag = slot.meta.tags.iter().any(|t| t == tag);
        let (add, remove, label) = if has_tag {
            (Vec::new(), vec![tag.to_string()], remove_label.to_string())
        } else {
            (vec![tag.to_string()], Vec::new(), add_label.to_string())
        };
        cx.emit(ThreadViewEvent::MutateMessageTags {
            thread_id: self.thread_id.clone(),
            message_id: slot.meta.id.clone(),
            add,
            remove,
            label,
        });
    }

    fn edit_tags_on_focused_message(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get(self.focused_index) else {
            return;
        };
        cx.emit(ThreadViewEvent::PromptMessageTags {
            thread_id: self.thread_id.clone(),
            message_id: slot.meta.id.clone(),
            from: slot.meta.from.clone(),
            current_tags: slot.meta.tags.clone(),
        });
    }

    /// Re-measure virtualized message cards and re-render expanded Blitz HTML
    /// views whenever application zoom changes.
    pub fn on_zoom_changed(&mut self, cx: &mut Context<Self>) {
        for slot in &self.messages {
            if slot.expanded {
                if let Some(Ok(loaded)) = &slot.loaded {
                    if let Some(blitz) = &loaded.blitz {
                        blitz.update(cx, |_, cx| cx.notify());
                    }
                }
            }
        }
        self.list_state.remeasure();
        cx.notify();
    }

    fn scroll_by_px(&mut self, delta_down_px: f32, cx: &mut Context<Self>) {
        self.list_state.scroll_by(px(delta_down_px));
        cx.notify();
    }

    fn scroll_by_viewport_fraction(&mut self, fraction: f32, cx: &mut Context<Self>) {
        let viewport_h = f32::from(self.list_state.viewport_bounds().size.height).max(200.0);
        self.scroll_by_px(viewport_h * fraction, cx);
    }

    fn scroll_to_top(&mut self, cx: &mut Context<Self>) {
        self.list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });
        self.focused_index = 0;
        cx.notify();
    }

    fn scroll_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.list_state.scroll_to_end();
        self.focused_index = self.messages.len().saturating_sub(1);
        cx.notify();
    }

    fn jump_unread(&mut self, forward: bool, cx: &mut Context<Self>) {
        let len = self.messages.len();
        if len == 0 {
            return;
        }
        for step in 1..=len {
            let ix = if forward {
                (self.focused_index + step) % len
            } else {
                (self.focused_index + len - step) % len
            };
            if self.messages[ix].meta.unread {
                self.focused_index = ix;
                self.list_state.scroll_to_reveal_item(ix);
                cx.notify();
                return;
            }
        }
    }

    fn move_focus(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.messages.is_empty() {
            return;
        }
        let max = (self.messages.len() - 1) as isize;
        self.focused_index = (self.focused_index as isize + delta).clamp(0, max) as usize;
        self.list_state.scroll_to_reveal_item(self.focused_index);
        cx.notify();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let total = self.messages.len();
        let expanded_count = self.messages.iter().filter(|m| m.expanded).count();
        let all_expanded = total > 0 && expanded_count == total;
        let has_any_html = self.messages.iter().any(|m| {
            m.loaded
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .is_some_and(|l| l.blitz.is_some())
        });

        let mut actions_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_shrink_0();

        if has_any_html {
            let label = if self.allow_remote_images {
                "Remote Images: On"
            } else {
                "Load Remote Images"
            };
            let btn = Button::new("thread-remote-images").small().label(label);
            let btn = if self.allow_remote_images {
                btn.primary()
            } else {
                btn.outline()
            };
            actions_row = actions_row.child(btn.on_click(cx.listener(|this, _, _, cx| {
                this.toggle_remote_images(cx);
            })));
        }

        if total > 1 {
            actions_row = actions_row.child(
                Button::new("thread-expand-all")
                    .small()
                    .outline()
                    .label(if all_expanded {
                        "Collapse All"
                    } else {
                        "Expand All"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_expand_all(window, cx);
                    })),
            );
        }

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

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py_2()
            .bg(theme.secondary)
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("thread-back")
                    .small()
                    .outline()
                    .label("← Back")
                    .on_click(cx.listener(|_this, _, _, cx| {
                        cx.emit(ThreadViewEvent::Close);
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2p5()
                    .min_w_0()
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
            .child(actions_row)
    }

    fn render_message_card(
        &self,
        ix: usize,
        view: &Entity<Self>,
        window: &mut Window,
        cx: &App,
    ) -> AnyElement {
        let slot = &self.messages[ix];
        let theme = cx.theme();
        let focused = ix == self.focused_index;
        let indent_rems = (slot.meta.depth.min(5) as f32) * 1.0;

        let chevron = if slot.expanded { "▾" } else { "▸" };
        let from_weight = if slot.meta.unread {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        };

        let cfg = AppConfig::global(cx);
        let mut tags_el = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0();
        if let Some(status_icons) = render_status_icons(
            "msg-status-icon",
            ix,
            &slot.meta.tags,
            cfg,
            theme.muted_foreground,
            false,
            false,
        ) {
            tags_el = tags_el.child(status_icons);
        }
        for tag in slot
            .meta
            .tags
            .iter()
            .filter(|t| !cfg.is_tag_hidden(t))
            .take(4)
        {
            let (pill_bg, pill_fg) = tag_colors(tag, theme.is_dark(), cfg);
            tags_el = tags_el.child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(pill_bg)
                    .text_color(pill_fg)
                    .text_xs()
                    .child(tag.clone()),
            );
        }

        // Per-message HTML (Blitz) <-> Plain Text (TextView) toggle when both parts exist.
        let renderer_toggle: Option<AnyElement> = if slot.expanded {
            if let Some(Ok(loaded)) = &slot.loaded {
                if loaded.can_toggle() {
                    let label = if loaded.show_text {
                        "Show HTML"
                    } else {
                        "Show Plain Text"
                    };
                    Some(
                        Button::new(("msg-renderer-toggle", ix))
                            .xsmall()
                            .outline()
                            .label(label)
                            .on_click(window.listener_for(view, move |this, _, _, cx| {
                                this.toggle_message_renderer(ix, cx);
                            }))
                            .into_any_element(),
                    )
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let header = div()
            .id(("msg-header", ix))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3()
            .py_2()
            .bg(if slot.expanded {
                theme.muted
            } else {
                theme.secondary
            })
            .hover(|s| s.bg(theme.list_hover))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                window.listener_for(view, move |this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    this.toggle_message(ix, window, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .w(rems(0.9))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(chevron),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(from_weight)
                                    .truncate()
                                    .child(slot.meta.from.clone()),
                            )
                            .when(slot.expanded && !slot.meta.to.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(format!("To: {}", slot.meta.to)),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .when_some(renderer_toggle, |el, btn| {
                        el.child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(btn),
                        )
                    })
                    .child(tags_el)
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(slot.meta.date_label.clone()),
                    ),
            );

        let mut card = div()
            .w_full()
            .flex()
            .flex_col()
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(if focused {
                theme.list_active_border
            } else {
                theme.border
            })
            .bg(theme.background)
            .child(header);

        if slot.expanded {
            let body: AnyElement = match &slot.loaded {
                Some(Ok(loaded)) => {
                    if !loaded.show_text {
                        if let Some(blitz) = &loaded.blitz {
                            div()
                                .w_full()
                                .border_t_1()
                                .border_color(theme.border)
                                .child(blitz.clone())
                                .into_any_element()
                        } else if let Some(text_state) = &loaded.text_state {
                            Self::render_textview_body(text_state, theme.border)
                        } else {
                            Self::render_empty_body(theme.border, theme.muted_foreground)
                        }
                    } else if let Some(text_state) = &loaded.text_state {
                        Self::render_textview_body(text_state, theme.border)
                    } else if let Some(blitz) = &loaded.blitz {
                        div()
                            .w_full()
                            .border_t_1()
                            .border_color(theme.border)
                            .child(blitz.clone())
                            .into_any_element()
                    } else {
                        Self::render_empty_body(theme.border, theme.muted_foreground)
                    }
                }
                Some(Err(err)) => div()
                    .p_4()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_sm()
                    .text_color(theme.danger)
                    .child(err.clone())
                    .into_any_element(),
                None => div()
                    .p_4()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Loading message…")
                    .into_any_element(),
            };
            card = card.child(body);
        }

        div()
            .w_full()
            .pl(rems(indent_rems))
            .child(card)
            .into_any_element()
    }

    fn render_empty_body(border: Hsla, muted_fg: Hsla) -> AnyElement {
        div()
            .w_full()
            .p_4()
            .border_t_1()
            .border_color(border)
            .text_sm()
            .text_color(muted_fg)
            .child("(Empty email body)")
            .into_any_element()
    }

    fn render_textview_body(state: &Entity<TextViewState>, border: Hsla) -> AnyElement {
        div()
            .w_full()
            .p_4()
            .border_t_1()
            .border_color(border)
            .child(
                TextView::new(state)
                    .scrollable(false)
                    .selectable(true)
                    .on_link_click(|url, _event, _window, cx| {
                        if url.starts_with("http://")
                            || url.starts_with("https://")
                            || url.starts_with("mailto:")
                        {
                            cx.open_url(url);
                        }
                    })
                    .link_tooltip(|url, window, cx| Tooltip::new(url.clone()).build(window, cx)),
            )
            .into_any_element()
    }

    fn render_status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let zoom_pct = AppZoom::percent(cx);
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px_3()
            .py_1()
            .bg(theme.secondary)
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!(
                "Message {}/{}",
                self.focused_index + 1,
                self.messages.len().max(1)
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .when(zoom_pct != 100, |el| {
                        el.child(
                            div()
                                .id("thread-zoom-reset")
                                .px_1p5()
                                .rounded_sm()
                                .bg(theme.muted)
                                .text_color(theme.foreground)
                                .cursor_pointer()
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(ZoomReset), cx);
                                })
                                .child(format!("{zoom_pct}%")),
                        )
                    })
                    .child("j/k scroll · n/p msg · o/O toggle · a archive · D del · N unread · * flag · l tags · u undo · q back · ? help"),
            )
    }
}

impl Render for ThreadView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let view = cx.entity();

        let stack = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                list(self.list_state.clone(), move |ix, window, cx| {
                    let card = view.read(cx).render_message_card(ix, &view, window, cx);
                    div()
                        .w_full()
                        .px_4()
                        .pt(if ix == 0 { px(16.0) } else { px(0.0) })
                        .pb_3()
                        .child(card)
                        .into_any_element()
                })
                .size_full(),
            )
            .child(
                div().absolute().inset_0().child(
                    Scrollbar::vertical(&self.list_state)
                        .id("thread-messages-scrollbar")
                        .viewport_from_layout(),
                ),
            );

        div()
            .track_focus(&self.focus_handle)
            .key_context("ThreadView")
            .on_action(cx.listener(|_this, _: &ThreadClose, _, cx| {
                cx.emit(ThreadViewEvent::Close);
            }))
            .on_action(cx.listener(|this, _: &ThreadScrollDown, _, cx| {
                this.scroll_by_px(72.0, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadScrollUp, _, cx| {
                this.scroll_by_px(-72.0, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadHalfPageDown, _, cx| {
                this.scroll_by_viewport_fraction(0.5, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadHalfPageUp, _, cx| {
                this.scroll_by_viewport_fraction(-0.5, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadPageDown, _, cx| {
                this.scroll_by_viewport_fraction(0.85, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadPageUp, _, cx| {
                this.scroll_by_viewport_fraction(-0.85, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadTop, _, cx| {
                this.scroll_to_top(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadBottom, _, cx| {
                this.scroll_to_bottom(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadNextMessage, _, cx| {
                this.move_focus(1, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadPrevMessage, _, cx| {
                this.move_focus(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadNextUnread, _, cx| {
                this.jump_unread(true, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadPrevUnread, _, cx| {
                this.jump_unread(false, cx);
            }))
            .on_action(
                cx.listener(|this, _: &ThreadToggleMessage, window, cx| {
                    let ix = this.focused_index;
                    this.toggle_message(ix, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &ThreadToggleAll, window, cx| {
                this.toggle_expand_all(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadRemoteImages, _, cx| {
                this.toggle_remote_images(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadToggleHtml, _, cx| {
                let ix = this.focused_index;
                this.toggle_message_renderer(ix, cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadArchive, _, cx| {
                this.toggle_archive_thread(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadSpam, _, cx| {
                this.toggle_exclude_tag_thread("spam", "Marked thread spam", "Removed spam", cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadDelete, _, cx| {
                this.toggle_exclude_tag_thread(
                    "deleted",
                    "Marked thread deleted",
                    "Undeleted thread",
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &ThreadToggleUnread, _, cx| {
                this.toggle_tag_on_focused_message("unread", "Marked unread", "Marked read", cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadToggleFlag, _, cx| {
                this.toggle_tag_on_focused_message("flagged", "Flagged", "Unflagged", cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadEditTags, _, cx| {
                this.edit_tags_on_focused_message(cx);
            }))
            .on_action(cx.listener(|this, _: &ThreadSender, _, cx| {
                if let Some(slot) = this.messages.get(this.focused_index) {
                    if let Some(q) = from_sender_query(&slot.meta.from) {
                        cx.emit(ThreadViewEvent::OpenSearchNewTab(q));
                    }
                }
            }))
            .on_action(cx.listener(|_this, _: &ThreadNextThread, _, cx| {
                cx.emit(ThreadViewEvent::StepThread(1));
            }))
            .on_action(cx.listener(|_this, _: &ThreadPrevThread, _, cx| {
                cx.emit(ThreadViewEvent::StepThread(-1));
            }))
            .flex()
            .flex_col()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .child(self.render_header(cx))
            .child(stack)
            .child(self.render_status_bar(cx))
    }
}
