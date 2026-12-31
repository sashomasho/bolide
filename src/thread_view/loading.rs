//! Loading message bodies, thumbnails and part filters, and refreshing after database changes.

use crate::blitz_view::{BlitzMailView, BlitzSizing, BlitzViewEvent};
use crate::config::AppConfig;
use crate::event_card::EventEntry;
use crate::mail::attachments;
use crate::mail::crypto::inline_pgp;
use crate::mail::filters;
use crate::mail::message::{load_email, plain_text_to_rich_html};
use crate::mail::notmuch_db::{DbRevision, ThreadDetail, load_thread_messages_if_changed};
use crate::perf;
use gpui_kit::component::text::TextViewState;
use image::Frame;
use smallvec::smallvec;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use super::header::escape_html;
use super::*;

impl ThreadView {
    /// Re-measure the card of message `id` wherever it is now in the list:
    /// observers outlive list rebuilds that move messages.
    pub(super) fn remeasure_message(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(ix) = self.messages.iter().position(|s| s.meta.id == id) {
            self.list_state.remeasure_items(ix..ix + 1);
            cx.notify();
        }
    }

    /// Keep up with the text of message `id`: large (>4 KiB) bodies finish
    /// parsing on a background thread.
    pub(super) fn watch_text(
        id: String,
        state: &Entity<TextViewState>,
        cx: &mut Context<Self>,
    ) -> Subscription {
        let last_len = Cell::new(state.read(cx).rendered_text().len());
        cx.observe(state, move |this, state, cx| {
            let len = state.read(cx).rendered_text().len();
            if len != last_len.replace(len) {
                this.remeasure_message(&id, cx);
            }
            if let Some(ix) = this.messages.iter().position(|s| s.meta.id == id) {
                this.highlight_text(ix, cx);
            }
        })
    }

    /// Blitz failed on message `id`: show its text instead, when it has one
    /// (else the HTML view's notice stays).
    fn html_failed(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(ix) = self.messages.iter().position(|s| s.meta.id == id)
            && let Some(Ok(loaded)) = &mut self.messages[ix].loaded
            && loaded.text_state.is_some()
        {
            loaded.show_text = true;
            Self::request_inline_images(&mut self.messages[ix], cx);
        }
        self.remeasure_message(id, cx);
    }

    pub(super) fn load_slot(
        slot: &mut MessageSlot,
        allow_remote_images: bool,
        default_use_textview: bool,
        cx: &mut Context<Self>,
    ) {
        if slot.loaded.is_some() {
            return;
        }
        // Built from the previous load, if any (the file moved).
        slot.headers_panel = None;
        let (msg_id, attached) = (slot.meta.id.clone(), slot.attached);
        let mut parsed_cc: Option<String> = None;
        let t0 = std::time::Instant::now();
        let result = load_email(&slot.meta.path)
            .map(|email| {
                let parse_ms = perf::ms_since(t0);
                let (signed, encrypted, partly_encrypted, decrypted) = (
                    email.signed,
                    email.encrypted,
                    email.partly_encrypted,
                    email.decrypted,
                );
                // Remote content stays blocked in decrypted mail: loading it
                // would tell the sender (or anyone watching) it was read.
                let allow_remote_images = allow_remote_images && !decrypted;
                let decrypted_subject = decrypted.then(|| email.subject.clone());
                if slot.meta.cc.is_empty() && !email.cc.is_empty() {
                    parsed_cc = Some(email.cc.clone());
                }
                let mut subscriptions = Vec::new();

                let text_state = email.rich_text.as_ref().map(|text| {
                    let folded = Some(&HashSet::new());
                    let state = if text.is_long() {
                        let html = text.html(folded);
                        cx.new(|cx| TextViewState::html(&html, cx))
                    } else {
                        let markdown = text.markdown(folded);
                        cx.new(|cx| TextViewState::markdown(&markdown, cx))
                    };
                    let sub = Self::watch_text(msg_id.clone(), &state, cx);
                    (state, sub)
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
                    let id = msg_id.clone();
                    subscriptions.push(cx.subscribe(
                        &entity,
                        move |this, view, event: &BlitzViewEvent, cx| match event {
                            BlitzViewEvent::HeightChanged => this.remeasure_message(&id, cx),
                            BlitzViewEvent::LinkHovered(link) => {
                                this.hovered_link = link.clone().map(|l| (view.entity_id(), l));
                                cx.notify();
                            }
                            BlitzViewEvent::LinkMenu { href, position } => {
                                this.open_link_menu(href.clone(), *position, cx);
                            }
                            BlitzViewEvent::Failed => this.html_failed(&id, cx),
                        },
                    ));
                    entity
                });

                let events = email
                    .events
                    .into_iter()
                    .map(|event| {
                        let description = event.description.as_deref().map(|d| {
                            let id = msg_id.clone();
                            let html = plain_text_to_rich_html(d);
                            let state = cx.new(|cx| TextViewState::html(&html, cx));
                            let last_len = Cell::new(state.read(cx).rendered_text().as_str().len());
                            subscriptions.push(cx.observe(&state, move |this, state, cx| {
                                let next_len = state.read(cx).rendered_text().as_str().len();
                                if next_len != last_len.get() {
                                    last_len.set(next_len);
                                    this.remeasure_message(&id, cx);
                                }
                            }));
                            state
                        });
                        EventEntry {
                            event,
                            show_people: false,
                            show_description: false,
                            description,
                        }
                    })
                    .collect();

                // Blitz may already have failed on it, building the document.
                let blitz_failed = blitz.as_ref().is_some_and(|b| b.read(cx).failed());
                let is_markdown = email.rich_text.as_ref().is_some_and(|t| !t.is_long());
                let (text_state, text_sub) = text_state.unzip();
                let show_text = blitz.is_none()
                    || (text_state.is_some() && (default_use_textview || blitz_failed));
                LoadedMessage {
                    signed,
                    sigs: if attached {
                        SigCheck::NotInMailbox
                    } else {
                        SigCheck::Checking
                    },
                    encrypted,
                    partly_encrypted,
                    decrypted,
                    decrypted_subject,
                    inline_pgp: inline_pgp(&email.plain_text),
                    text_state,
                    _text_sub: text_sub,
                    is_markdown,
                    next_text: None,
                    rich_text: email.rich_text,
                    open_quotes: HashSet::new(),
                    text_converted: email.text_converted,
                    found_quotes: HashSet::new(),
                    search: OnceCell::new(),
                    text_matches: MatchCache::default(),
                    highlighted: None,
                    blitz,
                    show_text,
                    attachments: email.attachments,
                    headers: email.headers,
                    events,
                    filtered: Vec::new(),
                    _subscriptions: subscriptions,
                    parse_ms,
                    thumbs: Thumbs::Idle,
                    has_inline_images: email.inline_images,
                    inline_images: InlineThumbs::Idle,
                    show_small_images: false,
                }
            })
            .map_err(|err| format!("Failed to load {}: {err:#}", slot.meta.path.display()));
        if let Some(cc) = parsed_cc {
            slot.meta.cc = cc;
        }
        let run_filters = result.is_ok() && !filters::active().is_empty();
        let (signed, encrypted) = match &result {
            Ok(l) => (l.signed, l.encrypted),
            Err(_) => (false, false),
        };
        slot.loaded = Some(result);
        if run_filters {
            Self::run_part_filters(msg_id.clone(), slot.meta.path.clone(), cx);
        }
        if signed && !attached {
            Self::run_verify(msg_id, slot.meta.path.clone(), cx);
        }
        if encrypted
            && !attached
            && (slot.decrypt_asked || AppConfig::global(cx).auto_decrypt)
            && slot.decrypt_error.is_none()
        {
            Self::start_decrypt(slot, cx);
        }
        Self::request_thumbnails(slot, cx);
    }

    /// Start making the thumbnails of an expanded message's image attachments
    /// (`[display] attachment-thumbnails`), unless they are made or being made,
    /// and of its inline images.
    pub(super) fn request_thumbnails(slot: &mut MessageSlot, cx: &mut Context<Self>) {
        Self::request_inline_images(slot, cx);
        if !slot.expanded || !AppConfig::global(cx).attachment_thumbnails {
            return;
        }
        let Some(Ok(loaded)) = slot.loaded.as_mut() else {
            return;
        };
        if !matches!(loaded.thumbs, Thumbs::Idle) {
            return;
        }
        let indices: Vec<usize> = loaded
            .attachments
            .iter()
            .filter(|a| attachments::wants_thumbnail(a))
            .map(|a| a.index)
            .collect();
        if indices.is_empty() {
            return;
        }
        loaded.thumbs = Thumbs::Pending;
        let (id, path) = (slot.meta.id.clone(), slot.meta.path.clone());
        cx.spawn(async move |this, cx| {
            let made = cx
                .background_executor()
                .spawn(async move { attachments::thumbnails(&path, &indices) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(slot) = this.messages.iter_mut().find(|s| s.meta.id == id) else {
                    return;
                };
                let Some(Ok(loaded)) = slot.loaded.as_mut() else {
                    return;
                };
                // Collapsed (or reloaded) meanwhile: not wanted now.
                if !slot.expanded || !matches!(loaded.thumbs, Thumbs::Pending) {
                    return;
                }
                loaded.thumbs = Thumbs::Ready(
                    made.into_iter()
                        .map(|(ix, img)| {
                            (ix, Arc::new(RenderImage::new(smallvec![Frame::new(img)])))
                        })
                        .collect(),
                );
                this.remeasure_message(&id, cx);
            });
        })
        .detach();
    }

    /// Start decoding the inline images of an expanded message that shows its
    /// text, unless they are decoded or being decoded. The HTML has its own.
    pub(super) fn request_inline_images(slot: &mut MessageSlot, cx: &mut Context<Self>) {
        let Some(Ok(loaded)) = slot.loaded.as_mut() else {
            return;
        };
        if !slot.expanded
            || !loaded.has_inline_images
            || !loaded.shows_text()
            || !matches!(loaded.inline_images, InlineThumbs::Idle)
        {
            return;
        }
        loaded.inline_images = InlineThumbs::Pending;
        let (id, path) = (slot.meta.id.clone(), slot.meta.path.clone());
        cx.spawn(async move |this, cx| {
            let made = cx
                .background_executor()
                .spawn(async move { attachments::inline_images(&path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(slot) = this.messages.iter_mut().find(|s| s.meta.id == id) else {
                    return;
                };
                let Some(Ok(loaded)) = slot.loaded.as_mut() else {
                    return;
                };
                // Collapsed (or reloaded) meanwhile: not wanted now.
                if !slot.expanded || !matches!(loaded.inline_images, InlineThumbs::Pending) {
                    return;
                }
                let textures = |images: Vec<image::RgbaImage>| {
                    images
                        .into_iter()
                        .map(|img| Arc::new(RenderImage::new(smallvec![Frame::new(img)])))
                        .collect()
                };
                loaded.inline_images = InlineThumbs::Ready(attachments::InlineImages {
                    large: textures(made.large),
                    small: textures(made.small),
                });
                this.remeasure_message(&id, cx);
            });
        })
        .detach();
    }

    /// Free a collapsed message's thumbnails and inline images (GPU textures
    /// included).
    pub(super) fn drop_thumbnails(loaded: &mut LoadedMessage, window: &mut Window) {
        if let Thumbs::Ready(map) = std::mem::replace(&mut loaded.thumbs, Thumbs::Idle) {
            for img in map.into_values() {
                let _ = window.drop_image(img);
            }
        }
        let inline = std::mem::replace(&mut loaded.inline_images, InlineThumbs::Idle);
        if let InlineThumbs::Ready(images) = inline {
            for img in images.large.into_iter().chain(images.small) {
                let _ = window.drop_image(img);
            }
        }
    }

    /// Run the `[[part-filter]]` commands on message `id` in the background
    /// and show their output under its body.
    fn run_part_filters(id: String, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let parts = cx
                .background_executor()
                .spawn(async move { filters::filter_message(&path) })
                .await;
            if parts.is_empty() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                let Some(slot) = this.messages.iter_mut().find(|s| s.meta.id == id) else {
                    return;
                };
                let Some(Ok(loaded)) = slot.loaded.as_mut() else {
                    return;
                };
                loaded.filtered = parts
                    .iter()
                    .map(|part| {
                        let state = part.error.is_none().then(|| {
                            let html = format!("<pre>{}</pre>", escape_html(&part.text));
                            let state = cx.new(|cx| TextViewState::html(&html, cx));
                            // Long output finishes parsing in the background: re-measure then.
                            let id = id.clone();
                            let sub = cx.observe(&state, move |this, _, cx| {
                                this.remeasure_message(&id, cx);
                            });
                            (state, sub)
                        });
                        FilteredView {
                            part: part.clone(),
                            state,
                        }
                    })
                    .collect();
                this.remeasure_message(&id, cx);
            });
        })
        .detach();
    }

    /// Incrementally refresh this thread if external changes touched any of its
    /// messages (e.g. a new reply arrived or another client changed tags).
    pub fn on_db_revision(&mut self, rev: DbRevision, cx: &mut Context<Self>) {
        // Not in the database.
        if self.attached_to.is_some() {
            return;
        }
        if self.seen_rev.uuid == rev.uuid && self.seen_rev.revision >= rev.revision {
            return;
        }
        let thread_id = self.thread_id.clone();
        let since = self.seen_rev.clone();
        self.sync_generation = self.sync_generation.wrapping_add(1);
        let generation = self.sync_generation;

        self.sync_task = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { load_thread_messages_if_changed(&thread_id, &since) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.sync_generation != generation {
                    return;
                }
                match res {
                    Ok(Some(detail)) => this.apply_refreshed_detail(detail, cx),
                    Ok(None) => {
                        this.seen_rev = rev;
                    }
                    Err(_) => {
                        // Transient lock error or deleted thread; retry on next poll.
                    }
                }
            });
        }));
    }

    fn apply_refreshed_detail(&mut self, detail: ThreadDetail, cx: &mut Context<Self>) {
        self.seen_rev = detail.revision;
        self.subject = detail.subject;

        let same_shape = self.messages.len() == detail.messages.len()
            && self
                .messages
                .iter()
                .zip(detail.messages.iter())
                .all(|(old, new)| {
                    old.meta.id == new.id && same_maildir_file(&old.meta.path, &new.path)
                });

        if same_shape {
            for (slot, meta) in self.messages.iter_mut().zip(detail.messages) {
                slot.replace_meta(meta);
            }
            self.refresh_panels(cx);
            cx.notify();
            return;
        }

        let focused_id = self
            .messages
            .get(self.focused_index)
            .map(|s| s.meta.id.clone());
        let mut existing: HashMap<String, MessageSlot> = self
            .messages
            .drain(..)
            .map(|slot| (slot.meta.id.clone(), slot))
            .collect();

        let allow = self.allow_remote_images;
        let use_tv = self.default_use_textview;
        let mut rebuilt = Vec::with_capacity(detail.messages.len());
        for meta in detail.messages {
            if let Some(mut slot) = existing.remove(&meta.id) {
                let path_changed = !same_maildir_file(&slot.meta.path, &meta.path);
                slot.replace_meta(meta);
                if path_changed {
                    slot.loaded = None;
                    if slot.expanded {
                        Self::load_slot(&mut slot, allow, use_tv, cx);
                    }
                }
                rebuilt.push(slot);
            } else {
                let expanded = meta.unread;
                let mut slot = MessageSlot::new(meta, expanded);
                if expanded {
                    Self::load_slot(&mut slot, allow, use_tv, cx);
                }
                rebuilt.push(slot);
            }
        }

        self.messages = rebuilt;
        if !self.marked.is_empty() {
            let present: HashSet<&str> = self.messages.iter().map(|s| s.meta.id.as_str()).collect();
            self.marked.retain(|id| present.contains(id.as_str()));
        }
        if let Some(ref fid) = focused_id
            && let Some(pos) = self.messages.iter().position(|s| &s.meta.id == fid)
        {
            self.focused_index = pos;
        }
        if !self.messages.is_empty() && self.focused_index >= self.messages.len() {
            self.focused_index = self.messages.len() - 1;
        }
        self.refresh_panels(cx);
        self.list_state.reset(self.messages.len());
        cx.notify();
    }
}
